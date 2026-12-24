//! The generated mailboxes, by themselves and on the servers.

use pr_testbed::generate::{Kind, Mail, Mailbox, Options, broken, foreign};
use pr_testbed::{Filled, Server, Testbed, User};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const NOW: i64 = 1_798_012_800;

fn mails(options: Options) -> Vec<Mail> {
    Mailbox::new(options).messages().collect()
}

fn header(raw: &[u8]) -> &[u8] {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(raw.len());
    &raw[..end]
}

/// The ids in angle brackets in all fields of this name.
fn ids(raw: &[u8], field: &str) -> Vec<String> {
    let head = String::from_utf8_lossy(header(raw))
        .replace("\r\n ", " ")
        .replace("\r\n\t", " ");
    let mut out = Vec::new();
    for line in head.split("\r\n") {
        if line
            .get(..field.len() + 1)
            .is_some_and(|n| n.eq_ignore_ascii_case(&format!("{field}:")))
        {
            out.extend(
                line.split('<')
                    .skip(1)
                    .filter_map(|id| Some(id.split_once('>')?.0.to_owned())),
            );
        }
    }
    out
}

#[test]
fn the_same_seed_gives_the_same_mailbox() {
    let options = Options::new(7, NOW, 700);
    let first = mails(options.clone());
    assert_eq!(first, mails(options.clone()));
    let other = mails(Options { seed: 8, ..options });
    let same = first
        .iter()
        .zip(&other)
        .filter(|(a, b)| a.raw == b.raw)
        .count();
    assert!(same < 5, "{same} messages are the same with another seed");
}

#[test]
fn a_mailbox_has_the_right_size_and_age() {
    for count in [0, 1, 2, 3, 17, 1000] {
        let mailbox = Mailbox::new(Options {
            days: 100,
            ..Options::new(3, NOW, count)
        });
        let mails: Vec<Mail> = mailbox.messages().collect();
        assert_eq!(
            (mails.len(), mailbox.len(), mailbox.is_empty()),
            (count, count, count == 0)
        );
        assert!(mails.is_sorted_by_key(|m| m.received_at));
        let Some(newest) = mails.last() else { continue };
        assert!(newest.received_at <= NOW && newest.received_at > NOW - 86_400);
        // Conversations may have begun before the first day, but not much of the mail is older.
        let old = mails
            .iter()
            .filter(|m| m.received_at < NOW - 100 * 86_400)
            .count();
        assert!(old * 10 <= count, "{old} of {count} are too old");
        for mail in &mails {
            assert!(
                mailbox.folders().contains(&mail.folder),
                "{} is not listed",
                mail.folder
            );
        }
    }
}

/// What the header fields connect has to be exactly what is declared as a conversation. Engineers
/// use this as the truth for their threading.
#[test]
fn references_connect_conversations_and_nothing_else() {
    let mut mails = mails(Options::new(11, NOW, 4000));
    mails.retain(|m| m.kind != Kind::Broken);
    let mut group: HashMap<String, u32> = HashMap::new();
    let mut long = 0;
    let mut by_conversation: BTreeMap<u32, Vec<&Mail>> = BTreeMap::new();
    for mail in &mails {
        by_conversation
            .entry(mail.conversation)
            .or_default()
            .push(mail);
    }
    for (number, mails) in by_conversation {
        // Everything reachable from the first message.
        let mut known: BTreeSet<String> = BTreeSet::new();
        for (i, mail) in mails.iter().enumerate() {
            let own = ids(&mail.raw, "Message-ID");
            assert_eq!(own.len(), 1, "one id per message");
            let parents = [ids(&mail.raw, "References"), ids(&mail.raw, "In-Reply-To")].concat();
            for id in own.iter().chain(&parents) {
                let owner = *group.entry(id.clone()).or_insert(number);
                assert_eq!(owner, number, "{id} connects two conversations");
            }
            let connected = parents.iter().chain(&own).any(|id| known.contains(id));
            assert!(
                i == 0 || connected,
                "message {i} of {number} ({:?}) hangs in the air",
                mail.kind
            );
            for id in &parents {
                assert!(
                    known.contains(id),
                    "a reference to a message that does not exist"
                );
            }
            known.extend(own);
        }
        long = long.max(mails.len());
    }
    assert!(
        long > 20,
        "the longest conversation has only {long} messages"
    );
}

#[test]
fn flags_tell_what_has_happened() {
    let mails = mails(Options::new(5, NOW, 4000));
    let answered: BTreeSet<String> = mails
        .iter()
        .filter(|m| m.folder == "Sent")
        .filter_map(|m| ids(&m.raw, "In-Reply-To").into_iter().next())
        .collect();
    let has = |mail: &Mail, flag: &str| mail.flags.contains(&flag);
    for mail in mails.iter().filter(|m| m.kind == Kind::Conversation) {
        let id = &ids(&mail.raw, "Message-ID")[0];
        let marked = has(mail, "\\Answered") || has(mail, "$Forwarded");
        assert_eq!(
            answered.contains(id),
            marked,
            "{:?} in {}",
            mail.flags,
            mail.folder
        );
        if matches!(mail.folder.as_str(), "Sent" | "Drafts") || marked {
            assert!(has(mail, "\\Seen"));
        }
        assert_eq!(mail.folder == "Drafts", has(mail, "\\Draft"));
        // What we have sent has not travelled.
        let travelled = header(&mail.raw)
            .windows(11)
            .any(|w| w == b"\r\nReceived: ")
            || mail.raw.starts_with(b"Received: ");
        assert_eq!(
            travelled,
            !matches!(mail.folder.as_str(), "Sent" | "Drafts")
        );
    }
    for flag in ["\\Flagged", "\\Answered", "$Forwarded", "$Junk", "work"] {
        assert!(
            mails.iter().any(|m| has(m, flag)),
            "nothing has the flag {flag}"
        );
    }
    let unread = mails.iter().filter(|m| !has(m, "\\Seen")).count();
    assert!((100..1200).contains(&unread), "{unread} of 4000 are unread");
}

