//! Sending (RFC 8621, 7).
//!
//! First the message is uploaded, which nobody can see. A single request does all the rest: it
//! stores the message among the drafts, submits it, moves it to Sent if that has worked, and asks
//! what has become of each recipient. So there is exactly one answer whose loss leaves it open
//! whether the message is on its way. Whatever comes before can be repeated, and what comes after
//! only tidies up.

use crate::client::Repeat;
use crate::errors::{MethodError, SetError};
use crate::provider::JmapProvider;
use crate::sender::{choose, sender_of};
use crate::session::Session;
use crate::set::{Created, SetResult};
use crate::wire::{Reply, Request, lenient, object, or_default};
use pr_types::{
    Envelope, Error, ErrorKind, MailboxRole, MessageSource, Priority, RejectedRecipient, RemoteRef,
    Result, SubmitCaps, SubmitReceipt,
};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

const MAIL: &str = "mail";
const SENDING: &str = "sending";
/// For what does not change the outcome any more.
const TIDYING_UP: Duration = Duration::from_secs(10);

/// The mailboxes a message is in, before and after.
struct Places {
    first: String,
    /// `None` if the account has no mailbox for sent mail. Nothing is kept then.
    sent: Option<String>,
}

/// The message on the server.
enum Stored {
    /// An upload, which will vanish by itself.
    Blob(String),
    Email {
        id: String,
        is_ours: bool,
    },
}

struct Sending<'a> {
    session: Arc<Session>,
    env: &'a Envelope,
    from: String,
    identity: String,
    places: Places,
    message: Stored,
    recipients: Vec<String>,
    rejected: Vec<RejectedRecipient>,
    met: Vec<Objection>,
}

/// Something a server may have against the request that can be changed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Objection {
    /// It has the same message already, perhaps as the draft that the user has written.
    Exists,
    /// It does not find a message that is made in the same request.
    Reference,
    /// The mailboxes are others than we thought.
    Places,
    /// The identities are.
    Identity,
}

/// What the server says to an attempt.
enum Answer {
    /// The message is on its way.
    Sent(Sent),
    /// It is among the drafts, and that was all that fitted into the request.
    Stored(String),
    /// It is not on its way. If it is among the drafts, this is its id there.
    Refused(Option<String>, Refusal),
}

struct Sent {
    email: Option<String>,
    is_filed: bool,
    statuses: HashMap<String, Status>,
}

/// An error, with the details if it is about the object we wanted to create.
struct Refusal {
    error: Error,
    details: Box<SetError>,
}

impl From<SetError> for Refusal {
    fn from(details: SetError) -> Self {
        Self {
            error: details.clone().into(),
            details: Box::new(details),
        }
    }
}

impl From<MethodError> for Refusal {
    fn from(e: MethodError) -> Self {
        Self {
            error: e.into(),
            details: Box::default(),
        }
    }
}

/// What has become of a recipient.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Status {
    #[serde(deserialize_with = "or_default")]
    smtp_reply: String,
    #[serde(deserialize_with = "or_default")]
    delivered: String,
}

fn uncertain() -> Error {
    Error::uncertain(
        "The connection broke before the server confirmed the message. It may have been sent",
    )
}

impl JmapProvider {
    /// Whether this account can send, and what.
    pub(crate) async fn check_submission(&self) -> Result<SubmitCaps> {
        let session = self.client.refresh().await?;
        let Some(submission) = &session.submission else {
            return Err(Error::unsupported(
                "This server does not send mail for this account",
            ));
        };
        if self.fetch_identities().await?.is_empty() {
            return Err(Error::permission(
                "The mail server does not let this account send mail",
            ));
        }
        Ok(SubmitCaps {
            max_size: Some(session.limits.upload_size),
            require_tls: submission.require_tls,
        })
    }

