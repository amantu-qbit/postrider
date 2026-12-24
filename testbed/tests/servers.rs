//! The testbed has to be right before anything is tested against it.

use pr_testbed::imap::Value;
use pr_testbed::{Message, Server, Testbed, User, wait_until};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

const HELLO: &[u8] = b"From: Ann <ann@example.org>\r\nTo: you@full.test\r\nSubject: Hello\r\n\
    Message-ID: <hello@example.org>\r\nDate: Tue, 01 Dec 2026 08:00:00 +0000\r\n\r\nHi.\r\n.dot\r\n";

/// The same with different message ids. Stalwart delivers a message id only once per user.
fn hellos(n: usize) -> Vec<Vec<u8>> {
    let hello = String::from_utf8(HELLO.to_vec()).unwrap();
    (0..n)
        .map(|i| {
            hello
                .replace("<hello@", &format!("<hello{i}@"))
                .into_bytes()
        })
        .collect()
}

/// Flags without those that Stalwart sets by itself on every message.
fn flags(m: &Message) -> Vec<&str> {
    m.flags
        .iter()
        .map(String::as_str)
        .filter(|f| !f.starts_with("$has"))
        .collect()
}

/// A connection for protocols that need no more than lines.
struct Lines(BufReader<TcpStream>);

impl Lines {
    fn connect(tb: &Testbed, port: u16) -> Self {
        let stream = TcpStream::connect((tb.host(), port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        Self(BufReader::new(stream))
    }
    fn send(&mut self, text: &str) {
        self.0.get_mut().write_all(text.as_bytes()).unwrap();
    }
    /// Reads up to and including the first line that starts with one of these.
    fn until(&mut self, ends: &[&str]) -> String {
        let mut all = String::new();
        loop {
            let mut line = String::new();
            match self.0.read_line(&mut line) {
                Ok(0) => panic!("the connection was closed after {all:?}"),
                Ok(_) => {}
                Err(e) => panic!("no {ends:?} in {all:?}: {e}"),
            }
            all += &line;
            if ends.iter().any(|end| line.starts_with(end)) {
                return all;
            }
        }
    }
    fn ask(&mut self, text: &str, ends: &[&str]) -> String {
        self.send(text);
        self.until(ends)
    }
}

fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = c.iter().fold(0u32, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - c.len()));
        for i in 0..4 {
            out.push(if i > c.len() {
                '='
            } else {
                char::from(DIGITS[(n >> (18 - 6 * i) & 63) as usize])
            });
        }
    }
    out
}

#[test]
fn delivered_mail_is_in_the_inbox_of_exactly_that_user() {
    let Some(tb) = Testbed::get() else { return };
    for server in Server::ALL {
        let (ann, bob) = (tb.user_on(server, "ann"), tb.user_on(server, "bob"));
        assert_ne!(ann, bob);
        tb.deliver(&ann, HELLO);
        let mut imap = tb.imap(&ann);
        let messages = imap.messages("INBOX");
        assert_eq!(messages.len(), 1, "{server:?}");
        assert_eq!(messages[0].message_id.as_deref(), Some("hello@example.org"));
        assert!(flags(&messages[0]).is_empty(), "{:?}", messages[0].flags);
        let raw = imap.raw("INBOX", messages[0].uid);
        assert!(
            raw.ends_with(HELLO),
            "{server:?}: {}",
            String::from_utf8_lossy(&raw)
        );
        assert!(raw.len() > HELLO.len(), "a trace header is added");
        assert!(tb.imap(&bob).messages("INBOX").is_empty());
    }
}

/// `deliver` promises that the message is there when it returns. Stalwart delivers in the
/// background, so this has to be waited for.
#[test]
fn deliver_returns_when_the_mail_has_arrived() {
    let Some(tb) = Testbed::get() else { return };
    for server in Server::ALL {
        let user = tb.user_on(server, "arrive");
        let mut imap = tb.imap(&user);
        let messages = hellos(80);
        for (n, raw) in (1..).zip(&messages[..30]) {
            tb.deliver(&user, raw);
            assert_eq!(imap.status("INBOX").messages, n, "{server:?}");
        }
        tb.deliver_all(&user, messages[30..].iter().map(Vec::as_slice));
        assert_eq!(imap.uids("INBOX").len(), 80, "{server:?}");
    }
}

