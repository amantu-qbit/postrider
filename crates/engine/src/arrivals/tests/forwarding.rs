//! Mail that a filter sends on: complete, once, never in clear if it was encrypted, and not in circles.

use super::super::forward::{self, DAY, MOST_A_DAY};
use super::*;
use crate::testing::server::{Call, Fault};
use pr_mime::{parse_message, part_bytes};
use pr_types::api::{Rule, RuleAction};
use pr_types::{Address, Flags, PartRole};

fn to_bob() -> RuleAction {
    RuleAction::Forward {
        to: "bob@example.org".into(),
    }
}

async fn second_account_if_missing(b: &Bench) -> AccountId {
    let accounts = b.session.store.accounts().await.unwrap();
    match accounts.iter().find(|a| a.id != b.id) {
        Some(other) => other.id,
        None => second_account(b, &FakeServer::new(Style::Labels)).await,
    }
}

async fn with_forwarding(style: Style) -> (Bench, Rule) {
    let b = Bench::new(FakeServer::new(style)).await;
    let rule = save(&b, "in:anywhere", &[to_bob()]).await;
    (b, rule)
}

/// Wait until this many have been forwarded, and then some, in case there is one too many.
async fn forwarded(b: &mut Bench, count: usize) -> Vec<(Letter, Bytes)> {
    let start = std::time::Instant::now();
    for n in (0..count).step_by(20).chain([count]) {
        b.until("they are forwarded", || async {
            b.session.outbox.posted.lock().unwrap().len() >= n
        })
        .await;
    }
    if count >= 50 {
        println!("{count} forwarded in {:?}", start.elapsed());
    }
    rest(b).await;
    b.until("nobody works on it", || async {
        b.session.arrivals.forwards.is_idle()
    })
    .await;
    let all = posted(b).await;
    assert_eq!(all.len(), count);
    all
}

fn text(raw: &Bytes) -> String {
    String::from_utf8_lossy(raw).into_owned()
}

const PICTURE: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 1, 2, 3, 255, 254,
];

/// With a picture in the text, two files, and a sender who wants answers somewhere else.
fn rich() -> Bytes {
    let picture = "iVBORw0KGgoAAQID//4=";
    format!(
        "From: =?utf-8?q?J=C3=BCrgen?= <juergen@shop.example>\r\nTo: me@example.com\r\nCc: Carol <carol@example.net>\r\n\
         Reply-To: Orders <orders@shop.example>\r\nSubject: =?utf-8?q?Offer_f=C3=BCr_you?=\r\n\
         Message-ID: <rich@shop.example>\r\nDate: Wed, 23 Dec 2026 09:00:00 +0000\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=mixed\r\n\r\n\
         --mixed\r\nContent-Type: multipart/related; boundary=related\r\n\r\n\
         --related\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
         <p>Look at <b>this</b>: <img src=\"cid:pic@shop\"></p><script>alert(1)</script>\r\n\
         --related\r\nContent-Type: image/png; name=pic.png\r\nContent-ID: <pic@shop>\r\nContent-Disposition: inline\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{picture}\r\n--related--\r\n\
         --mixed\r\nContent-Type: application/pdf; name=\"price list.pdf\"\r\nContent-Disposition: attachment; filename=\"price list.pdf\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n\
         --mixed\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=notes.txt\r\n\r\n\
         First line\r\nSecond line\r\n--mixed--\r\n"
    )
    .into()
}

