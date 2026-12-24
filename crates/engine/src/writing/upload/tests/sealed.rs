//! Drafts that nobody else may read.

use super::*;
use crate::writing::draft_get;
use crate::writing::secrets::{Outside, check};
use crate::writing::testing::keys::{
    ANN, Gpg, Pki, Sealed, certificates, friend, own_key, take_key,
};
use crate::writing::testing::{enclose, forward, identity, received, reply, start};
use pr_types::MailboxRole;
use pr_types::api::ComposeFrom;

const SUBJECT: &str = "Merger with Globex";
const TEXT: &str = "We sign it in the small office";

/// Something that is to be sent encrypted, with a file.
async fn secret(b: &Bench) -> Draft {
    let mut d = empty(b).await;
    d.subject = SUBJECT.into();
    d.html = format!("<div>{TEXT}</div>");
    d.bcc = vec![person("Dora", "dora@example.org")];
    d.encrypt = true;
    paste(b, &d, "contract.txt", b"the contract").await;
    save(b, &mut d).await;
    d
}

fn shows_nothing(raw: &str) {
    let parsed = pr_mime::parse_message(raw.as_bytes());
    let all = format!("{raw} {parsed:?}");
    for secret in ["Globex", "office", "contract"] {
        assert!(!all.contains(secret), "{secret} in {raw}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_key_it_stays_on_this_device() {
    for style in STYLES {
        let b = bench(style).await;
        let d = secret(&b).await;
        quiet(&b).await;
        assert_eq!(drafts_of(&b.server), [""; 0], "{style:?}");
        assert!(!stored(&b, d.id).await.on_server);
        // It is in the list all the same.
        assert_eq!(b.row(SUBJECT).await.unwrap().draft_id, Some(d.id));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn with_a_key_only_the_user_can_read_the_copy() {
    let Some(gpg) = Gpg::new() else { return };
    for style in STYLES {
        let mut b = bench(style).await;
        own_key(&b).await;
        // Whoever will get it one day cannot read it before it is finished.
        friend(&b, &gpg, ANN).await;
        let d = secret(&b).await;
        let m = uploaded(&mut b, d.id).await;
        let raw = raw_of(&b.server, &m);
        shows_nothing(&raw);
        let h = head(&raw);
        assert_eq!(field(&h, "Subject"), Some("[...]"));
        assert_eq!(field(&h, "To"), Some("Ann <ann@example.org>"));
        assert_eq!(field(&h, "Bcc"), Some("Dora <dora@example.org>"));
        assert!(!gpg.try_run(&["--decrypt"], raw.as_bytes()).status.success());
        // Here it is still known what it is about.
        let all = b.list(b.role(MailboxRole::Drafts)).await;
        assert_eq!(
            all.iter()
                .map(|t| (t.draft_id, &*t.subject))
                .collect::<Vec<_>>(),
            [(Some(d.id), SUBJECT)]
        );
        let again = draft_get(&b.session, DraftRef { draft_id: d.id }).await;
        assert_eq!(again.unwrap().subject, SUBJECT);
    }
}

/// What is written on one device is finished on the other one.
#[tokio::test(flavor = "multi_thread")]
async fn another_device_with_the_same_key_goes_on() {
    for style in STYLES {
        let mut b = bench(style).await;
        own_key(&b).await;
        let d = secret(&b).await;
        uploaded(&mut b, d.id).await;

        let server = b.server.clone().with(|o| o.shared = true);
        let other = Bench::new(server).await;
        take_key(&b, &other).await;
        let id = {
            let all = other.list(other.role(pr_types::MailboxRole::Drafts)).await;
            let t = other.session.store.thread(all[0].id).await.unwrap();
            t.messages.last().unwrap().id
        };
        let from = ComposeFrom::Continue { message_id: id };
        let mut there = start(&other, from).await.unwrap();
        assert_eq!((there.subject.as_str(), there.encrypt), (SUBJECT, true));
        assert_eq!((&there.to, &there.bcc), (&d.to, &d.bcc));
        assert!(
            there.html.contains(TEXT) && !there.quote_encrypted,
            "{there:?}"
        );
        assert_eq!(there.attachments.len(), 1);
        assert_eq!(there.attachments[0].name, "contract.txt");

        there.html = "<div>In the large office of Globex</div>".into();
        save(&other, &mut there).await;
        b.until("the old one is gone", || async {
            drafts::stored(&b.session, d.id).await.unwrap().is_none()
        })
        .await;
        quiet(&other).await;
        quiet(&b).await;
        let all = drafts_of(&b.server);
        assert_eq!(all.len(), 1, "{style:?}");
        shows_nothing(&all[0]);
    }
}

/// An answer to an encrypted message, for which the user has switched the encryption off.
#[tokio::test(flavor = "multi_thread")]
async fn a_quoted_secret_is_uploaded_encrypted_or_not_at_all() {
    let Some(pki) = Pki::new() else { return };
    for (certificate, key) in [(true, true), (true, false), (false, false)] {
        let mut b = bench(Style::Folders).await;
        // The original is opened with it.
        certificates(&b, &pki, &["me@example.com"]).await;
        if key {
            own_key(&b).await;
        }
        if !certificate {
            // This address has none, and the certificate belongs to another one.
            let mut me = identity(&b).await;
            me.smime_cert = None;
            b.session.store.save_identity(me).await.unwrap();
        }
        let copies = usize::from(certificate || key);
        let raw = Sealed {
            outside: "From: Ann <ann@example.org>\nTo: me@example.com\nSubject: ...\nMessage-ID: <s@x>",
            inside: format!("Content-Type: text/plain; hp=\"cipher\"\nSubject: {SUBJECT}\n\n{TEXT}.\n"),
        }
        .with_openssl(&pki);
        let id = received(&mut b, raw, "...").await;
        let mut d = start(&b, reply(id)).await.unwrap();
        assert!(d.encrypt && d.quote_encrypted, "{d:?}");
        (d.encrypt, d.crypto_chosen) = (false, true);
        save(&b, &mut d).await;
        quiet(&b).await;
        let there = drafts_of(&b.server);
        assert_eq!(there.len(), copies);
        there.iter().for_each(|raw| shows_nothing(raw));

        // Without the quote and the subject there is nothing in it that others may not read.
        (d.quote_html, d.subject) = (None, "Your message".into());
        write(&b, &mut d, "Fine with me").await;
        uploaded(&mut b, d.id).await;
        let there = drafts_of(&b.server);
        assert!(
            there.len() == 1 && there[0].contains("Fine with me"),
            "{there:?}"
        );

        // And back: it is typed once more.
        write(&b, &mut d, &format!("Did you say: {TEXT}?")).await;
        quiet(&b).await;
        let there = drafts_of(&b.server);
        assert_eq!(there.len(), copies, "{there:?}");
        there.iter().for_each(|raw| shows_nothing(raw));
    }
}

/// What the server had was encrypted. What is left of it here is not, and still nothing for others.
#[tokio::test(flavor = "multi_thread")]
async fn in_the_trash_it_is_still_a_secret() {
    for style in STYLES {
        let mut b = bench(style).await;
        own_key(&b).await;
        let d = secret(&b).await;
        let m = uploaded(&mut b, d.id).await;
        b.server.delete(m.id);
        let trash = b.role(MailboxRole::Trash);
        b.until("it is in the trash", || async {
            b.list(trash.clone()).await.len() == 1
        })
        .await;
        let row = &b.list(trash).await[0];
        let there = b.session.store.thread(row.id).await.unwrap();
        let id = there.messages[0].id;

        let from = ComposeFrom::EditAsNew { message_id: id };
        let again = start(&b, from).await.unwrap();
        assert_eq!((again.id, again.encrypt), (d.id, true));
        for from in [reply(id), forward(id)] {
            let mut other = start(&b, from).await.unwrap();
            assert!(other.encrypt && other.quote_encrypted, "{other:?}");
            assert!(other.attachments.iter().all(|a| a.was_encrypted));
            other.encrypt = false;
            let everything = Outside::Everything { but_files: false };
            for outside in [everything, Outside::Subject] {
                let e = check(&b.session, &other, outside).await.unwrap_err();
                assert_eq!(e.kind, ErrorKind::Crypto, "{e:?}");
            }
        }
        let whole = start(&b, enclose(id)).await;
        if let Ok(d) = whole {
            assert!(d.attachments[0].was_encrypted, "{d:?}");
        }
    }
}
