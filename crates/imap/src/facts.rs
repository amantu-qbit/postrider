//! What is remembered about the mailboxes from one call to the next.
//!
//! None of it has to be there: it saves round trips, and is learnt again after a start. It grows
//! with the number of mailboxes, not of messages.

use crate::{
    google::{LABEL, Special, names::Names},
    mailboxes::Entry,
    refs::Place,
    sync::Window,
    wire::{response::MailboxStatus, set::union},
};
use pr_types::{RemoteMailbox, UidSet};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

#[derive(Debug, Default)]
pub(crate) struct Facts(Mutex<Inner>);

#[derive(Debug, Default)]
struct Inner {
    layout: Option<Arc<Layout>>,
    /// The latest `STATUS` of each mailbox.
    status: HashMap<String, MailboxStatus>,
    /// Labels that the store has heard of since the start, for each mailbox in which they are used.
    announced: HashMap<String, HashSet<String>>,
    /// Those of Google.
    names: Arc<Names>,
    /// Keywords of labels as the user has written them.
    spellings: HashMap<String, String>,
    /// Whether new keywords can be made.
    keywords: Option<bool>,
    /// Where `backfill` is.
    window: Option<Window>,
    trouble: Option<Trouble>,
    /// Messages that are being deleted by way of the trash, with the number each has for ever.
    doomed: HashMap<(Place, u32), String>,
    /// Messages that we have marked as deleted on a server that cannot remove them by name.
    marked: HashMap<Place, UidSet>,
    /// Messages that were being removed when the connection was lost.
    unfinished: HashMap<Place, Unfinished>,
    /// Messages whose flags we have changed in mailboxes without mod-sequences, since these were compared.
    own: HashMap<Place, UidSet>,
}

/// Enough for the operations that may be waiting for a second attempt.
const MOST_DOOMED: usize = 2000;
/// Mailboxes in which something was marked and not removed at once.
const MOST_MARKED: usize = 100;
/// Mailboxes in which removing messages was interrupted.
const MOST_UNFINISHED: usize = 100;
/// A server that ends the connection over them so often will not remove them.
const MOST_TRIES: u32 = 3;
/// Mailboxes in which flags were changed and not compared since.
const MOST_OWN: usize = 1000;

#[derive(Debug, Default)]
struct Unfinished {
    uids: UidSet,
    /// Attempts to finish.
    tries: u32,
}

/// Messages that are being removed. Unless it hears that the server has answered, it remembers them when it is
/// dropped, also if nobody waits for the end any more.
pub(crate) struct Removal<'a> {
    facts: &'a Facts,
    place: Option<Place>,
    uids: &'a UidSet,
}

impl Removal<'_> {
    /// The server has said what became of them.
    pub fn answered(mut self) {
        if let Some(place) = self.place.take() {
            self.facts.finished(&place, self.uids);
        }
    }
}

impl Drop for Removal<'_> {
    fn drop(&mut self) {
        if let Some(place) = self.place.take() {
            self.facts.interrupted(place, self.uids);
        }
    }
}

/// The connection was lost while messages were fetched. When that happens again and again at the
/// same place, one of them may be the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Trouble {
    mailbox: String,
    uid: u32,
    times: u32,
}

/// How the names of this server are put together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Layout {
    /// The first is where the user's own mailboxes are.
    pub namespaces: Vec<Namespace>,
    /// All mailboxes, as listed.
    pub entries: Vec<Entry>,
    /// The mailboxes Google's labels are made of. `None` for ordinary folders.
    pub google: Option<Special>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Namespace {
    /// `INBOX.` for example, and often empty.
    pub prefix: String,
    pub delimiter: Option<char>,
    /// Not another user's or a shared one.
    pub personal: bool,
}

impl Layout {
    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// What separates the levels of names like this one.
    pub fn delimiter(&self, id: &str) -> Option<char> {
        let of_entry = self.entry(id).and_then(|e| e.delimiter);
        of_entry
            .or_else(|| self.namespace_of(id).and_then(|n| n.delimiter))
            .or_else(|| self.entries.iter().find_map(|e| e.delimiter))
    }

    /// What the names of the user's own mailboxes begin with, and what separates their levels.
    pub fn top(&self) -> (&str, Option<char>) {
        let own = self.namespaces.iter().find(|n| n.personal);
        let delimiter = own
            .and_then(|n| n.delimiter)
            .or_else(|| self.entries.iter().find_map(|e| e.delimiter));
        (own.map_or("", |n| n.prefix.as_str()), delimiter)
    }

