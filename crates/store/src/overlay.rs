//! Truth overlaid with intent: what the user sees, computed from what the server said and what is
//! still queued. Pure functions; everything that changes either side ends up here.

use pr_types::Flags;
use std::collections::BTreeSet;

/// Flags of a message and the mailboxes it is in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct State {
    pub flags: Flags,
    pub at: BTreeSet<i64>,
}

/// How the mailboxes of an account behave.
#[derive(Clone, Copy)]
pub(crate) struct Shape<'a> {
    /// A message can be in several mailboxes at once.
    pub multi: bool,
    /// Whether being in this mailbox excludes being in another one of the same kind.
    pub is_folder: &'a dyn Fn(i64) -> bool,
    /// Whether this is where messages go that nobody wants: Trash or Junk.
    pub is_bin: &'a dyn Fn(i64) -> bool,
    /// Where the server has labels, but also folders that exclude each other: the one that holds
    /// everything that is not in another, which is Google's "All mail".
    pub rest: Option<i64>,
}

impl Shape<'_> {
    /// Name the folder that is implied by being in no other.
    pub fn complete(&self, at: &mut BTreeSet<i64>) {
        if let Some(rest) = self
            .rest
            .filter(|_| !at.is_empty() && !at.iter().any(|m| (self.is_folder)(*m)))
        {
            at.insert(rest);
        }
    }
}

/// A queued change to one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Op {
    /// Row id. Operations on a message take effect in this order.
    pub id: i64,
    pub intent: Intent,
    /// Being carried out right now.
    pub busy: bool,
    /// Pass in which it was first handed out, if it may have been carried out since.
    pub sent: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Intent {
    Flags {
        add: Flags,
        remove: Flags,
    },
    /// Mailboxes that a message can be in besides others.
    Labels {
        add: Vec<i64>,
        remove: Vec<i64>,
    },
    /// Into another folder. `from` is where the user saw it. If another program has moved it in the
    /// meantime, it is moved from there: the user's wish is about the message, not the place.
    Move {
        from: i64,
        to: i64,
    },
    /// Permanently, but only as long as it is still in this mailbox or has been thrown away
    /// elsewhere: whoever took it out of the trash wanted to keep it.
    Delete {
        from: i64,
    },
    /// Upload a message that exists only here.
    Append {
        to: i64,
    },
    /// This message is deleted when the upload of its successor has succeeded, by that operation.
    Replaced,
    /// Create this mailbox on the server. Concerns no message.
    Create {
        mailbox: i64,
    },
}

impl Intent {
    /// Number in the `kind` column.
    pub fn number(&self) -> i64 {
        match self {
            Self::Flags { .. } => 1,
            Self::Labels { .. } => 2,
            Self::Move { .. } => 3,
            Self::Delete { .. } => 4,
            Self::Append { .. } => 5,
            Self::Replaced => 6,
            Self::Create { .. } => 7,
        }
    }
}

/// Where a message is after a move out of `from` and into `to`.
///
/// On folder servers it leaves its folder, whichever that is, and keeps its keywords. Elsewhere it
/// leaves only `from`, unless it goes to a place that excludes all others, such as Google's trash.
/// From there it can get a label only by leaving: the trash as well as the spam folder, if somebody
/// has moved it from one to the other. In such a place already, it stays there with all its labels.
/// Whether it keeps them on the way out is up to the server, so we count on losing them. That makes
/// [`route`] put on again, after the move, what is to stay, which does no harm if it was kept.
pub(crate) fn relocate(at: &BTreeSet<i64>, from: i64, to: i64, shape: Shape<'_>) -> BTreeSet<i64> {
    let is_folder = shape.is_folder;
    if shape.multi && is_folder(to) && at.contains(&to) {
        return at.clone();
    }
    let from_bin =
        shape.rest.is_some() && at.iter().any(|m| is_folder(*m) && shape.rest != Some(*m));
    let leaves = |m: i64| match (shape.multi, is_folder(to) || from_bin) {
        (true, true) => true,
        (true, false) => m == from || shape.rest.is_some() && is_folder(m),
        (false, _) => is_folder(m),
    };
    let mut at = at
        .iter()
        .copied()
        .filter(|m| !leaves(*m))
        .chain([to])
        .collect();
    shape.complete(&mut at);
    at
}

