//! From the service's description of a message to ours.
//!
//! A message is asked for with everything we need to show it in a list: properties, a few MAPI
//! properties that the service has no name for, and a description of the attachments without their
//! content. Not all of that is documented together. `singleValueExtendedProperties` can be expanded
//! (`api-reference/v1.0/api/singlevaluelegacyextendedproperty-get.md`), and so can `attachments`
//! (`message-list-attachments.md`), but no document shows both at once, or `$select` inside of the
//! second. So [`Shape`] begins with all of it and asks for less when the service objects, or when it
//! ignores the inner `$select` and sends whole files.

pub(crate) mod headers;
pub(crate) mod parts;

use crate::GraphProvider;
use crate::api::{Item, Lane, Path, Problem, Refusal};
use crate::labels;
use crate::model::{Attachment, Message, Page};
use pr_types::{Error, Flags, HeaderData, RemoteFlags, RemoteMessage, RemoteRef, Result};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub(crate) const SIZE: &str = "Integer 0x0E08";
pub(crate) const CLASS: &str = "String 0x001A";
/// What was done with the message last: 102 and 103 for answers, 104 for forwarding.
pub(crate) const LAST_VERB: &str = "Integer 0x1081";
/// 1 for plain text, 2 for rich text, 3 for HTML.
const NATIVE_BODY: &str = "Integer 0x1016";
/// Unlike `hasAttachments`, this counts the pictures in the text as well.
const HAS_ATTACHMENTS: &str = "Boolean 0x0E1B";
const REFERENCES: &str = "String 0x1039";
const IN_REPLY_TO: &str = "String 0x1042";

const PROPERTIES: &str = "id,changeKey,conversationId,parentFolderId,receivedDateTime,sentDateTime,\
    lastModifiedDateTime,subject,from,sender,toRecipients,ccRecipients,bccRecipients,replyTo,isRead,isDraft,flag,\
    categories,hasAttachments,importance,internetMessageId,internetMessageHeaders,bodyPreview";
const ATTACHMENT: &str =
    "id,name,contentType,size,isInline,microsoft.graph.fileAttachment/contentId";
const PLAIN_ATTACHMENT: &str = "id,name,contentType,size,isInline";
/// The descriptions of the attachments of one batch of messages.
const LIMIT: usize = 16 << 20;

/// How much can be asked for at once.
#[derive(Debug, Default)]
pub(crate) struct Shape {
    level: AtomicU8,
    /// The Content-ID cannot be asked for in a list of attachments either.
    no_content_id: AtomicBool,
}

impl Shape {
    const NO_CONTENT_ID: u8 = 1;
    const NO_ATTACHMENTS: u8 = 2;
    const PLAIN: u8 = 3;

    /// Adds `$select` and `$expand` to a request for messages.
    pub fn of(&self, path: Path) -> Path {
        let level = self.level.load(Ordering::Relaxed);
        let path = path.query("$select", PROPERTIES);
        if level >= Self::PLAIN {
            return path;
        }
        let ids = [
            SIZE,
            CLASS,
            LAST_VERB,
            NATIVE_BODY,
            HAS_ATTACHMENTS,
            REFERENCES,
            IN_REPLY_TO,
        ];
        let filter: Vec<String> = ids.iter().map(|id| format!("id eq '{id}'")).collect();
        let mut expand = format!(
            "singleValueExtendedProperties($filter={})",
            filter.join(" or ")
        );
        match level {
            0 => expand += &format!(",attachments($select={ATTACHMENT})"),
            Self::NO_CONTENT_ID => expand += &format!(",attachments($select={PLAIN_ATTACHMENT})"),
            _ => {}
        }
        path.query("$expand", &expand)
    }

    /// The service did not like the question. Returns whether there is a simpler one.
    pub fn simplify(&self, problem: &Problem) -> bool {
        if !problem.is_not_understood() {
            return false;
        }
        // Several requests may fail at the same time, so this can go down two steps at once. That
        // costs a few round trips and no information. If even the simplest question is not liked,
        // its form is not the reason, and the next one asks for everything again.
        let less = |n: u8| Some(if n < Self::PLAIN { n + 1 } else { 0 });
        let before = self
            .level
            .try_update(Ordering::Relaxed, Ordering::Relaxed, less)
            .unwrap_or(Self::PLAIN);
        if before < Self::PLAIN {
            tracing::debug!(level = before + 1, "asking for less with each message");
        }
        before < Self::PLAIN
    }

