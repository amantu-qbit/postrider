//! Who gets an answer, and from which address it comes.

use crate::writing::original::Correspondents;
use crate::writing::people::{Own, key};
use pr_mime::wire_address;
use pr_types::api::{Account, Identity};
use pr_types::{AccountId, Address};
use std::collections::HashMap;

/// For each of the lists. Nobody writes to more people like this on purpose.
pub(super) const MOST: usize = 1000;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Recipients {
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
}

/// What an answer depends on.
pub(super) struct Question<'a> {
    pub own: &'a Own<'a>,
    pub people: &'a Correspondents,
    /// Hidden recipients. Only somebody who has sent the message knows them.
    pub bcc: &'a [Address],
    /// Addresses that servers have noted on the way of the message.
    pub delivered_to: &'a [String],
    /// The account that has the message.
    pub account: AccountId,
}

impl<'a> Question<'a> {
    /// What this account has sent, or another one of the user, which only keeps it here.
    fn is_own(&self) -> bool {
        self.people.from.iter().any(|a| self.own.has(a)) && !self.is_between_own()
    }

    /// Another account of the user has sent it to this one. They are like two people then: this one answers the other.
    fn is_between_own(&self) -> bool {
        let p = self.people;
        let is_here = |email: &str| self.own.is_of(self.account, email);
        let here = |list: &[Address]| list.iter().any(|a| is_here(&a.email));
        p.from.iter().any(|a| self.own.has(a))
            && !here(&p.from)
            && (here(&p.to) || here(&p.cc) || self.delivered_to.iter().any(|e| is_here(e)))
    }

    /// The identity that the message was sent to. If it does not say, as with a mailing list or a hidden
    /// copy, that is the one that the account usually writes as.
    pub fn sender(&self) -> Option<(&'a Account, &'a Identity)> {
        let emails = |list: &'a [Address]| list.iter().map(|a| a.email.as_str());
        let author: Vec<&str> = match self.is_between_own() {
            true => Vec::new(),
            false => emails(&self.people.from).collect(),
        };
        let named: Vec<&str> = emails(&self.people.to)
            .chain(emails(&self.people.cc))
            .take(2 * MOST)
            .collect();
        let noted: Vec<&str> = self.delivered_to.iter().map(String::as_str).collect();
        // An own message goes on from the same address.
        [author, named, noted]
            .iter()
            .find_map(|list| self.own.named_in(self.account, list))
            .or_else(|| self.own.default_of(self.account))
    }

    /// `list`: the address of the mailing list that the message came through, if nobody else stands for it.
    pub fn recipients(&self, all: bool, list: Option<Address>) -> Recipients {
        let p = self.people;
        let mut out = Collected::new(self.own);
        if self.is_own() {
            // Whoever answers their own message has something to add for those who have it.
            out.add(Field::To, &p.to);
            if out.is_empty() {
                out.add(Field::To, &p.cc);
            }
            if all {
                out.add(Field::Cc, &p.cc);
                out.add(Field::Bcc, self.bcc);
            }
            if out.is_empty() {
                // The contact form of a website writes in the name of its owner, and says here who it was.
                out.add(Field::To, &p.reply_to);
            }
        } else {
            // The author may be the user, writing from another account.
            let is_me = |a: &Address| self.own.is_of(self.account, &a.email);
            let is_me: &dyn Fn(&Address) -> bool = match self.is_between_own() {
                true => &is_me,
                false => &|a| self.own.has(a),
            };
            out.add_except(is_me, Field::To, &p.reply_to);
            if out.is_empty() {
                // Some programs give the address of the recipient here.
                out.add_except(is_me, Field::To, &p.from);
            }
            if all {
                out.add(Field::To, &p.to);
                out.add(Field::Cc, &p.cc);
                out.add(Field::Cc, list.as_slice());
            }
        }
        let mut out = out.finish();
        if out.to.is_empty() {
            std::mem::swap(&mut out.to, &mut out.cc);
        }
        if out.to.is_empty() && out.bcc.is_empty() {
            // A note to oneself.
            out.to = p
                .from
                .iter()
                .filter(|a| is_address(a))
                .take(1)
                .cloned()
                .collect();
        }
        out
    }

    /// The answer would go to more people than one can have, and some would be left out without a word.
    pub fn is_crowd(&self, all: bool) -> bool {
        let p = self.people;
        let is_long = |list: &[Address]| list.len() > MOST;
        (all || self.is_own()) && is_long(&p.to) || all && (is_long(&p.cc) || is_long(self.bcc))
    }
}

fn is_address(a: &Address) -> bool {
    wire_address(&a.email, true).is_ok()
}

#[derive(Clone, Copy)]
enum Field {
    To,
    Cc,
    Bcc,
}

/// Everybody once, in the first field they are in, and without the user.
struct Collected<'a> {
    own: &'a Own<'a>,
    lists: [Vec<Address>; 3],
    /// Where to find somebody.
    seen: HashMap<String, (usize, usize)>,
}

impl<'a> Collected<'a> {
    fn new(own: &'a Own<'a>) -> Self {
        Self {
            own,
            lists: Default::default(),
            seen: HashMap::new(),
        }
    }
    fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
    fn add(&mut self, field: Field, people: &[Address]) {
        let own = self.own;
        self.add_except(&|a| own.has(a), field, people);
    }
    fn add_except(&mut self, is_me: &dyn Fn(&Address) -> bool, field: Field, people: &[Address]) {
        let field = field as usize;
        for a in people
            .iter()
            .filter(|a| is_address(a) && !is_me(a))
            .take(MOST)
        {
            let key = key(&a.email);
            if let Some((list, n)) = self.seen.get(&key) {
                // The other one may say how they are called.
                let known = self.lists.get_mut(*list).and_then(|l| l.get_mut(*n));
                if let Some(known) = known.filter(|k| k.name.is_none()) {
                    known.name.clone_from(&a.name);
                }
                continue;
            }
            let Some(list) = self.lists.get_mut(field).filter(|l| l.len() < MOST) else {
                continue;
            };
            self.seen.insert(key, (field, list.len()));
            list.push(a.clone());
        }
    }
    fn finish(self) -> Recipients {
        let [to, cc, bcc] = self.lists;
        Recipients { to, cc, bcc }
    }
}

/// Whether an answer to these people gets to the mailing list anyway. The id of a list is usually its address
/// with a dot in place of the @.
pub(super) fn has_list(people: &Correspondents, list_id: &str) -> bool {
    let id = list_id.trim().to_lowercase();
    let everybody = people
        .to
        .iter()
        .chain(&people.cc)
        .chain(&people.reply_to)
        .chain(&people.from);
    everybody
        .take(2 * MOST)
        .any(|a| key(&a.email).replacen('@', ".", 1) == id)
}

/// The address in a `List-Post` header, from the raw header of a message.
pub(super) fn list_address(header: &[u8]) -> Option<Address> {
    let text = String::from_utf8_lossy(header);
    let mut lines = text.lines();
    let first = lines.by_ref().find(|l| {
        l.get(..10)
            .is_some_and(|n| n.eq_ignore_ascii_case("list-post:"))
    })?;
    let mut value = first.get(10..)?.to_owned();
    for l in lines.take_while(|l| l.starts_with([' ', '\t'])).take(20) {
        value.push_str(l.trim());
    }
    let links = value.split('<').filter_map(|l| l.split('>').next());
    links
        .filter_map(pr_mime::parse_mailto)
        .flat_map(|m| m.to)
        .find(is_address)
}
