//! Mailboxes that look like real ones.
//!
//! Conversations between people who use different mail programs, newsletters, receipts,
//! notifications, mailing lists, invitations, junk, other languages, and now and then a message that
//! is broken. The same [`Options`] give the same mailbox, byte for byte. Everybody in it is made up,
//! and all domains are reserved for examples.
//!
//! ```
//! use pr_testbed::generate::{Mailbox, Options};
//!
//! let mailbox = Mailbox::new(Options::new(1, 1_798_012_800, 200));
//! let newest = mailbox.messages().last().unwrap();
//! assert!(newest.received_at <= 1_798_012_800);
//! ```
//!
//! [`Testbed::fill`](crate::Testbed::fill) puts a mailbox onto a server.

mod broken;
mod bulk;
mod clients;
mod files;
mod foreign;
mod mime;
mod people;
mod rng;
mod template;
mod topics;
mod words;

pub use broken::{Broken, broken};
pub use foreign::{Foreign, foreign};

use bulk::Invitation;
use clients::{Letter, Sent};
use files::NameStyle;
use people::{Client, Person};
use rng::Rng;
use std::collections::HashMap;
use std::sync::OnceLock;
use template::Story;
use topics::Topic;

/// What kind of mailbox to make.
#[derive(Debug, Clone)]
pub struct Options {
    /// The same options with the same seed give the same bytes, on every machine.
    pub seed: u64,
    /// Unix seconds. Nothing in the mailbox is newer, and the newest messages are from that day.
    pub now: i64,
    /// Exactly this many.
    pub messages: usize,
    /// Most messages are at most this old. Recent months have more mail than the first ones.
    pub days: u32,
    /// Address of the person whose mailbox it is.
    pub address: String,
    /// First and last name of that person.
    pub name: String,
    /// Files are kept below about this size, before encoding.
    pub max_attachment: usize,
    /// Whether about one in 200 messages comes from [`broken`]. Extremely large ones are left out.
    pub broken: bool,
}

impl Options {
    /// Six years of mail, attachments up to 5 MB, for `robin@example.com`.
    pub fn new(seed: u64, now: i64, messages: usize) -> Self {
        Self {
            seed,
            now,
            messages,
            days: 6 * 365,
            address: "robin@example.com".to_owned(),
            name: "Robin Hartwell".to_owned(),
            max_attachment: 5_000_000,
            broken: true,
        }
    }

    /// For somebody else. The name is derived from the address.
    #[must_use]
    pub fn owner(mut self, address: &str) -> Self {
        address.clone_into(&mut self.address);
        let local = address
            .split(['@', '-', '.', '_', '+'])
            .next()
            .unwrap_or_default();
        let mut letters = local.chars();
        let first: String = letters
            .next()
            .map(|c| c.to_uppercase().chain(letters).collect())
            .unwrap_or_default();
        self.name = format!("{first} Hartwell");
        self
    }
}

/// Where a message comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// Between people, and the drafts for it.
    Conversation,
    /// Conversations again, but sent through a list: `List-Id`, changed subjects, footers.
    MailingList,
    /// Large HTML made of nested tables, with remote images and tracking pixels.
    Newsletter,
    /// Orders from shops with their data for machines (schema.org), some with the invoice as a file.
    Receipt,
    /// From machines: sign-in codes, parcels, comments on code, builds. Some come in a row.
    Notification,
    /// Meetings as `text/calendar`: invitations, changes, cancellations and answers.
    Invitation,
    /// In another language and often another character set.
    Foreign,
    /// Violates standards. See [`broken`].
    Broken,
    /// Fraud and unwanted advertising.
    Junk,
}