    /// Look at an answer. Attachments that come with their content must not come again.
    pub fn check(&self, messages: &[Message]) {
        let whole = |a: &Attachment| a.content_bytes;
        if messages
            .iter()
            .flat_map(|m| m.attachments.iter().flatten())
            .any(whole)
        {
            self.level
                .fetch_max(Self::NO_ATTACHMENTS, Ordering::Relaxed);
        }
    }

    /// The answer was too large, which should not happen without whole files in it.
    pub fn too_large(&self) -> bool {
        self.level
            .fetch_max(Self::NO_ATTACHMENTS, Ordering::Relaxed)
            < Self::NO_ATTACHMENTS
    }
}

impl GraphProvider {
    /// Gets the descriptions of attachments that did not come along.
    pub(crate) async fn complete(&self, lane: Lane, messages: &mut [Message]) -> Result<()> {
        let (api, shape) = (&self.api, &self.shape);
        shape.check(messages);
        let mut open = Vec::new();
        for (i, m) in messages.iter_mut().enumerate() {
            let any = match m.extended(HAS_ATTACHMENTS) {
                Some(known) => known.eq_ignore_ascii_case("true") || known == "1",
                None => false,
            } || m.has_attachments == Some(true);
            if m.attachments.is_some() && !m.more_attachments {
                continue;
            }
            if any || m.more_attachments {
                open.push(i);
            } else {
                m.attachments = Some(Vec::new());
            }
        }
        let mut simpler = shape.no_content_id.load(Ordering::Relaxed);
        let (mut refused, mut failure) = (false, None);
        while !open.is_empty() {
            let select = if simpler {
                PLAIN_ATTACHMENT
            } else {
                ATTACHMENT
            };
            let items: Vec<Item> = open
                .iter()
                .filter_map(|i| messages.get(*i))
                .map(|m| {
                    let path = Path::new("/me/messages")
                        .id(&m.id)
                        .then("/attachments")
                        .query("$select", select);
                    Item::get(path.query("$top", "250"))
                })
                .collect();
            let answers = api.batch(lane, &items, 20, LIMIT).await;
            let mut again = Vec::new();
            for (i, answer) in std::mem::take(&mut open).into_iter().zip(answers) {
                let Some(m) = messages.get_mut(i) else {
                    continue;
                };
                match answer {
                    Ok(answer) => {
                        m.attachments = Some(answer.json::<Page<Attachment>>()?.value.items);
                        // So that was the reason.
                        if refused {
                            shape.no_content_id.store(true, Ordering::Relaxed);
                        }
                    }
                    // It has disappeared, which the next look at the folder will show.
                    Err(Refusal::Problem(p)) if p.is_gone() => m.attachments = Some(Vec::new()),
                    // If it is always like that, the message goes on without, and its parts are unknown.
                    Err(Refusal::Problem(p)) if p.is_failure() => {
                        if !self.trouble().failed(&format!("files of {}", m.id)) {
                            failure = Some(p);
                        }
                    }
                    Err(Refusal::Problem(p)) if p.is_not_understood() && !simpler => again.push(i),
                    Err(e) => return Err(e.into()),
                }
            }
            refused = !again.is_empty();
            simpler |= refused;
            open = again;
        }
        failure.map_or(Ok(()), |p| Err(p.into()))
    }
}

/// Flags, as far as the service has them.
pub(crate) fn flags(m: &Message) -> RemoteFlags {
    let (mut known, mut set) = (Flags::empty(), Flags::empty());
    let mut put = |flag: Flags, value: Option<bool>| {
        if let Some(value) = value {
            known |= flag;
            if value {
                set |= flag;
            }
        }
    };
    put(Flags::SEEN, m.is_read);
    put(Flags::DRAFT, m.is_draft);
    // `complete` means that the task is done and the flag gone.
    let flagged = m.flag.as_ref().and_then(|f| f.flag_status.as_deref());
    put(
        Flags::FLAGGED,
        flagged.map(|f| f.eq_ignore_ascii_case("flagged")),
    );
    // Only the last one is kept, so an answered message that was forwarded later says nothing about
    // the answer.
    match m.extended(LAST_VERB) {
        Some("102" | "103") => put(Flags::ANSWERED, Some(true)),
        Some("104") => put(Flags::FORWARDED, Some(true)),
        _ => {}
    }
    RemoteFlags { known, set }
}

