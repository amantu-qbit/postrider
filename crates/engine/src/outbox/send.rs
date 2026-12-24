//! `compose.send`: from a draft to a message in the outbox.
//!
//! Until the store has the message nothing has happened: the draft is where it was, and whatever fails on
//! the way is told while the window is still open. The last step is one transaction.

use super::{copies, limits, lock, operations_queued};
use crate::session::Session;
use crate::writing;
use crate::writing::build::{Built, build_with};
use pr_mime::wire_address;
use pr_store::{NewFile, Outgoing, OutgoingCopy};
use pr_types::api::{Account, Draft, DraftKind, SaveDraftReq, SendReq, SendRes};
use pr_types::{
    AccountId, DraftId, Envelope, Error, Flags, MessageId, MessageSource, Result, Timestamp,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

/// Nobody plans further ahead than this, but a program that has mistaken milliseconds for seconds does.
const FURTHEST: Timestamp = 10 * 366 * 24 * 3600;

// ── The same key, twice ──

/// Messages that are being made at this moment.
#[derive(Default)]
pub(super) struct Presses {
    by_draft: Mutex<HashMap<DraftId, Weak<Press>>>,
    /// How many there are, for the end of the program.
    under_way: tokio::sync::watch::Sender<usize>,
}

struct Press {
    req: SendReq,
    done: tokio::sync::Mutex<Option<SendRes>>,
}

impl Presses {
    /// The same for everybody who asks for the same thing at the same time.
    fn join(&self, req: SendReq) -> Arc<Press> {
        let mut all = lock(&self.by_draft);
        all.retain(|_, p| p.strong_count() > 0);
        let found = all.get(&req.draft.id).and_then(Weak::upgrade);
        if let Some(same) = found.filter(|p| p.req == req) {
            return same;
        }
        let id = req.draft.id;
        let new = Arc::new(Press {
            req,
            done: tokio::sync::Mutex::default(),
        });
        all.insert(id, Arc::downgrade(&new));
        new
    }

    /// Somebody is making a message, until the result is dropped.
    pub fn begin(&self) -> UnderWay<'_> {
        self.under_way.send_modify(|n| *n += 1);
        UnderWay(self)
    }

    /// Until nobody is making a message any more.
    pub async fn over(&self) {
        // Fails only without a sender, and that is in here.
        let _ = self.under_way.subscribe().wait_for(|n| *n == 0).await;
    }
    pub fn none(&self) -> bool {
        *self.under_way.borrow() == 0
    }
}

pub(super) struct UnderWay<'a>(&'a Presses);

impl Drop for UnderWay<'_> {
    fn drop(&mut self) {
        self.0.under_way.send_modify(|n| *n = n.saturating_sub(1));
    }
}

/// `compose.send`
pub(crate) async fn send(s: &Arc<Session>, req: SendReq) -> Result<SendRes> {
    let _under_way = s.outbox.presses.begin();
    let press = s.outbox.presses.join(req);
    // Whoever comes second waits, and gets the same answer. If the first has failed or is gone, they try.
    let mut done = press.done.lock().await;
    if let Some(sent) = &*done {
        return Ok(sent.clone());
    }
    let sent = into_outbox(s, &press.req).await?;
    *done = Some(sent.clone());
    Ok(sent)
}

// ── What may be sent ──

/// In quotation marks `ann bob@example.org` would be one. But nobody has such an address, and in a list of
/// recipients there is a comma missing.
fn is_address(email: &str) -> bool {
    let email = email.trim_matches(' ');
    let has_gap = !email.starts_with('"') && email.contains(char::is_whitespace);
    // A line break would begin another line in the header.
    !has_gap && !email.contains(char::is_control) && wire_address(email, true).is_ok()
}

/// Before anything is stored. The detail of the error says which address is not one.
fn check_recipients(draft: &Draft) -> Result<()> {
    let everybody = || draft.to.iter().chain(&draft.cc).chain(&draft.bcc);
    if everybody().next().is_none() {
        return Err(Error::invalid("Add at least one recipient"));
    }
    match everybody().find(|a| !is_address(&a.email)) {
        Some(a) => Err(
            Error::invalid("This is not an email address. Correct or remove it.")
                .with_detail(a.email.as_str()),
        ),
        None => Ok(()),
    }
}