/// A message in a mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    /// What the generator made.
    pub kind: Kind,
    /// Messages of the same conversation have the same number, and their `References` connect them.
    pub conversation: u32,
    /// `INBOX`, `Sent`, `Archive`, `Drafts`, `Trash`, `Junk`, or a folder of the user such as
    /// `Projects/Atlas`. Levels are separated by `/`.
    pub folder: String,
    /// As in IMAP: `\Seen`, `\Flagged`, `$Forwarded`, …
    pub flags: Vec<&'static str>,
    /// When the server got it, in Unix seconds. That is the second of the `Date` field or, after a
    /// mailing list, a few later; some of the broken messages claim to be from another age.
    pub received_at: i64,
    /// The whole message with CRLF at the end of every line. Only broken ones differ from that.
    pub raw: Vec<u8>,
}

/// A mailbox that has been planned. Messages are written when they are asked for.
#[derive(Debug, Clone)]
pub struct Mailbox {
    options: Options,
    owner: Person,
    folders: Vec<String>,
    units: Vec<Unit>,
}

/// Messages that belong together.
#[derive(Debug, Clone)]
struct Unit {
    kind: Kind,
    /// Of the conversation. See [`Mail::conversation`].
    number: u32,
    seed: u64,
    /// Which topic, newsletter, notification, …
    which: usize,
    /// Taking part in a conversation, without the owner.
    others: usize,
    turns: Vec<Turn>,
}

