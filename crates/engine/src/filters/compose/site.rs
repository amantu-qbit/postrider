//! What an account offers, and what a filter comes to there.

use super::super::shared::{Deed, Shared, name_of};
use pr_sieve::{Action, Capabilities};
use pr_store::StoredMailbox;
use pr_types::api::Account;
use pr_types::{MailboxKind, MailboxRole};
use std::collections::{HashMap, HashSet};

/// What has to be known about the account to write a script for it.
#[derive(Debug, Clone, Default)]
pub(in crate::filters) struct Site {
    pub caps: Capabilities,
    boxes: HashMap<String, Spot>,
    archive: Option<String>,
    trash: Option<String>,
    /// A message can be in several mailboxes.
    several: bool,
    /// Labels and other words can be stored with a message.
    keywords: bool,
    /// The addresses of this account, and none of the user's others: they are nothing that its server
    /// has to know.
    pub(super) own: Vec<String>,
    /// Parts that the server has refused although it should know them, by their digests, and why.
    pub refused: HashMap<String, String>,
    /// Filters that are kept there and not applied, because they do not exist here: nothing may
    /// happen that the user does not see.
    pub asleep: HashSet<String>,
    /// Folders and labels that are getting other names. Nothing goes there until they have them.
    pub moving: HashSet<String>,
}

#[derive(Debug, Clone, Copy)]
struct Spot {
    kind: MailboxKind,
    role: Option<MailboxRole>,
    synced: bool,
}

impl Site {
    pub fn new(caps: Capabilities, account: &Account, mailboxes: &[StoredMailbox]) -> Self {
        let (several, keywords) = (account.caps.multi_mailbox, account.caps.keywords);
        let name = |m: &StoredMailbox| name_of(&account.config.incoming, m);
        let with = |role| {
            let found = mailboxes.iter().find(|m| m.remote.role == Some(role));
            found.map(name)
        };
        let everything = with(MailboxRole::All).filter(|_| several);
        let usable = mailboxes.iter().filter(|m| m.remote.selectable);
        let spot = |m: &StoredMailbox| Spot {
            kind: m.remote.kind,
            role: m.remote.role,
            synced: m.synced,
        };
        let addresses = account.identities.iter().map(|i| &i.email);
        let mut own: Vec<String> = addresses
            .chain([&account.email])
            .map(|a| a.to_lowercase())
            .collect();
        own.sort();
        own.dedup();
        Self {
            caps,
            archive: everything.or(with(MailboxRole::Archive)),
            trash: with(MailboxRole::Trash),
            boxes: usable.map(|m| (name(m), spot(m))).collect(),
            several,
            keywords,
            own,
            refused: HashMap::new(),
            asleep: HashSet::new(),
            moving: HashSet::new(),
        }
    }

    /// Whether the server can tell us which messages it has forwarded.
    fn gives_receipts(&self) -> bool {
        self.keywords && self.caps.has("imap4flags") && self.caps.has("copy")
    }

    pub(super) fn is_synced(&self, name: &str) -> bool {
        self.boxes.get(name).is_some_and(|b| b.synced)
    }

    /// Whether one of the actions in a script is what this is about.
    pub fn is_done(&self, deed: &Deed, actions: &[&Action]) -> bool {
        let one = Shared {
            deeds: vec![deed.clone()],
            ..Shared::default()
        };
        let effects = Effects::of(&one, self);
        let flags = effects.flags.iter().cloned().map(Action::Flag);
        let forwards = effects.forwards.iter().cloned().map(Action::Redirect);
        let place = effects.goal.as_ref().map(Goal::action);
        let mut wanted = flags.chain(forwards).chain(place).peekable();
        effects.here.is_empty()
            && wanted.peek().is_some()
            && wanted.all(|w| actions.iter().any(|a| **a == w))
    }
}

/// Where a message goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Goal {
    /// Only if no filter names a place.
    Archive(String),
    Folder(String),
    Junk(String),
    Trash(String),
    Inbox,
}

impl Goal {
    pub fn is_weak(&self) -> bool {
        matches!(self, Self::Archive(_))
    }

    pub fn folder(&self) -> Option<&str> {
        match self {
            Self::Archive(name) | Self::Folder(name) | Self::Junk(name) | Self::Trash(name) => {
                Some(name)
            }
            Self::Inbox => None,
        }
    }

