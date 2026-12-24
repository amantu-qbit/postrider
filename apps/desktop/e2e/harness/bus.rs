//! Stand-ins for the programs a desktop normally has on its message buses.

use super::until;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, connection, interface};

const NOTIFICATIONS: &str = "/org/freedesktop/Notifications";
const WATCHER: &str = "/StatusNotifierWatcher";
const CLIENT: &str = "/org/gnome/SessionManager/Client1";

/// What there is on the desktop.
pub struct Choice {
    pub tray: bool,
    pub notifications: bool,
    /// Whether they have buttons.
    pub actions: bool,
    /// GNOME's, which asks programs before it ends the session.
    pub session_manager: bool,
    /// A keychain that is open, as after logging in with a password. Without one the interface begins
    /// with a question for a passphrase.
    pub keychain: bool,
}

impl Default for Choice {
    fn default() -> Self {
        Self {
            tray: true,
            notifications: true,
            actions: true,
            session_manager: false,
            keychain: true,
        }
    }
}

/// A notification as it was sent.
#[derive(Debug, Clone)]
pub struct Shown {
    pub id: u32,
    pub replaces: u32,
    pub title: String,
    pub body: String,
    pub actions: Vec<String>,
    pub hints: Vec<String>,
}

type Log<T> = Arc<Mutex<Vec<T>>>;

pub struct StandIns {
    runtime: Runtime,
    session: Connection,
    system: Connection,
    notifications: Log<Shown>,
    closed: Log<u32>,
    items: Log<String>,
    clients: Log<String>,
}

struct Notifications {
    shown: Log<Shown>,
    closed: Log<u32>,
    actions: bool,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[expect(clippy::too_many_arguments, reason = "the standard says so")]
    fn notify(
        &self,
        _app: String,
        replaces: u32,
        _icon: String,
        title: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _timeout: i32,
    ) -> u32 {
        let mut shown = self.shown.lock().unwrap();
        let id = if replaces > 0 {
            replaces
        } else {
            100 + shown.len() as u32
        };
        shown.push(Shown {
            id,
            replaces,
            title,
            body,
            actions,
            hints: hints.into_keys().collect(),
        });
        id
    }
    fn get_capabilities(&self) -> Vec<&'static str> {
        if self.actions {
            vec!["body", "body-markup", "actions"]
        } else {
            vec!["body"]
        }
    }
    fn close_notification(&self, id: u32) {
        self.closed.lock().unwrap().push(id);
    }
    #[zbus(signal)]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action: &str)
    -> zbus::Result<()>;
    #[zbus(signal)]
    async fn activation_token(
        emitter: &SignalEmitter<'_>,
        id: u32,
        token: &str,
    ) -> zbus::Result<()>;
}

struct Watcher(Log<String>);

#[interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(&self, _service: String, #[zbus(header)] header: Header<'_>) {
        self.0
            .lock()
            .unwrap()
            .push(header.sender().unwrap().to_string());
    }
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
}

struct Mute;

#[interface(name = "org.freedesktop.Secret.Service")]
impl Mute {
    async fn open_session(
        &self,
        _algorithm: String,
        _input: OwnedValue,
    ) -> (OwnedValue, OwnedObjectPath) {
        std::future::pending().await
    }
}

struct SessionManager(Log<String>);

#[interface(name = "org.gnome.SessionManager")]
impl SessionManager {
    fn register_client(&self, app: String, _startup_id: String) -> OwnedObjectPath {
        self.0.lock().unwrap().push(app);
        ObjectPath::from_static_str_unchecked(CLIENT).into()
    }
}

struct SessionClient(Log<String>);

#[interface(name = "org.gnome.SessionManager.ClientPrivate")]
impl SessionClient {
    fn end_session_response(&self, ok: bool, _reason: String) {
        self.0.lock().unwrap().push(format!("may end: {ok}"));
    }
    #[zbus(signal)]
    async fn query_end_session(emitter: &SignalEmitter<'_>, flags: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn end_session(emitter: &SignalEmitter<'_>, flags: u32) -> zbus::Result<()>;
}