/// Apply `ops`, oldest first. Also returns those that have nothing to do, because the server is
/// where they lead already. Dropping them does not change the result.
///
/// A message that does not exist, either not yet or because it is lost (see `rows.rs`), is
/// invisible until it is uploaded or found again. What is queued for it waits.
pub(crate) fn fold<'a>(
    truth: &State,
    mut exists: bool,
    ops: impl IntoIterator<Item = &'a Op>,
    shape: Shape<'_>,
) -> (State, Vec<i64>) {
    let mut s = truth.clone();
    let mut dead = Vec::new();
    for op in ops {
        let before = s.clone();
        let mut pointless = false;
        match &op.intent {
            Intent::Flags { add, remove } => {
                s.flags = (s.flags | *add) - *remove;
                pointless = exists && s == before;
            }
            Intent::Labels { add, remove } if exists => {
                s.at.retain(|m| !remove.contains(m));
                s.at.extend(add);
                shape.complete(&mut s.at);
                if s.at.is_empty() {
                    // Others have taken it out of everything else, and it has to be somewhere.
                    s.at.clone_from(&before.at);
                }
                pointless = s == before;
            }
            Intent::Move { from, to } if exists => {
                s.at = relocate(&s.at, *from, *to, shape);
                pointless = s == before;
            }
            Intent::Delete { from } if exists => {
                exists = !s.at.iter().any(|m| m == from || (shape.is_bin)(*m));
                pointless = exists;
            }
            Intent::Append { to } => {
                pointless = exists;
                if !exists {
                    s.at.insert(*to);
                }
                exists = true;
            }
            Intent::Replaced => exists = false,
            Intent::Labels { .. }
            | Intent::Move { .. }
            | Intent::Delete { .. }
            | Intent::Create { .. } => {}
        }
        // The outcome of an operation that is under way is still going to be reported.
        if pointless && !op.busy {
            dead.push(op.id);
        }
    }
    if !exists {
        s.at.clear();
    }
    (s, dead)
}

