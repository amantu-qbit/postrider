//! Sending.
//!
//! A message whose header names exactly the people who get it goes to `sendMail` in one request. In
//! all other cases it becomes a draft first. The service then says whom it has understood to be the
//! recipients, which is compared with the envelope, and only after that the draft is sent. This is
//! the way for hidden recipients too: `concepts/outlook-send-mime-message.md` does not mention a Bcc
//! line, and some report that it is ignored.
//!
//! One request sends, and it is never repeated once it may have arrived. That a connection is dead is
//! better found out by another one, which goes ahead unless the service was heard a moment ago
//! ([`Call::critical`]). If the answer is lost all the same, the mailbox tells what has become of the
//! message: a draft keeps its immutable id when it is sent (`concepts/outlook-immutable-id.md`), and
//! whatever was sent is in the folder for sent mail. Only if neither helps, the outcome is uncertain.

pub(crate) mod recipients;

use crate::GraphProvider;
use crate::api::{Body, Call, Failure, Lane, Path, quote};
use crate::drafts::{MAX_MIME, Source, Temporary, header_of};
use crate::mime::{Cut, without};
use crate::model::{Message, Page, Recipient};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pr_types::{Envelope, Error, MessageSource, Result, SubmitCaps, SubmitReceipt};
use recipients::{Header, Plan};
use reqwest::Method;
use serde_json::json;
use std::time::Duration;
use tokio::time::sleep;

/// Exchange Online accepts so much unless the organisation has set another limit
/// (`concepts/outlook-large-attachments.md`).
const MAX_SIZE: u64 = 35 << 20;
const LIMIT: usize = 4 << 20;
/// Pauses before each look at what has become of a message.
const LOOKS: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(12),
];
const RECIPIENTS: &str = "id,isDraft,toRecipients,ccRecipients,bccRecipients";

fn receipt(id: Option<String>) -> SubmitReceipt {
    SubmitReceipt {
        rejected: Vec::new(),
        saved_to_sent: true,
        server_id: id,
    }
}

fn uncertain() -> Error {
    Error::uncertain(
        "The connection broke before Microsoft confirmed the message. It may have been sent",
    )
}

/// Whether the message may be on its way although there was no good answer.
fn may_be_sent(f: &Failure) -> bool {
    match f {
        Failure::Refused(p) => p.is_failure(),
        Failure::NotSent(_) => false,
        Failure::Lost(_) => true,
    }
}

impl GraphProvider {
    /// Whether this account can send, as far as that can be known without doing it.
    pub(crate) async fn check_submission(&self) -> Result<SubmitCaps> {
        let path = Path::new("/me/mailFolders/drafts").query("$select", "id");
        self.api.call(&Call::get(path, Lane::Interactive)).await?;
        Ok(SubmitCaps {
            max_size: Some(MAX_SIZE),
            require_tls: false,
        })
    }

    pub(crate) async fn submit_message(
        &self,
        env: &Envelope,
        message: &dyn MessageSource,
    ) -> Result<SubmitReceipt> {
        if env.require_tls {
            return Err(Error::unsupported(
                "Microsoft cannot promise to pass on the message with encryption only",
            ));
        }
        let raw = header_of(message).await?;
        let header = Header::parse(&raw)?;
        let plan = header.plan(&env.rcpt_to)?;
        if plan.is_plain() && message.len() <= MAX_MIME {
            self.send_at_once(message, &raw, &header, &plan).await
        } else {
            self.send_draft(message, &raw, &header, &plan).await
        }
    }

    async fn send_at_once(
        &self,
        message: &dyn MessageSource,
        raw: &[u8],
        header: &Header<'_>,
        plan: &Plan,
    ) -> Result<SubmitReceipt> {
        let mime = without(message, raw, &Cut::default(), MAX_MIME).await?;
        let mime =
            mime.ok_or_else(|| Error::internal("The message has changed while it was read"))?;
        let body = Body::Mime(BASE64.encode(&mime).into());
        drop(mime);
        match self
            .api
            .call(&Call::post(Path::new("/me/sendMail"), body, Lane::Interactive).critical())
            .await
        {
            Ok(_) => Ok(receipt(None)),
            Err(f) if may_be_sent(&f) => {
                tracing::warn!("no answer to a message that was sent, looking for it");
                // Without a name it cannot be found.
                let id = header.message_id().ok_or_else(uncertain)?;
                self.find_sent(&id, plan).await.map(|id| receipt(Some(id)))
            }
            Err(f) => Err(f.into()),
        }
    }

