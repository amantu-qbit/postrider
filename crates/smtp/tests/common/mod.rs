//! A mail server that can be told to misbehave, and message sources that do. Used by the
//! integration tests and, through a `#[path]` attribute, by the unit tests.

#![allow(dead_code, reason = "every test binary uses another part of this")]

use pr_types::{
    AuthMethod, Credential, CredentialSource, MessageSource, Result, ServerConfig, TlsMode,
};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf},
    net::TcpListener,
};

/// Small pseudo-random numbers, the same in every run.
pub struct Dice(pub u64);

impl Dice {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }
}

/// A message source that may not keep its word.
#[derive(Clone)]
pub struct Source {
    pub data: Vec<u8>,
    pub announced: u64,
    /// Reading fails after this many bytes.
    pub fails_at: Option<usize>,
    /// Most bytes per read.
    pub piece: usize,
}

impl Source {
    pub fn new(data: &[u8]) -> Self {
        Self {
            data: data.to_vec(),
            announced: data.len() as u64,
            fails_at: None,
            piece: usize::MAX,
        }
    }
}

#[async_trait::async_trait]
impl MessageSource for Source {
    fn len(&self) -> u64 {
        self.announced
    }
    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        Ok(Box::new(Reading(self.clone(), 0)))
    }
}

struct Reading(Source, usize);

impl AsyncRead for Reading {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self(source, at) = &mut *self;
        let end = source.fails_at.unwrap_or(usize::MAX).min(source.data.len());
        if *at >= end && source.fails_at.is_some() {
            return Poll::Ready(Err(io::Error::other("defect")));
        }
        let n = source.piece.min(out.remaining()).min(end - *at);
        out.put_slice(&source.data[*at..*at + n]);
        *at += n;
        Poll::Ready(Ok(()))
    }
}

/// Hands out these credentials one after the other whenever the last one has been rejected.
pub struct Tokens {
    pub list: Vec<&'static str>,
    pub at: AtomicUsize,
}

impl Tokens {
    pub fn new(list: &[&'static str]) -> Arc<Self> {
        Arc::new(Self {
            list: list.to_vec(),
            at: AtomicUsize::new(0),
        })
    }
}

#[async_trait::async_trait]
impl CredentialSource for Tokens {
    async fn credential(&self) -> Result<Credential> {
        let at = self.at.load(Ordering::SeqCst).min(self.list.len() - 1);
        Ok(Credential::Bearer(self.list[at].into()))
    }
    async fn invalidate(&self) {
        self.at.fetch_add(1, Ordering::SeqCst);
    }
}

/// How to get to a server on this machine without encryption.
pub fn plain(port: u16, username: &str) -> ServerConfig {
    ServerConfig {
        host: "127.0.0.1".into(),
        port,
        tls: TlsMode::None,
        username: username.into(),
        auth: AuthMethod::Auto,
    }
}

/// Something out of the ordinary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Odd {
    /// Says this instead of the usual, without a line end if there is none in it.
    Say(String),
    /// Says this and hangs up.
    Last(String),
    /// Does what it should, but hangs up instead of answering.
    Vanish,
    /// Does what it should, but never answers.
    Silence,
}

/// A message the server has accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub from: String,
    pub to: Vec<String>,
    /// Without the added dots.
    pub data: Vec<u8>,
}

/// A small SMTP server.
#[derive(Default)]
pub struct Smtpd {
    pub extensions: Vec<&'static str>,
    /// What it does out of the ordinary, and on which occasion: `greeting`, `end` for the end of
    /// a message, or the start of a command. Only on this connection, counted from 0, if given.
    pub odd: Vec<(&'static str, Odd, Option<usize>)>,
    /// Sends every byte on its own.
    pub split: bool,
    pub seen: Mutex<Vec<String>>,
    pub accepted: Mutex<Vec<Mail>>,
    pub connections: AtomicUsize,
}

pub const ALL: [&str; 8] = [
    "PIPELINING",
    "SIZE 50000000",
    "AUTH PLAIN XOAUTH2",
    "8BITMIME",
    "SMTPUTF8",
    "CHUNKING",
    "ENHANCEDSTATUSCODES",
    "REQUIRETLS",
];

/// The same without the one that changes how a message is transferred.
pub fn without(what: &str) -> Vec<&'static str> {
    ALL.into_iter().filter(|e| *e != what).collect()
}