#[test]
fn a_message_is_sent_on_with_everything_in_it() {
    run(async {
        for style in BOTH {
            let (mut b, _) = with_forwarding(style).await;
            b.server.deliver("INBOX", rich());
            let all = forwarded(&mut b, 1).await;
            let (letter, raw) = &all[0];
            assert_eq!((letter.account_id, letter.keep), (b.id, false));
            assert_eq!(letter.envelope.mail_from, "me@example.com");
            assert_eq!(letter.envelope.rcpt_to, ["bob@example.org"]);
            let id = b.row("Offer f\u{fc}r you").await.unwrap().id;
            let original = b
                .session
                .store
                .thread(id)
                .await
                .unwrap()
                .messages
                .remove(0)
                .id;
            assert_eq!(letter.related, Some((original, Flags::FORWARDED)));

            let p = parse_message(raw);
            let h = &p.headers;
            assert_eq!(h.from, [Address::new(Some("Me"), "me@example.com")]);
            assert_eq!(h.to, [Address::new(None, "bob@example.org")]);
            assert_eq!(
                h.reply_to,
                [Address::new(Some("Orders"), "orders@shop.example")]
            );
            assert_eq!(h.subject, pr_mime::forward_subject("Offer f\u{fc}r you"));
            assert!(h.cc.is_empty() && h.message_id.as_deref() != Some("rich@shop.example"));
            let (head, _) = text(raw)
                .split_once("\r\n\r\n")
                .map(|(h, b)| (h.to_owned(), b.to_owned()))
                .unwrap();
            assert_eq!(head.matches("Auto-Submitted: ").count(), 1);
            assert!(
                head.contains("Auto-Submitted: auto-forwarded\r\n")
                    && head.contains("Postrider-Forwarded:")
            );

            let html = p.body.html.unwrap();
            assert!(
                html.contains("<b>this</b>")
                    && html.contains("J\u{fc}rgen")
                    && !html.contains("alert"),
                "{html}"
            );
            assert!(p.body.text.unwrap().contains("Look at"));
            let of = |role: PartRole| {
                p.parts
                    .iter()
                    .filter(move |p| p.role == role)
                    .collect::<Vec<_>>()
            };
            let bytes = |part: &pr_types::RemotePart| part_bytes(raw, &part.id).unwrap();
            let [picture] = of(PartRole::Inline)[..] else {
                panic!("{:?}", p.parts)
            };
            assert_eq!(bytes(picture), PICTURE);
            assert!(
                html.contains(&format!("cid:{}", picture.content_id.as_deref().unwrap())),
                "{html}"
            );
            let files: Vec<_> = of(PartRole::Attachment)
                .iter()
                .map(|p| (p.name.clone().unwrap(), bytes(p)))
                .collect();
            assert_eq!(
                files,
                [
                    ("price list.pdf".into(), b"%PDF-1.4\n".to_vec()),
                    ("notes.txt".into(), b"First line\r\nSecond line".to_vec())
                ]
            );
        }
    });
}

#[test]
fn what_was_encrypted_leaves_as_it_came() {
    let head = "From: Ann <ann@example.org>\r\nTo: me@example.com\r\nSubject: ...\r\nMessage-ID: <secret@example.org>\r\n\
                Date: Wed, 23 Dec 2026 09:00:00 +0000\r\nMIME-Version: 1.0\r\n";
    let armor = "-----BEGIN PGP MESSAGE-----\r\n\r\nhQEMA7dGAAAAAAAAAQf/SECRETSECRET\r\n=abcd\r\n-----END PGP MESSAGE-----\r\n";
    let pgp = format!(
        "{head}Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=b\r\n\r\n\
         --b\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\r\n\
         --b\r\nContent-Type: application/octet-stream; name=encrypted.asc\r\n\r\n{armor}\r\n--b--\r\n"
    );
    let smime = format!(
        "{head}Content-Type: application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m\r\n\
         Content-Transfer-Encoding: base64\r\n\r\nMIAGCSqGSIb3DQEHA6CAMIACAQAxAAAAAAA=\r\n"
    );
    let inline = format!("{head}Content-Type: text/plain\r\n\r\n{armor}");
    run(async move {
        for original in [pgp, smime, inline] {
            let (mut b, _) = with_forwarding(Style::Folders).await;
            b.server.deliver("INBOX", original.clone());
            let all = forwarded(&mut b, 1).await;
            let raw = &all[0].1;
            let p = parse_message(raw);
            assert!(
                p.body.text.as_deref().unwrap().contains("encrypted"),
                "{}",
                text(raw)
            );
            assert!(p.body.html.is_none() && !p.body.text.unwrap().contains("BEGIN PGP"));
            let [file] = &p
                .parts
                .iter()
                .filter(|p| p.role == PartRole::Attachment)
                .collect::<Vec<_>>()[..]
            else {
                panic!("{}", text(raw))
            };
            assert_eq!(
                String::from_utf8(part_bytes(raw, &file.id).unwrap()).unwrap(),
                original
            );
        }
    });
}