    /// Looks for a message among those that were sent. Copies for other people can have the same
    /// Message-ID, so the recipients count as well.
    async fn find_sent(&self, message_id: &str, plan: &Plan) -> Result<String> {
        let path = Path::new("/me/mailFolders/sentitems/messages").query("$select", RECIPIENTS);
        let path = path.query(
            "$filter",
            &format!("internetMessageId eq {}", quote(message_id)),
        );
        for pause in LOOKS {
            sleep(pause).await;
            let found: Result<Page<Message>, Failure> = self
                .api
                .json(&Call::get(path.clone(), Lane::Interactive), LIMIT)
                .await;
            let is_it =
                |m: &Message| m.is_draft != Some(true) && !m.id.is_empty() && fits(m, plan, true);
            if let Some(m) = found
                .into_iter()
                .flat_map(|page| page.value.items)
                .find(is_it)
            {
                return Ok(m.id);
            }
        }
        Err(uncertain())
    }

    async fn send_draft(
        &self,
        message: &dyn MessageSource,
        raw: &[u8],
        header: &Header<'_>,
        plan: &Plan,
    ) -> Result<SubmitReceipt> {
        let new = header.rewritten(plan);
        let fitted = Source {
            message,
            before: raw,
            header: &new,
        }
        .fit()
        .await?;
        let (draft, made) = self.create_draft(&fitted.mime, Lane::Interactive).await?;
        drop(fitted.mime);
        let ready = async {
            let agreed = self.address(draft.id(), made, plan).await?;
            if fitted.files.is_empty() {
                return Ok(());
            }
            self.attach(draft.id(), message, &fitted.files).await?;
            // That may have taken minutes, in which somebody could have opened the draft elsewhere.
            let path = Path::new("/me/messages")
                .id(draft.id())
                .query("$select", RECIPIENTS);
            let now: Message = self
                .api
                .json(&Call::get(path, Lane::Interactive), LIMIT)
                .await?;
            if everybody(&now) == everybody(&agreed) {
                return Ok(());
            }
            Err(Error::conflict(
                "The recipients were changed on another device, so the message was not sent",
            ))
        };
        if let Err(e) = ready.await {
            draft.discard().await;
            return Err(e);
        }
        // From here on it is not ours to delete any more.
        let id = draft.keep();
        let send = Call::post(
            Path::new("/me/messages").id(&id).then("/send"),
            Body::Nothing,
            Lane::Interactive,
        )
        .critical();
        match self.api.call(&send).await {
            Ok(_) => Ok(receipt(Some(id))),
            Err(f) if may_be_sent(&f) => {
                tracing::warn!(
                    "no answer to a message that was sent, looking at what became of it"
                );
                self.was_sent(&id).await?;
                Ok(receipt(Some(id)))
            }
            Err(f) => {
                self.temporary(id).discard().await;
                Err(f.into())
            }
        }
    }

    /// Makes sure that exactly the people in the envelope get the message. Returns it with the
    /// addresses that the service has for them.
    async fn address(&self, id: &str, made: Message, plan: &Plan) -> Result<Message> {
        if fits(&made, plan, !plan.is_odd) {
            return Ok(made);
        }
        // Said in a form that cannot be read in another way.
        let list = |all: &[String]| all.iter().map(|a| Recipient::new(a)).collect::<Vec<_>>();
        let mut body = json!({ "bccRecipients": list(&plan.hidden) });
        if !(is_same(&made.to_recipients, &plan.to) && is_same(&made.cc_recipients, &plan.cc)) {
            body["toRecipients"] = json!(list(&plan.to));
            body["ccRecipients"] = json!(list(&plan.cc));
        }
        let path = Path::new("/me/messages").id(id);
        let call = Call {
            body: Body::json(&body)?,
            ..Call::new(Method::PATCH, path.clone(), Lane::Interactive)
        };
        self.api.call(&call.repeatable()).await?;
        // Not what the answer to the change says, but what is there.
        let get = Call::get(path.query("$select", RECIPIENTS), Lane::Interactive);
        let now: Message = self.api.json(&get, LIMIT).await?;
        if fits(&now, plan, true) {
            Ok(now)
        } else {
            Err(misunderstood())
        }
    }

