//! Signed and encrypted mail, from the server to the screen, and to nowhere else.

use super::*;
use crate::keys;
use crate::reading::{
    attachment_open, attachment_save, copy_part, decoded, export, file_name, forget, resource,
    respond_invite, source,
};
use crate::testing::INBOX;
use pr_crypto::pgp::{self, Recipients, SecretKey};
use pr_store::{BodyText, Outgoing, OutgoingCopy};
use pr_types::api::{
    CryptoScheme, ExportReq, ImportKeyReq, InviteResponse, KeyRef, ListReq, MessageRef,
    OpenAttachmentReq, RecipientCheckReq, RespondInviteReq, SaveAttachmentsReq, SignatureState,
};
use pr_types::{Envelope, ErrorKind, PartRole, Secret};
use tokio::io::AsyncWriteExt;

/// Protects private keys on their way into the store.
const PASSWORD: &str = "only for the way here";

pub(super) fn key(b: &Bench, email: &str) -> SecretKey {
    SecretKey::generate(Some("Somebody"), email, None, b.session.now() - 86_400).unwrap()
}

async fn import(b: &Bench, text: impl Into<Secret>, password: Option<&str>) {
    let req = ImportKeyReq {
        text: Some(text.into()),
        path: None,
        password: password.map(Into::into),
    };
    assert_eq!(keys::import(&b.session, req).await.unwrap().skipped, 0);
}
/// The user has got the public key of somebody.
pub(super) async fn knows(b: &Bench, key: &SecretKey) {
    import(b, key.public().to_armored().unwrap(), None).await;
}
pub(super) async fn owns(b: &Bench, key: &SecretKey) {
    import(
        b,
        key.to_armored(&Secret::from(PASSWORD).into_inner())
            .unwrap(),
        Some(PASSWORD),
    )
    .await;
}

/// As signatures and encryption need it.
fn crlf(entity: &str) -> String {
    format!("{}\r\n", entity.replace("\r\n", "\n").replace('\n', "\r\n"))
}

pub(super) fn block(b: &Bench, content: &str, from: &SecretKey, to: &SecretKey) -> String {
    let to = Recipients {
        own: from.public(),
        others: &[to.public()],
    };
    pgp::encrypt(crlf(content).as_bytes(), &to, Some(from), b.session.now()).unwrap()
}

/// PGP/MIME.
pub(super) fn encrypted(
    b: &Bench,
    head: &str,
    entity: &str,
    from: &SecretKey,
    to: &SecretKey,
) -> Bytes {
    let version = "Content-Type: application/pgp-encrypted\n\nVersion: 1".to_owned();
    let data = format!(
        "Content-Type: application/octet-stream\n\n{}",
        block(b, entity, from, to)
    );
    mail(
        head,
        &multipart(
            "encrypted; protocol=\"application/pgp-encrypted\"",
            &[version, data],
        ),
    )
}

/// PGP/MIME. `change` is what somebody does to it afterwards.
pub(super) fn signed(
    b: &Bench,
    head: &str,
    entity: &str,
    by: &SecretKey,
    change: impl FnOnce(String) -> String,
) -> Bytes {
    // Without the line end that belongs to the boundary.
    let entity = entity.replace('\n', "\r\n");
    let signature = pgp::sign_detached(entity.as_bytes(), by, b.session.now()).unwrap();
    let signature = format!(
        "Content-Type: application/pgp-signature\n\n{}",
        signature.armored
    );
    mail(
        head,
        &multipart(
            "signed; protocol=\"application/pgp-signature\"; micalg=pgp-sha512",
            &[change(entity), signature],
        ),
    )
}

/// What the address of a picture leads to.
pub(super) async fn picture(b: &Bench, url: &str) -> crate::Resource {
    resource(
        &b.session,
        url.strip_prefix(&b.session.options.resource_base).unwrap(),
    )
    .await
}

async fn state(b: &Bench, subject: &str) -> SignatureState {
    shown(b, subject).await.security.signature
}

