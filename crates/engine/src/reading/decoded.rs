//! A message the way a reader gets it: whole, decrypted, and with what is known about its author.
//!
//! Showing, printing, answering, forwarding, saving a file from it: all of that starts with
//! [`decoded`], so that there is one place where it is decided what a message says and how far it can
//! be trusted. The way there depends on the message.
//!
//! * Of an ordinary one the text is in the store, or gets there first. Files stay where they are.
//! * What is signed or encrypted is read from the complete message, and by [`keys::open`]. What
//!   comes out of an encryption stays in here: not even the encrypted store gets to see it, because
//!   from there it would find its way into the index and into answers (X7, X8).
//! * A message that is attached to another one is cut out of it, see [`attached`](super::attached).
//! * A message that makes one of our parsers panic is unreadable, and stays so until there is another
//!   version of the program. Its source and the files that the server can single out are not affected.

use super::correspondents::{self, Correspondents};
use super::latest::Latest;
use super::pieces::{Layout, Piece, block, lay_out};
use super::share::Alone;
use super::{facts, letters, marks, parts, sealed};
use crate::account::read;
use crate::compute::compute;
use crate::keys::{self, Show};
use crate::session::Session;
use bytes::Bytes;
use pr_mime::Protection;
use pr_store::StoredMessage;
use pr_types::api::{CryptoScheme, Security, SignatureState};
use pr_types::{
    AccountId, Error, ErrorKind, Flags, MessageHeaders, MessageId, PartRole, RemotePart, Result,
    Timestamp,
};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

/// A larger message is kept on the disk, but not taken apart.
pub(super) const MAX_WHOLE: u64 = 64 << 20;
/// Messages that were read lately, all together.
const KEEP: usize = 16 << 20;
/// A complete message up to this size stays at hand, so that its pictures need not be cut out of a
/// file one by one.
const KEEP_WHOLE: usize = 4 << 20;
/// From an older message no key is learned. The first key of an address is the one that is used (X9), so one that its
/// owner has replaced long ago would stand in the way of the right one.
const FRESH: Timestamp = 365 * 86_400;

/// See the [module](self).
pub(crate) struct Decoded {
    pub id: MessageId,
    pub account_id: AccountId,
    /// When the server got it.
    pub received_at: Timestamp,
    /// Those that everybody on the way could read and change. An encrypted message has its real subject in
    /// `protected_subject`.
    pub headers: MessageHeaders,
    /// Who wrote it and to whom. An answer goes only to these, and never to anybody because of `headers`.
    pub correspondents: Correspondents,
    /// Set if it says something else than the one in `headers`. If the message was encrypted, it may
    /// go neither to the store nor to a server.
    pub protected_subject: Option<String>,
    /// In the order of the message. An encrypted block that was left closed is one of them, too.
    pub parts: Vec<RemotePart>,
    /// What the server calls some of them, and what they are called here. Lists show the names of the
    /// server, before anybody has opened the message.
    aliases: Vec<(String, String)>,
    pub text: Option<String>,
    /// As it came: not cleaned yet.
    pub html: Option<String>,
    pub calendar: Option<String>,
    /// Texts were cut because of their length.
    pub truncated: bool,
    pub security: Security,
    /// Text with PGP blocks in it, taken apart. `text` is then all of it in one, and there is no
    /// `html`.
    pub pieces: Vec<Piece>,
    /// Why there is nothing to show.
    pub unreadable: Option<Error>,
    /// Do not keep it: next time there may be more to say about it.
    passing: bool,
    /// The message the parts were cut from, if it is here.
    pub(super) whole: Option<Bytes>,
    /// Blocks that were left closed, by the id of their part.
    pub(super) closed: Vec<(String, Bytes)>,
    /// Parts that are shown in the text. Known once it was rendered.
    pub(super) shown: OnceLock<Vec<String>>,
}

impl Decoded {
    /// Nothing from it may be written to the store, or sent anywhere in clear.
    pub fn is_private(&self) -> bool {
        self.security.encrypted
    }

    pub fn subject(&self) -> &str {
        self.protected_subject
            .as_deref()
            .unwrap_or(&self.headers.subject)
    }

    pub fn part(&self, id: &str) -> Option<&RemotePart> {
        let named = |id: &str| self.parts.iter().find(|p| p.id == id);
        named(id).or_else(|| named(&self.aliases.iter().find(|(theirs, _)| theirs == id)?.1))
    }

