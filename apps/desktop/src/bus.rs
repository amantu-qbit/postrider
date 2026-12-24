//! The connection to the session bus, shared by everything that talks to the desktop now and then.

use tokio::sync::OnceCell;
use zbus::Connection;

/// Connects at the first call. Fails where there is no desktop session.
pub async fn session() -> zbus::Result<&'static Connection> {
    static SESSION: OnceCell<Connection> = OnceCell::const_new();
    SESSION.get_or_try_init(Connection::session).await
}