/// When it goes out, and whether the user has chosen that time.
fn when(asked: Option<Timestamp>, now: Timestamp, undo_secs: u32) -> Result<(Timestamp, bool)> {
    // `now` is up to a second old, and nobody should have less time than they have asked for.
    let begun = i64::from(undo_secs > 0);
    let soon = now + i64::from(undo_secs) + begun;
    match asked {
        Some(at) if at > now.saturating_add(FURTHEST) => {
            Err(Error::invalid("This date is too far in the future"))
        }
        Some(at) if at > soon => Ok((at, true)),
        _ => Ok((soon, false)),
    }
}

/// The flag that the message it is about gets.
fn related(draft: &Draft) -> Option<(MessageId, Flags)> {
    let flag = match draft.kind {
        DraftKind::Reply | DraftKind::ReplyAll => Flags::ANSWERED,
        DraftKind::Forward => Flags::FORWARDED,
        DraftKind::New => return None,
    };
    draft.related.map(|m| (m, flag))
}

// ── The way there ──

/// The account to send with.
pub(super) async fn sender(s: &Session, id: AccountId) -> Result<Account> {
    let account = s.store.account(id).await?;
    match account.enabled {
        true => Ok(account),
        false => Err(Error::invalid(
            "This account is switched off. Switch it on to send with it.",
        )),
    }
}

async fn into_outbox(s: &Arc<Session>, req: &SendReq) -> Result<SendRes> {
    check_recipients(&req.draft)?;
    let account = sender(s, req.draft.account_id).await?;
    if !account
        .identities
        .iter()
        .any(|i| i.id == req.draft.identity_id)
    {
        return Err(Error::not_found(
            "This sender does not exist any more. Choose another one.",
        ));
    }
    let time = when(req.send_at, s.now(), s.settings().undo_send_secs)?;

    let rev = save(s, &req.draft).await?;
    let (id, reveal_files) = (req.draft.id, req.reveal_files);
    let made = make(s, id, rev, reveal_files, time).await?;
    enqueue(s, made, req.archive, time).await
}

/// What the user sees is what is stored, or it is not sent. Returns its version.
async fn save(s: &Arc<Session>, draft: &Draft) -> Result<u32> {
    let req = SaveDraftReq {
        draft: draft.clone(),
        force: false,
    };
    Ok(writing::draft_save(s, req).await?.rev)
}

/// A message that is ready for the store.
pub(super) struct Made {
    draft: Draft,
    built: Built,
    copies: Vec<OutgoingCopy>,
    sent_copy: Option<NewFile>,
}

/// Make the message of the stored draft and write it to the disk.
pub(super) async fn make(
    s: &Arc<Session>,
    id: DraftId,
    rev: u32,
    reveal_files: bool,
    (send_at, scheduled): (Timestamp, bool),
) -> Result<Made> {
    // Before the draft is read: files that are attached after this moment would be missing in the message,
    // and by this file the store can tell.
    let mut first = Some(s.store.create_file()?);
    let draft = s.store.draft(id).await?;
    if draft.rev != rev {
        return Err(Error::conflict(
            "This draft was changed in the meantime. Look at it again before you send it.",
        ));
    }
    let date = if scheduled { send_at } else { s.now() };
    // Refuses what would show something that was encrypted. The draft is the one in the store, which does not
    // believe everything it is told about this.
    let mut built = build_with(s, &draft, date, reveal_files).await?;

    let mut copies = Vec::new();
    for (envelope, message) in once_each(std::mem::take(&mut built.copies)) {
        let file = match first.take() {
            Some(file) => file,
            None => s.store.create_file()?,
        };
        let (file, head) = copies::write(&*message, file).await?;
        copies::check(&head, built.headers.message_id.as_deref(), draft.encrypt)?;
        copies.push(OutgoingCopy { envelope, file });
    }
    // Once for all of them, because a server that does not answer keeps the user waiting.
    let largest = copies.iter().map(|c| c.file.len()).max();
    limits::check(s, draft.account_id, largest.unwrap_or(0)).await?;
    let sent_copy = match built.sent_copy.take() {
        Some(message) => Some(copies::write(&*message, s.store.create_file()?).await?.0),
        None => None,
    };
    Ok(Made {
        draft,
        built,
        copies,
        sent_copy,
    })
}