impl Smtpd {
    pub fn new(extensions: &[&'static str]) -> Self {
        Self {
            extensions: extensions.to_vec(),
            ..Self::default()
        }
    }

    pub fn odd(mut self, when: &'static str, what: Odd) -> Self {
        self.odd.push((when, what, None));
        self
    }

    pub fn odd_on(mut self, connection: usize, when: &'static str, what: Odd) -> Self {
        self.odd.push((when, what, Some(connection)));
        self
    }

    pub fn say(self, when: &'static str, what: &str) -> Self {
        self.odd(when, Odd::Say(what.to_owned()))
    }

    /// Listens on a port of its own as long as the runtime lives.
    pub async fn listen(self) -> (Arc<Self>, u16) {
        let server = Arc::new(self);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let listening = server.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let _ = stream.set_nodelay(true);
                let server = listening.clone();
                tokio::spawn(async move { server.serve(stream).await });
            }
        });
        (server, port)
    }

    pub fn accepted(&self) -> Vec<Mail> {
        self.accepted.lock().unwrap().clone()
    }

    /// The commands so far, up to the first space or colon.
    pub fn commands(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .map(|l| l.split([' ', ':']).next().unwrap_or_default().to_owned())
            .collect()
    }

    pub async fn serve(&self, stream: impl AsyncRead + AsyncWrite + Unpin + Send) {
        let number = self.connections.fetch_add(1, Ordering::SeqCst);
        let mut peer = Peer {
            stream: BufReader::new(stream),
            split: self.split,
        };
        let _ = self.talk(&mut peer, number).await;
    }

    /// Ends with `None` when the connection does.
    async fn talk<S>(&self, peer: &mut Peer<S>, number: usize) -> Option<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        self.answer(peer, number, "greeting", "220 test ESMTP")
            .await?;
        let (mut from, mut to, mut data) = (String::new(), Vec::new(), Vec::new());
        loop {
            let line = peer.line().await?;
            self.seen.lock().unwrap().push(line.clone());
            let upper = line.to_ascii_uppercase();
            let is = |command: &str| upper.starts_with(command);
            let reply = if is("EHLO") {
                let mut lines = vec!["test"];
                lines.extend(&self.extensions);
                let last = lines.pop().unwrap_or_default();
                let mut reply: String = lines.iter().map(|l| format!("250-{l}\r\n")).collect();
                reply.push_str(&format!("250 {last}"));
                reply
            } else if is("AUTH PLAIN ") || is("AUTH XOAUTH2 ") {
                let answer = line.rsplit(' ').next().unwrap_or_default();
                sign_in(answer)
            } else if is("AUTH") {
                peer.say("334 \r\n").await?;
                sign_in(&peer.line().await?)
            } else if is("MAIL FROM:") {
                from = line[10..].to_owned();
                to = Vec::new();
                data = Vec::new();
                "250 2.1.0 ok".to_owned()
            } else if is("RCPT TO:") {
                match line.contains("nobody") {
                    true => "550 5.1.1 no such user".to_owned(),
                    false => {
                        to.push(line[8..].to_owned());
                        "250 2.1.5 ok".to_owned()
                    }
                }
            } else if is("DATA") {
                self.answer(peer, number, "DATA", "354 go").await?;
                let data = peer.message().await?;
                self.accept(number, &from, &to, data);
                self.answer(peer, number, "end", "250 2.0.0 Ok: queued as ABC1")
                    .await?;
                continue;
            } else if is("BDAT") {
                let mut words = line.split(' ').skip(1);
                let size = words.next()?.parse().ok()?;
                data.extend(peer.bytes(size).await?);
                if words.next().is_some() {
                    self.accept(number, &from, &to, std::mem::take(&mut data));
                    self.answer(peer, number, "end", "250 2.0.0 Ok: queued as ABC2")
                        .await?;
                    continue;
                }
                "250 2.0.0 chunk".to_owned()
            } else if is("QUIT") {
                peer.say("221 bye\r\n").await?;
                return None;
            } else {
                "250 ok".to_owned()
            };
            self.answer(peer, number, &upper, &reply).await?;
        }
    }

    /// Unless the answer to the end is going to be a refusal.
    fn accept(&self, number: usize, from: &str, to: &[String], data: Vec<u8>) {
        let refuses = self.odd.iter().any(|(when, odd, connection)| {
            let text = match odd {
                Odd::Say(text) | Odd::Last(text) => text.as_str(),
                Odd::Vanish | Odd::Silence => "",
            };
            *when == "end" && connection.is_none_or(|c| c == number) && text.starts_with(['4', '5'])
        });
        if !refuses {
            self.accepted.lock().unwrap().push(Mail {
                from: from.to_owned(),
                to: to.to_vec(),
                data,
            });
        }
    }

    async fn answer<S>(
        &self,
        peer: &mut Peer<S>,
        number: usize,
        when: &str,
        usual: &str,
    ) -> Option<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let odd = self.odd.iter().find(|(start, _, connection)| {
            when.starts_with(start) && connection.is_none_or(|c| c == number)
        });
        match odd.map(|(_, odd, _)| odd) {
            None => peer.say(&format!("{usual}\r\n")).await,
            Some(Odd::Say(text)) => peer.say(text).await,
            Some(Odd::Last(text)) => {
                peer.say(text).await?;
                None
            }
            Some(Odd::Vanish) => None,
            Some(Odd::Silence) => {
                let mut rest = Vec::new();
                let _ = peer.stream.read_to_end(&mut rest).await;
                None
            }
        }
    }
}

