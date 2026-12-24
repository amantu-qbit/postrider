//! Single messages, whole and in parts.

use crate::{common::*, provider, servers};
use pr_types::{
    ErrorKind, MailProvider, PartRole, Priority, RemoteContent, RemotePart, RemoteRef,
    TransferEncoding,
};

/// Larger than what comes along with `sync`: a text and an attachment.
fn large(n: usize) -> Vec<u8> {
    let mut raw = format!(
        "Received: from mx by mail id {n}; Wed, 23 Dec 2026 10:00:00 +0000\r\n\
         Message-ID: <{n}@example.org>\r\nSubject: Large {n}\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe text {n}\r\n.\r\n\
         --b\r\nContent-Type: application/octet-stream; name=x.bin\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n"
    )
    .into_bytes();
    // "Hello, world" is 16 characters, so that lines end where they want.
    (0..90_000).for_each(|_| raw.extend(b"SGVsbG8sIHdvcmxkSGVsbG8sIHdvcmxkSGVsbG8sIHdvcmxk\r\n"));
    raw.extend(b"--b--\r\n");
    raw
}

fn attachment() -> RemotePart {
    RemotePart {
        id: "2".into(),
        mime: "application/octet-stream".into(),
        charset: None,
        encoding: TransferEncoding::Base64,
        name: Some("x.bin".into()),
        size: 0,
        content_id: None,
        role: PartRole::Attachment,
        in_text: false,
        in_html: false,
    }
}

#[tokio::test]
async fn large_messages_come_later() {
    for behaviour in servers() {
        println!("{:?}, {:?}", behaviour.ids, behaviour.capabilities);
        let has_top = behaviour.top;
        let (server, port) = Popd::listen(behaviour).await;
        let mut dice = Dice(1);
        server.deliver(message(1, &mut dice));
        server.deliver(large(2));
        server.deliver(large(3));
        server.deliver(message(4, &mut dice));
        let raws = server.raws();
        let store = Store::default();
        let mail = provider(port);
        assert_eq!(sync(&mail, &store).await.unwrap(), 4);
        backfill(&mail, &store).await.unwrap();
        let large: Vec<RemoteRef> = {
            let rows = store.rows.lock().unwrap();
            let large = rows.values().filter(|m| m.content.is_none());
            assert!(large.clone().all(|m| m.size == raws[1].len() as u64));
            large.map(|m| m.r#ref.clone()).collect()
        };
        assert_eq!(large.len(), 2);

        let mut whole = Vec::new();
        for r in &large {
            let mut out = Vec::new();
            let size = mail
                .fetch_raw(r, Priority::Background, &mut out)
                .await
                .unwrap();
            assert_eq!(size, out.len() as u64);
            whole.push(out);
        }
        whole.sort();
        assert!(whole == raws[1..3]);

        let mut out = Vec::new();
        let part = attachment();
        let part = mail.fetch_part(&large[0], &part, Priority::Interactive, &mut out);
        assert_eq!(part.await.unwrap(), 90_000 * 36);
        assert!(out == b"Hello, world".repeat(90_000 * 3));

        // The text of the large ones, and all of a small one.
        let small = store.refs_of(&raws[0]);
        let refs = [
            &large[0],
            &small[0],
            &large[1],
            &RemoteRef::Id("ABCDEFGHIJKL x".into()),
        ];
        let requests: Vec<_> = (0..).zip(refs).map(|(n, r)| request(n, r)).collect();
        let sink = Sink::default();
        mail.fetch_content(requests, Priority::Interactive, &sink)
            .await
            .unwrap();
        let found = sink.0.into_inner().unwrap();
        assert_eq!(found.len(), 4);
        assert!(matches!(&found[&1], Ok(RemoteContent::Raw(raw)) if **raw == raws[0]));
        assert_eq!(found[&3].as_ref().unwrap_err().kind, ErrorKind::NotFound);
        for token in [0, 2] {
            if !has_top {
                let error = found[&token].as_ref().unwrap_err();
                assert_eq!(error.kind, ErrorKind::Unsupported);
                continue;
            }
            let Ok(RemoteContent::Encoded(parts)) = &found[&token] else {
                panic!("{:?}", found[&token]);
            };
            let [text] = parts.as_slice() else {
                panic!("{parts:?}")
            };
            assert_eq!((text.part.id.as_str(), text.truncated), ("1", false));
            assert!(text.data.starts_with(b"The text ") && text.data.ends_with(b"\r\n."));
        }
    }
}

#[tokio::test]
async fn messages_that_are_gone() {
    let (server, port) = Popd::listen(Behaviour::default()).await;
    server.deliver(large(1));
    server.deliver(large(2));
    let store = Store::default();
    let mail = provider(port);
    sync(&mail, &store).await.unwrap();
    let ids = store.ids();
    server.mails.lock().unwrap().remove(0);
    let mut found = 0;
    for id in ids {
        let mut out = Vec::new();
        let r = RemoteRef::Id(id);
        match mail.fetch_raw(&r, Priority::Interactive, &mut out).await {
            Ok(_) => found += 1,
            Err(e) => {
                assert_eq!((e.kind, out.len()), (ErrorKind::NotFound, 0));
                let mut out = Vec::new();
                let part = attachment();
                let part = mail.fetch_part(&r, &part, Priority::Interactive, &mut out);
                assert_eq!(part.await.unwrap_err().kind, ErrorKind::NotFound);
            }
        }
    }
    assert_eq!(found, 1);
    // A part that does not exist.
    let r = RemoteRef::Id(store.ids().pop().unwrap());
    let part = RemotePart {
        id: "7.1".into(),
        ..attachment()
    };
    let mut out = Vec::new();
    let error = mail
        .fetch_part(&r, &part, Priority::Interactive, &mut out)
        .await
        .unwrap_err();
    assert_eq!((error.kind, out.len()), (ErrorKind::NotFound, 0));
}

/// A signed message has to be complete, and a server that announces a small one can send anything.
#[tokio::test]
async fn whole_or_not_at_all() {
    let (server, port) = Popd::listen(Behaviour::default()).await;
    server.deliver(large(1));
    let raws = server.raws();
    let store = Store::default();
    let mail = provider(port);
    sync(&mail, &store).await.unwrap();
    let r = RemoteRef::Id(store.ids().remove(0));
    let mut wanted = request(1, &r);
    wanted.want_raw = true;
    let sink = Sink::default();
    let requests = vec![wanted.clone()];
    mail.fetch_content(requests, Priority::Interactive, &sink)
        .await
        .unwrap();
    let found = sink.0.into_inner().unwrap();
    assert!(matches!(&found[&1], Ok(RemoteContent::Raw(raw)) if **raw == raws[0]));

    server.change(|b| {
        b.lies.insert(1, 50_000_000);
    });
    let sink = Sink::default();
    let requests = vec![wanted, request(2, &r)];
    mail.close().await;
    mail.fetch_content(requests, Priority::Interactive, &sink)
        .await
        .unwrap();
    let found = sink.0.into_inner().unwrap();
    assert_eq!(found[&1].as_ref().unwrap_err().kind, ErrorKind::Quota);
    assert!(found[&2].is_ok());

    // The disk is full.
    struct Full;
    impl tokio::io::AsyncWrite for Full {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::StorageFull.into()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }
    let error = mail
        .fetch_raw(&r, Priority::Interactive, &mut Full)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Storage);
    // That connection is not used again.
    let mut out = Vec::new();
    mail.fetch_raw(&r, Priority::Interactive, &mut out)
        .await
        .unwrap();
    assert!(out == raws[0]);
}
