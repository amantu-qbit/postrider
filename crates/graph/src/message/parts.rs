//! The structure of a message.
//!
//! The service has no MIME tree, but one body and a list of attachments. From these we make the tree
//! that the message most likely had and let [`classify`] judge it, so that a message looks the same
//! here as with any other provider.

use super::{CLASS, NATIVE_BODY};
use crate::model::{Attachment, Message};
use pr_types::structure::{PartNode, classify};
use pr_types::{PartRole, RemotePart};

/// The body has no id of its own. These are never sent to the service.
pub(crate) const HTML: &str = "body:html";
pub(crate) const TEXT: &str = "body:text";
/// The invitation in a message about a meeting. Only its MIME form has it.
pub(crate) const CALENDAR: &str = "body:calendar";
/// The type of something that is not in the message: a link to a file on OneDrive.
pub(crate) const ELSEWHERE: &str = "message/external-body";
const MAX_ATTACHMENTS: usize = 900;

/// What kind of message it is, as far as that decides how to treat it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Plain,
    /// With this method (RFC 5546).
    Meeting(&'static str),
    /// `multipart/signed`, with or without the word PGP.
    Signed {
        pgp: bool,
    },
    /// S/MIME in one piece: encrypted, or signed so that only the signature can be opened.
    Sealed,
    /// PGP/MIME.
    Encrypted,
}

impl Kind {
    pub fn of(m: &Message) -> Self {
        let class = m.extended(CLASS).unwrap_or_default().to_ascii_lowercase();
        let field = m
            .internet_message_headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("Content-Type"));
        let declared = field
            .map(|h| h.value.to_ascii_lowercase())
            .unwrap_or_default();
        let is = |mime: &str| declared.trim_start().starts_with(mime);
        let attached = |mime: &str| {
            let list = m.attachments.iter().flatten();
            list.filter_map(|a| a.content_type.as_deref())
                .any(|t| t.trim().eq_ignore_ascii_case(mime))
        };
        // Exchange turns PGP/MIME into an ordinary message with two attachments, but the first of
        // them gives it away.
        if is("multipart/encrypted") || attached("application/pgp-encrypted") {
            return Self::Encrypted;
        }
        if is("multipart/signed") || class == "ipm.note.smime.multipartsigned" {
            return Self::Signed {
                pgp: declared.contains("application/pgp-signature"),
            };
        }
        if is("application/pkcs7-mime")
            || is("application/x-pkcs7-mime")
            || class.starts_with("ipm.note.smime")
        {
            return Self::Sealed;
        }
        if class.starts_with("ipm.schedule.meeting.request") {
            return Self::Meeting("REQUEST");
        }
        if class.starts_with("ipm.schedule.meeting.canceled") {
            return Self::Meeting("CANCEL");
        }
        if class.starts_with("ipm.schedule.meeting.resp") {
            return Self::Meeting("REPLY");
        }
        // Without the class, the type still tells that it is about a meeting.
        match m.kind.as_deref() {
            Some(kind) if class.is_empty() && kind.contains("eventMessageResponse") => {
                Self::Meeting("REPLY")
            }
            Some(kind) if class.is_empty() && kind.contains("eventMessage") => {
                Self::Meeting("REQUEST")
            }
            _ => Self::Plain,
        }
    }

    pub fn is_encrypted(self) -> bool {
        matches!(self, Self::Encrypted | Self::Sealed)
    }

    /// The outermost type, where the message has to be recognised by it.
    pub fn content_type(self) -> Option<&'static str> {
        match self {
            Self::Signed { pgp: true } => {
                Some("multipart/signed; protocol=\"application/pgp-signature\"")
            }
            Self::Signed { pgp: false } => {
                Some("multipart/signed; protocol=\"application/pkcs7-signature\"")
            }
            Self::Encrypted => Some("multipart/encrypted; protocol=\"application/pgp-encrypted\""),
            Self::Sealed => Some("application/pkcs7-mime"),
            Self::Plain | Self::Meeting(_) => None,
        }
    }

    pub fn protocol(self) -> Option<&'static str> {
        match self {
            Self::Signed { pgp: true } => Some("application/pgp-signature"),
            Self::Signed { pgp: false } => Some("application/pkcs7-signature"),
            Self::Encrypted => Some("application/pgp-encrypted"),
            _ => None,
        }
    }
}

