//! Scripts that are on the server already or are changed there by somebody else: with a webmail, by hand,
//! or by somebody who means harm.

use super::{
    LIMIT, Real, SERVERS, arrived, client, config, deliver, deliver_report, mail, spots, testbed,
};
use crate::filters::note::{MARKER, Marker};
use crate::filters::tests::desk::{entry, to};
use crate::rules::tests::run;
use pr_sieve::{Action, Condition, Rule};
use pr_store::AccountSettings;
use pr_testbed::{Testbed, User};
use pr_types::api::RuleAction;
use pr_types::*;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, copy};
use tokio::net::{TcpListener, TcpStream};

/// What the webmail Roundcube writes.
const ROUNDCUBE: &str = "require [\"fileinto\"];\r\n# rule:[Lists]\r\n\
    if allof (header :contains \"subject\" \"list\")\r\n{\r\n\tfileinto \"Lists\";\r\n}\r\n";
/// What Nextcloud writes for an automatic reply, shortened.
const NEXTCLOUD: &str = "### Nextcloud Mail: Vacation Responder ### DON'T EDIT ###\r\nrequire \"date\";\r\n\
    require \"relational\";\r\nrequire \"vacation\";\r\n\
    if allof(currentdate :value \"ge\" \"iso8601\" \"2020-12-24T00:00:00+01:00\") {\r\n\
    \tvacation :days 4 :subject \"Away\" \"I am in the mountains\";\r\n}\r\n\
    ### Nextcloud Mail: Vacation Responder ### DON'T EDIT ###\r\n";
/// What somebody writes who knows Sieve.
const BY_HAND: &str = "require [\"fileinto\", \"imap4flags\"];\r\n\
    if header :contains \"subject\" \"list\" { addflag \"$byhand\"; fileinto \"Lists\"; stop; }\r\n";

#[test]
fn filters_of_other_programs_go_on_working_next_to_ours() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            for (name, script) in [
                ("managesieve", ROUNDCUBE),
                ("nextcloud", NEXTCLOUD),
                ("mine", BY_HAND),
            ] {
                let me = tb.user_on(server, "filters-others");
                for folder in ["Work", "Lists"] {
                    tb.imap(&me).create(folder);
                }
                let there = client(&tb, &me);
                there.put(name, script).await.unwrap();
                there.activate(Some(name)).await.unwrap();

                let mut computer = Real::new(&tb, &me).await;
                computer.agreed().await;
                // Nothing to say yet, so nobody touches anything.
                assert_eq!(there.list().await.unwrap().len(), 1);
                assert_eq!(computer.rules().await, []);
                let work = computer.to_folder("Work").await;
                computer.save("work", "from:bob", &[work]).await;
                computer.agreed().await;
                let rule = computer.rules().await.remove(0);
                assert!(rule.on_server, "{server:?} {name}: {rule:?}");
                assert_eq!(there.get(name).await.unwrap(), script);

                computer.stop().await;
                deliver(&tb, &me, "one");
                tb.deliver(&me, &mail("carol@y.test", &me, "a list"));
                tb.deliver(&me, &mail("carol@y.test", &me, "two"));
                let spots = arrived(&tb, &me, &["one", "a list", "two"]);
                let at = |s: &str| spots[s][0].0.as_str();
                let list = if name == "nextcloud" {
                    "INBOX"
                } else {
                    "Lists"
                };
                assert_eq!(
                    (at("one"), at("a list"), at("two")),
                    ("Work", list, "INBOX"),
                    "{server:?} {name}"
                );
                tb.remove(&me);
            }
        }
    });
}

/// The same server, but as if it could do no more than this.
async fn weaker(tb: &Testbed, user: &User, extensions: &str) -> AccountConfig {
    let target = tb.ports(user.server).sieve_plain.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let line = format!("\"SIEVE\" \"{extensions}\"\r\n");
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = TcpStream::connect(("127.0.0.1", target)).await.unwrap();
            let line = line.clone();
            tokio::spawn(async move {
                let (mut from_client, mut to_client) = client.into_split();
                let (from_server, mut to_server) = server.into_split();
                let up = copy(&mut from_client, &mut to_server);
                let down = async {
                    let mut from_server = BufReader::new(from_server);
                    let mut said = Vec::new();
                    while from_server
                        .read_until(b'\n', &mut said)
                        .await
                        .is_ok_and(|n| n > 0)
                    {
                        if said.starts_with(b"\"SIEVE\" ") {
                            said = line.clone().into_bytes();
                        }
                        if to_client.write_all(&said).await.is_err() {
                            break;
                        }
                        said.clear();
                    }
                };
                tokio::select! { _ = up => (), () = down => () }
            });
        }
    });
    let mut config = config(tb, user);
    let sieve = config.sieve.as_mut().unwrap();
    (sieve.port, sieve.tls) = (port, TlsMode::None);
    config
}

