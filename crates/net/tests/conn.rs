//! Buffering, limits, cancellation and transport changes of `Conn`.

mod common;

use common::{Dice, listen};
use pr_net::{BoxIo, Conn, NetContext, NetOptions};
use pr_types::{Error, ErrorKind, TlsMode};
use std::{
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, duplex},
    time::{Instant, sleep, timeout},
};

/// Sends `data` in the given pieces, yielding in between, and keeps the connection open.
fn send_in_pieces(
    mut to: DuplexStream,
    data: Vec<u8>,
    mut piece: impl FnMut() -> usize + Send + 'static,
) {
    tokio::spawn(async move {
        let mut rest = data.as_slice();
        while !rest.is_empty() {
            let (now, later) = rest.split_at(piece().clamp(1, rest.len()));
            to.write_all(now).await.unwrap();
            tokio::task::yield_now().await;
            rest = later;
        }
        std::future::pending::<()>().await;
        drop(to);
    });
}

fn local(data: &[u8]) -> Conn {
    let (server, client) = duplex(1 << 20);
    let len = data.len();
    send_in_pieces(server, data.to_vec(), move || len);
    Conn::local(client)
}

fn assert_kind<T: std::fmt::Debug>(result: Result<T, Error>, kind: ErrorKind) {
    let e = result.unwrap_err();
    assert_eq!(e.kind, kind, "{e}");
}

// --- Lines ---

#[tokio::test]
async fn lines_end_with_crlf_or_lf() {
    let mut conn = local(b"one\r\ntwo\nthree\r\r\n\r\n\n\0\xff a\rb \r\nrest");
    for line in [&b"one"[..], b"two", b"three\r", b"", b"", b"\0\xff a\rb "] {
        assert_eq!(conn.read_line(100).await.unwrap(), line);
    }
    assert_eq!(conn.buffer(), b"rest");
}

#[tokio::test]
async fn the_limit_counts_the_line_without_its_end() {
    for (line, fits) in [
        ("12345\r\n", true),
        ("12345\n", true),
        ("123456\n", false),
        ("12345\r\r\n", false),
    ] {
        // At once and byte by byte, because these take different paths.
        for piece in [100, 1] {
            let (server, client) = duplex(100);
            send_in_pieces(server, line.as_bytes().to_vec(), move || piece);
            let mut conn = Conn::local(client);
            let result = conn.read_line(5).await;
            if fits {
                assert_eq!(result.unwrap(), "12345", "{line:?}");
            } else {
                assert_kind(result, ErrorKind::Protocol);
                assert_kind(conn.read_line(100).await, ErrorKind::Network);
            }
        }
    }
}

#[tokio::test]
async fn a_line_that_never_ends_is_given_up() {
    let (mut server, client) = duplex(1 << 16);
    let sent = tokio::spawn(async move {
        let mut sent = 0usize;
        while server.write_all(&[b'x'; 1000]).await.is_ok() {
            sent += 1000;
        }
        sent
    });
    let mut conn = Conn::local(client);
    assert_kind(conn.read_line(50_000).await, ErrorKind::Protocol);
    drop(conn);
    assert!(sent.await.unwrap() < 200_000);
}

#[tokio::test]
async fn any_division_into_packets_gives_the_same_lines() {
    let mut dice = Dice(1);
    for round in 0..200 {
        let lines: Vec<Vec<u8>> = (0..dice.below(20))
            .map(|_| {
                (0..dice.below(300))
                    .map(|_| [b'a', b' ', 0, 0xff, b'"'][dice.below(5)])
                    .collect()
            })
            .collect();
        let mut data = Vec::new();
        for line in &lines {
            data.extend_from_slice(line);
            data.extend_from_slice([&b"\r\n"[..], b"\n"][dice.below(2)]);
        }
        let (server, client) = duplex(1 + dice.below(500));
        let (mut pieces, largest) = (Dice(round), 1 + dice.below(400));
        send_in_pieces(server, data, move || 1 + pieces.below(largest));
        let mut conn = Conn::local(client);
        for line in &lines {
            assert_eq!(conn.read_line(300).await.unwrap(), line);
        }
        assert!(conn.buffer().is_empty());
    }
}

#[tokio::test]
async fn the_end_of_the_connection_is_an_error() {
    for data in ["", "half a line"] {
        let (mut server, client) = duplex(100);
        server.write_all(data.as_bytes()).await.unwrap();
        drop(server);
        let mut conn = Conn::local(client);
        assert_kind(conn.read_line(100).await, ErrorKind::Network);
        // What did arrive can still be looked at.
        assert_eq!(conn.buffer(), data.as_bytes());
        assert_kind(conn.read_line(100).await, ErrorKind::Network);
    }
}

