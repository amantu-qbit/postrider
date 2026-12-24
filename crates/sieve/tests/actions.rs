//! What rules do together, on servers that know everything and on some that do not.
//!
//! Random rules put random messages somewhere. Where they end up, and with which flags, is
//! compared with an evaluation that takes the rules one after the other.

mod common;

use common::{Dice, SERVERS, client, mail, number, places, rule, weaker};
use pr_sieve::{Action, Condition, Installed, Rule, SieveClient};
use pr_testbed::{Server, Testbed, User};
use std::collections::{BTreeMap, BTreeSet};

const FOLDERS: [&str; 4] = ["Bills", "Lists", "Trash", "Old"];
const WORDS: [&str; 6] = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta"];

fn random(dice: &mut Dice) -> Vec<Rule> {
    let mut rules = Vec::new();
    for n in 0..=dice.below(9) {
        let word = *dice.pick(&WORDS);
        let mut condition = Condition::subject(word);
        if dice.one_in(6) {
            condition = Condition::Not(Box::new(condition));
        }
        let actions: Vec<Action> = (0..dice.below(4))
            .map(|_| {
                let folder = (*dice.pick(&FOLDERS)).to_owned();
                match dice.below(9) {
                    0..3 => Action::File(folder),
                    3 => Action::Trash("Trash".into()),
                    4 => Action::Keep,
                    5 => Action::Copy(folder),
                    6 => Action::mark_read(),
                    _ => Action::Flag(format!("f{}", dice.below(3))),
                }
            })
            .collect();
        let mut rule = rule(&n.to_string(), condition, &actions);
        rule.stop = dice.one_in(4);
        rules.push(rule);
    }
    rules
}

/// Folders and flags of a message whose subject has these words.
fn expected(
    rules: &[Rule],
    installed: &Installed,
    words: &[&str],
) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut folder, mut copies, mut flags) =
        ("INBOX".to_owned(), BTreeSet::new(), BTreeSet::new());
    for (rule, outcome) in rules.iter().zip(&installed.outcomes) {
        let is = |c: &Condition| {
            let Condition::Header {
                text: pr_sieve::Text::Words(word),
                ..
            } = c
            else {
                panic!()
            };
            words.contains(&&**word)
        };
        let matches = match &rule.condition {
            Condition::Not(inner) => !is(inner),
            other => is(other),
        };
        if !outcome.on_server || !matches {
            continue;
        }
        for action in &rule.actions {
            match action {
                Action::File(to) | Action::Trash(to) => folder.clone_from(to),
                Action::Keep => folder = "INBOX".into(),
                Action::Copy(to) => drop(copies.insert(to.clone())),
                Action::Flag(flag) => drop(flags.insert(flag.clone())),
                other => panic!("{other:?}"),
            }
        }
        if rule.stop {
            break;
        }
    }
    copies.insert(folder);
    (copies, flags)
}

