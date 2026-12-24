//! What leaves, as others see it: those who get it, with GnuPG, OpenSSL and Python, and those who only see it pass
//! by.

mod world;

use super::*;
use crate::writing::testing::keys::{ANN, BOB, Gpg, ME, Sealed, friend, lossy, own_key, run};
use crate::writing::testing::{file, save};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use pr_store::NewAttachment;
use serde_json::Value;
use std::collections::BTreeSet;
use std::process::Command;
use world::{PICTURE, World, data, read, text_of, world};

const CARL: &str = "carl@example.com";
const DORA: &str = "dora@example.com";
const SUBJECT: &str = "Kündigung für Raum 7 – geheim";
/// Words of the text, of the quote and of a file, and the name of the file.
const SECRETS: [&str; 5] = [
    "Mietvertrag",
    "Hinterzimmer",
    "Schlüsselbund",
    "Übersicht",
    "Raum 7",
];

/// Compare what somebody reads with the draft. `head` is where its header is.
fn compare(draft: &Draft, content: &Value, head: &Value, what: &str) {
    let people = |list: &[Address]| -> Value {
        let all = list
            .iter()
            .map(|a| [a.name.clone().unwrap_or_default(), a.email.clone()]);
        serde_json::to_value(all.collect::<Vec<_>>()).unwrap()
    };
    let header = &head["header"];
    let me = Address::new(Some("Jürgen Müller"), ME);
    let office = Address::new(Some("Jürgen Müller"), "office@example.com");
    assert_eq!(header["from"], people(std::slice::from_ref(&me)), "{what}");
    assert_eq!(header["reply-to"], people(&[office]), "{what}");
    assert_eq!(header["to"], people(&draft.to), "{what}");
    assert_eq!(header["cc"], people(&draft.cc), "{what}");
    assert_eq!(header.get("bcc"), None, "{what}");
    assert_eq!(header["subject"], SUBJECT, "{what}");
    assert_eq!(header["date"], DATE, "{what}");
    assert_eq!(header["in-reply-to"], "<raum@example.org>", "{what}");
    assert_eq!(
        text_of(&header["references"])
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["<first@example.org>", "<raum@example.org>"],
        "{what}"
    );
    assert_eq!(header["importance"], "high", "{what}");
    assert_eq!(
        header["disposition-notification-to"],
        people(&[me]),
        "{what}"
    );

    let text = text_of(&content["text"]);
    for passage in ["Der Mietvertrag endet.", "Jürgen", "> Im Hinterzimmer"] {
        assert!(text.contains(passage), "{what}: {text}");
    }
    let html = text_of(&content["html"]);
    let mut parts: Vec<&Value> = content["parts"].as_array().unwrap().iter().collect();
    parts.retain(|p| !p["name"].is_null());
    let shown: Vec<_> = parts
        .iter()
        .filter(|p| p["inline"] == true)
        .map(|p| {
            let id = p["id"]
                .as_str()
                .unwrap()
                .trim_matches(['<', '>'])
                .to_owned();
            assert!(
                html.contains(&format!("src=\"cid:{id}\"")),
                "{what}: {id} in {html}"
            );
            data(p)
        })
        .collect();
    let gif = STANDARD
        .decode(PICTURE.rsplit(',').next().unwrap())
        .unwrap();
    assert_eq!(shown, [PNG.to_vec(), gif, PNG.to_vec()], "{what}: pictures");
    let files: Vec<_> = parts
        .iter()
        .filter(|p| p["inline"] == false)
        .map(|p| {
            (
                p["name"].as_str().unwrap(),
                p["type"].as_str().unwrap(),
                data(p),
            )
        })
        .collect();
    let expected = [
        (
            "Übersicht 2026.pdf",
            "application/pdf",
            b"%PDF-1.7 Schl\xc3\xbcsselbund \0\x01\xff".to_vec(),
        ),
        (
            "notes.txt",
            "text/plain",
            "Schlüsselbund\r\nohne Ende\r\n".into(),
        ),
        (
            "letter.eml",
            "message/rfc822",
            b"From: a@b.c\r\nSubject: Attached\r\n\r\nHello\r\n".to_vec(),
        ),
    ];
    assert_eq!(files, expected, "{what}");
}