#[test]
fn what_was_encrypted_is_shown_and_goes_nowhere_else() {
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
            owns(&b, &me).await;
            knows(&b, &ann).await;
            // The most trusted sender there is.
            contact(&b, "Ann", "ann@example.org").await;
            set(&b, |s| {
                s.load_remote_images = pr_types::api::RemoteImages::Always
            });
            web(&b, |_| async { Ok(Bytes::from_static(PNG)) });

            let page = "<p>At <b>noon</b> by the lake.</p><img src=\"https://img.example.org/a.png\"><img src=\"cid:map\">";
            let related = [
                html(page),
                file_with(
                    "Content-ID: <map>\nContent-Disposition: inline; filename=map.png",
                    "image/png",
                    PNG,
                ),
            ];
            let parts = [
                multipart("related", &related),
                file("plan.pdf", "application/pdf", b"%PDF-1.4 the plan"),
            ];
            let inside = multipart("mixed; hp=\"cipher\"; protected-headers=\"v1\"", &parts);
            let raw = encrypted(
                &b,
                "Subject: ...",
                &format!("Subject: The heist\n{inside}"),
                &ann,
                &me,
            );
            b.server.deliver("INBOX", raw);
            b.settled().await;

            // As far as it is known without opening it.
            let m = message(&b, "...").await;
            assert!(
                m.security.encrypted && !m.security.decrypted,
                "{:?}",
                m.security
            );
            assert_eq!(
                (m.security.scheme, m.subject.as_str()),
                (Some(CryptoScheme::OpenPgp), "...")
            );

            let body = read(&b, m.id, true).await.unwrap();
            assert_eq!(body.subject.as_deref(), Some("The heist"));
            assert!(
                words(&body).contains("At noon by the lake."),
                "{}",
                body.html
            );
            assert!(body.security.encrypted && body.security.decrypted);
            assert_eq!(body.security.signature, SignatureState::Valid);
            assert!(
                body.security
                    .signer
                    .as_deref()
                    .unwrap()
                    .contains("ann@example.org")
            );
            // Whoever loads a picture tells its server what the text says (EFAIL).
            assert!(
                !body.images_loaded && !body.html.contains("img.example.org"),
                "{}",
                body.html
            );
            assert_eq!(body.blocked_images, 1);
            assert!(asked(&b).is_empty());

            // The map is a part of the text.
            let names: Vec<_> = body
                .attachments
                .iter()
                .map(|a| (a.name.as_str(), a.inline, a.local))
                .collect();
            assert_eq!(names, [("plan.pdf", false, true)]);
            let base = format!("{}/part/", b.session.options.resource_base);
            let at = body.html.find(&base).unwrap();
            let url = body.html[at..].split('"').next().unwrap();
            assert_eq!(picture(&b, url).await.body, PNG);

            // The conversation knows it now, too, until it is forgotten. Lists know what it is about.
            named(&b, "The heist").await;
            let after = message(&b, "The heist").await;
            assert!(after.security.decrypted);
            assert_eq!(after.attachments, body.attachments);
            assert_eq!(after.subject, "The heist");

            let plan = body.attachments[0].part.clone();
            let req = SaveAttachmentsReq {
                message_id: m.id,
                parts: vec![plan.clone()],
                path: None,
            };
            let saved = attachment_save(&b.session, req).await.unwrap();
            assert_eq!(
                std::fs::read(&saved.paths[0]).unwrap(),
                b"%PDF-1.4 the plan"
            );
            let req = OpenAttachmentReq {
                message_id: m.id,
                part: plan,
                confirmed: true,
            };
            attachment_open(&b.session, req).await.unwrap();
            assert_eq!(std::fs::read(&handed(&b)[0]).unwrap(), b"%PDF-1.4 the plan");

            // Nothing else of it in the store, the index or the list, and nothing on its way to a server.
            let store = &b.session.store;
            let kept = store.body(m.id).await.unwrap().unwrap_or_default();
            assert_eq!(
                (kept.text.unwrap_or_default().trim(), kept.html),
                ("", None)
            );
            let stored = store.message(m.id).await.unwrap();
            assert_eq!(stored.headers.subject, "...");
            assert!(!format!("{:?}", stored.headers).contains("heist"));
            assert!(
                !format!("{:?}", stored.parts).contains("plan"),
                "{:?}",
                stored.parts
            );
            for part in &decoded(&b.session, m.id).await.unwrap().parts {
                assert!(store.part(m.id, &part.id).await.unwrap().is_none());
            }
            let row = b.row("The heist").await.unwrap();
            assert!(!format!("{row:?}").contains("noon") && !format!("{row:?}").contains("plan"));
            let source = source(&b.session, MessageRef { message_id: m.id })
                .await
                .unwrap()
                .source;
            assert!(source.contains("BEGIN PGP MESSAGE") && !source.contains("heist"));
            let to = export(
                &b.session,
                ExportReq {
                    message_id: m.id,
                    path: None,
                },
            )
            .await
            .unwrap()
            .paths
            .remove(0);
            assert!(
                !to.contains("heist") && !std::fs::read_to_string(to).unwrap().contains("noon")
            );

            forget(&b.session);
            assert!(b.session.reading.recent.get(&m.id).is_none());
            let after = message(&b, "The heist").await;
            assert!(!after.security.decrypted && after.security.encrypted);
            assert!(!format!("{after:?}").contains("plan.pdf"));
        }
    });
}

