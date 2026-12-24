//! What the filters want for one message, put together.
//!
//! Filters are applied in the user's order, and the first one that decides something has decided it:
//! where a message goes and in which tab it is. Only archiving gives way to a later filter, because
//! "not in the inbox" does not say where instead. Flags and labels add up.

use pr_types::api::{Action, Mailbox, Rule, RuleAction};
use pr_types::{AccountId, Category, MailboxId, MailboxKind, MailboxRole, RuleId};
use std::collections::HashMap;

/// The mailboxes of an account, as far as filters have to know them.
pub(crate) struct Boxes {
    /// A message can be in several of them.
    several: bool,
    all: HashMap<MailboxId, (MailboxKind, Option<MailboxRole>)>,
}

impl Boxes {
    pub fn new(all: &[Mailbox], account: AccountId, several: bool) -> Self {
        let own = all
            .iter()
            .filter(|m| m.account_id == account && m.selectable);
        Self {
            several,
            all: own.map(|m| (m.id, (m.kind, m.role))).collect(),
        }
    }

    /// Nothing is put into these any more, as if they did not exist.
    pub fn leave_out(&mut self, ids: &[MailboxId]) {
        self.all.retain(|id, _| !ids.contains(id));
    }

    /// What adding this label or moving there comes to. `None` if the account does not have it: a
    /// filter for all accounts can name mailboxes of each, and any mailbox can have been deleted.
    fn target(&self, id: MailboxId, moving: bool) -> Option<Target> {
        let (kind, role) = *self.all.get(&id)?;
        Some(match (role, moving) {
            (Some(MailboxRole::Trash), _) => Target::Place(Place::Trash),
            (Some(MailboxRole::Inbox), _) => Target::Place(Place::Inbox),
            (Some(MailboxRole::Junk), _) => Target::Place(Place::Junk(id)),
            // A label is no place: "move" then means the label instead of the inbox.
            (_, true) if kind == MailboxKind::Label && !self.several => Target::LabelInstead,
            (_, true) => Target::Place(Place::Mailbox(id)),
            (_, false) if kind == MailboxKind::Folder && !self.several => return None,
            (_, false) => Target::Label,
        })
    }
}

enum Target {
    Label,
    LabelInstead,
    Place(Place),
}

/// Where a message goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Place {
    /// Nobody has said anything about it.
    #[default]
    Unsaid,
    Archive,
    /// It is to stay there, whatever later filters want.
    Inbox,
    Mailbox(MailboxId),
    Junk(MailboxId),
    Trash,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Wish {
    /// It is no junk, whatever the server thinks.
    pub not_junk: bool,
    pub read: bool,
    pub star: bool,
    pub important: bool,
    pub labels: Vec<MailboxId>,
    pub tab: Option<Category>,
    pub place: Place,
    /// Nobody needs to be told.
    pub quiet: bool,
    /// Where to send a copy, each address once, with the first filter that wants it.
    pub forward: Vec<(RuleId, String)>,
}

impl Wish {
    /// Another filter means this message, too.
    pub fn add(&mut self, rule: &Rule, boxes: &Boxes) {
        for action in &rule.actions {
            match action {
                RuleAction::Archive => self.archive(),
                RuleAction::MarkRead => self.read = true,
                RuleAction::Star => self.star = true,
                RuleAction::Important => self.important = true,
                RuleAction::AddLabel { mailbox_id } => self.put(*mailbox_id, boxes, false),
                RuleAction::Move { mailbox_id } => self.put(*mailbox_id, boxes, true),
                RuleAction::Trash => self.go(Place::Trash),
                RuleAction::NeverJunk => self.not_junk = true,
                RuleAction::SetCategory { category } => {
                    self.tab.get_or_insert(*category);
                }
                RuleAction::Forward { to } => {
                    if !self.forward.iter().any(|(_, t)| t.eq_ignore_ascii_case(to)) {
                        self.forward.push((rule.id, to.clone()));
                    }
                }
                RuleAction::Quiet => self.quiet = true,
            }
        }
    }

    fn put(&mut self, id: MailboxId, boxes: &Boxes, moving: bool) {
        match boxes.target(id, moving) {
            None => {}
            Some(Target::Label) => self.label(id),
            Some(Target::LabelInstead) => {
                self.label(id);
                self.archive();
            }
            // Where a message can be in several mailboxes, two filters can both have their way.
            Some(Target::Place(Place::Mailbox(id))) if boxes.several && self.is_filed() => {
                self.label(id)
            }
            Some(Target::Place(place)) => self.go(place),
        }
    }

