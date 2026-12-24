//! What the unit tests of this crate share.

#[path = "../tests/common/script.rs"]
mod script;
#[path = "../tests/common/store.rs"]
#[expect(dead_code, reason = "most of it is for the tests against real servers")]
mod store;

pub(crate) use script::Scripted;
pub(crate) use store::Store;

use crate::session::Connector;
use pr_net::{NetContext, NetOptions};
use pr_types::{AuthMethod, Credential, CredentialSource, ServerConfig, StaticCredential, TlsMode};
use std::sync::Arc;

pub(crate) fn password(p: &str) -> Arc<dyn CredentialSource> {
    Arc::new(StaticCredential(Credential::Password(p.to_owned().into())))
}

/// Connects to a scripted server as `joe`.
pub(crate) fn connector(port: u16, credentials: Arc<dyn CredentialSource>) -> Connector {
    connector_for("joe", port, credentials)
}

pub(crate) fn connector_for(
    user: &str,
    port: u16,
    credentials: Arc<dyn CredentialSource>,
) -> Connector {
    let server = ServerConfig {
        host: "127.0.0.1".into(),
        port,
        tls: TlsMode::None,
        username: user.into(),
        auth: AuthMethod::Auto,
    };
    Connector::new(
        NetContext::new(NetOptions::default()).expect("a context"),
        server,
        credentials,
    )
}
