//! Messages made by the builder, read by others: our own parser, Python, GnuPG and OpenSSL.

mod common;

use bytes::Bytes;
use pr_mime::*;
use pr_types::{Address, MessageSource, PartRole, RemotePart};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::io::AsyncReadExt;

fn block_on<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

fn source(data: impl Into<Bytes>) -> Arc<dyn MessageSource> {
    Arc::new(data.into())
}

fn file(name: &str, mime: &str, data: impl Into<Bytes>) -> Attachment {
    Attachment {
        name: name.into(),
        mime: mime.into(),
        content_id: None,
        source: source(data),
    }
}

fn picture(cid: &str, data: impl Into<Bytes>) -> Attachment {
    Attachment {
        content_id: Some(cid.into()),
        ..file("logo.png", "image/png", data)
    }
}

fn headers() -> OutgoingHeaders {
    let mut h = OutgoingHeaders::new(
        Address::new(Some("Jürgen Müller"), "j@münchen.example"),
        1_057_049_557,
    );
    h.to = vec![
        Address::new(Some("Doe, John"), "john@x.org"),
        Address::new(None, "b@x.org"),
    ];
    h.cc = vec![Address::new(Some("李雷"), "l@x.org")];
    h.subject = "Grüße 🎄 aus Köln".into();
    h
}

fn bytes(m: &impl MessageSource) -> Vec<u8> {
    block_on(async {
        let mut out = Vec::new();
        m.open().await.unwrap().read_to_end(&mut out).await.unwrap();
        assert_eq!(out.len() as u64, m.len(), "the length was promised");
        out
    })
}

/// What every mail server has to be able to pass on.
fn check_transport(raw: &[u8]) {
    assert!(raw.ends_with(b"\r\n"));
    for line in raw.strip_suffix(b"\r\n").unwrap().split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        assert!(
            line.len() <= 998 && line.is_ascii() && !line.contains(&b'\r') && !line.contains(&0)
        );
    }
    let lf = raw.iter().filter(|b| **b == b'\n').count();
    let crlf = raw.windows(2).filter(|w| w == b"\r\n").count();
    assert_eq!(lf, crlf);
    let head = String::from_utf8_lossy(raw).to_lowercase();
    let head = head.split("\r\n\r\n").next().unwrap();
    for private in ["bcc", "user-agent", "x-mailer", "postrider", "received"] {
        assert!(!head.contains(&format!("\r\n{private}")), "{head}");
    }
}

fn build(content: Content) -> (Vec<u8>, Parsed) {
    let raw = block_on(async {
        headers()
            .message(&content.into_entity().await.unwrap())
            .unwrap()
    });
    let raw = bytes(&raw);
    check_transport(&raw);
    let parsed = parse_message(&raw);
    (raw, parsed)
}

fn shape(parts: &[RemotePart]) -> Vec<String> {
    parts
        .iter()
        .map(|p| {
            let role = match p.role {
                PartRole::Body => "body",
                PartRole::Inline => "inline",
                PartRole::Attachment => "attachment",
                PartRole::Calendar => "calendar",
                PartRole::Plumbing => "plumbing",
            };
            format!(
                "{} {} {role} {}",
                p.id,
                p.mime,
                p.name.as_deref().unwrap_or("-")
            )
        })
        .collect()
}

#[test]
fn a_full_message_arrives_as_it_was_written() {
    let photo: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let (raw, m) = build(Content {
        text: None,
        html: Some("<div>Hallo Jürgen,<br>siehe <a href=\"https://x.org/\">hier</a> <img src=\"cid:p1@x\"></div>".into()),
        inline: vec![picture("p1@x", vec![1, 2, 3])],
        attachments: vec![
            file("Übersicht 2024.pdf", "application/pdf", photo.clone()),
            file("/home/ann/notes \"x\".txt", "text/plain", "größer".as_bytes()),
        ],
        calendar: None,
    });
    let h = &m.headers;
    let want = headers();
    assert_eq!(h.from, [want.from]);
    assert_eq!(h.to, want.to);
    assert_eq!(h.cc, want.cc);
    assert_eq!(h.subject, want.subject);
    assert_eq!(h.date, Some(want.date));
    assert!(
        h.message_id
            .as_ref()
            .is_some_and(|id| id.ends_with("@xn--mnchen-3ya.example"))
    );
    assert_eq!(
        shape(&m.parts),
        [
            "1.1.1 text/plain body -",
            "1.1.2 text/html body -",
            "1.2 image/png inline logo.png",
            "2 application/pdf attachment Übersicht 2024.pdf",
            "3 text/plain attachment notes 'x'.txt",
        ]
    );
    assert_eq!(part_bytes(&raw, "2").unwrap(), photo);
    assert_eq!(part_bytes(&raw, "3").unwrap(), "größer".as_bytes());
    assert_eq!(
        m.body.text.as_deref().map(str::trim_end),
        Some("Hallo Jürgen,\nsiehe hier <https://x.org/>")
    );
    assert!(m.body.html.unwrap().contains("Hallo Jürgen,<br>"));
}

