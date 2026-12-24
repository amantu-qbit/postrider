//! Keywords, which are what JMAP calls flags (RFC 8621, 4.1.1), as our flags and labels.
//!
//! They are case-insensitive and servers send them in lower case, so that is how they are
//! compared, stored and sent here.

use pr_types::{Flags, MailboxKind, RemoteFlags, RemoteMailbox};

/// Marks a label that is a keyword and not a mailbox.
const LABEL: &str = "kw:";
/// Beyond this a message is not labelled, it is broken.
const MAX_LABELS: usize = 100;
const MAX_KEYWORD: usize = 255;
/// Set by servers on their own, and by RFC 8621 never shown to us. Such a message is about to be
/// expunged by an IMAP client, and gone for everybody else.
const DELETED: &str = "$deleted";

const SYSTEM: [(Flags, &[&str]); 4] = [
    (Flags::SEEN, &["$seen"]),
    (Flags::ANSWERED, &["$answered"]),
    (Flags::FLAGGED, &["$flagged"]),
    (Flags::DRAFT, &["$draft"]),
];

/// All flags a JMAP server can store. `DELETED` does not exist here.
pub(crate) const KNOWN: Flags = Flags::all().difference(Flags::DELETED);

/// What the keywords of a message say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Keywords {
    pub flags: Flags,
    /// `remote_id`s: `kw:work`.
    pub labels: Vec<String>,
    pub deleted: bool,
}

impl Keywords {
    pub fn add(&mut self, keyword: &str) {
        let keyword = keyword.to_ascii_lowercase();
        if let Some((flag, _)) = SYSTEM
            .iter()
            .find(|(_, names)| names.contains(&keyword.as_str()))
        {
            self.flags |= *flag;
        } else if let Some(flag) = Flags::from_keyword(&keyword) {
            self.flags |= flag;
        } else if keyword == DELETED {
            self.deleted = true;
        } else if is_label(&keyword) && self.labels.len() < MAX_LABELS {
            self.labels.push(format!("{LABEL}{keyword}"));
        }
    }

    pub fn remote_flags(&self) -> RemoteFlags {
        RemoteFlags {
            known: KNOWN,
            set: self.flags,
        }
    }
}

/// Keywords starting with `$` are for programs. The exceptions are Thunderbird's five tags.
fn is_label(keyword: &str) -> bool {
    let tag = keyword
        .strip_prefix("$label")
        .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5"));
    let usable =
        !keyword.is_empty() && keyword.len() <= MAX_KEYWORD && !keyword.starts_with(['$', '\\']);
    tag || usable
}

/// The keyword behind a label, if it is not a mailbox.
pub(crate) fn of_label(remote_id: &str) -> Option<String> {
    Some(remote_id.strip_prefix(LABEL)?.to_ascii_lowercase())
}

/// The keywords to set for these flags.
pub(crate) fn to_set(flags: Flags) -> impl Iterator<Item = String> {
    spellings(flags).filter_map(|names| names.first().map(|name| name.to_ascii_lowercase()))
}

/// The keywords to take away for these flags: all spellings, or one that another program has set
/// brings the flag back.
pub(crate) fn to_clear(flags: Flags) -> impl Iterator<Item = String> {
    spellings(flags)
        .flatten()
        .map(|name| name.to_ascii_lowercase())
}

fn spellings(flags: Flags) -> impl Iterator<Item = &'static [&'static str]> {
    flags.iter().map(|flag| {
        let system = SYSTEM
            .iter()
            .find(|(f, _)| *f == flag)
            .map(|(_, names)| *names);
        system.unwrap_or_else(|| flag.keywords())
    })
}

/// How a keyword label is introduced to the store. Servers do not list them.
pub(crate) fn mailbox(remote_id: &str) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: remote_id.to_owned(),
        path: vec![
            remote_id
                .strip_prefix(LABEL)
                .unwrap_or(remote_id)
                .to_owned(),
        ],
        parent: None,
        stable_id: None,
        role: None,
        kind: MailboxKind::Label,
        selectable: true,
        subscribed: true,
        can_rename: false,
        can_delete: false,
        total: None,
        unread: None,
        color: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(keywords: &[&str]) -> Keywords {
        let mut k = Keywords::default();
        keywords.iter().for_each(|w| k.add(w));
        k
    }

    #[test]
    fn flags_labels_and_what_is_neither() {
        let k = read(&[
            "$seen",
            "$Flagged",
            "junk",
            "$notjunk",
            "work",
            "$label1",
            "$label6",
            "$hasnoattachment",
            "$x-me-annot-2",
        ]);
        assert_eq!(
            k.flags,
            Flags::SEEN | Flags::FLAGGED | Flags::JUNK | Flags::NOT_JUNK
        );
        assert_eq!(k.labels, ["kw:work", "kw:$label1"]);
        assert!(!k.deleted && read(&["$deleted"]).deleted);
        assert!(read(&["", &"x".repeat(256), "\\recent"]).labels.is_empty());
        let many: Vec<String> = (0..500).map(|i| format!("k{i}")).collect();
        assert_eq!(
            read(&many.iter().map(String::as_str).collect::<Vec<_>>())
                .labels
                .len(),
            MAX_LABELS
        );
    }

    #[test]
    fn what_is_set_can_be_cleared_and_read_again() {
        for flag in KNOWN.iter() {
            let set: Vec<String> = to_set(flag).collect();
            assert_eq!(set.len(), 1, "{flag:?}");
            assert_eq!(read(&[&set[0]]).flags, flag);
            let clear: Vec<String> = to_clear(flag).collect();
            assert!(clear.contains(&set[0]));
            assert!(
                clear
                    .iter()
                    .all(|k| read(&[k]).flags == flag && *k == k.to_ascii_lowercase())
            );
        }
        assert_eq!(to_set(Flags::DELETED).count(), 0, "JMAP has no such thing");
        assert_eq!(to_clear(Flags::JUNK).collect::<Vec<_>>(), ["$junk", "junk"]);
    }

    #[test]
    fn labels_keep_their_name() {
        assert_eq!(of_label("kw:Work"), Some("work".into()));
        assert_eq!(of_label("P-1"), None);
        assert_eq!(mailbox("kw:work").path, ["work"]);
    }
}