    pub fn action(&self) -> Action {
        match self {
            Self::Archive(name) | Self::Folder(name) | Self::Junk(name) => {
                Action::File(name.clone())
            }
            Self::Trash(name) => Action::Trash(name.clone()),
            Self::Inbox => Action::Keep,
        }
    }
}

/// What one filter does, in terms of the server.
#[derive(Debug, Default)]
pub(super) struct Effects {
    pub flags: Vec<String>,
    pub goal: Option<Goal>,
    pub forwards: Vec<String>,
    pub never_junk: bool,
    /// What only this computer can do, to go on after "The server cannot".
    pub here: Vec<&'static str>,
}

impl Effects {
    pub fn of(shared: &Shared, site: &Site) -> Self {
        let mut out = Self::default();
        for deed in &shared.deeds {
            match deed {
                Deed::Archive => out.archive(site),
                Deed::Read => out.flag("\\Seen"),
                Deed::Star => out.flag("\\Flagged"),
                Deed::Important if site.keywords => out.flag("$Important"),
                Deed::Important => out.here.push("mark mail as important"),
                Deed::Label(name) => out.put(name, site, false),
                Deed::Move(name) => out.put(name, site, true),
                Deed::Trash => match &site.trash {
                    Some(name) => out.go(Goal::Trash(name.clone())),
                    None => out
                        .here
                        .push("delete mail, because it has no folder for that"),
                },
                Deed::NeverJunk => {
                    out.never_junk = true;
                    out.here.push("bring mail back from Junk");
                }
                // They exist only in Postrider, and nobody misses them while it does not run.
                Deed::Tab(_) | Deed::Quiet => {}
                Deed::Forward(_) if !site.gives_receipts() => {
                    out.here.push("tell which mail it has forwarded");
                }
                Deed::Forward(to) => out.forwards.push(to.clone()),
            }
        }
        out
    }

    fn flag(&mut self, flag: &str) {
        if !self.flags.iter().any(|f| f == flag) {
            self.flags.push(flag.to_owned());
        }
    }

    fn archive(&mut self, site: &Site) {
        match &site.archive {
            Some(name) => self.go(Goal::Archive(name.clone())),
            None => self
                .here
                .push("archive mail before there is a folder for it"),
        }
    }

    fn go(&mut self, goal: Goal) {
        if self.goal.as_ref().is_none_or(Goal::is_weak) {
            self.goal = Some(goal);
        }
    }

    pub fn is_nothing(&self) -> bool {
        self.flags.is_empty() && self.goal.is_none() && self.forwards.is_empty()
    }

    /// Nothing of the filter stays here.
    pub fn is_whole(&self, shared: &Shared) -> bool {
        let wants_place = |d: &Deed| matches!(d, Deed::Archive | Deed::Trash | Deed::Move(_));
        self.here.is_empty()
            && !self.is_nothing()
            && self.forwards.len() == shared.forwards().count()
            && (self.goal.is_some() || !shared.deeds.iter().any(wants_place))
    }

    /// As in `rules::Boxes`.
    fn put(&mut self, name: &str, site: &Site, moving: bool) {
        let Some(spot) = site.boxes.get(name) else {
            return;
        };
        match (spot.role, spot.kind) {
            (Some(MailboxRole::Trash), _) => self.go(Goal::Trash(name.to_owned())),
            (Some(MailboxRole::Inbox), _) => self.go(Goal::Inbox),
            (Some(MailboxRole::Junk), _) => self.go(Goal::Junk(name.to_owned())),
            (_, MailboxKind::Label) if !site.several => {
                match name.strip_prefix("kw:").filter(|_| site.keywords) {
                    Some(_) if site.moving.contains(name) => {
                        self.here
                            .push("add a label that is just getting another name");
                    }
                    Some(keyword) => self.flag(keyword),
                    None => self.here.push("add this label"),
                }
                if moving {
                    self.archive(site);
                }
            }
            _ if moving => self.go(Goal::Folder(name.to_owned())),
            (_, MailboxKind::Folder) if !site.several => {}
            _ => self.here.push("add this label"),
        }
    }
}
