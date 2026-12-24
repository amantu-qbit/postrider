//! What a message looks like, and what is in it.

use crate::client::*;
use crate::operations::with_files;
use async_trait::async_trait;
use bytes::Bytes;
use pr_graph::mock::{Fault, GraphServer, Trouble};
use pr_types::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\n not really";

/// Text in two forms, a picture in it, a file with a strange name and a message.
fn rich() -> Bytes {
    use base64::Engine as _;
    let picture = base64::engine::general_purpose::STANDARD.encode(PICTURE);
    format!(
        "Received: from mx.example by mail.example; Mon, 12 Nov 2018 10:01:02 +0000\r\n\
         Authentication-Results: mx.example; dkim=pass header.d=else.example; spf=pass\r\n\
         From: =?utf-8?q?J=C3=B6rg?= <joerg@else.example>\r\nSender: list@else.example\r\n\
         Reply-To: list@else.example\r\nTo: List <list@else.example>\r\nCc: me@here.example\r\n\
         Subject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\nDate: Mon, 12 Nov 2018 10:01:02 +0000\r\n\
         Message-ID: <rich@else.example>\r\nReferences: <1@else.example>\r\n <2@else.example>\r\n\
         In-Reply-To: <2@else.example>\r\nList-Id: The list <list.else.example>\r\n\
         List-Unsubscribe: <https://else.example/u?x=1>, <mailto:u@else.example>\r\n\
         List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\
         Autocrypt: addr=joerg@else.example; keydata=AAAA\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=m\r\n\r\n\
         --m\r\nContent-Type: multipart/related; boundary=r\r\n\r\n\
         --r\r\nContent-Type: multipart/alternative; boundary=a\r\n\r\n\
         --a\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe text in short\r\n\
         --a\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
         <html><style>p {{ color: red }}</style><p>The <b>text</b> <img src=\"cid:pic@x\"></p></html>\r\n--a--\r\n\
         --r\r\nContent-Type: image/png\r\nContent-ID: <pic@x>\r\nContent-Disposition: inline; filename=\"pic.png\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{picture}\r\n--r--\r\n\
         --m\r\nContent-Type: application/pdf\r\nContent-Transfer-Encoding: base64\r\n\
         Content-Disposition: attachment; filename*=utf-8''B%C3%BCro%20%2F%202026.pdf\r\n\r\nJVBERi0=\r\n\
         --m\r\nContent-Type: message/rfc822\r\nContent-Disposition: attachment; filename=\"Inner.eml\"\r\n\r\n\
         From: x@else.example\r\nSubject: Inner\r\n\r\nInside\r\n--m--\r\n"
    )
    .into()
}

/// Collects what it gets, once for each request.
#[derive(Default)]
struct Sink(Mutex<HashMap<u64, Result<RemoteContent>>>);

#[async_trait]
impl ContentSink for Sink {
    async fn content(&self, token: u64, content: Result<RemoteContent>) -> Result<()> {
        tokio::task::yield_now().await;
        assert!(
            self.0.lock().unwrap().insert(token, content).is_none(),
            "{token} came twice"
        );
        Ok(())
    }
}