#[test]
fn two_programs_do_not_send_mail_back_and_forth() {
    run(async {
        // Bob uses Postrider, too, and wants everything in his other mailbox, and that one wants it back.
        let (mut mine, _) = with_forwarding(Style::Folders).await;
        let bob = Bench::new(FakeServer::new(Style::Labels)).await;
        bob.session.store.remove_account(bob.id).await.unwrap();
        bob.session.stop_account(bob.id).await;
        let server = FakeServer::new(Style::Labels);
        let id = bob.add_account("bob@example.org", &server).await;
        bob.until("the account is here", || async {
            let scopes = bob.session.store.scopes(id).await.unwrap();
            !scopes.is_empty() && scopes.iter().all(|s| s.state.is_some())
        })
        .await;
        for to in ["me@example.com", "carol@example.net"] {
            save(
                &bob,
                "in:anywhere",
                &[RuleAction::Forward { to: to.into() }, RuleAction::Star],
            )
            .await;
        }
        mine.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
        let all = forwarded(&mut mine, 1).await;
        // The same without a header of ours, as after a server that only lets through what it knows.
        let bare = text(&all[0].1).replacen("Postrider-Forwarded: by a filter\r\n", "", 1);
        server.deliver("INBOX", all[0].1.clone());
        server.deliver("INBOX", bare.replacen("Message-ID: <", "Message-ID: <b", 1));
        bob.until("the filter was applied", || async {
            let all = server.messages("INBOX");
            all.len() == 2 && all.iter().all(|m| m.flags.contains(Flags::FLAGGED))
        })
        .await;
        bob.until("nobody works on it", || async {
            bob.session.arrivals.forwards.is_idle()
        })
        .await;
        assert!(posted(&bob).await.is_empty());
        // Whatever comes back is not sent on either.
        mine.server
            .deliver("INBOX", mail("Bob <BOB@example.org>", "Fwd: Hello", "Hi"));
        mine.server.deliver(
            "INBOX",
            mail("Me <me@example.com>", "Fwd: Fwd: Hello", "Hi"),
        );
        forwarded(&mut mine, 1).await;
        // But an ordinary message by somebody else is.
        server.deliver("INBOX", mail(ANN, "For Bob", "Hi"));
        bob.until("it is forwarded to both", || async {
            posted(&bob).await.len() == 2
        })
        .await;
    });
}

#[test]
fn a_filter_does_not_send_more_than_a_hundred_a_day() {
    run(async {
        let (mut b, rule) = with_forwarding(Style::Folders).await;
        let account = b.account();
        overnight(&b, &account, &b.server, || {
            for n in 0..MOST_A_DAY + 23 {
                b.server
                    .deliver("INBOX", mail(ANN, &format!("Letter {n}"), "Hi"));
            }
        })
        .await;
        forwarded(&mut b, MOST_A_DAY).await;
        let note = async |b: &Bench| {
            let all = crate::rules::list(&b.session).await.unwrap();
            all.into_iter()
                .find(|r| r.id == rule.id)
                .unwrap()
                .server_note
                .unwrap()
        };
        let said = note(&b).await;
        assert!(
            said.contains("at most 100 messages a day") && said.contains("23 more were not"),
            "{said}"
        );
        // Also after a restart, and until a day is over.
        b.restart().await;
        b.server.deliver("INBOX", mail(ANN, "One more", "Hi"));
        rest(&mut b).await;
        assert!(note(&b).await.contains("24 more were not"));
        assert!(posted(&b).await.is_empty());
        b.session.pass_time(DAY + 60);
        assert!(!note(&b).await.contains("a day"), "{}", note(&b).await);
        b.server.deliver("INBOX", mail(ANN, "The next day", "Hi"));
        forwarded(&mut b, 1).await;
    });
}

#[test]
fn a_message_that_is_thrown_away_at_the_same_time_is_forwarded_first() {
    run(async {
        for style in BOTH {
            for silent in [false, true] {
                let mut b =
                    Bench::new(FakeServer::new(style).with(|o| o.silent_moves = silent)).await;
                save(&b, "from:shop", &[to_bob(), RuleAction::Trash]).await;
                b.server.deliver("INBOX", mail(SHOP, "Offer", "Buy"));
                let all = forwarded(&mut b, 1).await;
                assert!(text(&all[0].1).contains("Offer"));
                assert_eq!(
                    b.server.subjects("Trash"),
                    ["Offer"],
                    "{style:?}, silent: {silent}"
                );
            }
        }
    });
}

#[test]
fn nothing_is_sent_that_the_user_does_not_want_any_more() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let store = b.session.store.clone();
        for n in 0..8 {
            let rule = save(&b, "in:anywhere", &[to_bob()]).await;
            // The user changes it while the message is on its way, or before the next attempt to get it.
            let gate = Arc::new(tokio::sync::Notify::new());
            if n < 4 {
                b.server.fault(Call::Raw, Fault::Hold(gate.clone()));
            } else {
                (0..500).for_each(|_| b.server.fault(Call::Raw, Fault::Before(ErrorKind::Network)));
            }
            let calls = b.server.count(Call::Raw);
            b.server
                .deliver("INBOX", mail(ANN, &format!("Letter {n}"), "Hi"));
            b.until("it is being fetched", || async {
                b.server.count(Call::Raw) > calls
            })
            .await;
            let other = second_account_if_missing(&b).await;
            let changed = match n % 4 {
                0 => Rule {
                    enabled: false,
                    ..rule.clone()
                },
                1 => Rule {
                    actions: vec![RuleAction::Forward {
                        to: "carol@example.net".into(),
                    }],
                    ..rule.clone()
                },
                2 => Rule {
                    account_id: Some(other),
                    ..rule.clone()
                },
                _ => rule.clone(),
            };
            if n % 4 == 3 {
                store.delete_rule(rule.id).await.unwrap();
            } else {
                crate::rules::save(&b.session, changed).await.unwrap();
            }
            gate.notify_one();
            b.server.heal();
            b.until("nobody works on it", || async {
                b.session.arrivals.forwards.is_idle()
            })
            .await;
            assert!(posted(&b).await.is_empty(), "{n}");
            store.delete_rule(rule.id).await.unwrap();
        }
        rest(&mut b).await;
    });
}

