//! From FETCH responses to the messages the store wants.

use crate::{
    facts::Facts,
    google::{labels::Labels, names::Names},
    keywords,
    session::Session,
    wire::{date, fetch::Fetch},
};
use bytes::Bytes;
use pr_types::{
    Flags, HeaderData, RemoteChange, RemoteFlags, RemoteMessage, RemoteRef, structure::classify,
};
use std::sync::Arc;

/// The header fields that `pr-mime` reads, and no others.
const FIELDS: &str = "AUTHENTICATION-RESULTS AUTOCRYPT AUTO-SUBMITTED BCC CC CONTENT-TYPE DATE DELIVERED-TO \
    DISPOSITION-NOTIFICATION-TO ENVELOPE-TO FROM IMPORTANCE IN-REPLY-TO LIST-ID LIST-POST LIST-UNSUBSCRIBE \
    LIST-UNSUBSCRIBE-POST MESSAGE-ID PRECEDENCE PRIORITY REFERENCES REPLY-TO RETURN-PATH SENDER SUBJECT TO \
    X-DELIVERED-TO X-ORIGINAL-TO X-PRIORITY";

/// The first words of a message, for the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Previews {
    /// The server has to read messages for this, if nobody has asked before.
    All,
    /// Only those it has already.
    Ready,
    None,
}

/// How much is asked about a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Detail {
    Full(Previews),
    /// Without the structure, for messages the server cannot take apart.
    Simple,
    /// Only what can change.
    Flags,
}

/// The mailbox that messages are read from.
#[derive(Debug, Clone, Default)]
pub(crate) struct Folder {
    /// `remote_id`
    pub id: String,
    pub uidvalidity: u32,
    /// The flags for which the server's word counts.
    pub known: Flags,
    pub utf8: bool,
    /// Google's `All Mail`: messages have labels.
    pub labels: bool,
    pub names: Arc<Names>,
}

impl Folder {
    /// The mailbox that is open, or is being opened. `labels`: it is Google's `All Mail`.
    pub fn open(s: &Session, facts: &Facts, labels: bool) -> Option<Self> {
        let selected = s.selected.as_ref()?;
        let mut known = selected.known();
        if s.caps.is_google() {
            // It is a label there, and only `All Mail` shows labels.
            known.set(Flags::IMPORTANT, labels);
        }
        Some(Self {
            id: selected.id.clone(),
            uidvalidity: selected.uidvalidity?,
            known,
            utf8: s.utf8,
            labels,
            names: facts.names(),
        })
    }

    pub fn reference(&self, uid: u32) -> RemoteRef {
        RemoteRef::Uid {
            mailbox: self.id.clone(),
            uidvalidity: self.uidvalidity,
            uid,
        }
    }

    /// What to ask for in `UID FETCH`.
    pub fn items(&self, s: &Session, detail: Detail) -> String {
        let mut items = String::from("(UID FLAGS");
        if self.labels {
            items.push_str(" X-GM-LABELS");
        }
        let (previews, structure) = match detail {
            Detail::Flags => {
                items.push(')');
                return items;
            }
            Detail::Simple => (Previews::None, false),
            Detail::Full(p) => (p, true),
        };
        items.push_str(" INTERNALDATE RFC822.SIZE");
        if s.caps.is_google() {
            items.push_str(" X-GM-MSGID X-GM-THRID");
        } else if s.caps.has("OBJECTID") {
            items.push_str(" EMAILID THREADID");
        } else if s.caps.has("OBJECTID+") {
            items.push_str(" OBJECTID");
        }
        match previews {
            Previews::All if s.caps.has("PREVIEW") => items.push_str(" PREVIEW"),
            Previews::Ready if s.caps.has("PREVIEW") => items.push_str(" PREVIEW (LAZY)"),
            // What Dovecot had before there was a standard.
            Previews::All if s.caps.has("SNIPPET=FUZZY") => items.push_str(" SNIPPET (FUZZY)"),
            Previews::Ready if s.caps.has("SNIPPET=FUZZY") => {
                items.push_str(" SNIPPET (LAZY=FUZZY)")
            }
            _ => {}
        }
        items.push_str(" BODY.PEEK[HEADER.FIELDS (");
        items.push_str(FIELDS);
        items.push_str(")]");
        if structure {
            items.push_str(" BODYSTRUCTURE");
        }
        items.push(')');
        items
    }