async fn compare(
    tb: &Testbed,
    user: &User,
    client: &SieveClient,
    dice: &mut Dice,
) -> (usize, usize) {
    let mut version = None;
    let (mut on_server, mut left) = (0, 0);
    let mut imap = tb.imap(user);
    for folder in FOLDERS {
        if !imap.folders().iter().any(|f| f.name == folder) {
            imap.create(folder);
        }
    }
    for round in 0..number("POSTRIDER_ROUNDS", 5) {
        let rules = random(dice);
        let installed = client.set_rules(&rules, version.as_deref()).await.unwrap();
        version.clone_from(&installed.version);
        for outcome in &installed.outcomes {
            *(if outcome.on_server {
                &mut on_server
            } else {
                &mut left
            }) += 1;
        }
        let mails: BTreeMap<String, Vec<&str>> = (0..12)
            .map(|n| {
                let words = WORDS.iter().filter(|_| dice.one_in(3)).copied().collect();
                (format!("{round}.{n}"), words)
            })
            .collect();
        let raw: Vec<String> = mails
            .iter()
            .map(|(id, words)| mail(id, "a@example.org", &user.name, &words.join(" ")))
            .collect();
        let expected: BTreeMap<_, _> = mails
            .iter()
            .map(|(id, words)| (id, expected(&rules, &installed, words)))
            .collect();
        let count = expected.values().map(|(folders, _)| folders.len()).sum();
        tb.deliver_all(user, raw.iter().map(|m| m.as_bytes()));
        let there = places(tb, user, count);
        for (id, (folders, flags)) in expected {
            let found: BTreeSet<_> = there[id].iter().map(|(folder, _)| folder.clone()).collect();
            let context = || format!("{rules:#?}\n{:?}\n{installed:?}", mails[id]);
            assert_eq!(found, folders, "{}", context());
            assert_eq!(there[id].len(), folders.len(), "{}", context());
            for (folder, found) in &there[id] {
                assert_eq!(found, &flags, "in {folder}: {}", context());
            }
        }
        for folder in imap.folders() {
            let uids = imap.uids(&folder.name);
            if !uids.is_empty() {
                imap.command(&format!("SELECT \"{}\"", folder.name));
                imap.command("STORE 1:* +FLAGS (\\Deleted)");
                imap.command("EXPUNGE");
            }
        }
    }
    (on_server, left)
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_known() {
    let Some(tb) = Testbed::get() else { return };
    let mut dice = Dice(number("POSTRIDER_SEED", 1));
    for server in SERVERS {
        let user = tb.user_on(server, "actions");
        let (on_server, left) = compare(&tb, &user, &client(&tb, &user), &mut dice).await;
        assert_eq!(left, 0);
        println!("{server:?}: {on_server} rules on the server");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn less_known() {
    let Some(tb) = Testbed::get() else { return };
    let mut dice = Dice(number("POSTRIDER_SEED", 1));
    for extensions in [
        "fileinto copy imap4flags mailbox regex",
        "fileinto copy imap4flags variables regex",
        "fileinto copy regex mailbox variables",
        "fileinto imap4flags regex",
        "imap4flags regex",
        "fileinto regex",
        "regex",
        "",
    ] {
        let user = tb.user_on(Server::Full, "weaker");
        let client = weaker(&tb, &user, extensions).await;
        let (on_server, left) = compare(&tb, &user, &client, &mut dice).await;
        println!("{extensions}: {on_server} rules on the server, {left} on this computer");
    }
}

/// A copy goes where the message goes as well. Dovecot takes the two for one, and then the message
/// would also stay in the inbox.
#[tokio::test(flavor = "multi_thread")]
async fn the_same_folder_twice() {
    let Some(tb) = Testbed::get() else { return };
    let (copy, file) = (Action::Copy("Bills".into()), Action::File("Bills".into()));
    for (server, extensions) in [
        (Server::Full, None),
        (Server::Stalwart, None),
        (Server::Full, Some("fileinto copy regex mailbox")),
        (Server::Full, Some("fileinto copy regex")),
    ] {
        let user = tb.user_on(server, "twice");
        tb.imap(&user).create("Bills");
        let client = match extensions {
            None => client(&tb, &user),
            Some(extensions) => weaker(&tb, &user, extensions).await,
        };
        let rules = [
            rule(
                "1",
                Condition::subject("alpha"),
                &[copy.clone(), file.clone()],
            ),
            rule(
                "2",
                Condition::subject("beta"),
                &[file.clone(), copy.clone()],
            ),
            rule(
                "3",
                Condition::subject("gamma"),
                &[file.clone(), copy.clone(), Action::Keep],
            ),
        ]
        .map(|rule| Rule { stop: true, ..rule });
        let installed = client.set_rules(&rules, None).await.unwrap();
        assert!(installed.outcomes.iter().all(|o| o.on_server));
        for word in ["alpha", "beta", "gamma"] {
            let raw = mail(word, "a@example.org", &user.name, word);
            tb.deliver(&user, raw.as_bytes());
        }
        let there = places(&tb, &user, 4);
        let of = |id: &str| -> Vec<&str> {
            let mut of: Vec<_> = there[id].iter().map(|(f, _)| f.as_str()).collect();
            of.sort_unstable();
            of
        };
        let context = format!("{server:?} {extensions:?}");
        assert_eq!(of("alpha"), ["Bills"], "{context}");
        assert_eq!(of("beta"), ["Bills"], "{context}");
        assert_eq!(of("gamma"), ["Bills", "INBOX"], "{context}");
        tb.remove(&user);
    }
}

/// Forwarded mail arrives, and stays here as well.
#[tokio::test(flavor = "multi_thread")]
async fn forwarded() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let users = ["sender", "me", "friend", "other"].map(|tag| tb.user_on(server, tag));
        let [_, me, friend, other] = &users;
        tb.imap(me).create("Bills");
        let client = client(&tb, me);
        let to = |user: &User| Action::Redirect(user.name.clone());
        let file = Action::File("Bills".into());
        let rules = [
            rule("1", Condition::subject("alpha"), &[to(friend), file]),
            rule("2", Condition::subject("beta"), &[to(friend)]),
            rule("3", Condition::subject("gamma"), &[to(other)]),
        ];
        let installed = client.set_rules(&rules, None).await.unwrap();
        // Stalwart forwards to one address, Dovecot to four.
        let is_there: Vec<bool> = installed.outcomes.iter().map(|o| o.on_server).collect();
        assert_eq!(is_there, [true, true, server == Server::Full]);
        if let Some(note) = &installed.outcomes[2].note {
            assert_eq!(
                note,
                "This server forwards messages to no more than one address"
            );
        }
        for subject in ["alpha beta", "beta", "gamma", "delta"] {
            let raw = mail(
                &subject.replace(' ', "-"),
                "a@example.org",
                &me.name,
                subject,
            );
            tb.deliver(me, raw.as_bytes());
        }
        let mine = places(&tb, me, 4);
        assert_eq!(mine["alpha-beta"][0].0, "Bills");
        assert!(
            ["beta", "gamma", "delta"]
                .iter()
                .all(|id| mine[*id][0].0 == "INBOX")
        );
        // Two filters want the same, and one message arrives.
        assert_eq!(places(&tb, friend, 2).len(), 2);
        if server == Server::Full {
            assert!(places(&tb, other, 1).contains_key("gamma"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let count = |user| places(&tb, user, 0).values().map(Vec::len).sum::<usize>();
        let expected = [4, 2, usize::from(server == Server::Full)];
        assert_eq!([me, friend, other].map(count), expected);
        users.iter().for_each(|user| tb.remove(user));
    }
}
