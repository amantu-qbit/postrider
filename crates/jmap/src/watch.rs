//! Listening for announcements (RFC 8620, 7). Over a WebSocket (RFC 8887) if the server has one,
//! because there it can be asked and has to answer: `Listening` is reported when it has, and a
//! connection that has died is noticed within a minute. Otherwise as an event stream.

use crate::client::Client;
use crate::events::{Events, PING};
use crate::mailboxes::MailboxChanges;
use crate::provider::JmapProvider;
use crate::session::Session;
use crate::websocket::WebSocket;
use crate::wire::{Request, or_default};
use pr_types::{Error, ErrorKind, RemoteSignal, Result, SyncScope};
use reqwest::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

/// The server has to answer the first question within this time.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);
/// A WebSocket that did not work while the event stream did is not tried again for this long.
const AVOID_FOR: Duration = Duration::from_secs(60 * 60);
/// Event streams in which nothing ever arrived, one after the other, before we believe that
/// nothing ever will.
const MUTE: u8 = 2;

/// What has been learned about the ways to listen.
#[derive(Default)]
pub(crate) struct Experience(Mutex<(Option<Instant>, u8)>);

impl Experience {
    fn avoids_websocket(&self) -> bool {
        self.lock().0.is_some_and(|until| Instant::now() < until)
    }
    fn avoid_websocket(&self) {
        self.lock().0 = Instant::now().checked_add(AVOID_FOR);
    }
    fn is_mute(&self) -> bool {
        self.lock().1 >= MUTE
    }
    /// An event stream has ended.
    fn heard(&self, anything: bool) {
        let mute = &mut self.lock().1;
        *mute = if anything { 0 } else { mute.saturating_add(1) };
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, (Option<Instant>, u8)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A `StateChange` (RFC 8620, 7.1), or anything else that comes over a WebSocket.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Incoming {
    #[serde(rename = "@type", deserialize_with = "or_default")]
    kind: String,
    #[serde(rename = "requestId", deserialize_with = "or_default")]
    request: String,
    #[serde(deserialize_with = "or_default")]
    changed: HashMap<String, HashMap<String, String>>,
}

enum Source {
    Socket(WebSocket),
    Events(Events),
}

impl Source {
    async fn next(&mut self) -> Result<Vec<u8>> {
        match self {
            Self::Socket(socket) => socket.next().await,
            Self::Events(events) => events.next().await,
        }
    }
}

impl JmapProvider {
    pub(crate) async fn listen(
        &self,
        scopes: &[SyncScope],
        signals: mpsc::Sender<RemoteSignal>,
    ) -> Result<()> {
        let session = self.client.session().await?;
        let mut news = News::new(self, session.account.clone(), scopes, signals);
        let mut refused = None;
        if let Some(url) = session
            .websocket()
            .filter(|_| !self.experience.avoids_websocket())
        {
            match self.open_socket(url, &session, &mut news).await {
                Ok(socket) => return news.pass_on(Source::Socket(socket)).await,
                Err(e) => refused = Some(e),
            }
        }
        if let Some(url) = session
            .events("Email,Mailbox", PING.as_secs())
            .filter(|_| !self.experience.is_mute())
        {
            match open_events(&self.client, url).await {
                Ok(events) => {
                    if refused.is_some() {
                        // Not the network, then. The next time without this detour.
                        tracing::debug!("the WebSocket does not work, using the event stream");
                        self.experience.avoid_websocket();
                    }
                    let mut source = Source::Events(events);
                    let outcome = news.pass_on_from(&mut source).await;
                    if let Source::Events(events) = source {
                        self.judge(&events, outcome.as_ref().err()).await;
                    }
                    return outcome;
                }
                Err(e) => refused = Some(e),
            }
        }
        let unsupported = Error::unsupported("The mail server does not announce changes");
        Err(match refused {
            None => unsupported,
            Some(e) => match e.kind {
                ErrorKind::Unsupported | ErrorKind::NotFound => unsupported,
                // Whether the sign-in is good is not for this address to say: it may want another
                // kind.
                ErrorKind::Auth | ErrorKind::Permission => match self.current_states().await {
                    Ok(_) => unsupported,
                    Err(e) => e,
                },
                // It may work the next time.
                _ => e,
            },
        })
    }

    /// Whether this event stream was one in which things arrive.
    async fn judge(&self, events: &Events, error: Option<&Error>) {
        if events.gets_through {
            self.experience.heard(true);
        } else if error.is_some_and(|e| e.kind == ErrorKind::Timeout) {
            // Without a network nothing arrives either, and that says nothing.
            let probe = timeout(ANSWER_WITHIN, self.current_states()).await;
            if matches!(probe, Ok(Ok(_))) {
                tracing::debug!("the event stream does not get through");
                self.experience.heard(false);
            }
        }
    }

    /// Connects and has the server confirm that it is going to announce changes.
    async fn open_socket(
        &self,
        url: Result<url::Url>,
        session: &Arc<Session>,
        news: &mut News<'_>,
    ) -> Result<WebSocket> {
        let url = url?;
        let no_answer = || Error::timeout("The mail server does not answer over WebSocket");
        let open = async |credential: &HeaderValue| {
            let open = WebSocket::open(&self.client.net, &url, credential);
            timeout(ANSWER_WITHIN, open)
                .await
                .map_err(|_| no_answer())?
        };
        let credential = self.client.authorization().await?;
        let mut socket = match open(&credential).await {
            Err(e) if e.kind == ErrorKind::Auth => {
                open(&self.client.renew(&credential).await?.ok_or(e)?).await?
            }
            other => other?,
        };
        const PROOF: &str = "listening";
        let mut request = Request::new(session.clone());
        // Any question will do. What counts is that it is asked after the subscription.
        request.call("Mailbox/get", json!({ "ids": [], "properties": ["id"] }));
        let subscribe = json!({ "@type": "WebSocketPushEnable", "dataTypes": ["Email", "Mailbox"], "pushState": null });
        socket.send(&serde_json::to_vec(&subscribe)?).await?;
        socket.send(&request.message(PROOF)?).await?;
        let answered = async {
            loop {
                let message = socket.next().await?;
                let incoming: Incoming = serde_json::from_slice(&message).unwrap_or_default();
                match incoming.kind.as_str() {
                    "StateChange" => news.take_in(&message),
                    "Response" if incoming.request == PROOF => return Ok(()),
                    // Of the subscription or the question. Either way this does not work.
                    "RequestError" => {
                        return Err(Error::unsupported(
                            "The mail server does not announce changes over WebSocket",
                        ));
                    }
                    _ => {}
                }
            }
        };
        timeout(ANSWER_WITHIN, answered)
            .await
            .map_err(|_| no_answer())??;
        Ok(socket)
    }

    /// Whether the list of mailboxes is not what the engine was last told.
    async fn mailboxes_are_news(&self) -> bool {
        let Some(known) = self.listed.get() else {
            return true;
        };
        let Ok(session) = self.client.session().await else {
            return true;
        };
        let arguments = json!({ "sinceState": *known });
        match self
            .ask::<MailboxChanges>(&session, "Mailbox/changes", arguments)
            .await
        {
            Ok(Ok(changes)) if !changes.is_of_interest() => {
                self.listed.set(Some(Arc::new(changes.new_state)));
                false
            }
            _ => true,
        }
    }
}

async fn open_events(client: &Client, url: Result<url::Url>) -> Result<Events> {
    let url = url?;
    // Without the limit on silence, which is what this mostly consists of.
    let http = client.net.http_account_transfer();
    let get = || {
        http.get(url.clone())
            .header(ACCEPT, HeaderValue::from_static("text/event-stream"))
            .header(CACHE_CONTROL, HeaderValue::from_static("no-cache"))
    };
    let response = timeout(ANSWER_WITHIN, client.authorized(get))
        .await
        .map_err(|_| Error::timeout("The mail server does not answer"))??;
    let response = pr_net::http::check(response)?;
    let kind = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if !kind
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("text/event-stream")
    {
        return Err(Error::unsupported(
            "The mail server does not announce changes at the address it gave",
        ));
    }
    Ok(Events::new(response))
}

/// What the engine has not been told yet. Announcements that come faster than it takes them are
/// put together.
struct News<'a> {
    provider: &'a JmapProvider,
    account: String,
    scopes: Vec<String>,
    signals: mpsc::Sender<RemoteSignal>,
    /// The latest state of the messages that was announced.
    email: Option<String>,
    listening: bool,
    changed: bool,
    mailboxes: bool,
    /// The mailboxes have changed, but perhaps only the numbers of messages in them.
    suspicion: bool,
}

type Check<'a> = Pin<Box<dyn Future<Output = bool> + Send + 'a>>;

impl<'a> News<'a> {
    fn new(
        provider: &'a JmapProvider,
        account: String,
        scopes: &[SyncScope],
        signals: mpsc::Sender<RemoteSignal>,
    ) -> Self {
        let scopes = scopes.iter().map(|s| s.id.clone()).collect();
        Self {
            provider,
            account,
            scopes,
            signals,
            email: None,
            listening: false,
            changed: false,
            mailboxes: false,
            suspicion: false,
        }
    }

