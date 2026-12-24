//! Telling a sender that a message was read.

use super::facts::{self, Fact};
use super::letters::{auth_server, invited, post, verdict};
use super::refresh;
use crate::session::Session;
use pr_mime::ReadReceipt;
use pr_store::StoredMessage;
use pr_types::api::{AuthVerdict, ReceiptPolicy};
use pr_types::{AccountId, Error, Flags, MessageHeaders, MessageId, Result};
use std::sync::Arc;

/// Receipts that were given to the outbox. The server only knows of those that have been sent.
const RECEIPTS: &str = "receipts";
/// So many of them are remembered. By then the first ones have long been sent.
const MOST: usize = 500;

/// Who decides whether the sender hears that a message was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    /// There is nothing to decide.
    Nobody,
    User,
    /// It goes out by itself when the text is shown for the first time.
    Engine,
}

/// The one place for this: what the interface asks about and what goes out by itself must not be the same
/// message, and none may be forgotten by both. Whether a receipt was sent already is another question.
///
/// Without a question it goes only to somebody who has written the message as far as anybody can tell.
/// Otherwise a forger could have us write to whomever he likes, or learn that somebody reads this.
pub(super) fn who_decides(
    policy: ReceiptPolicy,
    h: &MessageHeaders,
    fact: Fact,
    auth: &AuthVerdict,
) -> Decision {
    let [to] = h.disposition_notification_to.as_slice() else {
        return Decision::Nobody;
    };
    if policy == ReceiptPolicy::Never || fact.outgoing {
        return Decision::Nobody;
    }
    let back = h
        .return_path
        .as_deref()
        .unwrap_or_default()
        .trim_matches(['<', '>', ' ']);
    let is_to_sender =
        matches!(h.from.as_slice(), [from] if from.email.eq_ignore_ascii_case(&to.email));
    let is_safe = is_to_sender
        && to.email.eq_ignore_ascii_case(back)
        && auth.dmarc != Some(false)
        && !fact.junk;
    // One that was read long ago may have been answered from another device, or on purpose not.
    if policy == ReceiptPolicy::Always && is_safe && fact.unread {
        Decision::Engine
    } else {
        Decision::User
    }
}

/// `messages.send_receipt`
pub(super) async fn send_receipt(s: &Arc<Session>, id: MessageId) -> Result<()> {
    let session = s.clone();
    s.finish(async move { receipt(&session, id, false).await })
        .await
}