    /// Returns if a draft has been sent, as far as the mailbox knows.
    async fn was_sent(&self, id: &str) -> Result<()> {
        let path = Path::new("/me/messages")
            .id(id)
            .query("$select", "id,isDraft");
        for pause in LOOKS {
            sleep(pause).await;
            let now: Result<Message, Failure> = self
                .api
                .json(&Call::get(path.clone(), Lane::Interactive), LIMIT)
                .await;
            if now.is_ok_and(|m| m.is_draft == Some(false)) {
                return Ok(());
            }
        }
        Err(uncertain())
    }

    pub(crate) fn temporary(&self, id: String) -> Temporary<'_> {
        Temporary::new(self, id)
    }
}

fn misunderstood() -> Error {
    Error::protocol(
        "Microsoft has understood the recipients in another way, so the message was not sent",
    )
}

fn addresses(list: &[Recipient]) -> Vec<String> {
    list.iter()
        .map(|r| {
            r.email_address
                .address
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_lowercase()
        })
        .collect()
}

/// Everybody who gets a draft, in To, Cc and Bcc.
fn everybody(m: &Message) -> [Vec<String>; 3] {
    [&m.to_recipients, &m.cc_recipients, &m.bcc_recipients].map(|list| {
        let mut list = addresses(list);
        list.sort_unstable();
        list
    })
}

fn is_same(theirs: &[Recipient], ours: &[String]) -> bool {
    addresses(theirs) == ours.iter().map(|a| a.to_lowercase()).collect::<Vec<_>>()
}

/// Whether the service has the same recipients as the plan.
///
/// `renamed`: it may name somebody in its own directory by another address than we did, so lists of
/// the same length count as the same. That is only safe where a name cannot have been taken for an
/// address.
fn fits(m: &Message, plan: &Plan, renamed: bool) -> bool {
    let lists = [
        (&m.to_recipients, &plan.to),
        (&m.cc_recipients, &plan.cc),
        (&m.bcc_recipients, &plan.hidden),
    ];
    if renamed
        && lists
            .iter()
            .all(|(theirs, ours)| theirs.len() == ours.len())
    {
        return true;
    }
    // Somebody who is named twice may have been left out the second time.
    let mut now: Vec<String> = lists.iter().flat_map(|(list, _)| addresses(list)).collect();
    let mut wanted: Vec<String> = lists
        .iter()
        .flat_map(|(_, list)| list.iter())
        .map(|a| a.to_lowercase())
        .collect();
    for list in [&mut now, &mut wanted] {
        list.sort_unstable();
        list.dedup();
    }
    now == wanted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(to: &str, cc: &str, bcc: &str) -> Message {
        let list = |all: &str| all.split_whitespace().map(Recipient::new).collect();
        Message {
            to_recipients: list(to),
            cc_recipients: list(cc),
            bcc_recipients: list(bcc),
            ..Message::default()
        }
    }
    fn plan(to: &str, cc: &str, hidden: &str) -> Plan {
        let list = |all: &str| all.split_whitespace().map(str::to_owned).collect();
        Plan {
            to: list(to),
            cc: list(cc),
            hidden: list(hidden),
            ..Plan::default()
        }
    }

    #[test]
    fn the_same_recipients() {
        for renamed in [true, false] {
            assert!(fits(
                &message("a@x b@x", "c@x", ""),
                &plan("a@x b@x", "c@x", ""),
                renamed
            ));
            assert!(fits(&message("A@X", "", ""), &plan("a@x", "", ""), renamed));
            assert!(fits(
                &message("a@x", "", ""),
                &plan("a@x a@x", "", ""),
                renamed
            ));
            assert!(!fits(
                &message("a@x b@x", "", ""),
                &plan("a@x", "", ""),
                renamed
            ));
            assert!(!fits(
                &message("a@x", "", ""),
                &plan("a@x", "", "b@x"),
                renamed
            ));
            assert!(!fits(&message("", "", ""), &plan("a@x", "", ""), renamed));
            assert!(!fits(
                &message("a@x", "", "c@x"),
                &plan("", "", "c@x"),
                renamed
            ));
        }
        // The first address of somebody instead of the second, or a trap.
        assert!(fits(
            &message("ann@x", "", ""),
            &plan("info@x", "", ""),
            true
        ));
        assert!(!fits(
            &message("ann@x", "", ""),
            &plan("info@x", "", ""),
            false
        ));
    }
}