// --- Cancellation ---

/// Drops every read after a random time, usually too early, and goes on as if nothing happened.
#[tokio::test(start_paused = true)]
async fn dropped_reads_lose_nothing() {
    let mut dice = Dice(7);
    for round in 0..100 {
        let mut data = Vec::new();
        let mut expected = Vec::new();
        for i in 0..30 {
            let line = format!("* {i} EXISTS {}", "x".repeat(dice.below(50)));
            let literal: Vec<u8> = (0..dice.below(40_000)).map(|n| n as u8).collect();
            data.extend_from_slice(line.as_bytes());
            data.extend_from_slice(b"\r\n");
            data.extend_from_slice(&literal);
            expected.push((line, literal));
        }
        let (mut server, client) = duplex(1 << 14);
        let mut pieces = Dice(round);
        tokio::spawn(async move {
            let mut rest = data.as_slice();
            while !rest.is_empty() {
                let (now, later) = rest.split_at((1 + pieces.below(20_000)).min(rest.len()));
                sleep(Duration::from_millis(pieces.below(5) as u64)).await;
                server.write_all(now).await.unwrap();
                rest = later;
            }
            std::future::pending::<()>().await;
        });
        let mut conn = Conn::local(client);
        let (mut dropped, mut done) = (0, 0);
        for (line, literal) in &expected {
            let got = loop {
                match timeout(
                    Duration::from_millis(dice.below(3) as u64),
                    conn.read_line(200),
                )
                .await
                {
                    Ok(line) => break line.unwrap(),
                    Err(_) => dropped += 1,
                }
            };
            assert_eq!(got, line);
            let got = loop {
                let read = conn.read_bytes(literal.len(), 100_000);
                match timeout(Duration::from_millis(dice.below(3) as u64), read).await {
                    Ok(bytes) => break bytes.unwrap(),
                    Err(_) => dropped += 1,
                }
            };
            assert_eq!(got, literal);
            done += 1;
        }
        assert!(
            done == 30 && dropped > 10,
            "{dropped} reads were dropped, too few for a test"
        );
    }
}

#[tokio::test]
async fn waiting_for_a_notification_alongside_something_else() {
    let (mut server, client) = duplex(1000);
    let mut conn = Conn::local(client);
    server.write_all(b"* 23 EX").await.unwrap();
    tokio::select! {
        line = conn.read_line(100) => panic!("{line:?}"),
        () = sleep(Duration::from_millis(20)) => {}
    }
    // The other branch won, and the connection is used for something else in between.
    conn.send(b"DONE\r\n").await.unwrap();
    server.write_all(b"ISTS\r\na1 OK\r\n").await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "* 23 EXISTS");
    assert_eq!(conn.read_line(100).await.unwrap(), "a1 OK");
}

#[tokio::test(start_paused = true)]
async fn a_timeout_leaves_the_connection_usable() {
    let (mut server, client) = duplex(1000);
    let mut conn = Conn::local(client);
    server.write_all(b"par").await.unwrap();
    let start = Instant::now();
    assert_kind(
        conn.read_line_within(100, Duration::from_secs(5)).await,
        ErrorKind::Timeout,
    );
    assert_eq!(start.elapsed().as_secs(), 5);
    assert_kind(
        conn.fill_within(100, Duration::from_secs(1740)).await,
        ErrorKind::Timeout,
    );
    assert_eq!(start.elapsed().as_secs(), 1745);
    assert_kind(conn.fill(100).await, ErrorKind::Timeout);
    assert_eq!(start.elapsed().as_secs(), 1805, "the default is a minute");
    server.write_all(b"tial\r\n").await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "partial");
}

/// The time limit is for silence. A slow transfer takes as long as it takes.
#[tokio::test(start_paused = true)]
async fn slow_is_not_silent() {
    let (mut server, client) = duplex(1000);
    let mut conn = Conn::local(client);
    tokio::spawn(async move {
        for _ in 0..100 {
            sleep(Duration::from_secs(50)).await;
            server.write_all(b"0123456789").await.unwrap();
        }
    });
    let start = Instant::now();
    assert_eq!(
        conn.read_bytes(1000, 1000).await.unwrap(),
        "0123456789".repeat(100)
    );
    assert_eq!(start.elapsed().as_secs(), 5000);
}