    /// A block of inline PGP that was left closed. It exists only here.
    pub(super) fn is_closed_block(&self, id: &str) -> bool {
        self.closed.iter().any(|(block, _)| block == id)
    }

    fn weight(&self) -> usize {
        let len = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        let pieces = self.pieces.iter().map(|p| match p {
            Piece::Loose(text) | Piece::Protected { text, .. } => text.len(),
            Piece::Closed => 0,
        });
        // Headers and the list of parts, roughly.
        let rest = 2000 + self.parts.len() * 200 + 2 * self.correspondents.weight();
        let closed = self.closed.iter().map(|(_, data)| data.len());
        len(&self.text)
            + len(&self.html)
            + len(&self.calendar)
            + self.whole.as_ref().map_or(0, Bytes::len)
            + pieces.chain(closed).sum::<usize>()
            + rest
    }

    /// Without its content.
    fn empty(m: &StoredMessage) -> Self {
        Self {
            id: m.id,
            account_id: m.account_id,
            received_at: m.received_at,
            headers: m.headers.clone(),
            correspondents: Correspondents::outside(&m.headers),
            parts: m.parts.clone(),
            ..Self::blank()
        }
    }

    fn blank() -> Self {
        Self {
            id: MessageId(0),
            account_id: AccountId(0),
            received_at: 0,
            headers: MessageHeaders::default(),
            correspondents: Correspondents::default(),
            protected_subject: None,
            parts: Vec::new(),
            aliases: Vec::new(),
            text: None,
            html: None,
            calendar: None,
            truncated: false,
            security: Security::default(),
            pieces: Vec::new(),
            unreadable: None,
            passing: false,
            whole: None,
            closed: Vec::new(),
            shown: OnceLock::new(),
        }
    }

    fn unreadable(m: &StoredMessage, why: Error) -> Self {
        Self {
            unreadable: Some(why),
            ..Self::empty(m)
        }
    }

    /// Whether there is anything to read in it.
    fn has_text(&self) -> bool {
        [&self.text, &self.html]
            .into_iter()
            .flatten()
            .any(|t| !t.trim().is_empty())
    }

    fn set_body(&mut self, b: pr_mime::Body) {
        (self.text, self.html, self.calendar, self.truncated) =
            (b.text, b.html, b.calendar, b.truncated);
    }
}

/// The messages that were read last.
pub(super) type Recent = Latest<MessageId, Arc<Decoded>>;

pub(super) fn recent() -> Recent {
    Latest::new(KEEP)
}

/// The message, from memory if it was read lately. Waits for the text if that is not here yet.
///
/// An error says that it could not be had this time. A message that nobody can read is no error, see
/// [`Decoded::unreadable`].
pub(crate) async fn decoded(s: &Arc<Session>, id: MessageId) -> Result<Arc<Decoded>> {
    if let Some(d) = s.reading.recent.get(&id) {
        return Ok(d);
    }
    let session = s.clone();
    let work = async move {
        let era = session.reading.recent.era();
        let d = Arc::new(decode(&session, id).await?);
        if !d.passing {
            session.reading.recent.put(id, d.clone(), d.weight(), era);
        }
        Ok(d)
    };
    s.reading
        .decoding
        .get(&s.tasks, id, Alone::Finish, work)
        .await
}

/// The same without keeping it, for those who only want to know something about it. It leaves its place in memory
/// to what the user reads.
pub(super) async fn pass(s: &Arc<Session>, id: MessageId) -> Result<Arc<Decoded>> {
    match s.reading.recent.peek(&[id]).pop().flatten() {
        Some(d) => Ok(d),
        None => decode(s, id).await.map(Arc::new),
    }
}

