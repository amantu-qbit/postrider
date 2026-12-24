//! Storing a message.
//!
//! From MIME the service makes drafts only (`concepts/outlook-create-send-messages.md`). That is
//! what most messages are that somebody stores. For the others there is a detour: the draft is read
//! back in the form of properties, and from those a second message is made that says in the MAPI
//! property for its flags that it is no draft. `singlevaluelegacyextendedproperty-post-singlevalueextendedproperties.md`
//! allows to set such properties when a message is created. That this one is respected is known only
//! from other programs that do the same, so the answer is checked.

use crate::GraphProvider;
use crate::api::{Body, Call, Failure, Lane, Path, quote};
use crate::drafts::{Source, attachment, header_of, is_no};
use crate::message::LAST_VERB;
use crate::mime::{Files, Step, Survey};
use crate::model::{Message, Page, Recipient};
use crate::ops::{is, remember};
use crate::submit::recipients::Header;
use crate::time;
use pr_types::{Error, Flags, MessageSource, OpOutcome, RemoteRef, Result, Timestamp};
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

const LIMIT: usize = 16 << 20;
/// All files of a message that is no draft go into one request with it.
const MAX_FILES: u64 = 2_800_000;
/// The header as it came, for whoever wants to look at it. More of it would not fit into a property.
const MAX_TRANSPORT: usize = 60 << 10;

const LANE: Lane = Lane::Background;

const MAX_REMEMBERED: usize = 64;

/// The versions of the drafts we have stored, by id. The caller learns them from the next sync, but the draft may be
/// saved again before that, and somebody else can have written in it by then.
#[derive(Default)]
pub(crate) struct Created(Mutex<HashMap<String, String>>);

impl Created {
    fn remember(&self, id: String, version: String) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= MAX_REMEMBERED {
            all.clear();
        }
        all.insert(id, version);
    }

    fn version(&self, id: &str) -> Option<String> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.get(id).cloned()
    }
}

/// What [`pr_types::RemoteOp::Append`] says.
pub(crate) struct New<'a> {
    pub mailbox: &'a str,
    pub flags: Flags,
    pub received_at: Option<Timestamp>,
    pub message_id: &'a str,
}

fn message(id: &str) -> Path {
    Path::new("/me/messages").id(id)
}

fn flag_status(flags: Flags) -> &'static str {
    if flags.contains(Flags::FLAGGED) {
        "flagged"
    } else {
        "notFlagged"
    }
}

impl GraphProvider {
    pub(crate) async fn append(
        &self,
        new: New<'_>,
        source: &dyn MessageSource,
        replace: Option<(RemoteRef, Option<String>)>,
        retry: bool,
    ) -> Result<OpOutcome> {
        let name = format!(
            "<{}>",
            new.message_id
                .trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
        );
        let earlier = if retry {
            self.find_stored(new.mailbox, &name).await?
        } else {
            None
        };
        let id = match earlier {
            Some(id) => id,
            None if new.flags.contains(Flags::DRAFT) => {
                self.store_draft(&new, &name, source).await?
            }
            None => self.store_other(&new, &name, source).await?,
        };
        let mut outcome = OpOutcome {
            created: Some(RemoteRef::Id(id.clone())),
            ..OpOutcome::default()
        };
        // Only now that the new one is known to exist.
        if let Some((old, revision)) = replace.filter(|(old, _)| *old != RemoteRef::Id(id))
            && let Err(e) = self.retire(&old, revision, new.mailbox).await
        {
            outcome.failed.push((old, e));
        }
        Ok(outcome)
    }

    /// The message, if an earlier attempt has stored it.
    async fn find_stored(&self, mailbox: &str, name: &str) -> Result<Option<String>> {
        let path = Path::new("/me/mailFolders")
            .id(mailbox)
            .then("/messages")
            .query("$select", "id")
            .query("$top", "1");
        let path = path.query("$filter", &format!("internetMessageId eq {}", quote(name)));
        let page: Page<Message> = self.api.json(&Call::get(path, LANE), LIMIT).await?;
        Ok(page
            .value
            .items
            .into_iter()
            .map(|m| m.id)
            .find(|id| !id.is_empty()))
    }