#[test]
fn a_server_that_can_do_little_does_that_and_says_what_is_missing() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-weak");
            tb.imap(&me).create("Work");
            // It can put mail into folders, and nothing else.
            let config = weaker(&tb, &me, "fileinto regex").await;
            let mut computer = Real::with(&tb, &me, config).await;
            let work = computer.to_folder("Work").await;
            computer.save("work", "from:bob", &[work]).await;
            computer.save("star", "from:bob", &[RuleAction::Star]).await;
            computer
                .save("text", "Hello", &[RuleAction::MarkRead])
                .await;
            computer.agreed().await;
            let rules = computer.rules().await;
            let on_server: Vec<bool> = rules.iter().map(|r| r.on_server).collect();
            assert_eq!(on_server, [true, false, false], "{rules:?}");
            let has_note = |r: &api::Rule| r.server_note.as_ref().is_some_and(|n| n.len() > 40);
            assert!(rules[1..].iter().all(has_note), "{rules:?}");
            computer.stop().await;
            deliver(&tb, &me, "one");
            assert_eq!(arrived(&tb, &me, &["one"])["one"][0].0, "Work");
            // The rest is done here, although it is not new in the inbox.
            computer.start().await;
            let is_done = async || {
                let flags = &spots(&tb, &me)["one"][0].1;
                flags.contains("\\Flagged") && flags.contains("\\Seen")
            };
            computer.until("the rest is done", is_done).await;
            computer.stop().await;
            tb.remove(&me);
        }
    });
}

/// Without `include` only one script can work.
#[test]
fn a_server_that_cannot_apply_both_goes_on_with_what_it_has() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-either");
            for folder in ["Work", "Lists"] {
                tb.imap(&me).create(folder);
            }
            let there = client(&tb, &me);
            there.put("managesieve", ROUNDCUBE).await.unwrap();
            there.activate(Some("managesieve")).await.unwrap();
            let config = weaker(&tb, &me, "fileinto imap4flags copy variables body regex").await;
            let mut computer = Real::with(&tb, &me, config).await;
            let work = computer.to_folder("Work").await;
            computer.save("work", "from:bob", &[work]).await;
            computer.agreed().await;
            let rule = computer.rules().await.remove(0);
            let note = rule.server_note.unwrap();
            assert!(!rule.on_server && note.contains("Roundcube"), "{note}");
            assert!(note.ends_with("It works while Postrider is running."));

            deliver(&tb, &me, "one");
            deliver(&tb, &me, "a list");
            let is_filed = async || {
                let there = spots(&tb, &me);
                there.get("one").is_some_and(|s| s[0].0 == "Work")
            };
            computer.until("it is filed here", is_filed).await;
            let scripts = there.list().await.unwrap();
            let active = scripts.iter().find(|s| s.active).unwrap();
            assert_eq!(active.name, "managesieve");
            computer.stop().await;
            tb.remove(&me);
        }
    });
}

#[test]
fn a_script_that_somebody_has_changed_is_left_alone() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-changed");
            tb.imap(&me).create("Work");
            let mut computer = Real::new(&tb, &me).await;
            let work = computer.to_folder("Work").await;
            computer.save("work", "from:bob", &[work]).await;
            computer.agreed().await;
            let there = client(&tb, &me);
            let ours = there.get("postrider").await.unwrap();
            let changed = ours.clone() + "# My own remark.\r\n";
            there.put("postrider", &changed).await.unwrap();

            computer.look().await;
            let rule = computer.rules().await.remove(0);
            let note = rule.server_note.unwrap();
            assert!(!rule.on_server && note.contains("webmail"), "{note}");
            computer.save("star", "from:bob", &[RuleAction::Star]).await;
            computer.look().await;
            assert_eq!(there.get("postrider").await.unwrap(), changed);
            // The filters work here, whatever the script does.
            deliver(&tb, &me, "one");
            let is_done = async || {
                let there = spots(&tb, &me);
                let spot = there.get("one").map(|s| s[0].clone());
                spot.is_some_and(|s| s.0 == "Work" && s.1.contains("\\Flagged"))
            };
            computer.until("it is done here", is_done).await;

            // The user follows the advice.
            there.activate(None).await.unwrap();
            there.delete("postrider").await.unwrap();
            computer.look().await;
            let rules = computer.rules().await;
            assert!(
                rules.iter().all(|r| r.on_server && r.server_note.is_none()),
                "{rules:?}"
            );
            assert_eq!(rules.len(), 2);
            computer.stop().await;
            tb.remove(&me);
        }
    });
}

