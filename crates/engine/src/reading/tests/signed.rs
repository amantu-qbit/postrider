//! What a signature proves, and what it does not.

use super::encrypted::{block, encrypted, key, knows, owns, picture, signed};
use super::*;
use crate::reading::{Decoded, attachment_save, decoded, forget};
use pr_crypto::pgp;
use pr_types::api::{SaveAttachmentsReq, SignatureState, Warning};

#[test]
fn a_signature_proves_only_what_it_covers() {
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (ann, eve) = (key(&b, "ann@example.org"), key(&b, "eve@example.net"));
            knows(&b, &ann).await;
            knows(&b, &eve).await;
            let subject = "Subject: Signed again\nContent-Type: text/plain; charset=utf-8; hp=\"clear\"; protected-headers=\"v1\"\n\nHonestly.";
            let page = html("<p>Look</p><img src=\"https://img.example.org/a.png\">");
            for raw in [
                signed(&b, "Subject: Fine", subject, &ann, |e| e),
                signed(&b, "Subject: Changed", &text("Pay 10 euros."), &ann, |e| {
                    e.replace("10", "9000")
                }),
                signed(&b, "Subject: Other", &text("I am Ann."), &eve, |e| e),
                signed(
                    &b,
                    "Subject: Two\nFrom: ann@example.org, boss@example.org",
                    &text("Do it."),
                    &ann,
                    |e| e,
                ),
                signed(&b, "Subject: Design", &page, &ann, |e| e),
            ] {
                b.server.deliver("INBOX", raw);
            }
            b.settled().await;
            let cases = [
                ("Fine", SignatureState::Valid, "Honestly."),
                ("Changed", SignatureState::Invalid, "Pay 9000 euros."),
                ("Other", SignatureState::Mismatch, "I am Ann."),
                ("Two", SignatureState::Mismatch, "Do it."),
            ];
            for (subject, expected, content) in cases {
                let body = shown(&b, subject).await;
                assert_eq!(
                    (body.security.signature, words(&body).as_str()),
                    (expected, content),
                    "{subject}"
                );
                assert_eq!(
                    body.security.problem.is_some(),
                    expected != SignatureState::Valid,
                    "{subject}"
                );
                assert!(!body.security.encrypted);
                // Two subjects of one message, of which the user has seen the other one: only confusing.
                assert_eq!(body.subject, None);
                assert!(body.attachments.is_empty(), "{:?}", body.attachments);
            }
            // Everybody on the way could read this one, so its pictures are like any others.
            web(&b, |_| async { Ok(Bytes::from_static(PNG)) });
            assert!(!shown(&b, "Design").await.images_loaded);
            let id = message(&b, "Design").await.id;
            assert!(read(&b, id, true).await.unwrap().images_loaded);
        }
    });
}

#[test]
fn every_piece_of_a_text_says_what_it_is() {
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
            owns(&b, &me).await;
            knows(&b, &ann).await;
            let now = b.session.now();
            let signature = pgp::sign_inline("I owe you 10 euros.", &ann, now).unwrap();
            let sealed = block(&b, "The code is 1234.", &ann, &me);
            let mails = [
                ("Alone", signature.clone()),
                (
                    "Between",
                    format!("Forwarded by Eve.\n\n{signature}\n\nMake that 9000."),
                ),
                ("Sealed", sealed.clone()),
                (
                    "Quoted",
                    format!("Can you read this?\n\n{sealed}\n\nThanks"),
                ),
            ];
            for (subject, content) in mails {
                b.server.deliver(
                    "INBOX",
                    mail(&format!("Subject: {subject}"), &text(&content)),
                );
            }
            b.settled().await;

            let alone = shown(&b, "Alone").await;
            assert_eq!(
                (alone.security.signature, words(&alone).as_str()),
                (SignatureState::Valid, "I owe you 10 euros.")
            );

            let between = shown(&b, "Between").await;
            assert_ne!(between.security.signature, SignatureState::Valid);
            let said = words(&between);
            let order = [
                "Anybody could have added this",
                "Forwarded by Eve.",
                "Signed by",
                "I owe you 10 euros.",
                "Anybody could have added this",
                "Make that 9000.",
            ];
            let mut rest = said.as_str();
            for part in order {
                let at = rest
                    .find(part)
                    .unwrap_or_else(|| panic!("{part:?} is not where it should be in\n{said}"));
                rest = &rest[at + part.len()..];
            }
            assert!(!said.contains("BEGIN PGP"));

            let sealed = shown(&b, "Sealed").await;
            assert!(sealed.security.encrypted && sealed.security.decrypted);
            assert_eq!(
                (sealed.security.signature, words(&sealed).as_str()),
                (SignatureState::Valid, "The code is 1234.")
            );
            let kept = b
                .session
                .store
                .body(sealed.message_id)
                .await
                .unwrap()
                .unwrap();
            assert!(kept.text.unwrap().contains("BEGIN PGP MESSAGE"));

            // An answer to this one would give away what is in it, which is what its sender may be after.
            let quoted = shown(&b, "Quoted").await;
            assert!(
                !quoted.html.contains("1234") && !words(&quoted).contains("BEGIN PGP"),
                "{}",
                quoted.html
            );
            assert!(
                words(&quoted).contains("Can you read this?") && words(&quoted).contains("Thanks")
            );
            assert!(!quoted.security.decrypted && quoted.security.problem.is_some());
            let [closed] = quoted.attachments.as_slice() else {
                panic!("{:?}", quoted.attachments)
            };
            assert!(closed.local && !closed.inline && closed.preview_url.is_none());
            let req = SaveAttachmentsReq {
                message_id: quoted.message_id,
                parts: vec![closed.part.clone()],
                path: None,
            };
            let saved = attachment_save(&b.session, req)
                .await
                .unwrap()
                .paths
                .remove(0);
            let block = std::fs::read(saved).unwrap();
            let context = pgp::Context {
                secret: std::slice::from_ref(&me),
                public: &|_| Vec::new(),
                from: None,
                now,
            };
            assert_eq!(
                pgp::decrypt(&block, &context).unwrap().data,
                b"The code is 1234.\r\n"
            );
            let url = format!(
                "{}/part/{}/{}",
                b.session.options.resource_base, quoted.message_id, closed.part
            );
            assert_eq!(picture(&b, &url).await.status, 404);
        }
    });
}