    async fn store_draft(
        &self,
        new: &New<'_>,
        name: &str,
        source: &dyn MessageSource,
    ) -> Result<String> {
        let raw = header_of(source).await?;
        let header = Header::parse(&raw).ok();
        // A draft whose files are still to come has no name, so that another attempt cannot take it
        // for the complete one.
        let nameless = header.as_ref().map(|h| h.without(&["message-id"]));
        let mut fitted = Source {
            message: source,
            before: &raw,
            header: &raw,
        }
        .fit()
        .await?;
        if let (false, Some(header)) = (fitted.files.is_empty(), &nameless) {
            fitted = Source {
                message: source,
                before: &raw,
                header,
            }
            .fit()
            .await?;
        }
        let (draft, mut made) = self.create_draft(&fitted.mime, LANE).await?;
        drop(fitted.mime);
        // Which version it is, as long as we know that.
        let mut version = made.change_key.take().filter(|_| fitted.files.is_empty());
        let complete = async {
            self.attach(draft.id(), source, &fitted.files).await?;
            let hidden = header.as_ref().map(Header::hidden).unwrap_or_default();
            let changes = differences(&made, new, name, &hidden);
            if !changes.is_empty() {
                version = None;
                let call = Call::new(Method::PATCH, message(draft.id()), LANE).repeatable();
                self.api
                    .call(&Call {
                        body: Body::json(&changes)?,
                        ..call
                    })
                    .await?;
            }
            if made.parent_folder_id.as_deref() == Some(new.mailbox)
                || new.mailbox == self.folders.drafts(&self.api, LANE).await?
            {
                return Ok(None);
            }
            let body = Body::json(&json!({ "destinationId": new.mailbox }))?;
            let moved: Message = self
                .api
                .json(
                    &Call::post(message(draft.id()).then("/move"), body, LANE),
                    LIMIT,
                )
                .await?;
            version = None;
            Ok::<_, Error>(Some(moved.id).filter(|id| !id.is_empty()))
        };
        match complete.await {
            Ok(moved) => {
                let kept = draft.keep();
                let id = moved.unwrap_or(kept);
                self.note_version(&id, version).await;
                Ok(id)
            }
            Err(e) => {
                draft.discard().await;
                Err(e)
            }
        }
    }

    /// Not worth a failure: without it, the next version takes the place of whatever is there by then.
    async fn note_version(&self, id: &str, known: Option<String>) {
        let version = match known {
            Some(version) => Some(version),
            None => {
                let call = Call::get(message(id).query("$select", "id,changeKey"), LANE);
                let now = self.api.json::<Message>(&call, LIMIT).await;
                now.ok().and_then(|m| m.change_key)
            }
        };
        if let Some(version) = version {
            self.created.remember(id.to_owned(), version);
        }
    }

    /// A message that is no draft.
    async fn store_other(
        &self,
        new: &New<'_>,
        name: &str,
        source: &dyn MessageSource,
    ) -> Result<String> {
        let no = || {
            Error::unsupported(
                "Microsoft takes nothing but drafts from other programs, so this message cannot be stored there",
            )
        };
        if is(&self.refused.imports) {
            return Err(no());
        }
        let raw = header_of(source).await?;
        let header = Header::parse(&raw).ok();
        let nameless = header
            .as_ref()
            .map_or_else(|| raw.clone(), |h| h.without(&["message-id"]));
        let (fitted, survey) = Source {
            message: source,
            before: &raw,
            header: &nameless,
        }
        .strip()
        .await?;
        if survey.is_sealed {
            return Err(Error::unsupported(
                "Microsoft would alter this signed or encrypted message, so it cannot be stored there",
            ));
        }
        if fitted
            .files
            .iter()
            .fold(0u64, |sum, f| sum.saturating_add(f.size))
            > MAX_FILES
        {
            return Err(Error::unsupported(
                "Microsoft accepts messages with large attachments as drafts only",
            ));
        }
        // The service is better at reading old mail than anything we could send it instead.
        let (draft, _) = self.create_draft(&fitted.mime, LANE).await?;
        let made = async {
            let properties = self.properties(draft.id(), &survey).await?;
            let body = self
                .describe(
                    new,
                    name,
                    &raw,
                    header.as_ref(),
                    properties,
                    &fitted.files,
                    source,
                )
                .await?;
            let path = Path::new("/me/mailFolders")
                .id(new.mailbox)
                .then("/messages");
            match self
                .api
                .json::<Message>(&Call::post(path, Body::json(&body)?, LANE), LIMIT)
                .await
            {
                Ok(m) if m.is_draft == Some(false) && !m.id.is_empty() => Ok(m.id),
                Ok(m) => {
                    remember(&self.refused.imports);
                    self.temporary(m.id).discard().await;
                    Err(no())
                }
                Err(Failure::Refused(p)) if is_no(&p) => {
                    remember(&self.refused.imports);
                    Err(no().with_detail(Error::from(p).detail.unwrap_or_default()))
                }
                Err(e) => Err(e.into()),
            }
        };
        let made = made.await;
        draft.discard().await;
        made
    }

