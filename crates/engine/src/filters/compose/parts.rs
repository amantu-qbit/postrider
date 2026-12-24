//! The single rules of a script: where mail goes, and what is forwarded.

use super::super::forwards::RECEIPT;
use super::super::translate::{all, any, not};
use super::site::{Goal, Site};
use super::{Draft, FORWARD, Piece};
use pr_sieve::{Action, AddressPart, Condition, Rule, Text};

/// Two filters could want the same message in different places, and in a script the wrong one would win.
pub(super) fn is_contested(there: &[&Piece]) -> bool {
    let with_goal = || there.iter().filter(|p| p.effects.goal.is_some());
    with_goal().enumerate().any(|(n, first)| {
        let goal = first.effects.goal.as_ref();
        let is_open = !first.entry.shared.stop && goal.is_some_and(|g| !g.is_weak());
        is_open
            && with_goal()
                .skip(n + 1)
                .any(|later| later.effects.goal.as_ref() != goal)
    })
}

/// Where messages go, so that the first filter wins although the last one does in a script.
pub(super) fn places(there: &[&Piece], draft: &mut Draft) {
    let archive = |p: &&&Piece| p.effects.goal.as_ref().is_some_and(Goal::is_weak);
    for piece in there.iter().filter(archive) {
        draft.part(
            piece,
            "place",
            piece.surely.clone(),
            piece.effects.goal.as_ref(),
        );
    }
    for (n, piece) in there.iter().enumerate().rev() {
        let goal = piece.effects.goal.as_ref();
        if goal.is_some_and(|g| !g.is_weak()) {
            draft.part(piece, "place", piece.surely.clone(), goal);
            continue;
        }
        let is_followed = there.iter().skip(n + 1).any(|p| p.effects.goal.is_some());
        if piece.entry.shared.stop && is_followed {
            // What the later ones have said does not count, but what the earlier ones and it itself have.
            draft.part(piece, "end", piece.surely.clone(), Some(&Goal::Inbox));
            let before: Vec<_> = there.iter().take(n + 1).filter(archive).collect();
            if let Some(first) = before.first() {
                let archived = any(before.iter().map(|p| p.surely.clone()));
                let both = all([piece.surely.clone(), archived]);
                draft.part(piece, "end-archive", both, first.effects.goal.as_ref());
            }
        }
    }
}

impl Draft {
    fn part(&mut self, piece: &Piece, what: &str, condition: Condition, goal: Option<&Goal>) {
        self.plan.rules.push(Rule {
            id: format!("{}/{what}", piece.entry.key),
            name: piece.entry.shared.name.clone(),
            condition,
            actions: goal.map(Goal::action).into_iter().collect(),
            stop: false,
            source: String::new(),
        });
        self.stored.push(false);
    }

    /// `leave`: messages that are not to be forwarded there.
    pub(super) fn forward(&mut self, piece: &Piece, leave: &Condition) {
        for (n, to) in piece.effects.forwards.iter().enumerate() {
            // Nobody wants their own message back.
            let from_there = from([to.clone()]);
            let condition = all([piece.surely.clone(), not(any([leave.clone(), from_there]))]);
            self.plan.rules.push(Rule {
                id: format!("{}/{FORWARD}{n}", piece.entry.key),
                name: piece.entry.shared.name.clone(),
                condition,
                actions: vec![Action::Flag(RECEIPT.into()), Action::Redirect(to.clone())],
                stop: false,
                source: String::new(),
            });
            self.stored.push(false);
        }
    }
}

fn from(addresses: impl IntoIterator<Item = String>) -> Condition {
    let one = |address| Condition::Address {
        fields: vec!["From".into(), "Sender".into()],
        part: AddressPart::All,
        text: Text::Is(address),
    };
    any(addresses.into_iter().map(one))
}

/// What is not to be forwarded, so that no message goes round and round. The same as in
/// `arrivals::letter`, but for the user's addresses in other accounts, which this server does not know.
pub(super) fn in_circles(site: &Site) -> Condition {
    let has = |field: &str, part: &str| Condition::header(&[field], Text::Part(part.into()));
    any([
        from(site.own.iter().cloned()),
        has("Postrider-Forwarded", "by a filter"),
        has("Auto-Submitted", "auto-forwarded"),
        has("Auto-Submitted", "auto-replied"),
        has("Content-Type", "multipart/report"),
    ])
}