#[test]
fn appended_mail_is_stored_byte_for_byte() {
    let Some(tb) = Testbed::get() else { return };
    for (server, folder) in [
        (Server::Full, "Drafts"),
        (Server::Minimal, "INBOX.Drafts"),
        (Server::Stalwart, "Drafts"),
    ] {
        let user = tb.user_on(server, "append");
        let mut imap = tb.imap(&user);
        let uid = imap.append(
            folder,
            HELLO,
            &["\\Draft", "\\Seen", "$Forwarded"],
            Some(951_782_400),
        );
        let m = &imap.messages(folder)[0];
        assert_eq!(
            (m.uid, m.size, m.received_at),
            (uid, HELLO.len() as u64, 951_782_400)
        );
        assert!(
            m.has_flag("\\draft") && m.has_flag("\\Seen") && m.has_flag("$Forwarded"),
            "{m:?}"
        );
        assert_eq!(flags(m).len(), 3, "{m:?}");
        assert_eq!(imap.raw(folder, uid), HELLO);
    }
}

#[test]
fn servers_offer_the_folders_they_should() {
    let Some(tb) = Testbed::get() else { return };
    let folders = |server| {
        let mut out: Vec<(String, Option<String>)> = tb
            .imap(&tb.user_on(server, "folders"))
            .folders()
            .into_iter()
            .map(|f| {
                assert_eq!(
                    f.separator,
                    Some(if server == Server::Minimal { '.' } else { '/' })
                );
                let role = ["\\Drafts", "\\Sent", "\\Junk", "\\Trash", "\\Archive"]
                    .into_iter()
                    .find(|a| f.has_attribute(a));
                (f.name, role.map(str::to_owned))
            })
            .collect();
        out.sort();
        out
    };
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, Option<String>)> {
        list.iter()
            .map(|(n, r)| (n.to_string(), (!r.is_empty()).then(|| r.to_string())))
            .collect()
    };
    let full = [
        ("Archive", "\\Archive"),
        ("Drafts", "\\Drafts"),
        ("INBOX", ""),
        ("Junk", "\\Junk"),
        ("Sent", "\\Sent"),
        ("Trash", "\\Trash"),
    ];
    assert_eq!(folders(Server::Full), pairs(&full));
    // Special folders exist here, too, but nothing says which is which.
    let minimal = [
        "INBOX",
        "INBOX.Archive",
        "INBOX.Drafts",
        "INBOX.Sent",
        "INBOX.Trash",
        "INBOX.spam",
    ];
    assert_eq!(folders(Server::Minimal), pairs(&minimal.map(|n| (n, ""))));
    let stalwart = [
        ("Deleted Items", "\\Trash"),
        ("Drafts", "\\Drafts"),
        ("INBOX", ""),
        ("Junk Mail", "\\Junk"),
        ("Sent Items", "\\Sent"),
    ];
    assert_eq!(folders(Server::Stalwart), pairs(&stalwart));
}

#[test]
fn the_other_device_can_change_a_mailbox() {
    let Some(tb) = Testbed::get() else { return };
    for server in Server::ALL {
        let user = tb.user_on(server, "device");
        let mut imap = tb.imap(&user);
        let name = if server == Server::Minimal {
            "INBOX.Gr&APwA3w-e"
        } else {
            "Gr&APwA3w-e"
        };
        assert_eq!(pr_testbed::imap::decode_name("Gr&APwA3w-e"), "Grüße");
        imap.create(name);
        assert!(
            imap.folders()
                .iter()
                .any(|f| f.name == name && f.subscribed),
            "{server:?}"
        );
        tb.deliver_all(&user, hellos(5).iter().map(Vec::as_slice));
        let uids = imap.uids("INBOX");
        imap.store("INBOX", &uids[..2], "+FLAGS", &["\\Flagged", "custom"]);
        imap.store("INBOX", &uids[..1], "-FLAGS", &["\\Flagged"]);
        let messages = imap.messages("INBOX");
        assert_eq!(flags(&messages[0]), ["custom"], "{server:?}");
        assert_eq!(flags(&messages[1]), ["\\Flagged", "custom"], "{server:?}");
        assert!(
            imap.flags("INBOX")
                .values()
                .eq(messages.iter().map(|m| &m.flags)),
            "{server:?}"
        );
        imap.move_to("INBOX", &uids[1..3], name);
        imap.copy_to("INBOX", &uids[3..4], name);
        imap.expunge("INBOX", &uids[4..]);
        assert_eq!(imap.uids("INBOX"), [uids[0], uids[3]], "{server:?}");
        assert_eq!(imap.uids(name).len(), 3, "{server:?}");
        let status = imap.status(name);
        assert_eq!((status.messages, status.unseen), (3, 3), "{server:?}");
        let renamed = name.replace("Gr&APwA3w-e", "Greetings");
        imap.rename(name, &renamed);
        assert_eq!(imap.uids(&renamed).len(), 3, "{server:?}");
        imap.delete(&renamed);
        assert!(
            !imap
                .folders()
                .iter()
                .any(|f| f.name == renamed || f.name == name),
            "{server:?}"
        );
    }
}

