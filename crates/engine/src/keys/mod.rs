//! Keys: finding, choosing, making and exchanging them, and everything that is signed or encrypted.
//!
//! Encryption works without the user managing keys. Everybody's keys arrive with their mail
//! ([`learn`](self::learn())) or are asked for at their provider ([`lookup`](self::lookup())), and are stored
//! as unverified. Which one is used is decided anew each time by [`pr_crypto::choose`], by what speaks for each
//! and then in the order in which they turned up, so that no key that arrives by itself can take the place of
//! one that the user decided for, or of another for which as much speaks. What speaks for a key does so for
//! one address: see [`pr_store::KeyName`].
//!
//! The user's own private keys are kept in memory from the first message that needs one until the data is
//! closed ([`ring`]). Changes to keys happen one after the other and always to the end ([`ring::change`]).
//!
//! Addresses are compared in the form in which keys list them, see [`canonical`].

mod authorities;
mod learn;
mod lookup;
mod manage;
mod open;
mod protect;
mod recipients;
mod ring;
#[cfg(test)]
mod tests;
mod transfer;

pub(crate) use protect::{Copies, Wish};

use crate::session::Session;
use bytes::Bytes;
use pr_crypto::pgp::Segment;
use pr_mime::{Entity, Protection};
use pr_types::api::{
    ExportKeyReq, ExportKeyRes, GenerateKeyReq, Identity, ImportKeyReq, ImportKeyRes, Key,
    KeyExpiryReq, KeyRef, LookupKeyReq, RecipientCheck, RecipientCheckReq, RevokeKeyReq, Security,
    SetTrustReq,
};
use pr_types::{Error, MessageHeaders, Result, Timestamp};
use std::sync::Arc;

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    ring: ring::Ring,
    lookups: lookup::Lookups,
    /// An authority that only tests trust.
    #[cfg(test)]
    pub(crate) authority: std::sync::Mutex<Vec<Vec<u8>>>,
}

/// What became of a message that is signed or encrypted.
pub(crate) struct Opened {
    pub show: Show,
    /// Complete: who signed, whether that is the sender, what went wrong.
    pub security: Security,
}

/// What to show of it.
pub(crate) enum Show {
    /// The message as it is. Also if it could not be opened.
    Message,
    /// This instead: a MIME entity with headers of its own, for [`pr_mime::parse_message`]. If that finds
    /// something signed or encrypted in there, it is not to be opened again: what counts has been looked at,
    /// and what is encrypted further down is an attachment.
    Entity(Bytes),
    /// These pieces of text instead of the part that contained them.
    Pieces { part: String, pieces: Vec<Segment> },
}

/// Decrypt a message and check its signature, as far as `protection` says that it has one. Never
/// fails: what went wrong is in the answer. `raw` is the complete message and `headers` its own.
///
/// Asks nobody on the network (X3). It may take as long as a large message needs, on another thread.
///
/// With `learn`, a message with a good signature leaves keys behind, as unverified: the certificate of the
/// signer, for the address in From, and, if the message was encrypted, those that it says belong to the
/// others in To and Cc. They are stored after the answer. That is not for messages in Junk, for those that the
/// user wrote themselves, or for one inside another message, whose headers say whatever the outer sender
/// likes.
pub(crate) async fn open(
    s: &Arc<Session>,
    headers: &MessageHeaders,
    raw: Bytes,
    protection: &Protection,
    learn: bool,
) -> Opened {
    open::open(s, headers, raw, protection, learn).await
}

/// New mail has arrived: remember the keys that came along in its headers. The time is when the server
/// received it. Costs next to nothing if there are none.
///
/// Leave out what is in Junk, which cannot be seen here.
pub(crate) async fn learn(s: &Arc<Session>, mail: Vec<(MessageHeaders, Timestamp)>) -> Result<()> {
    learn::learn(s, mail).await
}