/// `good` is right, as a token and as a password.
fn sign_in(answer: &str) -> String {
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD.decode(answer);
    let decoded = String::from_utf8(decoded.unwrap_or_default()).unwrap_or_default();
    match decoded.contains("Bearer good\u{1}") || decoded.ends_with("\0good") {
        true => "235 2.7.0 welcome".to_owned(),
        false => "535 5.7.8 go away".to_owned(),
    }
}

/// The other end of a connection.
pub struct Peer<S> {
    pub stream: BufReader<S>,
    pub split: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Peer<S> {
    pub async fn say(&mut self, text: &str) -> Option<()> {
        let size = if self.split { 1 } else { text.len().max(1) };
        for piece in text.as_bytes().chunks(size) {
            self.stream.write_all(piece).await.ok()?;
            self.stream.flush().await.ok()?;
            if self.split {
                tokio::task::yield_now().await;
            }
        }
        Some(())
    }

    pub async fn line(&mut self) -> Option<String> {
        let mut line = Vec::new();
        self.stream.read_until(b'\n', &mut line).await.ok()?;
        let line = line.strip_suffix(b"\r\n")?;
        Some(String::from_utf8_lossy(line).into_owned())
    }

    pub async fn bytes(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut data = vec![0; n];
        self.stream.read_exact(&mut data).await.ok()?;
        Some(data)
    }

    /// Up to the line with the dot.
    pub async fn message(&mut self) -> Option<Vec<u8>> {
        let mut message = Vec::new();
        loop {
            let start = message.len();
            self.stream.read_until(b'\n', &mut message).await.ok()?;
            let line = &message[start..];
            if line == b".\r\n" {
                message.truncate(start);
                return Some(message);
            }
            if !line.ends_with(b"\r\n") {
                return None;
            }
            if line.starts_with(b".") {
                message.remove(start);
            }
        }
    }
}