    /// The namespace a mailbox belongs to: the one with the longest prefix that fits.
    pub fn namespace_of(&self, id: &str) -> Option<&Namespace> {
        let fits = |n: &&Namespace| strip_prefix(id, &n.prefix).is_some();
        // The first of several equals is the one that counts.
        self.namespaces
            .iter()
            .filter(fits)
            .rev()
            .max_by_key(|n| n.prefix.len())
    }
}

/// Removes the prefix of a namespace. `INBOX` in it does not depend on case, as everywhere.
pub(crate) fn strip_prefix<'a>(id: &'a str, prefix: &str) -> Option<&'a str> {
    let (start, rest) = id.split_at_checked(prefix.len())?;
    let inbox = |s: &str| s.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("INBOX"));
    let same =
        start == prefix || inbox(prefix) && inbox(start) && start.get(5..) == prefix.get(5..);
    same.then_some(rest)
}

impl Facts {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn layout(&self) -> Option<Arc<Layout>> {
        self.lock().layout.clone()
    }

    pub fn set_layout(&self, layout: Layout) -> Arc<Layout> {
        let layout = Arc::new(layout);
        self.lock().layout = Some(layout.clone());
        layout
    }

    /// Mailboxes have been made, renamed or deleted.
    pub fn forget_layout(&self) {
        self.lock().layout = None;
    }

    pub fn status(&self, id: &str) -> Option<MailboxStatus> {
        self.lock().status.get(id).cloned()
    }

    /// Takes note of what a mailbox contains. Items that were not asked for keep their last value,
    /// unless it was about another mailbox of this name.
    pub fn set_status(&self, id: &str, new: MailboxStatus) {
        let mut inner = self.lock();
        let old = inner.status.entry(id.to_owned()).or_default();
        if new.uidvalidity.is_some_and(|v| old.uidvalidity != Some(v)) {
            *old = MailboxStatus::default();
        }
        old.update(new);
    }

    /// Forgets mailboxes that are not in the list any more.
    pub fn retain(&self, ids: &HashSet<&str>) {
        let mut inner = self.lock();
        inner.status.retain(|id, _| ids.contains(id.as_str()));
        inner.announced.retain(|id, _| ids.contains(id.as_str()));
    }

    /// Whether the store knows that this label is used in this mailbox.
    pub fn is_announced(&self, mailbox: &str, label: &str) -> bool {
        let inner = self.lock();
        let announced = inner.announced.get(mailbox);
        inner.names.has(label) || announced.is_some_and(|labels| labels.contains(label))
    }

    pub fn set_announced(&self, mailbox: &str, labels: impl IntoIterator<Item = String>) {
        self.lock()
            .announced
            .entry(mailbox.to_owned())
            .or_default()
            .extend(labels);
    }

    /// Whether no other mailbox has this UIDVALIDITY.
    pub fn is_unique(&self, uidvalidity: u32) -> bool {
        self.lock()
            .status
            .values()
            .filter(|s| s.uidvalidity == Some(uidvalidity))
            .count()
            <= 1
    }

    pub fn names(&self) -> Arc<Names> {
        self.lock().names.clone()
    }

    pub fn change_names(&self, change: impl FnOnce(&mut Names)) {
        change(Arc::make_mut(&mut self.lock().names));
    }

    /// The store is given this list of mailboxes now, and nothing else counts any more.
    pub fn set_listed(&self, list: &[RemoteMailbox]) {
        let mut inner = self.lock();
        for labels in inner.announced.values_mut() {
            labels.retain(|id| !id.starts_with(LABEL));
        }
        Arc::make_mut(&mut inner.names).replace(list);
    }

    pub fn spelling(&self, label: &str) -> Option<String> {
        self.lock().spellings.get(label).cloned()
    }

    pub fn set_spelling(&self, label: &str, keyword: String) {
        self.lock().spellings.insert(label.to_owned(), keyword);
    }

    pub fn keywords(&self) -> Option<bool> {
        self.lock().keywords
    }

    pub fn set_keywords(&self, can: bool) {
        self.lock().keywords = Some(can);
    }