/// Sign a message, encrypt it, both or neither. If it cannot be encrypted to everybody, nothing comes
/// back but an error, whose detail says who is in the way (O5).
pub(crate) async fn protect(
    s: &Arc<Session>,
    me: &Identity,
    content: Entity,
    wish: Wish,
) -> Result<Copies> {
    protect::protect(s, me, content, wish).await.map_err(tidied)
}

/// A draft that will be encrypted, for the server: encrypted to nobody but its author. `None` if there is
/// no key for that, and then it has to stay on this device (X8).
pub(crate) async fn protect_draft(
    s: &Arc<Session>,
    me: &Identity,
    content: Entity,
) -> Result<Option<Entity>> {
    protect::protect_draft(s, me, content).await.map_err(tidied)
}

/// Value of the `Autocrypt` header for mail from this identity. `None` if it has no key that works.
pub(crate) async fn autocrypt(s: &Arc<Session>, me: &Identity) -> Result<Option<String>> {
    protect::autocrypt(s, me).await.map_err(tidied)
}

/// The data is about to be closed.
pub(crate) fn forget(s: &Session) {
    s.keys.ring.forget();
    s.keys.lookups.forget();
}

/// `compose.check_recipients`
pub(crate) async fn check_recipients(
    s: &Arc<Session>,
    req: RecipientCheckReq,
) -> Result<Vec<RecipientCheck>> {
    recipients::check(s, req).await
}

/// `keys.list`
pub(crate) async fn list(s: &Arc<Session>) -> Result<Vec<Key>> {
    manage::list(s).await
}

/// `keys.generate`
pub(crate) async fn generate(s: &Arc<Session>, req: GenerateKeyReq) -> Result<Key> {
    manage::generate(s, req).await.map_err(tidied)
}

/// `keys.import`
pub(crate) async fn import(s: &Arc<Session>, req: ImportKeyReq) -> Result<ImportKeyRes> {
    transfer::import(s, req).await.map_err(tidied)
}

/// `keys.export`
pub(crate) async fn export(s: &Arc<Session>, req: ExportKeyReq) -> Result<ExportKeyRes> {
    transfer::export(s, req).await.map_err(tidied)
}

/// `keys.set_trust`
pub(crate) async fn set_trust(s: &Arc<Session>, req: SetTrustReq) -> Result<()> {
    manage::set_trust(s, req).await
}

/// `keys.delete`
pub(crate) async fn delete(s: &Arc<Session>, req: KeyRef) -> Result<()> {
    manage::delete(s, req).await
}

/// `keys.lookup`
pub(crate) async fn lookup(s: &Arc<Session>, req: LookupKeyReq) -> Result<Vec<Key>> {
    lookup::now(s, req).await.map_err(tidied)
}

/// `keys.set_expiry`
pub(crate) async fn set_expiry(s: &Arc<Session>, req: KeyExpiryReq) -> Result<Key> {
    manage::set_expiry(s, req).await.map_err(tidied)
}

/// `keys.revoke`
pub(crate) async fn revoke(s: &Arc<Session>, req: RevokeKeyReq) -> Result<Key> {
    manage::revoke(s, req).await.map_err(tidied)
}

/// An address as keys list it: in lower case, the domain in Unicode. The same as in `pr-crypto`, which does
/// not offer it.
fn canonical(email: &str) -> String {
    let email = email.trim();
    match email.rsplit_once('@') {
        Some((local, domain)) => format!(
            "{}@{}",
            local.to_lowercase(),
            idna::domain_to_unicode(domain).0
        ),
        None => email.to_lowercase(),
    }
}

/// `pr-crypto` ends its messages with a full stop. In the interface a single sentence has none, so that
/// it can go on after it.
fn tidied(mut e: Error) -> Error {
    if e.message.ends_with('.') && !e.message.contains(". ") {
        e.message.pop();
    }
    e
}

/// All identities of all accounts.
async fn identities(s: &Session) -> Result<Vec<Identity>> {
    Ok(s.store
        .accounts()
        .await?
        .into_iter()
        .flat_map(|a| a.identities)
        .collect())
}