    /// The flags of a message, with those that are labels on Google.
    pub fn flags(&self, fetch: &Fetch) -> Option<RemoteFlags> {
        let flags = fetch.flags.as_ref()?.flags | self.google(fetch).flags;
        Some(RemoteFlags {
            known: self.known,
            set: flags & self.known,
        })
    }

    /// The mailboxes and labels of a message.
    pub fn mailboxes(&self, fetch: &Fetch) -> Vec<String> {
        let mut out = vec![self.id.clone()];
        let labels = self.google(fetch).mailboxes;
        out.extend(labels.into_iter().filter_map(|id| self.names.ours(id)));
        for k in fetch.flags.iter().flat_map(|f| &f.keywords) {
            if let Some(id) = keywords::id_of(k)
                && !out.contains(&id)
            {
                out.push(id);
            }
        }
        out
    }

    fn google(&self, fetch: &Fetch) -> Labels {
        fetch
            .labels
            .as_ref()
            .filter(|_| self.labels)
            .map(|l| Labels::read(l, self.utf8))
            .unwrap_or_default()
    }

    /// `None` if the server did not say which message it is.
    pub fn message(&self, fetch: Fetch) -> Option<RemoteMessage> {
        let uid = fetch.uid?;
        let headers = fetch.header.clone().unwrap_or_default();
        let parts = fetch.structure.as_ref().map(classify).unwrap_or_default();
        let size = || {
            fetch
                .structure
                .as_ref()
                .map_or(0, whole)
                .saturating_add(headers.len() as u64)
        };
        Some(RemoteMessage {
            r#ref: self.reference(uid),
            flags: self.flags(&fetch).unwrap_or(RemoteFlags {
                known: Flags::empty(),
                set: Flags::empty(),
            }),
            mailboxes: self.mailboxes(&fetch),
            revision: None,
            received_at: fetch.date.or_else(|| date_of(&headers)).unwrap_or(0),
            size: fetch.size.unwrap_or_else(size),
            global_id: fetch.global_id,
            thread_key: fetch.thread_id,
            headers: HeaderData::Raw(headers),
            parts,
            preview: fetch.preview,
            content: None,
        })
    }

    /// The server has said something newer about this message. What is only a label on Google stays as it
    /// was if the labels are not mentioned.
    pub fn renew(&self, m: &mut RemoteMessage, news: &Fetch) {
        let unsaid = match news.labels {
            None if self.labels => Flags::IMPORTANT,
            _ => Flags::empty(),
        };
        if let Some(flags) = self.flags(news) {
            m.flags.set = (m.flags.set & unsaid) | flags.set.difference(unsaid);
        }
        if news.flags.is_some() && (!self.labels || news.labels.is_some()) {
            m.mailboxes = self.mailboxes(news);
        }
    }

    /// Only what can change.
    pub fn update(&self, uid: u32, fetch: &Fetch) -> RemoteChange {
        // Without the labels nothing is known about the mailboxes on Google.
        let mailboxes = (fetch.flags.is_some() && (!self.labels || fetch.labels.is_some()))
            .then(|| self.mailboxes(fetch));
        RemoteChange::Update {
            r#ref: self.reference(uid),
            flags: self.flags(fetch),
            mailboxes,
        }
    }
}

impl Session {
    /// The server did not understand a FETCH. If an extension may be the reason, goes without it
    /// from now on. `false` if there is none left.
    pub fn give_up_detail(&mut self) -> bool {
        let used = ["PREVIEW", "SNIPPET=FUZZY", "OBJECTID+", "OBJECTID"];
        let Some(extension) = used.into_iter().find(|e| self.caps.has(e)) else {
            return false;
        };
        self.give_up(extension);
        true
    }
}

/// The size of a message from those of its parts.
fn whole(node: &pr_types::structure::PartNode) -> u64 {
    node.children
        .iter()
        .fold(node.size, |n, c| n.saturating_add(whole(c)))
}

