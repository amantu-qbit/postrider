//! Flags, and keywords as labels.
//!
//! A server may accept a flag and not keep it, and it may know a keyword under several spellings.
//! So the flags are read back after every change, and what is not right yet is changed once more.
//!
//! In Google's `All Mail` there are Google's labels as well, one of which stands for the flag
//! `IMPORTANT`.

use super::TOGETHER;
use crate::{
    facts::Facts,
    google::{
        self,
        labels::{Labels, to_wire},
    },
    keywords,
    refs::Place,
    session::{LONG, Outcome, Selected, Session},
    wire::{
        command::Command,
        fetch::Fetch,
        flags::{FlagSet, system_flags},
        response::Response,
        set::{from_unsorted, parts},
    },
};
use pr_types::{Error, Flags, OpOutcome, Result, UidSet};
use std::collections::HashMap;

/// What the flags should be like.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Wish {
    add: Flags,
    remove: Flags,
    /// `remote_id`s
    add_labels: Vec<String>,
    remove_labels: Vec<String>,
}

impl Wish {
    pub fn flags(add: Flags, remove: Flags) -> Self {
        // Deleting is something else.
        let add = add.difference(Flags::DELETED);
        Self {
            add,
            remove: remove.difference(add | Flags::DELETED),
            ..Self::default()
        }
    }

    pub fn labels(add: &[String], remove: &[String]) -> Result<Self> {
        let is_label = |id: &String| keywords::of_id(id).is_some() || to_wire(id, false).is_some();
        if !add.iter().chain(remove).all(is_label) {
            return Err(Error::invalid("This is not a label of this server"));
        }
        let remove_labels = remove
            .iter()
            .filter(|l| !add.contains(l))
            .cloned()
            .collect();
        Ok(Self {
            add_labels: add.to_vec(),
            remove_labels,
            ..Self::default()
        })
    }
}

fn system(flags: Flags) -> Vec<String> {
    system_flags(flags).map(str::to_owned).collect()
}

/// The same in the words of one mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Words {
    /// The part of the wish that this mailbox can fulfil.
    wish: Wish,
    add: Vec<String>,
    remove: Vec<String>,
    /// The mailbox is Google's `All Mail`.
    on_google: bool,
    /// Google's labels.
    add_labels: Vec<Vec<u8>>,
    remove_labels: Vec<Vec<u8>>,
}

/// The label that is a flag for us.
const IMPORTANT: &[u8] = b"\\Important";

