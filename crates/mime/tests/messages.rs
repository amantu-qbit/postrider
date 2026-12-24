//! Tricky messages, compared with results that were checked by hand, and with what Python's
//! `email` package makes of them.

use pr_mime::{
    Body, Parsed, Protection, assemble, canonical_line_endings, html_to_text, parse_decrypted,
    parse_message, part_bytes, part_raw,
};
use pr_types::{EncodedPart, PartRole, RemotePart, TransferEncoding};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn messages() -> Vec<(String, Vec<u8>)> {
    let mut all: Vec<_> = std::fs::read_dir(fixtures().join("mail"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .map(|p| {
            (
                p.file_stem().unwrap().to_str().unwrap().to_owned(),
                std::fs::read(p).unwrap(),
            )
        })
        .collect();
    all.sort();
    all
}

fn addresses(list: &[pr_types::Address]) -> String {
    let one = |a: &pr_types::Address| match &a.name {
        Some(n) => format!("{n} <{}>", a.email),
        None => a.email.clone(),
    };
    list.iter().map(one).collect::<Vec<_>>().join("; ")
}

/// Everything we understood of a message, for people to read.
fn describe(raw: &[u8]) -> String {
    let p = parse_message(raw);
    let h = &p.headers;
    let mut out = String::new();
    let mut line = |name: &str, value: String| {
        if !value.is_empty() {
            writeln!(out, "{name}: {value}").unwrap();
        }
    };
    line("date", h.date.map(|d| d.to_string()).unwrap_or_default());
    line("from", addresses(&h.from));
    line("sender", addresses(h.sender.as_slice()));
    line("reply-to", addresses(&h.reply_to));
    line("to", addresses(&h.to));
    line("cc", addresses(&h.cc));
    line("subject", h.subject.clone());
    line("id", h.message_id.clone().unwrap_or_default());
    line("in-reply-to", h.in_reply_to.join(" "));
    line("references", h.references.join(" "));
    line("list", h.list_id.clone().unwrap_or_default());
    line("unsubscribe", h.list_unsubscribe.join(" "));
    for part in &p.parts {
        let views = [(part.in_text, "text"), (part.in_html, "html")];
        let views: Vec<_> = views.iter().filter(|v| v.0).map(|v| v.1).collect();
        let bytes = part_bytes(raw, &part.id).unwrap();
        writeln!(
            out,
            "part {} {} {:?} [{}]{}{}{} {} bytes",
            part.id,
            part.mime,
            part.role,
            views.join(" "),
            part.charset
                .as_ref()
                .map(|c| format!(" charset={c}"))
                .unwrap_or_default(),
            part.name
                .as_ref()
                .map(|n| format!(" name={n:?}"))
                .unwrap_or_default(),
            part.content_id
                .as_ref()
                .map(|c| format!(" cid={c}"))
                .unwrap_or_default(),
            bytes.len(),
        )
        .unwrap();
    }
    if let Some(protection) = &p.protection {
        writeln!(out, "{protection:?}").unwrap();
    }
    if p.body.truncated {
        out.push_str("truncated\n");
    }
    for (name, view) in [
        ("text", &p.body.text),
        ("html", &p.body.html),
        ("calendar", &p.body.calendar),
    ] {
        if let Some(view) = view {
            writeln!(out, "--- {name}").unwrap();
            for l in view.lines() {
                writeln!(
                    out,
                    "| {}",
                    l.replace(' ', if l.ends_with(' ') { "\u{b7}" } else { " " })
                )
                .unwrap();
            }
        }
    }
    out
}

/// With `PR_BLESS=1` the results are written instead of compared. Read them before committing.
#[test]
fn tricky_messages_are_understood() {
    let mut wrong = Vec::new();
    for (name, raw) in messages() {
        let got = describe(&raw);
        let path = fixtures().join("expected").join(format!("{name}.txt"));
        if std::env::var_os("PR_BLESS").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &got).unwrap();
        } else if std::fs::read_to_string(&path).unwrap_or_default() != got {
            wrong.push(format!("== {name}\n{got}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn line_endings_make_no_difference_to_what_is_read() {
    for (name, raw) in messages() {
        let unix: Vec<u8> = raw.iter().copied().filter(|b| *b != b'\r').collect();
        let (a, b) = (parse_message(&raw), parse_message(&unix));
        assert_eq!(a.headers, b.headers, "{name}");
        let text = |p: &pr_mime::Parsed| p.body.text.as_ref().map(|t| t.replace("\r\n", "\n"));
        assert_eq!(text(&a), text(&b), "{name}");
        let ids = |p: &pr_mime::Parsed| {
            p.parts
                .iter()
                .map(|p| (p.id.clone(), p.role))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&a), ids(&b), "{name}");
        assert_eq!(
            canonical_line_endings(&unix),
            canonical_line_endings(&raw),
            "{name}"
        );
    }
}

#[test]
fn signed_parts_are_returned_byte_for_byte() {
    let raw = std::fs::read(fixtures().join("mail/signed-pgp.eml")).unwrap();
    let signed = part_raw(&raw, "1").unwrap();
    // The line break in front of the boundary belongs to the boundary (RFC 1847, 2.1).
    assert_eq!(
        String::from_utf8_lossy(signed),
        "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\
         \r\nSigned text with trailing space=20\r\n"
    );
    let raw = std::fs::read(fixtures().join("mail/signed-inside-list.eml")).unwrap();
    assert_eq!(
        part_raw(&raw, "1.1").unwrap(),
        b"Content-Type: text/plain\r\n\r\nSigned"
    );
}

/// A signature covers one part. Anybody can put more behind it, which has to be seen, but not as signed.
#[test]
fn parts_added_to_a_signed_message() {
    let message = |more: &str| {
        let signed = "--s\r\n\r\nSee you at noon.\r\n";
        let signature = "--s\r\nContent-Type: application/pgp-signature\r\n\r\nx\r\n";
        let head = "Content-Type: multipart/signed; boundary=s\r\n\r\n";
        parse_message(format!("{head}{signed}{signature}{more}--s--\r\n").as_bytes())
    };
    let inner =
        "--s\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n\r\nPay.\r\n--x--\r\n";
    for (more, whole, text) in [
        ("", true, "See you at noon."),
        ("--s\r\n\r\nPay.\r\n", false, "Pay."),
        (inner, false, "Pay."),
    ] {
        let m = message(more);
        let Some(Protection::Signed { whole: w, .. }) = m.protection else {
            panic!("{:?}", m.protection)
        };
        assert_eq!(w, whole, "{more}");
        let shown = m.body.text.unwrap();
        assert!(shown.contains("See you at noon.") && shown.contains(text));
    }
}

#[test]
fn sections_of_attached_messages_can_be_read() {
    let raw = std::fs::read(fixtures().join("mail/attached-message.eml")).unwrap();
    assert_eq!(part_bytes(&raw, "2.2").unwrap(), b"a,b");
    assert_eq!(part_bytes(&raw, "2.1").unwrap(), b"Inner text");
    assert!(
        part_bytes(&raw, "2")
            .unwrap()
            .starts_with(b"From: bob@example.com\r\n")
    );
    for id in [
        "",
        "0",
        "4",
        "1.2",
        "2.3",
        "2.1.2",
        "1.",
        "x",
        "99999999999999999999",
    ] {
        assert_eq!(part_bytes(&raw, id), None, "{id}");
    }
    let raw = std::fs::read(fixtures().join("mail/plain.eml")).unwrap();
    assert!(part_bytes(&raw, "1").unwrap().starts_with(b"Hi Bob"));
    assert_eq!(part_bytes(&raw, "2"), None);
}

#[test]
fn a_subject_inside_of_the_encryption_is_found() {
    let subject = |kind: &str| {
        let entity = format!(
            "Content-Type: multipart/mixed; boundary=\"b\"{kind}\r\nFrom: a@example.org\r\n\
             Subject: =?utf-8?Q?Gr=C3=BC=C3=9Fe?=\r\n\r\n--b\r\n\r\nHello\r\n--b--\r\n"
        );
        parse_message(entity.as_bytes()).protected_subject
    };
    let found = Some("Gr\u{fc}\u{df}e".to_owned());
    assert_eq!(subject("; protected-headers=\"v1\""), found);
    assert_eq!(subject("; hp=\"cipher\""), found);
    // Without the mark it is an accident, or a whole message that was encrypted.
    assert_eq!(subject(""), None);
    let only = |entity: &str| parse_message(entity.as_bytes()).protected_subject;
    assert_eq!(only("Content-Type: text/plain; hp=clear\r\n\r\nx"), None);
    // That there is none is said as well.
    assert_eq!(
        only("Content-Type: text/plain; hp=clear\r\nSubject:\r\n\r\nx"),
        Some(String::new())
    );
    // Many programs sign first and encrypt the result. The header is under the signature then.
    let signed = |inside: &str| {
        only(&format!(
            "Subject: outside\r\nContent-Type: multipart/signed; boundary=s\r\n\r\n--s\r\n\
             Content-Type: text/plain{inside}\r\nSubject: inside\r\n\r\nx\r\n--s\r\n\
             Content-Type: application/pgp-signature\r\n\r\nx\r\n--s--\r\n"
        ))
    };
    assert_eq!(signed("; hp=\"cipher\""), Some("inside".into()));
    assert_eq!(signed(""), None);
}

/// Whoever answers has to be able to rely on it: an address that was added outside must not get the
/// decrypted text back.
#[test]
fn the_header_inside_is_handed_over() {
    let inside =
        "From: Alice <alice@example.net>\r\nTo: bob@example.net\r\nReply-To: a2@example.net\r\n";
    let outside = "From: Alice <alice@example.net>\r\nTo: bob@example.net\r\n\
                   Cc: mallory@evil.example\r\nReply-To: mallory@evil.example\r\n";
    for mark in ["hp=\"cipher\"", "hp=clear", "protected-headers=\"v1\""] {
        let payload = format!("Content-Type: text/plain; {mark}\r\n{inside}\r\nHello");
        let signed = |head: &str| {
            format!(
                "{head}Content-Type: multipart/signed; boundary=s\r\n\r\n--s\r\n{payload}\r\n--s\r\n\
                 Content-Type: application/pgp-signature\r\n\r\nx\r\n--s--\r\n"
            )
        };
        for (raw, sender) in [(payload.clone(), 1), (signed(""), 0), (signed(outside), 1)] {
            for parsed in [
                parse_decrypted(raw.as_bytes()),
                parse_message(raw.as_bytes()),
            ] {
                let h = parsed.protected.unwrap();
                assert_eq!(addresses(&h.to), "bob@example.net");
                assert_eq!(addresses(&h.reply_to), "a2@example.net");
                assert!(h.cc.is_empty(), "{h:?}");
                // What is outside stays there.
                assert_eq!(parsed.headers.from.len(), sender, "{raw}");
                assert_eq!(parsed.headers.reply_to.len(), sender, "{raw}");
            }
        }
    }
    // Without the mark nobody says that these fields are the ones that count.
    for kind in [
        "text/plain",
        "message/rfc822",
        "text/plain; hp-legacy-display=1",
    ] {
        let raw = format!("Content-Type: {kind}\r\n{inside}\r\nHello");
        assert_eq!(parse_decrypted(raw.as_bytes()).protected, None, "{kind}");
    }
    // Further down they belong to somebody else.
    let raw = format!(
        "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
         Content-Type: text/plain; hp=cipher\r\n{inside}\r\nHello\r\n--b--\r\n"
    );
    assert_eq!(parse_decrypted(raw.as_bytes()).protected, None);
}

#[test]
fn an_attached_message_without_a_name_is_called_by_its_subject() {
    let attached = |head: &str, message: &str| {
        let raw = format!(
            "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\nSee below\r\n--b\r\n{head}\r\n\r\n\
             {message}\r\n--b--\r\n"
        );
        parse_message(raw.as_bytes()).parts.pop().unwrap()
    };
    let rfc822 = "Content-Type: message/rfc822";
    let offer = "From: a@x.example\r\nSubject: =?utf-8?Q?Angebot_f=C3=BCr?=\r\n =?utf-8?Q?_dich?=\r\n\r\nHello";
    let part = attached(rfc822, offer);
    assert_eq!(
        (part.mime.as_str(), part.name.as_deref()),
        ("message/rfc822", Some("Angebot für dich"))
    );
    for (head, message, name) in [
        (
            &*format!("{rfc822}; name=\"kept.eml\""),
            offer,
            Some("kept.eml"),
        ),
        (rfc822, "From: a@x.example\r\n\r\nSubject: not this", None),
        (rfc822, "Subject: \r\n\r\nHello", None),
        ("Content-Type: application/octet-stream", offer, None),
    ] {
        assert_eq!(
            attached(head, message).name.as_deref(),
            name,
            "{head}\n{message}"
        );
    }
}

/// The examples of RFC 9788, appendix D.
#[test]
fn a_header_repeated_in_the_text_is_left_out() {
    let source = |kind: &str, marks: &str, content: &str| {
        format!(
            "Date: Fri, 21 Jan 2022 20:40:48 -0500\r\n\
             From: Alice <alice@example.net>\r\n\
             To: Bob <bob@example.net>\r\n\
             Subject: Dinner plans\r\n\
             Message-ID: <text-plain-legacy-display@lhp.example>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: {kind}; charset=\"us-ascii\"; {marks}\r\n\
             HP-Outer: Date: Fri, 21 Jan 2022 20:40:48 -0500\r\n\
             HP-Outer: From: Alice <alice@example.net>\r\n\
             HP-Outer: To: Bob <bob@example.net>\r\n\
             HP-Outer: Subject: [...]\r\n\
             HP-Outer: Message-ID: <text-plain-legacy-display@lhp.example>\r\n\r\n{content}"
        )
    };
    let message = |kind: &str, marks: &str, content: &str| {
        parse_decrypted(source(kind, marks, content).as_bytes())
    };
    let marks = "hp-legacy-display=\"1\"; \r\n hp=\"cipher\"";
    let invitation = "Let's meet at Rama's Roti Shop at 8pm and go to the park\r\nfrom there.\r\n";

    let text = format!("Subject: Dinner plans\r\n\r\n{invitation}");
    let m = message("text/plain", marks, &text);
    assert_eq!(m.protected_subject.as_deref(), Some("Dinner plans"));
    assert_eq!(m.protected.as_ref().unwrap().to[0].email, "bob@example.net");
    let read = |m: Parsed| m.body.text.unwrap().replace("\r\n", "\n");
    let invitation_only = invitation.replace("\r\n", "\n");
    assert_eq!(read(m), invitation_only);

    let html = format!(
        "<html><head><title></title></head><body>\r\n\
         <div class=\"header-protection-legacy-display\">\r\n\
         <pre>Subject: Dinner plans</pre>\r\n</div>\r\n<p>\r\n{invitation}</p>\r\n</body>\r\n</html>\r\n"
    );
    let m = message("text/html", marks, &html);
    let shown = m.body.html.unwrap();
    assert!(!shown.contains("Dinner") && shown.contains("Let's meet"));
    assert_eq!(
        html_to_text(&shown).trim(),
        invitation_only.replace('\n', " ").trim()
    );

    // Nothing is hidden if the sender did not mean it to be encrypted, and none of a text that does
    // not have such lines.
    for marks in [
        "hp-legacy-display=1",
        "hp-legacy-display=1; hp=clear",
        "hp=cipher",
    ] {
        let m = message("text/plain", marks, &text);
        assert!(
            read(m).starts_with("Subject: Dinner plans\n\nLet's"),
            "{marks}"
        );
    }
    assert_eq!(
        read(message("text/plain", marks, invitation)),
        invitation_only
    );

    // A message can say that it was encrypted. If it was not, all others show its first paragraph.
    let m = parse_message(source("text/plain", marks, &text).as_bytes());
    assert!(read(m).starts_with("Subject: Dinner plans\n\nLet's"));
    let m = parse_message(source("text/html", marks, &html).as_bytes());
    assert!(m.body.html.unwrap().contains("Subject: Dinner plans"));
}

/// What programs did before that standard.
#[test]
fn a_part_that_repeats_the_header_is_left_out() {
    for kind in ["text/rfc822-headers", "text/plain"] {
        let source = |marks: &str| {
            format!(
                "Content-Type: multipart/mixed; boundary=b; protected-headers=\"v1\"\r\n\
                 Subject: Dinner plans\r\n\r\n--b\r\n\
                 Content-Type: {kind}{marks}\r\nContent-Disposition: inline\r\n\r\n\
                 Subject: Dinner plans\r\n\r\n--b\r\n\
                 Content-Type: text/plain\r\n\r\nAt eight?\r\n--b--\r\n"
            )
        };
        let marked = source("; protected-headers=\"v1\"");
        let m = parse_decrypted(marked.as_bytes());
        assert_eq!(m.body.text.unwrap().trim(), "At eight?");
        assert_eq!(m.parts[0].role, PartRole::Plumbing);
        assert_eq!(m.parts.len(), 2);
        let m = parse_decrypted(source("").as_bytes());
        assert_ne!(m.parts[0].role, PartRole::Plumbing);
        // Nobody has encrypted this one.
        let m = parse_message(marked.as_bytes());
        assert_ne!(m.parts[0].role, PartRole::Plumbing);
    }
}

/// Mutt marks the text itself when it signs. That is no repetition.
#[test]
fn a_marked_text_is_the_message() {
    let entity =
        "Content-Type: text/plain; protected-headers=\"v1\"\r\nSubject: Hi\r\n\r\nAt eight?";
    for read in [parse_message, parse_decrypted] {
        for raw in [
            entity.to_owned(),
            format!(
                "Subject: Hi\r\nContent-Type: multipart/signed; boundary=s\r\n\r\n--s\r\n{entity}\r\n\
                 --s\r\nContent-Type: application/pgp-signature\r\n\r\nx\r\n--s--\r\n"
            ),
            format!(
                "Content-Type: multipart/mixed; boundary=m; protected-headers=v1\r\n\r\n\
                 --m\r\n{entity}\r\n--m--\r\n"
            ),
        ] {
            let m = read(raw.as_bytes());
            assert_eq!(m.body.text.as_deref(), Some("At eight?"), "{raw}");
            assert_eq!(m.parts[0].role, PartRole::Body, "{raw}");
        }
    }
}

#[test]
fn what_is_not_a_signature_is_shown() {
    let message = |first: &str, second: &str| {
        let part = |kind: &str| format!("--b\r\nContent-Type: {kind}\r\n\r\nx\r\n");
        let raw = format!(
            "Content-Type: multipart/signed; boundary=b\r\n\r\n{}{}--b--\r\n",
            part(first),
            part(second)
        );
        let m = parse_message(raw.as_bytes());
        let roles: Vec<_> = m.parts.iter().map(|p| p.role).collect();
        (roles, m.body.text.is_some(), m.protection.is_some())
    };
    use PartRole::{Attachment, Body, Plumbing};
    for kind in [
        "application/pgp-signature",
        "application/pkcs7-signature; name=smime.p7s",
        "application/x-pkcs7-signature",
    ] {
        let found = message("text/plain", kind);
        assert_eq!(found, (vec![Body, Plumbing], true, true), "{kind}");
    }
    let found = message("text/plain", "application/pdf; name=contract.pdf");
    assert_eq!(found, (vec![Body, Attachment], true, false));
    // Without the text there would be nothing to see at all.
    let found = message("application/pgp-signature", "text/plain");
    assert_eq!(found, (vec![Plumbing, Body], true, false));
}

/// HTML can be made so that its text is many times longer.
#[test]
fn text_does_not_grow_out_of_proportion() {
    let html = format!(
        "{}<pre>x{}y",
        "<blockquote>".repeat(64),
        "\n".repeat(40_000)
    );
    assert!(html_to_text(&html).len() < 4 * html.len());
    let html = html.replace('\n', "\r\n");
    let raw = format!("Content-Type: text/html\r\n\r\n{html}");
    let m = parse_message(raw.as_bytes());
    // What is not handed over is not missing.
    assert!(m.body.text.is_none() && !m.body.truncated);
    let raw = format!(
        "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\nHello\r\n\
         --b\r\nContent-Type: text/html\r\n\r\n{html}\r\n--b--\r\n"
    );
    let text = parse_message(raw.as_bytes()).body.text.unwrap();
    assert!(text.starts_with("Hello") && text.contains('x'));
    assert!(text.len() < 4 * raw.len(), "{}", text.len());
}

/// The parts one by one, as an IMAP server hands them out.
fn fetched(raw: &[u8], parts: &[RemotePart]) -> Vec<EncodedPart> {
    let body = |part: &RemotePart| {
        let part = part_raw(raw, &part.id)?;
        let at = |mark: &[u8]| {
            let i = part.windows(mark.len()).position(|w| w == mark)?;
            Some(i + mark.len())
        };
        let Some(first) = part.first() else {
            return Some(Vec::new());
        };
        let start = match first {
            b'\r' | b'\n' => part.iter().position(|b| *b == b'\n')? + 1,
            _ => {
                let ends = [at(b"\r\n\r\n"), at(b"\n\n")];
                ends.into_iter().flatten().min().unwrap_or(part.len())
            }
        };
        Some(part[start..].to_vec())
    };
    parts
        .iter()
        .filter_map(|part| {
            Some(EncodedPart {
                part: part.clone(),
                data: body(part)?.into(),
                truncated: false,
            })
        })
        .collect()
}

#[test]
fn parts_fetched_one_by_one_read_the_same() {
    let mut n = 0;
    for (name, raw) in messages() {
        let whole = parse_message(&raw);
        let mut data = fetched(&raw, &whole.parts);
        // They come in any order, and not all of them are needed.
        data.reverse();
        data.retain(|d| d.part.in_text || d.part.in_html || d.part.role == PartRole::Calendar);
        let body = assemble(&whole.parts, &data);
        // Only the header of the part tells how to join lines without a space.
        if !raw.windows(5).any(|w| w.eq_ignore_ascii_case(b"delsp")) {
            assert_eq!(body, whole.body, "{name}");
            n += 1;
        }
        assert_eq!(assemble(&whole.parts, &[]).text, None, "{name}");
        assert_eq!(assemble(&[], &data), Body::default(), "{name}");
    }
    assert!(n > 20, "{n}");
}

/// A JMAP server hands out text that it has decoded. How it was encoded in the message says nothing
/// about that, and only the message says where it is shown.
#[test]
fn the_server_knows_how_it_encoded_a_part() {
    let raw = b"Content-Type: multipart/mixed; boundary=b\r\n\r\n\
        --b\r\nContent-Type: text/plain; charset=iso-8859-2\r\n\
        Content-Transfer-Encoding: quoted-printable\r\n\r\nP=F8=EDli=B9 =3D41\r\n\
        --b\r\nContent-Type: text/html; charset=windows-1252\r\n\
        Content-Transfer-Encoding: base64\r\n\r\nPGI+4uLiPC9iPg==\r\n--b--\r\n";
    let parts = parse_message(raw).parts;
    let texts = ["P\u{159}\u{ed}li\u{161} =41", "<b>\u{e2}\u{e2}\u{e2}</b>"];
    let mut data: Vec<EncodedPart> = parts
        .iter()
        .zip(texts)
        .map(|(part, text)| EncodedPart {
            part: RemotePart {
                encoding: TransferEncoding::Identity,
                charset: Some("utf-8".into()),
                role: PartRole::Attachment,
                in_text: false,
                in_html: false,
                ..part.clone()
            },
            data: text.to_owned().into(),
            truncated: false,
        })
        .collect();
    let body = assemble(&parts, &data);
    assert_eq!(body, parse_message(raw).body);
    assert!(body.text.unwrap().starts_with(texts[0]));
    assert!(body.html.unwrap().contains(texts[1]));

    // It says so only here, too.
    data[0].truncated = true;
    assert!(assemble(&parts, &data).truncated);
    // And the type can have been corrected.
    data[1].part.mime = "text/plain".into();
    let body = assemble(&parts, &data);
    assert!(body.html.is_none() && body.text.unwrap().contains(texts[1]));
}

#[test]
fn keys_that_were_passed_on() {
    let message = |mark: &str| {
        parse_message(
            format!(
                "Content-Type: text/plain{mark}\r\nSubject: x\r\n\
                 Autocrypt-Gossip: addr=b@x.org; keydata=\r\n AAAA\r\n BBBB\r\n\
                 Autocrypt-Gossip: addr=c@x.org; keydata=CCCC\r\n\r\nHello\r\n"
            )
            .as_bytes(),
        )
        .gossip
    };
    assert_eq!(
        message("; protected-headers=v1"),
        [
            "addr=b@x.org; keydata= AAAA BBBB",
            "addr=c@x.org; keydata=CCCC"
        ]
    );
    assert_eq!(message("; hp=cipher").len(), 2);
    assert!(message("").is_empty());
}

#[test]
fn python_agrees() {
    if !cfg!(target_os = "linux") {
        return eprintln!("skipped: only on Linux");
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/peer/parse.py");
    let output = Command::new("python3")
        .arg("-I")
        .arg(script)
        .arg(fixtures().join("mail"))
        .output();
    let Ok(output) = output else {
        eprintln!("skipped: no python3");
        return;
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let theirs = String::from_utf8(output.stdout).unwrap();
    let mut ours = String::new();
    for (name, raw) in messages() {
        let p = parse_message(&raw);
        writeln!(ours, "== {name}").unwrap();
        for part in &p.parts {
            let bytes = part_bytes(&raw, &part.id).unwrap();
            let name = part.name.as_deref().unwrap_or("");
            writeln!(
                ours,
                "{} {} {name:?} {} {}",
                part.id,
                part.mime,
                bytes.len(),
                checksum(&bytes)
            )
            .unwrap();
        }
        writeln!(ours, "date {}", p.headers.date.unwrap_or(0)).unwrap();
        writeln!(ours, "subject {}", p.headers.subject).unwrap();
        for a in p
            .headers
            .from
            .iter()
            .chain(&p.headers.to)
            .chain(&p.headers.cc)
        {
            writeln!(ours, "{:?} {}", a.name.as_deref().unwrap_or(""), a.email).unwrap();
        }
    }
    compare(&ours, &theirs, "python", "differences.txt");
}

/// Sections are how parts are fetched, so the numbers have to be the ones a server uses.
#[test]
fn an_imap_server_agrees_about_sections() {
    if !cfg!(target_os = "linux") {
        return eprintln!("skipped: only on Linux");
    }
    let scratch =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sections-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/peer/sections.py");
    let output = Command::new("python3")
        .arg("-I")
        .arg(script)
        .arg(fixtures().join("mail"))
        .arg(&scratch)
        .output();
    std::fs::remove_dir_all(&scratch).unwrap();
    let Ok(output) = output else {
        eprintln!("skipped: no python3");
        return;
    };
    let errors = String::from_utf8_lossy(&output.stderr);
    if output.status.code() == Some(3) {
        eprintln!("skipped: {errors}");
        return;
    }
    assert!(output.status.success(), "{errors}");
    let theirs = String::from_utf8(output.stdout).unwrap();
    let mut ours = String::new();
    let mut lines = theirs.lines().peekable();
    for (name, raw) in messages() {
        assert_eq!(lines.next(), Some(format!("== {name}").as_str()));
        writeln!(ours, "== {name}").unwrap();
        let sections: Vec<&str> =
            std::iter::from_fn(|| lines.next_if(|l| !l.starts_with("== "))).collect();
        let content = |id: &str| {
            let bytes = part_bytes(&raw, id);
            bytes.map_or("missing".to_owned(), |b| {
                format!("{} {}", b.len(), checksum(&b))
            })
        };
        for part in parse_message(&raw).parts {
            let line = format!("{} {}", part.id, part.mime);
            // What it could not decode.
            let given_up = sections.contains(&format!("{line} ?").as_str());
            writeln!(
                ours,
                "{line} {}",
                if given_up {
                    "?".to_owned()
                } else {
                    content(&part.id)
                }
            )
            .unwrap();
        }
        // Parts of attached messages, which we only look up when somebody asks for them.
        for nested in sections.iter().filter_map(|l| l.strip_prefix("+ ")) {
            let (id, mime) = nested.split_once(' ').unwrap();
            writeln!(
                ours,
                "+ {id} {} {}",
                mime.split(' ').next().unwrap(),
                content(id)
            )
            .unwrap();
        }
    }
    compare(&ours, &theirs, "dovecot", "differences-dovecot.txt");
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(u32::from(*b)))
}

/// Compares two lists message by message. Every difference in the file has been looked at.
fn compare(ours: &str, theirs: &str, who: &str, known: &str) {
    let mut differences = String::new();
    let mut messages = 0;
    let (mut a, mut b) = (ours.lines().peekable(), theirs.lines().peekable());
    while let (Some(x), Some(y)) = (a.next(), b.next()) {
        assert_eq!(x, y, "messages");
        messages += 1;
        let mine: Vec<_> = std::iter::from_fn(|| a.next_if(|l| !l.starts_with("== "))).collect();
        let other: Vec<_> = std::iter::from_fn(|| b.next_if(|l| !l.starts_with("== "))).collect();
        if mine != other {
            writeln!(differences, "{x}").unwrap();
            for l in mine.iter().filter(|l| !other.contains(l)) {
                writeln!(differences, "  we      {l}").unwrap();
            }
            for l in other.iter().filter(|l| !mine.contains(l)) {
                writeln!(differences, "  {who:<7} {l}").unwrap();
            }
        }
    }
    assert!(messages > 10 && a.next().is_none() && b.next().is_none());
    let known = fixtures().join(known);
    if std::env::var_os("PR_BLESS").is_some() {
        std::fs::write(known, &differences).unwrap();
    } else {
        assert_eq!(
            differences,
            std::fs::read_to_string(known).unwrap_or_default()
        );
    }
}