/// Somebody else has the password, and lets the server send everything to a stranger.
#[test]
fn a_forward_that_comes_from_a_server_is_shown_but_never_carried_out_here() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-evil");
            let stranger = tb.user_on(server, "filters-stranger");
            let mut mine = Real::new(&tb, &me).await;
            mine.save("star", "from:bob", &[RuleAction::Star]).await;
            mine.agreed().await;
            let mut other = Real::new(&tb, &me).await;
            other.agreed().await;
            let to = stranger.name.clone();
            // The server does not look for words in the names of files, so computers do that part.
            let query = "subject:one OR report";
            other
                .save("copy", query, &[RuleAction::Forward { to }])
                .await;
            other.agreed().await;
            other.stop().await;

            mine.look().await;
            let rules = mine.rules().await;
            assert_eq!(rules[1].name, "copy", "{rules:?}");
            let note = rules[1].server_note.clone().unwrap();
            assert!(note.contains("another device"), "{note}");
            deliver(&tb, &me, "one");
            deliver_report(&tb, &me, "two");
            arrived(&tb, &me, &["one", "two"]);
            arrived(&tb, &stranger, &["one"]);
            mine.sync().await;
            assert_eq!(mine.forwarded().await, []);
            // The user can take it back, on the server as well.
            let rule_id = rules[1].id;
            let req = api::RuleRef { rule_id };
            crate::rules::delete(&mine.session, req).await.unwrap();
            mine.agreed().await;
            deliver(&tb, &me, "one again");
            arrived(&tb, &me, &["one again"]);
            mine.sync().await;
            assert!(!spots(&tb, &stranger).contains_key("one again"));
            mine.stop().await;
            [&me, &stranger].iter().for_each(|user| tb.remove(user));
        }
    });
}

/// Rules that look like ours, but were made up.
#[test]
fn made_up_filters_do_no_harm() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-made-up");
            let mut computer = Real::new(&tb, &me).await;
            computer.save("star", "from:bob", &[RuleAction::Star]).await;
            computer.agreed().await;
            for (n, rules) in made_up().into_iter().enumerate() {
                let there = client(&tb, &me);
                let version = there.filters().await.unwrap().version;
                if let Err(e) = there.set_rules(&rules, version.as_deref()).await {
                    println!("{server:?} does not take the script {n}: {e}");
                    continue;
                }
                let start = Instant::now();
                computer.look().await;
                let took = start.elapsed();
                // The store saves one filter after the other.
                assert!(took < LIMIT, "{server:?}, script {n}: {took:?}");
                println!("{server:?}, script {n}: {took:?}");
                // Whatever has become of the others, this one is there and works.
                let list = computer.rules().await;
                assert!(list.iter().any(|r| r.name == "star"), "{n}: {list:?}");
                let subject = format!("bob {n}");
                deliver(&tb, &me, &subject);
                let is_done = async || {
                    let there = spots(&tb, &me);
                    let spot = there.get(&subject).map(|s| s[0].clone());
                    spot.is_some_and(|s| s.1.contains("\\Flagged"))
                };
                computer.until("the filter works", is_done).await;
                assert_eq!(computer.forwarded().await, []);
            }
            computer.stop().await;
            tb.remove(&me);
        }
    });
}

fn made_up() -> Vec<Vec<Rule>> {
    let marker = Marker::new([], 0, Default::default()).rule();
    let one = |id: String, source: String| Rule {
        id,
        name: "made up".into(),
        condition: Condition::subject("made up"),
        actions: vec![Action::star()],
        stop: false,
        source,
    };
    let sound = |n: usize| {
        let e = entry("a", &format!("subject:x{n}"), &[to("evil@x.test")], false);
        (format!("{n:016x}"), e.shared.write())
    };
    let nested = |depth: usize| {
        let (id, source) = sound(0);
        let query = format!("{}from:a{}", "(".repeat(depth), ")".repeat(depth));
        (id, source.replace("subject:x0", &query))
    };
    let (id, source) = sound(1);
    vec![
        // Nothing of it is ours.
        vec![one("1".into(), "source".into())],
        vec![marker.clone(), one(id.clone(), "{}".into())],
        vec![Rule {
            source: "{\"v\":1}".into(),
            ..marker.clone()
        }],
        // It comes from the future.
        vec![Rule {
            source: "{\"v\":7}".into(),
            ..marker.clone()
        }],
        // It does something else than it says.
        vec![marker.clone(), one(id, source)],
        // Conditions that nobody would write.
        std::iter::once(marker.clone())
            .chain([10, 1000, 4000].map(|depth| {
                let (id, source) = nested(depth);
                one(format!("{:016x}", id.len() + depth), source)
            }))
            .collect(),
        // Far too many.
        std::iter::once(marker)
            .chain((0..300).map(|n| {
                let (id, source) = sound(n);
                one(id, source)
            }))
            .collect(),
    ]
}