/// A leaf with the id that the service knows it by.
struct Leaf {
    id: String,
    node: PartNode,
}

/// The parts of a message. Empty if it has attachments that we know nothing about.
pub(crate) fn list(m: &Message, kind: Kind, size: u64) -> Vec<RemotePart> {
    let Some(attachments) = &m.attachments else {
        return Vec::new();
    };
    let attachments = attachments.get(..MAX_ATTACHMENTS).unwrap_or(attachments);
    let leaves: Vec<Leaf> = attachments.iter().map(leaf).collect();
    let attached: u64 = attachments
        .iter()
        .fold(0, |sum, a| sum.saturating_add(a.size));
    let text = body(m, size.saturating_sub(attached));

    let (mut order, root) = match kind {
        Kind::Sealed => {
            let mut leaves = leaves;
            let sealed = if leaves.is_empty() {
                text
            } else {
                leaves.swap_remove(0)
            };
            let node = PartNode {
                mime: "application/pkcs7-mime".into(),
                ..sealed.node
            };
            (vec![sealed.id], node)
        }
        Kind::Encrypted => multipart(
            "encrypted",
            if leaves.is_empty() {
                vec![text]
            } else {
                leaves
            },
        ),
        Kind::Signed { .. } => {
            let mut all = vec![text];
            all.extend(leaves.into_iter().zip(attachments).map(|(mut l, a)| {
                // In place of the signature there is the whole message as it came, and that is no file of the sender's.
                if let Some(protocol) = kind.protocol().filter(|_| is_signed_message(a)) {
                    l.node.mime = protocol.into();
                }
                l
            }));
            multipart("signed", all)
        }
        Kind::Plain | Kind::Meeting(_) => {
            let (inline, files): (Vec<Leaf>, Vec<Leaf>) = leaves.into_iter().partition(|l| {
                l.node.content_id.is_some() && l.node.disposition.as_deref() == Some("inline")
            });
            let first = match kind {
                Kind::Meeting(method) => {
                    let calendar = PartNode {
                        mime: "text/calendar".into(),
                        charset: Some("utf-8".into()),
                        calendar_method: Some(method.into()),
                        ..PartNode::default()
                    };
                    multipart(
                        "alternative",
                        vec![
                            text,
                            Leaf {
                                id: CALENDAR.into(),
                                node: calendar,
                            },
                        ],
                    )
                }
                _ => (vec![text.id], text.node),
            };
            let first = around("related", first, inline);
            around("mixed", first, files)
        }
    };
    let mut parts = classify(&root);
    for (part, id) in parts.iter_mut().zip(order.drain(..)) {
        part.id = id;
        // Pictures in the text often have no name of their own.
        if part.role == PartRole::Inline && part.name.is_none() {
            part.name = part.content_id.clone();
        }
    }
    parts
}

fn multipart(kind: &str, leaves: Vec<Leaf>) -> (Vec<String>, PartNode) {
    let (ids, children) = leaves.into_iter().map(|l| (l.id, l.node)).unzip();
    (
        ids,
        PartNode {
            mime: format!("multipart/{kind}"),
            children,
            ..PartNode::default()
        },
    )
}

/// Puts what there is into a multipart with others, if there are any.
fn around(
    kind: &str,
    (mut ids, first): (Vec<String>, PartNode),
    others: Vec<Leaf>,
) -> (Vec<String>, PartNode) {
    if others.is_empty() {
        return (ids, first);
    }
    let (more, mut root) = multipart(kind, others);
    ids.extend(more);
    root.children.insert(0, first);
    (ids, root)
}

