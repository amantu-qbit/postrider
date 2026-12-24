//! Everybody does something all the time, the line is bad, and some servers have something in them that
//! ends the connection whenever it is touched.

use super::trouble::Counter;
use super::{BOTH, last_month, letter, run};
use crate::testing::server::{Call, FakeServer, Fault, Poison, Style};
use crate::testing::{Bench, INBOX};
use pr_types::api::{Action, Target, View};
use pr_types::*;
use std::time::Duration;

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        // SplitMix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn pick<'a, T>(&mut self, all: &'a [T]) -> Option<&'a T> {
        if all.is_empty() {
            None
        } else {
            all.get(self.below(all.len()))
        }
    }
}

/// What is wrong with the server of this seed for good, if anything. Never with something that all the
/// rest depends on.
fn sore(dice: &mut Dice, style: Style, server: &FakeServer) -> Option<Poison> {
    use ErrorKind::*;
    let id = server.message_id(dice.pick(&server.subjects("INBOX"))?);
    let mut all = vec![Poison::Change(id.clone()), Poison::Text(id)];
    if style == Style::Folders {
        let place = SORE.to_owned();
        all.extend([
            Poison::Mailbox(place.clone()),
            Poison::Status(place),
            Poison::Older("INBOX".into()),
        ]);
    }
    let what = dice.pick(&all).cloned()?;
    // A change that comes too soon is never refused, only later.
    let kinds: &[ErrorKind] = match what {
        Poison::Change(_) => &[Network, Network, Timeout, Internal, Auth],
        _ => &[Network, Network, Timeout, Internal, Auth, RateLimited],
    };
    server.poison(what.clone(), *dice.pick(kinds)?);
    Some(what)
}
/// The mailbox that some servers cannot read.
const SORE: &str = "Work";

