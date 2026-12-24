mod sealed;

use super::*;
use crate::account::read;
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use crate::writing::testing::{
    PNG, attach, bytes, empty, field, forward, head, identity, idle, person, raw, raw_part,
    received, reply, start, text,
};
use pr_types::{IdentityId, PartRole, RemoteContent};

const DATE: Timestamp = 1_800_000_000;

/// What the one copy of a message says, and the header without folding.
async fn sent(built: &Built) -> (String, String) {
    let [(_, message)] = &built.copies[..] else {
        panic!("{} copies", built.copies.len())
    };
    let raw = text(message).await;
    let head = head(&raw);
    (raw, head)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_simple_message() {
    let b = idle().await;
    let mut draft = empty(&b).await;
    draft.bcc = vec![Address::new(None, "boss@example.org")];
    let built = build(&b.session, &draft, DATE).await.unwrap();
    assert_eq!(
        (built.headers.subject.as_str(), &built.headers.bcc),
        ("Lunch", &draft.bcc)
    );
    assert_eq!(built.headers.date, Some(DATE));
    assert_eq!(built.body.text.as_deref().map(str::trim), Some("At one?"));
    let envelope = &built.copies[0].0;
    assert_eq!(envelope.mail_from, "me@example.com");
    assert_eq!(envelope.rcpt_to, ["ann@example.org", "boss@example.org"]);
    let (raw, head) = sent(&built).await;
    assert!(!raw.contains("boss@"));
    assert_eq!(field(&head, "From"), Some("Me <me@example.com>"));
    assert_eq!(field(&head, "To"), Some("Ann <ann@example.org>"));
    for (absent, why) in [
        ("Reply-To", "same as From"),
        ("In-Reply-To", "nothing is answered"),
        ("References", "nothing is answered"),
        ("Importance", "not asked for"),
        ("Disposition-Notification-To", "not asked for"),
        ("Autocrypt", "there is no key"),
    ] {
        assert_eq!(field(&head, absent), None, "{absent}: {why}");
    }
    let own = text(&built.sent_copy.unwrap()).await;
    assert!(own.contains("\r\nBcc: boss@example.org\r\n"));
    assert_eq!(
        built.headers.message_id,
        read::content(&[], &RemoteContent::Raw(raw.into()))
            .headers
            .unwrap()
            .message_id
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_can_ask_for_in_the_header() {
    let b = idle().await;
    let mut me = identity(&b).await;
    me.name = "Jürgen Müller".into();
    me.reply_to = Some("office@bücher.example".into());
    b.session.store.save_identity(me).await.unwrap();
    let mut draft = empty(&b).await;
    draft.to = Vec::new();
    draft.cc = vec![person("Doe, John", "john@BÜCHER.example")];
    draft.subject = "Grüße\r\nBcc: evil@example.org".into();
    (draft.high_priority, draft.request_receipt) = (true, true);
    let built = build(&b.session, &draft, DATE).await.unwrap();
    let (_, head) = sent(&built).await;
    assert_eq!(
        field(&head, "Reply-To"),
        Some("=?utf-8?Q?J=C3=BCrgen_M=C3=BCller?= <office@xn--bcher-kva.example>")
    );
    assert_eq!(
        field(&head, "Cc"),
        Some("\"Doe, John\" <john@xn--bcher-kva.example>")
    );
    assert_eq!(field(&head, "Importance"), Some("high"));
    assert!(
        field(&head, "Disposition-Notification-To")
            .unwrap()
            .contains("<me@example.com>")
    );
    assert_eq!(field(&head, "Bcc"), None, "a subject is one line");
    assert!(built.headers.subject.starts_with("Grüße") && !built.headers.subject.contains('\n'));
    assert_eq!(built.copies[0].0.rcpt_to, ["john@xn--bcher-kva.example"]);
}

/// The structure is found without reading the files. It has to be the one that the message really has.
#[tokio::test(flavor = "multi_thread")]
async fn structure_and_text_are_those_of_the_finished_message() {
    let b = idle().await;
    let letter = b"From: a@b.c\r\nSubject: Attached\r\n\r\nHello\r\n";
    // Sent as a file, because a server could damage it.
    let odd = b"From: a@b.c\nSubject: Unix\n\nHello\n";
    for plain in [false, true] {
        for files in 0..4 {
            for picture in [false, true] {
                let mut draft = empty(&b).await;
                draft.plain_text = plain;
                draft.html = "<div>Hallo <b>Jürgen</b></div>".into();
                draft.quote_html = Some("<div class=\"gmail_quote\">On 1 Jul:<blockquote class=\"gmail_quote\">Was?</blockquote></div>".into());
                if picture {
                    attach(
                        &b,
                        &mut draft,
                        "logo.png",
                        "image/png",
                        Some("one@draft"),
                        PNG,
                    )
                    .await;
                    draft.html.push_str("<img src=\"cid:one@draft\"><img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\">");
                }
                for (name, mime, data) in [
                    ("Kündigung.pdf", "application/pdf", &[7u8; 5000][..]),
                    ("letter.eml", "message/rfc822", letter),
                    ("odd.eml", "message/rfc822", odd),
                ]
                .into_iter()
                .take(files)
                {
                    attach(&b, &mut draft, name, mime, None, data).await;
                }
                let what = format!("plain {plain}, {files} files, picture {picture}");
                let built = build(&b.session, &draft, DATE).await.unwrap();
                let raw = bytes(&built.copies[0].1).await;
                let read = read::content(&[], &RemoteContent::Raw(raw.clone()));
                assert_eq!(built.body, read.body, "{what}");
                let mut theirs = read.parts.unwrap();
                assert_eq!(built.parts.len(), theirs.len(), "{what}");
                for (ours, theirs) in built.parts.iter().zip(&mut theirs) {
                    if ours.role != PartRole::Body {
                        let exact = pr_mime::part_bytes(&raw, &ours.id).unwrap().len() as u64;
                        assert_eq!(ours.size, exact, "{what}: {ours:?}");
                    }
                    theirs.size = ours.size;
                    assert_eq!(ours, theirs, "{what}");
                }
                assert_eq!(built.headers, read.headers.unwrap(), "{what}");
                assert!(built.body.text.unwrap().contains("> Was?"), "{what}");
                assert_eq!(built.body.html.is_none(), plain);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_and_files_arrive_where_they_belong() {
    let b = idle().await;
    let mut draft = empty(&b).await;
    attach(
        &b,
        &mut draft,
        "used.png",
        "image/png",
        Some("used@draft"),
        PNG,
    )
    .await;
    attach(
        &b,
        &mut draft,
        "deleted from the text.png",
        "image/png",
        Some("unused@draft"),
        PNG,
    )
    .await;
    draft.html = "<div><img src=\"cid:used@draft\" alt=\"A\"><img src=\"cid:unknown@draft\"></div>\
                  <div class=\"pr-signature\"><img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\"></div>"
        .into();
    let built = build(&b.session, &draft, DATE).await.unwrap();
    let list = |parts: &[RemotePart]| -> Vec<(String, PartRole, Option<String>)> {
        let files = parts.iter().filter(|p| p.role != PartRole::Body);
        files
            .map(|p| (p.name.clone().unwrap(), p.role, p.content_id.clone()))
            .collect()
    };
    assert_eq!(
        list(&built.parts),
        [
            (
                "used.png".into(),
                PartRole::Inline,
                Some("used@draft".into())
            ),
            (
                "image2.gif".into(),
                PartRole::Inline,
                Some("image1@inline".into())
            ),
            (
                "deleted from the text.png".into(),
                PartRole::Attachment,
                None
            ),
        ]
    );
    let html = built.body.html.clone().unwrap();
    assert!(
        html.contains("<img src=\"cid:used@draft\" alt=\"A\"><img></div>"),
        "{html}"
    );
    assert!(
        html.contains("<div class=\"gmail_signature\"><img src=\"cid:image1@inline\"></div>"),
        "{html}"
    );

    draft.plain_text = true;
    let built = build(&b.session, &draft, DATE).await.unwrap();
    assert_eq!(
        list(&built.parts),
        [
            ("used.png".into(), PartRole::Attachment, None),
            (
                "deleted from the text.png".into(),
                PartRole::Attachment,
                None
            ),
        ],
        "whoever writes plain text sends no pictures in the text, but nothing gets lost"
    );
}

/// Whoever is answered has the original. Whoever gets it forwarded has not.
#[tokio::test(flavor = "multi_thread")]
async fn a_picture_of_the_quote_that_cannot_be_had() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let mail = raw(
        "From: Ann <ann@example.org>\nTo: me@example.com\nSubject: Map\nMessage-ID: <map@example.org>\n\
         MIME-Version: 1.0\nContent-Type: multipart/related; boundary=r",
        &format!(
            "--r\nContent-Type: text/html\n\n<p>Here:<img src=\"cid:map@x\" alt=\"Map\"></p>\n--r\n{}\n--r--\n",
            raw_part("image/png", "Content-ID: <map@x>", PNG)
        ),
    );
    let id = received(&mut b, mail, "Map").await;
    let answer = start(&b, reply(id)).await.unwrap();
    let mut onwards = start(&b, forward(id)).await.unwrap();
    onwards.to = vec![person("Bob", "bob@example.net")];
    assert!(onwards.attachments.is_empty(), "the quote shows it");

    b.server.offline(true);
    let built = build(&b.session, &answer, DATE).await.unwrap();
    let html = built.body.html.unwrap();
    assert!(html.contains("Here:<img alt=\"Map\">"), "{html}");
    assert!(built.parts.iter().all(|p| p.role == PartRole::Body));
    let e = build(&b.session, &onwards, DATE).await.err().unwrap();
    assert!(e.message.contains("cannot be had at the moment"), "{e:?}");

    b.server.heal();
    for draft in [&onwards, &answer] {
        b.until("the picture goes along", || async {
            let Ok(built) = build(&b.session, draft, DATE).await else {
                return false;
            };
            built.parts.iter().any(|p| p.role == PartRole::Inline)
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_wrong_is_said_in_words() {
    let b = idle().await;
    let good = empty(&b).await;
    let with = |change: &dyn Fn(&mut Draft)| {
        let mut d = good.clone();
        change(&mut d);
        d
    };
    let cases = [
        (
            with(&|d| d.to.clear()),
            ErrorKind::Invalid,
            "Add at least one recipient",
        ),
        (
            with(&|d| {
                d.bcc.push(Address {
                    name: None,
                    email: "nobody".into(),
                })
            }),
            ErrorKind::Invalid,
            "This is not an email address",
        ),
        (
            with(&|d| {
                d.to.push(Address {
                    name: None,
                    email: String::new(),
                })
            }),
            ErrorKind::Invalid,
            "This is not an email address",
        ),
        (
            with(&|d| d.identity_id = IdentityId(99)),
            ErrorKind::NotFound,
            "This sender does not exist",
        ),
        (
            with(&|d| d.account_id = pr_types::AccountId(99)),
            ErrorKind::NotFound,
            "account",
        ),
        (
            with(&|d| d.sign = true),
            ErrorKind::Crypto,
            "There is no key for this sender yet",
        ),
        (
            with(&|d| d.encrypt = true),
            ErrorKind::Crypto,
            "There is no key for this sender yet",
        ),
        (
            with(&|d| (d.encrypt, d.scheme) = (true, CryptoScheme::Smime)),
            ErrorKind::Crypto,
            "There is no certificate",
        ),
    ];
    for (draft, kind, words) in cases {
        let e = build(&b.session, &draft, DATE).await.err().unwrap();
        assert_eq!(e.kind, kind, "{e:?}");
        assert!(e.message.contains(words), "{e:?}");
        for private in ["nobody", "ann@", "me@example.com"] {
            assert!(
                !e.message.contains(private),
                "{e:?}: that belongs into the detail"
            );
        }
    }
    let bad = with(&|d| {
        d.bcc.push(Address {
            name: None,
            email: "nobody".into(),
        })
    });
    let e = build(&b.session, &bad, DATE).await.err().unwrap();
    assert_eq!(e.detail.as_deref(), Some("nobody"));
}

/// Everybody once, although the user named them several times.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_gets_it_twice() {
    let b: Bench = idle().await;
    let mut draft = empty(&b).await;
    draft.cc = vec![
        person("Ann", "ANN@example.org"),
        person("Bob", "bob@example.net"),
    ];
    draft.bcc = vec![
        person("Bob", "bob@Example.NET"),
        person("Boss", "boss@example.org"),
    ];
    let built = build(&b.session, &draft, DATE).await.unwrap();
    assert_eq!(
        built.copies[0].0.rcpt_to,
        ["ann@example.org", "bob@example.net", "boss@example.org"]
    );
}