// --- Counted data ---

#[tokio::test]
async fn counted_data_ends_where_it_should() {
    let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let mut data = Vec::new();
    for _ in 0..4 {
        data.extend_from_slice(b"{200000}\r\n");
        data.extend_from_slice(&body);
        data.extend_from_slice(b")\r\n");
    }
    for piece in [1 << 20, 1 << 14, 1000, 7] {
        let (server, client) = duplex(1 << 16);
        send_in_pieces(server, data.clone(), move || piece);
        let mut conn = Conn::local(client);
        assert_eq!(conn.read_line(100).await.unwrap(), "{200000}");
        assert_eq!(conn.read_bytes(body.len(), body.len()).await.unwrap(), body);
        assert_eq!(conn.read_line(100).await.unwrap(), ")");

        conn.read_line(100).await.unwrap();
        let mut collected = Vec::new();
        let mut take = |chunk: &[u8]| {
            assert!(!chunk.is_empty() && chunk.len() <= 1 << 14);
            collected.extend_from_slice(chunk);
            Ok(())
        };
        conn.read_chunks(body.len() as u64, &mut take)
            .await
            .unwrap();
        assert_eq!(collected, body);
        assert_eq!(conn.read_line(100).await.unwrap(), ")");

        conn.read_line(100).await.unwrap();
        let mut collected = Vec::new();
        conn.read_to(body.len() as u64, &mut collected)
            .await
            .unwrap();
        assert_eq!(collected, body);
        assert_eq!(conn.read_line(100).await.unwrap(), ")");

        // Announced as larger than expected, and skipped.
        conn.read_line(100).await.unwrap();
        assert_kind(
            conn.read_bytes(body.len(), body.len() - 1).await,
            ErrorKind::Protocol,
        );
        conn.read_chunks(body.len() as u64, |_| Ok(()))
            .await
            .unwrap();
        assert_eq!(conn.read_line(100).await.unwrap(), ")");
    }
}

#[tokio::test]
async fn nothing_is_a_valid_amount() {
    let mut conn = local(b"next\r\n");
    assert_eq!(conn.read_bytes(0, 0).await.unwrap(), "");
    conn.read_chunks(0, |_| panic!("nothing to pass on"))
        .await
        .unwrap();
    conn.read_to(0, &mut tokio::io::sink()).await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "next");
}

/// The rest of a literal must never be taken for a response.
#[tokio::test]
async fn an_interrupted_transfer_ends_the_connection() {
    let data = b"ten bytes!* OK [CAPABILITY] this is text in a message\r\n";
    let open = || {
        let (mut server, client) = duplex(1000);
        tokio::spawn(async move {
            server.write_all(&data[..5]).await.unwrap();
            sleep(Duration::from_millis(50)).await;
            let _ = server.write_all(&data[5..]).await;
            std::future::pending::<()>().await;
        });
        Conn::local(client)
    };
    let brief = Duration::from_millis(10);

    let mut conn = open();
    assert!(
        timeout(brief, conn.read_chunks(10, |_| Ok(())))
            .await
            .is_err()
    );
    assert_kind(conn.read_line(100).await, ErrorKind::Network);

    let mut conn = open();
    assert!(
        timeout(brief, conn.read_to(10, &mut tokio::io::sink()))
            .await
            .is_err()
    );
    assert_kind(conn.fill(100).await, ErrorKind::Network);

    let mut conn = open();
    assert_kind(
        conn.read_chunks(10, |_| Err(Error::storage("disk full")))
            .await,
        ErrorKind::Storage,
    );
    assert_kind(conn.read_line(100).await, ErrorKind::Network);
    assert_kind(conn.send(b"a2 NOOP\r\n").await, ErrorKind::Network);

    // This one can be continued, but only with the same request.
    let mut conn = open();
    assert!(timeout(brief, conn.read_bytes(10, 100)).await.is_err());
    assert_kind(conn.read_line(100).await, ErrorKind::Network);
    assert_kind(conn.read_bytes(9, 100).await, ErrorKind::Network);
    assert_eq!(conn.read_bytes(10, 100).await.unwrap(), "ten bytes!");
    assert!(conn.read_line(100).await.unwrap().starts_with(b"* OK"));
}

