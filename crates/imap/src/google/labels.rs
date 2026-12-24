//! `X-GM-LABELS`, and what the labels mean to us.

use super::{DRAFTS, INBOX, LABEL, SENT};
use crate::wire::names::{id_from_wire, wire_from_id};
use pr_types::Flags;

/// The labels of one message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Labels {
    /// `remote_id`s
    pub mailboxes: Vec<String>,
    pub flags: Flags,
}

impl Labels {
    pub fn read(labels: &[Vec<u8>], utf8: bool) -> Self {
        let mut out = Self::default();
        for label in labels {
            let id = match label.strip_prefix(b"\\") {
                Some(system) => match system.to_ascii_lowercase().as_slice() {
                    b"inbox" => INBOX.to_owned(),
                    b"sent" => SENT.to_owned(),
                    // The documentation has the second, the server says the first.
                    b"draft" | b"drafts" => DRAFTS.to_owned(),
                    b"starred" | b"flagged" => {
                        out.flags |= Flags::FLAGGED;
                        continue;
                    }
                    b"important" => {
                        out.flags |= Flags::IMPORTANT;
                        continue;
                    }
                    // Muted, and what may come. Trash and Spam follow from where the message is.
                    _ => continue,
                },
                None if label.is_empty() => continue,
                None => format!("{LABEL}{}", id_from_wire(label, utf8)),
            };
            if !out.mailboxes.contains(&id) {
                out.mailboxes.push(id);
            }
        }
        out
    }
}

/// How a label is written in `STORE`. `None` if it is no label.
pub(crate) fn to_wire(id: &str, utf8: bool) -> Option<Vec<u8>> {
    match id {
        INBOX => Some(b"\\Inbox".to_vec()),
        SENT => Some(b"\\Sent".to_vec()),
        DRAFTS => Some(b"\\Draft".to_vec()),
        _ => {
            let label = id
                .strip_prefix(LABEL)
                .filter(|l| !l.is_empty() && !l.starts_with('\\'))?;
            Some(wire_from_id(label, utf8))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(labels: &[&str]) -> (Vec<String>, Flags) {
        let l = Labels::read(
            &labels
                .iter()
                .map(|l| l.as_bytes().to_vec())
                .collect::<Vec<_>>(),
            false,
        );
        (l.mailboxes, l.flags)
    }

    #[test]
    fn system_labels_are_mailboxes_or_flags() {
        let (boxes, flags) = read(&[
            "\\Inbox",
            "\\Sent",
            "Important",
            "Muy Importante",
            "\\Starred",
            "\\Muted",
        ]);
        assert_eq!(
            boxes,
            [
                "gl:\\Inbox",
                "gl:\\Sent",
                "gl:Important",
                "gl:Muy Importante"
            ]
        );
        assert_eq!(flags, Flags::FLAGGED);
        assert_eq!(
            read(&["\\Important", "\\Drafts", "\\Draft", ""]),
            (vec!["gl:\\Draft".into()], Flags::IMPORTANT)
        );
        assert_eq!(read(&["&ZeVnLIqe-/a"]).0, ["gl:&ZeVnLIqe-/a"]);
    }

    #[test]
    fn what_is_read_can_be_written() {
        for l in [
            "\\Inbox",
            "\\Sent",
            "\\Draft",
            "Work/a b",
            "&ZeVnLIqe-",
            "\"quoted\"",
        ] {
            let id = &read(&[l]).0[0];
            assert_eq!(to_wire(id, false).as_deref(), Some(l.as_bytes()));
        }
        assert_eq!(to_wire("INBOX", false), None);
        assert_eq!(to_wire("gl:\\Trash", false), None);
        assert_eq!(to_wire("gl:", false), None);
    }
}