/// Until a list calls a conversation so.
async fn named(b: &Bench, subject: &str) {
    b.until(subject, || async { b.row(subject).await.is_some() })
        .await;
}

/// The inbox as the interface asks for it.
async fn on_the_screen(b: &Bench) -> Vec<String> {
    let req = ListReq {
        view: INBOX,
        offset: 0,
        limit: 50,
        preview: false,
    };
    let page = crate::lists::list(&b.session, req).await.unwrap();
    page.items.into_iter().map(|row| row.subject).collect()
}

#[test]
fn a_list_says_what_encrypted_messages_are_about() {
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
            let (other, bob) = (key(&b, "me@example.com"), key(&b, "bob@example.org"));
            owns(&b, &me).await;
            let sealed = |outside: &str, inside: &str, from: &SecretKey, to: &SecretKey| {
                let inside = format!("Subject: {inside}\n{}", text("At noon."));
                let inside = inside.replacen(
                    "text/plain;",
                    "text/plain; hp=\"cipher\"; protected-headers=\"v1\";",
                    1,
                );
                encrypted(&b, outside, &inside, from, to)
            };
            // The third one is for a key that is not here.
            let mails = [
                sealed("Subject: [...]", "The heist", &ann, &me),
                sealed("Subject: [...]", "Lunch", &ann, &me),
                sealed("Subject: ...", "The getaway", &bob, &other),
                sealed("Subject: Tuesday", "Wednesday", &ann, &me),
            ];
            let now = b.session.now();
            for (raw, minutes) in mails.into_iter().zip([4, 3, 2, 1]) {
                b.server.deliver_at("INBOX", raw, now - minutes * 60);
            }
            b.settled().await;
            let closed = ["Tuesday", "...", "[...]", "[...]"];
            assert_eq!(b.inbox().await, closed);

            // Nobody has opened any of them. Their texts may still be on the way, and when they arrive, the interface
            // asks for the list again.
            assert_eq!(on_the_screen(&b).await, closed);
            let open = ["Tuesday", "...", "Lunch", "The heist"];
            let seen = || b.session.reading.sealed.seen();
            b.until("those that can be opened were", || async {
                on_the_screen(&b).await == open && seen() == 3
            })
            .await;
            // They do not take the place of what the user reads.
            let id = id_of(&b, "The heist").await;
            assert!(b.session.reading.recent.get(&id).is_none());
            // And they are not opened again and again.
            for _ in 0..3 {
                on_the_screen(&b).await;
            }
            assert_eq!(seen(), 3);

            // What leaves the program is as it was.
            assert_eq!(
                b.session.store.message(id).await.unwrap().headers.subject,
                "[...]"
            );

            // Without the key nobody can say it any more.
            let fingerprint = me.public().fingerprint();
            keys::delete(&b.session, KeyRef { fingerprint })
                .await
                .unwrap();
            assert_eq!(b.inbox().await, closed);
            on_the_screen(&b).await;
            b.until("they were tried once more", || async { seen() == 3 })
                .await;
            assert_eq!(b.inbox().await, closed);

            // Another key opens others.
            owns(&b, &other).await;
            on_the_screen(&b).await;
            named(&b, "The getaway").await;
            assert_eq!(
                b.inbox().await,
                ["Tuesday", "The getaway", "[...]", "[...]"]
            );
        }
    });
}