impl Words {
    fn new(wish: &Wish, s: &Session, selected: &Selected, facts: &Facts) -> Result<Self> {
        let on_google = google::is_all_mail(facts, &selected.id);
        let mut keepable = selected.known();
        if s.caps.is_google() {
            keepable.set(Flags::IMPORTANT, on_google);
        }
        let listed = |k: &str| {
            let permanent = selected.permanent.as_ref().and_then(|p| p.spelling(k));
            permanent
                .or_else(|| selected.flags.spelling(k))
                .map(str::to_owned)
        };
        let mut out = Self {
            wish: wish.clone(),
            on_google,
            ..Self::default()
        };
        out.wish.add &= keepable;
        out.wish.remove &= keepable;
        out.add = system(out.wish.add);
        out.remove = system(out.wish.remove);
        let (add, remove) = if on_google {
            // The labels of Google are named with the rest of the labels.
            out.add_labels.extend(
                out.wish
                    .add
                    .contains(Flags::IMPORTANT)
                    .then(|| IMPORTANT.to_vec()),
            );
            out.remove_labels.extend(
                out.wish
                    .remove
                    .contains(Flags::IMPORTANT)
                    .then(|| IMPORTANT.to_vec()),
            );
            (
                out.wish.add.difference(Flags::IMPORTANT),
                out.wish.remove.difference(Flags::IMPORTANT),
            )
        } else {
            (out.wish.add, out.wish.remove)
        };
        for flag in add.iter() {
            let names = flag.keywords();
            let known = names.iter().copied().find(|k| selected.takes(k));
            match known {
                Some(k) => out.add.push(listed(k).unwrap_or_else(|| k.to_owned())),
                None if !names.is_empty() => out.wish.add.remove(flag),
                None => {}
            }
        }
        // Naming a keyword that does not exist makes Dovecot create it. If the list is not
        // complete, we see that afterwards.
        let lists_keywords = !selected.flags.keywords.is_empty();
        for flag in remove.iter() {
            let names = flag.keywords();
            if lists_keywords {
                out.remove.extend(names.iter().filter_map(|k| listed(k)));
            } else {
                out.remove.extend(names.first().map(|k| (*k).to_owned()));
            }
        }
        for id in &wish.add_labels {
            let Some(keyword) = keywords::of_id(id) else {
                out.add_labels.push(google_label(id, s, on_google)?);
                continue;
            };
            if !selected.takes(keyword) {
                return Err(Error::unsupported(
                    "The server does not keep labels in this mailbox",
                ));
            }
            out.add.push(
                listed(keyword)
                    .or_else(|| facts.spelling(id))
                    .unwrap_or_else(|| keyword.to_owned()),
            );
        }
        for id in &wish.remove_labels {
            let Some(keyword) = keywords::of_id(id) else {
                out.remove_labels.push(google_label(id, s, on_google)?);
                continue;
            };
            out.remove
                .extend(listed(keyword).or_else(|| (!lists_keywords).then(|| keyword.to_owned())));
        }
        Ok(out)
    }

    /// After the first attempt something was left: the server does not list what it has.
    fn every_spelling(&mut self) {
        self.remove = system(self.wish.remove);
        let label = if self.on_google {
            Flags::IMPORTANT
        } else {
            Flags::empty()
        };
        let ours = self.wish.remove.difference(label);
        let names = ours
            .iter()
            .flat_map(|f| f.keywords().iter().map(|k| (*k).to_owned()));
        self.remove.extend(names);
        self.remove.extend(
            self.wish
                .remove_labels
                .iter()
                .filter_map(|id| keywords::of_id(id))
                .map(str::to_owned),
        );
    }

    /// The server does not take keywords, although it seemed so. The flags among them are kept
    /// here.
    fn without_keywords(&mut self) -> bool {
        let mut keywords = Flags::FORWARDED
            | Flags::MDN_SENT
            | Flags::JUNK
            | Flags::NOT_JUNK
            | Flags::PHISHING
            | Flags::IMPORTANT;
        keywords.set(Flags::IMPORTANT, !self.on_google);
        let any = (self.wish.add | self.wish.remove).intersects(keywords);
        self.wish.add.remove(keywords);
        self.wish.remove.remove(keywords);
        self.add = system(self.wish.add);
        self.remove = system(self.wish.remove);
        any && self.wish.add_labels.is_empty() && self.wish.remove_labels.is_empty()
    }

    fn is_fulfilled(&self, now: &Now) -> bool {
        let has = |id: &String| {
            now.words
                .keywords
                .iter()
                .any(|k| keywords::id_of(k).as_ref() == Some(id))
                || now.labels.mailboxes.contains(id)
        };
        let flags = now.words.flags | now.labels.flags;
        flags.contains(self.wish.add)
            && !flags.intersects(self.wish.remove)
            && self.wish.add_labels.iter().all(has)
            && !self.wish.remove_labels.iter().any(has)
    }
}

fn google_label(id: &str, s: &Session, on_google: bool) -> Result<Vec<u8>> {
    let label = to_wire(id, s.utf8).filter(|_| on_google);
    label.ok_or_else(|| {
        Error::unsupported("Messages in the trash and in the folder for spam have no labels")
    })
}