    /// What the service has read in a message.
    async fn properties(&self, id: &str, survey: &Survey) -> Result<Map<String, Value>> {
        let select =
            "subject,body,from,sender,toRecipients,ccRecipients,bccRecipients,replyTo,importance";
        let form = if survey.has_html { "html" } else { "text" };
        let call = Call::get(message(id).query("$select", select), LANE).prefer(format!(
            "outlook.body-content-type=\"{form}\", outlook.allow-unsafe-html"
        ));
        let mut all: Map<String, Value> = self.api.json(&call, LIMIT).await?;
        all.retain(|name, value| select.split(',').any(|s| s == name) && !value.is_null());
        Ok(all)
    }

    #[expect(clippy::too_many_arguments, reason = "it is one step of one function")]
    async fn describe(
        &self,
        new: &New<'_>,
        name: &str,
        raw: &[u8],
        header: Option<&Header<'_>>,
        mut m: Map<String, Value>,
        files: &[crate::mime::File],
        source: &dyn MessageSource,
    ) -> Result<Map<String, Value>> {
        let mut attachments = Vec::with_capacity(files.len());
        let mut reader = Files::open(source, files).await?;
        while let Some(step) = reader.next().await? {
            match step {
                Step::Begin(file) => attachments.push((file, Vec::new())),
                Step::Data(data) => {
                    if let Some((_, whole)) = attachments.last_mut() {
                        whole.extend_from_slice(&data);
                    }
                }
                Step::End => {}
            }
        }
        let value = |name: &str| header.and_then(|h| h.value(name));
        let received = new.received_at.unwrap_or_else(time::now);
        let sent = value("date")
            .and_then(|d| time::parse_header(&d))
            .unwrap_or(received);
        let transport = String::from_utf8_lossy(raw);
        let transport = transport
            .get(..transport.floor_char_boundary(MAX_TRANSPORT))
            .unwrap_or_default();
        let mut properties = vec![
            // PidTagMessageFlags without the one for "not sent".
            json!({ "id": "Integer 0x0E07", "value": "4" }),
            // PidTagMessageDeliveryTime and PidTagClientSubmitTime
            json!({ "id": "SystemTime 0x0E06", "value": time::format(received) }),
            json!({ "id": "SystemTime 0x0039", "value": time::format(sent) }),
            json!({ "id": "String 0x007D", "value": transport }),
        ];
        for (tag, field) in [
            ("String 0x1039", "references"),
            ("String 0x1042", "in-reply-to"),
        ] {
            properties.extend(value(field).map(|v| json!({ "id": tag, "value": v })));
        }
        let verb = if new.flags.contains(Flags::ANSWERED) {
            Some("102")
        } else if new.flags.contains(Flags::FORWARDED) {
            Some("104")
        } else {
            None
        };
        properties.extend(verb.map(|v| json!({ "id": LAST_VERB, "value": v })));
        let attachments: Vec<Value> = attachments
            .iter()
            .map(|(file, data)| attachment(file, data))
            .collect();
        m.insert("internetMessageId".into(), name.into());
        m.insert("isRead".into(), new.flags.contains(Flags::SEEN).into());
        m.insert(
            "flag".into(),
            json!({ "flagStatus": flag_status(new.flags) }),
        );
        m.insert("singleValueExtendedProperties".into(), properties.into());
        if !attachments.is_empty() {
            m.insert("attachments".into(), attachments.into());
        }
        Ok(m)
    }