#[test]
fn a_mailbox_with_a_quota_fills_up() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user_with_quota("quota", 2500);
    let mut imap = tb.imap(&user);
    imap.append("INBOX", &[b'x'; 2000], &[], None);
    let error = imap.try_command("APPEND INBOX {1000+}\r\n").err();
    drop(imap);
    assert!(error.is_some_and(|e| e.contains("OVERQUOTA")));
    let usage = tb.imap(&user).command("GETQUOTAROOT INBOX");
    let usage: Vec<String> = usage[1][2].list().iter().map(Value::text).collect();
    // In units of 1024 bytes: used, limit.
    assert_eq!(usage, ["STORAGE", "2", "3"]);
}

fn xoauth2(tb: &Testbed, user: &User, token: &str) -> String {
    let mut c = Lines::connect(tb, tb.ports(user.server).imap_plain);
    c.until(&["* OK"]);
    let response = base64(format!("user={}\x01auth=Bearer {token}\x01\x01", user.name).as_bytes());
    let answer = c.ask(
        &format!("a AUTHENTICATE XOAUTH2 {response}\r\n"),
        &["a ", "+ "],
    );
    // A failure comes as a challenge with details, which the client has to acknowledge.
    if answer.starts_with("+ ") {
        c.ask("\r\n", &["a "])
    } else {
        answer
    }
}

#[test]
fn tokens_open_exactly_one_mailbox_until_they_expire() {
    let Some(tb) = Testbed::get() else { return };
    let (ann, bob) = (tb.user("ann"), tb.user("bob"));
    let token = tb.access_token(&ann, Duration::from_secs(60));
    assert!(xoauth2(&tb, &ann, &token).starts_with("a OK"));
    assert!(xoauth2(&tb, &bob, &token).starts_with("a NO"));
    let expired = tb.access_token(&ann, Duration::ZERO);
    assert!(xoauth2(&tb, &ann, &expired).starts_with("a NO"));
    let refresh = tb.refresh_token(&ann);
    assert!(xoauth2(&tb, &ann, &refresh).starts_with("a NO"));
}

#[test]
fn a_recording_shows_what_the_client_sent() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("record");
    let recording = tb.record(&user);
    tb.imap(&user).status("INBOX");
    let mut second = tb.imap(&user);
    second.command("NOOP");
    let sessions = recording.sessions();
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert!(
        sessions[0].contains("STATUS \"INBOX\" (MESSAGES"),
        "{sessions:?}"
    );
    assert!(
        sessions[1].contains("NOOP") && !sessions[1].contains("STATUS"),
        "{sessions:?}"
    );
}

#[test]
fn scripts_can_be_looked_at_and_filter_mail() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("sieve");
    assert!(tb.sieve_scripts(&user).is_empty());
    let mut c = Lines::connect(&tb, tb.full().sieve_plain.unwrap());
    c.until(&["OK"]);
    let login = base64(format!("\0{}\0{}", user.name, user.password).as_bytes());
    let ends = ["OK", "NO", "BYE"];
    assert!(
        c.ask(&format!("AUTHENTICATE \"PLAIN\" \"{login}\"\r\n"), &ends)
            .starts_with("OK")
    );
    let script = "require \"fileinto\";\r\nif header :contains \"Subject\" \"Hello\" { fileinto \"Archive\"; }\r\n";
    let put = format!(
        "PUTSCRIPT \"my filter\" {{{}+}}\r\n{script}\r\n",
        script.len()
    );
    assert!(c.ask(&put, &ends).starts_with("OK"));
    assert_eq!(tb.active_sieve_script(&user), None);
    assert!(
        c.ask("SETACTIVE \"my filter\"\r\n", &ends)
            .starts_with("OK")
    );
    assert_eq!(tb.active_sieve_script(&user).as_deref(), Some("my filter"));
    assert_eq!(tb.sieve_scripts(&user)["my filter"], script.as_bytes());
    tb.deliver(&user, HELLO);
    let mut imap = tb.imap(&user);
    assert_eq!(
        (imap.uids("INBOX").len(), imap.uids("Archive").len()),
        (0, 1)
    );
}

#[test]
fn removed_users_start_over() {
    let Some(tb) = Testbed::get() else { return };
    for server in Server::ALL {
        let user = tb.user_on(server, "remove");
        tb.deliver(&user, HELLO);
        assert_eq!(tb.imap(&user).uids("INBOX").len(), 1);
        tb.remove(&user);
        assert_eq!(tb.imap(&user).uids("INBOX").len(), 0, "{server:?}");
    }
}