fn ask(token: u64, m: &RemoteMessage) -> ContentRequest {
    let (r#ref, parts) = (m.r#ref.clone(), m.parts.clone());
    ContentRequest {
        token,
        r#ref,
        parts,
        want_raw: false,
        max_part_bytes: 2 << 20,
    }
}

async fn fetch(
    client: &Client,
    requests: Vec<ContentRequest>,
) -> HashMap<u64, Result<RemoteContent>> {
    let sink = Sink::default();
    let n = requests.len();
    client
        .graph
        .fetch_content(requests, Priority::Interactive, &sink)
        .await
        .unwrap();
    let all = sink.0.into_inner().unwrap();
    assert_eq!(all.len(), n, "an answer for each");
    all
}

/// The content of a single message.
async fn content(client: &Client, request: ContentRequest) -> RemoteContent {
    let token = request.token;
    fetch(client, vec![request])
        .await
        .remove(&token)
        .unwrap()
        .unwrap()
}

/// A mailbox with one message, as the store has it.
async fn with(raw: impl Into<Bytes>) -> (GraphServer, Client, RemoteMessage) {
    let (server, client) = inbox_with(0).await;
    let id = client.mailbox.deliver(raw);
    client.settle().await.unwrap();
    client.assert_same();
    let message = client.row(&id).message;
    (server, client, message)
}

async fn part(client: &Client, m: &RemoteMessage, part: &RemotePart) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let n = client
        .graph
        .fetch_part(&m.r#ref, part, Priority::Interactive, &mut out)
        .await?;
    assert_eq!(n, out.len() as u64);
    Ok(out)
}

#[tokio::test]
async fn a_message_looks_as_with_any_other_provider() {
    let raw = rich();
    for quirk in 0..5 {
        let (server, client) = inbox_with(0).await;
        server.quirks(|q| match quirk {
            1 => q.whole_files = true,
            2 => q.no_content_id = true,
            3 => q.no_attachments_in_lists = true,
            4 => q.no_extended_properties = true,
            _ => {}
        });
        let id = client.mailbox.deliver(raw.clone());
        client.settle().await.unwrap();
        let m = client.row(&id).message;
        let here = pr_mime::parse_message(&raw);
        assert_eq!(headers(&m), here.headers, "{quirk}");
        assert_eq!(m.preview.as_deref(), Some("The text in short"));
        assert!(m.thread_key.is_some());
        // There is one body only, so the other form of the text cannot be seen.
        let brief = |p: &RemotePart| {
            (
                p.mime.clone(),
                p.name.clone(),
                p.role,
                p.content_id.clone(),
                p.in_html,
            )
        };
        let theirs: Vec<_> = m.parts.iter().map(brief).collect();
        let mut ours: Vec<_> = here
            .parts
            .iter()
            .filter(|p| p.mime != "text/plain")
            .map(brief)
            .collect();
        if quirk == 2 {
            // Without a Content-ID it cannot be told from a file.
            assert_eq!(theirs.len(), ours.len());
        } else {
            for name in ours.iter_mut().filter_map(|p| p.1.as_mut()) {
                assert!(!name.is_empty());
            }
            assert_eq!(theirs, ours, "{quirk}");
        }
        let file = m
            .parts
            .iter()
            .find(|p| p.mime == "application/pdf")
            .unwrap();
        assert_eq!(part(&client, &m, file).await.unwrap(), b"%PDF-");
        assert_lawful(&server);
    }
}

#[tokio::test]
async fn the_parts_of_a_message() {
    let (server, client, m) = with(rich()).await;
    let find = |mime: &str| m.parts.iter().find(|p| p.mime == mime).unwrap();
    assert_eq!(part(&client, &m, find("image/png")).await.unwrap(), PICTURE);
    let inner = part(&client, &m, find("message/rfc822")).await.unwrap();
    assert!(
        inner.starts_with(b"From: x@else.example\r\nSubject: Inner\r\n"),
        "{}",
        String::from_utf8_lossy(&inner)
    );
    let html = String::from_utf8(part(&client, &m, find("text/html")).await.unwrap()).unwrap();
    assert!(
        html.contains("color: red") && html.contains("cid:pic@x"),
        "nothing has been removed: {html}"
    );
    let RemoteContent::Decoded {
        html: Some(same), ..
    } = content(&client, ask(1, &m)).await
    else {
        panic!()
    };
    assert_eq!(same, html);

    // The numbers of the MIME parts, for a message that was read in that form.
    let raw = rich();
    for p in pr_mime::parse_message(&raw).parts {
        let expected = pr_mime::part_bytes(&raw, &p.id).unwrap();
        assert_eq!(part(&client, &m, &p).await.unwrap(), expected, "{}", p.id);
    }
    let unknown = |id: &str| RemotePart {
        id: id.into(),
        ..find("application/pdf").clone()
    };
    for id in ["9.9", "AAMkAnother="] {
        assert_eq!(
            part(&client, &m, &unknown(id)).await.unwrap_err().kind,
            ErrorKind::NotFound,
            "{id}"
        );
    }
    let mut whole = Vec::new();
    let n = client
        .graph
        .fetch_raw(&m.r#ref, Priority::Background, &mut whole)
        .await
        .unwrap();
    assert!(whole == raw && n == raw.len() as u64);
    assert_lawful(&server);
}

#[tokio::test]
async fn the_texts_of_many_messages() {
    let (server, client) = inbox_with(50).await;
    client.settle().await.unwrap();
    let ids = client.ids("inbox");
    let gone = &ids[7];
    client.mailbox.delete(gone);
    let mut requests: Vec<ContentRequest> = ids
        .iter()
        .zip(0..)
        .map(|(id, n)| ask(n, &client.row(id).message))
        .collect();
    let foreign = RemoteRef::Uid {
        mailbox: "INBOX".into(),
        uidvalidity: 1,
        uid: 1,
    };
    requests.push(ContentRequest {
        token: 99,
        r#ref: foreign,
        ..requests[0].clone()
    });
    server.requests();
    let all = fetch(&client, requests).await;
    let requests = server
        .requests()
        .into_iter()
        .filter(|r| !r.starts_with(' '))
        .count();
    assert_eq!(requests, 3, "twenty at a time");
    for (id, n) in ids.iter().zip(0u64..) {
        match &all[&n] {
            Ok(RemoteContent::Decoded {
                html: None,
                calendar: None,
                text: Some(text),
            }) => {
                let subject = headers(&client.row(id).message).subject;
                assert!(
                    text.starts_with(&format!("This is {}.", subject.to_lowercase())),
                    "{text}"
                );
            }
            Err(e) => assert_eq!((e.kind, id), (ErrorKind::NotFound, gone)),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(all[&99].as_ref().unwrap_err().kind, ErrorKind::Invalid);
    assert_lawful(&server);
}

#[tokio::test]
async fn long_texts_are_cut_and_say_so() {
    let long = "All work and no play. \u{fc}\n".repeat(60_000);
    let mail = |kind: &str| {
        format!(
            "From: a@else.example\r\nDate: Mon, 12 Nov 2018 10:01:02 +0000\r\nMIME-Version: 1.0\r\n\
                 Content-Type: text/{kind}; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{}",
            long.replace('\n', "\r\n")
        )
    };
    let without_cr = |data: &[u8]| String::from_utf8(data.to_vec()).unwrap().replace('\r', "");
    for kind in ["plain", "html"] {
        // As the only one, and as one of many.
        for max in [100_000, 101] {
            let (server, client, m) = with(mail(kind)).await;
            let request = ContentRequest {
                max_part_bytes: max,
                ..ask(5, &m)
            };
            let RemoteContent::Encoded(parts) = content(&client, request).await else {
                panic!()
            };
            assert_eq!(parts.len(), 1);
            assert!(parts[0].truncated && parts[0].part == m.parts[0]);
            assert!(long.starts_with(&without_cr(&parts[0].data)));
            assert!(
                (max - 1..=max).contains(&(parts[0].data.len() as u64)),
                "a character is not cut in two"
            );
            let mut whole = Vec::new();
            client
                .graph
                .fetch_part(&m.r#ref, &m.parts[0], Priority::Interactive, &mut whole)
                .await
                .unwrap();
            assert!(without_cr(&whole) == long);
            assert_lawful(&server);
        }
    }
}

fn invitation(method: &str, text: &str) -> String {
    format!(
        "From: a@else.example\r\nTo: me@here.example\r\nSubject: Lunch\r\nDate: Mon, 12 Nov 2018 10:01:02 +0000\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=a\r\n\r\n\
         --a\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{text}\r\n\
         --a\r\nContent-Type: text/calendar; charset=utf-8; method={method}\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
         BEGIN:VCALENDAR\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\nSUMMARY:Caf=C3=A9\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n--a--\r\n"
    )
}

#[tokio::test]
async fn invitations() {
    let (server, client, m) = with(invitation("REQUEST", "<p>Hungry?</p>")).await;
    let calendar = m
        .parts
        .iter()
        .find(|p| p.role == PartRole::Calendar)
        .expect("it is an invitation");
    let RemoteContent::Decoded {
        html: Some(html),
        calendar: Some(entry),
        ..
    } = content(&client, ask(1, &m)).await
    else {
        panic!()
    };
    assert!(
        html.contains("Hungry")
            && entry.starts_with("BEGIN:VCALENDAR")
            && entry.contains("SUMMARY:Caf\u{e9}")
    );
    let bytes = part(&client, &m, calendar).await.unwrap();
    assert_eq!(String::from_utf8(bytes).unwrap(), entry);
    // One text too long: the calendar comes all the same.
    let (server2, client, m) = with(invitation("CANCEL", &"x".repeat(5000))).await;
    let request = ContentRequest {
        max_part_bytes: 1000,
        ..ask(1, &m)
    };
    let RemoteContent::Encoded(parts) = content(&client, request).await else {
        panic!()
    };
    let mut cut: Vec<_> = parts
        .iter()
        .map(|p| (p.part.mime.as_str(), p.truncated))
        .collect();
    cut.sort_unstable();
    assert_eq!(cut, [("text/calendar", false), ("text/html", true)]);
    assert_lawful(&server);
    assert_lawful(&server2);
}

fn protected(kind: &str) -> String {
    let start = "From: a@else.example\r\nTo: me@here.example\r\nSubject: Secret\r\nDate: Mon, 12 Nov 2018 10:01:02 +0000\r\n\
                 Message-ID: <s@else.example>\r\nMIME-Version: 1.0\r\n";
    let rest = match kind {
        "smime" => {
            "Content-Type: application/pkcs7-mime; smime-type=enveloped-data; name=smime.p7m\r\n\
                    Content-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=smime.p7m\r\n\r\nMIIB\r\n"
        }
        "signed" => {
            "Content-Type: multipart/signed; micalg=sha-256; protocol=\"application/pkcs7-signature\"; boundary=s\r\n\r\n\
                     --s\r\nContent-Type: text/plain\r\n\r\nSigned  \r\n--s\r\n\
                     Content-Type: application/pkcs7-signature; name=smime.p7s\r\nContent-Transfer-Encoding: base64\r\n\r\nMIIC\r\n--s--\r\n"
        }
        "pgp-signed" => {
            "Content-Type: multipart/signed; micalg=pgp-sha512; protocol=\"application/pgp-signature\"; boundary=s\r\n\r\n\
                     --s\r\nContent-Type: text/plain\r\n\r\nSigned  \r\n--s\r\n\
                     Content-Type: application/pgp-signature; name=signature.asc\r\n\r\n-----BEGIN PGP SIGNATURE-----\r\n--s--\r\n"
        }
        _ => {
            "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=e\r\n\r\n\
              --e\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
              --e\r\nContent-Type: application/octet-stream; name=encrypted.asc\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--e--\r\n"
        }
    };
    format!("{start}{rest}")
}

#[tokio::test]
async fn protected_messages_come_as_they_are() {
    for kind in ["smime", "signed", "pgp-signed", "pgp"] {
        let raw: Bytes = protected(kind).into();
        let (server, client, m) = with(raw.clone()).await;
        let ours = pr_mime::parse_headers(&raw);
        let theirs = headers(&m);
        assert_eq!(
            (theirs.content_type, theirs.content_protocol),
            (ours.content_type, ours.content_protocol),
            "{kind}"
        );
        if !kind.contains("signed") {
            assert_eq!(m.preview, None, "{kind}: there is nothing to see");
            let RemoteContent::Raw(got) = content(&client, ask(1, &m)).await else {
                panic!("{kind}")
            };
            assert_eq!(got, raw);
        }
        // Many of them, together with others.
        let requests = (0..30)
            .map(|n| ContentRequest {
                want_raw: n % 2 == 0,
                ..ask(n, &m)
            })
            .collect();
        for (n, got) in fetch(&client, requests).await {
            match got.unwrap() {
                RemoteContent::Raw(got) => assert_eq!(got, raw),
                RemoteContent::Decoded { .. } if n % 2 == 1 && kind.contains("signed") => {}
                other => panic!("{kind}: {other:?}"),
            }
        }
        assert_lawful(&server);
    }
}

#[tokio::test]
async fn large_messages_and_small_ones_together() {
    let (server, client) = inbox_with(3).await;
    let large = with_files(
        "From: a@else.example\r\nDate: Mon, 12 Nov 2018 10:01:02 +0000\r\n",
        &[3_000_000],
    );
    client.mailbox.deliver(large.clone());
    client.settle().await.unwrap();
    let rows: Vec<RemoteMessage> = client
        .ids("inbox")
        .iter()
        .map(|id| client.row(id).message)
        .collect();
    let requests = rows
        .iter()
        .zip(0..)
        .map(|(m, n)| ContentRequest {
            want_raw: true,
            ..ask(n, m)
        })
        .collect();
    let all = fetch(&client, requests).await;
    let raws: Vec<Bytes> = (0..4)
        .map(|n| match &all[&n] {
            Ok(RemoteContent::Raw(raw)) => raw.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert!(raws[0] == large);
    assert!(raws[1..].iter().all(|r| r.starts_with(b"Received: ")));
    assert_lawful(&server);
}

#[tokio::test]
async fn links_to_files_somewhere_else() {
    let raw = with_files(
        "From: a@else.example\r\nDate: Mon, 12 Nov 2018 10:01:02 +0000\r\n",
        &[10, 10],
    );
    let raw = String::from_utf8(raw.to_vec()).unwrap().replacen(
        "application/octet-stream",
        "message/external-body",
        1,
    );
    let (server, client, m) = with(raw).await;
    let files: Vec<_> = m
        .parts
        .iter()
        .filter(|p| p.role == PartRole::Attachment)
        .collect();
    assert_eq!(files.len(), 2);
    let e = part(&client, &m, files[0]).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert_eq!(part(&client, &m, files[1]).await.unwrap().len(), 10);
    assert!(matches!(
        content(&client, ask(1, &m)).await,
        RemoteContent::Decoded { .. }
    ));
    assert_lawful(&server);
}

#[tokio::test]
async fn trouble_while_reading() {
    let (server, client) = inbox_with(60).await;
    client.settle().await.unwrap();
    let ids = client.ids("inbox");
    let all = || {
        ids.iter()
            .zip(0..)
            .map(|(id, n)| ask(n, &client.row(id).message))
            .collect::<Vec<_>>()
    };
    server.fail(Fault::new("POST", "/$batch", Trouble::BreakAfter));
    server.fail(Fault::throttled("GET", &ids[3][..30], 0).times(2));
    server.fail(Fault::status("GET", &ids[5][..30], 503, "ErrorServerBusy"));
    server.fail(Fault::status(
        "GET",
        &ids[25][..30],
        500,
        "ErrorInternalServerError",
    ));
    let got = fetch(&client, all()).await;
    let bad: Vec<_> = got.values().filter_map(|c| c.as_ref().err()).collect();
    assert!(bad.is_empty(), "{bad:?}");

    // Without a connection nothing is said about the messages.
    drop(server);
    let sink = Sink::default();
    let e = client
        .graph
        .fetch_content(all(), Priority::Interactive, &sink)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network);
    assert!(sink.0.into_inner().unwrap().is_empty());
}

#[tokio::test]
async fn a_view_that_is_closed_while_it_loads() {
    let (server, client) = inbox_with(60).await;
    client.settle().await.unwrap();
    let ids = client.ids("inbox");
    for n in 0..12 {
        server.fail(Fault::new("POST", "/$batch", Trouble::Hold(Arc::default())).after(n % 3));
        let all = ids
            .iter()
            .zip(0..)
            .map(|(id, n)| ask(n, &client.row(id).message))
            .collect();
        let sink = Sink::default();
        let load = client
            .graph
            .fetch_content(all, Priority::Interactive, &sink);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(60), load)
                .await
                .is_err()
        );
    }
    // Nothing is blocked by what nobody waits for any more.
    let last = client.row(&ids[0]).message;
    content(&client, ask(1, &last)).await;
    assert_lawful(&server);
}