/// The store has its text, because it was written here. That is no reason to treat it differently.
#[test]
fn what_is_about_to_be_sent_encrypted_is_as_private_as_the_rest() {
    run(async {
        let b = with(Style::Folders, []).await;
        let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
        owns(&b, &me).await;
        knows(&b, &ann).await;
        set(&b, |s| {
            s.load_remote_images = pr_types::api::RemoteImages::Always
        });
        web(&b, |_| async { Ok(Bytes::from_static(PNG)) });

        let page = "<p>At noon.</p><img src=\"https://img.example.org/a.png\">";
        let raw = encrypted(
            &b,
            "From: Me <me@example.com>\nTo: ann@example.org\nSubject: ...",
            &html(page),
            &me,
            &ann,
        );
        let mut file = b.session.store.create_file().unwrap();
        file.write_all(&raw).await.unwrap();
        let envelope = Envelope {
            mail_from: "me@example.com".into(),
            rcpt_to: vec!["ann@example.org".into()],
            require_tls: false,
        };
        let outgoing = Outgoing {
            account_id: b.id,
            // The kind of the message as it is sent says that it is encrypted.
            headers: pr_mime::parse_headers(&raw),
            parts: Vec::new(),
            body: BodyText {
                html: Some(page.into()),
                ..BodyText::default()
            },
            copies: vec![OutgoingCopy {
                envelope,
                file: file.finish(true).await.unwrap(),
            }],
            sent_copy: None,
            keep: true,
            send_at: b.session.now() + 86_400,
            scheduled: true,
            thread_id: None,
            related: None,
            archive: false,
            draft: None,
        };
        let (sent, _) = b.session.store.enqueue(outgoing).await.unwrap();
        let m = thread(
            &b.session,
            ThreadRef {
                thread_id: sent.thread_id,
            },
        )
        .await
        .unwrap()
        .messages
        .remove(0);
        assert!(m.outgoing && m.outbox.is_some() && m.security.encrypted);
        let body = read(&b, m.id, true).await.unwrap();
        assert_eq!(
            (
                words(&body).as_str(),
                body.images_loaded,
                body.blocked_images
            ),
            ("At noon.", false, 1)
        );
        assert!(body.security.decrypted && decoded(&b.session, m.id).await.unwrap().is_private());
        assert!(asked(&b).is_empty());
    });
}

#[test]
fn a_key_that_comes_later_opens_what_was_closed() {
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
            b.server.deliver(
                "INBOX",
                encrypted(&b, "Subject: Sealed", &text("At noon."), &ann, &me),
            );
            b.server.deliver(
                "INBOX",
                signed(&b, "Subject: Signed", &text("Honestly."), &ann, |e| e),
            );
            b.settled().await;

            let body = shown(&b, "Sealed").await;
            assert!(body.security.encrypted && !body.security.decrypted);
            assert!(body.security.problem.is_some());
            // For another program, which may have the key.
            let names: Vec<_> = body.attachments.iter().map(|a| a.name.as_str()).collect();
            assert_eq!(names, ["encrypted.asc"]);
            let req = SaveAttachmentsReq {
                message_id: body.message_id,
                parts: Vec::new(),
                path: None,
            };
            let saved = attachment_save(&b.session, req)
                .await
                .unwrap()
                .paths
                .remove(0);
            assert!(
                std::fs::read_to_string(saved)
                    .unwrap()
                    .contains("BEGIN PGP MESSAGE")
            );
            let unknown = shown(&b, "Signed").await;
            assert_eq!(unknown.security.signature, SignatureState::UnknownKey);
            assert_eq!(words(&unknown), "Honestly.");

            owns(&b, &me).await;
            let body = shown(&b, "Sealed").await;
            assert!(body.security.decrypted);
            assert_eq!(words(&body), "At noon.");
            assert_eq!(body.security.signature, SignatureState::UnknownKey);
            knows(&b, &ann).await;
            assert_eq!(state(&b, "Sealed").await, SignatureState::Valid);
            assert_eq!(state(&b, "Signed").await, SignatureState::Valid);
            // In the conversation as well, because it was read already.
            assert_eq!(
                message(&b, "Signed").await.security.signature,
                SignatureState::Valid
            );
        }
    });
}