    pub(crate) async fn submit_message(
        &self,
        env: &Envelope,
        message: &dyn MessageSource,
    ) -> Result<SubmitReceipt> {
        let session = self.client.session().await?;
        let Some(submission) = &session.submission else {
            return Err(Error::unsupported(
                "This server does not send mail for this account",
            ));
        };
        if env.require_tls && !submission.require_tls {
            return Err(Error::unsupported(
                "The server cannot promise to pass on the message with encryption only",
            ));
        }
        if env.rcpt_to.is_empty() {
            // The server would take the recipients from the header.
            return Err(Error::invalid("The message has no recipients"));
        }
        let from = sender_of(message).await?;
        let (blob, identity, places) = tokio::try_join!(
            self.upload(message),
            self.identity_for(&from),
            self.places_for_sending()
        )?;
        let mut seen = HashSet::new();
        let mut sending = Sending {
            recipients: env
                .rcpt_to
                .iter()
                .filter(|r| seen.insert(r.as_str()))
                .cloned()
                .collect(),
            message: Stored::Blob(blob),
            rejected: Vec::new(),
            met: Vec::new(),
            session,
            env,
            from,
            identity,
            places,
        };
        let error = loop {
            let refusal = match self.attempt(&sending).await {
                Ok(Answer::Sent(sent)) => return self.conclude(sending, sent).await,
                Ok(Answer::Stored(id)) => {
                    sending.message = Stored::Email { id, is_ours: true };
                    continue;
                }
                Ok(Answer::Refused(id, refusal)) => {
                    sending.keep(id);
                    refusal
                }
                Err(e) if e.kind == ErrorKind::Uncertain => return Err(e),
                Err(e) => break e,
            };
            if let Err(e) = self.meet(&mut sending, refusal).await {
                break e;
            }
        };
        self.discard(&sending.message).await;
        Err(error)
    }

    /// Changes what the server objects to, so that another attempt makes sense. Each objection is met
    /// once.
    async fn meet(&self, s: &mut Sending<'_>, Refusal { error, details }: Refusal) -> Result<()> {
        if details.is("invalidRecipients") {
            // Nobody has got it, so the others still can. There are fewer each time.
            return if s.leave_out(&details) && !s.recipients.is_empty() {
                Ok(())
            } else {
                Err(error)
            };
        }
        let objection = if details.is("alreadyExists") {
            Objection::Exists
        } else if details.concerns("mailboxIds") {
            Objection::Places
        } else if details.concerns("identityId") {
            Objection::Identity
        } else if details.concerns("emailId") || details.is("notFound") {
            Objection::Reference
        } else {
            return Err(error);
        };
        if s.met.contains(&objection) {
            return Err(error);
        }
        s.met.push(objection);
        match (objection, details.existing_id) {
            (Objection::Exists, Some(id)) => s.message = Stored::Email { id, is_ours: false },
            (Objection::Places, _) => {
                self.mailboxes.set(None);
                s.places = self.places_for_sending().await?;
            }
            (Objection::Identity, _) => {
                self.identities.set(None);
                s.identity = self.identity_for(&s.from).await?;
            }
            // By now we know its id.
            (Objection::Reference, _) if matches!(s.message, Stored::Email { .. }) => {}
            _ => return Err(error),
        }
        Ok(())
    }

