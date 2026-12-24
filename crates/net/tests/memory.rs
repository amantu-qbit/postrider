//! What a connection costs while nothing happens on it. The server runs in a process of its own, so
//! that only this side is counted.

mod common;

use base64::{Engine, prelude::BASE64_STANDARD};
use cap::Cap;
use common::{Authority, acceptor, listen};
use pr_net::{Conn, NetContext, NetOptions};
use pr_types::{ErrorKind, TlsMode};
use std::{alloc::System, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// Counts what Rust code allocates. The few hundred bytes of key schedules in aws-lc are missing.
#[global_allocator]
static HEAP: Cap<System> = Cap::new(System, usize::MAX);

const SERVER: &str = "PR_NET_MEMORY_SERVER";
const CONNECTIONS: usize = 50;
const LARGE: usize = 3_000_000;

/// Not a test but the other process. Answers a line with a number with that many bytes, and reads as
/// many as a negative number says.
#[tokio::test]
async fn server() {
    if std::env::var_os(SERVER).is_none() {
        return;
    }
    let ca = Authority::new();
    let tls = acceptor(&ca.issue(&["localhost"]));
    let encrypted = listen(move |stream| {
        let tls = tls.clone();
        async move { serve(tls.accept(stream).await.unwrap()).await }
    })
    .await;
    let plain = listen(serve).await;
    println!(
        "\nREADY {encrypted} {plain} {}",
        BASE64_STANDARD.encode(&ca.root)
    );
    // Until the test lets go of the pipe.
    let _ =
        tokio::task::spawn_blocking(|| std::io::Read::read(&mut std::io::stdin(), &mut [0])).await;
    std::process::exit(0);
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(stream: S) {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    while matches!(stream.read_line(&mut line).await, Ok(1..)) {
        let n: i64 = line.trim().parse().unwrap();
        let size = usize::try_from(n.unsigned_abs()).unwrap();
        if n < 0 {
            let mut data = (&mut stream).take(n.unsigned_abs());
            tokio::io::copy(&mut data, &mut tokio::io::sink())
                .await
                .unwrap();
        }
        let answer = if n < 0 { vec![b'k'] } else { vec![b'x'; size] };
        stream.get_mut().write_all(&answer).await.unwrap();
        stream.get_mut().flush().await.unwrap();
        line.clear();
    }
}

async fn ask(conn: &mut Conn, n: usize) {
    conn.send(format!("{n}\n").as_bytes()).await.unwrap();
    assert_eq!(conn.read_bytes(n, n).await.unwrap().len(), n);
}

/// What a connection does that waits for a push notification.
async fn wait_in_vain(conns: &mut [Conn]) {
    for conn in conns {
        let silence = conn
            .fill_within(1, Duration::from_millis(1))
            .await
            .unwrap_err();
        assert_eq!(silence.kind, ErrorKind::Timeout);
    }
}

#[tokio::test]
async fn an_idle_connection_costs_little() {
    if std::env::var_os(SERVER).is_some() {
        return;
    }
    let mut server = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "server", "--nocapture"])
        .env(SERVER, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let ready = loop {
        let line = lines
            .next_line()
            .await
            .unwrap()
            .expect("the server has started");
        if let Some(ready) = line.strip_prefix("READY ") {
            break ready.to_owned();
        }
    };
    let ready: Vec<&str> = ready.split(' ').collect();
    let root = BASE64_STANDARD.decode(ready[2]).unwrap().into();

    let start = (HEAP.allocated(), std::time::Instant::now());
    let net = NetContext::new(NetOptions {
        extra_roots: vec![root],
        ..NetOptions::default()
    })
    .unwrap();
    println!(
        "context with HTTP clients: {} B in {:?}",
        HEAP.allocated() - start.0,
        start.1.elapsed()
    );

    println!("struct: {} B", size_of::<Conn>());
    for (name, port, tls, limit) in [
        ("unencrypted", ready[1], TlsMode::None, 1_000),
        ("encrypted", ready[0], TlsMode::Implicit, 12_000),
    ] {
        let port = port.parse().unwrap();
        // Whatever is set up once and kept.
        ask(
            &mut net.connect("localhost", port, tls).await.unwrap(),
            LARGE,
        )
        .await;

        let before = HEAP.allocated();
        let mut conns = Vec::with_capacity(CONNECTIONS);
        for _ in 0..CONNECTIONS {
            conns.push(net.connect("localhost", port, tls).await.unwrap());
        }
        let cost = || (HEAP.allocated() - before) / CONNECTIONS;
        println!("{name}, new: {} B", cost());

        for conn in &mut conns {
            ask(conn, 100).await;
        }
        wait_in_vain(&mut conns).await;
        println!("{name}, waiting after a short exchange: {} B", cost());
        assert!(cost() < limit);

        for conn in &mut conns {
            ask(conn, LARGE).await;
        }
        println!(
            "{name}, right after receiving {LARGE} B at once: {} B",
            cost()
        );
        wait_in_vain(&mut conns).await;
        println!("{name}, waiting after that: {} B", cost());
        assert!(cost() < limit);

        for conn in &mut conns {
            conn.send(format!("{LARGE}\n").as_bytes()).await.unwrap();
            conn.read_chunks(LARGE as u64, |_| Ok(())).await.unwrap();
        }
        println!(
            "{name}, right after receiving {LARGE} B in pieces: {} B",
            cost()
        );
        wait_in_vain(&mut conns).await;
        assert!(cost() < limit);

        let piece = vec![b'x'; LARGE / 100];
        for conn in &mut conns {
            conn.send(format!("-{LARGE}\n").as_bytes()).await.unwrap();
            for _ in 0..100 {
                conn.write(&piece).await.unwrap();
            }
            conn.flush().await.unwrap();
            conn.read_bytes(1, 1).await.unwrap();
        }
        drop(piece);
        println!("{name}, right after sending {LARGE} B: {} B", cost());
        wait_in_vain(&mut conns).await;
        assert!(cost() < limit);

        // What it takes to wait for a push notification.
        let waiting = conns[0].read_line_within(10_000, Duration::from_secs(1700));
        println!(
            "{name}, future of a waiting read: {} B",
            size_of_val(&waiting)
        );
        assert!(size_of_val(&waiting) < 1000);
    }
}
