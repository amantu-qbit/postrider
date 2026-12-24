//! Notifications: a request whose answer goes on for half an hour.
//!
//! The server keeps a *subscription*, which collects events whether or not somebody listens. A
//! *connection* gives them out and ends after a while. Then another connection for the same
//! subscription goes on where it has ended, and nothing is missed.
//!
//! If a connection breaks, what was on its way is gone, and the server does not know. That takes a
//! new subscription and a look at all folders, just as if the server had lost the old one. Every new
//! subscription is announced with `Listening`, which asks for that look.

use crate::error::Refusal;
use crate::http::{Lane, sleep_of_the_computer};
use crate::soap::{Answer, Call, Soap};
use crate::xml::{Element, escape};
use pr_types::{Error, ErrorKind, RemoteSignal, Result, SyncScope};
use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::time::timeout;

/// Minutes until the server ends a connection. It allows 30.
const CONNECTION: u32 = 29;
/// A server that streams says so at once. If nothing comes, something in between collects the
/// answer until it is complete.
const FIRST_SIGN: Duration = Duration::from_secs(60);
/// Exchange shows a sign of life more often than once in a minute.
const SILENCE: Duration = Duration::from_secs(120);
/// A connection that ends sooner than this is a failure.
const SHORT: Duration = Duration::from_secs(20);
const MAX_FAILURES: u32 = 3;

const SUBSCRIBE: &str = "<m:Subscribe><m:StreamingSubscriptionRequest SubscribeToAllFolders=\"true\">\
    <t:EventTypes><t:EventType>CopiedEvent</t:EventType><t:EventType>CreatedEvent</t:EventType>\
    <t:EventType>DeletedEvent</t:EventType><t:EventType>ModifiedEvent</t:EventType>\
    <t:EventType>MovedEvent</t:EventType><t:EventType>NewMailEvent</t:EventType></t:EventTypes>\
    </m:StreamingSubscriptionRequest></m:Subscribe>";

/// Why a connection has ended.
enum End {
    /// In good order, after some time or because the server wants another one.
    Closed,
    /// The server no longer has the subscription.
    Lost,
    /// Nobody wants to hear more.
    Finished,
}