#[test]
fn simple_messages_stay_simple() {
    let text = "Hi,\n\n> quoted\nFrom here on: a long paragraph that has to be wrapped somewhere because it does not fit into one line.\n  indented\n-- \nAnn\n";
    let (raw, m) = build(Content {
        text: Some(text.into()),
        ..Content::default()
    });
    assert_eq!(shape(&m.parts), ["1 text/plain body -"]);
    assert_eq!(m.body.text.as_deref(), Some(text));
    assert!(!String::from_utf8(raw).unwrap().contains("multipart"));
    let (_, m) = build(Content::default());
    assert_eq!(m.body.text.unwrap_or_default().trim(), "");
}

#[test]
fn calendar_replies_are_an_alternative() {
    let ics = "BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nEND:VCALENDAR\r\n";
    let (_, m) = build(Content {
        text: Some("Ann accepted".into()),
        calendar: Some(Calendar {
            method: "reply\r\nX: y".into(),
            ics: ics.into(),
        }),
        ..Content::default()
    });
    assert_eq!(
        shape(&m.parts),
        ["1 text/plain body -", "2 text/calendar calendar -"]
    );
    assert_eq!(
        m.body.calendar.unwrap().replace("\r\n", "\n"),
        ics.replace("\r\n", "\n")
    );
}

#[test]
fn attached_messages() {
    let fine = "Subject: inner\r\n\r\nHi there \r\n";
    for (data, mime) in [
        (fine.to_owned(), "message/rfc822"),
        // Would not survive the way as they are.
        (
            "Subject: inner\r\n\r\nGrüße\r\n".to_owned(),
            "application/octet-stream",
        ),
        (
            "Subject: inner\r\n\r\nFrom x\r\n".to_owned(),
            "application/octet-stream",
        ),
        (
            "Subject: inner\n\nx\n".to_owned(),
            "application/octet-stream",
        ),
        (
            "Subject: inner\r\n\r\nno line end".to_owned(),
            "application/octet-stream",
        ),
        (
            format!("Subject: inner\r\n\r\n{}\r\n", "x".repeat(2000)),
            "application/octet-stream",
        ),
        (String::new(), "application/octet-stream"),
    ] {
        let (raw, m) = build(Content {
            attachments: vec![file("fw.eml", "message/rfc822", data.clone())],
            ..Content::default()
        });
        assert_eq!(
            shape(&m.parts),
            [
                "1 text/plain body -",
                &format!("2 {mime} attachment fw.eml")
            ]
        );
        let part = part_bytes(&raw, "2").unwrap();
        assert_eq!(String::from_utf8(part).unwrap(), data);
    }
}

#[test]
fn hidden_recipients_stay_hidden_in_a_forwarded_message() {
    let entity = block_on(
        Content {
            html: Some("<div>Hi</div>".into()),
            ..Content::default()
        }
        .into_entity(),
    )
    .unwrap();
    let hidden = [
        Address::new(Some("The Secret One"), "secret@x.org"),
        Address::new(
            None,
            "secret2@a.very.long.domain.that.gets.folded.example.org",
        ),
    ];
    let h = headers();
    let copy =
        |bcc: &[Address]| String::from_utf8(bytes(&h.own_copy(bcc, &entity).unwrap())).unwrap();
    let (sent, without) = (copy(&hidden), copy(&[]));
    assert!(sent.contains("secret@x.org") && sent.contains("secret2@"));

    let octets = "application/octet-stream";
    let is = "message/rfc822";
    for (change, mime, arrives_as) in [
        (&(|s: &str| s.to_owned()) as &dyn Fn(&str) -> String, is, is),
        (&|s: &str| s.to_owned(), "Message/RFC822; charset=utf-8", is),
        (&|s: &str| s.to_owned(), "message/global", octets),
        // Not fit to be sent as it is.
        (&|s: &str| format!("{s}Gr\u{fc}\u{df}e\r\n"), is, octets),
        (&|s: &str| s.replace("\r\n", "\n"), is, octets),
        (&|s: &str| s.replace("Bcc: ", "resent-bcc :"), is, is),
        // Only the hidden names would keep it from being sent as it is.
        (
            &|s: &str| s.replace("The Secret One", "Der Gr\u{f6}\u{df}te"),
            is,
            is,
        ),
    ] {
        let (raw, m) = build(Content {
            attachments: vec![file("sent.eml", mime, change(&sent))],
            ..Content::default()
        });
        assert_eq!(m.parts[1].mime, arrives_as, "{mime}");
        assert!(!String::from_utf8_lossy(&raw).contains("ecret"));
        let part = String::from_utf8(part_bytes(&raw, "2").unwrap()).unwrap();
        assert_eq!(part, change(&without), "{mime}");
    }
    // A file is a file, whatever is in it.
    let (raw, _) = build(Content {
        attachments: vec![file("a.txt", "text/plain", "Bcc: me@x.org\r\n")],
        ..Content::default()
    });
    assert_eq!(part_bytes(&raw, "2").unwrap(), b"Bcc: me@x.org\r\n");
}