    /// The part of a mailbox that `backfill` was working on, if it is this one.
    pub fn take_window(&self, id: &str) -> Option<Window> {
        self.lock().window.take().filter(|w| w.mailbox == id)
    }

    pub fn keep_window(&self, window: Window) {
        self.lock().window = Some(window);
    }

    /// How often the connection has been lost in a row while fetching from this UID downwards.
    pub fn trouble(&self, mailbox: &str, uid: Option<u32>) -> u32 {
        let inner = self.lock();
        let t = inner
            .trouble
            .as_ref()
            .filter(|t| t.mailbox == mailbox && uid.is_none_or(|uid| t.uid == uid));
        t.map_or(0, |t| t.times)
    }

    pub fn note_trouble(&self, mailbox: &str, uid: u32) {
        let times = self.trouble(mailbox, Some(uid)).saturating_add(1);
        self.lock().trouble = Some(Trouble {
            mailbox: mailbox.to_owned(),
            uid,
            times,
        });
    }

    pub fn set_doomed(&self, place: &Place, ids: Vec<(u32, String)>) {
        let doomed = &mut self.lock().doomed;
        if doomed.len() > MOST_DOOMED {
            doomed.clear();
        }
        doomed.extend(ids.into_iter().map(|(uid, id)| ((place.clone(), uid), id)));
    }

    /// Those of these messages that are being deleted.
    pub fn doomed(&self, place: &Place, uids: &UidSet) -> Vec<(u32, String)> {
        let inner = self.lock();
        let id = |uid| Some((uid, inner.doomed.get(&(place.clone(), uid))?.clone()));
        uids.iter().filter_map(id).collect()
    }

    /// They are gone.
    pub fn spare(&self, place: &Place, uids: &UidSet) {
        let doomed = &mut self.lock().doomed;
        doomed.retain(|(p, uid), _| p != place || !uids.contains(*uid));
    }

    /// We mark these messages as deleted, or have done so before the connection was lost. If the server never
    /// hears that it can remove them, they stay, and keep it from removing anything after them.
    pub fn mark(&self, place: &Place, uids: &UidSet) {
        let marked = &mut self.lock().marked;
        if marked.len() > MOST_MARKED {
            marked.clear();
        }
        let before = marked.remove(place).unwrap_or_default();
        marked.insert(place.clone(), union(before, uids));
    }

    /// All those that carry a mark of ours, if they are still there.
    pub fn marked(&self, place: &Place) -> UidSet {
        self.lock().marked.get(place).cloned().unwrap_or_default()
    }

    /// The server has removed them.
    pub fn removed(&self, place: &Place) {
        self.lock().marked.remove(place);
    }

    /// These messages are about to be marked and removed. If only the first happens, the next sync takes them for
    /// deleted. Then nobody asks for it a second time, and they would stay on the server for ever.
    pub fn removal<'a>(&'a self, place: Option<Place>, uids: &'a UidSet) -> Removal<'a> {
        Removal {
            facts: self,
            place,
            uids,
        }
    }

    fn interrupted(&self, place: Place, uids: &UidSet) {
        let unfinished = &mut self.lock().unfinished;
        if unfinished.len() >= MOST_UNFINISHED && !unfinished.contains_key(&place) {
            unfinished.clear();
        }
        let u = unfinished.entry(place).or_default();
        u.uids = union(std::mem::take(&mut u.uids), uids);
    }

    /// There is nothing left to do for these.
    pub fn finished(&self, place: &Place, uids: &UidSet) {
        let unfinished = &mut self.lock().unfinished;
        if let Some(u) = unfinished.get_mut(place) {
            u.uids = u.uids.difference(uids);
            if u.uids.is_empty() {
                unfinished.remove(place);
            }
        }
    }

    /// What was not finished in this mailbox, for another try. After some there is none.
    pub fn unfinished(&self, mailbox: &str) -> Option<(Place, UidSet)> {
        let unfinished = &mut self.lock().unfinished;
        let place = unfinished.keys().find(|p| p.mailbox == mailbox)?.clone();
        let u = unfinished.get_mut(&place)?;
        u.tries = u.tries.saturating_add(1);
        let uids = u.uids.clone();
        if u.tries >= MOST_TRIES {
            unfinished.remove(&place);
        }
        Some((place, uids))
    }