#[tokio::test]
async fn a_destination_that_fails_is_not_blamed_on_the_network() {
    struct Full;
    impl AsyncWrite for Full {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Err(std::io::ErrorKind::StorageFull.into()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
    assert_kind(
        local(b"0123456789").read_to(10, &mut Full).await,
        ErrorKind::Storage,
    );
}

// --- The raw buffer ---

#[tokio::test]
async fn a_parser_can_work_on_the_buffer() {
    let mut conn = local(b"* LIST () \"/\" {5}\r\nINBOX\r\n* OK\r\n");
    assert_eq!(conn.fill(1000).await.unwrap(), 32);
    assert!(conn.buffer().ends_with(b"* OK\r\n"));
    conn.consume(26);
    assert_eq!(conn.buffer(), b"* OK\r\n");
    // Lines and raw access can be mixed, also in the middle of a line.
    conn.consume(2);
    assert_eq!(conn.read_line(100).await.unwrap(), "OK");
    conn.consume(1000);
    assert!(conn.buffer().is_empty());

    // Bytes seen by an unfinished `read_line` are counted correctly after `consume`.
    let (mut server, client) = duplex(1000);
    let mut conn = Conn::local(client);
    server.write_all(b"abcdef").await.unwrap();
    assert!(
        timeout(Duration::from_millis(5), conn.read_line(100))
            .await
            .is_err()
    );
    conn.consume(4);
    server.write_all(b"\nnext\n").await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "ef");
    assert_eq!(conn.read_line(100).await.unwrap(), "next");
}

#[tokio::test]
async fn an_unconsumed_buffer_does_not_grow_for_ever() {
    let (mut server, client) = duplex(1 << 16);
    tokio::spawn(async move { while server.write_all(&[b'('; 10_000]).await.is_ok() {} });
    let mut conn = Conn::local(client);
    let e = loop {
        if let Err(e) = conn.fill(100_000).await {
            break e;
        }
        assert!(conn.buffer().len() < 100_000 + (1 << 14));
    };
    assert_eq!(e.kind, ErrorKind::Protocol);
}

// --- Writing ---

/// Both sides send more than fits into the pipe before they read anything.
#[tokio::test]
async fn pipelining_does_not_deadlock() {
    let (server, client) = duplex(4096);
    let (mut from, mut to) = tokio::io::split(server);
    let answers = tokio::spawn(async move {
        let mut first = [0; 1];
        from.read_exact(&mut first).await.unwrap();
        // Reads the rest only after all of its answer has been taken.
        to.write_all(&[b'r'; 400_000]).await.unwrap();
        to.write_all(b"\r\n").await.unwrap();
        let mut count = 1;
        let mut buf = vec![0; 4096];
        while count < 600_000 {
            count += from.read(&mut buf).await.unwrap();
        }
        to.write_all(b"done\r\n").await.unwrap();
        (from, to)
    });
    let mut conn = Conn::local(client);
    timeout(Duration::from_secs(10), conn.send(&[b'c'; 600_000]))
        .await
        .expect("deadlock")
        .unwrap();
    assert_eq!(conn.read_line(1_000_000).await.unwrap().len(), 400_000);
    assert_eq!(conn.read_line(100).await.unwrap(), "done");
    answers.await.unwrap();
}

/// A server that does not want the message says so and hangs up while it is still being sent.
#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "Windows forgets what has arrived when the connection is reset"
)]
async fn the_reason_for_hanging_up_survives() {
    let port = listen(|mut s| async move {
        s.read_exact(&mut [0; 1000]).await.unwrap();
        s.write_all(b"552 5.3.4 message too big\r\n").await.unwrap();
        // Closing with unread input makes the kernel reset the connection.
    })
    .await;
    let net = NetContext::new(NetOptions::default()).unwrap();
    for upload in [false, true] {
        let mut conn = net.connect("127.0.0.1", port, TlsMode::None).await.unwrap();
        let mut result = Ok(());
        for _ in 0..1000 {
            let piece = [b'm'; 50_000];
            result = if upload {
                conn.write(&piece).await
            } else {
                conn.send(&piece).await
            };
            if result.is_err() {
                break;
            }
        }
        assert_kind(result, ErrorKind::Network);
        assert_eq!(
            conn.read_line(100).await.unwrap(),
            "552 5.3.4 message too big"
        );
        assert_kind(conn.read_line(100).await, ErrorKind::Network);
    }
}