    /// Makes the request.
    async fn attempt(&self, s: &Sending<'_>) -> Result<Answer> {
        let mut request = Request::new(s.session.clone());
        let import = match &s.message {
            Stored::Blob(blob) => {
                let email = json!({
                    "blobId": blob,
                    "mailboxIds": { s.places.first.as_str(): true },
                    // Until it is sent it is a draft, also to everybody else who sees it.
                    "keywords": { "$draft": true, "$seen": true },
                });
                Some(request.call("Email/import", json!({ "emails": { MAIL: email } })))
            }
            Stored::Email { .. } => None,
        };
        if let Some(import) = import.filter(|_| !request.has_room()) {
            let reply = self
                .client
                .request(&request, Priority::Interactive, Repeat::Never)
                .await?;
            return Ok(match import_of(&reply, import) {
                Ok(id) => Answer::Stored(id),
                Err(e) => Answer::Refused(None, e),
            });
        }
        let submit = request.call("EmailSubmission/set", s.submission());
        let status = request.has_room().then(|| {
            let ask = json!({ "ids": [format!("#{SENDING}")], "properties": ["deliveryStatus"] });
            request.call("EmailSubmission/get", ask)
        });
        let reply = match self
            .client
            .request(&request, Priority::Interactive, Repeat::Never)
            .await
        {
            Ok(reply) => reply,
            Err(f) if f.maybe_done => {
                tracing::warn!(error = %f.error, "no answer to a submission");
                return Err(uncertain());
            }
            Err(f) => return Err(f.error),
        };

        let imported = import.map(|call| import_of(&reply, call));
        let email = match (&s.message, &imported) {
            (Stored::Email { id, .. }, _) | (_, Some(Ok(id))) => Some(id.clone()),
            _ => None,
        };
        let submitted = reply.get::<SetResult<IgnoredAny>>(submit, "EmailSubmission/set");
        let refusal = match submitted {
            Ok(mut result) => {
                if result.created.contains_key(SENDING) {
                    let is_filed = is_filed(&reply, submit, email.as_deref());
                    let statuses = status
                        .map(|call| statuses_of(&reply, call))
                        .unwrap_or_default();
                    return Ok(Answer::Sent(Sent {
                        email,
                        is_filed,
                        statuses,
                    }));
                }
                result.not_created.remove(SENDING).map(Refusal::from)
            }
            // After any other error at this level the server is in the state it was in before
            // (RFC 8620, 3.6.2).
            Err(e)
                if matches!(
                    e.kind.as_str(),
                    "serverPartialFail" | "unreadable" | "missing"
                ) =>
            {
                None
            }
            Err(e) => Some(e.into()),
        };
        // Without a message there is nothing to send, whatever else is in the answer.
        if let Some(Err(e)) = imported
            && !matches!(e.details.kind.as_str(), "unreadable" | "missing")
        {
            return Ok(Answer::Refused(None, e));
        }
        match refusal {
            Some(refusal) => Ok(Answer::Refused(email, refusal)),
            None => {
                tracing::warn!("the server does not say what has become of a submission");
                Err(uncertain())
            }
        }
    }

    /// The message is on its way, and no error from here on may make that look otherwise.
    async fn conclude(&self, mut sending: Sending<'_>, sent: Sent) -> Result<SubmitReceipt> {
        sending.keep(sent.email);
        let mut accepted = false;
        let mut refused = None;
        for email in &sending.recipients {
            match sent.statuses.get(&email.to_ascii_lowercase()) {
                Some(status) if status.delivered == "no" => {
                    let (code, message) = code_of(&status.smtp_reply);
                    refused.get_or_insert_with(|| refusal_of(&status.smtp_reply));
                    sending.rejected.push(RejectedRecipient {
                        email: email.clone(),
                        code,
                        message,
                    });
                }
                _ => accepted = true,
            }
        }
        if let (false, Some(error)) = (accepted, refused) {
            // That is final, so nobody gets it.
            self.discard(&sending.message).await;
            return Err(error);
        }
        let id = match &sending.message {
            Stored::Email { id, .. } => Some(id.clone()),
            Stored::Blob(_) => None,
        };
        let saved_to_sent = match &sending.places.sent {
            None => false,
            Some(_) if sent.is_filed => true,
            Some(sent) => {
                let filed = match &id {
                    Some(id) => timeout(TIDYING_UP, self.file(id, &sending.places.first, sent))
                        .await
                        .is_ok_and(|ok| ok),
                    None => false,
                };
                if !filed {
                    // The caller puts a copy there, and there should not be two.
                    self.discard(&sending.message).await;
                }
                filed
            }
        };
        self.fleeting.remember(id.clone());
        Ok(SubmitReceipt {
            rejected: sending.rejected,
            saved_to_sent,
            server_id: id.filter(|_| saved_to_sent),
        })
    }

    /// Moves a message to Sent that the server has left among the drafts.
    async fn file(&self, id: &str, first: &str, sent: &str) -> bool {
        let session = match self.client.session().await {
            Ok(session) => session,
            Err(_) => return false,
        };
        let arguments = json!({ "update": { id: filing(first, sent) } });
        match self
            .ask::<SetResult>(&session, "Email/set", arguments)
            .await
        {
            Ok(Ok(result)) => result.updated.contains_key(id),
            _ => false,
        }
    }

    /// Removes a message that has not been sent, unless it was there before.
    async fn discard(&self, message: &Stored) {
        if let Stored::Email { id, is_ours: true } = message {
            let refs = [RemoteRef::Id(id.clone())];
            match timeout(TIDYING_UP, self.delete_messages(&refs)).await {
                Ok(Ok(outcome)) if outcome.failed.is_empty() => {}
                _ => tracing::warn!("a message that was not sent stays among the drafts"),
            }
        }
    }