/// RFC 9788, 6.1: somebody who cannot read a message sends it on with his own address in it, and waits for
/// the answer that quotes it.
#[test]
fn an_answer_goes_only_to_the_people_the_author_has_named() {
    const HEAD: &str = "From: Ann <ann@example.org>\nTo: me@example.com\nCc: Bob <bob@example.net>\nSubject: The heist";
    let inside = |head: &str, mark: &str| {
        format!("{head}\nContent-Type: text/plain; charset=utf-8; {mark}\n\nAt noon.")
    };
    let emails = |list: &[Address]| {
        list.iter()
            .map(|a| a.email.clone())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let lists = |d: &Decoded| {
        let c = &d.correspondents;
        [
            emails(c.answer_to()),
            emails(&c.to),
            emails(&c.cc),
            emails(&c.added),
        ]
    };
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann, eve) = (
                key(&b, "me@example.com"),
                key(&b, "ann@example.org"),
                key(&b, "eve@example.net"),
            );
            owns(&b, &me).await;
            knows(&b, &ann).await;
            let sealed = |head: &str, inside: &str| encrypted(&b, head, inside, &ann, &me);
            let new = inside(HEAD, "hp=\"cipher\"");
            let old = inside(HEAD, "protected-headers=\"v1\"");
            let subject_only = inside("Subject: The heist", "protected-headers=\"v1\"");
            let cc = "Cc: Bob <bob@example.net>, mallory@evil.example";
            let mails = [
                sealed("Subject: Untouched\nCc: Bob <bob@example.net>", &new),
                sealed(&format!("Subject: Copied\n{cc}"), &new),
                sealed(&format!("Subject: Older\n{cc}"), &old),
                sealed(
                    "Subject: Diverted\nCc: bob@example.net\nReply-To: mallory@evil.example",
                    &new,
                ),
                sealed(
                    "Subject: Adopted\nFrom: Mallory <mallory@evil.example>\nCc: bob@example.net",
                    &new,
                ),
                sealed(&format!("Subject: Bare\n{cc}"), &subject_only),
                signed(
                    &b,
                    &format!("Subject: Signed\n{cc}"),
                    &inside(HEAD, "hp=\"clear\""),
                    &ann,
                    |e| e,
                ),
                // These prove nothing, so what they say counts no more than the headers outside.
                signed(
                    &b,
                    &format!("Subject: Unknown\n{cc}"),
                    &inside(HEAD, "hp=\"clear\""),
                    &eve,
                    |e| e,
                ),
                signed(
                    &b,
                    "Subject: Changed",
                    &inside(HEAD, "hp=\"clear\""),
                    &ann,
                    |e| e.replace("bob@example.net", "mallory@evil.example"),
                ),
            ];
            for raw in mails {
                b.server.deliver("INBOX", raw);
            }
            b.settled().await;
            let (ann, me, bob, mallory) = (
                "ann@example.org",
                "me@example.com",
                "bob@example.net",
                "mallory@evil.example",
            );
            let both = format!("{bob} {mallory}");
            let cases = [
                ("Untouched", true, [ann, me, bob, ""]),
                ("Copied", true, [ann, me, bob, mallory]),
                ("Older", true, [ann, me, bob, mallory]),
                ("Diverted", true, [ann, me, bob, mallory]),
                ("Adopted", true, [ann, me, bob, mallory]),
                ("Bare", false, [ann, me, &both, ""]),
                ("Signed", true, [ann, me, bob, mallory]),
                ("Unknown", false, [ann, me, &both, ""]),
                ("Changed", false, [ann, me, "", ""]),
            ];
            // Once they have been opened, they are all called what they are called inside.
            let diverted = b.row("Diverted").await.unwrap().id;
            let adopted = b.row("Adopted").await.unwrap().id;
            for (subject, protected, expected) in cases {
                let id = message(&b, subject).await.id;
                let d = decoded(&b.session, id).await.unwrap();
                assert_eq!(
                    (d.correspondents.protected, lists(&d)),
                    (protected, expected.map(str::to_owned)),
                    "{style:?} {subject}"
                );
                assert_eq!(
                    d.text.as_deref().map(str::trim),
                    Some("At noon."),
                    "{subject}"
                );
            }

            // What is said about answers is true for the answer that will be written.
            let answers = async |thread_id| {
                let of = |w: &Warning| {
                    if let Warning::ReplyToDiffers { address } = w {
                        Some(address.clone())
                    } else {
                        None
                    }
                };
                let all = thread(&b.session, ThreadRef { thread_id }).await.unwrap();
                all.messages[0].warnings.iter().find_map(of)
            };
            assert_eq!(answers(diverted).await, None);
            assert_eq!(answers(adopted).await.as_deref(), Some(ann));
            forget(&b.session);
            assert_eq!(answers(diverted).await.as_deref(), Some(mallory));
            assert_eq!(answers(adopted).await, None);
        }
    });
}
