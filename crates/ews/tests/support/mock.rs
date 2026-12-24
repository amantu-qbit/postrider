//! The scenarios with our own server.

use super::{PASSWORD, Quirks, User};
use pr_ews::mock::{EwsServer, Mailbox};
use pr_net::{NetContext, NetOptions};

pub fn user(server: &EwsServer, name: &str) -> User {
    let mailbox: Mailbox = server.user(&format!("{name}@example.org"));
    User {
        address: mailbox.address(),
        password: PASSWORD.into(),
        url: server.url(),
        net: NetContext::new(NetOptions::default()).unwrap(),
        deliver: Box::new(move |message| {
            mailbox.deliver(message.to_owned());
        }),
        quirks: Quirks::default(),
    }
}

/// A server that keeps every request for [`check`].
pub async fn start() -> EwsServer {
    let server = EwsServer::start().await;
    server.record();
    server
}

/// Fails if a client has sent something that it should not.
pub fn check_only(server: &EwsServer) {
    let violations = server.violations();
    assert!(violations.is_empty(), "{violations:#?}");
}

/// The same, and compares the requests with the schema of Exchange itself.
pub fn check(server: &EwsServer) {
    check_only(server);
    let requests = server.record();
    assert!(!requests.is_empty());
    super::xsd::validate(&requests);
}