    /// The id of the identity for the sender of a message.
    async fn identity_for(&self, from: &str) -> Result<String> {
        if let Some(known) = self.identities.get()
            && let Some(identity) = choose(&known, from)
        {
            return Ok(identity.id.clone());
        }
        let now = self.fetch_identities().await?;
        match choose(&now, from) {
            Some(identity) => Ok(identity.id.clone()),
            None => Err(Error::permission(
                "The mail server does not know the sender's address as one of this account",
            )),
        }
    }

    async fn places_for_sending(&self) -> Result<Places> {
        let mailboxes = self.known_mailboxes().await?;
        let with = |role| mailboxes.role(role).map(|m| m.id.clone());
        let sent = with(MailboxRole::Sent);
        // It is there for a moment only, so any will do, but some would surprise less than others.
        let first = with(MailboxRole::Drafts)
            .or_else(|| sent.clone())
            .or_else(|| with(MailboxRole::Inbox))
            .or_else(|| mailboxes.all.first().map(|m| m.id.clone()))
            .ok_or_else(|| Error::protocol("The mail server lists no mailboxes"))?;
        Ok(Places { first, sent })
    }
}

impl Sending<'_> {
    /// The message is there under this id, because we have just put it there.
    fn keep(&mut self, id: Option<String>) {
        if let (Stored::Blob(_), Some(id)) = (&self.message, id) {
            self.message = Stored::Email { id, is_ours: true };
        }
    }

    /// The arguments for `EmailSubmission/set`.
    fn submission(&self) -> Value {
        let address =
            |email: &str, parameters: Value| json!({ "email": email, "parameters": parameters });
        let recipients: Vec<Value> = self
            .recipients
            .iter()
            .map(|r| address(r, Value::Null))
            .collect();
        let parameters = if self.env.require_tls {
            json!({ "REQUIRETLS": null })
        } else {
            Value::Null
        };
        let email = match &self.message {
            Stored::Blob(_) => format!("#{MAIL}"),
            Stored::Email { id, .. } => id.clone(),
        };
        let submission = json!({
            "identityId": self.identity,
            "emailId": email,
            "envelope": { "mailFrom": address(&self.env.mail_from, parameters), "rcptTo": recipients },
        });
        let this = format!("#{SENDING}");
        match &self.places.sent {
            Some(sent) => json!({
                "create": { SENDING: submission },
                "onSuccessUpdateEmail": { this: filing(&self.places.first, sent) },
            }),
            None => json!({ "create": { SENDING: submission }, "onSuccessDestroyEmail": [this] }),
        }
    }

    /// Goes on without the recipients the server does not take. `false` if it does not say which.
    fn leave_out(&mut self, e: &SetError) -> bool {
        let refused: HashSet<String> = e
            .invalid_recipients
            .iter()
            .flatten()
            .map(|r| r.to_ascii_lowercase())
            .collect();
        let (out, left): (Vec<_>, Vec<_>) = std::mem::take(&mut self.recipients)
            .into_iter()
            .partition(|r| refused.contains(&r.to_ascii_lowercase()));
        self.recipients = left;
        let any = !out.is_empty();
        let message = e
            .description
            .clone()
            .unwrap_or_else(|| "The mail server does not accept this address".into());
        self.rejected
            .extend(out.into_iter().map(|email| RejectedRecipient {
                email,
                code: None,
                message: message.clone(),
            }));
        any
    }
}

/// The patch that turns a draft into sent mail.
fn filing(first: &str, sent: &str) -> Value {
    let mut patch = vec![("keywords/$draft".to_owned(), Value::Null)];
    if first != sent {
        patch.push((format!("mailboxIds/{first}"), Value::Null));
        patch.push((format!("mailboxIds/{sent}"), true.into()));
    }
    object(patch)
}

/// The id of the message that was imported.
fn import_of(reply: &Reply, call: usize) -> Result<String, Refusal> {
    match reply.get::<SetResult<Created>>(call, "Email/import") {
        Ok(result) => match result.the_created(MAIL) {
            Ok(created) => Ok(created.id),
            Err(e) if e.kind.is_empty() => Err(unclear("missing")),
            Err(e) => Err(e.into()),
        },
        Err(e)
            if matches!(
                e.kind.as_str(),
                "serverPartialFail" | "unreadable" | "missing"
            ) =>
        {
            Err(unclear("missing"))
        }
        Err(e) => Err(e.into()),
    }
}

