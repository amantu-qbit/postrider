//! Who wrote a message, and what to say if that is doubtful.

use super::*;
use crate::reading::warnings::{self, People};
use pr_types::api::{MessageRef, Warning};
use pr_types::{Flags, MessageHeaders};

fn said(warnings: &[Warning]) -> Vec<String> {
    let one = |w: &Warning| match w {
        Warning::ForgedSender => "forged".to_owned(),
        Warning::MarkedPhishing => "phishing".to_owned(),
        Warning::LookalikeDomain { resembles } => format!("looks like {resembles}"),
        Warning::MisleadingName { claimed } => format!("claims to be {claimed}"),
        Warning::ReplyToDiffers { address } => format!("answers go to {address}"),
        Warning::FirstContact => "first".to_owned(),
    };
    warnings.iter().map(one).collect()
}

/// The people this user has to do with.
async fn acquainted(b: &Bench) {
    contact(b, "Anna Bergmann", "anna.bergmann@hartmann-bau.de").await;
    contact(b, "Karin Lindström", "praxis@lindstroem.example").await;
    contact(b, "PayPal", "service@paypal.com").await;
    contact(b, "Maria", "maria@northwind.example").await;
    contact(b, "Support", "support@hoster.example").await;
    contact(b, "Jonas Weber", "jw@gmail.com").await;
    wrote_to(b, "rust-users@lists.example.org").await;
}