/// Runs a submission dialogue without TLS and returns the replies to RCPT TO and DATA.
fn submit(tb: &Testbed, server: Server, from: &User, to: &str, raw: &str) -> (String, String) {
    let mut c = Lines::connect(tb, tb.submission(server).plain);
    c.until(&["220 "]);
    let features = c.ask("EHLO client.test\r\n", &["250 "]);
    assert!(
        features.contains(&format!("SIZE {}", tb.submission(server).size_limit)),
        "{features}"
    );
    let login = base64(format!("\0{}\0{}", from.name, from.password).as_bytes());
    assert!(
        c.ask(&format!("AUTH PLAIN {login}\r\n"), &["2", "5"])
            .starts_with("235")
    );
    c.ask(&format!("MAIL FROM:<{}>\r\n", from.name), &["250 "]);
    let rcpt = c.ask(&format!("RCPT TO:<{to}>\r\n"), &["2", "4", "5"]);
    if !rcpt.starts_with("250") {
        return (rcpt, String::new());
    }
    c.ask("DATA\r\n", &["354 "]);
    (rcpt, c.ask(&format!("{raw}\r\n.\r\n"), &["2", "4", "5"]))
}

#[test]
fn mail_travels_between_all_servers() {
    let Some(tb) = Testbed::get() else { return };
    for (sender, submission) in [
        (Server::Full, Server::Full),
        (Server::Stalwart, Server::Stalwart),
    ] {
        let from = tb.user_on(sender, "from");
        for server in Server::ALL {
            let to = tb.user_on(server, "to");
            let raw = format!(
                "From: {}\r\nTo: {}\r\nSubject: Trip\r\n\r\nx",
                from.name, to.name
            );
            let (_, data) = submit(&tb, submission, &from, &to.name, &raw);
            assert!(data.starts_with("250"), "{data}");
            let mut imap = tb.imap(&to);
            wait_until(Duration::from_secs(20), "the message", || {
                (imap.uids("INBOX").len() == 1).then_some(())
            });
        }
    }
}

#[test]
fn special_addresses_fail_the_way_they_should() {
    let Some(tb) = Testbed::get() else { return };
    let from = tb.user("special");
    let reply = |to: &str| submit(&tb, Server::Full, &from, to, "Subject: x\r\n\r\nx");
    assert!(reply(tb.rejected_address()).0.starts_with("550 5.1.1"));
    assert!(reply("deferred@example.com").0.starts_with("450 4.2.1"));
    assert!(reply("full@minimal.test").0.starts_with("552 5.2.2"));
    assert!(reply("spam@example.com").1.starts_with("554 5.7.1"));
    assert!(reply("busy@example.com").1.starts_with("451 4.3.0"));
    assert!(reply("anybody@example.com").1.starts_with("250"));
    // The sender hears about this one later, by mail.
    assert!(reply("somebody@bounce.test").1.starts_with("250"));
    let mut imap = tb.imap(&from);
    let uid = wait_until(Duration::from_secs(20), "the bounce", || {
        imap.uids("INBOX").first().copied()
    });
    let bounce = String::from_utf8_lossy(&imap.raw("INBOX", uid)).into_owned();
    assert!(
        bounce.contains("multipart/report") && bounce.contains("Final-Recipient"),
        "{bounce}"
    );
}

/// Stalwart takes mail from its queue in parallel. Tests may rely on the order all the same.
#[test]
fn mail_arrives_in_order() {
    let Some(tb) = Testbed::get() else { return };
    for server in Server::ALL {
        let user = tb.user_on(server, "order");
        let mails: Vec<String> = (0..25)
            .map(|i| {
                format!(
                    "Message-ID: <{i}.{}>\r\nSubject: number {i}\r\n\r\nx\r\n",
                    user.name
                )
            })
            .collect();
        tb.deliver_all(&user, mails.iter().map(String::as_bytes));
        let mut imap = tb.imap(&user);
        let uids = imap.uids("INBOX");
        assert_eq!(uids.len(), mails.len());
        for (i, uid) in uids.into_iter().enumerate() {
            let raw = String::from_utf8(imap.raw("INBOX", uid)).unwrap();
            assert!(
                raw.contains(&format!("Subject: number {i}\r\n")),
                "{server:?}: {raw}"
            );
        }
    }
}

/// What a mail client does with a new account: several connections, while mail comes in.
#[test]
fn a_new_user_can_be_used_from_everywhere_at_once() {
    let Some(tb) = Testbed::get() else { return };
    for server in Server::ALL {
        for _ in 0..10 {
            let user = tb.user_on(server, "crowd");
            std::thread::scope(|scope| {
                for _ in 0..3 {
                    scope.spawn(|| {
                        let mut imap = tb.imap(&user);
                        for folder in imap.folders() {
                            imap.messages(&folder.name);
                        }
                    });
                    scope.spawn(|| tb.deliver(&user, b"Subject: x\r\n\r\ny\r\n"));
                }
            });
            assert_eq!(tb.imap(&user).messages("INBOX").len(), 3, "{server:?}");
        }
    }
}