/// Every way to find `needle` in a message: as it is, and after the encodings of mail.
fn contains(raw: &[u8], needle: &str) -> bool {
    fn all_of(raw: &[u8], out: &mut Vec<Vec<u8>>) {
        out.push(raw.to_vec());
        let parsed = pr_mime::parse_message(raw);
        out.push(format!("{:?}", parsed.headers).into_bytes());
        out.push(format!("{:?} {:?}", parsed.body, parsed.parts).into_bytes());
        for p in &parsed.parts {
            out.extend(pr_mime::part_bytes(raw, &p.id));
        }
    }
    let mut all = Vec::new();
    all_of(raw, &mut all);
    let needle = needle.to_lowercase();
    all.iter()
        .any(|data| lossy(data).to_lowercase().contains(&needle))
}

/// All kinds of protection there are.
fn ways() -> Vec<(CryptoScheme, bool, bool)> {
    let mut out = vec![(CryptoScheme::OpenPgp, false, false)];
    for scheme in [CryptoScheme::OpenPgp, CryptoScheme::Smime] {
        out.extend([(true, false), (false, true), (true, true)].map(|(s, e)| (scheme, s, e)));
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn others_read_what_was_written_and_nobody_reads_more() {
    let Some(w) = world().await else { return };
    let w = Arc::new(w);
    let mut wrong = Vec::new();
    // One after the other: they use the same files. All of them, because the ways that are wrong say most about why.
    for way in ways() {
        if tokio::spawn(check(w.clone(), way)).await.is_err() {
            wrong.push(way);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

async fn check(w: Arc<World>, (scheme, sign, encrypt): (CryptoScheme, bool, bool)) {
    let user = lossy(&run(Command::new("id").arg("-un"), b"").stdout);
    let host = lossy(&run(Command::new("uname").arg("-n"), b"").stdout);
    let what = format!("{scheme:?}, sign {sign}, encrypt {encrypt}");
    let draft = Draft {
        scheme,
        sign,
        encrypt,
        ..w.draft.clone()
    };
    let built = build(&w.b.session, &draft, DATE).await.unwrap();

    // Who gets which copy.
    let to: Vec<Vec<&str>> = built
        .copies
        .iter()
        .map(|(e, _)| e.rcpt_to.iter().map(String::as_str).collect())
        .collect();
    let expected = if encrypt {
        vec![vec![ANN, BOB], vec![CARL], vec![DORA]]
    } else {
        vec![vec![ANN, BOB, CARL, DORA]]
    };
    assert_eq!(to, expected, "{what}");

    for ((envelope, copy), readers) in built.copies.iter().zip(&to) {
        let raw = bytes(copy).await;
        assert_eq!(envelope.mail_from, ME);
        let outside = read(&raw);
        for reader in readers {
            let content = w.open(&raw, &draft, reader);
            let inside = read(&content);
            compare(
                &draft,
                &inside,
                if sign || encrypt { &inside } else { &outside },
                &what,
            );
            for hidden in [CARL, DORA] {
                let is_there = contains(&content, hidden) || contains(&raw, hidden);
                assert!(!is_there, "{hidden} in {what}");
            }
            // The keys of those who can write to each other after this, and what everybody else could see.
            let keys = [format!("addr={ANN}"), format!("addr={BOB}")];
            let has_keys = encrypt && scheme == CryptoScheme::OpenPgp;
            let keys = if has_keys { &keys[..] } else { &[] };
            assert_eq!(inside["gossip"], serde_json::json!(keys), "{what}");
            let seen = text_of(&outside["header"]["subject"]);
            let told = serde_json::json!(format!("Subject: {seen}"));
            let list = inside["outer"].as_array().unwrap();
            assert_eq!(list.contains(&told), encrypt, "{what}: {list:?}");
        }
        if encrypt {
            for secret in SECRETS
                .iter()
                .filter(|s| !(scheme == CryptoScheme::Smime && **s == "Raum 7"))
            {
                assert!(!contains(&raw, secret), "{secret} in {what}");
            }
        }
        let subject = match (encrypt, scheme) {
            (true, CryptoScheme::OpenPgp) => "[...]",
            _ => SUBJECT,
        };
        assert_eq!(outside["header"]["subject"], subject, "{what}");

        // Nothing is there that has no reason to be.
        let known: BTreeSet<&str> = [
            "autocrypt",
            "cc",
            "content-disposition",
            "content-transfer-encoding",
            "content-type",
            "content-description",
            "date",
            "disposition-notification-to",
            "from",
            "importance",
            "in-reply-to",
            "message-id",
            "mime-version",
            "references",
            "reply-to",
            "subject",
            "to",
            "x-priority",
        ]
        .into();
        for (name, value) in outside["header"].as_object().unwrap() {
            assert!(known.contains(name.as_str()), "{name} in {what}");
            if name == "autocrypt" {
                continue;
            }
            let value = format!(" {value} ").to_lowercase();
            for own in [
                user.trim(),
                host.trim(),
                "postrider",
                "0.0.0",
                "/tmp",
                "rust",
            ] {
                let is_word = value
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w == own.to_lowercase());
                assert!(
                    !is_word && !(own.starts_with('/') && value.contains(own)),
                    "{own} in {name}: {value}"
                );
            }
        }
        let id = text_of(&outside["header"]["message-id"]);
        assert!(id.ends_with("@example.com>"), "{id}");
        assert_eq!(
            built.headers.message_id.as_deref(),
            Some(id.trim_matches(['<', '>']))
        );
        assert!(
            outside["header"].get("autocrypt").is_some(),
            "{what}: there is a key"
        );
    }

    // What the user has of it.
    assert_eq!(built.headers.subject, SUBJECT, "{what}");
    assert_eq!(built.headers.bcc.len(), 2);
    assert!(built.body.text.as_ref().unwrap().contains("Mietvertrag"));
    let names: Vec<_> = built
        .parts
        .iter()
        .filter_map(|p| p.name.as_deref())
        .collect();
    let files: Vec<_> = names
        .iter()
        .filter(|n| !n.starts_with("image"))
        .copied()
        .collect();
    let mut expected = vec!["logo.png", "Übersicht 2026.pdf", "notes.txt", "letter.eml"];
    if sign && !(encrypt && scheme == CryptoScheme::OpenPgp) {
        expected.push(if scheme == CryptoScheme::OpenPgp {
            "signature.asc"
        } else {
            "smime.p7s"
        });
    }
    assert_eq!(files, expected, "{what}: {names:?}");
    let own = bytes(built.sent_copy.as_ref().unwrap()).await;
    let sent = read(&own);
    let hidden: Vec<_> = sent["header"]["bcc"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a[1].clone())
        .collect();
    assert_eq!(hidden, [CARL, DORA], "{what}");
    assert_eq!(
        sent["header"]["message-id"],
        format!("<{}>", built.headers.message_id.as_ref().unwrap())
    );
    let mut mine = read(&w.open(&own, &draft, "me"));
    // Only what is encrypted or signed has a header of its own inside.
    mine["header"].as_object_mut().unwrap().remove("bcc");
    compare(&draft, &mine, &mine, &what);
}

/// Without a key for everybody nothing is made at all.
#[tokio::test(flavor = "multi_thread")]
async fn one_recipient_without_a_key_keeps_it_here() {
    let Some(w) = world().await else { return };
    for scheme in [CryptoScheme::OpenPgp, CryptoScheme::Smime] {
        for hidden in [false, true] {
            let mut draft = Draft {
                scheme,
                encrypt: true,
                ..w.draft.clone()
            };
            let list = if hidden {
                &mut draft.bcc
            } else {
                &mut draft.cc
            };
            list.push(person("Eve", "eve@example.org"));
            let e = build(&w.b.session, &draft, DATE).await.err().unwrap();
            assert_eq!(e.kind, ErrorKind::Crypto);
            assert!(!e.message.contains("eve@"), "{e:?}");
            assert!(e.detail.unwrap().contains("eve@example.org"));
        }
    }
}

/// Its pictures are cut out of the original while the answer is being encrypted, and both keep a processor busy.
#[tokio::test(flavor = "multi_thread")]
async fn answers_with_pictures_of_an_encrypted_message_do_not_wait_for_each_other() {
    let Some(gpg) = Gpg::new() else { return };
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    gpg.import(own_key(&b).await.as_bytes());
    friend(&b, &gpg, ANN).await;
    let sealed = Sealed {
        outside: "From: Ann <ann@example.org>\nTo: me@example.com\nSubject: ...\nMessage-ID: <s@x>",
        inside: format!(
            "Content-Type: multipart/related; boundary=r; hp=\"cipher\"\nSubject: Raum\n\n--r\n\
             Content-Type: text/html\n\n<p>Im Hinterzimmer<img src=\"cid:plan@x\"></p>\n--r\n{}\n--r--\n",
            raw_part("image/png", "Content-ID: <plan@x>", PNG)
        ),
    };
    let id = received(&mut b, sealed.with_gpg(&gpg), "...").await;
    let mut d = start(&b, reply(id)).await.unwrap();
    assert!(d.encrypt && d.quote_html.as_ref().unwrap().contains("/part/"));
    save(&b, &mut d).await;

    let mut all = Vec::new();
    for _ in 0..12 {
        let (s, d) = (b.session.clone(), d.clone());
        all.push(tokio::spawn(async move {
            let built = build(&s, &d, DATE).await.unwrap();
            bytes(&built.copies[0].1).await
        }));
    }
    for one in all {
        let raw = tokio::time::timeout(std::time::Duration::from_secs(60), one).await;
        let raw = raw.expect("they wait for each other").unwrap();
        let inside = gpg.run(&["--decrypt"], &raw);
        let parts = pr_mime::parse_message(&inside).parts;
        let picture = parts.iter().find(|p| p.mime == "image/png").unwrap();
        assert_eq!(pr_mime::part_bytes(&inside, &picture.id).unwrap(), PNG);
    }
}

/// Files that were encrypted leave readable only if the user knows.
#[tokio::test(flavor = "multi_thread")]
async fn files_that_were_encrypted_are_revealed_only_on_purpose() {
    let Some(w) = world().await else { return };
    let s = &w.b.session;
    let mut draft = empty(&w.b).await;
    let new = NewAttachment {
        name: "contract.pdf".into(),
        mime: "application/pdf".into(),
        content_id: None,
        was_encrypted: true,
    };
    let data = file(&w.b, b"%PDF-1.7 Schluesselbund").await;
    draft.attachments = vec![s.store.attach(draft.id, new, data).await.unwrap()];
    let e = build(s, &draft, DATE).await.err().unwrap();
    assert_eq!(e.kind, ErrorKind::Crypto);
    assert!(
        e.message.contains("Remove it or encrypt this message"),
        "{e:?}"
    );
    let built = build_with(s, &draft, DATE, true).await.unwrap();
    assert!(contains(&bytes(&built.copies[0].1).await, "Schluesselbund"));
    (draft.encrypt, draft.sign) = (true, true);
    let built = build(s, &draft, DATE).await.unwrap();
    assert!(!contains(
        &bytes(&built.copies[0].1).await,
        "Schluesselbund"
    ));
}
