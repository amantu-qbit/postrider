//! Whether a message looks the same as if `pr-mime` had read it from its raw form.

use crate::support::raw::Raw;
use crate::support::store::Store;
use crate::support::{catch_up, provider, user};
use async_trait::async_trait;
use pr_mime::{assemble, parse_message};
use pr_testbed::Testbed;
use pr_testbed::generate::{Mailbox, Options, broken, foreign};
use pr_types::{
    ContentRequest, ContentSink, MailProvider, Priority, RemoteContent, RemotePart, RemoteRef,
    Result,
};
use std::collections::BTreeMap;
use std::sync::Mutex;

#[derive(Default)]
pub struct Sink(pub Mutex<BTreeMap<u64, Result<RemoteContent>>>);

#[async_trait]
impl ContentSink for Sink {
    async fn content(&self, token: u64, result: Result<RemoteContent>) -> Result<()> {
        assert!(
            self.0.lock().unwrap().insert(token, result).is_none(),
            "{token} was answered twice"
        );
        Ok(())
    }
}

fn parts(parts: &[RemotePart]) -> Vec<String> {
    let line = |p: &RemotePart| {
        // Making them safe is up to the engine, for all protocols alike.
        let name = p.name.as_deref().map(pr_mime::safe_file_name);
        format!(
            "{} {:?} {name:?} {:?} text={} html={}",
            p.mime, p.role, p.content_id, p.in_text, p.in_html
        )
    };
    parts.iter().map(line).collect()
}

