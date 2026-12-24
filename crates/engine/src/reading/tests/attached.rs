//! Messages that are attached to others, and are read like them.

use super::encrypted::{encrypted, key, knows, owns, signed};
use super::files::{open, part, save};
use super::pictures::{picture, sources};
use super::*;
use crate::reading::{forget, respond_invite, sender_trust};
use pr_types::ErrorKind;
use pr_types::api::{
    AttachedMessage, InviteResponse, ReceiptPolicy, RemoteImages, RespondInviteReq, SignatureState,
    TrustSenderReq,
};

/// `mail` as a part of another message.
fn forwarded(head: &str, mail: &Bytes) -> String {
    format!(
        "Content-Type: message/rfc822\n{head}Content-Disposition: attachment\n\n{}",
        std::str::from_utf8(mail).unwrap()
    )
}

/// A letter that has nothing of its own but this.
fn around(subject: &str, mail: &Bytes) -> Bytes {
    let parts = [text("See below."), forwarded("", mail)];
    super::mail(&format!("Subject: {subject}"), &multipart("mixed", &parts))
}

/// Opens what is attached under this name.
async fn enter(b: &Bench, id: MessageId, name: &str) -> AttachedMessage {
    let body = read(b, id, false).await.unwrap();
    let a = body.attachments.iter().find(|a| a.name == name);
    let a = a.unwrap_or_else(|| panic!("no {name:?} in {:?}", body.attachments));
    let answer = open(b, (id, a.part.clone()), false).await.unwrap();
    assert!(!answer.opened && answer.warning.is_none());
    answer.message.unwrap()
}

/// The only message in the one with this subject.
async fn inner(b: &Bench, subject: &str) -> AttachedMessage {
    let m = message(b, subject).await;
    let file = m.attachments.iter().find(|a| a.name.ends_with(".eml"));
    enter(b, m.id, &file.unwrap().name).await
}

#[test]
fn an_attached_message_is_read_like_any_other() {
    let deepest = mail(
        "From: Tim <tim@corp.example>\nSubject: The first one\nDate: Mon, 1 Dec 2025 08:00:00 +0000",
        &text("It began with this."),
    );
    let page = html("<p>All of <b>it</b> <img src=\"cid:logo@example\"></p>");
    let logo = file_with(
        "Content-ID: <logo@example>\nContent-Disposition: inline; filename=\"logo.png\"",
        "image/png",
        PNG,
    );
    let middle = mail(
        "From: Bea <bea@example.net>\nTo: Ann <ann@example.org>, tim@corp.example\nCc: eve@example.net\nSubject: =?utf-8?Q?R=C3=BCckblick?=",
        &multipart(
            "mixed",
            &[
                multipart("related", &[page, logo]),
                file("plan.txt", "text/plain", b"First this, then that."),
                forwarded("", &deepest),
            ],
        ),
    );
    run(async move {
        for style in BOTH {
            let mut b = with(style, [around("Fwd", &middle)]).await;
            let outer = message(&b, "Fwd").await;
            let m = inner(&b, "Fwd").await;
            assert_ne!(m.id, outer.id);
            assert_eq!(m.subject, "R\u{fc}ckblick");
            let emails = |all: &[Address]| {
                let all: Vec<_> = all.iter().map(|a| a.email.clone()).collect();
                all.join(" ")
            };
            assert_eq!(
                (emails(&m.from), emails(&m.to), emails(&m.cc)),
                (
                    "bea@example.net".into(),
                    "ann@example.org tim@corp.example".into(),
                    "eve@example.net".into()
                )
            );
            // What its sender says: no server says when it has arrived.
            assert_eq!(m.date, Some(1_798_016_400));
            // It is always the same one.
            assert_eq!(inner(&b, "Fwd").await.id, m.id);

            let body = read(&b, m.id, false).await.unwrap();
            assert_eq!(
                (body.message_id, words(&body).as_str()),
                (m.id, "All of it")
            );
            let logo = sources(&body.html);
            assert_eq!(picture(&b, &logo[0]).await.unwrap(), PNG);
            let names: Vec<_> = body.attachments.iter().map(|a| a.name.as_str()).collect();
            assert_eq!(names, ["plan.txt", "The first one.eml"]);
            let plan = body.attachments[0].part.clone();
            save(&b, m.id, &[&plan], None).await.unwrap();
            let saved = std::fs::read(downloads(&b).join("plan.txt")).unwrap();
            assert_eq!(saved, b"First this, then that.");
            assert!(open(&b, (m.id, plan), false).await.unwrap().opened);
            assert_eq!(handed(&b).len(), 1);

            // And so on.
            let first = enter(&b, m.id, "The first one.eml").await;
            assert_eq!(first.subject, "The first one");
            let body = read(&b, first.id, false).await.unwrap();
            assert_eq!(words(&body), "It began with this.");

            // Nobody else has to know what a message is.
            assert!(handed(&b).is_empty());
            // The interface may still have it on the screen when the program was locked in between.
            forget(&b.session);
            let body = read(&b, first.id, false).await.unwrap();
            assert_eq!(words(&body), "It began with this.");
            // It is in no list, and there is nothing that could be done with it there.
            let e =
                crate::reading::source(&b.session, pr_types::api::MessageRef { message_id: m.id });
            assert_eq!(e.await.unwrap_err().kind, ErrorKind::NotFound);
            // After the next start its number means nothing.
            b.restart().await;
            assert_eq!(
                read(&b, m.id, false).await.unwrap_err().kind,
                ErrorKind::NotFound
            );
            assert_eq!(inner(&b, "Fwd").await.subject, "R\u{fc}ckblick");
        }
    });
}