async fn decode(s: &Arc<Session>, id: MessageId) -> Result<Decoded> {
    if let Some((of, part)) = s.reading.attached.place(id) {
        return inside(s, id, of, &part).await;
    }
    let era = s.reading.recent.era();
    let mut m = s.store.message(id).await?;
    if let Some(why) = marks::unreadable(s, &m).await? {
        return Ok(Decoded::unreadable(&m, why));
    }
    if !m.body_ready {
        // It would be fetched again only to find out the same.
        if s.store
            .raw(id)
            .await?
            .is_some_and(|raw| raw.len() > MAX_WHOLE)
        {
            return Ok(Decoded::unreadable(&m, too_large()));
        }
        match s.account(m.account_id)?.text(s, id).await {
            Ok(()) => m = s.store.message(id).await?,
            Err(e) => return cannot(s, &m, e).await,
        }
    }
    keep_key(s, &m);
    let body = s.store.body(id).await?.unwrap_or_default();
    let mut out = Decoded::empty(&m);
    // Another device may be writing it still.
    out.passing = m.flags.contains(Flags::DRAFT);
    let armored = body.text.as_deref().is_some_and(has_armor);
    let mime = read::is_protected(&m.headers, &m.parts);
    (out.text, out.html, out.calendar, out.truncated) =
        (body.text, body.html, body.calendar, body.truncated);
    if is_hollow(&m) && !out.has_text() {
        look_inside(s, &m, &mut out).await?;
    }
    if !mime && !armored {
        return Ok(out);
    }
    let opened = async {
        let raw = parts::complete(s, &m).await?.read(MAX_WHOLE).await?;
        // Nothing is learned about keys from junk, or from what the user wrote themselves.
        let fact = facts::of(s, &m).await?;
        open(s, raw, !fact.junk && !fact.outgoing, &mut out).await
    };
    let opened = opened.await;
    match opened {
        Ok(()) => {
            sealed::note(s, &m, &out, era);
            Ok(out)
        }
        Err(e) if is_only_a_proof_missing(&mut out, &e) => Ok(out),
        Err(e) => cannot(s, &m, e).await,
    }
}

/// It is said to consist of several parts, and there is nothing in any of them. The program that wrote it has
/// not told where they begin, or told it wrong, and many servers give up on that.
fn is_hollow(m: &StoredMessage) -> bool {
    let kind = m.headers.content_type.as_deref().unwrap_or_default();
    kind.starts_with("multipart/") && m.parts.iter().all(|p| p.size == 0)
}

/// An empty page would look as if nobody had written anything. So whatever there is gets shown.
async fn look_inside(s: &Arc<Session>, m: &StoredMessage, out: &mut Decoded) -> Result<()> {
    let raw = async { parts::complete(s, m).await?.read(MAX_WHOLE).await };
    let raw = match raw.await {
        Ok(raw) => raw,
        Err(e) if e.kind == ErrorKind::Internal => return Err(e),
        Err(_) => {
            // Without a connection it stays empty, until next time.
            out.passing = true;
            return Ok(());
        }
    };
    let data = raw.clone();
    let parsed = compute(move || pr_mime::parse_message(&data)).await?;
    out.parts = parsed.parts;
    out.set_body(parsed.body);
    out.whole = Some(raw).filter(|r| r.len() <= KEEP_WHOLE);
    Ok(())
}

/// The text is here, and only what would tell who wrote it is not. Then it is shown with a remark. `false` if
/// there is nothing to show.
fn is_only_a_proof_missing(out: &mut Decoded, e: &Error) -> bool {
    let sealed = out
        .headers
        .content_type
        .as_deref()
        .is_some_and(|t| t == "multipart/encrypted" || t.ends_with("pkcs7-mime"));
    if !out.has_text() || sealed || matches!(e.kind, ErrorKind::Internal | ErrorKind::Quota) {
        return false;
    }
    out.passing = true;
    out.security = Security {
        scheme: Some(scheme(&out.headers)),
        signature: SignatureState::UnknownKey,
        problem: Some(format!(
            "The signature could not be checked. {}.",
            e.message.trim_end_matches('.')
        )),
        ..Security::default()
    };
    true
}

/// The message that is attached to `of`, in this part of it.
///
/// It is shown on its own and never quoted, so one that is encrypted can be decrypted here, unlike in place
/// (see [`pr_types::structure`]).
async fn inside(s: &Arc<Session>, id: MessageId, of: MessageId, part: &str) -> Result<Decoded> {
    let outer = around(s, of).await?;
    let part = outer.part(part).ok_or_else(parts::gone)?;
    let raw = parts::content(s, &outer, part)
        .await?
        .read(MAX_WHOLE)
        .await?;
    let data = raw.clone();
    let parsed = compute(move || {
        marks::trip("parse", &data);
        pr_mime::parse_message(&data)
    });
    let mut out = Decoded {
        id,
        account_id: outer.account_id,
        received_at: outer.received_at,
        ..Decoded::blank()
    };
    let parsed = match parsed.await {
        Ok(parsed) => parsed,
        Err(e) if e.kind == ErrorKind::Internal => {
            out.unreadable = Some(marks::reason());
            return Ok(out);
        }
        Err(e) => return Err(e),
    };
    out.correspondents = Correspondents::outside(&parsed.headers);
    out.headers = parsed.headers;
    out.parts = parsed.parts;
    out.set_body(parsed.body);
    if parsed.protection.is_some() {
        let opened = open(s, raw.clone(), false, &mut out).await;
        match opened {
            Ok(()) => {}
            Err(e) if is_only_a_proof_missing(&mut out, &e) => {}
            Err(e) if e.kind == ErrorKind::Internal => out.unreadable = Some(marks::reason()),
            Err(e) => return Err(e),
        }
    }
    // There is no other place where its files could be found.
    out.whole.get_or_insert(raw);
    if outer.is_private() {
        let opened = !out.security.encrypted;
        out.security.scheme = out.security.scheme.or(outer.security.scheme);
        out.security.encrypted = true;
        out.security.decrypted |= opened;
    }
    Ok(out)
}