#[test]
fn somebody_elses_encrypted_mail_is_an_attachment() {
    run(async {
        for style in BOTH {
            let mut b = with(style, []).await;
            let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
            owns(&b, &me).await;
            let inner = encrypted(&b, "Subject: Inner", &text("The code is 1234."), &ann, &me);
            let inner = String::from_utf8(inner.to_vec()).unwrap();
            let forwarded =
                format!("Content-Type: message/rfc822\nContent-Disposition: attachment\n\n{inner}");
            b.server.deliver(
                "INBOX",
                mail(
                    "Subject: Fwd",
                    &multipart("mixed", &[text("What is this?"), forwarded]),
                ),
            );
            b.settled().await;
            let body = shown(&b, "Fwd").await;
            assert!(!body.security.encrypted && !body.html.contains("1234"));
            assert_eq!(words(&body), "What is this?");
            assert!(
                body.attachments.iter().any(|a| a.name.ends_with(".eml")),
                "{:?}",
                body.attachments
            );
        }
    });
}

#[test]
fn smime_mail_is_read_as_well() {
    let part = |kind: &str, data: &[u8]| {
        let head = "Content-Disposition: attachment; filename=smime.p7m";
        let mime = format!("application/pkcs7-mime; smime-type={kind}; name=smime.p7m");
        mail(
            &format!("From: Ada <ada@example.org>\nSubject: {kind}"),
            &file_with(head, &mime, data),
        )
    };
    let mails = [
        part(
            "signed-data",
            include_bytes!("../../../../crypto/tests/fixtures/smime-signed.ber"),
        ),
        part(
            "enveloped-data",
            include_bytes!("../../../../crypto/tests/fixtures/smime-encrypted.ber"),
        ),
    ];
    run(async move {
        for style in BOTH {
            let b = with(style, mails.clone()).await;
            let body = shown(&b, "signed-data").await;
            assert_eq!(words(&body), "Hello, Postrider");
            assert!(
                !body.security.encrypted && body.attachments.is_empty(),
                "{:?}",
                body.attachments
            );
            assert_eq!(body.security.scheme, Some(CryptoScheme::Smime));
            assert_ne!(body.security.signature, SignatureState::None);

            let body = shown(&b, "enveloped-data").await;
            assert!(body.security.encrypted && !body.security.decrypted);
            assert_eq!(body.attachments[0].name, "smime.p7m");
            import(
                &b,
                include_str!("../../../../crypto/tests/fixtures/smime.pem"),
                None,
            )
            .await;
            let body = shown(&b, "enveloped-data").await;
            assert!(body.security.decrypted, "{:?}", body.security);
            assert_eq!(words(&body), "Hello, Postrider");
            assert!(body.attachments.is_empty());

            // Nobody has signed it, so somebody could have changed it: a link in it says where it leads first.
            let click = async |subject: &str| {
                let req = pr_types::api::OpenUrlReq {
                    url: "https://example.org/a?b".into(),
                    text: Some("Read more".into()),
                    message_id: Some(message(&b, subject).await.id),
                    confirmed: false,
                };
                crate::links::open_url(&b.session, req).await.unwrap()
            };
            let answer = click("enveloped-data").await;
            assert!(!answer.opened);
            assert!(answer.warning.unwrap().contains("https://example.org/a?b"));
            assert!(click("signed-data").await.opened);
        }
    });
}

#[test]
fn an_answer_to_an_encrypted_invitation_would_give_it_away() {
    run(async {
        let mut b = with(Style::Folders, []).await;
        let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
        owns(&b, &me).await;
        let event = "Content-Type: text/calendar; charset=utf-8; method=REQUEST\n\n\
             BEGIN:VCALENDAR\nVERSION:2.0\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:secret-7\nDTSTAMP:20261201T080000Z\n\
             DTSTART:20270102T090000Z\nSUMMARY:The heist\nORGANIZER:mailto:ann@example.org\n\
             ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:me@example.com\nEND:VEVENT\nEND:VCALENDAR";
        let inside = multipart("alternative", &[text("Come."), event.to_owned()]);
        b.server
            .deliver("INBOX", encrypted(&b, "Subject: ...", &inside, &ann, &me));
        b.settled().await;
        let body = shown(&b, "...").await;
        assert_eq!(body.invite.unwrap().title, "The heist");
        let req = RespondInviteReq {
            calendar_id: None,
            message_id: body.message_id,
            response: InviteResponse::Accepted,
            comment: None,
        };
        let refused = respond_invite(&b.session, req).await.unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Unsupported);
        assert!(posted(&b).await.is_empty());
        // The conversation shows it as long as the message is known.
        assert_eq!(message(&b, "...").await.invite.unwrap().title, "The heist");
        forget(&b.session);
        assert!(message(&b, "...").await.invite.is_none());
    });
}

