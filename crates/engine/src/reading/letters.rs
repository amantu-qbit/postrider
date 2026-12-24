//! What the short messages have in common that reading leads to: who is who, and the way to the outbox.

use super::domains;
use crate::compute::compute;
use crate::outbox::{self, Letter};
use crate::session::Session;
use pr_mime::{AuthServer, Entity, OutgoingHeaders};
use pr_store::StoredMessage;
use pr_types::api::{self, AuthVerdict};
use pr_types::{AccountId, Address, Envelope, Flags, MessageHeaders, MessageId, Result};
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;
use url::Url;

/// Which lines about senders are from the user's own server. `None` if it writes none.
pub(super) fn auth_server(s: &Session, account: AccountId) -> Option<AuthServer> {
    s.account(account).ok()?.auth_server()
}

/// What that server says about the sender.
pub(super) async fn verdict(server: Option<AuthServer>, h: &MessageHeaders) -> Result<AuthVerdict> {
    let headers = h.clone();
    compute(move || pr_mime::auth_verdict(&headers, server.as_ref())).await
}

/// Whether the user has written this from somewhere else: the server has confirmed one of their `own`
/// addresses. What was sent from here, or lies in Sent, the store knows.
pub(super) fn is_confirmed_own(auth: &AuthVerdict, from: &str, own: &HashSet<String>) -> bool {
    auth.dmarc == Some(true) && own.contains(&from.to_lowercase())
}

/// Somebody who has sent a message, as the user's own server has confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Confirmed {
    /// The part of the domain that somebody has registered.
    pub domain: String,
    /// Hosts that the header names: where one can unsubscribe, and where errors go. The words of a message can be
    /// those of a stranger, like a comment that a web site passes on, but the header is made by the sender.
    pub named: Vec<String>,
}

/// Who has sent this. Nothing if everybody can have an address there, because then it says nothing about the
/// sender.
pub(super) async fn confirmed(s: &Session, m: &StoredMessage) -> Result<Option<Confirmed>> {
    let [from] = m.headers.from.as_slice() else {
        return Ok(None);
    };
    let Some(domain) = domains::of(&from.email) else {
        return Ok(None);
    };
    let domain = domains::registered(&domain);
    let auth = verdict(auth_server(s, m.account_id), &m.headers).await?;
    // Without rules of the domain for DMARC there is only the signature, which has to be its own.
    let has_signed = || {
        let signer = auth.signed_by.as_deref().map(domains::registered);
        auth.dmarc.is_none() && auth.dkim == Some(true) && signer == Some(domain)
    };
    let is_confirmed = auth.dmarc == Some(true) || has_signed();
    if !is_confirmed || domains::is_freemail(domain) {
        return Ok(None);
    }
    let pages = m.headers.list_unsubscribe.iter();
    let pages = pages.filter_map(|p| Some(Url::parse(p).ok()?.host_str()?.to_lowercase()));
    let errors = m.headers.return_path.as_deref().and_then(domains::of);
    Ok(Some(Confirmed {
        domain: domain.to_owned(),
        named: pages.chain(errors.map(Cow::into_owned)).collect(),
    }))
}

/// The addresses that an account sends from.
pub(super) async fn own_addresses(s: &Session, account: AccountId) -> Result<Vec<String>> {
    Ok(s.store
        .account(account)
        .await?
        .identities
        .into_iter()
        .map(|i| i.email)
        .collect())
}

/// The identity that this message was sent to.
pub(super) fn invited(account: &api::Account, h: &MessageHeaders) -> Address {
    let recipients =
        h.to.iter()
            .chain(&h.cc)
            .chain(&h.bcc)
            .map(|a| a.email.as_str());
    let recipients = recipients.chain(h.delivered_to.iter().map(String::as_str));
    let all = &account.identities;
    let found = recipients
        .filter_map(|r| all.iter().find(|i| i.email.eq_ignore_ascii_case(r)))
        .chain(all.iter().filter(|i| i.is_default))
        .chain(all.first())
        .next();
    match found {
        Some(i) => Address::new(Some(i.name.as_str()).filter(|n| !n.is_empty()), &i.email),
        None => Address::new(None, &account.email),
    }
}

/// Hand a letter to the outbox. An empty `mail_from` keeps other programs from answering it.
pub(super) async fn post(
    s: &Arc<Session>,
    account_id: AccountId,
    headers: &OutgoingHeaders,
    content: &Entity,
    mail_from: &str,
    keep: bool,
    related: Option<(MessageId, Flags)>,
) -> Result<()> {
    let envelope = Envelope {
        mail_from: mail_from.to_owned(),
        rcpt_to: headers.to.iter().map(|a| a.email.clone()).collect(),
        require_tls: false,
    };
    let message = Arc::new(headers.message(content)?);
    outbox::post(
        s,
        Letter {
            account_id,
            envelope,
            message,
            keep,
            related,
        },
    )
    .await
}