    fn label(&mut self, id: MailboxId) {
        if !self.labels.contains(&id) && self.place != Place::Mailbox(id) {
            self.labels.push(id);
        }
    }

    fn is_filed(&self) -> bool {
        matches!(self.place, Place::Mailbox(_))
    }

    fn archive(&mut self) {
        if self.place == Place::Unsaid {
            self.place = Place::Archive;
        }
    }

    fn go(&mut self, place: Place) {
        // "Never to Junk" was said first.
        let refused = self.not_junk && matches!(place, Place::Junk(_));
        if matches!(self.place, Place::Unsaid | Place::Archive) && !refused {
            self.place = place;
            self.labels.retain(|id| place != Place::Mailbox(*id));
        }
    }

    /// Whether it is in the inbox afterwards, if it was there before.
    pub fn stays(&self) -> bool {
        matches!(self.place, Place::Unsaid | Place::Inbox)
    }

    /// Whether it is thrown away.
    pub fn discards(&self) -> bool {
        matches!(self.place, Place::Junk(_) | Place::Trash)
    }

    /// For the store, which carries them out one after the other. The place comes last, because a
    /// label would take something out of the bin again.
    pub fn actions(&self) -> Vec<Action> {
        let mut out = Vec::new();
        out.extend(self.read.then_some(Action::MarkRead));
        out.extend(self.star.then_some(Action::Star));
        out.extend(self.important.then_some(Action::Important));
        if !self.discards() {
            out.extend(
                self.labels
                    .iter()
                    .map(|id| Action::AddLabel { mailbox_id: *id }),
            );
            out.extend(self.tab.map(|category| Action::SetCategory {
                category,
                always: false,
            }));
        }
        match self.place {
            // New mail is in the inbox already, and older mail is not brought back.
            Place::Unsaid | Place::Inbox => {}
            Place::Archive => out.push(Action::Archive),
            Place::Mailbox(mailbox_id) => out.push(Action::Move { mailbox_id }),
            Place::Junk(_) => out.push(Action::Junk),
            Place::Trash => out.push(Action::Trash),
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INBOX: MailboxId = MailboxId(1);
    const WORK: MailboxId = MailboxId(2);
    const HOME: MailboxId = MailboxId(3);
    const TRASH: MailboxId = MailboxId(4);
    const JUNK: MailboxId = MailboxId(5);
    const URGENT: MailboxId = MailboxId(6);
    const ELSEWHERE: MailboxId = MailboxId(7);

    fn boxes(several: bool) -> Boxes {
        let mailbox = |id, kind, role| (id, (kind, role));
        let plain = if several {
            MailboxKind::Label
        } else {
            MailboxKind::Folder
        };
        let all = [
            mailbox(INBOX, plain, Some(MailboxRole::Inbox)),
            mailbox(WORK, plain, None),
            mailbox(HOME, plain, None),
            mailbox(TRASH, plain, Some(MailboxRole::Trash)),
            mailbox(JUNK, plain, Some(MailboxRole::Junk)),
            // A keyword, which exists on servers with folders as well.
            mailbox(URGENT, MailboxKind::Label, None),
        ];
        Boxes {
            several,
            all: all.into_iter().collect(),
        }
    }

    fn wish(several: bool, filters: &[&[RuleAction]]) -> Wish {
        let mut w = Wish::default();
        for (n, actions) in filters.iter().enumerate() {
            w.add(
                &super::super::tests::rule(n as i64 + 1, "x", actions),
                &boxes(several),
            );
        }
        w
    }

    fn to(mailbox_id: MailboxId) -> RuleAction {
        RuleAction::Move { mailbox_id }
    }
    fn label(mailbox_id: MailboxId) -> RuleAction {
        RuleAction::AddLabel { mailbox_id }
    }

    #[test]
    fn the_first_filter_that_names_a_place_has_decided() {
        fn places(several: bool, filters: &[&[RuleAction]]) -> Vec<Action> {
            wish(several, filters).actions()
        }
        for several in [false, true] {
            assert_eq!(
                places(several, &[&[to(WORK)], &[RuleAction::Trash]]),
                [Action::Move { mailbox_id: WORK }]
            );
            assert_eq!(
                places(several, &[&[RuleAction::Trash], &[to(WORK)]]),
                [Action::Trash]
            );
            assert_eq!(
                places(several, &[&[to(JUNK)], &[to(WORK), RuleAction::Archive]]),
                [Action::Junk]
            );
            // "Keep it in the inbox" is a decision, too.
            assert_eq!(
                places(
                    several,
                    &[&[to(INBOX)], &[RuleAction::Archive], &[to(WORK)]]
                ),
                []
            );
            assert_eq!(places(several, &[&[to(TRASH)]]), [Action::Trash]);
            assert_eq!(
                places(
                    several,
                    &[&[RuleAction::NeverJunk], &[to(JUNK)], &[to(WORK)]]
                ),
                [Action::Move { mailbox_id: WORK }]
            );
        }
    }

    #[test]
    fn archiving_gives_way_to_a_place_in_any_order() {
        for filters in [
            &[&[RuleAction::Archive][..], &[to(WORK)]][..],
            &[&[to(WORK)], &[RuleAction::Archive]],
        ] {
            assert_eq!(
                wish(false, filters).actions(),
                [Action::Move { mailbox_id: WORK }]
            );
        }
        assert_eq!(
            wish(false, &[&[RuleAction::Archive, RuleAction::Trash]]).actions(),
            [Action::Trash]
        );
        assert_eq!(
            wish(false, &[&[RuleAction::Archive]]).actions(),
            [Action::Archive]
        );
    }

    #[test]
    fn a_second_place_is_a_label_where_there_can_be_several() {
        let filters: &[&[RuleAction]] = &[&[to(WORK)], &[to(HOME)], &[to(HOME)], &[to(WORK)]];
        let all = [
            Action::AddLabel { mailbox_id: HOME },
            Action::Move { mailbox_id: WORK },
        ];
        assert_eq!(wish(true, filters).actions(), all);
        assert_eq!(
            wish(false, filters).actions(),
            [Action::Move { mailbox_id: WORK }]
        );
        // The same one twice is one.
        assert_eq!(
            wish(true, &[&[label(WORK)], &[to(WORK)]]).actions(),
            [Action::Move { mailbox_id: WORK }]
        );
        assert_eq!(
            wish(true, &[&[to(WORK)], &[label(WORK)]]).actions(),
            [Action::Move { mailbox_id: WORK }]
        );
    }

    #[test]
    fn a_keyword_is_no_place_where_mail_is_in_folders() {
        let done = [Action::AddLabel { mailbox_id: URGENT }, Action::Archive];
        assert_eq!(wish(false, &[&[to(URGENT)]]).actions(), done);
        let done = [
            Action::AddLabel { mailbox_id: URGENT },
            Action::Move { mailbox_id: WORK },
        ];
        assert_eq!(wish(false, &[&[to(URGENT)], &[to(WORK)]]).actions(), done);
        // There, a folder cannot be added to another.
        assert_eq!(wish(false, &[&[label(WORK)]]).actions(), []);
        assert_eq!(
            wish(true, &[&[label(WORK)]]).actions(),
            [Action::AddLabel { mailbox_id: WORK }]
        );
    }

    #[test]
    fn mailboxes_of_other_accounts_are_left_out_and_the_rest_is_done() {
        let filter: &[RuleAction] = &[to(ELSEWHERE), label(ELSEWHERE), RuleAction::Star, to(WORK)];
        assert_eq!(
            wish(false, &[filter]).actions(),
            [Action::Star, Action::Move { mailbox_id: WORK }]
        );
    }

    #[test]
    fn flags_add_up_the_first_tab_counts_and_the_place_comes_last() {
        let social = RuleAction::SetCategory {
            category: Category::Social,
        };
        let updates = RuleAction::SetCategory {
            category: Category::Updates,
        };
        let filters: &[&[RuleAction]] = &[
            &[RuleAction::Archive, social],
            &[updates, RuleAction::MarkRead, label(URGENT)],
            &[RuleAction::Important],
        ];
        assert_eq!(
            wish(false, filters).actions(),
            [
                Action::MarkRead,
                Action::Important,
                Action::AddLabel { mailbox_id: URGENT },
                Action::SetCategory {
                    category: Category::Social,
                    always: false
                },
                Action::Archive,
            ]
        );
    }

    #[test]
    fn a_label_does_not_take_a_message_out_of_the_bin() {
        assert_eq!(
            wish(
                true,
                &[&[label(WORK), RuleAction::Star], &[RuleAction::Trash]]
            )
            .actions(),
            [Action::Star, Action::Trash]
        );
    }

    #[test]
    fn a_copy_goes_to_each_address_once() {
        let forward = |to: &str| RuleAction::Forward { to: to.into() };
        let w = wish(
            false,
            &[
                &[forward("a@x.test"), forward("b@x.test")],
                &[forward("A@x.test"), RuleAction::Quiet],
            ],
        );
        assert_eq!(
            w.forward,
            [
                (RuleId(1), "a@x.test".to_owned()),
                (RuleId(1), "b@x.test".into())
            ]
        );
        assert!(w.quiet && w.stays() && w.actions().is_empty());
    }
}
