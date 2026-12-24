//! `org.freedesktop.Notifications`, spoken directly, because clicks have to find their way back also
//! after the window has been closed, and because the token that lets the new window come to the front
//! arrives as a signal of its own.

use super::{Note, Place, Reaction, react};
use crate::language::say;
use futures_util::StreamExt as _;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc;
use zbus::message::Type;
use zbus::zvariant::Value;
use zbus::{Connection, MatchRule, MessageStream};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// A desktop that hangs must not keep the next notifications.
const PATIENCE: Duration = Duration::from_secs(5);

enum Order {
    Show(Note),
    CloseAll(Option<tokio::sync::oneshot::Sender<()>>),
}

/// Shows notifications and reports what the user does with them.
#[derive(Clone)]
pub struct Notifier(mpsc::UnboundedSender<Order>);

impl Notifier {
    /// Costs nothing until the first notification. `act` must not block. Needs a Tokio runtime.
    pub fn new(act: impl Fn(Reaction) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(run(rx, act));
        Self(tx)
    }

    pub fn show(&self, note: Note) {
        let _ = self.0.send(Order::Show(note));
    }

    /// Take everything back: what is written there is nobody's business while the app is locked.
    pub fn close_all(&self) {
        let _ = self.0.send(Order::CloseAll(None));
    }

    /// The same before the program ends, when nobody would hear a click any more.
    pub async fn finish(&self) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self.0.send(Order::CloseAll(Some(tx))).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(1), rx).await;
        }
    }
}

struct Shown {
    id: u32,
    note: Note,
}

struct Desktop {
    bus: Connection,
    signals: MessageStream,
}

async fn run(mut orders: mpsc::UnboundedReceiver<Order>, act: impl Fn(Reaction)) {
    let mut desktop: Option<Desktop> = None;
    let mut shown: HashMap<Place, Shown> = HashMap::new();
    let mut token: Option<(u32, String)> = None;
    loop {
        let signal = async {
            match &mut desktop {
                Some(d) => d.signals.next().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            order = orders.recv() => match order {
                Some(Order::Show(note)) => {
                    if desktop.is_none() {
                        desktop = connect().await;
                    }
                    let Some(d) = &desktop else { continue };
                    let before = shown.get(&note.place).map_or(0, |s| s.id);
                    match tokio::time::timeout(PATIENCE, d.show(&note, before)).await {
                        Ok(Ok(id)) => {
                            shown.insert(note.place, Shown { id, note });
                        }
                        _ => tracing::info!("the desktop did not take a notification"),
                    }
                }
                Some(Order::CloseAll(done)) => {
                    if let Some(d) = &desktop {
                        for (_, s) in shown.drain() {
                            let _ = tokio::time::timeout(PATIENCE, d.close(s.id)).await;
                        }
                    }
                    if let Some(done) = done {
                        let _ = done.send(());
                    }
                }
                None => return,
            },
            message = signal => {
                // The bus is gone, and with it the session.
                let Some(message) = message else { desktop = None; continue };
                let Ok(message) = message else { continue };
                match read(&message) {
                    Some(Signal::Token(id, t)) => token = Some((id, t)),
                    Some(Signal::Action(id, key)) => {
                        // Everybody hears the clicks on the notifications of all programs.
                        let Some(place) = shown.iter().find(|(_, s)| s.id == id).map(|(p, _)| *p) else { continue };
                        let token = token.take().filter(|(for_id, _)| *for_id == id).map(|(_, t)| t);
                        if let Some(s) = shown.remove(&place) {
                            if let Some(reaction) = react(&s.note, &key, token) {
                                act(reaction);
                            }
                            // Some desktops leave it on the screen, although it has been dealt with.
                            if let Some(d) = &desktop {
                                let _ = tokio::time::timeout(PATIENCE, d.close(s.id)).await;
                            }
                        }
                    }
                    Some(Signal::Closed(id)) => shown.retain(|_, s| s.id != id),
                    None => {}
                }
            }
        }
    }
}

enum Signal {
    Token(u32, String),
    Action(u32, String),
    Closed(u32),
}

fn read(message: &zbus::Message) -> Option<Signal> {
    let header = message.header();
    let body = message.body();
    match header.member()?.as_str() {
        "ActivationToken" => body.deserialize().ok().map(|(id, t)| Signal::Token(id, t)),
        "ActionInvoked" => body
            .deserialize()
            .ok()
            .map(|(id, key)| Signal::Action(id, key)),
        "NotificationClosed" => body
            .deserialize::<(u32, u32)>()
            .ok()
            .map(|(id, _)| Signal::Closed(id)),
        _ => None,
    }
}

async fn connect() -> Option<Desktop> {
    let bus = crate::bus::session().await.ok()?.clone();
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(SERVICE)
        .and_then(|b| b.interface(SERVICE))
        .and_then(|b| b.path(PATH))
        .ok()?
        .build();
    let signals = tokio::time::timeout(
        PATIENCE,
        MessageStream::for_match_rule(rule, &bus, Some(64)),
    )
    .await
    .ok()?
    .ok()?;
    Some(Desktop { bus, signals })
}

impl Desktop {
    async fn show(&self, note: &Note, replaces: u32) -> zbus::Result<u32> {
        // Asked every time, because the program that shows notifications can be replaced any time.
        let can = self.capabilities().await.unwrap_or_default();
        let has = |what: &str| can.iter().any(|c| c == what);
        let body = if has("body-markup") {
            escape(&note.body)
        } else {
            note.body.clone()
        };
        let mut actions = Vec::new();
        if has("actions") {
            actions.extend(["default", say("Open")]);
            if note.buttons {
                actions.extend(["archive", say("Archive"), "read", say("Mark as read")]);
            }
        }
        let category = match note.place {
            Place::Account(_, super::Occasion::SendFailed) => "email.bounced",
            Place::Account(..) => "email.arrived",
            Place::Event(_) => "x-postrider.calendar.reminder",
            Place::App => "im",
        };
        let mut hints: HashMap<&str, Value<'_>> = HashMap::from([
            ("desktop-entry", Value::from(crate::DESKTOP_ENTRY)),
            ("category", Value::from(category)),
        ]);
        if note.sound {
            hints.insert("sound-name", Value::from("message-new-email"));
        } else {
            hints.insert("suppress-sound", Value::from(true));
        }
        let arguments = (
            super::super::NAME,
            replaces,
            "postrider",
            note.title.as_str(),
            body.as_str(),
            actions,
            hints,
            -1i32,
        );
        let answer = self
            .bus
            .call_method(Some(SERVICE), PATH, Some(SERVICE), "Notify", &arguments)
            .await?;
        answer.body().deserialize()
    }

    async fn close(&self, id: u32) -> zbus::Result<()> {
        self.bus
            .call_method(
                Some(SERVICE),
                PATH,
                Some(SERVICE),
                "CloseNotification",
                &(id),
            )
            .await
            .map(|_| ())
    }

    async fn capabilities(&self) -> zbus::Result<Vec<String>> {
        let answer = self
            .bus
            .call_method(Some(SERVICE), PATH, Some(SERVICE), "GetCapabilities", &())
            .await?;
        answer.body().deserialize()
    }
}

/// Servers that know markup would take a sender called `<b>` for a tag.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