/// The folder of a message and its labels. `folder` is where it was found.
pub(crate) fn mailboxes(m: &Message, folder: Option<&str>) -> Vec<String> {
    let folder = m.parent_folder_id.as_deref().or(folder);
    let labels = m
        .categories
        .iter()
        .flatten()
        .filter(|c| !c.is_empty())
        .map(|c| labels::remote_id(c));
    folder
        .map(str::to_owned)
        .into_iter()
        .chain(labels)
        .collect()
}

/// `None` for something without an id.
pub(crate) fn convert(m: Message, folder: Option<&str>) -> Option<RemoteMessage> {
    if m.id.is_empty() {
        return None;
    }
    let kind = parts::Kind::of(&m);
    let size = m
        .extended(SIZE)
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let parts = parts::list(&m, kind, size);
    let headers = match headers::raw(&m, kind) {
        Some(raw) => HeaderData::Raw(raw),
        None => HeaderData::Parsed(Box::new(headers::from_properties(&m, kind))),
    };
    let preview = m
        .body_preview
        .as_ref()
        .filter(|p| !p.trim().is_empty() && !kind.is_encrypted());
    Some(RemoteMessage {
        r#ref: RemoteRef::Id(m.id.clone()),
        global_id: Some(m.id.clone()),
        thread_key: m.conversation_id.clone().filter(|c| !c.is_empty()),
        mailboxes: mailboxes(&m, folder),
        flags: flags(&m),
        revision: m.change_key.clone().filter(|_| m.is_draft == Some(true)),
        // Without a date it is as old as can be, where no window of dates looks for it.
        received_at: m.received().unwrap_or(0),
        size,
        headers,
        parts,
        preview: preview.cloned(),
        content: None,
    })
}

/// The id a `ref` holds. Those of other providers mean nothing here.
pub(crate) fn id_of(r: &RemoteRef) -> Result<&str> {
    match r {
        RemoteRef::Id(id) => Ok(id),
        RemoteRef::Uid { .. } => Err(Error::invalid(
            "This is not the address of a message in this mailbox",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(json: &str) -> Message {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn flags_say_what_is_known() {
        let f = flags(&message(
            r#"{"id":"a","isRead":false,"flag":{"flagStatus":"complete"}}"#,
        ));
        assert_eq!(
            (f.known, f.set),
            (Flags::SEEN | Flags::FLAGGED, Flags::empty())
        );
        let f = flags(&message(
            r#"{"id":"a","isRead":true,"isDraft":false,"flag":{"flagStatus":"flagged"},
               "singleValueExtendedProperties":[{"id":"Integer 0x1081","value":"103"}]}"#,
        ));
        assert_eq!(f.set, Flags::SEEN | Flags::FLAGGED | Flags::ANSWERED);
        assert_eq!(f.known, f.set | Flags::DRAFT);
        let f = flags(&message(
            r#"{"singleValueExtendedProperties":[{"id":"Integer 0x1081","value":"104"}]}"#,
        ));
        assert_eq!((f.known, f.set), (Flags::FORWARDED, Flags::FORWARDED));
    }

    #[test]
    fn a_message_is_where_it_says_it_is() {
        let m = message(r#"{"id":"a","parentFolderId":"F","categories":["Red","","A, B"]}"#);
        assert_eq!(mailboxes(&m, Some("G")), ["F", "kw:Red", "kw:A, B"]);
        assert_eq!(mailboxes(&message(r#"{"id":"a"}"#), Some("G")), ["G"]);
    }

    #[test]
    fn only_drafts_have_versions() {
        let m = |draft: bool| {
            message(&format!(
                r#"{{"id":"a","changeKey":"K","isDraft":{draft}}}"#
            ))
        };
        assert_eq!(
            convert(m(true), None).unwrap().revision.as_deref(),
            Some("K")
        );
        assert_eq!(convert(m(false), None).unwrap().revision, None);
        assert!(convert(message("{}"), None).is_none());
    }
}
