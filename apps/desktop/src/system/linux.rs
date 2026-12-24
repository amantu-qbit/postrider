//! logind for sleep, NetworkManager for the network, the screen saver for the lock, and the session
//! manager of GNOME, Cinnamon, MATE, Budgie and Xfce for the end of the session. All over D-Bus, and none
//! of them has to exist. Plasma and systemd send a signal at the end.

use super::Event;
use futures_util::{StreamExt as _, future, stream};
use std::time::Duration;
use zbus::message::Type;
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, MatchRule, Message, MessageStream};

const PATIENCE: Duration = Duration::from_secs(5);
/// "The network is there and leads to the internet", in the words of NetworkManager.
const CONNECTED: u32 = 70;

/// Runs for ever. `tell` must not block.
pub async fn watch(tell: impl Fn(Event) + Clone + Send + 'static) {
    future::join4(
        super::signals(tell.clone()),
        computer(tell.clone()),
        screen(tell.clone()),
        session(tell),
    )
    .await;
}

/// The system bus.
async fn computer(tell: impl Fn(Event)) {
    let Ok(bus) = Connection::system().await else {
        return;
    };
    let rules = [
        (
            "org.freedesktop.login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
        ),
        (
            "org.freedesktop.NetworkManager",
            "org.freedesktop.NetworkManager",
            "StateChanged",
        ),
    ];
    let mut signals = stream::SelectAll::new();
    for (sender, interface, member) in rules {
        if let Some(s) = listen(&bus, sender, interface, member).await {
            signals.push(s);
        }
    }
    tracing::debug!(services = signals.len(), "listens to the computer");
    while let Some(message) = signals.next().await {
        let Ok(message) = message else { continue };
        if means_awake(&message) {
            tell(Event::Awake);
        }
    }
}

fn means_awake(message: &Message) -> bool {
    let body = message.body();
    match message.header().member().map(|m| m.as_str()) {
        // `true` before, `false` after.
        Some("PrepareForSleep") => body.deserialize::<bool>().is_ok_and(|before| !before),
        Some("StateChanged") => body
            .deserialize::<u32>()
            .is_ok_and(|state| state == CONNECTED),
        _ => false,
    }
}

async fn listen(
    bus: &Connection,
    sender: &str,
    interface: &str,
    member: &str,
) -> Option<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(sender)
        .ok()?
        .interface(interface)
        .ok()?
        .member(member)
        .ok()?
        .build();
    tokio::time::timeout(
        PATIENCE,
        MessageStream::for_match_rule(rule.into_owned(), bus, Some(8)),
    )
    .await
    .ok()?
    .ok()
}

/// Plasma and others say it under the name that freedesktop.org has given to the matter. GNOME, Cinnamon,
/// MATE and Xfce each have one of their own, so everybody is listened to who has something to say about
/// a screen saver.
async fn screen(tell: impl Fn(Event)) {
    let listen = async {
        let bus = crate::bus::session().await.ok()?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .member("ActiveChanged")
            .ok()?
            .build();
        MessageStream::for_match_rule(rule, bus, Some(8)).await.ok()
    };
    let Ok(Some(mut signals)) = tokio::time::timeout(PATIENCE, listen).await else {
        return;
    };
    while let Some(message) = signals.next().await {
        if message.is_ok_and(|m| means_away(&m)) {
            tell(Event::Away);
        }
    }
}

/// `true` when it is locked. Some say so as soon as it goes dark, and then nobody is there either.
fn means_away(message: &Message) -> bool {
    let header = message.header();
    let is = |name: Option<&str>, wanted: &str| name.is_some_and(|n| n.ends_with(wanted));
    is(header.member().map(|m| m.as_str()), "ActiveChanged")
        && is(header.interface().map(|i| i.as_str()), ".ScreenSaver")
        && message.body().deserialize::<bool>().unwrap_or(false)
}

const MANAGER: &str = "org.gnome.SessionManager";
const CLIENT: &str = "org.gnome.SessionManager.ClientPrivate";

/// Tells the session manager that this program wants to save before the end. Without that, some of
/// them just cut the connection to the display.
async fn session(tell: impl Fn(Event)) {
    let Ok(bus) = crate::bus::session().await else {
        return;
    };
    let register = async {
        let id = std::env::var("DESKTOP_AUTOSTART_ID").unwrap_or_default();
        let us = (crate::DESKTOP_ENTRY, id);
        let answer = bus
            .call_method(
                Some(MANAGER),
                "/org/gnome/SessionManager",
                Some(MANAGER),
                "RegisterClient",
                &us,
            )
            .await
            .ok()?;
        let client: OwnedObjectPath = answer.body().deserialize().ok()?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(MANAGER)
            .ok()?
            .interface(CLIENT)
            .ok()?
            .path(&client)
            .ok()?
            .build();
        Some((
            MessageStream::for_match_rule(rule.into_owned(), bus, Some(8))
                .await
                .ok()?,
            client,
        ))
    };
    let Ok(Some((mut signals, client))) = tokio::time::timeout(PATIENCE, register).await else {
        return;
    };
    while let Some(message) = signals.next().await {
        let Ok(message) = message else { continue };
        match message.header().member().map(|m| m.as_str()) {
            // "May the session end?" Yes. Whether it does comes later.
            Some("QueryEndSession") => {
                let _ = bus
                    .call_method(
                        Some(MANAGER),
                        &client,
                        Some(CLIENT),
                        "EndSessionResponse",
                        &(true, ""),
                    )
                    .await;
            }
            // Answered by disappearing from the bus.
            Some("EndSession" | "Stop") => tell(Event::End),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(
        interface: &str,
        member: &str,
        body: impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    ) -> Message {
        Message::signal("/", interface, member)
            .unwrap()
            .build(&body)
            .unwrap()
    }

    #[test]
    fn a_locked_screen_is_recognised_on_every_desktop() {
        let says = |interface: &str, member: &str, active: bool| {
            means_away(&message(interface, member, active))
        };
        for desktop in ["gnome", "cinnamon", "mate", "xfce", "freedesktop"] {
            let interface = format!("org.{desktop}.ScreenSaver");
            assert!(says(&interface, "ActiveChanged", true), "{desktop}");
            assert!(!says(&interface, "ActiveChanged", false), "{desktop}");
        }
        assert!(!says("org.gnome.Shell", "ActiveChanged", true));
        assert!(!says("org.gnome.ScreenSaver", "WakeUpScreen", true));
        assert!(!means_away(&message(
            "org.gnome.ScreenSaver",
            "ActiveChanged",
            "true"
        )));
    }

    #[test]
    fn only_the_end_of_sleep_and_a_working_network_count() {
        assert!(means_awake(&message(
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            false
        )));
        assert!(!means_awake(&message(
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            true
        )));
        assert!(means_awake(&message(
            "org.freedesktop.NetworkManager",
            "StateChanged",
            70u32
        )));
        assert!(!means_awake(&message(
            "org.freedesktop.NetworkManager",
            "StateChanged",
            20u32
        )));
        assert!(
            !means_awake(&message(
                "org.freedesktop.NetworkManager",
                "StateChanged",
                "70"
            )),
            "not what was agreed"
        );
    }
}