/// The date in the header, for servers that do not know when they got a message.
fn date_of(headers: &Bytes) -> Option<i64> {
    let line = headers
        .split(|b| *b == b'\n')
        .find(|l| l.get(..5).is_some_and(|n| n.eq_ignore_ascii_case(b"date:")))?;
    date::parse(line.get(5..)?)
}

/// `true` if this response is a complete answer, and not only news about the flags.
pub(crate) fn is_full(fetch: &Fetch) -> bool {
    fetch.header.is_some()
        || fetch.structure.is_some()
        || fetch.date.is_some()
        || fetch.size.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::cursor::Cursor;
    use pr_types::PartRole;

    fn folder(labels: bool) -> Folder {
        Folder {
            id: "INBOX".into(),
            uidvalidity: 5,
            known: Flags::SEEN | Flags::FLAGGED | Flags::IMPORTANT,
            utf8: false,
            labels,
            names: Arc::default(),
        }
    }

    fn fetch(s: &str) -> Fetch {
        Fetch::parse(1, Cursor::new(s.as_bytes()))
    }

    #[test]
    fn a_message() {
        let m = folder(false)
            .message(fetch(
                "(UID 9 FLAGS (\\Seen \\Answered Work work $Label1 $odd) INTERNALDATE \"17-Jul-1996 02:44:25 -0700\" \
                 RFC822.SIZE 500 EMAILID (E1) THREADID (T1) PREVIEW \"hi\" BODY[HEADER.FIELDS (FROM)] \"From: a\" \
                 BODYSTRUCTURE ((\"text\" \"plain\" NIL NIL NIL \"7bit\" 5 1)(\"image\" \"png\" (\"name\" \"a.png\") NIL NIL \
                 \"base64\" 400) \"mixed\"))",
            ))
            .unwrap();
        assert_eq!(
            m.r#ref,
            RemoteRef::Uid {
                mailbox: "INBOX".into(),
                uidvalidity: 5,
                uid: 9
            }
        );
        assert_eq!(m.mailboxes, ["INBOX", "kw:work", "kw:$label1"]);
        // Answered is not kept by this server, so it does not count.
        assert_eq!(m.flags.set, Flags::SEEN);
        assert_eq!(
            (m.received_at, m.size, m.preview.as_deref()),
            (837_596_665, 500, Some("hi"))
        );
        assert_eq!(
            m.parts
                .iter()
                .map(|p| (p.id.as_str(), p.role))
                .collect::<Vec<_>>(),
            [("1", PartRole::Body), ("2", PartRole::Attachment)]
        );
    }

    #[test]
    fn what_is_missing_is_estimated() {
        let m = folder(false)
            .message(fetch("(UID 9 BODY[HEADER.FIELDS (DATE)] {44}\r\nDATE: Wed, 17 Jul 1996 02:44:25 -0700\r\nTo: x BODYSTRUCTURE (\"text\" \"plain\" NIL NIL NIL \"7bit\" 100 1))"))
            .unwrap();
        assert_eq!((m.received_at, m.size), (837_596_665, 144));
        assert_eq!(m.flags.known, Flags::empty());
        assert!(folder(false).message(fetch("(FLAGS ())")).is_none());
    }

    #[test]
    fn labels_on_google() {
        let f = fetch(
            "(UID 9 FLAGS (\\Seen) X-GM-LABELS (\"\\\\Inbox\" \"\\\\Important\" \"\\\\Starred\" Work))",
        );
        let all = folder(true);
        assert_eq!(
            all.flags(&f).map(|f| f.set),
            Some(Flags::SEEN | Flags::FLAGGED | Flags::IMPORTANT)
        );
        assert_eq!(all.mailboxes(&f), ["INBOX", "gl:\\Inbox", "gl:Work"]);
        let RemoteChange::Update { mailboxes, .. } =
            all.update(9, &fetch("(UID 9 FLAGS (\\Seen))"))
        else {
            panic!()
        };
        assert_eq!(mailboxes, None);
    }
}