/// The text of a message has been shown. If its sender has asked for a receipt that needs no question, it
/// goes out now.
pub(super) fn acknowledge(s: &Arc<Session>, m: StoredMessage) {
    if m.headers.disposition_notification_to.is_empty() || m.flags.contains(Flags::MDN_SENT) {
        return;
    }
    let session = s.clone();
    s.tasks.finish(async move {
        let result = confirm(&session, &m).await;
        // Not before the receipt is noted, or the interface would ask about it in between.
        session.reading.facts.was_shown(m.id);
        if let Err(e) = result {
            tracing::warn!(id = m.id.0, "a receipt could not be sent: {e}");
            // Now it is for the user to decide.
            refresh(&session, &m);
        }
        #[cfg(test)]
        session
            .reading
            .confirmed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
}

async fn confirm(s: &Arc<Session>, m: &StoredMessage) -> Result<()> {
    let fact = facts::of(s, m).await?;
    let auth = verdict(auth_server(s, m.account_id), &m.headers).await?;
    match who_decides(s.settings().send_read_receipts, &m.headers, fact, &auth) {
        Decision::Engine => receipt(s, m.id, true).await,
        Decision::User | Decision::Nobody => Ok(()),
    }
}

async fn receipt(s: &Arc<Session>, id: MessageId, automatic: bool) -> Result<()> {
    // One after the other: each looks at what the last one has written down.
    let _alone = s.reading.receipts.lock().await;
    let m = s.store.message(id).await?;
    if m.flags.contains(Flags::MDN_SENT) || receipts_sent(s, m.account_id).await?.contains(&id) {
        return Ok(());
    }
    let account = s.store.account(m.account_id).await?;
    let me = invited(&account, &m.headers);
    // The headers that everybody could read. What was inside an encryption goes nowhere.
    let receipt = ReadReceipt {
        original: &m.headers,
        me: &me,
        date: s.now(),
        automatic,
    };
    let Some((headers, content)) = pr_mime::read_receipt(&receipt)? else {
        return Err(Error::invalid(
            "This message does not say clearly who wants to know that you have read it",
        ));
    };
    // Written down first. If the power fails in between, the sender hears nothing instead of the same
    // thing twice.
    remember_receipt(s, m.account_id, id, true).await?;
    if let Err(e) = post(
        s,
        m.account_id,
        &headers,
        &content,
        "",
        false,
        Some((id, Flags::MDN_SENT)),
    )
    .await
    {
        remember_receipt(s, m.account_id, id, false).await?;
        return Err(e);
    }
    refresh(s, &m);
    Ok(())
}

/// Messages of this account for which a receipt is on its way at least.
pub(super) async fn receipts_sent(s: &Session, account: AccountId) -> Result<Vec<MessageId>> {
    let note = s
        .store
        .note(Some(account), RECEIPTS)
        .await?
        .unwrap_or_default();
    Ok(note
        .split(' ')
        .filter_map(|id| id.parse().ok().map(MessageId))
        .collect())
}

async fn remember_receipt(
    s: &Session,
    account: AccountId,
    id: MessageId,
    sent: bool,
) -> Result<()> {
    let mut all = receipts_sent(s, account).await?;
    all.retain(|other| *other != id);
    if sent {
        all.push(id);
    }
    let note: Vec<String> = all
        .iter()
        .skip(all.len().saturating_sub(MOST))
        .map(|id| id.0.to_string())
        .collect();
    s.store
        .set_note(Some(account), RECEIPTS, Some(&note.join(" ")))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::Address;

    #[test]
    fn who_decides_about_a_receipt() {
        use Decision::{Engine, Nobody, User};
        use ReceiptPolicy::{Always, Ask, Never};
        let of = |from: &str, back: &str, to: &[&str]| MessageHeaders {
            from: from.split(' ').map(|a| Address::new(None, a)).collect(),
            return_path: Some(back.to_owned()),
            disposition_notification_to: to.iter().map(|a| Address::new(None, a)).collect(),
            ..MessageHeaders::default()
        };
        let (ann, tom) = ("ann@example.org", "tom@example.net");
        let new = Fact {
            unread: true,
            ..Fact::default()
        };
        let none = AuthVerdict::default();
        let by = |passed: bool| AuthVerdict {
            dmarc: Some(passed),
            ..AuthVerdict::default()
        };
        // The message, what is known about it, and who decides if the settings say `Ask` and `Always`.
        let cases = [
            (
                "all is well",
                of(ann, ann, &[ann]),
                new,
                none.clone(),
                User,
                Engine,
            ),
            (
                "confirmed",
                of(ann, ann, &[ann]),
                new,
                by(true),
                User,
                Engine,
            ),
            (
                "written in another way",
                of(ann, "<Ann@Example.ORG>", &["ANN@example.org"]),
                new,
                none.clone(),
                User,
                Engine,
            ),
            (
                "to somebody else",
                of(ann, ann, &[tom]),
                new,
                none.clone(),
                User,
                User,
            ),
            (
                "errors go elsewhere",
                of(ann, tom, &[ann]),
                new,
                none.clone(),
                User,
                User,
            ),
            (
                "errors go nowhere",
                of(ann, "", &[ann]),
                new,
                none.clone(),
                User,
                User,
            ),
            (
                "not to the one in From",
                of(ann, tom, &[tom]),
                new,
                none.clone(),
                User,
                User,
            ),
            (
                "two authors",
                of(&format!("{ann} {tom}"), ann, &[ann]),
                new,
                none.clone(),
                User,
                User,
            ),
            ("forged", of(ann, ann, &[ann]), new, by(false), User, User),
            (
                "junk",
                of(ann, ann, &[ann]),
                Fact { junk: true, ..new },
                none.clone(),
                User,
                User,
            ),
            (
                "read before",
                of(ann, ann, &[ann]),
                Fact::default(),
                none.clone(),
                User,
                User,
            ),
            (
                "by the user",
                of(ann, ann, &[ann]),
                Fact {
                    outgoing: true,
                    ..new
                },
                by(true),
                Nobody,
                Nobody,
            ),
            (
                "nobody asks",
                of(ann, ann, &[]),
                new,
                none.clone(),
                Nobody,
                Nobody,
            ),
            (
                "two ask",
                of(ann, ann, &[ann, tom]),
                new,
                none,
                Nobody,
                Nobody,
            ),
        ];
        for (what, h, fact, auth, ask, always) in cases {
            assert_eq!(who_decides(Ask, &h, fact, &auth), ask, "{what}");
            assert_eq!(who_decides(Always, &h, fact, &auth), always, "{what}");
            assert_eq!(who_decides(Never, &h, fact, &auth), Nobody, "{what}");
        }
    }
}