/// A message can be attached to one that is attached itself. In a box, because otherwise this would contain
/// itself.
fn around<'a>(
    s: &'a Arc<Session>,
    of: MessageId,
) -> Pin<Box<dyn Future<Output = Result<Arc<Decoded>>> + Send + 'a>> {
    Box::pin(decoded(s, of))
}

/// Either this message is beyond us, or it was only not possible this time.
async fn cannot(s: &Arc<Session>, m: &StoredMessage, e: Error) -> Result<Decoded> {
    let why = match e.kind {
        // One of the steps has panicked.
        ErrorKind::Internal => marks::mark_unreadable(s, m.id).await,
        ErrorKind::Quota => too_large(),
        _ => return Err(e),
    };
    Ok(Decoded::unreadable(m, why))
}

/// As far as the headers tell.
pub(super) fn scheme(h: &MessageHeaders) -> CryptoScheme {
    let is_smime = [&h.content_type, &h.content_protocol]
        .into_iter()
        .flatten()
        .any(|t| t.contains("pkcs7"));
    if is_smime {
        CryptoScheme::Smime
    } else {
        CryptoScheme::OpenPgp
    }
}

/// Remember the key in the header of a message that somebody reads. Those of new mail are known already, but not of
/// what was in the mailbox before the account was added here, and the answer is perhaps to be encrypted.
fn keep_key(s: &Arc<Session>, m: &StoredMessage) {
    if m.headers.autocrypt.is_none() || m.received_at < s.now() - FRESH {
        return;
    }
    let (me, m) = (s.clone(), m.clone());
    s.tasks.spawn(async move {
        let work = async {
            let fact = facts::of(&me, &m).await?;
            let server = letters::auth_server(&me, m.account_id);
            let auth = letters::verdict(server, &m.headers).await?;
            if fact.junk || fact.outgoing || auth.dmarc == Some(false) {
                return Ok(());
            }
            keys::learn(&me, vec![(m.headers, m.received_at)]).await
        };
        if let Err(error) = work.await {
            tracing::warn!(kind = ?error.kind, "the key that came with a message was not stored");
        }
    });
}

/// What the parser looks for, without fetching the complete message for every mail that quotes it.
fn has_armor(text: &str) -> bool {
    text.lines().any(|l| {
        matches!(
            l.trim_end(),
            "-----BEGIN PGP MESSAGE-----" | "-----BEGIN PGP SIGNED MESSAGE-----"
        )
    })
}

fn too_large() -> Error {
    Error::quota("This message is too large to be shown. You can save it as a file.")
}