#[test]
fn what_only_says_that_it_is_a_message_is_a_file() {
    let eml = |name: &str, content: &[u8]| file(name, "application/octet-stream", content);
    let real = mail("Subject: Real", &text("Hello"));
    let parts = [
        text("Files"),
        // The way most programs attach a message that was saved before.
        eml("saved.eml", &real),
        file("plain.eml", "text/plain", &real),
        eml("letter.txt", &real),
        eml("noise.eml", b"\x00\x01\x02 nothing of that kind"),
        eml("empty.eml", b""),
    ];
    run(async move {
        for style in BOTH {
            let b = with(style, [mail("Subject: Files", &multipart("mixed", &parts))]).await;
            for (name, is_message) in [
                ("saved.eml", true),
                ("plain.eml", true),
                ("letter.txt", false),
                ("noise.eml", false),
                ("empty.eml", false),
            ] {
                let answer = open(&b, part(&b, "Files", name).await, true).await.unwrap();
                assert_eq!(
                    (answer.message.is_some(), answer.opened),
                    (is_message, !is_message),
                    "{name}"
                );
            }
            assert_eq!(handed(&b).len(), 3);
        }
    });
}

#[test]
fn pictures_are_not_loaded_because_of_a_name_in_an_attached_message() {
    let page = html("<p>Look <img src=\"https://img.example.org/a.png\"></p>");
    let page = mail("Subject: Page", &page);
    run(async move {
        let mut b = with(Style::Folders, [around("Fwd", &page)]).await;
        b.server.deliver("Junk", around("Spam", &page));
        b.settled().await;
        web(&b, |_| async { Ok(PNG.into()) });
        contact(&b, "Ann", "ann@example.org").await;
        let req = TrustSenderReq {
            sender: "ann@example.org".into(),
            allow_images: true,
        };
        sender_trust(&b.session, req).await.unwrap();
        for policy in [RemoteImages::Ask, RemoteImages::Contacts] {
            set(&b, |s| s.load_remote_images = policy);
            let m = inner(&b, "Fwd").await;
            let body = read(&b, m.id, false).await.unwrap();
            assert_eq!((body.blocked_images, body.images_loaded), (1, false));
        }
        assert!(asked(&b).is_empty());
        // The user wants to see them.
        let m = inner(&b, "Fwd").await;
        let body = read(&b, m.id, true).await.unwrap();
        assert_eq!((body.blocked_images, body.images_loaded), (0, true));
        assert_eq!(picture(&b, &sources(&body.html)[0]).await.unwrap(), PNG);
        assert_eq!(asked(&b), ["GET https://img.example.org/a.png"]);

        set(&b, |s| s.load_remote_images = RemoteImages::Always);
        for (subject, loaded) in [("Fwd", true), ("Spam", false)] {
            let m = inner(&b, subject).await;
            let body = read(&b, m.id, false).await.unwrap();
            assert_eq!(body.images_loaded, loaded, "{subject}");
        }
    });
}