/// Without what may differ: the ids of parts, which each protocol has its own of, and line breaks
/// in a text that is `flowed`, which the structure of a message does not mention.
fn text(t: Option<&String>, flowed: bool) -> String {
    let mut out = String::new();
    let t = t.map(|t| t.replace("\r\n", "\n")).unwrap_or_default();
    for (n, piece) in t.split("x-pr-part:").enumerate() {
        out.push_str(if n == 0 {
            piece
        } else {
            piece.split_once('"').unwrap().1
        });
    }
    if flowed {
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        out.trim().to_owned()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_look_as_they_do_from_their_raw_form() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jcontent");
    let mailbox = Mailbox::new(Options::new(5, 1_790_000_000, 300).owner(&user.name));
    let mut raws: Vec<(String, Vec<u8>)> = mailbox
        .messages()
        .enumerate()
        .map(|(n, m)| (format!("{:?} {n}", m.kind), m.raw))
        .collect();
    raws.extend(
        broken()
            .into_iter()
            .map(|b| (format!("broken: {}", b.name), b.raw)),
    );
    raws.extend(
        foreign()
            .into_iter()
            .enumerate()
            .map(|(n, f)| (format!("foreign: {} {n}", f.charset), f.raw)),
    );
    // The time tells which one it is.
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    for (n, (name, message)) in raws.iter().enumerate() {
        let blob = raw.upload(message).await;
        let at = crate::support::raw::date(1_700_000_000 + n as i64);
        let email = serde_json::json!({ "blobId": blob, "mailboxIds": { (inbox.as_str()): true }, "receivedAt": at });
        let done = raw
            .call(
                "Email/import",
                serde_json::json!({ "emails": { "m": email } }),
            )
            .await;
        if !done["created"]["m"].is_object() {
            println!("refused: {name} {done}");
        }
    }

    let (p, store) = (provider(&tb, &user), Store::default());
    catch_up(&p, &store).await;
    let rows: Vec<_> = store.lock().rows.values().cloned().collect();
    let request = |n: usize, want_raw: bool| ContentRequest {
        token: n as u64,
        r#ref: RemoteRef::Id(rows[n].id.clone()),
        parts: rows[n].parts.clone(),
        want_raw,
        max_part_bytes: 1 << 20,
    };
    let (texts, originals) = (Sink::default(), Sink::default());
    p.fetch_content(
        (0..rows.len()).map(|n| request(n, false)).collect(),
        Priority::Background,
        &texts,
    )
    .await
    .unwrap();
    p.fetch_content(
        (0..rows.len()).map(|n| request(n, true)).collect(),
        Priority::Background,
        &originals,
    )
    .await
    .unwrap();
    let (mut texts, mut originals) = (
        texts.0.into_inner().unwrap(),
        originals.0.into_inner().unwrap(),
    );
    let (mut differences, mut without_parts) = (Vec::new(), Vec::new());
    for (n, row) in rows.iter().enumerate() {
        let (name, raw) = &raws[usize::try_from(row.received_at - 1_700_000_000).unwrap()];
        let Some(Ok(RemoteContent::Raw(original))) = originals.remove(&(n as u64)) else {
            panic!("{name}: no original")
        };
        assert_eq!(original.as_ref(), raw.as_slice(), "{name}");
        let data = match texts.remove(&(n as u64)) {
            Some(Ok(RemoteContent::Encoded(data))) => data,
            // The server found nothing in it, so everybody has to look for themselves.
            Some(Ok(RemoteContent::Raw(again))) if row.parts.is_empty() => {
                assert_eq!(again, original, "{name}");
                without_parts.push(name.clone());
                continue;
            }
            other => panic!("{name}: {other:?}"),
        };
        let parsed = parse_message(raw);
        if row.headers != parsed.headers {
            differences.push(format!(
                "{name}: headers\n  {:?}\n  {:?}",
                row.headers, parsed.headers
            ));
        }
        if parts(&row.parts) != parts(&parsed.parts) {
            differences.push(format!(
                "{name}: parts\n  {:#?}\n  {:#?}",
                parts(&row.parts),
                parts(&parsed.parts)
            ));
            continue;
        }
        let body = assemble(&row.parts, &data);
        for (what, a, b) in [
            ("text", &body.text, &parsed.body.text),
            ("html", &body.html, &parsed.body.html),
            ("calendar", &body.calendar, &parsed.body.calendar),
        ] {
            let flowed = raw
                .windows(13)
                .any(|w| w.eq_ignore_ascii_case(b"format=flowed"));
            let (a, b) = (text(a.as_ref(), flowed), text(b.as_ref(), flowed));
            if a != b {
                let same = a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count();
                let show = |t: &str| {
                    t.chars()
                        .skip(same.saturating_sub(60))
                        .take(200)
                        .collect::<String>()
                };
                differences.push(format!(
                    "{name}: {what}\n  {:?}\n  {:?}",
                    show(&a),
                    show(&b)
                ));
            }
        }
    }
    // Stalwart cannot take these apart, and they are handed over whole.
    without_parts.sort();
    assert_eq!(
        without_parts,
        [
            "broken: boundary-empty",
            "broken: boundary-never-used",
            "broken: boundary-not-declared",
            "broken: multipart-empty",
            "broken: nested-400-deep",
            "broken: parts-10000"
        ]
    );
    let expected = [
        // It drops them.
        "broken: bare-carriage-returns",
        // It believes the last one.
        "broken: content-type-twice",
        // `RemotePart` cannot say `format=flowed; delsp=yes`.
        "broken: format-flowed-delsp",
        "broken: file-name-control-characters",
        // An attached message is called by its subject, which the server does not tell.
        "broken: forwarded-200-times",
    ];
    differences.retain(|d| !expected.iter().any(|e| d.starts_with(e)));
    assert!(
        differences.is_empty(),
        "{} of {}:\n{}",
        differences.len(),
        rows.len(),
        differences.join("\n")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_and_originals() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jparts");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let mailbox = Mailbox::new(Options::new(77, 1_790_000_000, 200).owner(&user.name));
    let with_files = mailbox
        .messages()
        .filter(|m| parse_message(&m.raw).parts.len() > 2)
        .take(12);
    let mut mails: Vec<Vec<u8>> = with_files.map(|m| m.raw).collect();
    // Two equal attachments have one blob on some servers, and are two parts nevertheless.
    let twice = "From: a@b.example\r\nMessage-ID: <twice@x>\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
                 --b\r\nContent-Type: application/x-a; name=a\r\nContent-Transfer-Encoding: base64\r\n\r\nAAEC\r\n\
                 --b\r\nContent-Type: application/x-a; name=b\r\nContent-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--b--\r\n";
    mails.push(twice.into());
    // More than fits into an API request.
    let mut large = b"From: a@b.example\r\nMessage-ID: <large@x>\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\nHi\r\n--b\r\nContent-Type: application/x-large\r\n\r\n".to_vec();
    large.extend((0..40_000).flat_map(|n| format!("{n:058}\r\n").into_bytes()));
    large.extend_from_slice(b"\r\n--b--\r\n");
    mails.push(large);
    let all: Vec<_> = mails
        .iter()
        .enumerate()
        .map(|(n, m)| (m.clone(), Some(1_700_000_000 + n as i64)))
        .collect();
    raw.import_all(&all, &[&inbox], &[]).await;

    let (p, store) = (provider(&tb, &user), Store::default());
    catch_up(&p, &store).await;
    let rows: Vec<_> = store.lock().rows.values().cloned().collect();
    let mut seen = 0;
    for row in rows {
        let mail = &mails[usize::try_from(row.received_at - 1_700_000_000).unwrap()];
        let r = RemoteRef::Id(row.id.clone());
        let mut out = Vec::new();
        let n = p
            .fetch_raw(&r, Priority::Interactive, &mut out)
            .await
            .unwrap();
        assert_eq!((n, &out), (mail.len() as u64, mail));
        let parsed = parse_message(mail);
        assert_eq!(row.parts.len(), parsed.parts.len());
        for (part, same) in row.parts.iter().zip(&parsed.parts) {
            let mut out = Vec::new();
            let n = p
                .fetch_part(&r, part, Priority::Interactive, &mut out)
                .await
                .unwrap();
            assert_eq!(n, out.len() as u64);
            assert_eq!(
                out,
                pr_mime::part_bytes(mail, &same.id).unwrap(),
                "{part:?}"
            );
            assert_eq!(part.size, out.len() as u64);
            seen += 1;
        }
    }
    assert!(seen > 30, "only {seen} parts");
}

#[tokio::test(flavor = "multi_thread")]
async fn long_missing_and_repeated() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jlong");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let long: String = (0..20_000)
        .map(|n| format!("Žluťoučký kůň {n}\r\n"))
        .collect();
    let mail = format!(
        "From: a@b.example\r\nSubject: long\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{long}"
    );
    // The same with a charset nobody knows, so that the original is needed.
    let odd = mail
        .replace("charset=utf-8", "charset=x-odd")
        .replace("Subject: long", "Subject: odd");
    raw.import_all(&[(mail.into(), None), (odd.into(), None)], &[&inbox], &[])
        .await;
    let (p, store) = (provider(&tb, &user), Store::default());
    catch_up(&p, &store).await;
    let rows: Vec<_> = store.lock().rows.values().cloned().collect();
    let request = |token: u64, id: &str, want_raw: bool, max: u64| ContentRequest {
        token,
        r#ref: RemoteRef::Id(id.into()),
        parts: rows[0].parts.clone(),
        want_raw,
        max_part_bytes: max,
    };
    let mut requests = vec![
        request(100, "nosuchmessage", false, 1000),
        request(101, "nosuchmessage", true, 1000),
        // Twice the same, and something that is not even an id.
        request(102, &rows[0].id, false, u64::MAX),
        request(103, &rows[0].id, false, u64::MAX),
        request(104, "", false, 5),
    ];
    for (n, row) in rows.iter().enumerate() {
        requests.push(ContentRequest {
            parts: row.parts.clone(),
            ..request(n as u64, &row.id, false, 10_000)
        });
    }
    let sink = Sink::default();
    p.fetch_content(requests, Priority::Interactive, &sink)
        .await
        .unwrap();
    let answers = sink.0.into_inner().unwrap();
    assert_eq!(answers.len(), 7);
    for missing in [100, 101, 104] {
        assert_eq!(
            answers[&missing].as_ref().unwrap_err().kind,
            pr_types::ErrorKind::NotFound,
            "{missing}"
        );
    }
    let part = |token: u64| match &answers[&token] {
        Ok(RemoteContent::Encoded(parts)) => parts[0].clone(),
        other => panic!("{other:?}"),
    };
    for n in 0..2 {
        let cut = part(n);
        assert!(
            cut.truncated && cut.data.len() <= 10_003 && cut.data.len() > 9_900,
            "{}",
            cut.data.len()
        );
        let text = pr_mime::decode_text(&cut.part, &cut.data);
        // The last character of the original may be incomplete.
        let text = text.trim_end_matches('\u{fffd}');
        assert!(
            long.replace("\r\n", "\n").starts_with(text),
            "{:?}",
            &text[text.len() - 40..]
        );
    }
    for whole in [part(102), part(103)] {
        assert!(!whole.truncated);
        let text = pr_mime::decode_text(&whole.part, &whole.data);
        assert_eq!(text.replace("\r\n", "\n"), long.replace("\r\n", "\n"));
    }
}
