//! Accounts: finding out how to connect, signing in, changing and removing them.
//!
//! Every change of an account has two halves. First everything is tried, with the settings and passwords
//! that the user has entered, while nothing is stored and a running account goes on as before; this can
//! take half a minute, and the user can give it up at any moment ([`checks`]). Then it is stored and the
//! account starts again, which takes a moment, and cannot be interrupted any more: it runs in
//! [`Session::finish`], with the right to change accounts ([`Changing`](crate::session::Changing)).
//!
//! A password is only ever sent to the server it was entered for ([`servers::Door`]), and connections that
//! were made for the check are the ones the account goes on with.

mod add;
pub(crate) mod certificates;
mod checks;
pub(crate) mod oauth;
mod proxy;
mod remove;
pub(crate) mod servers;
#[cfg(test)]
mod tests;
mod update;
mod verify;

use crate::account::Register;
use crate::session::Session;
use pr_discover::SystemDns;
use pr_types::Result;
use pr_types::api::{
    Account, AccountRef, AddAccountReq, BridgeSearch, DiscoverReq, Discovery, FindBridgeReq,
    OAuthClient, OAuthFlowRef, OAuthProviderInfo, OAuthStartReq, OAuthStartRes, ProxySettings,
    TrustCertificateReq, UpdateAccountReq,
};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    checks: checks::Running,
    flows: oauth::Flows,
    shown: certificates::Shown,
    /// Of all accounts that sign in through the browser.
    pub tokens: Register,
    /// The same for calendars, where they have a sign-in of their own.
    pub calendar_tokens: Register,
    /// Held for reading as long as the mail of a removed account is being deleted, and for writing to accept a
    /// certificate: the last step of the one forgets what was accepted for servers that nobody needs any
    /// more, and it could be for a new account at the same place. Taken before the right to change accounts.
    deleting: RwLock<()>,
    /// Held while the exceptions in the store become those of the network.
    applying: Mutex<()>,
}

impl Memory {
    /// The session is about to end.
    pub fn give_up(&self) {
        self.checks.cancel();
        self.end_sign_ins();
    }
    /// Whoever comes back from the browser is too late, and what came back is forgotten. The answer is the
    /// sign-ins for which the interface is still waiting.
    pub fn end_sign_ins(&self) -> Vec<String> {
        self.flows.end_all()
    }
}

/// Before the first account starts: put in order what a crash has left behind.
pub(crate) async fn tidy_up(s: &Session) -> Result<()> {
    add::finish_what_was_interrupted(s).await?;
    certificates::forget_unused(s).await
}

/// All client ids there are. The user's come first, so that they replace those of this build.
pub(crate) fn clients(s: &Session) -> Vec<OAuthClient> {
    s.settings()
        .oauth_clients
        .iter()
        .chain(&s.options.oauth_clients)
        .cloned()
        .chain(pr_discover::shipped_clients())
        .collect()
}

/// `settings.try_proxy`
pub(crate) async fn try_proxy(s: &Arc<Session>, req: ProxySettings) -> Result<()> {
    proxy::check(s, req).await
}

/// `accounts.discover`
pub(crate) async fn discover(s: &Arc<Session>, req: DiscoverReq) -> Result<Discovery> {
    let check = s.setup.checks.begin();
    let email = servers::address(&req.email)?;
    // Read anew each time, because a laptop changes networks. If it is not known whom this computer asks for
    // names, there is still the table, there are the files that providers publish, and the usual names.
    let dns = SystemDns::new();
    check
        .run(pr_discover::discover(&s.net(), &dns, &email, &clients(s)))
        .await
}

/// `accounts.find_bridge`
pub(crate) async fn find_bridge(s: &Arc<Session>, req: FindBridgeReq) -> Result<BridgeSearch> {
    let net = s.net();
    let found = pr_discover::find_bridge(&net, req.imap_port, req.smtp_port).await;
    let mut search = found.search;
    if let Some((error, imap)) = found.untrusted.zip(search.imap.as_ref()) {
        // From here on `accounts.trust_certificate` knows it.
        let server = servers::Endpoint::new("127.0.0.1", imap.port);
        let judged = certificates::judge(s, &net, server.as_ref(), error).await;
        search.certificate = judged.certificate.map(|c| *c);
    }
    Ok(search)
}

/// `accounts.add`
pub(crate) async fn add(s: &Arc<Session>, req: AddAccountReq) -> Result<Account> {
    add::add(s, req).await
}

/// `accounts.update`
pub(crate) async fn update(s: &Arc<Session>, req: UpdateAccountReq) -> Result<Account> {
    update::update(s, req).await
}

/// `accounts.remove`
pub(crate) async fn remove(s: &Arc<Session>, req: AccountRef) -> Result<()> {
    remove::remove(s, req.account_id).await
}

/// `accounts.oauth_start`
pub(crate) async fn oauth_start(s: &Arc<Session>, req: OAuthStartReq) -> Result<OAuthStartRes> {
    oauth::start(s, req).await
}

/// `accounts.oauth_providers`
pub(crate) async fn oauth_providers(s: &Arc<Session>) -> Result<Vec<OAuthProviderInfo>> {
    Ok(pr_discover::oauth_providers(&clients(s)))
}

/// `accounts.cancel_setup`
pub(crate) async fn cancel(s: &Arc<Session>) -> Result<()> {
    s.setup.checks.cancel();
    Ok(())
}

/// `accounts.oauth_cancel`
pub(crate) async fn oauth_cancel(s: &Arc<Session>, req: OAuthFlowRef) -> Result<()> {
    oauth::cancel(s, &req.flow);
    Ok(())
}

/// `accounts.trust_certificate`
pub(crate) async fn trust_certificate(s: &Arc<Session>, req: TrustCertificateReq) -> Result<()> {
    certificates::trust(s, req).await
}