/// Everybody does something all the time, and the line is bad. When it is quiet again, both sides
/// have to have the same, except for what the server cannot do.
async fn wild(style: Style, seed: u64, steps: usize) {
    let mut dice = Dice(seed);
    let server = FakeServer::new(style).with(|o| {
        o.page = 5 + (seed % 20) as usize;
        o.poll = Duration::from_secs(4);
        o.silent_moves = seed.is_multiple_of(3);
        o.push = !seed.is_multiple_of(5);
        o.piecemeal = seed.is_multiple_of(7);
    });
    for i in 0..dice.below(60) {
        server.deliver_at("INBOX", letter(format!("old {i}")), last_month(i as i64));
    }
    let sore = if dice.below(2) == 0 {
        sore(&mut dice, style, &server)
    } else {
        None
    };
    let unreadable = match &sore {
        Some(Poison::Mailbox(m) | Poison::Status(m) | Poison::Older(m)) => Some(m.clone()),
        _ => None,
    };
    let mut b = Bench::idle(server).await;
    b.session.begin().await.unwrap();
    let mut undo = Vec::new();
    let mut log = Vec::new();
    for step in 0..steps {
        let boxes = b.server.mailboxes();
        let place = dice.pick(&boxes).cloned().unwrap();
        let there = b.server.messages(&place);
        let message = dice.pick(&there).map(|m| m.id);
        let what = dice.below(24);
        log.push(format!("{step}: {what} {place} {message:?}"));
        match what {
            // The server and other devices.
            0..=2 => drop(b.server.deliver(&place, letter(step))),
            3 => {
                if let Some(id) = message {
                    let all = [Flags::SEEN, Flags::FLAGGED];
                    let f = all[dice.below(2)];
                    let (add, remove) = if dice.below(2) == 0 {
                        (f, Flags::empty())
                    } else {
                        (Flags::empty(), f)
                    };
                    b.server.flag(id, add, remove);
                }
            }
            4 | 5 => {
                if let (Some(id), Some(to)) = (message, dice.pick(&boxes)) {
                    b.server.move_to(id, to);
                }
            }
            6 => {
                if let Some(id) = message {
                    b.server.delete(id);
                }
            }
            7 if style == Style::Folders => b.server.renumber(&place),
            8 if boxes.len() < 10 => b.server.create(&format!("Box {step}")),
            9 if place.starts_with("Box") => b.server.drop_mailbox(&place),
            // The line.
            10 => {
                b.server.offline(true);
                tokio::time::sleep(Duration::from_millis(dice.below(30) as u64)).await;
            }
            11 | 12 => b.server.offline(false),
            13 | 14 => {
                use ErrorKind::*;
                let calls = [
                    Call::Apply,
                    Call::Sync,
                    Call::Rest,
                    Call::Changed,
                    Call::Fetch,
                    Call::Backfill,
                    Call::List,
                    Call::Watch,
                ];
                let call = *dice.pick(&calls).unwrap();
                // It may also turn out that nobody can listen here.
                let last = if call == Call::Watch {
                    Unsupported
                } else {
                    Internal
                };
                let kind = *dice
                    .pick(&[Network, RateLimited, StateExpired, last])
                    .unwrap();
                b.server.fault(
                    call,
                    if dice.below(2) == 0 {
                        Fault::Before(kind)
                    } else {
                        Fault::After(kind)
                    },
                );
            }
            15 if dice.below(4) == 0 => b.restart().await,
            16 => b.account().wake(),
            17 => {
                if let Some(id) = undo.pop() {
                    // It may be too late for it.
                    if let Ok(changes) = b.session.store.undo(id).await {
                        b.session.tell(changes);
                        b.account().operations_queued();
                    }
                }
            }
            // The user.
            _ => {
                let views = [
                    View::All { account_id: None },
                    INBOX,
                    b.role(MailboxRole::Trash),
                    b.role(MailboxRole::Junk),
                    b.role(MailboxRole::Archive),
                ];
                let view = dice.pick(&views).cloned().unwrap();
                let rows = b.list(view.clone()).await;
                let Some(row) = dice.pick(&rows) else {
                    continue;
                };
                let mailboxes = b.session.store.mailboxes().await.unwrap();
                let to = dice.pick(&mailboxes).unwrap().id;
                let actions = [
                    Action::MarkRead,
                    Action::MarkUnread,
                    Action::Star,
                    Action::Unstar,
                    Action::Archive,
                    Action::Trash,
                    Action::MoveToInbox,
                    Action::Junk,
                    Action::NotJunk,
                    Action::Move { mailbox_id: to },
                    Action::AddLabel { mailbox_id: to },
                    Action::RemoveLabel { mailbox_id: to },
                    Action::DeleteForever,
                ];
                let action = dice.pick(&actions).cloned().unwrap();
                log.push(format!("   {action:?} on {:?} in {view:?}", row.subject));
                let target = Target::Threads {
                    ids: vec![row.id],
                    view: Some(view),
                };
                // Not everything can be done everywhere, and the row may be gone by now.
                if let Ok(done) = b.session.store.act(target, action).await {
                    undo.extend(done.undo);
                    b.session.tell(done.changes);
                    b.account().operations_queued();
                }
            }
        }
        if dice.below(3) == 0 {
            tokio::time::sleep(Duration::from_millis(dice.below(20) as u64)).await;
        }
    }
    let last = log.split_off(log.len().saturating_sub(60)).join("\n");
    println!("{style:?}, seed {seed}, {sore:?}\n{last}");
    b.server.calm();
    b.account().wake();
    if sore.is_some() {
        // Everything else gets through, and nobody signs in all the time.
        let signed_in = Counter::start(&b);
        b.unreadable = unreadable.into_iter().collect();
        b.settled().await;
        signed_in.check(&b);
        b.server.heal();
        b.unreadable.clear();
        b.account().wake();
    }
    b.settled().await;
}

#[test]
fn both_sides_agree_after_any_chaos() {
    let seeds: u64 = std::env::var("SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(12);
    let from: u64 = std::env::var("SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    run(async {
        for seed in from..from + seeds {
            let style = BOTH[seed as usize % 2];
            wild(style, seed, 80).await;
        }
    });
}