    /// We have changed the flags of these messages. The store knows what they are now, but the numbers in the state of
    /// the mailbox, which stand for the flags, do not. If another device takes the change back, the numbers are
    /// right again, and nobody would notice. A mailbox with such messages is compared when it is asked about next, so
    /// little is lost if the program ends before.
    pub fn set_own(&self, place: &Place, uids: &UidSet) {
        let own = &mut self.lock().own;
        if own.len() > MOST_OWN {
            own.clear();
        }
        let before = own.remove(place).unwrap_or_default();
        own.insert(place.clone(), union(before, uids));
    }

    /// Those the store has to be told of at the next comparison, whatever the numbers say.
    pub fn own(&self, place: &Place) -> UidSet {
        self.lock().own.get(place).cloned().unwrap_or_default()
    }

    /// The store has been told what the flags in this mailbox are.
    pub fn compared(&self, place: &Place) {
        self.lock().own.remove(place);
    }

    /// The label is gone, so if it is used again, it is a new one.
    pub fn unannounce(&self, label: &str) {
        let mut inner = self.lock();
        inner.announced.values_mut().for_each(|labels| {
            labels.remove(label);
        });
        inner.spellings.remove(label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes() {
        assert_eq!(strip_prefix("INBOX.Sent", "INBOX."), Some("Sent"));
        assert_eq!(strip_prefix("Inbox.Sent", "INBOX."), Some("Sent"));
        assert_eq!(strip_prefix("INBOX/Sent", "INBOX."), None);
        assert_eq!(strip_prefix("shared/a", "Shared/"), None);
        assert_eq!(strip_prefix("INBOX", "INBOX."), None);
        assert_eq!(strip_prefix("ünï", ""), Some("ünï"));
        assert_eq!(strip_prefix("ünï", "x"), None);
    }

    #[test]
    fn the_closest_namespace_counts() {
        let ns = |prefix: &str, personal| Namespace {
            prefix: prefix.into(),
            delimiter: Some('/'),
            personal,
        };
        let l = Layout {
            namespaces: vec![
                ns("", true),
                ns("shared/", false),
                ns("shared/team/", false),
            ],
            ..Layout::default()
        };
        assert_eq!(l.namespace_of("Work").map(|n| n.personal), Some(true));
        assert_eq!(
            l.namespace_of("shared/x").map(|n| n.prefix.as_str()),
            Some("shared/")
        );
        assert_eq!(
            l.namespace_of("shared/team/x").map(|n| n.prefix.as_str()),
            Some("shared/team/")
        );
        assert_eq!(Layout::default().namespace_of("x"), None);
    }

    #[test]
    fn a_status_is_completed_by_the_last_one() {
        let f = Facts::default();
        let s = |uidvalidity, messages, unseen| MailboxStatus {
            uidvalidity,
            messages,
            unseen,
            ..MailboxStatus::default()
        };
        f.set_status("a", s(Some(1), Some(5), Some(2)));
        f.set_status("a", s(None, None, Some(3)));
        assert_eq!(f.status("a"), Some(s(Some(1), Some(5), Some(3))));
        f.set_status("a", s(Some(2), Some(9), None));
        assert_eq!(f.status("a"), Some(s(Some(2), Some(9), None)));
        f.retain(&HashSet::from(["b"]));
        assert_eq!(f.status("a"), None);
    }

    #[test]
    fn removals_are_remembered_until_the_server_has_answered() {
        let f = Facts::default();
        let place = |mailbox: &str| Place {
            mailbox: mailbox.into(),
            uidvalidity: 5,
        };
        let set = |uids: &[u32]| uids.iter().copied().collect::<UidSet>();
        let left = |mailbox| f.unfinished(mailbox).map(|(_, uids)| uids);
        f.removal(Some(place("a")), &set(&[1, 2])).answered();
        assert_eq!(left("a"), None);
        drop(f.removal(Some(place("a")), &set(&[1, 2])));
        drop(f.removal(Some(place("a")), &set(&[2, 3])));
        assert_eq!((left("a"), left("b")), (Some(set(&[1, 2, 3])), None));
        // The second attempt of the operation has worked for some.
        f.removal(Some(place("a")), &set(&[1, 3])).answered();
        assert_eq!(left("a"), Some(set(&[2])));
        // The last try.
        assert_eq!((left("a"), left("a")), (Some(set(&[2])), None));
    }
}
