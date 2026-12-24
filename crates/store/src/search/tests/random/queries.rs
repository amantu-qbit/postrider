//! Making up queries.

use super::*;

pub(super) fn something(dice: &mut StdRng, deep: u32, mails: &BTreeMap<i64, Mail>) -> Expr {
    let phrase = |dice: &mut StdRng| {
        let mut text = pick(dice, WORDS).to_owned();
        if dice.random_bool(0.2) {
            text = format!("{text} {}", pick(dice, WORDS));
        }
        Phrase {
            text,
            prefix: false,
        }
    };
    let person = |dice: &mut StdRng| {
        let (name, email) = PEOPLE.choose(dice).unwrap();
        let (local, domain) = email.split_once('@').unwrap();
        match dice.random_range(0..7) {
            0 => "me".into(),
            1 => (*email).to_owned(),
            2 => format!("@{domain}"),
            3 => format!("{local}@"),
            4 => domain.to_owned(),
            5 => email.chars().take(dice.random_range(1..12)).collect(),
            _ => name
                .split(' ')
                .next()
                .filter(|n| !n.is_empty())
                .unwrap_or("nobody")
                .to_owned(),
        }
    };
    let n = dice.random_range(2..4);
    match dice.random_range(0..if deep == 0 { 40 } else { 60 }) {
        40..47 => Expr::All((0..n).map(|_| something(dice, deep - 1, mails)).collect()),
        47..54 => Expr::Any((0..n).map(|_| something(dice, deep - 1, mails)).collect()),
        54.. => Expr::Not(Box::new(something(dice, deep - 1, mails))),
        n => Expr::Is(match n {
            0..12 => Term::Anywhere(phrase(dice)),
            12..15 => Term::Subject(phrase(dice)),
            15..18 => Term::From(person(dice)),
            18..20 => Term::To(person(dice)),
            20 => Term::Cc(person(dice)),
            21 => Term::Bcc(person(dice)),
            22 => Term::DeliveredTo(person(dice)),
            23 => Term::List(pick(dice, &["foo", "dev.foo-bar.example", "bar", "dev.bar"]).into()),
            24 => Term::MessageId(mails.values().choose(dice).unwrap().mid.clone()),
            25 => Term::Filename(
                pick(dice, &["pdf", "report.pdf", "plan", "東京", "noname", "x"]).into(),
            ),
            26 => Term::HasAttachment,
            27..29 => Term::Mailbox(
                pick(
                    dice,
                    &[
                        "Work",
                        "work/special offers",
                        "ALPHA",
                        "Inbox",
                        "trash",
                        "nothing",
                    ],
                )
                .into(),
            ),
            29..32 => Term::Role(*MailboxRole::ALL.choose(dice).unwrap()),
            32 => Term::Everywhere,
            33 => Term::Unread(dice.random()),
            34 => [Term::Starred, Term::Important]
                .choose(dice)
                .unwrap()
                .clone(),
            35 => [Term::Snoozed, Term::Muted].choose(dice).unwrap().clone(),
            36 => Term::Larger(dice.random_range(0..4) * 1000),
            37 => Term::Smaller(dice.random_range(0..4) * 1000),
            38 => {
                let at = NOW - dice.random_range(0..12) * DAY / 2;
                if dice.random() {
                    Term::Since(at)
                } else {
                    Term::Before(at)
                }
            }
            _ => Term::Category(*Category::ALL.choose(dice).unwrap()),
        }),
    }
}

pub(super) fn negated_at_the_end(e: &Expr) -> bool {
    match e {
        Expr::Not(_) => true,
        Expr::All(list) | Expr::Any(list) => list.last().is_some_and(negated_at_the_end),
        Expr::Is(_) => false,
    }
}

/// The last word may go on.
pub(super) fn opened(e: Expr) -> Expr {
    let last = |mut list: Vec<Expr>| {
        let e = list.pop().map(opened);
        list.extend(e);
        list
    };
    match e {
        Expr::All(list) => Expr::All(last(list)),
        Expr::Any(list) => Expr::Any(last(list)),
        Expr::Is(Term::Anywhere(p)) => Expr::Is(Term::Anywhere(Phrase { prefix: true, ..p })),
        Expr::Is(Term::Subject(p)) => Expr::Is(Term::Subject(Phrase { prefix: true, ..p })),
        e => e,
    }
}