/// What a message is like after the change.
#[derive(Debug, Default)]
struct Now {
    words: FlagSet,
    labels: Labels,
    /// Both of them are known, so it exists.
    complete: bool,
}

/// Changes the flags of messages in the open mailbox, and takes those out of `left` that exist.
pub(super) async fn set(
    s: &mut Session,
    facts: &Facts,
    place: &Place,
    left: &mut UidSet,
    wish: &Wish,
    out: &mut OpOutcome,
) -> Result<()> {
    let selected = s
        .selected
        .as_ref()
        .ok_or_else(|| Error::internal("No mailbox is open"))?;
    let has_no_modseq = selected.modseq.is_none();
    let mut words = Words::new(wish, s, selected, facts)?;
    let mut uids = left.clone();
    let mut again = false;
    loop {
        if words.wish == Wish::default() {
            // The server cannot keep any of it.
            *left = UidSet::new();
            return Ok(());
        }
        let (now, outcomes) = store(s, &uids, &words).await?;
        if let Some(refused) = outcomes.into_iter().find_map(Outcome::err) {
            if words.without_keywords() {
                tracing::debug!(code = refused.code, "the server does not take keywords");
                continue;
            }
            return Err(refused.error);
        }
        let there = from_unsorted(
            now.iter()
                .filter(|(_, n)| n.complete)
                .map(|(uid, _)| *uid)
                .collect(),
        );
        *left = left.difference(&there);
        if has_no_modseq {
            facts.set_own(place, &there);
        }
        let wrong = now
            .iter()
            .filter(|(uid, n)| n.complete && uids.contains(**uid) && !words.is_fulfilled(n));
        uids = from_unsorted(wrong.map(|(uid, _)| *uid).collect());
        if uids.is_empty() {
            return Ok(());
        }
        if again {
            let e = Error::permission("The server did not keep the change");
            out.failed
                .extend(uids.iter().map(|uid| (place.reference(uid), e.clone())));
            return Ok(());
        }
        again = true;
        words.every_spelling();
    }
}

/// Changes flags, and reads what they are afterwards.
async fn store(
    s: &mut Session,
    uids: &UidSet,
    words: &Words,
) -> Result<(HashMap<u32, Now>, Vec<Outcome>)> {
    let items = if words.on_google {
        "(UID FLAGS X-GM-LABELS)"
    } else {
        "(UID FLAGS)"
    };
    let mut commands = Vec::new();
    for (_, some) in parts(uids, TOGETHER) {
        for (sign, list) in [('+', &words.add), ('-', &words.remove)] {
            if !list.is_empty() {
                let list = list.join(" ");
                let store = format!("UID STORE {some} {sign}FLAGS.SILENT ({list})");
                commands.push(Command::new(store).naming(&list));
            }
        }
        for (sign, list) in [('+', &words.add_labels), ('-', &words.remove_labels)] {
            let mut command = Command::new(format!("UID STORE {some} {sign}X-GM-LABELS ("));
            for (i, label) in list.iter().enumerate() {
                command = command.text(if i > 0 { " " } else { "" }).string(label);
            }
            if !list.is_empty() {
                commands.push(command.text(")"));
            }
        }
        commands.push(Command::new(format!("UID FETCH {some} {items}")));
    }
    let mut now: HashMap<u32, Now> = HashMap::new();
    let outcomes = s
        .run(&commands, LONG, &mut |_, r| {
            if let Response::Fetch(seq, c) = r {
                let f = Fetch::parse(seq, c);
                let Some(n) = f.uid.map(|uid| now.entry(uid).or_default()) else {
                    return;
                };
                n.complete |= f.flags.is_some() && (!words.on_google || f.labels.is_some());
                // The last word counts.
                if let Some(flags) = f.flags {
                    n.words = flags;
                }
                if let Some(labels) = f.labels {
                    n.labels = Labels::read(&labels, false);
                }
            }
        })
        .await?;
    Ok((now, outcomes))
}