#[test]
fn odd_values_do_no_harm() {
    let mut h = headers();
    h.subject = "x\r\nBcc: evil@x.org\r\n\r\nbody".into();
    h.in_reply_to = Some("a\r\nBcc: x".into());
    h.references = vec![
        "ok@x".into(),
        "a> <b".into(),
        "c\u{e4}@x".into(),
        String::new(),
        "d@x".into(),
    ];
    h.message_id = "broken\r\nid".into();
    h.autocrypt = Some(format!(
        "addr=j@münchen.example; keydata=\r\n {}\r\nBcc: x",
        "A".repeat(300)
    ));
    h.receipt_to = Some(h.from.clone());
    h.high_priority = true;
    h.to.clear();
    h.cc.clear();
    let entity = block_on(Content::default().into_entity()).unwrap();
    let raw = bytes(&h.message(&entity).unwrap());
    check_transport(&raw);
    let p = parse_headers(&raw);
    assert_eq!(p.subject, "x Bcc: evil@x.org body");
    assert!(p.bcc.is_empty() && p.in_reply_to.is_empty() && p.to.is_empty());
    assert_eq!(p.references, ["ok@x", "d@x"]);
    assert!(p.message_id.is_some() && p.high_priority);
    assert_eq!(p.disposition_notification_to, [h.from.clone()]);
    let key = p.autocrypt.unwrap();
    assert_eq!(key.replace(' ', "").matches('A').count(), 300, "{key}");
    h.autocrypt = Some(format!(
        "addr=j@x.org; keydata=\n {}",
        format!("{}\n ", "A".repeat(78)).repeat(9)
    ));
    let lines = String::from_utf8(bytes(&h.message(&entity).unwrap()).to_vec()).unwrap();
    let lines: Vec<&str> = lines.split("\r\n").filter(|l| l.contains("AAA")).collect();
    assert_eq!(
        lines.len(),
        78 * 9 / 77 + 1,
        "each is as long as it can be: {lines:?}"
    );

    h.to = vec![Address {
        name: None,
        email: "x@y.org\r\nBcc: z@y.org".into(),
    }];
    assert!(h.message(&entity).is_err());
    h.to = vec![Address::new(None, "jürgen@x.org")];
    assert!(h.message(&entity).is_err());
    h.smtputf8 = true;
    assert_eq!(parse_headers(&bytes(&h.message(&entity).unwrap())).to, h.to);
}

/// The fields of a header with their values in one line, without any of our own parsers.
fn fields(raw: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8(raw.to_vec()).unwrap();
    let (header, _) = text.split_once("\r\n\r\n").unwrap();
    let header = header.replace("\r\n ", " ");
    let lines = header.split("\r\n").map(|l| l.split_once(':').unwrap());
    lines
        .map(|(n, v)| (n.to_owned(), v.trim().to_owned()))
        .collect()
}

/// All values of a field in the header of a message.
fn values(raw: &[u8], name: &str) -> Vec<String> {
    let named = fields(raw).into_iter().filter(|(n, _)| n == name);
    named.map(|(_, value)| value).collect()
}

fn full_header() -> OutgoingHeaders {
    let mut h = headers();
    h.reply_to = vec![Address::new(None, "team@x.org")];
    h.receipt_to = Some(h.from.clone());
    h.high_priority = true;
    h.in_reply_to = Some("a@x.org".into());
    h.references = (0..9).map(|i| format!("reference-{i}@x.org")).collect();
    h.autocrypt = Some(format!(
        "addr=j@m\u{fc}nchen.example; keydata={}",
        "Abc/".repeat(200)
    ));
    h
}

#[test]
fn the_header_is_copied_into_what_is_encrypted() {
    let h = full_header();
    let outside = h.without_subject();
    let text = || Content {
        text: Some("Hallo".into()),
        ..Content::default()
    };
    let structure = |name: &str| name == "MIME-Version" || name.starts_with("Content-");
    for plain in [block_on(text().into_entity()).unwrap(), difficult()] {
        let expected = parse_message(&bytes(&plain));
        let entity = plain.with_header(&h, Some(&outside)).unwrap();
        let inside = bytes(&entity);
        check_transport(&inside);
        let read = parse_message(&inside);
        assert_eq!(read.protected_subject.as_ref(), Some(&h.subject));
        assert_eq!(read.body, expected.body);
        assert_eq!(shape(&read.parts), shape(&expected.parts));

        let sealed = Entity::encrypted_pgp(source("-----BEGIN PGP MESSAGE-----\r\n"));
        let message = bytes(&outside.message(&sealed).unwrap());
        check_transport(&message);
        assert_eq!(parse_headers(&message).subject, "[...]");
        assert_eq!(parse_message(&message).protected_subject, None);

        // What everybody can read is written down inside, field by field.
        let shown = fields(&message);
        let shown: Vec<_> = shown.iter().filter(|(n, _)| !structure(n)).collect();
        let (records, own): (Vec<_>, Vec<_>) = fields(&inside)
            .into_iter()
            .filter(|(n, _)| !structure(n))
            .partition(|(n, _)| n == "HP-Outer");
        let records: Vec<_> = records
            .iter()
            .map(|(_, v)| v.split_once(": ").unwrap())
            .collect();
        assert!(shown.len() > 12, "{shown:?}");
        assert_eq!(
            records,
            shown
                .iter()
                .map(|(n, v)| (n.as_str(), v.as_str()))
                .collect::<Vec<_>>()
        );
        for (shown, own) in shown.iter().zip(&own) {
            assert_eq!(shown.0, own.0);
            assert_eq!(shown.1 == own.1, shown.0 != "Subject");
        }
        assert_eq!(shown.len(), own.len());
    }
}

