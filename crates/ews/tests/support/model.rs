//! What should be on the server, kept by somebody who only knows the rules.

use super::store::{Row, Store};
use pr_ews::mock::{Item, Mailbox};
use pr_types::{Flags, Timestamp};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mail {
    pub folder: String,
    pub subject: String,
    pub received_at: Timestamp,
    pub read: bool,
    pub flagged: bool,
    pub draft: bool,
    /// What was done last. Exchange remembers no more.
    pub verb: Option<Verb>,
    pub labels: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verb {
    Answered,
    Forwarded,
}

pub fn subject(raw: &[u8]) -> String {
    pr_mime::parse_headers(raw).subject
}

impl Mail {
    fn from_server(item: &Item) -> Self {
        Self {
            folder: item.folder.clone(),
            subject: subject(&item.raw),
            received_at: item.received_at,
            read: item.read,
            flagged: item.flagged,
            draft: item.draft,
            verb: match item.last_verb {
                Some(102 | 103) => Some(Verb::Answered),
                Some(104) => Some(Verb::Forwarded),
                _ => None,
            },
            labels: item.categories.iter().cloned().collect(),
        }
    }

    pub fn set_flags(&mut self, add: Flags, remove: Flags) {
        let set = |value: &mut bool, flag| {
            *value = add.contains(flag) || *value && !remove.contains(flag);
        };
        set(&mut self.read, Flags::SEEN);
        set(&mut self.flagged, Flags::FLAGGED);
        for (flag, verb) in [
            (Flags::FORWARDED, Verb::Forwarded),
            (Flags::ANSWERED, Verb::Answered),
        ] {
            if add.contains(flag) {
                self.verb = Some(verb);
            } else if remove.contains(flag) && self.verb == Some(verb) {
                self.verb = None;
            }
        }
    }
}

pub type Mails = BTreeMap<String, Mail>;

/// Everything in the mailbox, by id.
pub fn on_server(mailbox: &Mailbox, folders: &[String]) -> Mails {
    let all = folders.iter().flat_map(|folder| mailbox.messages(folder));
    all.map(|item| (item.id.clone(), Mail::from_server(&item)))
        .collect()
}

/// The same for what the store holds. It may remember that a message was answered although it was
/// forwarded later, which the server does not, so `expected` decides which of them counts.
pub fn in_store(store: &Store, expected: &Mails) -> Mails {
    in_store_by(store, expected, |row, _| row.id.clone())
}

/// With something else than the id to know a message by, made from the row and its folder.
pub fn in_store_by(store: &Store, expected: &Mails, key: impl Fn(&Row, &str) -> String) -> Mails {
    let mail = |row: Row| {
        let folders: Vec<&String> = row
            .mailboxes
            .iter()
            .filter(|m| !m.starts_with("kw:"))
            .collect();
        let [folder] = folders[..] else {
            panic!("a message in {} folders", folders.len())
        };
        let key = key(&row, folder);
        let mail = Mail {
            folder: folder.clone(),
            subject: row.headers.subject.clone(),
            received_at: row.received_at,
            read: row.flags.contains(Flags::SEEN),
            flagged: row.flags.contains(Flags::FLAGGED),
            draft: row.flags.contains(Flags::DRAFT),
            verb: expected
                .get(&key)
                .and_then(|mail| mail.verb)
                .filter(|verb| {
                    row.flags.contains(match verb {
                        Verb::Answered => Flags::ANSWERED,
                        Verb::Forwarded => Flags::FORWARDED,
                    })
                }),
            labels: row.labels().into_iter().map(str::to_owned).collect(),
        };
        (key, mail)
    };
    let rows = store.rows();
    let count = rows.len();
    let mails: Mails = rows.into_iter().map(mail).collect();
    assert_eq!(mails.len(), count, "two of the same: {mails:?}");
    mails
}

/// Says what is different, so that nobody has to look for it in two long lists.
pub fn compare(what: &str, found: &Mails, expected: &Mails) -> Result<(), String> {
    if found == expected {
        return Ok(());
    }
    let mut lines = format!("{what}:");
    for (id, mail) in expected {
        match found.get(id) {
            None => lines += &format!("\n  missing {mail:?}"),
            Some(other) if other != mail => {
                lines += &format!("\n  is       {other:?}\n  should be {mail:?}");
            }
            Some(_) => {}
        }
    }
    for (_, mail) in found.iter().filter(|(id, _)| !expected.contains_key(*id)) {
        lines += &format!("\n  too much {mail:?}");
    }
    Err(lines)
}

/// The same for messages whose new ids are not known.
pub fn compare_content(what: &str, found: &Mails, expected: &Mails) -> Result<(), String> {
    let sorted = |mails: &Mails| {
        let mut all: Vec<Mail> = mails.values().cloned().collect();
        all.sort();
        all
    };
    let (found, expected) = (sorted(found), sorted(expected));
    if found == expected {
        return Ok(());
    }
    let count = |all: &[Mail], mail: &Mail| all.iter().filter(|m| *m == mail).count();
    let mut lines = format!("{what}:");
    for (name, some, other) in [
        ("missing", &expected, &found),
        ("too much", &found, &expected),
    ] {
        let mut some = some.clone();
        some.dedup();
        for mail in some {
            if count(&found, &mail) != count(&expected, &mail) && count(other, &mail) == 0 {
                lines += &format!("\n  {name} {mail:?}");
            }
        }
    }
    for mail in &expected {
        let (is, should) = (count(&found, mail), count(&expected, mail));
        if is != should {
            lines += &format!("\n  {is} instead of {should} times {mail:?}");
        }
    }
    Err(lines)
}