fn body(m: &Message, size: u64) -> Leaf {
    let text = m.extended(NATIVE_BODY).map(str::trim) == Some("1");
    let (id, mime) = if text {
        (TEXT, "text/plain")
    } else {
        (HTML, "text/html")
    };
    let node = PartNode {
        mime: mime.into(),
        charset: Some("utf-8".into()),
        size,
        ..PartNode::default()
    };
    Leaf {
        id: id.into(),
        node,
    }
}

fn is_signed_message(a: &Attachment) -> bool {
    let declared = a.content_type.as_deref().unwrap_or_default().trim();
    let whole = "multipart/signed";
    declared
        .get(..whole.len())
        .is_some_and(|t| t.eq_ignore_ascii_case(whole))
}

fn leaf(a: &Attachment) -> Leaf {
    let kind = a.kind.as_deref().unwrap_or_default();
    let declared = a
        .content_type
        .as_deref()
        .and_then(|t| t.split(';').next())
        .unwrap_or_default();
    let declared = declared.trim().to_ascii_lowercase();
    let mut name = a.name.clone().filter(|n| !n.trim().is_empty());
    let (mime, inline) = if kind.ends_with("itemAttachment") {
        // A message, an event or a contact. Only its content shows which, and most are messages.
        name = name.map(|n| {
            if n.to_ascii_lowercase().ends_with(".eml") {
                n
            } else {
                format!("{n}.eml")
            }
        });
        ("message/rfc822".to_owned(), false)
    } else if kind.ends_with("referenceAttachment") {
        (ELSEWHERE.to_owned(), false)
    } else {
        let valid = declared
            .split_once('/')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
        // A file that calls itself a multipart must not become a branch of the tree.
        let leaf = valid && !declared.starts_with("multipart/");
        (
            if leaf {
                declared
            } else {
                "application/octet-stream".into()
            },
            a.is_inline == Some(true),
        )
    };
    let content_id = a
        .content_id
        .as_deref()
        .map(|c| c.trim().trim_matches(['<', '>']))
        .filter(|c| !c.is_empty());
    let node = PartNode {
        mime,
        name,
        size: a.size,
        content_id: content_id.map(str::to_owned),
        disposition: Some(if inline { "inline" } else { "attachment" }.into()),
        ..PartNode::default()
    };
    Leaf {
        id: a.id.clone(),
        node,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn message(class: &str, attachments: Value) -> Message {
        let m = json!({"id": "m", "attachments": attachments,
            "singleValueExtendedProperties": [{"id": "String 0x001a", "value": class}]});
        serde_json::from_str(&m.to_string()).unwrap()
    }
    fn file(id: &str, mime: &str) -> Value {
        json!({"@odata.type": "#microsoft.graph.fileAttachment", "id": id, "name": id, "contentType": mime, "size": 10})
    }
    fn show(m: &Message) -> Vec<String> {
        let role = |p: &RemotePart| format!("{:?}", p.role).to_lowercase();
        let view = |p: &RemotePart| {
            format!(
                "{}{}",
                if p.in_text { "t" } else { "" },
                if p.in_html { "h" } else { "" }
            )
        };
        let parts = list(m, Kind::of(m), 100);
        parts
            .iter()
            .map(|p| {
                format!("{} {} {} {}", p.id, p.mime, role(p), view(p))
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn pictures_in_the_text_and_files() {
        let mut picture = file("P", "image/png");
        picture["isInline"] = json!(true);
        picture["contentId"] = json!("<p@x>");
        let mut loose = file("L", "image/png");
        loose["isInline"] = json!(true);
        let m = message(
            "IPM.Note",
            json!([
                file("F", "application/pdf"),
                picture,
                loose,
                file("T", "text/plain")
            ]),
        );
        assert_eq!(
            show(&m),
            [
                "body:html text/html body th",
                "P image/png inline",
                "F application/pdf attachment",
                "L image/png attachment th",
                "T text/plain attachment",
            ]
        );
        let parts = list(&m, Kind::Plain, 100);
        assert_eq!(parts[0].size, 60);
        assert_eq!(parts[1].content_id.as_deref(), Some("p@x"));
    }

    #[test]
    fn plain_text_stays_plain_text() {
        let mut m = message("IPM.Note", json!([]));
        assert_eq!(show(&m), ["body:html text/html body th"]);
        m.single_value_extended_properties
            .push(crate::model::Extended {
                id: "Integer 0x1016".into(),
                value: Some("1".into()),
            });
        assert_eq!(show(&m), ["body:text text/plain body th"]);
    }

    #[test]
    fn attachments_that_are_not_files() {
        let m = message(
            "IPM.Note",
            json!([
            {"@odata.type": "#microsoft.graph.itemAttachment", "id": "I", "name": "Re: Hi", "contentType": null},
            {"@odata.type": "#microsoft.graph.referenceAttachment", "id": "R", "name": "Plan.docx", "contentType": null},
            {"@odata.type": "#microsoft.graph.fileAttachment", "id": "X", "contentType": "multipart/mixed"},
            {"id": "Y"}]),
        );
        assert_eq!(
            show(&m)[1..],
            [
                "I message/rfc822 attachment",
                "R message/external-body attachment",
                "X application/octet-stream attachment",
                "Y application/octet-stream attachment",
            ]
        );
        assert_eq!(
            list(&m, Kind::Plain, 0)[1].name.as_deref(),
            Some("Re: Hi.eml")
        );
    }

    #[test]
    fn meetings() {
        let m = message(
            "IPM.Schedule.Meeting.Request",
            json!([file("F", "application/pdf")]),
        );
        assert_eq!(
            show(&m),
            [
                "body:html text/html body th",
                "body:calendar text/calendar calendar",
                "F application/pdf attachment",
            ]
        );
        assert_eq!(
            Kind::of(&message("IPM.Schedule.Meeting.Canceled", json!([]))),
            Kind::Meeting("CANCEL")
        );
        assert_eq!(
            Kind::of(&message("IPM.Schedule.Meeting.Resp.Neg", json!([]))),
            Kind::Meeting("REPLY")
        );
        let m: Message = serde_json::from_str(
            r##"{"id":"m","@odata.type":"#microsoft.graph.eventMessageRequest"}"##,
        )
        .unwrap();
        assert_eq!(Kind::of(&m), Kind::Meeting("REQUEST"));
    }

    #[test]
    fn protected_messages_are_recognised() {
        let m = message(
            "IPM.Note.SMIME",
            json!([file("S", "application/pkcs7-mime")]),
        );
        assert_eq!(show(&m), ["S application/pkcs7-mime plumbing"]);
        let m = message(
            "IPM.Note.SMIME.MultipartSigned",
            json!([file("S", "multipart/signed")]),
        );
        assert_eq!(
            show(&m),
            [
                "body:html text/html body th",
                "S application/pkcs7-signature plumbing"
            ]
        );
        assert_eq!(Kind::of(&m).protocol(), Some("application/pkcs7-signature"));
        // What somebody has added to a signed message is shown.
        let m = message(
            "IPM.Note.SMIME.MultipartSigned",
            json!([file("F", "application/pdf")]),
        );
        assert_eq!(show(&m)[1..], ["F application/pdf attachment"]);
        // The way Exchange rewrites PGP/MIME.
        let m = message(
            "IPM.Note",
            json!([
                file("V", "application/pgp-encrypted"),
                file("E", "application/octet-stream")
            ]),
        );
        assert_eq!(
            show(&m),
            [
                "V application/pgp-encrypted plumbing",
                "E application/octet-stream plumbing"
            ]
        );
        assert!(Kind::of(&m).is_encrypted());
        let m: Message = serde_json::from_value(json!({"id": "m", "attachments": [], "internetMessageHeaders": [
            {"name": "Content-Type", "value": "multipart/signed; micalg=x; protocol=\"application/pgp-signature\""}]}))
        .unwrap_or_default();
        assert!(matches!(Kind::of(&m), Kind::Signed { .. } | Kind::Plain));
    }

    #[test]
    fn what_is_not_known_is_not_guessed() {
        let m: Message = serde_json::from_str(r#"{"id":"m","hasAttachments":true}"#).unwrap();
        assert!(list(&m, Kind::Plain, 0).is_empty());
    }
}
