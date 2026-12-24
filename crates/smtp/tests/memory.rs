//! The size of a message must not show in the memory it takes to send it.

mod common;

use cap::Cap;
use common::plain;
use pr_net::{NetContext, NetOptions};
use pr_smtp::SmtpSubmitter;
use pr_types::{Credential, Envelope, MailSubmitter, MessageSource, Result, StaticCredential};
use std::{
    alloc::System,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
};
use tokio::io::{AsyncRead, AsyncReadExt};

#[global_allocator]
static HEAP: Cap<System> = Cap::new(System, usize::MAX);

const SIZE: u64 = 50_000_000;
const LINE: &[u8] =
    b".0123456789012345678901234567890123456789012345678901234567890123456789012\r\n";

/// The same line over and over, without storing it.
struct Endless;

#[async_trait::async_trait]
impl MessageSource for Endless {
    fn len(&self) -> u64 {
        SIZE / LINE.len() as u64 * LINE.len() as u64
    }
    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        Ok(Box::new(Repeat(0).take(self.len())))
    }
}

struct Repeat(usize);

impl AsyncRead for Repeat {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        out: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        while out.remaining() > 0 {
            let rest = &LINE[self.0..];
            let n = rest.len().min(out.remaining());
            out.put_slice(&rest[..n]);
            self.0 = (self.0 + n) % LINE.len();
        }
        std::task::Poll::Ready(Ok(()))
    }
}

/// Counts what it gets and throws it away.
fn sink(stream: TcpStream, chunking: bool) -> u64 {
    let mut reader = BufReader::with_capacity(64 * 1024, stream.try_clone().unwrap());
    let say = |text: &str| (&stream).write_all(text.as_bytes()).unwrap();
    say("220 sink\r\n");
    let (mut line, mut total) = (Vec::new(), 0);
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).unwrap() == 0 {
            return total;
        }
        let text = std::str::from_utf8(&line).unwrap();
        if text.starts_with("EHLO") {
            say("250-sink\r\n250-PIPELINING\r\n");
            say(if chunking {
                "250 CHUNKING\r\n"
            } else {
                "250 X\r\n"
            });
        } else if text.starts_with("DATA") {
            say("354 go\r\n");
            loop {
                line.clear();
                reader.read_until(b'\n', &mut line).unwrap();
                if line == b".\r\n" {
                    break;
                }
                total += line.len() as u64 - u64::from(line.starts_with(b"."));
            }
            say("250 ok\r\n");
        } else if text.starts_with("BDAT") {
            let size = text.split_whitespace().nth(1).unwrap().parse().unwrap();
            let read = std::io::copy(&mut (&mut reader).take(size), &mut std::io::sink());
            total += read.unwrap();
            say("250 ok\r\n");
        } else {
            say("250 ok\r\n");
        }
    }
}

#[tokio::test]
async fn a_message_of_50_mb() {
    for chunking in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let sink = std::thread::spawn(move || sink(listener.accept().unwrap().0, chunking));

        let net = NetContext::new(NetOptions::default()).unwrap();
        let nobody = StaticCredential(Credential::Password("".into()));
        let smtp = SmtpSubmitter::new(net, plain(port, ""), Arc::new(nobody));
        let envelope = Envelope {
            mail_from: "a@example.org".into(),
            rcpt_to: vec!["b@example.org".into()],
            require_tls: false,
        };
        let (before, peak_before) = (HEAP.allocated(), HEAP.max_allocated());
        let start = std::time::Instant::now();
        smtp.submit(&envelope, &Endless).await.unwrap();
        let most = HEAP.max_allocated().max(peak_before) - before;
        eprintln!(
            "{} MB in {:?}, at most {} KB of memory",
            Endless.len() / 1_000_000,
            start.elapsed(),
            most / 1000
        );
        assert!(most < 600_000, "{most} bytes");
        drop(smtp);
        assert_eq!(sink.join().unwrap(), Endless.len());
    }
}