impl Unit {
    /// Whether header fields connect the messages. Parcels on their way and changed meetings are
    /// told about in messages that do not refer to each other.
    fn linked(&self) -> bool {
        match self.kind {
            Kind::Invitation => false,
            Kind::Notification => self.which == 0,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Turn {
    date: i64,
    /// 0 is the owner of the mailbox.
    author: usize,
    /// The turn it answers.
    parent: Option<usize>,
    forward: bool,
    /// What the mailing list made of a message by the owner, who keeps the original.
    copy_of: Option<usize>,
    /// Index into `Mailbox::folders`.
    folder: usize,
    flags: Vec<&'static str>,
}

/// Folders that every mailbox has, in the order of their indexes. Others follow.
const FOLDERS: [&str; 6] = ["INBOX", "Sent", "Archive", "Drafts", "Trash", "Junk"];
const INBOX: usize = 0;
const SENT: usize = 1;
const ARCHIVE: usize = 2;
const DRAFTS: usize = 3;
const TRASH: usize = 4;
const JUNK: usize = 5;
const NEWSLETTERS: usize = 6;
const RECEIPTS: usize = 7;
const NOTIFICATIONS: usize = 8;
/// The next ones have names that need encoding in old protocols.
const FOREIGN: usize = 9;
const FOREIGN_NAMES: [&str; 4] = ["Reisen/München & Umgebung", "Família", "Работа", "旅行"];
const LISTS: usize = FOREIGN + FOREIGN_NAMES.len();
const LIST_COUNT: usize = 4;
const PROJECTS: usize = LISTS + LIST_COUNT;
const PROJECT_COUNT: usize = 5;

impl Mailbox {
    /// Decide what happens in this mailbox: who writes when to whom about what.
    pub fn new(options: Options) -> Self {
        let seed = options.seed;
        let mut rng = Rng::new(seed, &[1]);
        let mut owner = Person::contact(seed, 0);
        owner.name.clone_from(&options.name);
        options
            .name
            .split(' ')
            .next()
            .unwrap_or_default()
            .clone_into(&mut owner.first);
        owner.address.clone_from(&options.address);
        owner.client = Client::Web;
        // Conversations rest from midnight to six in this zone.
        owner.zone = 60;

        let mut folders: Vec<String> = FOLDERS.iter().map(|&f| f.to_owned()).collect();
        folders.extend(["Newsletters", "Receipts", "Notifications"].map(String::from));
        folders.extend(FOREIGN_NAMES.map(String::from));
        let story = Story::new(&mut rng);
        let names = |gap: &str, count: usize| -> Vec<String> {
            // Gaps with different numbers never get the same value.
            (1..=count)
                .map(|i| story.get(&format!("{gap}{i}")))
                .collect()
        };
        folders.extend(
            names("library", LIST_COUNT)
                .iter()
                .map(|n| format!("Lists/{n}")),
        );
        folders.extend(
            names("project", PROJECT_COUNT)
                .iter()
                .map(|n| format!("Projects/{n}")),
        );

        let mut mailbox = Self {
            options,
            owner,
            folders,
            units: Vec::new(),
        };
        let mut left = mailbox.options.messages;
        while left > 0 {
            let unit = mailbox.plan(mailbox.units.len(), left);
            left -= unit.turns.len();
            mailbox.units.push(unit);
        }
        let mut number = 0;
        for unit in &mut mailbox.units {
            unit.number = number;
            number += if unit.linked() {
                1
            } else {
                unit.turns.len() as u32
            };
        }
        mailbox
    }

    /// All folders, also those that got no messages. Parents such as `Projects` are not listed.
    pub fn folders(&self) -> &[String] {
        &self.folders
    }

    /// The number of messages in all folders.
    pub fn len(&self) -> usize {
        self.options.messages
    }

    /// Whether no messages were asked for.
    pub fn is_empty(&self) -> bool {
        self.options.messages == 0
    }

    /// All messages in the order in which they arrived.
    ///
    /// Memory is only needed for the conversations that are going on at the same time.
    pub fn messages(&self) -> impl Iterator<Item = Mail> + '_ {
        let mut waiting: HashMap<usize, Vec<Option<Mail>>> = HashMap::new();
        self.order().into_iter().filter_map(move |(unit, turn)| {
            let mails = waiting
                .entry(unit)
                .or_insert_with(|| self.write(unit).into_iter().map(Some).collect());
            let mail = mails.get_mut(turn)?.take();
            if mails.iter().all(Option::is_none) {
                waiting.remove(&unit);
            }
            mail
        })
    }

    /// Conversation and turn of all messages in the order in which they arrived.
    pub(crate) fn order(&self) -> Vec<(usize, usize)> {
        let mut order: Vec<(i64, usize, usize)> = Vec::with_capacity(self.len());
        for (u, unit) in self.units.iter().enumerate() {
            order.extend(
                unit.turns
                    .iter()
                    .enumerate()
                    .map(|(t, turn)| (turn.date, u, t)),
            );
        }
        order.sort_unstable();
        order
            .into_iter()
            .map(|(_, unit, turn)| (unit, turn))
            .collect()
    }

    pub(crate) fn conversations(&self) -> usize {
        self.units.len()
    }

    /// Index into [`Mailbox::folders`] of a message.
    pub(crate) fn folder_of(&self, unit: usize, turn: usize) -> usize {
        self.units[unit].turns[turn].folder
    }

    pub(crate) fn flags_of(&self, unit: usize, turn: usize) -> &[&'static str] {
        &self.units[unit].turns[turn].flags
    }

    // Planning

    /// Decide everything about the next conversation except its text.
    fn plan(&self, number: usize, left: usize) -> Unit {
        let Options { seed, now, .. } = self.options;
        let mut rng = Rng::new(seed, &[2, number as u64]);
        let kind = match rng.below(1000) {
            0..300 => Kind::Conversation,
            300..360 => Kind::MailingList,
            360..610 => Kind::Newsletter,
            610..690 => Kind::Receipt,
            690..900 => Kind::Notification,
            900..925 => Kind::Invitation,
            925..950 => Kind::Foreign,
            950..960 if self.options.broken => Kind::Broken,
            950..960 => Kind::Foreign,
            _ => Kind::Junk,
        };
        let mut unit = Unit {
            kind,
            number: 0,
            seed: rng.next(),
            which: 0,
            others: 1,
            turns: Vec::new(),
        };
        let count = match kind {
            Kind::Conversation => {
                unit.which = rng.below(topics::WORK.len() + topics::PRIVATE.len());
                match rng.below(100) {
                    0..30 => 1,
                    30..65 => rng.between(2, 3),
                    65..90 => rng.between(4, 7),
                    90..98 => rng.between(8, 20),
                    _ => rng.between(21, 90),
                }
            }
            Kind::MailingList => {
                unit.which = rng.below(LIST_COUNT * topics::LIST.len());
                match rng.below(100) {
                    0..25 => 1,
                    25..80 => rng.between(2, 9),
                    _ => rng.between(10, 60),
                }
            }
            Kind::Newsletter => {
                // Some papers write daily and others hardly ever.
                let r = rng.fraction();
                unit.which = (r * r * 24.0) as usize;
                1
            }
            Kind::Notification => {
                unit.which = *rng.pick(&[0, 0, 0, 1, 2, 3, 3, 4, 5, 6, 7]);
                bulk::notifications_in_a_row(unit.which, &mut rng) as i64
            }
            Kind::Invitation => rng.between(1, 3),
            Kind::Broken => {
                unit.which = number;
                1
            }
            Kind::Receipt | Kind::Foreign | Kind::Junk => 1,
        };
        let count = (count as usize).min(left);

        // The end, from which the dates go back, so that nothing lies in the future.
        let span = f64::from(self.options.days) * 86_400.0;
        let r = rng.fraction();
        let mut date = now - (r * r.sqrt() * span) as i64;
        if number < 12 {
            // There is always mail from today.
            date = now - rng.between(30, 14 * 3600);
        }
        let pause = match kind {
            Kind::Conversation => 4.0 * 3600.0,
            Kind::MailingList => 7.0 * 3600.0,
            _ => 20.0 * 3600.0,
        };
        let mut dates = Vec::with_capacity(count);
        for _ in 0..count {
            // Programs send at any time, and people mostly while they are awake.
            let hour = (date + 3600).rem_euclid(86_400) / 3600;
            if matches!(kind, Kind::Conversation | Kind::MailingList) && hour < 6 && rng.chance(0.9)
            {
                date -= 7 * 3600;
            }
            dates.push(date);
            date -= rng.skewed(pause, 1.5).clamp(20.0, 40.0 * 86_400.0) as i64;
        }
        dates.reverse();
        unit.turns = dates
            .into_iter()
            .map(|date| Turn {
                date,
                ..Turn::default()
            })
            .collect();

        match kind {
            Kind::Conversation => self.cast(&mut unit, false, &mut rng),
            Kind::MailingList => self.cast(&mut unit, true, &mut rng),
            Kind::Notification if unit.which == 0 => {
                // Everybody answers the first message, as far as the header fields tell.
                unit.turns
                    .iter_mut()
                    .skip(1)
                    .for_each(|t| t.parent = Some(0));
            }
            _ => {}
        }
        if !matches!(kind, Kind::Conversation | Kind::MailingList) {
            unit.turns.iter_mut().for_each(|t| t.author = 1);
        }
        self.file(&mut unit, &mut rng);
        unit
    }

    /// Who says what to whom.
    fn cast(&self, unit: &mut Unit, list: bool, rng: &mut Rng) {
        let group = list || conversation_topic(unit.which).group;
        unit.others = if list {
            rng.between(3, 9) as usize
        } else if group && rng.chance(0.5) {
            rng.between(2, 6) as usize
        } else {
            1
        };
        let owner_takes_part = !list || rng.chance(0.15);
        let starter = if rng.chance(if list { 0.05 } else { 0.35 }) && owner_takes_part {
            0
        } else {
            1
        };
        let scripted = if list {
            list_topic(unit.which).turns.len()
        } else {
            conversation_topic(unit.which).turns.len()
        };
        let everybody: Vec<usize> = (if owner_takes_part { 0 } else { 1 }..=unit.others).collect();
        let mut previous: Option<usize> = None;
        let mut i = 0;
        while i < unit.turns.len() {
            // Those who started say the odd parts of the script.
            let author = if i < scripted && i % 2 == 0 {
                starter
            } else {
                let not_me = if i < scripted {
                    Some(starter)
                } else {
                    previous.map(|p| unit.turns[p].author)
                };
                let choice: Vec<usize> = everybody
                    .iter()
                    .copied()
                    .filter(|&p| Some(p) != not_me)
                    .collect();
                *rng.pick(&choice)
            };
            // In groups people sometimes answer something that was said earlier.
            let parent = previous.map(|p| {
                if group && rng.chance(0.2) {
                    let earlier = rng.below(p + 1);
                    unit.turns[earlier].copy_of.unwrap_or(earlier)
                } else {
                    p
                }
            });
            (unit.turns[i].author, unit.turns[i].parent) = (author, parent);
            previous = Some(i);
            if list && author == 0 && i + 1 < unit.turns.len() {
                // The owner gets the own message back from the list, seconds later.
                let date = unit.turns[i].date + 4;
                let copy = &mut unit.turns[i + 1];
                (copy.author, copy.parent, copy.copy_of) = (0, parent, Some(i));
                copy.date = copy.date.min(date);
                i += 1;
            }
            i += 1;
        }
        // Now and then somebody passes a conversation on to somebody else.
        if !list && unit.others == 1 && unit.turns.len() > 1 && rng.chance(0.06) {
            let last = unit.turns.len() - 1;
            if unit.turns[last].author == 0 {
                unit.turns[last].forward = true;
            }
        }
    }

    /// Where the messages are, and what has happened to them.
    fn file(&self, unit: &mut Unit, rng: &mut Rng) {
        let end = unit.turns.last().map_or(0, |t| t.date);
        let age = (self.options.now - end) as f64 / 86_400.0;
        let tidy = age > 20.0;
        let folder = match unit.kind {
            Kind::Conversation if tidy && unit.which < topics::WORK.len() && rng.chance(0.3) => {
                PROJECTS + rng.below(PROJECT_COUNT)
            }
            Kind::Conversation if tidy && rng.chance(0.5) => ARCHIVE,
            Kind::MailingList if rng.chance(0.85) => LISTS + unit.which % LIST_COUNT,
            Kind::Newsletter if unit.which.is_multiple_of(3) => NEWSLETTERS,
            Kind::Newsletter if tidy && rng.chance(0.4) => TRASH,
            Kind::Receipt if tidy && rng.chance(0.6) => RECEIPTS,
            Kind::Notification if unit.which == 0 || unit.which == 3 => NOTIFICATIONS,
            Kind::Notification if tidy && rng.chance(0.5) => TRASH,
            Kind::Foreign if tidy => FOREIGN + rng.below(FOREIGN_NAMES.len()),
            Kind::Junk if rng.chance(0.95) => JUNK,
            _ if tidy && rng.chance(0.3) => ARCHIVE,
            _ => INBOX,
        };
        let ignored = matches!(
            unit.kind,
            Kind::Newsletter | Kind::MailingList | Kind::Notification
        );
        let read = match age {
            _ if unit.kind == Kind::Junk => 0.2,
            a if a < 1.0 => 0.35,
            a if a < 7.0 => 0.8,
            _ if ignored => 0.85,
            _ => 0.985,
        };
        let read = rng.chance(read);
        let starred = !ignored && unit.kind != Kind::Junk && rng.chance(0.03);
        let label = (unit.kind == Kind::Conversation && rng.chance(0.08))
            .then(|| *rng.pick(&["$Label1", "$Label4", "work", "todo"]));
        // A single message by the owner that was never sent.
        let draft = unit.kind == Kind::Conversation
            && unit.turns.len() == 1
            && unit.turns[0].author == 0
            && rng.chance(0.12);

        let count = unit.turns.len();
        let answered: Vec<bool> = (0..count)
            .map(|i| {
                unit.turns
                    .iter()
                    .any(|t| t.parent == Some(i) && t.author == 0 && !t.forward)
            })
            .collect();
        let forwarded: Vec<bool> = (0..count)
            .map(|i| unit.turns.iter().any(|t| t.parent == Some(i) && t.forward))
            .collect();
        let last_answer = answered.iter().rposition(|&a| a);
        for (i, turn) in unit.turns.iter_mut().enumerate() {
            let own = turn.author == 0 && turn.copy_of.is_none();
            turn.folder = match (own, draft) {
                (true, true) => DRAFTS,
                (true, false) => SENT,
                _ => folder,
            };
            // The newest ones may be unread, but not those before an answer.
            if own || read || last_answer.is_some_and(|a| i <= a) || i + 3 < count {
                turn.flags.push("\\Seen");
            }
            if draft {
                turn.flags.push("\\Draft");
            }
            if answered[i] {
                turn.flags.push("\\Answered");
            }
            if forwarded[i] {
                turn.flags.push("$Forwarded");
            }
            if starred && i == 0 {
                turn.flags.push("\\Flagged");
            }
            if unit.kind == Kind::Junk {
                turn.flags.push("$Junk");
            }
            turn.flags.extend(label);
        }
    }

    // Writing

    /// The messages of one conversation, oldest first.
    pub(crate) fn write(&self, unit: usize) -> Vec<Mail> {
        let unit = &self.units[unit];
        let mut rng = Rng::new(unit.seed, &[3]);
        let raws = match unit.kind {
            Kind::Conversation | Kind::MailingList => self.converse(unit, &mut rng),
            _ => unit
                .turns
                .iter()
                .enumerate()
                .map(|(i, t)| self.automatic(unit, i, t.date, &mut rng))
                .collect(),
        };
        unit.turns
            .iter()
            .zip(raws)
            .enumerate()
            .map(|(i, (turn, raw))| Mail {
                kind: unit.kind,
                conversation: unit.number + if unit.linked() { 0 } else { i as u32 },
                folder: self.folders[turn.folder].clone(),
                flags: turn.flags.clone(),
                received_at: turn.date,
                raw,
            })
            .collect()
    }

    fn automatic(&self, unit: &Unit, turn: usize, date: i64, rng: &mut Rng) -> Vec<u8> {
        let owner = &self.owner;
        match unit.kind {
            Kind::Newsletter => bulk::newsletter(self.options.seed, unit.which, owner, date, rng),
            Kind::Receipt => bulk::receipt(owner, date, rng, self.options.max_attachment),
            Kind::Notification => bulk::notification(unit.which, unit.seed, turn, owner, date, rng),
            Kind::Invitation => {
                let what = match turn {
                    0 if unit.seed.is_multiple_of(4) => Invitation::Reply,
                    0 => Invitation::Request,
                    1 => Invitation::Update,
                    _ => Invitation::Cancel,
                };
                bulk::invitation(what, unit.seed, owner, unit.turns[0].date, date, rng)
            }
            Kind::Foreign => foreign::letter(owner, date, rng),
            Kind::Broken => {
                static SAMPLES: OnceLock<Vec<Broken>> = OnceLock::new();
                let samples = SAMPLES.get_or_init(|| {
                    let mut all = broken();
                    // Those that are broken by their size would take too much space, and Stalwart
                    // refuses to store a single byte.
                    all.retain(|b| (2..50_000).contains(&b.raw.len()));
                    all
                });
                samples[unit.which % samples.len()].raw.clone()
            }
            Kind::Junk | Kind::Conversation | Kind::MailingList => bulk::junk(owner, date, rng),
        }
    }

    fn converse(&self, unit: &Unit, rng: &mut Rng) -> Vec<Vec<u8>> {
        let seed = self.options.seed;
        let list = unit.kind == Kind::MailingList;
        let topic = if list {
            list_topic(unit.which)
        } else {
            conversation_topic(unit.which)
        };
        let mut story = Story::new(rng);
        // A few people write often, and many once.
        let mut people = vec![self.owner.clone()];
        while people.len() <= unit.others {
            let r = rng.fraction();
            let circle = if list {
                150.0
            } else {
                40.0 + self.options.messages as f64 / 60.0
            };
            let person = Person::contact(
                seed,
                1 + (r * r * circle) as usize + if list { 5000 } else { 0 },
            );
            if people.iter().all(|p| p.address != person.address) {
                people.push(person);
            }
        }
        let library = self.folders[LISTS + unit.which % LIST_COUNT]
            .trim_start_matches("Lists/")
            .to_owned();
        if list {
            story.set("library", library.clone());
        }
        let garden = list && unit.which / LIST_COUNT == topics::LIST.len() - 1;
        let list_address = if garden {
            "all@garden-group.example".to_owned()
        } else {
            format!("{library}-dev@lists.example")
        };
        let list_person = Person {
            name: if garden {
                "Garden group".into()
            } else {
                format!("{library} developers")
            },
            address: list_address.clone(),
            ..self.owner.clone()
        };
        let mut subject = story.tell(topic.subject, rng);
        if list {
            subject = format!("[{}] {subject}", if garden { "garden" } else { &library });
        }

        let mut sent: Vec<Sent> = Vec::with_capacity(unit.turns.len());
        let mut raws = Vec::with_capacity(unit.turns.len());
        // How the rest of the header and the text of a turn are chosen, for a second copy.
        let mut before = rng.clone();
        for (i, turn) in unit.turns.iter().enumerate() {
            if turn.copy_of.is_some() {
                // The same choices give the same Message-ID.
                *rng = before.clone();
            }
            before = rng.clone();
            let from = &people[turn.author];
            let parent = turn.parent.and_then(|p| sent.get(p));
            let line = unit.turns[..i]
                .iter()
                .filter(|t| t.copy_of.is_none())
                .count();
            let line = if turn.copy_of.is_some() {
                line - 1
            } else {
                line
            };

            // To whom
            let stranger = Person::contact(seed, 20_000 + rng.below(200));
            let (mut to, mut cc): (Vec<&Person>, Vec<&Person>) = (Vec::new(), Vec::new());
            if list {
                to.push(&list_person);
                if let Some(parent) = parent
                    && rng.chance(0.5)
                    && let Some(p) = people
                        .iter()
                        .find(|p| p.address == parent.from.address && p.address != from.address)
                {
                    to.insert(0, p);
                    cc.push(to.remove(1));
                }
            } else if turn.forward {
                to.push(&stranger);
            } else {
                // An answer goes to the author and to everybody else in copy.
                let main = parent
                    .map(|p| &p.from.address)
                    .filter(|&a| *a != from.address);
                for person in people.iter().filter(|p| p.address != from.address) {
                    if main.is_none_or(|a| *a == person.address) {
                        &mut to
                    } else {
                        &mut cc
                    }
                    .push(person);
                }
            }
            if to.is_empty() {
                // Notes to oneself.
                to.push(from);
            }

            // Text
            let text = match topic.turns.get(line) {
                _ if turn.forward => {
                    "{FYI, see below.|What do you think about this?|This might interest you.|Can you take care of this?}"
                }
                Some(text) => text,
                None => topics::SMALL_TALK[rng.below(topics::SMALL_TALK.len())],
            };
            let text = story.tell(text, rng);
            let named = if list || to.len() > 1 {
                "all"
            } else {
                &to[0].first
            };
            let greeting = match (from.formal, line) {
                _ if text.starts_with("Dear ") || from.client == Client::Phone && line > 0 => {
                    String::new()
                }
                (true, _) => format!("Dear {named},\n\n"),
                (false, 0) => format!(
                    "{} {named},\n\n",
                    rng.pick(&["Hi", "Hello", "Hey", "Good morning"])
                ),
                (false, _) if rng.chance(0.5) => format!("Hi {named},\n\n"),
                _ => String::new(),
            };

            // Files
            let mut attached = Vec::new();
            let mut images = Vec::new();
            let mut attach = |kind: &str, rng: &mut Rng| {
                let mut file =
                    files::make(kind, &story, rng, turn.date, self.options.max_attachment);
                if rng.chance(0.12) {
                    // Names in other languages, with the extension of the file.
                    let extension = file.name.rsplit('.').next().unwrap_or("bin").to_owned();
                    let name = rng.pick(&[
                        "Übersicht März",
                        "Résumé – été",
                        "протокол встречи",
                        "会議資料",
                        "תקציב",
                        "Ağustos çizelgesi, son hâli (düzeltilmiş) ve ekleri",
                    ]);
                    file.name = format!("{name}.{extension}");
                }
                let style = match from.client {
                    Client::Web | Client::Office => NameStyle::EncodedWord,
                    Client::Bird => NameStyle::Pieces,
                    Client::Phone => NameStyle::Raw,
                    Client::Laptop | Client::Terminal => NameStyle::Standard,
                };
                attached.push(file.part(style, "attachment"));
            };
            if line == 0 && !list && rng.chance(0.65) {
                topic
                    .files
                    .iter()
                    .take(rng.between(1, 3) as usize)
                    .for_each(|kind| attach(kind, rng));
            } else if text.starts_with("Attached is") || rng.chance(0.03) && !list {
                attach(
                    rng.pick(&["docx", "pdf", "xlsx", "zip", "vcf", "txt", "photo", "bin"]),
                    rng,
                );
            }
            if from.client != Client::Terminal && !list && rng.chance(0.05) {
                let (width, height) = (
                    rng.between(12, 60) as usize * 8,
                    rng.between(8, 40) as usize * 8,
                );
                let picture = files::File {
                    name: "image.png".into(),
                    media_type: "image/png",
                    data: files::png(rng, width, height),
                };
                let cid = format!("ii_{}", rng.token(12).to_lowercase());
                images.push((
                    cid.clone(),
                    picture
                        .part(NameStyle::Standard, "inline")
                        .with("Content-ID", &format!("<{cid}>"))
                        .with("X-Attachment-Id", &cid),
                ));
            }

            // Mailing list
            let through_list = list && (turn.author != 0 || turn.copy_of.is_some());
            let own_copy = turn.author == 0 && turn.copy_of.is_none();
            let mut extra = Vec::new();
            let mut footer = None;
            if through_list {
                let (local, domain) = list_address.split_once('@').unwrap_or_default();
                extra = vec![
                    ("Sender", format!("\"{local}\" <{local}-bounces@{domain}>")),
                    ("Errors-To", format!("{local}-bounces@{domain}")),
                    (
                        "List-Id",
                        format!(
                            "{} <{local}.{domain}>",
                            if garden {
                                "News of the garden group"
                            } else {
                                "Development discussion"
                            }
                        ),
                    ),
                    (
                        "List-Archive",
                        format!("<https://{domain}/pipermail/{local}/>"),
                    ),
                    ("List-Post", format!("<mailto:{list_address}>")),
                    (
                        "List-Help",
                        format!("<mailto:{local}-request@{domain}?subject=help>"),
                    ),
                    (
                        "List-Subscribe",
                        format!(
                            "<https://{domain}/listinfo/{local}>,\r\n <mailto:{local}-request@{domain}?subject=subscribe>"
                        ),
                    ),
                    (
                        "List-Unsubscribe",
                        format!(
                            "<https://{domain}/options/{local}>,\r\n <mailto:{local}-request@{domain}?subject=unsubscribe>"
                        ),
                    ),
                    ("Precedence", "list".into()),
                    ("X-BeenThere", list_address.clone()),
                ];
                footer = Some(format!(
                    "_______________________________________________\n{local} mailing list\n{list_address}\nhttps://{domain}/listinfo/{local}\n"
                ));
            }
            let letter = Letter {
                from,
                to: &to,
                cc: &cc,
                delivered_to: (!own_copy).then_some(self.owner.address.as_str()),
                subject: subject.clone(),
                date: turn.copy_of.map_or(turn.date, |i| unit.turns[i].date),
                text: format!("{greeting}{text}"),
                parent,
                forward: turn.forward,
                files: attached,
                images,
                extra,
                footer,
            };
            let written = clients::write(&letter, rng);
            raws.push(written.raw);
            sent.push(written.sent);
        }
        raws
    }
}

fn conversation_topic(which: usize) -> &'static Topic {
    topics::WORK
        .get(which)
        .unwrap_or_else(|| &topics::PRIVATE[(which - topics::WORK.len()) % topics::PRIVATE.len()])
}

fn list_topic(which: usize) -> &'static Topic {
    &topics::LIST[which / LIST_COUNT % topics::LIST.len()]
}