pub(crate) async fn run(
    soap: &Soap,
    scopes: &[SyncScope],
    signals: mpsc::Sender<RemoteSignal>,
) -> Result<()> {
    let known: HashSet<&str> = scopes.iter().map(|scope| scope.id.as_str()).collect();
    let mut failures = 0;
    loop {
        let subscription = subscribe(soap).await?;
        let mut listening = false;
        loop {
            let begun = Instant::now();
            let end = tokio::select! {
                end = listen(soap, &subscription, &known, &signals, &mut listening) => end,
                // Its connection is dead, and would seem to be only silent for another while.
                () = sleep_of_the_computer() => Err(Error::network("The computer was asleep")),
            };
            if begun.elapsed() >= SHORT {
                failures = 0;
            }
            match end {
                Ok(End::Finished) => return Ok(()),
                // Anything else can happen now and then, but not all the time.
                _ if failures >= MAX_FAILURES => {
                    return Err(end.err().unwrap_or_else(|| {
                        Error::network("The server ends the notifications again and again")
                    }));
                }
                Ok(End::Closed) => failures += 1,
                Ok(End::Lost) => {
                    failures += 1;
                    break;
                }
                Err(e) if e.is_transient() && listening => {
                    failures += 1;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

async fn subscribe(soap: &Soap) -> Result<String> {
    let refused = |e: Error| match e.kind {
        // The administrator can switch notifications off, and says so in many ways.
        ErrorKind::Protocol | ErrorKind::Invalid | ErrorKind::Permission | ErrorKind::NotFound => {
            let said = e.detail.unwrap_or_default();
            Error::unsupported("The server does not send notifications").with_detail(said)
        }
        _ => e,
    };
    let mut answer = soap
        .call(Lane::Stream, |_| Call::new("Subscribe", SUBSCRIBE))
        .await
        .map_err(|trouble| refused(trouble.into()))?;
    let message = answer.only().await.map_err(refused)?;
    let id = message
        .child_text("SubscriptionId")
        .map(str::trim)
        .filter(|id| !id.is_empty());
    id.map(str::to_owned)
        .ok_or_else(|| Error::unsupported("The server does not send notifications"))
}

/// One connection, up to its end.
async fn listen(
    soap: &Soap,
    subscription: &str,
    known: &HashSet<&str>,
    signals: &mpsc::Sender<RemoteSignal>,
    listening: &mut bool,
) -> Result<End> {
    let body = format!(
        "<m:GetStreamingEvents><m:SubscriptionIds><t:SubscriptionId>{}</t:SubscriptionId>\
         </m:SubscriptionIds><m:ConnectionTimeout>{CONNECTION}</m:ConnectionTimeout>\
         </m:GetStreamingEvents>",
        escape(subscription)
    );
    let begin = soap.call(Lane::Stream, |_| {
        Call::new("GetStreamingEvents", body.clone()).streamed(SILENCE)
    });
    let silent = || Error::unsupported("The notifications of the server do not get through");
    let mut answer = timeout(FIRST_SIGN, begin).await.map_err(|_| silent())??;
    loop {
        let news = if *listening {
            read(&mut answer, known).await?
        } else {
            timeout(FIRST_SIGN, read(&mut answer, known))
                .await
                .map_err(|_| silent())??
        };
        if news.lost {
            return Ok(End::Lost);
        }
        let mut send = Vec::new();
        if !*listening {
            *listening = true;
            send.push(RemoteSignal::Listening);
        }
        if news.mailboxes {
            send.push(RemoteSignal::MailboxesChanged);
        }
        if !news.scopes.is_empty() {
            send.push(RemoteSignal::Changed {
                scopes: news.scopes.into_iter().collect(),
            });
        }
        for signal in send {
            if signals.send(signal).await.is_err() {
                return Ok(End::Finished);
            }
        }
        if news.closed || !answer.next_document().await? {
            return Ok(End::Closed);
        }
    }
}

/// What one document of the stream says.
#[derive(Debug, Default, PartialEq, Eq)]
struct News {
    scopes: BTreeSet<String>,
    mailboxes: bool,
    closed: bool,
    lost: bool,
}

/// Reads the rest of a document.
async fn read(answer: &mut Answer, known: &HashSet<&str>) -> Result<News> {
    let mut news = News::default();
    while let Some(reply) = answer.next().await? {
        match reply.check() {
            Ok(message) => news.add(message, known),
            Err(refusal) if is_lost(&refusal) => news.lost = true,
            Err(refusal) => return Err(refusal.error()),
        }
    }
    Ok(news)
}

/// Whether events are missing or will not come any more.
fn is_lost(refusal: &Refusal) -> bool {
    matches!(
        refusal.code.as_str(),
        "ErrorSubscriptionNotFound"
            | "ErrorInvalidSubscription"
            | "ErrorExpiredSubscription"
            | "ErrorSubscriptionUnsubscribed"
            | "ErrorSubscriptionAccessDenied"
            | "ErrorInvalidWatermark"
            | "ErrorMissedNotificationEvents"
            | "ErrorReadEventsFailed"
    )
}

impl News {
    fn add(&mut self, message: Element<'_>, known: &HashSet<&str>) {
        // Named here are the subscriptions that something is wrong with.
        self.lost |= message
            .child("ErrorSubscriptionIds")
            .is_some_and(|ids| ids.children().count() > 0);
        self.closed |= message.child_text("ConnectionStatus").map(str::trim) == Some("Closed");
        let notifications = message
            .child("Notifications")
            .into_iter()
            .flat_map(|list| list.children());
        for event in notifications.flat_map(|notification| notification.children()) {
            self.event(event, known);
        }
    }

    fn event(&mut self, event: Element<'_>, known: &HashSet<&str>) {
        let folder = |name: &str| event.child(name).and_then(|id| id.attribute("Id"));
        let mut changed = |id: Option<&str>| {
            self.scopes
                .extend(id.filter(|id| known.contains(id)).map(str::to_owned));
        };
        match event.name() {
            "CreatedEvent" | "DeletedEvent" | "MovedEvent" | "CopiedEvent" | "ModifiedEvent"
            | "NewMailEvent" => {}
            // "StatusEvent" and whatever may come one day.
            _ => return,
        }
        let Some(about) = folder("FolderId") else {
            changed(folder("ParentFolderId"));
            changed(folder("OldParentFolderId"));
            return;
        };
        // A count comes with every message that arrives or is read. Without one, it is the name or
        // the place of the folder that has changed.
        if event.name() == "ModifiedEvent" && event.child("UnreadCount").is_some() {
            changed(Some(about));
        } else {
            self.mailboxes = true;
        }
    }
}