#[test]
fn the_header_is_copied_into_what_is_signed() {
    let mut h = full_header();
    let entity = difficult().with_header(&h, None).unwrap();
    let signed = bytes(&entity);
    assert!(!fields(&signed).iter().any(|(n, _)| n == "HP-Outer"));
    let raw = bytes(&h.message(&entity.signed_pgp("x", "pgp-sha512")).unwrap());
    check_transport(&raw);
    let m = parse_message(&raw);
    assert_eq!(m.headers.subject, h.subject);
    assert_eq!(m.protected_subject.as_ref(), Some(&h.subject));
    assert_eq!(part_raw(&raw, "1"), Some(&signed[..]));

    // No subject is not the same as none that is known.
    h.subject.clear();
    let entity = difficult().with_header(&h, None).unwrap();
    let read = parse_message(&bytes(&entity));
    assert_eq!(read.protected_subject.as_deref(), Some(""));
}

#[test]
fn keys_of_the_others_travel_inside() {
    let key = "Abc/".repeat(300);
    let keys = [
        format!("addr=b@x.org; keydata={key}"),
        "addr=j@m\u{fc}nchen.example; keydata=AAAA".into(),
    ];
    let h = headers();
    let entity = difficult()
        .with_header(&h, Some(&h.without_subject()))
        .and_then(|e| e.with_gossip(&keys))
        .unwrap();
    let raw = bytes(&entity);
    check_transport(&raw);
    let read: Vec<String> = parse_message(&raw)
        .gossip
        .iter()
        .map(|v| v.replace(' ', ""))
        .collect();
    assert_eq!(
        read,
        [
            format!("addr=b@x.org;keydata={key}"),
            "addr=j@xn--mnchen-3ya.example;keydata=AAAA".into()
        ]
    );
    let odd = ["addr=nobody; keydata=AAAA".to_owned()];
    assert!(difficult().with_gossip(&odd).is_err());
}

#[test]
fn hidden_recipients_are_only_in_the_own_copy() {
    let mut h = headers();
    let entity = difficult();
    let bcc = [
        Address::new(Some("Boss, The"), "boss@x.org"),
        Address::new(None, "j\u{fc}rgen@x.org"),
    ];
    let read = parse_headers(&bytes(&h.own_copy(&bcc, &entity).unwrap()));
    assert_eq!(read.bcc, bcc);
    assert_eq!((&read.to, &read.cc), (&h.to, &h.cc));

    // A draft of which hardly anything is written yet.
    h.to = vec![Address::new(None, "joh")];
    h.cc.clear();
    h.subject.clear();
    let raw = bytes(&h.own_copy(&[], &entity).unwrap());
    let read = parse_headers(&raw);
    assert!(read.to.is_empty() && read.bcc.is_empty());
    let names: Vec<String> = fields(&raw).into_iter().map(|(n, _)| n).collect();
    assert!(!names.iter().any(|n| n == "To" || n == "Bcc"), "{names:?}");
    assert!(h.message(&entity).is_err());
    h.to.clear();
    assert!(
        fields(&bytes(&h.message(&entity).unwrap()))
            .contains(&("To".into(), "undisclosed-recipients:;".into()))
    );
}

#[test]
fn signatures_verify_and_encrypted_bodies_come_out_unchanged() {
    let content = || Content {
        html: Some("<div>Grüße<br>From here</div>".into()),
        attachments: vec![file("a.bin", "application/x-thing", vec![0u8, 255, 13, 10])],
        ..Content::default()
    };
    let entity = block_on(content().into_entity()).unwrap();
    let signed_data = block_on(entity.to_bytes(1 << 20)).unwrap();
    let armored = "-----BEGIN PGP SIGNATURE-----\n\nAAAA\n-----END PGP SIGNATURE-----\n";

    let raw = bytes(
        &headers()
            .message(&entity.clone().signed_pgp(armored, "pgp-sha512"))
            .unwrap(),
    );
    check_transport(&raw);
    let m = parse_message(&raw);
    let Some(Protection::Signed {
        signed,
        signature,
        micalg,
        whole,
        ..
    }) = m.protection
    else {
        panic!()
    };
    assert_eq!(part_raw(&raw, &signed).unwrap(), signed_data);
    let signature = String::from_utf8(part_bytes(&raw, &signature).unwrap()).unwrap();
    assert_eq!(signature.replace("\r\n", "\n").trim(), armored.trim());
    assert_eq!((micalg.as_deref(), whole), (Some("pgp-sha512"), true));

    let raw = bytes(
        &headers()
            .message(&entity.signed_smime(vec![1u8, 2, 3], "sha-256"))
            .unwrap(),
    );
    let Some(Protection::Signed {
        signed, signature, ..
    }) = parse_message(&raw).protection
    else {
        panic!()
    };
    assert_eq!(part_raw(&raw, &signed).unwrap(), signed_data);
    assert_eq!(part_bytes(&raw, &signature).unwrap(), [1, 2, 3]);

    let message = "-----BEGIN PGP MESSAGE-----\r\n\r\nBBBB\r\n-----END PGP MESSAGE-----\r\n";
    let raw = bytes(
        &headers()
            .message(&Entity::encrypted_pgp(source(message)))
            .unwrap(),
    );
    check_transport(&raw);
    let Some(Protection::Encrypted { data }) = parse_message(&raw).protection else {
        panic!()
    };
    assert_eq!(
        String::from_utf8(part_bytes(&raw, &data).unwrap())
            .unwrap()
            .trim(),
        message.trim()
    );

    for (kind, name) in [
        (SmimeKind::Signed, "signed-data"),
        (SmimeKind::Enveloped, "enveloped-data"),
        (SmimeKind::AuthEnveloped, "authEnveloped-data"),
    ] {
        let raw = bytes(
            &headers()
                .message(&Entity::smime(kind, source(vec![9u8; 200])))
                .unwrap(),
        );
        check_transport(&raw);
        let m = parse_message(&raw);
        let Some(Protection::Smime { data, .. }) = m.protection else {
            panic!()
        };
        assert_eq!(part_bytes(&raw, &data).unwrap(), [9u8; 200]);
        assert!(String::from_utf8(raw).unwrap().contains(name));
    }
}