#[test]
fn an_attached_message_can_be_signed_or_encrypted_itself() {
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
            owns(&b, &me).await;
            knows(&b, &ann).await;
            let secret =
                html("The code is <b>1234</b>.<img src=\"https://img.example.org/a.png\">");
            let secret = encrypted(&b, "Subject: ...", &secret, &ann, &me);
            let proof = signed(&b, "Subject: Proof", &text("I did it."), &ann, |s| s);
            let forged = signed(&b, "Subject: Forged", &text("I did it."), &ann, |s| {
                s.replace("did it", "did not")
            });
            for (subject, mail) in [("A", secret), ("B", proof), ("C", forged)] {
                b.server.deliver("INBOX", around(subject, &mail));
            }
            b.settled().await;

            let m = inner(&b, "A").await;
            // Not even if the user asks for it: the address could repeat what the text says.
            let body = read(&b, m.id, true).await.unwrap();
            assert_eq!(words(&body), "The code is 1234.");
            assert!(body.security.encrypted && body.security.decrypted);
            assert_eq!(body.security.signature, SignatureState::Valid);
            assert_eq!((body.blocked_images, body.images_loaded), (1, false));
            // In the message around it there is still nothing of it.
            assert!(!shown(&b, "A").await.html.contains("1234"));

            for (subject, state) in [("B", SignatureState::Valid), ("C", SignatureState::Invalid)] {
                let m = inner(&b, subject).await;
                let body = read(&b, m.id, false).await.unwrap();
                assert_eq!(body.security.signature, state, "{subject}");
                assert!(!body.security.encrypted);
            }
        }
    });
}

#[test]
fn what_came_in_an_encrypted_message_stays_as_private_as_that() {
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
            owns(&b, &me).await;
            let page = html("<p>At noon.</p><img src=\"https://img.example.org/a.png\">");
            let page = mail("Subject: The heist", &page);
            let parts = multipart("mixed", &[text("See below."), forwarded("", &page)]);
            let raw = encrypted(&b, "Subject: ...", &parts, &ann, &me);
            b.server.deliver("INBOX", raw);
            b.settled().await;
            set(&b, |s| s.load_remote_images = RemoteImages::Always);
            web(&b, |_| async { Ok(PNG.into()) });

            let outer = message(&b, "...").await;
            let m = enter(&b, outer.id, "The heist.eml").await;
            let body = read(&b, m.id, true).await.unwrap();
            assert_eq!(words(&body), "At noon.");
            // It was encrypted on its way to here, and that is what counts.
            assert!(body.security.encrypted && body.security.decrypted);
            assert_eq!((body.blocked_images, body.images_loaded), (1, false));
            assert!(asked(&b).is_empty());
            // Nobody has signed what is in there as a message of its own.
            assert_eq!(body.security.signature, SignatureState::None);
            assert!(b.session.store.part(outer.id, "2").await.unwrap().is_none());
        }
    });
}

#[test]
fn nobody_hears_that_an_attached_message_was_opened() {
    let calendar = "Content-Type: text/calendar; charset=utf-8; method=REQUEST\n\n\
        BEGIN:VCALENDAR\nPRODID:-//Example//EN\nVERSION:2.0\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:42@example.org\n\
        DTSTAMP:20261201T080000Z\nDTSTART:20270102T090000Z\nDTEND:20270102T100000Z\nSUMMARY:Planning\n\
        ORGANIZER;CN=Ann:mailto:ann@example.org\nATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.com\n\
        END:VEVENT\nEND:VCALENDAR\n";
    let invitation = mail(
        "Return-Path: <ann@example.org>\nSubject: Planning\nDisposition-Notification-To: ann@example.org",
        &multipart(
            "alternative",
            &[text("You are invited."), calendar.to_owned()],
        ),
    );
    run(async move {
        let b = with(Style::Folders, [around("Fwd", &invitation)]).await;
        set(&b, |s| s.send_read_receipts = ReceiptPolicy::Always);
        let m = inner(&b, "Fwd").await;
        let body = read(&b, m.id, false).await.unwrap();
        let invite = body.invite.unwrap();
        assert_eq!(
            (invite.title.as_str(), invite.method.as_str()),
            ("Planning", "PUBLISH")
        );
        let req = RespondInviteReq {
            calendar_id: None,
            message_id: m.id,
            response: InviteResponse::Accepted,
            comment: None,
        };
        assert!(respond_invite(&b.session, req).await.is_err());
        assert!(posted(&b).await.is_empty());
    });
}