#[test]
fn it_waits_for_a_connection_however_long_that_takes() {
    run(async {
        let (mut b, _) = with_forwarding(Style::Folders).await;
        for _ in 0..500 {
            b.server.fault(Call::Raw, Fault::Before(ErrorKind::Network));
        }
        b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
        b.until("somebody has tried", || async {
            b.server.count(Call::Raw) > 2
        })
        .await;
        b.server.offline(true);
        b.restart().await;
        // A week without a connection.
        b.session.pass_time(7 * DAY);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(posted(&b).await.is_empty());
        b.server.heal();
        forwarded(&mut b, 1).await;
    });
}

/// The outbox recognises a second attempt by the Message-ID, for a month.
#[test]
fn a_second_attempt_can_always_be_recognised() {
    run(async {
        let (mut b, _) = with_forwarding(Style::Folders).await;
        // Another identity than at the first attempt.
        let account = b.session.store.account(b.id).await.unwrap();
        let mut me = account.identities[0].clone();
        me.email = "me@elsewhere.example".into();
        b.session.store.save_identity(me).await.unwrap();
        b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
        let (letter, raw) = forwarded(&mut b, 1).await.remove(0);
        assert_eq!(letter.envelope.mail_from, "me@elsewhere.example");
        let id = parse_message(&raw).headers.message_id.unwrap();
        let ours = account.email.rsplit_once('@').unwrap().1;
        assert_eq!(id.rsplit_once('@').unwrap().1, ours);

        // One that waited longer than the outbox remembers does not go out at all.
        for _ in 0..500 {
            b.server.fault(Call::Raw, Fault::Before(ErrorKind::Network));
        }
        b.server.deliver("INBOX", mail(ANN, "Hello again", "Hi"));
        b.until("somebody has tried", || async {
            b.server.count(Call::Raw) > 2
        })
        .await;
        b.server.offline(true);
        b.session.pass_time(31 * DAY);
        b.server.heal();
        b.until("nobody works on it", || async {
            b.session.arrivals.forwards.is_idle()
        })
        .await;
        assert_eq!(posted(&b).await.len(), 1);
    });
}

#[test]
fn two_filters_with_the_same_address_send_one_copy() {
    run(async {
        let (mut b, _) = with_forwarding(Style::Labels).await;
        save(
            &b,
            "from:ann",
            &[RuleAction::Forward {
                to: "BOB@example.org".into(),
            }],
        )
        .await;
        save(
            &b,
            "from:ann",
            &[RuleAction::Forward {
                to: "carol@example.net".into(),
            }],
        )
        .await;
        b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
        let all = forwarded(&mut b, 2).await;
        let mut to: Vec<_> = all
            .iter()
            .map(|(l, _)| l.envelope.rcpt_to[0].clone())
            .collect();
        to.sort();
        assert_eq!(to, ["bob@example.org", "carol@example.net"]);
        let ids: Vec<_> = all
            .iter()
            .map(|(_, raw)| parse_message(raw).headers.message_id)
            .collect();
        assert_ne!(ids[0], ids[1]);
    });
}

#[test]
fn the_user_hears_of_a_message_that_cannot_be_forwarded() {
    run(async {
        let (mut b, rule) = with_forwarding(Style::Folders).await;
        let gate = Arc::new(tokio::sync::Notify::new());
        b.server.fault(Call::Raw, Fault::Hold(gate.clone()));
        b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
        b.until("it is being fetched", || async {
            b.server.count(Call::Raw) > 0
        })
        .await;
        // Somebody deletes it for good before it has been fetched.
        b.server.delete(b.server.messages("INBOX")[0].id);
        gate.notify_one();
        b.settled().await;
        let note = async || {
            forward::held_back(&b.session)
                .await
                .unwrap()
                .remove(&rule.id)
        };
        // It may turn up somewhere else. That is over after a day.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(note().await, None);
        b.session.pass_time(DAY + 60);
        b.until("the user is told", || async {
            // Every new one is a reason to look at the others again.
            b.session.arrivals.forwards.ring(b.id);
            note()
                .await
                .is_some_and(|n| n.contains("One message could not be forwarded"))
        })
        .await;
        b.until("nobody works on it", || async {
            b.session.arrivals.forwards.is_idle()
        })
        .await;
        assert!(posted(&b).await.is_empty());
    });
}