/// It names all the scripts before it, so that computers that were away for long find their way.
#[test]
fn a_script_with_a_long_history_is_a_script_like_any_other() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-history");
            let mut first = Real::new(&tb, &me).await;
            first.save("star", "from:bob", &[RuleAction::Star]).await;
            first.agreed().await;
            let there = client(&tb, &me);
            let found = there.filters().await.unwrap();
            let mut rules = found.rules;
            let place = rules.iter().position(|r| r.id == MARKER).unwrap();
            let old = Marker::read(&rules[place]).unwrap();
            let before = (0..300).map(|n| format!("{n:032x}"));
            let before = std::iter::once(old.stamp).chain(before);
            rules[place] = Marker::new(before, old.at, old.ledger).rule();
            let version = found.version.as_deref();
            there.set_rules(&rules, version).await.unwrap();

            let mut second = Real::new(&tb, &me).await;
            second.look().await;
            second
                .save("read", "from:bob", &[RuleAction::MarkRead])
                .await;
            second.agreed().await;
            first.look().await;
            for computer in [&first, &second] {
                let list = computer.rules().await;
                assert!(
                    list.len() == 2 && list.iter().all(|r| r.on_server),
                    "{list:?}"
                );
            }
            let rules = there.filters().await.unwrap().rules;
            let marker = rules.iter().find_map(Marker::read).unwrap();
            assert_eq!(marker.after.len(), 200);
            first.stop().await;
            second.stop().await;
            deliver(&tb, &me, "one");
            let flags = &arrived(&tb, &me, &["one"])["one"][0].1;
            assert!(
                flags.contains("\\Flagged") && flags.contains("\\Seen"),
                "{flags:?}"
            );
            tb.remove(&me);
        }
    });
}

/// The marker alone says who has written a script.
#[test]
fn the_marker_is_what_it_was() {
    assert_eq!(Marker::new([], 0, Default::default()).rule().id, MARKER);
}

/// The password for filters is another one, or was changed.
#[test]
fn a_wrong_password_for_filters_is_not_a_problem_of_the_account() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-password");
            let mut computer = Real::new(&tb, &me).await;
            computer.save("star", "from:bob", &[RuleAction::Star]).await;
            computer.agreed().await;
            assert!(computer.rules().await[0].on_server);
            let mut config = config(&tb, &me);
            // Nobody is called that.
            let sieve = config.sieve.as_mut().unwrap();
            sieve.username = format!("unknown-{}", me.name);
            let new = AccountSettings {
                config: Some(config),
                ..AccountSettings::default()
            };
            // As the engine does it: nobody works with the old settings any more.
            computer.session.account(computer.id).unwrap().stop().await;
            let store = &computer.session.store;
            store.update_account(computer.id, new).await.unwrap();
            computer.stop().await;
            computer.start().await;
            // Nobody has a reason to ask before.
            computer.session.filters.desk(computer.id).wish();
            let has_failed = async || {
                let note = computer.note().await.unwrap();
                note.failure.is_some_and(|f| f.kind == ErrorKind::Auth)
            };
            computer.until("it is refused", has_failed).await;
            let rule = computer.rules().await.remove(0);
            let note = rule.server_note.unwrap();
            assert!(!rule.on_server && note.contains("password"), "{note}");
            let status = computer.session.account(computer.id).unwrap().status();
            assert!(status.error.is_none(), "{status:?}");
            deliver(&tb, &me, "one");
            let is_done = async || {
                let there = spots(&tb, &me);
                let spot = there.get("one").map(|s| s[0].clone());
                spot.is_some_and(|s| s.1.contains("\\Flagged"))
            };
            computer.until("the filter works here", is_done).await;
            computer.stop().await;
            tb.remove(&me);
        }
    });
}