/// The shortest way from one state to another. This is how clicks that were not sent yet are
/// combined: whatever the user did in between, only the difference has to reach the server.
pub(crate) fn route(from: &State, to: &State, shape: Shape<'_>) -> Vec<Intent> {
    let is_folder = shape.is_folder;
    let mut out = Vec::new();
    let (add, remove) = (to.flags - from.flags, from.flags - to.flags);
    if !(add | remove).is_empty() {
        out.push(Intent::Flags { add, remove });
    }

    let entering = to
        .at
        .iter()
        .copied()
        .find(|m| is_folder(*m) && !from.at.contains(m));
    let leaving = from
        .at
        .iter()
        .copied()
        .find(|m| is_folder(*m) && !to.at.contains(m));
    let step = entering.map(|e| {
        let l = leaving.or_else(|| from.at.first().copied()).unwrap_or(e);
        // Out of the trash and into a label is one step.
        let label = to.at.difference(&from.at).copied().find(|m| !is_folder(*m));
        (l, label.filter(|_| shape.rest == Some(e)).unwrap_or(e))
    });
    let mut at = from.at.clone();
    let mut moved = None;
    if let Some((from, to)) = step {
        at = relocate(&at, from, to, shape);
        moved = Some(Intent::Move { from, to });
    }
    let add: Vec<i64> = to.at.difference(&at).copied().collect();
    let remove: Vec<i64> = at.difference(&to.at).copied().collect();
    let labels = (!add.is_empty() || !remove.is_empty()).then_some(Intent::Labels { add, remove });
    // On folder servers a move can cost us the address until the next sync, so it comes last. The
    // others may have to leave the trash before anything else is possible.
    if shape.multi {
        out.extend(moved.into_iter().chain(labels));
    } else {
        out.extend(labels.into_iter().chain(moved));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const INBOX: i64 = 1;
    const ARCHIVE: i64 = 2;
    const TRASH: i64 = 3;
    const SPAM: i64 = 4;
    const LABEL: i64 = 10;
    const IS_BIN: &dyn Fn(i64) -> bool = &|m| m == TRASH || m == SPAM;
    const FOLDERS: Shape<'_> = Shape {
        multi: false,
        is_folder: &|m| m < 10,
        is_bin: IS_BIN,
        rest: None,
    };
    /// Like Google over IMAP: three folders exclude each other, and everything else is a label.
    const GOOGLE: Shape<'_> = Shape {
        multi: true,
        is_folder: &|m| (ARCHIVE..=SPAM).contains(&m),
        is_bin: IS_BIN,
        rest: Some(ARCHIVE),
    };
    /// Like JMAP: everything is a label.
    const JMAP: Shape<'_> = Shape {
        multi: true,
        is_folder: &|_| false,
        is_bin: IS_BIN,
        rest: None,
    };

    fn op(id: i64, intent: Intent, sent: bool) -> Op {
        Op {
            id,
            intent,
            busy: false,
            sent: sent.then_some(1),
        }
    }
    fn mv(id: i64, from: i64, to: i64) -> Op {
        op(id, Intent::Move { from, to }, true)
    }
    fn state(at: &[i64]) -> State {
        State {
            flags: Flags::empty(),
            at: at.iter().copied().collect(),
        }
    }
    fn at(truth: &[i64], ops: &[Op], shape: Shape<'_>) -> (Vec<i64>, Vec<i64>) {
        let (s, dead) = fold(&state(truth), !truth.is_empty(), ops, shape);
        (s.at.into_iter().collect(), dead)
    }

    #[test]
    fn a_move_follows_the_message() {
        assert_eq!(
            at(&[INBOX], &[mv(1, INBOX, ARCHIVE)], FOLDERS),
            (vec![ARCHIVE], vec![])
        );
        assert_eq!(
            at(&[INBOX, LABEL], &[mv(1, INBOX, ARCHIVE)], FOLDERS),
            (vec![ARCHIVE, LABEL], vec![])
        );
        assert_eq!(
            at(&[4], &[mv(1, INBOX, ARCHIVE)], FOLDERS),
            (vec![ARCHIVE], vec![]),
            "moved elsewhere meanwhile"
        );
        let chain = [mv(1, INBOX, ARCHIVE), mv(2, ARCHIVE, TRASH)];
        assert_eq!(at(&[INBOX], &chain, FOLDERS), (vec![TRASH], vec![]));
        // The first step has turned out to be done; the second still applies.
        assert_eq!(at(&[ARCHIVE], &chain, FOLDERS), (vec![TRASH], vec![1]));
    }

    #[test]
    fn labels_stay_unless_the_target_excludes_them() {
        assert_eq!(
            at(&[INBOX, LABEL], &[mv(1, INBOX, 11)], JMAP),
            (vec![LABEL, 11], vec![])
        );
        assert_eq!(
            at(&[INBOX, ARCHIVE, LABEL], &[mv(1, INBOX, TRASH)], GOOGLE),
            (vec![TRASH], vec![])
        );
        assert_eq!(
            at(&[TRASH], &[mv(1, TRASH, INBOX)], GOOGLE),
            (vec![INBOX, ARCHIVE], vec![])
        );
        assert_eq!(
            at(&[SPAM], &[mv(1, TRASH, INBOX)], GOOGLE),
            (vec![INBOX, ARCHIVE], vec![]),
            "moved meanwhile"
        );
        let archive = [mv(1, TRASH, ARCHIVE)];
        assert_eq!(at(&[TRASH], &archive, GOOGLE), (vec![ARCHIVE], vec![]));
        assert_eq!(
            at(&[ARCHIVE, LABEL], &archive, GOOGLE),
            (vec![ARCHIVE, LABEL], vec![1]),
            "somebody was faster"
        );
    }

    #[test]
    fn a_message_is_always_somewhere() {
        let remove = |l: i64| {
            [op(
                1,
                Intent::Labels {
                    add: vec![],
                    remove: vec![l],
                },
                false,
            )]
        };
        assert_eq!(
            at(&[INBOX, LABEL], &remove(LABEL), JMAP),
            (vec![INBOX], vec![])
        );
        assert_eq!(
            at(&[LABEL], &remove(LABEL), JMAP),
            (vec![LABEL], vec![1]),
            "taken out of the inbox elsewhere"
        );
        assert_eq!(
            at(&[ARCHIVE, LABEL], &remove(LABEL), GOOGLE),
            (vec![ARCHIVE], vec![])
        );
    }

    #[test]
    fn a_label_takes_a_message_out_of_the_trash_in_one_step() {
        let to = state(&[INBOX, LABEL, ARCHIVE]);
        let steps = vec![
            Intent::Move {
                from: TRASH,
                to: INBOX,
            },
            Intent::Labels {
                add: vec![LABEL],
                remove: vec![],
            },
        ];
        assert_eq!(route(&state(&[TRASH]), &to, GOOGLE), steps);
        // Nothing is moved if it was not in the trash after all.
        let label = vec![Intent::Labels {
            add: vec![LABEL],
            remove: vec![],
        }];
        assert_eq!(route(&state(&[INBOX, ARCHIVE]), &to, GOOGLE), label);
    }

    /// The label was put on while the message was in the spam folder. That alone does not count.
    #[test]
    fn labels_are_put_on_again_after_the_way_out_of_the_spam_folder() {
        let to = state(&[INBOX, LABEL, ARCHIVE]);
        let steps = vec![
            Intent::Move {
                from: SPAM,
                to: INBOX,
            },
            Intent::Labels {
                add: vec![LABEL],
                remove: vec![],
            },
        ];
        assert_eq!(route(&state(&[SPAM, LABEL]), &to, GOOGLE), steps);
        let before = [
            op(
                1,
                Intent::Labels {
                    add: vec![LABEL],
                    remove: vec![],
                },
                false,
            ),
            mv(2, SPAM, INBOX),
        ];
        assert_eq!(
            at(&[SPAM], &before, GOOGLE).0,
            vec![INBOX, ARCHIVE],
            "the order matters"
        );
    }

    #[test]
    fn a_message_without_address_stays_invisible_and_keeps_what_is_queued() {
        for intent in [
            Intent::Move {
                from: INBOX,
                to: ARCHIVE,
            },
            Intent::Labels {
                add: vec![LABEL],
                remove: vec![INBOX],
            },
            Intent::Delete { from: TRASH },
            Intent::Flags {
                add: Flags::empty(),
                remove: Flags::SEEN,
            },
        ] {
            assert_eq!(
                at(&[], &[op(1, intent.clone(), false)], FOLDERS),
                (vec![], vec![])
            );
            // Labels that exist only here stay with it, but do not make it visible.
            let (s, dead) = fold(&state(&[LABEL]), false, &[op(1, intent, false)], FOLDERS);
            assert_eq!((s.at.len(), dead.len()), (0, 0));
        }
    }

    #[test]
    fn a_message_rescued_from_the_trash_is_not_deleted() {
        let delete = [op(1, Intent::Delete { from: TRASH }, false)];
        assert_eq!(at(&[TRASH], &delete, FOLDERS), (vec![], vec![]));
        assert_eq!(at(&[INBOX], &delete, FOLDERS), (vec![INBOX], vec![1]));
        // The user had not even told the server that it was to go into the trash.
        let delete = [op(1, Intent::Delete { from: INBOX }, false)];
        assert_eq!(
            at(&[TRASH], &delete, FOLDERS),
            (vec![], vec![]),
            "somebody else has thrown it away, too"
        );
    }

    #[test]
    fn an_upload_that_arrived_is_done() {
        let up = [op(1, Intent::Append { to: ARCHIVE }, true)];
        assert_eq!(at(&[], &up, FOLDERS), (vec![ARCHIVE], vec![]));
        assert_eq!(at(&[ARCHIVE], &up, FOLDERS), (vec![ARCHIVE], vec![1]));
        assert_eq!(
            at(&[INBOX], &up, FOLDERS),
            (vec![INBOX], vec![1]),
            "and moved on since"
        );
    }

    struct Dice(u64);
    impl Dice {
        fn next(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % n
        }
        fn intent(&mut self) -> Intent {
            let (a, b) = (1 + self.next(4) as i64, 1 + self.next(4) as i64);
            let l = LABEL + self.next(2) as i64;
            match self.next(6) {
                0 => Intent::Labels {
                    add: vec![l],
                    remove: vec![],
                },
                1 => Intent::Labels {
                    add: vec![],
                    remove: vec![l],
                },
                2 => Intent::Flags {
                    add: Flags::SEEN,
                    remove: Flags::FLAGGED,
                },
                3 => Intent::Flags {
                    add: Flags::FLAGGED,
                    remove: Flags::empty(),
                },
                4 => Intent::Delete { from: a },
                _ => Intent::Move { from: a, to: b },
            }
        }
        /// A state the servers of this shape can produce.
        fn state(&mut self, shape: Shape<'_>) -> State {
            let mut s = State::default();
            for f in [Flags::SEEN, Flags::FLAGGED] {
                s.flags.set(f, self.next(2) == 0);
            }
            for l in [LABEL, LABEL + 1] {
                if self.next(2) == 0 {
                    s.at.insert(l);
                }
            }
            s = State {
                at: relocate(&s.at, 0, 1 + self.next(4) as i64, shape),
                ..s
            };
            s
        }
    }

    /// The property that makes it safe to delete pointless operations at any time.
    #[test]
    fn dropping_dead_operations_changes_nothing() {
        let mut dice = Dice(1);
        for shape in [FOLDERS, GOOGLE, JMAP] {
            for _ in 0..20_000 {
                let truth = if dice.next(10) == 0 {
                    State::default()
                } else {
                    dice.state(shape)
                };
                let ops: Vec<Op> = (0..dice.next(5))
                    .map(|i| op(i as i64 + 1, dice.intent(), i == 0))
                    .collect();
                let exists = !truth.at.is_empty();
                let (full, dead) = fold(&truth, exists, &ops, shape);
                let rest: Vec<Op> = ops
                    .iter()
                    .filter(|o| !dead.contains(&o.id))
                    .cloned()
                    .collect();
                let (again, more) = fold(&truth, exists, &rest, shape);
                assert_eq!(full, again, "{truth:?} {ops:?}");
                assert!(more.is_empty(), "{truth:?} {ops:?}");
            }
        }
    }

    #[test]
    fn a_route_leads_where_the_clicks_led() {
        let mut dice = Dice(2);
        for shape in [FOLDERS, GOOGLE, JMAP] {
            for _ in 0..20_000 {
                let from = dice.state(shape);
                let clicks: Vec<Op> = (0..dice.next(6))
                    .map(|i| op(i as i64, dice.intent(), false))
                    .filter(|o| !matches!(o.intent, Intent::Delete { .. }))
                    .collect();
                let (to, _) = fold(&from, true, &clicks, shape);
                if to.at.is_empty() {
                    continue;
                }
                let route = route(&from, &to, shape);
                assert!(route.len() <= 3);
                let ops: Vec<Op> = route
                    .into_iter()
                    .enumerate()
                    .map(|(i, r)| op(i as i64, r, false))
                    .collect();
                let (end, dead) = fold(&from, true, &ops, shape);
                assert_eq!(end, to, "{from:?} {clicks:?} {ops:?}");
                assert!(dead.is_empty(), "{from:?} {ops:?}");
                assert!(from != to || ops.is_empty());
            }
        }
    }
}
