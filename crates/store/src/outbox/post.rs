//! Into the outbox, and back.

use super::Outgoing;
use super::entry::Entry;
use crate::content::{BodyText, Owner, RAW, read_body};
use crate::drafts::{Phase, Stored};
use crate::fault::{Fault, Res};
use crate::files::NewFile;
use crate::lists::outbox_item;
use crate::local::Written;
use crate::message::{IncomingMessage, tidy, traits};
use crate::work::Work;
use pr_types::api::{Action, CryptoScheme, Draft, DraftKind, OutboxItem, OutboxState, SendRes};
use pr_types::{
    AccountId, Address, Category, DraftId, Error, ErrorKind, Flags, IdentityId, MessageId,
    OutboxId, RemoteFlags, RemoteRef, ThreadId,
};
use rusqlite::{OptionalExtension, params};

impl Work<'_> {
    pub(super) fn enqueue(&mut self, mut m: Outgoing) -> Res<SendRes> {
        let account = m.account_id.0;
        if self.boxes()?.account(account).is_none() {
            return Err(Error::not_found("This account no longer exists").into());
        }
        tidy(&mut m.headers, &mut m.parts);
        let Some(message_id) = m.headers.message_id.clone() else {
            // Its copy in Sent could not be recognised.
            return Err(Error::internal("a message without a Message-ID cannot be sent").into());
        };
        if !m.keep
            && let Some(answer) = self.known_letter(account, &message_id)?
        {
            return Ok(answer);
        }
        let Some(first) = m.copies.first() else {
            return Err(Error::internal("a message without a copy").into());
        };
        if m.copies.iter().any(|c| c.envelope.rcpt_to.is_empty()) {
            return Err(Error::invalid("This message has no recipients").into());
        }
        let draft = m
            .draft
            .map(|(id, rev)| self.draft_to_send(id, rev, &first.file, account))
            .transpose()?;
        let thread =
            self.conversation_of(account, draft.as_ref().and_then(|s| s.thread), m.thread_id)?;
        let everybody: Vec<Address> = m
            .headers
            .to
            .iter()
            .chain(&m.headers.cc)
            .chain(&m.headers.bcc)
            .cloned()
            .collect();
        let (everybody, subject) = (
            serde_json::to_string(&everybody)?,
            m.headers.subject.clone(),
        );

        let shared = m.sent_copy.is_none();
        let incoming = IncomingMessage {
            r#ref: RemoteRef::Id(String::new()),
            global_id: None,
            thread_key: None,
            mailboxes: Vec::new(),
            flags: RemoteFlags {
                known: Flags::all(),
                set: Flags::SEEN,
            },
            revision: None,
            received_at: m.send_at.max(self.now),
            size: m.sent_copy.as_ref().unwrap_or(&first.file).len(),
            headers: m.headers,
            parts: m.parts,
            preview: None,
            category: Category::default(),
            body: Some(m.body),
            raw: m.sent_copy,
            from_verified: false,
        };
        let to = Written::Outbox { silent: !m.keep };
        let message = self.write_message(account, incoming, to, None, thread)?;
        let thread: i64 = self.conn.query_row(
            "SELECT thread_id FROM message WHERE id = ?1",
            [message],
            |r| r.get(0),
        )?;
        let related = m.related.map(|(m, f)| (m.0, f.bits()));
        self.conn
            .prepare_cached(
                "INSERT INTO outbox(account_id, thread_id, message_id, draft_id, state, scheduled, send_at, recipients,
                   subject, keep, related, related_flags)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?
            .execute(params![
                account,
                thread,
                message,
                draft.as_ref().map(|s| s.id),
                OutboxState::Scheduled as i64,
                m.scheduled,
                m.send_at,
                everybody,
                subject,
                m.keep,
                related.map(|(m, _)| m),
                related.map_or(0, |(_, f)| f),
            ])?;
        let entry = self.conn.last_insert_rowid();
        for (i, c) in m.copies.into_iter().enumerate() {
            self.conn
                .prepare_cached(
                    "INSERT INTO outbox_copy(outbox_id, state, due_at, since, envelope) VALUES(?1, ?2, ?3, ?4, ?5)",
                )?
                .execute(params![
                    entry,
                    OutboxState::Scheduled as i64,
                    m.send_at,
                    (!m.scheduled).then_some(self.now),
                    serde_json::to_string(&c.envelope)?,
                ])?;
            let copy = self.conn.last_insert_rowid();
            self.attach(Owner::Copy, copy, RAW, c.file)?;
            if i == 0 && shared {
                self.share((Owner::Copy, copy), (Owner::Message, message), RAW)?;
            }
        }
        if let Some(s) = draft {
            self.put_draft_away(&s, Phase::Outbox, None)?;
        }
        if m.archive {
            let action = self.log_action(&Action::Archive)?;
            self.act_on_threads(action, [thread], None, i64::MAX, &Action::Archive)?;
            self.conn.execute(
                "UPDATE outbox SET action_id = ?2 WHERE id = ?1",
                [entry, action],
            )?;
        }
        self.conclude(entry)?;
        let answer = SendRes {
            outbox_id: OutboxId(entry),
            thread_id: ThreadId(thread),
            undo_until: m.send_at,
        };
        if !m.keep {
            self.remember_letter(account, &message_id, &answer)?;
        }
        Ok(answer)
    }

    /// The draft, if it is still the one that `file` was made from.
    fn draft_to_send(
        &mut self,
        id: DraftId,
        rev: u32,
        file: &NewFile,
        account: i64,
    ) -> Res<Stored> {
        let s = self
            .stored_draft(id.0)?
            .filter(|s| self.is_up_to_date(s, rev, file))
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::Conflict,
                    "This draft was changed, sent or deleted in the meantime",
                )
            })?;
        if s.account != account {
            return Err(Error::internal("a draft is sent through its own account").into());
        }
        Ok(s)
    }

    /// The first of these conversations that exists in this account.
    fn conversation_of(
        &self,
        account: i64,
        of_draft: Option<i64>,
        asked: Option<ThreadId>,
    ) -> Res<Option<i64>> {
        for t in of_draft.into_iter().chain(asked.map(|t| t.0)) {
            let t = self.current_thread(t)?;
            let ours = "SELECT 1 FROM thread WHERE id = ?1 AND account_id = ?2";
            if self.conn.prepare_cached(ours)?.exists([t, account])? {
                return Ok(Some(t));
            }
        }
        Ok(None)
    }

    /// Returns the id of the draft.
    pub(super) fn cancel_sending(&mut self, id: i64) -> Res<i64> {
        let Some((e, copies)) = self.entry(id)? else {
            return Err(self.no_entry(id)?.into());
        };
        if !copies.iter().all(|c| c.is_untouched()) {
            return Err(Error::new(
                ErrorKind::Conflict,
                "It is too late to take this message back",
            )
            .into());
        }
        let put_away = e.draft.map(|d| self.stored_draft(d)).transpose()?.flatten();
        let draft = match put_away.filter(|s| s.phase == Phase::Outbox) {
            Some(s) => {
                // Where the message is now is where the user sees it, even if conversations were merged.
                self.bring_draft_back(s.id, Some(e.thread))?;
                s.id
            }
            None => self.draft_from(&e)?,
        };
        let mut inverse = None;
        while let Some(action) = e.action {
            match self.undo(action, inverse) {
                Ok((_, true)) => break,
                Ok((log, false)) => inverse = Some(log),
                // The user has undone it already.
                Err(Fault::App(e)) if e.kind == ErrorKind::NotFound => break,
                Err(e) => return Err(e),
            }
        }
        if let Some((item, _)) = outbox_item(self.conn, id)? {
            let state = OutboxState::Cancelled;
            self.changes.sending(OutboxItem {
                state,
                error: None,
                ..item
            });
        }
        self.forget_entry(&e)?;
        Ok(draft)
    }

    /// A draft for something that never was one.
    fn draft_from(&mut self, e: &Entry) -> Res<i64> {
        let message = e
            .message
            .ok_or_else(|| Error::not_found("This message no longer exists"))?;
        let headers = self.detail(message)?.unwrap_or_default().headers;
        let BodyText { text, html, .. } = read_body(self.conn, message)?.unwrap_or_default();
        let encrypt = self.row(message)?.is_some_and(|r| r.has(traits::ENCRYPTED));
        let from = headers
            .from
            .first()
            .map(|a| a.email.as_str())
            .unwrap_or_default();
        let identity: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT id FROM identity WHERE account_id = ?1 ORDER BY email = ?2 COLLATE NOCASE DESC, id LIMIT 1",
            )?
            .query_row(params![e.account, from], |r| r.get(0))
            .optional()?;
        let saved = self.save_draft(
            Draft {
                id: DraftId(0),
                rev: 0,
                account_id: AccountId(e.account),
                identity_id: IdentityId(identity.unwrap_or(0)),
                related: e.related.map(|(m, _)| MessageId(m)),
                thread_id: Some(ThreadId(e.thread)),
                kind: DraftKind::New,
                to: headers.to,
                cc: headers.cc,
                bcc: headers.bcc,
                subject: headers.subject,
                plain_text: html.is_none(),
                html: html.unwrap_or_else(|| crate::drafts::to_html(&text.unwrap_or_default())),
                quote_html: None,
                quote_encrypted: encrypt,
                attachments: Vec::new(),
                sign: false,
                encrypt,
                scheme: CryptoScheme::OpenPgp,
                crypto_chosen: encrypt,
                request_receipt: false,
                high_priority: headers.high_priority,
                on_server: false,
                updated_at: 0,
            },
            true,
        )?;
        Ok(saved.draft_id.0)
    }
}