impl StandIns {
    pub fn start(dir: &Path, choice: &Choice) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (notifications, closed, items, clients) = (
            Log::default(),
            Log::default(),
            Log::default(),
            Log::default(),
        );
        let connect = |bus: &str| {
            connection::Builder::address(format!("unix:path={}", dir.join(bus).display()).as_str())
                .unwrap()
        };
        let (session, system) = runtime.block_on(async {
            let mut session = connect("session");
            if choice.notifications {
                let service = Notifications {
                    shown: notifications.clone(),
                    closed: closed.clone(),
                    actions: choice.actions,
                };
                session = session
                    .serve_at(NOTIFICATIONS, service)
                    .unwrap()
                    .name("org.freedesktop.Notifications")
                    .unwrap();
            }
            if choice.session_manager {
                session = session
                    .serve_at("/org/gnome/SessionManager", SessionManager(clients.clone()))
                    .and_then(|s| s.serve_at(CLIENT, SessionClient(clients.clone())))
                    .and_then(|s| s.name("org.gnome.SessionManager"))
                    .unwrap();
            }
            (
                session.build().await.unwrap(),
                connect("system").build().await.unwrap(),
            )
        });
        let stand_ins = Self {
            runtime,
            session,
            system,
            notifications,
            closed,
            items,
            clients,
        };
        if choice.tray {
            stand_ins.show_trays();
        }
        stand_ins
    }

    /// Everything that was shown so far.
    pub fn notifications(&self) -> Vec<Shown> {
        self.notifications.lock().unwrap().clone()
    }

    /// Wait until this many have been shown, and return the last one.
    #[track_caller]
    pub fn notification(&self, count: usize) -> Shown {
        until("a notification", || {
            (self.notifications().len() >= count).then(|| self.notifications().pop())?
        })
    }

    pub fn closed_notifications(&self) -> Vec<u32> {
        self.closed.lock().unwrap().clone()
    }

    /// `default` is the notification itself.
    pub fn click_notification(&self, id: u32, action: &str) {
        self.runtime.block_on(async {
            let emitter = SignalEmitter::new(&self.session, NOTIFICATIONS).unwrap();
            Notifications::activation_token(&emitter, id, "token")
                .await
                .unwrap();
            Notifications::action_invoked(&emitter, id, action)
                .await
                .unwrap();
        });
    }

    /// Something that shows tray icons starts.
    pub fn show_trays(&self) {
        self.runtime.block_on(async {
            self.session
                .object_server()
                .at(WATCHER, Watcher(self.items.clone()))
                .await
                .unwrap();
            self.session
                .request_name("org.kde.StatusNotifierWatcher")
                .await
                .unwrap();
        });
    }

    /// And ends.
    pub fn hide_trays(&self) {
        self.items.lock().unwrap().clear();
        self.runtime.block_on(async {
            self.session
                .release_name("org.kde.StatusNotifierWatcher")
                .await
                .unwrap();
            self.session
                .object_server()
                .remove::<Watcher, _>(WATCHER)
                .await
                .unwrap();
        });
    }

    /// How many icons have appeared so far.
    pub fn icons(&self) -> usize {
        self.items.lock().unwrap().len()
    }

    /// The program's icon, as its address on the bus.
    #[track_caller]
    pub fn tray(&self) -> String {
        until("the tray icon", || {
            self.items.lock().unwrap().last().cloned()
        })
    }

    /// A left click on the icon.
    #[track_caller]
    pub fn click_tray(&self) {
        self.call(
            &self.tray(),
            "/StatusNotifierItem",
            "org.kde.StatusNotifierItem",
            "Activate",
            &(0, 0),
        );
    }

    /// The labels in its menu, and what to click for them.
    #[track_caller]
    pub fn tray_menu(&self) -> Vec<(String, i32)> {
        type Layout = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);
        let answer = self.call(
            &self.tray(),
            "/MenuBar",
            "com.canonical.dbusmenu",
            "GetLayout",
            &(0, -1, Vec::<&str>::new()),
        );
        let (_, (_, _, children)): (u32, Layout) = answer.body().deserialize().unwrap();
        let read = |child: OwnedValue| {
            let (id, mut properties, _): Layout = child.try_into().unwrap();
            Some((String::try_from(properties.remove("label")?).ok()?, id))
        };
        children.into_iter().filter_map(read).collect()
    }

    #[track_caller]
    pub fn choose_in_tray(&self, label: &str) {
        let id = self
            .tray_menu()
            .into_iter()
            .find(|(l, _)| l == label)
            .unwrap_or_else(|| panic!("no {label}"))
            .1;
        self.call(
            &self.tray(),
            "/MenuBar",
            "com.canonical.dbusmenu",
            "Event",
            &(id, "clicked", Value::from(0), 0u32),
        );
    }

    /// The text under the icon.
    #[track_caller]
    pub fn tray_text(&self) -> String {
        let arguments = ("org.kde.StatusNotifierItem", "ToolTip");
        let answer = self.call(
            &self.tray(),
            "/StatusNotifierItem",
            "org.freedesktop.DBus.Properties",
            "Get",
            &arguments,
        );
        let value: OwnedValue = answer.body().deserialize().unwrap();
        type Picture = (i32, i32, Vec<u8>);
        type ToolTip = (String, Vec<Picture>, String, String);
        let tip: ToolTip = value.try_into().unwrap();
        tip.3
    }

    /// Take the place of the keychain and never answer.
    pub fn pretend_to_be_a_keychain(&self) {
        self.runtime.block_on(async {
            self.session
                .object_server()
                .at("/org/freedesktop/secrets", Mute)
                .await
                .unwrap();
            self.session
                .request_name("org.freedesktop.secrets")
                .await
                .unwrap();
        });
    }

    /// Somebody wants to log out. Waits until the program has agreed.
    #[track_caller]
    pub fn ask_to_end_session(&self) {
        until("the program to register", || {
            self.clients
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == "Postrider")
                .then_some(())
        });
        self.runtime.block_on(async {
            SessionClient::query_end_session(
                &SignalEmitter::new(&self.session, CLIENT).unwrap(),
                0,
            )
            .await
            .unwrap();
        });
        until("the program's consent", || {
            self.clients
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == "may end: true")
                .then_some(())
        });
    }

    pub fn end_session(&self) {
        self.runtime.block_on(async {
            SessionClient::end_session(&SignalEmitter::new(&self.session, CLIENT).unwrap(), 0)
                .await
                .unwrap();
        });
    }

    /// Send a signal on the system bus under the name of the service it normally comes from.
    pub fn system_signal(
        &self,
        name: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: impl serde::Serialize + zbus::zvariant::DynamicType,
    ) {
        self.runtime.block_on(async {
            self.system.request_name(name).await.unwrap();
            self.system
                .emit_signal(None::<&str>, path, interface, member, &body)
                .await
                .unwrap();
        });
    }

    /// The desktop says that the screen is locked, or free again. Each desktop has a name of its own for it.
    pub fn lock_screen(&self, interface: &str, locked: bool) {
        self.runtime
            .block_on(self.session.emit_signal(
                None::<&str>,
                "/org/freedesktop/ScreenSaver",
                interface,
                "ActiveChanged",
                &locked,
            ))
            .unwrap();
    }

    #[track_caller]
    fn call(
        &self,
        to: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) -> zbus::Message {
        self.runtime
            .block_on(
                self.session
                    .call_method(Some(to), path, Some(interface), member, body),
            )
            .unwrap()
    }
}
