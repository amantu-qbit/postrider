//! The structure of a message.
//!
//! Exchange does not keep a MIME tree, but one body and a list of attachments. From these we make
//! the tree that the message most likely had and let [`classify`] judge it, so that a message
//! looks the same here as with any other provider.

use super::{extended, tag};
use crate::xml::Element;
use pr_types::structure::{PartNode, classify};
use pr_types::{PartRole, RemotePart};

/// The body has no id of its own. These are never sent to the server.
pub(crate) const HTML: &str = "body:html";
pub(crate) const TEXT: &str = "body:text";
/// The invitation in a message about a meeting. Only its MIME form has it.
pub(crate) const CALENDAR: &str = "body:calendar";
/// The type of something that is not in the message: a link to a file somewhere else.
pub(crate) const ELSEWHERE: &str = "message/external-body";
/// What [`classify`] can take, less the body.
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
    /// `original` are the header lines it arrived with.
    pub fn of(item: Element<'_>, original: Option<&str>) -> Self {
        let class = item
            .child_text("ItemClass")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let declared = original.map(content_type).unwrap_or_default();
        let is = |mime: &str| declared.starts_with(mime);
        // Exchange turns PGP/MIME into an ordinary message with two attachments, but the first of
        // them gives it away.
        let pgp = attachments(item).any(|a| {
            a.child_text("ContentType")
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/pgp-encrypted"))
        });
        if is("multipart/encrypted") || pgp {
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
        match item.name() {
            "MeetingRequest" => Self::Meeting("REQUEST"),
            "MeetingCancellation" => Self::Meeting("CANCEL"),
            "MeetingResponse" => Self::Meeting("REPLY"),
            _ if class.starts_with("ipm.schedule.meeting.request") => Self::Meeting("REQUEST"),
            _ if class.starts_with("ipm.schedule.meeting.canceled") => Self::Meeting("CANCEL"),
            _ if class.starts_with("ipm.schedule.meeting.resp") => Self::Meeting("REPLY"),
            _ => Self::Plain,
        }
    }

    pub fn is_encrypted(self) -> bool {
        matches!(self, Self::Encrypted | Self::Sealed)
    }

    /// The outermost type and the `protocol` parameter, where the message has to be recognised by
    /// them.
    pub fn content_type(self) -> Option<(&'static str, Option<&'static str>)> {
        Some(match self {
            Self::Signed { pgp: true } => ("multipart/signed", Some("application/pgp-signature")),
            Self::Signed { pgp: false } => {
                ("multipart/signed", Some("application/pkcs7-signature"))
            }
            Self::Encrypted => ("multipart/encrypted", Some("application/pgp-encrypted")),
            Self::Sealed => ("application/pkcs7-mime", None),
            Self::Plain | Self::Meeting(_) => return None,
        })
    }
}

/// The unfolded value of the `Content-Type` field, in lower case.
fn content_type(lines: &str) -> String {
    let mut value = String::new();
    let mut inside = false;
    for line in lines.lines() {
        if line.starts_with([' ', '\t']) {
            if inside {
                value.push_str(line);
            }
        } else if inside {
            break;
        } else if let Some((name, rest)) = line.split_once(':') {
            inside = name.trim_end().eq_ignore_ascii_case("content-type");
            if inside {
                value.push_str(rest);
            }
        }
    }
    value.trim_start().to_ascii_lowercase()
}

fn attachments(item: Element<'_>) -> impl Iterator<Item = Element<'_>> {
    item.child("Attachments")
        .into_iter()
        .flat_map(|list| list.children())
        .take(MAX_ATTACHMENTS)
}

/// A leaf with the id that the server knows it by.
struct Leaf {
    id: String,
    node: PartNode,
}

/// The parts of a message. Empty if it has attachments that we know nothing about.
pub(crate) fn list(item: Element<'_>, kind: Kind, size: u64) -> Vec<RemotePart> {
    let any = item
        .child_text("HasAttachments")
        .is_some_and(|has| has.trim() == "true");
    let mut leaves: Vec<Leaf> = attachments(item).filter_map(leaf).collect();
    // The flag does not count pictures in the text, so only one direction says something.
    if item.child_text("HasAttachments").is_none() || (any && leaves.is_empty()) {
        return Vec::new();
    }
    let attached = leaves
        .iter()
        .fold(0u64, |sum, leaf| sum.saturating_add(leaf.node.size));
    let text = body(item, size.saturating_sub(attached));

    let (order, root) = match kind {
        Kind::Sealed => {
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
            leaves.insert(0, text);
            multipart("signed", leaves)
        }
        Kind::Plain | Kind::Meeting(_) => {
            let (inline, files): (Vec<Leaf>, Vec<Leaf>) = leaves.into_iter().partition(|leaf| {
                leaf.node.content_id.is_some() && leaf.node.disposition.as_deref() == Some("inline")
            });
            let first = match kind {
                Kind::Meeting(method) => {
                    let node = PartNode {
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
                                node,
                            },
                        ],
                    )
                }
                _ => (vec![text.id], text.node),
            };
            around("mixed", around("related", first, inline), files)
        }
    };
    let mut parts = classify(&root);
    for (part, id) in parts.iter_mut().zip(order) {
        part.id = id;
        // A picture without a name: nothing to save, only to look at.
        if part.role == PartRole::Inline && part.name.is_none() {
            part.name = part.content_id.clone();
        }
    }
    parts
}

fn multipart(kind: &str, leaves: Vec<Leaf>) -> (Vec<String>, PartNode) {
    let (ids, children) = leaves.into_iter().map(|leaf| (leaf.id, leaf.node)).unzip();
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

fn body(item: Element<'_>, size: u64) -> Leaf {
    let plain = extended(item, tag::NATIVE_BODY).map(str::trim) == Some("1");
    let (id, mime) = if plain {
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

fn leaf(attachment: Element<'_>) -> Option<Leaf> {
    let id = attachment
        .child("AttachmentId")?
        .attribute("Id")
        .filter(|id| !id.is_empty())?;
    let text = |name: &str| {
        attachment
            .child_text(name)
            .map(str::trim)
            .filter(|t| !t.is_empty())
    };
    let mut name = text("Name").map(str::to_owned);
    let (mime, inline) = match attachment.name() {
        "ItemAttachment" => {
            // A message, an appointment or a contact. Only its content shows which, and most are
            // messages.
            name = name.map(|n| {
                if n.to_ascii_lowercase().ends_with(".eml") {
                    n
                } else {
                    format!("{n}.eml")
                }
            });
            ("message/rfc822".to_owned(), false)
        }
        "ReferenceAttachment" => (ELSEWHERE.to_owned(), false),
        _ => {
            let declared = text("ContentType")
                .and_then(|t| t.split(';').next())
                .unwrap_or_default();
            let declared = declared.trim().to_ascii_lowercase();
            let valid = declared
                .split_once('/')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
            // A file that calls itself a multipart must not become a branch of the tree.
            let is_leaf = valid && !declared.starts_with("multipart/");
            let mime = if is_leaf {
                declared
            } else {
                "application/octet-stream".into()
            };
            (mime, text("IsInline") == Some("true"))
        }
    };
    let content_id = text("ContentId")
        .map(|id| id.trim_matches(['<', '>']))
        .filter(|id| !id.is_empty());
    let node = PartNode {
        mime,
        name,
        size: text("Size").and_then(|size| size.parse().ok()).unwrap_or(0),
        content_id: content_id.map(str::to_owned),
        disposition: Some(if inline { "inline" } else { "attachment" }.into()),
        ..PartNode::default()
    };
    Some(Leaf {
        id: id.to_owned(),
        node,
    })
}