    fn take_in(&mut self, message: &[u8]) {
        let incoming: Incoming = match serde_json::from_slice(message) {
            Ok(incoming) => incoming,
            Err(e) => {
                tracing::debug!(
                    line = e.line(),
                    column = e.column(),
                    "announcement not understood"
                );
                // It meant something.
                self.changed = true;
                return;
            }
        };
        let Some(states) = incoming.changed.get(&self.account) else {
            return;
        };
        if let Some(state) = states.get("Email")
            && self.email.as_ref() != Some(state)
        {
            self.email = Some(state.clone());
            self.changed = true;
        }
        if let Some(state) = states.get("Mailbox")
            && self
                .provider
                .listed
                .get()
                .is_none_or(|known| *known != *state)
        {
            self.suspicion = true;
        }
    }

    /// The most urgent thing the engine has to know.
    fn next_signal(&self) -> Option<RemoteSignal> {
        if self.listening {
            Some(RemoteSignal::Listening)
        } else if self.changed {
            Some(RemoteSignal::Changed {
                scopes: self.scopes.clone(),
            })
        } else if self.mailboxes {
            Some(RemoteSignal::MailboxesChanged)
        } else {
            None
        }
    }

    async fn pass_on(mut self, mut source: Source) -> Result<()> {
        self.pass_on_from(&mut source).await
    }

    /// Until the connection fails, or nobody wants to know any more.
    async fn pass_on_from(&mut self, source: &mut Source) -> Result<()> {
        self.listening = true;
        let signals = self.signals.clone();
        let mut check: Option<Check<'a>> = None;
        loop {
            if self.suspicion && check.is_none() {
                self.suspicion = false;
                check = Some(Box::pin(self.provider.mailboxes_are_news()));
            }
            let signal = self.next_signal();
            tokio::select! {
                biased;
                place = signals.reserve(), if signal.is_some() => {
                    let Ok(place) = place else { return Ok(()) };
                    let Some(signal) = signal else { continue };
                    match &signal {
                        RemoteSignal::Listening => self.listening = false,
                        RemoteSignal::Changed { .. } => self.changed = false,
                        RemoteSignal::MailboxesChanged => self.mailboxes = false,
                    }
                    place.send(signal);
                }
                message = source.next() => self.take_in(&message?),
                found = async { match &mut check { Some(check) => check.await, None => std::future::pending().await } } => {
                    check = None;
                    self.mailboxes |= found;
                }
                () = signals.closed() => return Ok(()),
            }
        }
    }
}