#[test]
fn ordinary_messages_keep_to_the_rules_of_smtp() {
    let mailbox = Mailbox::new(Options {
        broken: false,
        ..Options::new(9, NOW, 3000)
    });
    let mut kinds = BTreeMap::new();
    for mail in mailbox.messages() {
        *kinds.entry(mail.kind).or_insert(0) += 1;
        let mut lines = 0;
        for line in mail.raw.split(|&b| b == b'\n') {
            lines += 1;
            let text = line.strip_suffix(b"\r").unwrap_or(line);
            assert!(text.len() <= 998, "a line of {} bytes", text.len());
            assert!(!text.contains(&b'\r') && !text.contains(&0));
            assert!(
                text.len() < line.len() || line.is_empty(),
                "a line without CR"
            );
        }
        assert!(lines > 5);
        assert!(mail.raw.ends_with(b"\r\n"));
        for field in ["From", "To", "Date", "Subject", "Message-ID"] {
            let name = format!("\r\n{field}: ").into_bytes();
            let count = header(&mail.raw)
                .windows(name.len())
                .filter(|w| *w == name)
                .count();
            assert_eq!(
                count, 1,
                "{field} occurs {count} times in a {:?}",
                mail.kind
            );
        }
    }
    assert_eq!(kinds.len(), 8, "{kinds:?}");
}

#[test]
fn samples_have_unique_names() {
    let all = broken();
    let names: BTreeSet<&str> = all.iter().map(|b| b.name).collect();
    assert_eq!(names.len(), all.len());
    assert!(all.len() > 100);
    assert!(foreign().len() > 150);
}

/// Whether the server has what [`Testbed::fill`] says.
fn assert_stored(tb: &Testbed, user: &User, filled: &Filled) {
    let mut imap = tb.imap(user);
    let mut count = 0;
    for (folder, expected) in filled.folders() {
        let found = imap.messages(folder);
        assert_eq!(found.len(), expected, "number of messages in {folder}");
        for (found, want) in found.iter().zip(filled.folder(folder)) {
            assert_eq!(
                (found.uid, found.size, found.received_at),
                (want.uid, want.size, want.received_at),
                "in {folder}"
            );
            // Upper and lower case are the same. Stalwart adds `$hasattachment` and its opposite.
            let flags: BTreeSet<String> = found
                .flags
                .iter()
                .map(|f| f.to_lowercase())
                .filter(|f| !f.starts_with("$has"))
                .collect();
            assert_eq!(
                flags,
                want.flags.iter().map(|f| f.to_lowercase()).collect(),
                "flags of {}",
                want.uid
            );
            if want.kind != Kind::Broken {
                assert_eq!(found.message_id, want.message_id);
            }
            count += 1;
        }
    }
    assert_eq!(count, filled.mails.len());
}

#[test]
fn every_server_can_be_filled() {
    let Some(tb) = Testbed::get() else { return };
    for server in Server::ALL {
        let user = tb.user_on(server, "fill");
        let mailbox = Mailbox::new(Options::new(21, NOW, 600).owner(&user.name));
        let filled = tb.fill(&user, &mailbox);
        assert_eq!(filled.mails.len(), 600);
        assert_stored(&tb, &user, &filled);

        let listed: BTreeMap<String, bool> = tb
            .imap(&user)
            .folders()
            .into_iter()
            .map(|f| (f.name.clone(), f.subscribed))
            .collect();
        for folder in filled.folders().keys().filter(|f| **f != "INBOX") {
            assert_eq!(
                listed.get(*folder),
                Some(&true),
                "{folder} is not subscribed on {server:?}"
            );
        }
        // The bytes are the ones that were generated.
        for (stored, mail) in filled.mails.iter().zip(mailbox.messages()).step_by(37) {
            if mail.kind != Kind::Broken {
                assert_eq!(tb.imap(&user).raw(&stored.folder, stored.uid), mail.raw);
            }
        }
    }
}

/// A mailbox that is in use gets more mail: the connected client has to see it, nothing that was
/// there may change, and new mail has to get new UIDs afterwards.
#[test]
fn a_mailbox_can_grow_while_it_is_open() {
    let Some(tb) = Testbed::get() else { return };
    for server in [Server::Full, Server::Minimal] {
        let user = tb.user_on(server, "refill");
        tb.deliver(
            &user,
            b"From: a@example.org\r\nSubject: before\r\n\r\nx\r\n",
        );
        let mut open = tb.imap(&user);
        open.command("SELECT INBOX");
        let before = open.messages("INBOX");
        let mut inbox = before.len();
        for seed in [1, 2] {
            let filled = tb.fill(
                &user,
                &Mailbox::new(Options::new(seed, NOW, 300).owner(&user.name)),
            );
            inbox += filled.folder("INBOX").len();
            let found = open.messages("INBOX");
            assert_eq!(found.len(), inbox);
            assert_eq!(found[0], before[0]);
            for want in filled.folder("INBOX") {
                assert!(
                    found
                        .iter()
                        .any(|m| m.uid == want.uid && m.size == want.size),
                    "UID {}",
                    want.uid
                );
            }
        }
        let highest = open.messages("INBOX").last().unwrap().uid;
        tb.deliver(&user, b"From: a@example.org\r\nSubject: after\r\n\r\nx\r\n");
        let last = open.messages("INBOX").pop().unwrap();
        assert!(last.uid > highest);
        assert_eq!(open.messages("INBOX").len(), inbox + 1);
    }
}