#[test]
fn realistic_senders() {
    let list = "\nTo: rust-users@lists.example.org\nList-Id: Rust users <rust-users.lists.example.org>\nList-Post: <mailto:rust-users@lists.example.org>";
    let from_list = |spf: &str| {
        format!(
            "From: Tim <tim@corp.example>{list}\n{}",
            verdict(&format!(
                "spf=pass smtp.mailfrom={spf}; dkim=fail header.d=corp.example; dmarc=fail header.from=corp.example"
            ))
        )
    };
    let cases: Vec<(String, &[&str])> = vec![
        // ── Somebody known ──
        ("From: Anna Bergmann <anna.bergmann@hartmann-bau.de>".into(), &[]),
        (format!("From: Anna Bergmann <anna.bergmann@hartmann-bau.de>\n{}", verdict("dmarc=pass header.from=hartmann-bau.de")), &[]),
        (format!("From: Anna Bergmann <anna.bergmann@hartmann-bau.de>\n{}", verdict("spf=softfail; dkim=none; dmarc=fail header.from=hartmann-bau.de")), &["forged"]),
        // Another server may say what it wants.
        ("From: Anna Bergmann <anna.bergmann@hartmann-bau.de>\nAuthentication-Results: evil.example; dmarc=fail header.from=hartmann-bau.de".into(), &[]),
        ("From: PayPal <service@paypal.com>".into(), &[]),
        // ── The name of somebody known ──
        ("From: Anna Bergmann <office.mail2931@freemail.example>".into(), &["claims to be Anna Bergmann"]),
        ("From: \"BERGMANN, Anna\" <ceo@urgent-payments.example>".into(), &["claims to be BERGMANN, Anna"]),
        ("From: Karin Lindstrom <x7@mail.example>".into(), &["claims to be Karin Lindstrom"]),
        ("From: Jonas Weber <chef@web.de>".into(), &["claims to be Jonas Weber"]),
        ("From: Anna Bergmann <office.2931@gmail.com>\nList-Id: <news.gmail.com>\nAuto-Submitted: auto-generated".into(), &["claims to be Anna Bergmann"]),
        ("From: PayPal <noreply-team@pp-mail.example>\nReply-To: PayPal <service@paypal.com>".into(), &[]),
        ("From: PayPal <team@pp-mail.example>".into(), &["claims to be PayPal"]),
        // ── The same name, and nothing wrong with it. They have not written before, that is all ──
        ("From: Anna Bergmann <anna.bergmann84@gmail.com>".into(), &["first"]),
        ("From: Karin Lindström <karin.lindstroem@posteo.de>".into(), &["first"]),
        ("From: Anna Bergmann <a.b@service.hartmann-bau.de>".into(), &["first"]),
        ("From: Anna Bergmann <ab@hartmann-bau.com>".into(), &["first"]),
        ("From: PayPal <service@paypal.de>".into(), &["first"]),
        ("From: Maria <maria@somewhere.example>".into(), &["first"]),
        ("From: Support <support@another-shop.example>".into(), &["first"]),
        ("From: Anna Bergmann <notifications@github.com>\nList-Id: x/y <y.x.github.com>".into(), &[]),
        ("From: \"Anna Bergmann (Planner)\" <no-reply@planner.example>".into(), &[]),
        ("From: Bernd Bergmann <bernd@bergmann.example>".into(), &["first"]),
        ("From: Me <x@another.example>".into(), &["first"]),
        // ── An address as a name ──
        ("From: \"anna.bergmann@hartmann-bau.de\" <x91@mailer.example>".into(), &["claims to be anna.bergmann@hartmann-bau.de"]),
        ("From: \"Anna Bergmann <anna.bergmann@hartmann-bau.de>\" <x91@mailer.example>".into(), &["claims to be anna.bergmann@hartmann-bau.de"]),
        ("From: \"security@bank.example\" <security@mail.bank.example>".into(), &["first"]),
        ("From: \"info@bank.example\" <info@bank.example>".into(), &["first"]),
        ("From: \"'anna@corp.example' via Team\" <team@groups.example>\nList-Id: <team.groups.example>".into(), &[]),
        ("From: \"anna@corp.example via Team\" <team.0815@gmail.com>\nList-Id: <team.gmail.com>".into(), &["claims to be anna@corp.example"]),
        ("From: \"anna@corp.example\" <anna=corp.example@forwarder.example>".into(), &[]),
        // Anybody can write such lines. They are no excuse for the address of somebody else.
        ("From: \"service@bank.example\" <x81@cheap.example>\nList-Id: <7d1.cheap.example>\nList-Unsubscribe: <https://cheap.example/u>\nAuto-Submitted: auto-generated".into(), &["claims to be service@bank.example"]),
        ("From: \"Meet us @ the.fair\" <info@fair.example>".into(), &["first"]),
        // ── Domains that look like one of theirs ──
        ("From: Rechnung <rechnung@hartman-bau.de>".into(), &["looks like hartmann-bau.de"]),
        ("From: Service <service@paypa1.com>".into(), &["looks like paypal.com"]),
        ("From: Service <service@xn--pypal-4ve.com>".into(), &["looks like paypal.com"]),
        ("From: Service <service@paypal.com.verify-login.example>".into(), &["looks like paypal.com"]),
        ("From: PayPal <service@paypall.com>".into(), &["looks like paypal.com", "claims to be PayPal"]),
        ("From: Bau <info@hartmann-hausbau.de>".into(), &["first"]),
        ("From: Shop <info@paypal-communication.com>".into(), &["first"]),
        ("From: Somebody <somebody@ymail.com>".into(), &["first"]),
        // Somebody who uses the user's own domain with another letter in it.
        ("From: IT <it@examp1e.com>".into(), &["looks like example.com"]),
        // ── Domains that look like one that everybody knows ──
        ("From: Pay <pay@xn--80ak6aa92e.example>".into(), &["looks like apple"]),
        ("From: Рау <pay@аррӏе.example>".into(), &["looks like apple"]),
        ("From: Films <info@netf1ix.example>".into(), &["looks like netflix"]),
        ("From: Bank <service@chase.com.sign-in.example>".into(), &["looks like chase.com"]),
        ("From: Shop <shop@соре.example>".into(), &["looks like cope.example"]),
        // ── Other letters are no reason for a warning ──
        ("From: ада <ада@пошта.example>".into(), &["first"]),
        ("From: Shop <info@магазин.example>".into(), &["first"]),
        ("From: 田中 <tanaka@メール.example>".into(), &["first"]),
        ("From: Jürgen <jürgen@müller.example>".into(), &["first"]),
        // ── Answers that go elsewhere ──
        ("From: Tom <tom@corp.example>\nReply-To: tom@other.example".into(), &["answers go to tom@other.example"]),
        ("From: Tom <tom@corp.example>\nReply-To: tom@corp.example, x@other.example".into(), &["answers go to x@other.example"]),
        ("From: Tom <tom@corp.example>\nReply-To: tickets@help.corp.example".into(), &[]),
        ("From: Tom <tom@corp.example>\nReply-To: me@example.com".into(), &[]),
        ("From: Tom <tom@corp.example>\nReply-To: anna.bergmann@hartmann-bau.de".into(), &[]),
        ("From: News <news@corp.example>\nReply-To: shop@other.example\nList-Unsubscribe: <https://corp.example/u>".into(), &[]),
        ("From: Tim <tim@corp.example>\nReply-To: list@other.example\nList-Id: <list.other.example>".into(), &[]),
        // ── Lists break signatures ──
        (from_list("lists.example.org"), &[]),
        // The headers of a list are easy to forge, its server is not.
        (from_list("evil.example"), &["forged"]),
        // A list the user has nothing to do with.
        (from_list("lists.example.org").replace("rust-users", "scam"), &["forged"]),
        // ── The user ──
        (format!("From: Me <me@example.com>\n{}", verdict("dmarc=fail header.from=example.com")), &["forged"]),
        (format!("From: Me <me@example.com>\n{}", verdict("dmarc=pass header.from=example.com")), &[]),
        ("From: Me <me@example.com>".into(), &[]),
        // ── Nobody ──
        ("From: ".into(), &[]),
        ("From: undisclosed-recipients:;".into(), &[]),
        (format!("From: {} <x@y.example>", "Ann ".repeat(5000)), &["first"]),
    ];
    run(async move {
        let server = FakeServer::new(Style::Folders);
        for (n, (head, _)) in cases.iter().enumerate() {
            server.deliver(
                "INBOX",
                mail(&format!("Subject: Case {n}\n{head}"), &text("Hello")),
            );
        }
        let b = Bench::new(server).await;
        checks_senders(&b);
        acquainted(&b).await;
        let mut wrong = Vec::new();
        for (n, (head, expected)) in cases.iter().enumerate() {
            let m = message(&b, &format!("Case {n}")).await;
            if said(&m.warnings) != *expected {
                wrong.push(format!(
                    "{}\n  is said to be {:?} instead of {expected:?}",
                    head.chars().take(300).collect::<String>(),
                    said(&m.warnings)
                ));
            }
            let own = head.contains("dmarc=pass header.from=example.com");
            assert_eq!(m.outgoing, own, "{head}");
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

#[test]
fn what_the_server_thinks_of_a_message_is_passed_on() {
    let m = empty();
    let h = MessageHeaders::default();
    assert_eq!(
        said(&warnings::of(
            &m,
            &h,
            &[],
            Flags::PHISHING,
            &People::default()
        )),
        ["phishing"]
    );
    assert!(
        warnings::of(
            &Message {
                outgoing: true,
                ..m
            },
            &h,
            &[],
            Flags::PHISHING,
            &People::default()
        )
        .is_empty()
    );
}

fn empty() -> Message {
    Message {
        id: MessageId(1),
        thread_id: pr_types::ThreadId(1),
        account_id: pr_types::AccountId(1),
        from: Address::new(None, "ann@example.org"),
        also_from: Vec::new(),
        sender: None,
        reply_to: Vec::new(),
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        date: 0,
        subject: String::new(),
        snippet: String::new(),
        unread: false,
        starred: false,
        answered: false,
        forwarded: false,
        outgoing: false,
        size: 0,
        mailbox_ids: Vec::new(),
        attachments: Vec::new(),
        auth: Default::default(),
        warnings: Vec::new(),
        security: Default::default(),
        unsubscribe: None,
        invite: None,
        receipt_to: None,
        body_ready: false,
        outbox: None,
    }
}

#[test]
fn a_new_contact_counts_at_once() {
    run(async {
        let head = "Subject: Hi\nFrom: Rechnung <rechnung@hartman-bau.de>";
        let b = with(Style::Folders, [mail(head, &text("Hello"))]).await;
        assert_eq!(said(&message(&b, "Hi").await.warnings), ["first"]);
        contact(&b, "Hartmann", "info@hartmann-bau.de").await;
        assert_eq!(
            said(&message(&b, "Hi").await.warnings),
            ["looks like hartmann-bau.de"]
        );
        // Two companies with almost the same name do exist.
        wrote_to(&b, "rechnung@hartman-bau.de").await;
        assert!(message(&b, "Hi").await.warnings.is_empty());
    });
}

#[test]
fn a_first_message_is_noticed_and_a_second_one_is_not() {
    run(async {
        for style in BOTH {
            let mut b = with(
                style,
                [
                    mail("Subject: Offer\nFrom: Tom <tom@corp.example>\nMessage-ID: <offer@corp.example>", &text("Hello")),
                    mail("Subject: News\nFrom: News <news@corp.example>\nList-Unsubscribe: <https://corp.example/u>", &text("Hello")),
                    mail("Subject: Known\nFrom: Anna <anna@hartmann-bau.de>", &text("Hello")),
                ],
            )
            .await;
            contact(&b, "Anna", "anna@hartmann-bau.de").await;
            assert_eq!(said(&message(&b, "Offer").await.warnings), ["first"]);
            for quiet in ["News", "Known"] {
                assert!(message(&b, quiet).await.warnings.is_empty(), "{quiet}");
            }
            // Twice in one conversation: the first one is still the first.
            b.server.deliver(
                "INBOX",
                mail(
                    "Subject: Re: Offer\nIn-Reply-To: <offer@corp.example>\nReferences: <offer@corp.example>\n\
                     From: Tom <tom@corp.example>",
                    &text("Did you get this?"),
                ),
            );
            b.settled().await;
            let both = conversation(&b, "Offer").await.messages;
            let both: Vec<_> = both.iter().map(|m| said(&m.warnings)).collect();
            assert_eq!(both, [vec!["first"], vec![]]);
            b.server.deliver(
                "INBOX",
                mail(
                    "Subject: Again\nFrom: Tom <tom@corp.example>",
                    &text("Hello"),
                ),
            );
            b.settled().await;
            assert!(message(&b, "Again").await.warnings.is_empty());
        }
    });
}

#[test]
fn decisions_about_senders_are_stored_and_announced() {
    use crate::reading::{sender_block, sender_list, sender_trust};
    use pr_types::api::{BlockSenderReq, TrustSenderReq};
    run(async {
        let mut b = Bench::idle(FakeServer::new(Style::Folders)).await;
        let trust = |sender: &str, allow_images| TrustSenderReq {
            sender: sender.into(),
            allow_images,
        };
        let block = |sender: &str, blocked| BlockSenderReq {
            sender: sender.into(),
            blocked,
        };
        sender_trust(&b.session, trust("Ann@Example.org", true))
            .await
            .unwrap();
        b.event("contacts changed", |e| {
            matches!(e, AppEvent::ContactsChanged).then_some(())
        })
        .await;
        sender_block(&b.session, block("@spam.example", true))
            .await
            .unwrap();
        b.event("contacts changed", |e| {
            matches!(e, AppEvent::ContactsChanged).then_some(())
        })
        .await;
        let all = |list: Vec<pr_types::api::SenderEntry>| {
            list.into_iter()
                .map(|e| (e.sender, e.blocked, e.allow_images))
                .collect::<Vec<_>>()
        };
        let list = all(sender_list(&b.session).await.unwrap());
        assert_eq!(
            list,
            [
                ("@spam.example".into(), true, false),
                ("ann@example.org".into(), false, true)
            ]
        );
        for wrong in ["", "ann", "@", "ann@", "@@example.org"] {
            let e = sender_trust(&b.session, trust(wrong, true))
                .await
                .unwrap_err();
            assert_eq!(e.kind, pr_types::ErrorKind::Invalid, "{wrong}");
        }
        sender_trust(&b.session, trust("ann@example.org", false))
            .await
            .unwrap();
        sender_block(&b.session, block("@spam.example", false))
            .await
            .unwrap();
        assert!(sender_list(&b.session).await.unwrap().is_empty());
    });
}

#[test]
fn whoever_forges_a_sender_offers_no_way_to_unsubscribe() {
    run(async {
        let head = |result: &str| {
            format!(
                "Subject: {result}\nFrom: Shop <shop@corp.example>\nList-Unsubscribe: <https://corp.example/u>\n{}",
                verdict(&format!("dmarc={result} header.from=corp.example"))
            )
        };
        let b = with(
            Style::Folders,
            [
                mail(&head("pass"), &text("Hi")),
                mail(&head("fail"), &text("Hi")),
            ],
        )
        .await;
        checks_senders(&b);
        assert!(message(&b, "pass").await.unsubscribe.is_some());
        let forged = message(&b, "fail").await;
        assert!(forged.unsubscribe.is_none());
        let e = crate::reading::unsubscribe(
            &b.session,
            MessageRef {
                message_id: forged.id,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(e.kind, pr_types::ErrorKind::Invalid);
        assert!(asked(&b).is_empty() && posted(&b).await.is_empty());
    });
}

#[test]
fn links_of_a_confirmed_sender_may_show_their_own_address() {
    let service =
        "List-Unsubscribe: <mailto:out@shop.example>, <https://u1.ct.sendgrid.net/u?x=1>\n";
    let cases = [
        // Who, what the server says, and whether the link is opened without a question.
        ("shop.example", "dmarc=pass header.from=shop.example", true),
        ("shop.example", "dkim=pass header.d=mail.shop.example", true),
        // Whoever counts the readers for them has signed.
        ("shop.example", "dkim=pass header.d=sendgrid.net", false),
        ("shop.example", "spf=pass smtp.mailfrom=shop.example", false),
        (
            "shop.example",
            "dkim=pass header.d=shop.example; dmarc=fail header.from=shop.example",
            false,
        ),
        // Everybody can have an address there …
        ("gmail.com", "dmarc=pass header.from=gmail.com", false),
        // … or could have taken over the mailbox of a colleague.
        ("example.com", "dmarc=pass header.from=example.com", false),
    ];
    run(async move {
        let written = |n: usize, domain: &str, more: &str, result: &str| {
            let head = format!("Subject: Case {n}\nFrom: News <news@{domain}>");
            mail(&format!("{head}\n{more}{}", verdict(result)), &text("Hi"))
        };
        let mails = cases.iter().enumerate();
        let mails = mails.map(|(n, (domain, result, _))| written(n, domain, service, result));
        // The same without that service: somebody has written a comment, and the shop passes it on.
        let comment = cases.len();
        let (domain, result, _) = cases[0];
        let mails = mails.chain([written(comment, domain, "", result)]);
        let b = with(Style::Folders, mails).await;
        let click = async |n: usize, domain: &str| {
            let req = pr_types::api::OpenUrlReq {
                url: "https://u1.ct.sendgrid.net/ls/click?upn=1".into(),
                text: Some(format!("www.{domain}")),
                message_id: Some(message(&b, &format!("Case {n}")).await.id),
                confirmed: false,
            };
            crate::links::open_url(&b.session, req)
                .await
                .unwrap()
                .opened
        };
        // Until it is known which lines are from the user's own server, nobody is confirmed.
        assert!(!click(0, "shop.example").await);
        checks_senders(&b);
        for (n, (domain, result, expected)) in cases.into_iter().enumerate() {
            assert_eq!(click(n, domain).await, expected, "{result}");
        }
        assert!(!click(0, "bank.example").await);
        assert!(!click(comment, "shop.example").await);
    });
}