#[test]
fn whoever_quotes_or_forwards_is_told_what_is_private() {
    run(async {
        let entity = |content: &str| {
            multipart(
                "mixed",
                &[text(content), file("plan.pdf", "application/pdf", b"%PDF")],
            )
        };
        let mut b = with(Style::Folders, [mail("Subject: Open", &entity("Hello"))]).await;
        let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
        owns(&b, &me).await;
        b.server.deliver(
            "INBOX",
            encrypted(&b, "Subject: Sealed", &entity("At noon."), &ann, &me),
        );
        b.settled().await;
        for (subject, private, content) in [("Open", false, "Hello"), ("Sealed", true, "At noon.")]
        {
            let id = message(&b, subject).await.id;
            let d = decoded(&b.session, id).await.unwrap();
            assert_eq!(
                (d.is_private(), d.text.as_deref().map(str::trim)),
                (private, Some(content))
            );
            let file = d.parts.iter().find(|p| p.role == PartRole::Attachment);
            let mut data = Vec::new();
            copy_part(&b.session, &d, file.unwrap(), &mut data)
                .await
                .unwrap();
            assert_eq!(
                (data.as_slice(), file_name(file.unwrap()).as_str()),
                (&b"%PDF"[..], "plan.pdf")
            );
        }
    });
}

/// For programs that only show the subject outside, some repeat the other one in front of the text
/// (RFC 9788, 4.5.3).
#[test]
fn the_encrypted_subject_is_not_part_of_the_text() {
    run(async {
        let mut b = with(Style::Folders, []).await;
        let (me, ann) = (key(&b, "me@example.com"), key(&b, "ann@example.org"));
        owns(&b, &me).await;
        knows(&b, &ann).await;
        let entity = "Subject: The heist\n\
             Content-Type: text/plain; charset=utf-8; hp=\"cipher\"; hp-legacy-display=\"1\"\n\n\
             Subject: The heist\n\nAt noon.";
        for raw in [
            encrypted(&b, "Subject: Sealed", entity, &ann, &me),
            signed(&b, "Subject: Open", entity, &ann, |e| e),
        ] {
            b.server.deliver("INBOX", raw);
        }
        b.settled().await;
        assert_eq!(words(&shown(&b, "Sealed").await), "At noon.");
        // This one only says that it was encrypted. Everybody else shows all of it.
        assert_eq!(
            words(&shown(&b, "Open").await),
            "Subject: The heist\n\nAt noon."
        );
    });
}

/// Whoever adds an account has mail in it already. Only what arrives later is looked at for keys by itself.
#[test]
fn the_key_in_an_older_message_is_kept_when_it_is_read() {
    run(async {
        let before = Bench::idle(FakeServer::new(Style::Folders)).await;
        let now = before.session.now();
        let server = FakeServer::new(Style::Folders);
        let deliver = |email: &str, more: &str, days: i64| {
            let key = pr_crypto::autocrypt::Header::new(email, &key(&before, email), true, now);
            let head = format!(
                "From: {email}\nSubject: From {email}\nAutocrypt: {}{more}",
                key.unwrap().to_value()
            );
            server.deliver_at("INBOX", mail(&head, &text("Hello")), now - days * 86_400);
        };
        let emails = ["ann@example.org", "bob@example.net", "carl@example.net"];
        deliver(emails[0], "", 30);
        let forged = "\nAuthentication-Results: mx.example.com; dmarc=fail";
        deliver(emails[1], forged, 30);
        deliver(emails[2], "", 3 * 365);
        let mut b = begin(server).await;

        let known = async |b: &Bench| {
            let req = RecipientCheckReq {
                emails: emails.map(String::from).to_vec(),
                lookup: false,
            };
            let checks = keys::check_recipients(&b.session, req).await.unwrap();
            checks.into_iter().map(|c| c.pgp).collect::<Vec<bool>>()
        };
        assert_eq!(known(&b).await, [false; 3]);
        for email in emails {
            shown(&b, &format!("From {email}")).await;
        }
        b.until("the key is here", async || known(&b).await[0])
            .await;
        b.settled().await;
        assert_eq!(known(&b).await, [true, false, false]);
    });
}