/// Text that people do not write, but paste.
fn random_text(seed: &mut u64, len: usize, lines: bool) -> String {
    let mut out = String::new();
    for _ in 0..len {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        let n = (*seed >> 12) as usize;
        let pieces = [
            " ",
            "  ",
            "a",
            "word",
            "=?",
            "?=",
            "=20",
            "\"",
            "\\",
            "(",
            ")",
            "<",
            ">",
            ",",
            ";",
            ":",
            "@",
            ".",
            "..",
            "-- ",
            "From ",
            ">",
            "\u{e4}\u{f6}",
            "\u{65e5}\u{672c}\u{8a9e}",
            "\u{1f468}\u{200d}\u{1f469}",
            "\u{a0}",
            "a-very-long-word-without-any-space-in-it-that-goes-on",
            "%41",
            "'",
            "*",
            "_",
            "\t",
        ];
        out.push_str(if lines && n.is_multiple_of(9) {
            "\n"
        } else {
            pieces[n / 9 % pieces.len()]
        });
    }
    out
}

#[test]
fn whatever_is_written_is_what_is_read() {
    let mut seed = 0x1234_5678_9abc_def1;
    let squeeze = |s: &str| {
        s.split([' ', '\t'])
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_owned()
    };
    for i in 0..3000 {
        let mut h = headers();
        h.subject = random_text(&mut seed, i % 60, false);
        let name = random_text(&mut seed, i % 25, false);
        h.to = vec![
            Address {
                name: Some(name),
                email: "a@x.org".into(),
            },
            h.cc[0].clone(),
        ];
        let text = random_text(&mut seed, i % 300, true);
        let data = random_text(&mut seed, i % 100, true);
        let file_name = format!("{}.txt", random_text(&mut seed, i % 40, false));
        let content = Content {
            text: Some(text.clone()),
            attachments: vec![file(&file_name, "text/plain", data.clone())],
            ..Content::default()
        };
        let raw = bytes(
            &h.message(&block_on(content.into_entity()).unwrap())
                .unwrap(),
        );
        check_transport(&raw);
        let m = parse_message(&raw);
        assert_eq!(m.headers.subject, squeeze(&h.subject));
        assert_eq!(m.headers.to.len(), 2, "{:?}", h.to[0]);
        let name = squeeze(h.to[0].name.as_deref().unwrap());
        // Outlook puts names into apostrophes, so a pair of them around a name is taken off.
        let bare = name
            .strip_prefix('\'')
            .and_then(|n| n.strip_suffix('\''))
            .filter(|n| !n.contains('\''));
        let name = bare
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&name);
        assert_eq!(m.headers.to[0].name.as_deref().unwrap_or_default(), name);
        assert_eq!(m.headers.to[0].email, "a@x.org");
        // Spaces at the end of a line are not kept, except for those of the signature mark, and
        // there is one space after the marks of a quote.
        let line = |l: &str| match l.trim_start_matches('>') {
            _ if l == "-- " => l.to_owned(),
            rest if rest.len() < l.len() => {
                format!("{} {}", l.len() - rest.len(), rest.trim_matches(' '))
            }
            _ => l.trim_end_matches(' ').to_owned(),
        };
        let trimmed = |t: &str| {
            t.split('\n')
                .map(line)
                .collect::<Vec<_>>()
                .join("\n")
                .trim_end_matches('\n')
                .to_owned()
        };
        assert_eq!(
            trimmed(m.body.text.as_deref().unwrap_or_default()),
            trimmed(&text),
            "{}",
            String::from_utf8_lossy(&raw)
        );
        assert_eq!(
            m.parts[1].name.as_deref(),
            Some(safe_file_name(&file_name).as_str())
        );
        assert_eq!(part_bytes(&raw, "2").unwrap(), data.as_bytes());
    }
}