/// Decrypt it and check its signature. `out` is the message as it is, and stays that if this fails. `learn`
/// whether the keys that came with it may be kept.
async fn open(s: &Arc<Session>, raw: Bytes, learn: bool, out: &mut Decoded) -> Result<()> {
    let data = raw.clone();
    let parsed = compute(move || {
        marks::trip("parse", &data);
        pr_mime::parse_message(&data)
    });
    let parsed = parsed.await?;
    let Some(protection) = parsed.protection else {
        // A signature somewhere in it, for example in a message that was forwarded.
        return Ok(());
    };
    let opened = keys::open(s, &parsed.headers, raw.clone(), &protection, learn).await;
    let mut security = opened.security;
    if let Some(scheme) = sealed(&protection) {
        // Whatever went wrong: nothing is loaded from the web for one of these, and nothing kept.
        security.encrypted = true;
        security.scheme.get_or_insert(scheme);
    }
    let is_signed = matches!(
        security.signature,
        SignatureState::Trusted | SignatureState::Valid
    );
    let outside = out.headers.clone();

    match opened.show {
        Show::Message => {
            if is_signed {
                let (data, protection) = (raw.clone(), protection.clone());
                let covered = compute(move || {
                    let covered = correspondents::covered(
                        &data,
                        &MessageHeaders::default(),
                        Some(&protection),
                    );
                    Correspondents::inside(&covered, &outside)
                });
                out.correspondents = covered
                    .await?
                    .unwrap_or_else(|| std::mem::take(&mut out.correspondents));
            }
            // Inline PGP is no reason to replace the structure that the server gave, and which it
            // goes by when it is asked for a file.
            if !matches!(protection, Protection::InlinePgp { .. }) {
                out.aliases = aliases(&out.parts, &parsed.parts);
                out.parts = parsed.parts;
                offer(&mut out.parts, &protection);
                out.set_body(parsed.body);
                out.whole = Some(raw).filter(|r| r.len() <= KEEP_WHOLE);
            }
        }
        Show::Entity(entity) => {
            let data = entity.clone();
            let parse = if security.decrypted {
                pr_mime::parse_decrypted
            } else {
                pr_mime::parse_message
            };
            let inner = compute(move || {
                marks::trip("decrypted", &data);
                let inner = parse(&data);
                let covered =
                    correspondents::covered(&data, &inner.headers, inner.protection.as_ref());
                let named = Correspondents::inside(&covered, &outside)
                    .or_else(|| Correspondents::inside(&inner.headers, &outside));
                (inner, named)
            });
            let (inner, named) = inner.await?;
            // A signature by nobody we know proves nothing, and what it covers can be made up like the rest.
            if let Some(named) = named.filter(|_| security.decrypted || is_signed) {
                out.correspondents = named;
            }
            // Anybody can put a subject into a message that is only signed, next to another one that
            // the user has seen in the list.
            out.protected_subject = inner
                .protected_subject
                .filter(|p| security.decrypted && *p != out.headers.subject);
            out.parts = inner.parts;
            if let Some(protection) = &inner.protection {
                offer(&mut out.parts, protection);
            }
            out.set_body(inner.body);
            out.whole = Some(entity);
        }
        Show::Pieces { part, pieces } => {
            let several = parsed.headers.from.len() > 1;
            let layout = compute(move || lay_out(&raw, &parsed.parts, &part, pieces, several));
            let Layout {
                pieces,
                closed,
                truncated,
            } = layout.await?;
            security.encrypted |= pieces
                .iter()
                .any(|p| matches!(p, Piece::Protected { security, .. } if security.encrypted));
            let all = pieces.iter().filter_map(|p| match p {
                Piece::Loose(text) | Piece::Protected { text, .. } => Some(text.trim_matches('\n')),
                Piece::Closed => None,
            });
            out.text = Some(all.collect::<Vec<_>>().join("\n\n"));
            (out.html, out.truncated) = (None, out.truncated || truncated);
            out.parts
                .extend(closed.iter().map(|(id, data)| block(id, data)));
            (out.pieces, out.closed) = (pieces, closed);
        }
    }
    // The key may arrive any time.
    out.passing |= security.encrypted && !security.decrypted;
    out.security = security;
    Ok(())
}

/// How it is encrypted, as far as it says so itself.
fn sealed(p: &Protection) -> Option<CryptoScheme> {
    match p {
        Protection::Encrypted { .. } => Some(CryptoScheme::OpenPgp),
        Protection::Smime { kind, .. }
            if kind.as_deref().is_some_and(|k| k.contains("enveloped")) =>
        {
            Some(CryptoScheme::Smime)
        }
        _ => None,
    }
}

/// `theirs` is the structure according to the server, and `ours` the same according to the message.
fn aliases(theirs: &[RemotePart], ours: &[RemotePart]) -> Vec<(String, String)> {
    if theirs.len() != ours.len() {
        return Vec::new();
    }
    let same = theirs
        .iter()
        .zip(ours)
        .filter(|(t, o)| t.mime == o.mime && t.id != o.id);
    same.map(|(t, o)| (t.id.clone(), o.id.clone())).collect()
}

/// What stayed closed is listed among the attachments. Another program may have the key.
fn offer(parts: &mut [RemotePart], protection: &Protection) {
    let (id, name) = match protection {
        Protection::Encrypted { data } => (data, "encrypted.asc"),
        Protection::Smime { data, .. } => (data, "smime.p7m"),
        _ => return,
    };
    if let Some(p) = parts.iter_mut().find(|p| p.id == *id) {
        p.role = PartRole::Attachment;
        p.name.get_or_insert_with(|| name.to_owned());
    }
}