type Copy = (Envelope, Arc<dyn MessageSource>);

/// Nobody gets a message twice because they were entered twice.
fn once_each(copies: Vec<Copy>) -> Vec<Copy> {
    let mut seen = HashSet::new();
    let key = |who: &str| wire_address(who, true).unwrap_or_else(|_| who.to_owned());
    copies
        .into_iter()
        .filter_map(|(mut envelope, message)| {
            envelope.rcpt_to.retain(|who| seen.insert(key(who)));
            (!envelope.rcpt_to.is_empty()).then_some((envelope, message))
        })
        .collect()
}

/// From here on it is sent, whether or not anybody waits for the answer.
pub(super) async fn enqueue(
    s: &Arc<Session>,
    made: Made,
    archive: bool,
    (send_at, scheduled): (Timestamp, bool),
) -> Result<SendRes> {
    let draft = &made.draft;
    let outgoing = Outgoing {
        account_id: draft.account_id,
        copies: made.copies,
        sent_copy: made.sent_copy,
        keep: true,
        send_at,
        scheduled,
        thread_id: draft.thread_id,
        related: related(draft),
        archive,
        draft: Some((draft.id, draft.rev)),
        headers: made.built.headers,
        parts: made.built.parts,
        body: made.built.body,
    };
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        let account = outgoing.account_id;
        let (sent, changes) = s.store.enqueue(outgoing).await?;
        s.tell(changes);
        // The conversation was archived, and the draft leaves the server.
        operations_queued(s, account);
        s.outbox.bell.notify_one();
        Ok(sent)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    #[test]
    fn nobody_has_less_time_for_second_thoughts_than_they_asked_for() {
        let at = |asked, now, undo| when(asked, now, undo).unwrap();
        assert_eq!(at(None, 100, 0), (100, false));
        // The current second may be nearly over, so 110 could mean nine seconds.
        assert_eq!(at(None, 100, 10), (111, false));
        assert_eq!(at(Some(5), 100, 10), (111, false), "the time is over");
        assert_eq!(at(Some(111), 100, 10), (111, false));
        assert_eq!(at(Some(112), 100, 10), (112, true));
        assert_eq!(at(Some(-1), 100, 0), (100, false));
        assert!(when(Some(i64::MAX), 100, 0).is_err());
        assert!(when(Some(1_790_000_000_000), 1_790_000_000, 0).is_err());
        assert!(when(Some(i64::MIN), i64::MAX - 100, 30).is_ok());
    }

    #[test]
    fn a_missing_comma_makes_no_address() {
        for good in [
            "ann@example.org",
            " ann@example.org ",
            "\"ann bob\"@example.org",
            "jürgen@bücher.example",
        ] {
            assert!(is_address(good), "{good}");
        }
        for bad in [
            "",
            "@",
            "ann",
            "ann@",
            "@example.org",
            "ann bob@example.org",
            "ann\t@example.org",
            "ann@example.org\r\n",
            "ann@example.org\r\nBcc: x@y.z",
            "\"ann\r\nBcc: x@y.z\"@example.org",
        ] {
            assert!(!is_address(bad), "{bad:?}");
        }
    }

    #[test]
    fn whoever_is_named_twice_gets_one_copy() {
        let copy = |to: &[&str]| -> Copy {
            let envelope = Envelope {
                mail_from: "me@example.com".into(),
                rcpt_to: to.iter().map(|t| (*t).to_owned()).collect(),
                require_tls: false,
            };
            (envelope, Arc::new(Bytes::new()))
        };
        let all = once_each(vec![
            copy(&["ann@example.org", "bob@example.org", "ann@EXAMPLE.org"]),
            copy(&["bob@example.org"]),
            copy(&["cat@example.org", "Ann@example.org"]),
        ]);
        let all: Vec<_> = all.into_iter().map(|(e, _)| e.rcpt_to).collect();
        // The part before the @ belongs to its server, which may tell Ann from ann.
        assert_eq!(
            all,
            [
                vec!["ann@example.org", "bob@example.org"],
                vec!["cat@example.org", "Ann@example.org"]
            ]
        );
    }
}