/// Hands out its content in small pieces and sometimes has nothing yet, as a file or a pipe does.
struct Slow {
    promised: u64,
    data: Vec<u8>,
}

#[async_trait::async_trait]
impl MessageSource for Slow {
    fn len(&self) -> u64 {
        self.promised
    }
    async fn open(&self) -> pr_types::Result<Box<dyn tokio::io::AsyncRead + Send + Unpin>> {
        tokio::task::yield_now().await;
        let (mut tx, rx) = tokio::io::duplex(1000);
        let data = self.data.clone();
        tokio::spawn(async move {
            for (i, chunk) in data.chunks(777).enumerate() {
                if i % 3 == 0 {
                    tokio::task::yield_now().await;
                }
                if tokio::io::AsyncWriteExt::write_all(&mut tx, chunk)
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(Box::new(rx))
    }
}

#[test]
fn slow_and_shrinking_files() {
    let data: Vec<u8> = (0..50_000u32).map(|i| (i % 256) as u8).collect();
    let content = |promised| Content {
        attachments: vec![Attachment {
            source: Arc::new(Slow {
                promised,
                data: data.clone(),
            }),
            ..file("a", "x/y", "")
        }],
        ..Content::default()
    };
    let (raw, _) = build(content(50_000));
    assert_eq!(part_bytes(&raw, "2").unwrap(), data);
    // Grown since: what was promised is what is sent.
    let (raw, _) = build(content(40_000));
    assert_eq!(part_bytes(&raw, "2").unwrap(), data[..40_000]);
    block_on(async {
        let m = headers()
            .message(&content(50_001).into_entity().await.unwrap())
            .unwrap();
        let mut reader = m.open().await.unwrap();
        let mut out = Vec::new();
        assert!(reader.read_to_end(&mut out).await.is_err());
        assert!(reader.read_to_end(&mut out).await.is_err());
        assert!(m.to_bytes(10).await.is_err());
    });
}

#[test]
fn read_receipts() {
    let original = parse_headers(b"From: Ann <ann@x.org>\r\nTo: j@x.org\r\nSubject: Gr\xc3\xbc\xc3\x9fe\r\nMessage-ID: <1@x.org>\r\nReferences: <0@x.org>\r\nDisposition-Notification-To: ann@x.org\r\n\r\n");
    let me = Address::new(Some("Jürgen"), "j@x.org");
    let request = ReadReceipt {
        original: &original,
        me: &me,
        date: 1_057_049_557,
        automatic: false,
    };
    let (h, entity) = read_receipt(&request).unwrap().unwrap();
    let raw = bytes(&h.message(&entity).unwrap());
    check_transport(&raw);
    let m = parse_message(&raw);
    assert_eq!(m.headers.to, [Address::new(None, "ann@x.org")]);
    assert_eq!(m.headers.subject, "Read: Grüße");
    assert_eq!(m.headers.references, ["0@x.org", "1@x.org"]);
    // Also if the user agreed to it: the program has written it.
    assert!(m.headers.auto_submitted);
    assert_eq!(values(&raw, "Auto-Submitted"), ["auto-replied"]);
    let report = String::from_utf8(part_bytes(&raw, "2").unwrap()).unwrap();
    assert_eq!(
        report.trim_end(),
        "Final-Recipient: rfc822;j@x.org\r\nOriginal-Message-ID: <1@x.org>\r\nDisposition: manual-action/MDN-sent-manually; displayed"
    );
    let nobody = parse_headers(b"Subject: x\r\n\r\n");
    assert!(
        read_receipt(&ReadReceipt {
            original: &nobody,
            ..request
        })
        .unwrap()
        .is_none()
    );
}

#[test]
fn messages_say_whether_a_person_sent_them() {
    let text = Content {
        text: Some("Hi\n".into()),
        ..Content::default()
    };
    let text = block_on(text.into_entity()).unwrap();
    for (automatic, keyword) in [
        (Automatic::No, vec![]),
        (Automatic::Replied, vec!["auto-replied"]),
        (Automatic::Forwarded, vec!["auto-forwarded"]),
        (Automatic::Generated, vec!["auto-generated"]),
    ] {
        let h = OutgoingHeaders {
            automatic,
            ..headers()
        };
        // What is outside of an encrypted message has to say it, too, and so has the user's own copy.
        for h in [&h, &h.without_subject()] {
            let m = h.message(&text).unwrap();
            for raw in [bytes(&m), bytes(&h.own_copy(&[], &text).unwrap())] {
                assert_eq!(values(&raw, "Auto-Submitted"), keyword);
                assert_eq!(parse_headers(&raw).auto_submitted, !keyword.is_empty());
            }
        }
    }
    assert_eq!(headers().automatic, Automatic::default());
}

#[test]
fn answers_refer_to_the_conversation() {
    let mut parent = parse_headers(b"Message-ID: <3@x>\r\nReferences: <1@x> <2@x>\r\n\r\n");
    assert_eq!(reply_references(&parent), ["1@x", "2@x", "3@x"]);
    parent.references = (0..500).map(|i| format!("{i}@x")).collect();
    let ids = reply_references(&parent);
    assert_eq!(
        (
            ids.len(),
            ids[0].as_str(),
            ids[1].as_str(),
            ids[29].as_str()
        ),
        (30, "0@x", "472@x", "3@x")
    );
    let only_reply = parse_headers(b"Message-ID: <3@x>\r\nIn-Reply-To: <2@x>\r\n\r\n");
    assert_eq!(reply_references(&only_reply), ["2@x", "3@x"]);

    for (subject, reply, forward) in [
        ("Hi", "Re: Hi", "Fwd: Hi"),
        ("Re: Hi", "Re: Hi", "Fwd: Re: Hi"),
        ("RE: AW: Re[2]: Hi", "Re: Hi", "Fwd: RE: AW: Re[2]: Hi"),
        ("Fwd: Hi", "Re: Fwd: Hi", "Fwd: Hi"),
        ("回复：你好", "Re: 你好", "Fwd: 回复：你好"),
        ("Report: x", "Re: Report: x", "Fwd: Report: x"),
        ("", "Re:", "Fwd:"),
    ] {
        assert_eq!(reply_subject(subject), reply);
        assert_eq!(forward_subject(subject), forward);
    }
    for (from, domain) in [
        ("a@x.org", "x.org"),
        ("a@localhost", "mail.invalid"),
        ("", "mail.invalid"),
        ("a@[1.2.3.4]", "mail.invalid"),
    ] {
        let id = new_message_id(from);
        assert!(
            id.ends_with(&format!("@{domain}")) && id.len() == 33 + domain.len(),
            "{id}"
        );
        assert_ne!(id, new_message_id(from));
    }
}

/// A directory for the files of one test, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("mime-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        Self(dir)
    }
    fn write(&self, name: &str, data: &[u8]) {
        std::fs::write(self.0.join(name), data).unwrap();
    }
    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.0.join(name)).unwrap()
    }
    /// Runs a program in the directory. `None` if it is not installed. Only on Linux: elsewhere another program
    /// may have its name.
    fn run(&self, program: &str, args: &str) -> Option<bool> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let args = args
            .split_whitespace()
            .map(|a| if a == "''" { "" } else { a });
        let output = Command::new(program)
            .args(args)
            .current_dir(&self.0)
            .env("GNUPGHOME", &self.0)
            .output();
        match output {
            Ok(o) => {
                if !o.status.success() {
                    eprintln!("{program}: {}", String::from_utf8_lossy(&o.stderr));
                }
                Some(o.status.success())
            }
            Err(_) => {
                eprintln!("skipped: there is no {program}");
                None
            }
        }
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("files are left in {}", self.0.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn difficult() -> Entity {
    let content = Content {
        html: Some("<div>Grüße  <br>From here<br>.</div>".into()),
        inline: vec![picture("p@x", vec![7; 1000])],
        attachments: vec![
            file("a.bin", "application/x-thing", vec![0u8, 255, 13, 10]),
            file(
                "Größe.eml",
                "message/rfc822",
                "Subject: x\r\n\r\ntrailing space \r\n",
            ),
        ],
        ..Content::default()
    };
    block_on(content.into_entity()).unwrap()
}

/// OpenSSL reads the message with its own parser.
#[test]
fn openssl_accepts_what_we_send() {
    let dir = Dir::new("openssl");
    let entity = difficult();
    let plain = bytes(&entity);
    dir.write("entity", &plain);
    let new_key = "req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout key.pem -out cert.pem -days 2 -subj /CN=Test";
    if dir.run("openssl", new_key).is_none() {
        return;
    }
    assert_eq!(dir.run("openssl", "cms -sign -binary -in entity -signer cert.pem -inkey key.pem -md sha256 -outform DER -out sig"), Some(true));
    dir.write(
        "signed.eml",
        &bytes(
            &headers()
                .message(&entity.clone().signed_smime(dir.read("sig"), "sha-256"))
                .unwrap(),
        ),
    );
    assert_eq!(
        dir.run(
            "openssl",
            "cms -verify -in signed.eml -CAfile cert.pem -purpose any -out back"
        ),
        Some(true)
    );
    assert_eq!(dir.read("back"), plain);

    assert_eq!(
        dir.run(
            "openssl",
            "cms -encrypt -binary -aes-256-gcm -in entity -outform DER -out enc -recip cert.pem"
        ),
        Some(true)
    );
    dir.write(
        "enc.eml",
        &bytes(
            &headers()
                .message(&Entity::smime(
                    SmimeKind::AuthEnveloped,
                    source(dir.read("enc")),
                ))
                .unwrap(),
        ),
    );
    assert_eq!(
        dir.run(
            "openssl",
            "cms -decrypt -binary -in enc.eml -recip cert.pem -inkey key.pem -out back2"
        ),
        Some(true)
    );
    assert_eq!(dir.read("back2"), plain);
}

#[test]
fn gnupg_accepts_what_we_send() {
    let dir = Dir::new("gnupg");
    let entity = difficult();
    dir.write("entity", &bytes(&entity));
    let key = "--batch --quiet --passphrase '' --quick-gen-key j@x.org ed25519 default never";
    if dir.run("gpg", key).is_none() {
        return;
    }
    assert_eq!(
        dir.run(
            "gpg",
            "--batch --armor --digest-algo SHA512 --detach-sign --output sig entity"
        ),
        Some(true)
    );
    let signature = String::from_utf8(dir.read("sig")).unwrap();
    let raw = bytes(
        &headers()
            .message(&entity.signed_pgp(&signature, "pgp-sha512"))
            .unwrap(),
    );
    // Cut out by hand, without any of our parsers.
    let raw = String::from_utf8(raw).unwrap();
    let boundary = raw
        .split("boundary=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let parts: Vec<&str> = raw.split(&format!("--{boundary}")).collect();
    dir.write(
        "signed",
        parts[1]
            .strip_prefix("\r\n")
            .unwrap()
            .strip_suffix("\r\n")
            .unwrap()
            .as_bytes(),
    );
    dir.write(
        "sig2",
        parts[2].split_once("\r\n\r\n").unwrap().1.as_bytes(),
    );
    assert_eq!(dir.run("gpg", "--batch --verify sig2 signed"), Some(true));
    dir.run("gpgconf", "--kill all");
}

/// Python's email package reports every deviation from the standard as a defect.
#[test]
fn python_reads_what_we_send() {
    if !cfg!(target_os = "linux") {
        return eprintln!("skipped: only on Linux");
    }
    let dir = Dir::new("python");
    let long = "Ein sehr langer Name mit Umlauten äöü und noch viel mehr Text ".repeat(3);
    let mut h = headers();
    h.to = vec![
        Address::new(Some("Doe, John \"Joe\" \\"), "john@x.org"),
        Address::new(Some(long.trim()), "\"odd one\"@x.org"),
        Address::new(
            Some("日本語の名前がとても長い場合はどうなるでしょうかと思いました"),
            "b@x.org",
        ),
        Address::new(Some("a@b.c (d) <e>"), "c@x.org"),
    ];
    h.subject = format!("  {long} 🎄🎄 =?x?= 日本語 end  of  subject");
    h.references = (0..40)
        .map(|i| format!("{i}.r{}@x.org", "r".repeat(i)))
        .collect();
    let files = [
        (
            "Übersicht für 2024 – Entwurf.pdf",
            "application/pdf",
            vec![0u8; 5000],
        ),
        (
            "a\"b\\c;d=e'f.txt",
            "text/plain",
            "größer\r\n".as_bytes().to_vec(),
        ),
        ("100%.csv", "text/csv", b"a,b\n".to_vec()),
        (&"ü".repeat(90), "x/y; z", Vec::new()),
    ];
    let text = "Grüße aus Köln,\n\n> zitiert\n>> doppelt\nFrom here\n.\n\ttab\n-- \nAnn\n";
    let content = Content {
        text: Some(text.into()),
        html: Some(format!("<div>{}</div>", "ß x ".repeat(500))),
        inline: vec![picture("p1@x", vec![1u8; 57])],
        attachments: files
            .iter()
            .map(|(n, m, d)| file(n, m, d.clone()))
            .collect(),
        calendar: None,
    };
    let raw = bytes(
        &h.message(&block_on(content.into_entity()).unwrap())
            .unwrap(),
    );
    check_transport(&raw);
    dir.write("m.eml", &raw);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/peer/built.py");
    let output = match Command::new("python3")
        .arg("-I")
        .arg(script)
        .arg(dir.0.join("m.eml"))
        .output()
    {
        Ok(o) => o,
        Err(_) => return eprintln!("skipped: there is no python3"),
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let got: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let people = |list: &[Address]| -> serde_json::Value {
        list.iter()
            .map(|a| serde_json::json!([a.name.clone().unwrap_or_default(), a.email]))
            .collect()
    };
    let mut from = h.from.clone();
    from.email = "j@xn--mnchen-3ya.example".into();
    assert_eq!(got["from"], people(&[from]));
    assert_eq!(got["to"], people(&h.to));
    assert_eq!(got["cc"], people(&h.cc));
    assert_eq!(got["subject"], h.subject.as_str());
    assert_eq!(got["date"], h.date);
    let ids: Vec<String> = h.references.iter().map(|r| format!("<{r}>")).collect();
    assert_eq!(got["references"], serde_json::json!(ids));
    // Python does not undo the extra space of format=flowed.
    assert_eq!(got["text"], text.replace("\nFrom", "\n From"));
    let names: Vec<_> = got["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str())
        .collect();
    let safe: Vec<String> = files.iter().map(|f| safe_file_name(f.0)).collect();
    let want: Vec<Option<&str>> = [None, None, Some("logo.png")]
        .into_iter()
        .chain(safe.iter().map(|n| Some(n.as_str())))
        .collect();
    assert_eq!(names, want);
    for (part, (_, _, data)) in got["parts"].as_array().unwrap().iter().skip(3).zip(&files) {
        use sha2::Digest;
        let hash: String = sha2::Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(part["sha256"], hash.as_str());
    }
}