    /// Deletes the version of a draft that has been replaced, if nobody else has changed it since.
    async fn retire(&self, old: &RemoteRef, revision: Option<String>, mailbox: &str) -> Result<()> {
        let id = crate::message::id_of(old)?;
        let revision = revision.or_else(|| self.created.version(id));
        let select = "id,changeKey,isDraft,parentFolderId";
        let call = Call::get(message(id).query("$select", select), LANE);
        let now: Message = match self.api.json(&call, LIMIT).await {
            Ok(m) => m,
            Err(Failure::Refused(p)) if p.is_gone() => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        // It may have been sent or filed in the meantime, and has the same id then.
        let same = revision.is_none_or(|r| now.change_key == Some(r));
        let is_here = now.parent_folder_id.as_deref().is_none_or(|f| f == mailbox);
        if !same || !is_here || now.is_draft == Some(false) {
            return Err(Error::conflict("The draft was changed at the same time"));
        }
        let outcome = self.delete_messages(vec![old.clone()]).await?;
        outcome
            .failed
            .into_iter()
            .next()
            .map_or(Ok(()), |(_, e)| Err(e))
    }
}

/// What has to be changed about a new draft so that it is what was asked for.
fn differences(
    made: &Message,
    new: &New<'_>,
    name: &str,
    hidden: &[Recipient],
) -> Map<String, Value> {
    let mut out = Map::new();
    if made.internet_message_id.as_deref() != Some(name) {
        out.insert("internetMessageId".into(), name.into());
    }
    let read = new.flags.contains(Flags::SEEN);
    if made.is_read != Some(read) {
        out.insert("isRead".into(), read.into());
    }
    let flagged = made
        .flag
        .as_ref()
        .and_then(|f| f.flag_status.as_deref())
        .is_some_and(|f| f.eq_ignore_ascii_case("flagged"));
    if flagged != new.flags.contains(Flags::FLAGGED) {
        out.insert(
            "flag".into(),
            json!({ "flagStatus": flag_status(new.flags) }),
        );
    }
    // Some report that the service ignores a Bcc line, and no document says that it does not.
    let address = |r: &Recipient| r.address().map(|a| a.email.to_lowercase());
    let known: Vec<_> = made.bcc_recipients.iter().map(address).collect();
    if hidden.iter().any(|r| !known.contains(&address(r))) {
        out.insert("bccRecipients".into(), json!(hidden));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_differs_is_changed() {
        let made: Message = serde_json::from_str(
            r#"{"id":"a","isRead":true,"internetMessageId":"<a@b>","flag":{"flagStatus":"notFlagged"}}"#,
        )
        .unwrap();
        let new = |flags| New {
            mailbox: "D",
            flags,
            received_at: None,
            message_id: "a@b",
        };
        assert!(differences(&made, &new(Flags::SEEN | Flags::DRAFT), "<a@b>", &[]).is_empty());
        let (x, z) = (Recipient::new("x@y"), Recipient::named("Zoe", "z@y"));
        let d = differences(
            &made,
            &new(Flags::FLAGGED),
            "<c@d>",
            std::slice::from_ref(&x),
        );
        assert_eq!(
            Value::Object(d),
            json!({
                "internetMessageId": "<c@d>",
                "isRead": false,
                "flag": { "flagStatus": "flagged" },
                "bccRecipients": [{ "emailAddress": { "address": "x@y" } }],
            })
        );
        // All of the hidden recipients have to be there, and nobody has to be there twice.
        let made = Message {
            bcc_recipients: vec![Recipient::named("X", "X@Y")],
            ..made
        };
        let new = new(Flags::SEEN | Flags::DRAFT);
        assert!(differences(&made, &new, "<a@b>", std::slice::from_ref(&x)).is_empty());
        let d = differences(&made, &new, "<a@b>", &[x, z]);
        assert_eq!(
            Value::Object(d),
            json!({ "bccRecipients": [
                { "emailAddress": { "address": "x@y" } },
                { "emailAddress": { "name": "Zoe", "address": "z@y" } },
            ]})
        );
    }
}
