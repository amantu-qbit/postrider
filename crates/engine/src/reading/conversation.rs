//! A conversation, before anything in it has been opened.
//!
//! It is there in a few milliseconds, however long it is: the store delivers it in one read, a handful
//! of questions concern all messages together, and the headers are judged in one go. Two things would
//! need more than that and are left out if there are too many: calendars, and the names of people who
//! are not contacts. They come with the text of a message, or are not worth a warning.
//!
//! Texts that are not here yet are asked for at once, in the order in which they are probably read.
//! Nobody waits for them; the interface is told when they are here.

use super::decoded::{Decoded, scheme};
use super::facts::{self, Fact};
use super::receipts::Decision;
use super::warnings::{self, People, Questions};
use super::{attachments, invites, letters, marks, receipts, unsubscribe};
use crate::account::read;
use crate::compute::compute;
use crate::session::Session;
use pr_mime::AuthServer;
use pr_store::{StoredMessage, StoredThread};
use pr_types::api::{Account, Message, Security, ThreadDetail, Warning};
use pr_types::{
    AccountId, Address, Error, MessageHeaders, MessageId, PartRole, Priority, Result, ThreadId,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

/// Invitations that are read for one conversation, the latest first.
const MAX_INVITES: usize = 10;

/// Texts that were asked for because their conversation was opened. The interface reads it again when
/// the first of them arrives, and that must not ask for the others once more.
#[derive(Default)]
pub(super) struct Asked(Mutex<HashSet<MessageId>>);

impl Asked {
    /// Without those that somebody has asked for.
    fn claim(&self, mut ids: Vec<MessageId>) -> Vec<MessageId> {
        let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        ids.retain(|id| asked.insert(*id));
        ids
    }

    /// The answers are here. What was a matter of the moment can be asked for again.
    fn answered(&self, ids: &[MessageId], failed: &[(MessageId, Error)]) {
        let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for id in ids {
            if !failed.iter().any(|(f, e)| f == id && !e.is_transient()) {
                asked.remove(id);
            }
        }
    }
}

/// `threads.get`
pub(super) async fn get(s: &Arc<Session>, id: ThreadId) -> Result<ThreadDetail> {
    let StoredThread { detail, messages } = s.store.thread(id).await?;
    let (id, account_id, messages) = (detail.id, detail.account_id, Arc::new(messages));
    let rows = s.store.accounts().await?;
    let server = letters::auth_server(s, account_id);
    let mut people = People::new(&rows);

    let ids: Vec<MessageId> = messages.iter().map(|m| m.id).collect();
    let opened = Arc::new(s.reading.recent.peek(&ids));
    let (own, shared, known) = (people.own.clone(), messages.clone(), opened.clone());
    let first = compute(move || who(detail, &shared, &known, server.as_ref(), &own));
    let (mut detail, questions) = first.await?;
    let me = letters_to(&rows, account_id);
    people.find_out(s, questions).await?;

    let calendars = calendars(s, &messages, &opened).await?;
    let (base, shared) = (s.options.resource_base.clone(), messages.clone());
    let second = compute(move || {
        let mut seen = HashSet::new();
        for ((m, stored), opened) in detail
            .messages
            .iter_mut()
            .zip(shared.iter())
            .zip(opened.iter())
        {
            // One that makes this fail is shown without what can be said about it.
            read::guarded(|| complete(m, stored, opened.as_deref(), &people, &base));
            // Whoever writes a second time is not new any more, even if nobody has answered.
            if !seen.insert(m.from.email.to_lowercase()) {
                m.warnings.retain(|w| *w != Warning::FirstContact);
            }
            m.invite = read::guarded(|| invites::read(calendars.get(&m.id)?, &stored.parts, &me))
                .flatten();
        }
        detail
    });
    let mut detail = second.await?;
    for (m, opened) in detail.messages.iter_mut().zip(s.reading.recent.peek(&ids)) {
        if let Some(invite) = &mut m.invite
            && !opened.is_some_and(|d| d.is_private())
        {
            invites::add_answer(s, account_id, invite).await;
        }
    }

    let junk = facts::junk(s, account_id).await?;
    let is_junk = |m: &Message| m.mailbox_ids.iter().any(|b| junk.contains(b));
    let of = |m: &Message| Fact {
        unread: m.unread,
        junk: is_junk(m),
        outgoing: m.outgoing,
    };
    let known: Vec<Fact> = detail
        .messages
        .iter()
        .map(|m| s.reading.facts.note(m.id, of(m)))
        .collect();
    // The store says who has asked for a receipt, and not whether there is anything to decide.
    if detail.messages.iter().any(|m| m.receipt_to.is_some()) {
        let (sent, policy) = (
            receipts::receipts_sent(s, account_id).await?,
            s.settings().send_read_receipts,
        );
        for ((m, stored), fact) in detail.messages.iter_mut().zip(messages.iter()).zip(known) {
            let decision = receipts::who_decides(policy, &stored.headers, fact, &m.auth);
            if decision != Decision::User || sent.contains(&m.id) {
                m.receipt_to = None;
            }
        }
    }
    read_along(s, id);
    if rows.iter().any(|a| a.id == account_id && a.enabled) {
        fetch_texts(s, account_id, &detail);
    }
    Ok(detail)
}

/// The addresses of one account.
fn letters_to(rows: &[Account], id: AccountId) -> Vec<String> {
    let account = rows.iter().filter(|a| a.id == id);
    account
        .flat_map(|a| a.identities.iter().map(|i| i.email.clone()))
        .collect()
}

/// Who wrote each message, and what has to be known about these people.
fn who(
    mut detail: ThreadDetail,
    messages: &[StoredMessage],
    opened: &[Option<Arc<Decoded>>],
    server: Option<&AuthServer>,
    own: &HashSet<String>,
) -> (ThreadDetail, Questions) {
    let mut questions = Questions::default();
    for ((m, stored), opened) in detail.messages.iter_mut().zip(messages).zip(opened) {
        let h = &stored.headers;
        let auth = read::guarded(|| {
            marks::trip("sender", h.subject.as_bytes());
            pr_mime::auth_verdict(h, server)
        });
        let auth = auth.unwrap_or_default();
        m.outgoing |= letters::is_confirmed_own(&auth, &m.from.email, own);
        m.auth = auth;
        read::guarded(|| questions.add(m, h, answers(m, opened.as_deref()), own));
    }
    (detail, questions)
}

/// Whom an answer would go to. What the message itself says is known only after it was opened.
fn answers<'a>(m: &'a Message, opened: Option<&'a Decoded>) -> &'a [Address] {
    opened.map_or(&m.reply_to, |d| d.correspondents.answer_to())
}

fn complete(
    m: &mut Message,
    stored: &StoredMessage,
    opened: Option<&Decoded>,
    people: &People,
    base: &str,
) {
    let h = &stored.headers;
    marks::trip("warnings", h.subject.as_bytes());
    m.warnings = warnings::of(m, h, answers(m, opened), stored.flags, people);
    if !m.outgoing {
        m.unsubscribe = unsubscribe::ways_out(h, &m.auth);
    }
    m.security = opened.map_or_else(|| security(h), |d| d.security.clone());
    m.attachments = match opened
        .filter(|d| d.unreadable.is_none())
        .and_then(|d| Some((d, d.shown.get()?)))
    {
        Some((d, shown)) => {
            let here = d.whole.is_some();
            let is_here = |id: &str| {
                here || d.is_closed_block(id)
                    || m.attachments.iter().any(|a| a.local && a.part == id)
            };
            attachments::of(d, shown)
                .map(|(p, inline)| pr_types::api::Attachment {
                    local: is_here(&p.id),
                    ..attachments::describe(base, m.id, p, inline)
                })
                .collect()
        }
        None => {
            let described = m.attachments.iter().filter_map(|a| {
                let part = stored.parts.iter().find(|p| p.id == a.part)?;
                Some(pr_types::api::Attachment {
                    local: a.local,
                    ..attachments::describe(base, m.id, part, a.inline)
                })
            });
            described.collect()
        }
    };
}

/// What the headers say about signature and encryption. Whether an S/MIME message is signed or encrypted
/// they do not say.
fn security(h: &MessageHeaders) -> Security {
    let kind = h.content_type.as_deref().unwrap_or_default();
    let encrypted = kind == "multipart/encrypted";
    let is_protected = encrypted || kind == "multipart/signed" || kind.ends_with("pkcs7-mime");
    Security {
        scheme: is_protected.then(|| scheme(h)),
        encrypted,
        ..Security::default()
    }
}

/// Calendars of the latest messages that have one.
async fn calendars(
    s: &Session,
    messages: &[StoredMessage],
    opened: &[Option<Arc<Decoded>>],
) -> Result<HashMap<MessageId, String>> {
    let mut out = HashMap::new();
    for (m, opened) in messages.iter().zip(opened).rev() {
        if out.len() >= MAX_INVITES {
            break;
        }
        let calendar = match opened {
            Some(d) => d.calendar.clone(),
            None if m.body_ready && m.parts.iter().any(|p| p.role == PartRole::Calendar) => {
                s.store.body(m.id).await?.and_then(|b| b.calendar)
            }
            None => None,
        };
        out.extend(calendar.map(|c| (m.id, c)));
    }
    Ok(out)
}

/// A conversation that had come back from being snoozed takes its normal place again.
fn read_along(s: &Arc<Session>, id: ThreadId) {
    let session = s.clone();
    s.tasks.finish(async move {
        match session.store.opened(id).await {
            Ok(changes) => session.tell(changes),
            Err(e) => tracing::warn!("could not note that a conversation was opened: {e}"),
        }
    });
}

/// Have all texts brought here, first the unread ones, and of these the latest.
fn fetch_texts(s: &Arc<Session>, account: AccountId, detail: &ThreadDetail) {
    let missing = detail.messages.iter().rev().filter(|m| !m.body_ready);
    let (unread, read): (Vec<&Message>, Vec<&Message>) = missing.partition(|m| m.unread);
    let ids = unread.into_iter().chain(read).map(|m| m.id).collect();
    let ids = s.reading.texts.claim(ids);
    let Some(account) = s.account(account).ok().filter(|_| !ids.is_empty()) else {
        return;
    };
    let session = s.clone();
    s.tasks.spawn(async move {
        let failed = account.texts(&session, &ids, Priority::Interactive).await;
        session.reading.texts.answered(&ids, &failed);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_asked_for_once_unless_it_was_a_matter_of_the_moment() {
        let asked = Asked::default();
        let ids = |list: &[i64]| list.iter().map(|id| MessageId(*id)).collect::<Vec<_>>();
        assert_eq!(asked.claim(ids(&[1, 2, 3])), ids(&[1, 2, 3]));
        assert_eq!(asked.claim(ids(&[3, 2, 4])), ids(&[4]));
        let failed = [
            (MessageId(1), Error::network("gone")),
            (MessageId(2), Error::not_found("gone")),
        ];
        asked.answered(&ids(&[1, 2, 3]), &failed);
        // The text of the third one is here, but may be dropped again to save room.
        assert_eq!(asked.claim(ids(&[1, 2, 3, 4])), ids(&[1, 3]));
    }

    #[test]
    fn what_the_headers_say_about_encryption() {
        let of = |kind: &str, protocol: Option<&str>| {
            let h = MessageHeaders {
                content_type: Some(kind.into()),
                content_protocol: protocol.map(Into::into),
                ..MessageHeaders::default()
            };
            let s = security(&h);
            (s.scheme, s.encrypted)
        };
        use pr_types::api::CryptoScheme::{OpenPgp, Smime};
        assert_eq!(of("text/plain", None), (None, false));
        assert_eq!(
            of("multipart/encrypted", Some("application/pgp-encrypted")),
            (Some(OpenPgp), true)
        );
        assert_eq!(
            of("multipart/signed", Some("application/pgp-signature")),
            (Some(OpenPgp), false)
        );
        assert_eq!(
            of("multipart/signed", Some("application/pkcs7-signature")),
            (Some(Smime), false)
        );
        assert_eq!(of("application/x-pkcs7-mime", None), (Some(Smime), false));
    }
}