/// The answer does not say what has happened.
fn unclear(kind: &str) -> Refusal {
    Refusal {
        error: MethodError::missing().into(),
        details: Box::new(SetError {
            kind: kind.into(),
            ..SetError::default()
        }),
    }
}

/// Whether the message has been moved to Sent. The answer to that has the same id as the
/// submission it followed from.
fn is_filed(reply: &Reply, submit: usize, email: Option<&str>) -> bool {
    match reply.get::<SetResult>(submit, "Email/set") {
        Ok(result) => match email {
            Some(id) => result.updated.contains_key(id),
            None => !result.updated.is_empty(),
        },
        Err(_) => false,
    }
}

/// What has become of each recipient, by address in lower case. Many servers do not say.
fn statuses_of(reply: &Reply, call: usize) -> HashMap<String, Status> {
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    struct Submission {
        #[serde(deserialize_with = "lenient")]
        delivery_status: Option<HashMap<String, Status>>,
    }
    #[derive(Deserialize)]
    struct Got {
        #[serde(default)]
        list: Vec<Submission>,
    }
    let got: Got = match reply.get(call, "EmailSubmission/get") {
        Ok(got) => got,
        Err(_) => return HashMap::new(),
    };
    let statuses = got
        .list
        .into_iter()
        .filter_map(|s| s.delivery_status)
        .flatten();
    statuses
        .map(|(email, status)| (email.to_ascii_lowercase(), status))
        .collect()
}

/// The code at the beginning of an SMTP reply, and the rest.
fn code_of(reply: &str) -> (Option<u16>, String) {
    let reply = reply.trim();
    match reply.split_at_checked(3) {
        Some((code, rest)) if rest.is_empty() || rest.starts_with([' ', '-']) => match code.parse()
        {
            Ok(code) => (Some(code), rest.trim_start_matches([' ', '-']).to_owned()),
            Err(_) => (None, reply.to_owned()),
        },
        _ => (None, reply.to_owned()),
    }
}

/// The error for a message that nobody gets, in the kinds that sending over SMTP uses.
fn refusal_of(reply: &str) -> Error {
    let (code, words) = code_of(reply);
    let status = words.split_whitespace().next().unwrap_or_default();
    let error = if status.starts_with("5.2.2") || code == Some(552) {
        Error::quota("The mailbox of the recipient is full")
    } else if status.starts_with("5.2.3") || status.starts_with("5.3.4") {
        Error::quota("The message is larger than the recipient accepts")
    } else if status.starts_with("5.1.3") || matches!(code, Some(501 | 553)) {
        Error::invalid("The address of the recipient is not valid")
    } else if status.starts_with("5.7.") {
        Error::permission("The server does not pass on mail to the recipient")
    } else {
        Error::not_found("The recipient does not exist")
    };
    error.with_detail(reply.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_of_other_servers() {
        assert_eq!(
            code_of("550 5.1.1 No such user"),
            (Some(550), "5.1.1 No such user".into())
        );
        assert_eq!(code_of(" 550-odd "), (Some(550), "odd".into()));
        assert_eq!(code_of("550"), (Some(550), String::new()));
        for other in ["", "no", "delivery failed", "5501 x", "€€"] {
            assert_eq!(code_of(other), (None, other.into()));
        }
        let kind = |reply: &str| refusal_of(reply).kind;
        assert_eq!(kind("550 5.1.1 No such user"), ErrorKind::NotFound);
        assert_eq!(kind("552 5.2.2 Full"), ErrorKind::Quota);
        assert_eq!(kind("554 5.7.1 No relaying"), ErrorKind::Permission);
        assert_eq!(kind("553 Bad address"), ErrorKind::Invalid);
        assert_eq!(kind(""), ErrorKind::NotFound);
    }

    #[test]
    fn a_draft_becomes_sent_mail() {
        let patch = json!({ "keywords/$draft": null, "mailboxIds/d": null, "mailboxIds/s": true });
        assert_eq!(filing("d", "s"), patch);
        // Without a mailbox for drafts it has been in the right place all the time.
        assert_eq!(filing("s", "s"), json!({ "keywords/$draft": null }));
    }
}