#[tokio::test]
async fn output_is_sent_in_order_and_together() {
    let (mut server, client) = duplex(1 << 20);
    let mut conn = Conn::local(client);
    conn.queue(b"a1 SELECT INBOX\r\n");
    conn.queue(b"a2 FETCH 1 FLAGS\r\n");
    assert!(
        timeout(Duration::from_millis(5), server.read_u8())
            .await
            .is_err(),
        "not sent before the flush"
    );
    conn.flush().await.unwrap();
    let mut buf = vec![0; 1000];
    let n = server.read(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"a1 SELECT INBOX\r\na2 FETCH 1 FLAGS\r\n");

    // An upload goes out as it is written, not only at the end.
    let message: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
    for chunk in message.chunks(70_001) {
        conn.write(chunk).await.unwrap();
    }
    let mut early = vec![0; 280_000];
    server.read_exact(&mut early).await.unwrap();
    conn.flush().await.unwrap();
    let mut late = vec![0; 20_000];
    server.read_exact(&mut late).await.unwrap();
    assert_eq!([early, late].concat(), message);
}

#[tokio::test]
async fn a_dropped_flush_can_be_resumed_but_not_a_dropped_upload() {
    let message: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let brief = Duration::from_millis(10);

    let (mut server, client) = duplex(1000);
    let mut conn = Conn::local(client);
    assert!(timeout(brief, conn.send(&message)).await.is_err());
    let reader = tokio::spawn(async move {
        let mut got = vec![0; 100_005];
        server.read_exact(&mut got).await.unwrap();
        got
    });
    conn.send(b"after").await.unwrap();
    assert_eq!(reader.await.unwrap(), [&message[..], b"after"].concat());

    let (mut server, client) = duplex(1000);
    let mut conn = Conn::local(client);
    assert!(timeout(brief, conn.write(&message)).await.is_err());
    // Nobody knows how much of the message is out. A command now could become a part of it.
    assert_kind(conn.flush().await, ErrorKind::Network);
    assert_kind(conn.send(b"QUIT\r\n").await, ErrorKind::Network);
    assert_kind(conn.write(b"more").await, ErrorKind::Network);
    // What the server says is not affected.
    server.write_all(b"421 bye\r\n").await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "421 bye");
    assert_kind(conn.map_io(|io| io), ErrorKind::Network);
}

#[tokio::test(start_paused = true)]
async fn a_server_that_takes_nothing_runs_into_the_timeout() {
    let (_server, client) = duplex(1000);
    let mut conn = Conn::local(client);
    assert_kind(conn.send(&[0; 10_000]).await, ErrorKind::Timeout);
}

// --- Layers ---

/// Stands for a compression layer: flips a bit in every byte.
struct Flip(BoxIo);

impl AsyncRead for Flip {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.0).poll_read(cx, buf);
        buf.filled_mut()[before..]
            .iter_mut()
            .for_each(|b| *b ^= 0x80);
        result
    }
}

impl AsyncWrite for Flip {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let flipped: Vec<u8> = buf.iter().map(|b| b ^ 0x80).collect();
        Pin::new(&mut self.0).poll_write(cx, &flipped)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn a_layer_applies_to_everything_after_it() {
    let (mut server, client) = duplex(1000);
    let mut conn = Conn::local(client);
    server.write_all(b"a1 OK\r\n").await.unwrap();
    conn.read_line(100).await.unwrap();
    conn.map_io(|io| Box::new(Flip(io))).unwrap();
    server
        .write_all(&b"* OK\r\n".map(|b| b ^ 0x80))
        .await
        .unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "* OK");
    conn.send(b"a2").await.unwrap();
    let mut sent = [0; 2];
    server.read_exact(&mut sent).await.unwrap();
    assert_eq!(sent, [b'a' ^ 0x80, b'2' ^ 0x80]);
}

#[tokio::test]
async fn a_layer_needs_empty_buffers() {
    let mut conn = local(b"a1 OK\r\n* more\r\n");
    conn.read_line(100).await.unwrap();
    assert_kind(conn.map_io(|io| io), ErrorKind::Protocol);
    assert_kind(conn.read_line(100).await, ErrorKind::Network);

    let mut conn = local(b"");
    conn.queue(b"a2");
    assert_kind(conn.map_io(|io| io), ErrorKind::Internal);
}

#[tokio::test]
async fn debug_output_contains_no_content() {
    let mut conn = local(b"secret");
    conn.fill(100).await.unwrap();
    conn.queue(b"password");
    let text = format!("{conn:?}");
    assert!(
        !text.contains("secret") && !text.contains("password"),
        "{text}"
    );
}
