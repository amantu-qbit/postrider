//! Invitations, and what the user has answered to them.

use super::decoded::{Decoded, decoded};
use super::letters::{invited, post};
use super::refresh;
use crate::compute::compute;
use crate::session::Session;
use pr_mime::{Content, InviteAnswer, OutgoingHeaders};
use pr_types::api::{Invite, InviteResponse, RespondInviteReq, RespondInviteRes};
use pr_types::{AccountId, Error, PartRole, RemotePart, Result};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Longest name of an event that is used as the name of a note.
const MAX_UID: usize = 300;
/// A comment is a sentence or two.
const MAX_COMMENT: usize = 10_000;

/// The answer to an event.
#[derive(Serialize, Deserialize)]
struct Answer {
    response: InviteResponse,
    /// The time and place that was answered for. When that changes, the organizer asks again.
    of: String,
}

/// Read an invitation. `part` is where it came from.
pub(super) fn read(calendar: &str, parts: &[RemotePart], own: &[String]) -> Option<Invite> {
    let mut invite = pr_mime::parse_invite(calendar, own)?;
    invite.part = parts
        .iter()
        .find(|p| p.role == PartRole::Calendar)
        .map(|p| p.id.clone());
    Some(invite)
}

/// Fill in the user's own answer, if one was given here. It is more recent than what the organizer
/// knew when writing the invitation.
pub(super) async fn add_answer(s: &Session, account: AccountId, invite: &mut Invite) {
    invite.in_calendar = crate::calendar::place_of(s, &invite.uid, invite.start).await;
    let Ok(Some(note)) = s.store.note(Some(account), &note_name(&invite.uid)).await else {
        return;
    };
    if let Ok(answer) = serde_json::from_str::<Answer>(&note)
        && answer.of == occasion(invite)
    {
        invite.my_response = Some(answer.response);
    }
}

/// The invitation in a message, complete.
pub(super) async fn of(s: &Arc<Session>, d: &Arc<Decoded>, own: Vec<String>) -> Option<Invite> {
    d.calendar.as_ref()?;
    let shared = d.clone();
    let read = compute(move || read(shared.calendar.as_deref()?, &shared.parts, &own)).await;
    let mut invite = read.ok().flatten()?;
    // The name of an event that was encrypted is not asked for, since nothing can be stored under it.
    if !d.is_private() {
        add_answer(s, d.account_id, &mut invite).await;
    }
    Some(invite)
}

fn note_name(uid: &str) -> String {
    format!(
        "invite:{}",
        uid.get(..uid.floor_char_boundary(MAX_UID))
            .unwrap_or_default()
    )
}

fn occasion(i: &Invite) -> String {
    let where_to = i.location.as_deref().unwrap_or_default();
    let short = where_to
        .get(..where_to.floor_char_boundary(MAX_UID))
        .unwrap_or_default();
    format!(
        "{} {:?} {} {:?} {short}",
        i.start, i.end, i.all_day, i.recurrence
    )
}

/// `messages.respond_invite`
pub(super) async fn respond(s: &Arc<Session>, req: RespondInviteReq) -> Result<RespondInviteRes> {
    let d = decoded(s, req.message_id).await?;
    if d.is_private() {
        // The answer repeats what was in the message, and would go out for everybody to read.
        return Err(Error::unsupported(
            "This invitation is encrypted, and Postrider cannot encrypt the answer yet. Please write to the organizer yourself.",
        ));
    }
    let session = s.clone();
    // Of two answers in a row the second one has to be the last to go out and to be remembered.
    s.finish(async move {
        let _alone = session.reading.answers.lock().await;
        answer(&session, &d, req).await
    })
    .await
}

async fn answer(
    s: &Arc<Session>,
    d: &Arc<Decoded>,
    req: RespondInviteReq,
) -> Result<RespondInviteRes> {
    let m = s.store.message(d.id).await?;
    let account = s.store.account(m.account_id).await?;
    let own: Vec<String> = account.identities.iter().map(|i| i.email.clone()).collect();
    let (me, now, shared) = (invited(&account, &m.headers), s.now(), d.clone());
    let comment = req
        .comment
        .map(|c| c.trim().chars().take(MAX_COMMENT).collect::<String>())
        .filter(|c| !c.is_empty());
    let made = compute(move || {
        let calendar = shared.calendar.as_deref()?;
        let invite = read(calendar, &shared.parts, &own)
            .filter(|i| i.method.eq_ignore_ascii_case("REQUEST"))?;
        let answer = InviteAnswer {
            response: req.response,
            comment: comment.as_deref(),
            own: &own,
            me: &me,
            now,
        };
        Some((pr_mime::reply_to_invite(calendar, &answer)?, invite))
    });
    let Some((reply, invite)) = made.await? else {
        return Err(Error::invalid("This invitation cannot be answered"));
    };
    let mut headers = OutgoingHeaders::new(reply.from.clone(), now);
    headers.to = vec![reply.to];
    headers.subject = reply.subject;
    headers.answer(&m.headers);
    let content = Content {
        text: Some(reply.text),
        calendar: Some(reply.calendar),
        ..Content::default()
    };
    post(
        s,
        m.account_id,
        &headers,
        &content.into_entity().await?,
        &reply.from.email,
        true,
        None,
    )
    .await?;
    let note = serde_json::to_string(&Answer {
        response: req.response,
        of: occasion(&invite),
    })?;
    s.store
        .set_note(Some(m.account_id), &note_name(&invite.uid), Some(&note))
        .await?;
    // The organizer has the answer already, so an error here must not look as if that had failed.
    if let Some(text) = d.calendar.as_deref()
        && let Err(error) = crate::calendar::answered(s, text, req.response, req.calendar_id).await
    {
        tracing::warn!(%error, "an invitation could not be put into the calendar");
    }
    refresh(s, &m);
    Ok(RespondInviteRes {
        in_calendar: crate::calendar::place_of(s, &invite.uid, invite.start).await,
    })
}
