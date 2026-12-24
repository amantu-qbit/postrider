//! A mailbox server that can be told to misbehave, and a store that checks what it is given. Used
//! by the integration tests and, through a `#[path]` attribute, by the unit tests.

#![allow(dead_code, reason = "every test binary uses another part of this")]

use pr_types::{
    AuthMethod, ContentRequest, ContentSink, Credential, CredentialSource, Error, Flags,
    HeaderData, MailProvider, RemoteChange, RemoteContent, RemoteMessage, RemoteRef, Result,
    ServerConfig, SyncBatch, SyncContext, SyncScope, SyncState, Timestamp, TlsMode, UidSet,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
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

/// A message as it is sent: with doubled dots and the end.
pub fn stuffed(content: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut is_start = true;
    let mut previous = b' ';
    for &byte in content {
        if is_start && byte == b'.' {
            out.push(b'.');
        }
        out.push(byte);
        is_start = previous == b'\r' && byte == b'\n';
        previous = byte;
    }
    if !is_start && !content.is_empty() {
        out.extend(b"\r\n");
    }
    out.extend(b".\r\n");
    out
}

/// How to get to a server on this machine without encryption.
pub fn plain(port: u16) -> ServerConfig {
    ServerConfig {
        host: "127.0.0.1".into(),
        port,
        tls: TlsMode::None,
        username: "me".into(),
        auth: AuthMethod::Auto,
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

/// Something out of the ordinary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Odd {
    /// Says this instead of the usual, without a line end if there is none in it.
    Say(String),
    /// Says this and hangs up.
    Last(String),
    /// Does what it should, but hangs up instead of answering.
    Vanish,
    /// Never answers.
    Silence,
}

/// What the server calls its messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ids {
    /// As it should be.
    Unique,
    /// All of them are different for every value of this.
    Moved(usize),
    /// Two copies of a message have the same.
    Content,
    /// The number the message has at the moment.
    Numbers,
    /// Different in every session.
    Fresh,
    /// The command does not exist.
    Unsupported,
}

/// Which side of the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// What the client sends.
    Client,
    Server,
}

/// How the server behaves in the connections that begin from now on.
#[derive(Debug, Clone)]
pub struct Behaviour {
    /// `None` if it does not know CAPA.
    pub capabilities: Option<Vec<&'static str>>,
    pub ids: Ids,
    /// TOP works, whatever the capabilities say.
    pub top: bool,
    /// What it does out of the ordinary, when a command begins with this. `greeting` for the
    /// greeting.
    pub odd: Vec<(&'static str, Odd)>,
    /// Sends every byte on its own.
    pub split: bool,
    /// The connection breaks after this many bytes of one side.
    pub cut: Option<(Side, usize)>,
    /// Deletes at the end of the session what has been read.
    pub expires: bool,
    /// Before each answer.
    pub pause: Duration,
    /// What LIST and STAT say instead of the sizes, by the number of the message.
    pub lies: BTreeMap<usize, usize>,
    /// What happens when somebody wants one of these messages, by their serial numbers.
    pub bad: BTreeMap<usize, Odd>,
    /// Hangs up when nobody says anything for so long.
    pub patience: Option<Duration>,
}

impl Default for Behaviour {
    fn default() -> Self {
        Self {
            capabilities: Some(vec![
                "TOP",
                "USER",
                "SASL PLAIN XOAUTH2",
                "RESP-CODES",
                "PIPELINING",
                "UIDL",
            ]),
            ids: Ids::Unique,
            top: true,
            odd: Vec::new(),
            split: false,
            cut: None,
            expires: false,
            pause: Duration::ZERO,
            lies: BTreeMap::new(),
            bad: BTreeMap::new(),
            patience: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Mail {
    pub serial: usize,
    pub raw: Arc<Vec<u8>>,
}

impl Mail {
    fn uidl(&self, ids: Ids, number: usize, connection: usize) -> String {
        let serial = self.serial;
        match ids {
            Ids::Unique => format!("{serial:08x}5f3c"),
            Ids::Moved(n) => format!("moved.{n}.{serial}"),
            Ids::Content => {
                let mut hasher = DefaultHasher::new();
                self.raw.hash(&mut hasher);
                format!("{:016x}", hasher.finish())
            }
            Ids::Numbers => number.to_string(),
            Ids::Fresh => format!("{connection}-{serial}"),
            Ids::Unsupported => String::new(),
        }
    }
}

/// A small POP3 server.
#[derive(Default)]
pub struct Popd {
    pub now: Mutex<Behaviour>,
    pub mails: Mutex<Vec<Mail>>,
    delivered: AtomicUsize,
    /// Commands of all connections, in order, without what belongs to signing in.
    pub seen: Mutex<Vec<String>>,
    pub connections: AtomicUsize,
    /// Somebody has the mailbox.
    pub is_locked: Arc<AtomicBool>,
    /// How many sessions have ended with QUIT.
    pub goodbyes: AtomicUsize,
}

struct Unlock(Arc<AtomicBool>);

impl Drop for Unlock {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Popd {
    /// Listens on a port of its own as long as the runtime lives.
    pub async fn listen(behaviour: Behaviour) -> (Arc<Self>, u16) {
        let server = Arc::new(Self {
            now: Mutex::new(behaviour),
            ..Self::default()
        });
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

    /// Changes how the next connections go.
    pub fn change(&self, change: impl FnOnce(&mut Behaviour)) {
        change(&mut self.now.lock().unwrap());
    }

    pub fn deliver(&self, raw: impl Into<Vec<u8>>) {
        let raw = Arc::new(raw.into());
        let serial = self.delivered.fetch_add(1, Ordering::SeqCst);
        self.mails.lock().unwrap().push(Mail { serial, raw });
    }

    /// What is in the mailbox.
    pub fn raws(&self) -> Vec<Vec<u8>> {
        let mails = self.mails.lock().unwrap();
        mails.iter().map(|m| m.raw.to_vec()).collect()
    }

    /// The commands since the last time, without their arguments.
    pub fn commands(&self) -> Vec<String> {
        let seen = std::mem::take(&mut *self.seen.lock().unwrap());
        seen.iter()
            .map(|l| l.split(' ').next().unwrap_or_default().to_owned())
            .collect()
    }

    pub fn count(&self, command: &str) -> usize {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|l| l.starts_with(command)).count()
    }

    pub async fn serve(&self, stream: impl AsyncRead + AsyncWrite + Unpin + Send) {
        let number = self.connections.fetch_add(1, Ordering::SeqCst);
        let now = self.now.lock().unwrap().clone();
        let mut peer = Peer {
            stream: BufReader::new(stream),
            split: now.split,
            cut: now.cut,
        };
        let _ = self.talk(&mut peer, number, now).await;
    }

    /// Ends with `None` when the connection does.
    async fn talk<S>(&self, peer: &mut Peer<S>, connection: usize, now: Behaviour) -> Option<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        answer(peer, &now, "greeting", b"+OK ready\r\n").await?;
        let mut mails: Option<(Vec<Mail>, Unlock)> = None;
        let mut deleted = BTreeSet::new();
        let mut read = BTreeSet::new();
        loop {
            let patience = now.patience.unwrap_or(Duration::from_secs(3600));
            let line = tokio::time::timeout(patience, peer.line()).await.ok()??;
            let upper = line.to_ascii_uppercase();
            let mut words = upper.split(' ');
            let command = words.next().unwrap_or_default();
            let first: Option<usize> = words.next().and_then(|w| w.parse().ok());
            let secret = matches!(command, "USER" | "PASS" | "AUTH");
            self.seen.lock().unwrap().push(if secret {
                command.to_owned()
            } else {
                line.clone()
            });
            if !now.pause.is_zero() {
                tokio::time::sleep(now.pause).await;
            }
            let list = mails
                .as_ref()
                .map(|(m, _)| m.as_slice())
                .unwrap_or_default();
            let exists = |n: usize| n > 0 && n <= list.len() && !deleted.contains(&n);
            let left = || (1..).zip(list).filter(|(n, _)| !deleted.contains(n));
            let size = |n: usize, m: &Mail| now.lies.get(&n).copied().unwrap_or(m.raw.len());
            if let ("RETR" | "TOP", Some(n)) = (command, first)
                && exists(n)
                && let Some(odd) = now.bad.get(&list[n - 1].serial)
            {
                peer.odd(odd).await?;
                continue;
            }
            let reply: Vec<u8> = match (command, first) {
                ("CAPA", _) => match &now.capabilities {
                    Some(all) => {
                        let all: String = all.iter().map(|c| format!("{c}\r\n")).collect();
                        format!("+OK\r\n{all}.\r\n").into()
                    }
                    None => b"-ERR what?\r\n".into(),
                },
                ("USER" | "UTF8" | "NOOP", _) => b"+OK\r\n".into(),
                ("PASS" | "AUTH", _) => {
                    let answer = line.rsplit(' ').next().unwrap_or_default();
                    if command == "PASS" && answer != "good" || command == "AUTH" && !knows(answer)
                    {
                        b"-ERR [AUTH] go away\r\n".into()
                    } else if self.is_locked.swap(true, Ordering::SeqCst) {
                        b"-ERR [IN-USE] somebody else is here\r\n".into()
                    } else {
                        let all = self.mails.lock().unwrap().clone();
                        mails = Some((all, Unlock(self.is_locked.clone())));
                        b"+OK welcome\r\n".into()
                    }
                }
                ("STAT", _) => {
                    let sum: usize = left().map(|(n, m)| size(n, m)).sum();
                    format!("+OK {} {sum}\r\n", left().count()).into()
                }
                ("UIDL", _) if now.ids == Ids::Unsupported => b"-ERR what?\r\n".into(),
                ("LIST" | "UIDL", number) => {
                    let show = |(n, m): (usize, &Mail)| match command {
                        "LIST" => format!("{n} {}\r\n", size(n, m)),
                        _ => format!("{n} {}\r\n", m.uidl(now.ids, n, connection)),
                    };
                    match number {
                        Some(n) if exists(n) => format!("+OK {}", show((n, &list[n - 1]))).into(),
                        Some(_) => b"-ERR no such message\r\n".into(),
                        None => {
                            let all: String = left().map(show).collect();
                            format!("+OK\r\n{all}.\r\n").into()
                        }
                    }
                }
                ("RETR", Some(n)) if exists(n) => {
                    read.insert(n);
                    [b"+OK\r\n", stuffed(&list[n - 1].raw).as_slice()].concat()
                }
                ("TOP", Some(n)) if exists(n) && now.top => {
                    let lines = words.next()?.parse().ok()?;
                    [
                        b"+OK\r\n",
                        stuffed(&top(&list[n - 1].raw, lines)).as_slice(),
                    ]
                    .concat()
                }
                ("DELE", Some(n)) if exists(n) => {
                    deleted.insert(n);
                    b"+OK\r\n".into()
                }
                ("QUIT", _) => {
                    let is_refused = now.odd.iter().any(|(when, odd)| {
                        *when == "QUIT" && matches!(odd, Odd::Say(t) if t.starts_with('-'))
                    });
                    if now.expires {
                        deleted.append(&mut read);
                    }
                    if let Some((mails, unlock)) = mails.take()
                        && !is_refused
                    {
                        let gone: BTreeSet<_> =
                            deleted.iter().map(|n| mails[n - 1].serial).collect();
                        let mut left = self.mails.lock().unwrap();
                        left.retain(|m| !gone.contains(&m.serial));
                        drop(unlock);
                    }
                    self.goodbyes.fetch_add(1, Ordering::SeqCst);
                    answer(peer, &now, "QUIT", b"+OK bye\r\n").await?;
                    return None;
                }
                _ => b"-ERR what?\r\n".into(),
            };
            answer(peer, &now, &upper, &reply).await?;
        }
    }
}

/// The header and that many lines of the body.
fn top(raw: &[u8], lines: usize) -> Vec<u8> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(raw.len(), |at| at + 4);
    let (header, body) = raw.split_at(end);
    let body = body.split_inclusive(|b| *b == b'\n').take(lines);
    header.iter().chain(body.flatten()).copied().collect()
}

async fn answer<S>(peer: &mut Peer<S>, now: &Behaviour, when: &str, usual: &[u8]) -> Option<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let odd = now.odd.iter().find(|(start, _)| when.starts_with(start));
    match odd {
        None => peer.say(usual).await,
        Some((_, odd)) => peer.odd(odd).await,
    }
}

/// `good` is right, as a token and as a password.
fn knows(answer: &str) -> bool {
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD.decode(answer);
    let decoded = String::from_utf8(decoded.unwrap_or_default()).unwrap_or_default();
    decoded.contains("Bearer good\u{1}") || decoded.ends_with("\0good")
}

/// The other end of a connection.
struct Peer<S> {
    stream: BufReader<S>,
    split: bool,
    /// How much of one side still gets through.
    cut: Option<(Side, usize)>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Peer<S> {
    async fn odd(&mut self, odd: &Odd) -> Option<()> {
        match odd {
            Odd::Say(text) => self.say(text.as_bytes()).await,
            Odd::Last(text) => {
                self.say(text.as_bytes()).await?;
                None
            }
            Odd::Vanish => None,
            Odd::Silence => {
                let mut rest = Vec::new();
                let _ = self.stream.read_to_end(&mut rest).await;
                None
            }
        }
    }

    async fn say(&mut self, text: &[u8]) -> Option<()> {
        let (text, breaks) = match &mut self.cut {
            Some((Side::Server, left)) if *left < text.len() => (&text[..*left], true),
            Some((Side::Server, left)) => {
                *left -= text.len();
                (text, false)
            }
            _ => (text, false),
        };
        let size = if self.split { 1 } else { text.len().max(1) };
        for piece in text.chunks(size) {
            self.stream.write_all(piece).await.ok()?;
            self.stream.flush().await.ok()?;
            if self.split {
                tokio::task::yield_now().await;
            }
        }
        (!breaks).then_some(())
    }

    async fn line(&mut self) -> Option<String> {
        let mut line = Vec::new();
        self.stream.read_until(b'\n', &mut line).await.ok()?;
        if let Some((Side::Client, left)) = &mut self.cut {
            *left = left.checked_sub(line.len())?;
        }
        let line = line.strip_suffix(b"\r\n")?;
        Some(String::from_utf8_lossy(line).into_owned())
    }
}

/// A store that insists on the rules for drop boxes.
#[derive(Default)]
pub struct Store {
    pub rows: Mutex<BTreeMap<String, RemoteMessage>>,
    pub state: Mutex<Option<SyncState>>,
    /// Messages in each batch.
    pub batches: Mutex<Vec<usize>>,
    /// Messages that came again under the address they had already.
    pub repeated: AtomicUsize,
    pub is_cancelled: AtomicBool,
    /// Nothing can be stored.
    pub is_full: AtomicBool,
    pub progress: Mutex<(u64, Option<u64>)>,
    /// How long a transaction takes.
    pub delay: Duration,
}

#[async_trait::async_trait]
impl SyncContext for Store {
    fn state(&self) -> Option<SyncState> {
        self.state.lock().unwrap().clone()
    }

    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if self.is_full.load(Ordering::SeqCst) {
            return Err(Error::storage("The disk is full"));
        }
        assert!(batch.changes.len() <= 500, "a batch is too large");
        let mut content = 0;
        if !batch.changes.is_empty() {
            self.batches.lock().unwrap().push(batch.changes.len());
        }
        for change in batch.changes {
            let RemoteChange::Upsert(message) = change else {
                panic!("a drop box only has new messages");
            };
            assert_eq!(message.mailboxes, ["INBOX"]);
            assert_eq!(message.flags.known, Flags::empty());
            let RemoteRef::Id(id) = &message.r#ref else {
                panic!("not an id");
            };
            if let Some(RemoteContent::Raw(raw)) = &message.content {
                content += raw.len();
                assert_eq!(raw.len() as u64, message.size);
            }
            let id = id.clone();
            if self.rows.lock().unwrap().insert(id, *message).is_some() {
                self.repeated.fetch_add(1, Ordering::SeqCst);
            }
        }
        assert!(content <= 4 * 1024 * 1024, "{content} bytes in a batch");
        if let Some(state) = batch.state {
            assert!(
                state.0.len() < 4096,
                "the state is written with every batch"
            );
            *self.state.lock().unwrap() = Some(state);
        }
        Ok(())
    }

    async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
        panic!("there are no UIDs");
    }

    async fn known_ids(&self) -> Result<Vec<String>> {
        Ok(self.ids())
    }

    fn oldest_wanted(&self) -> Option<Timestamp> {
        None
    }

    fn progress(&self, done: u64, total: Option<u64>) {
        *self.progress.lock().unwrap() = (done, total);
    }

    fn is_cancelled(&self) -> bool {
        self.is_cancelled.load(Ordering::SeqCst)
    }
}

impl Store {
    pub fn ids(&self) -> Vec<String> {
        self.rows.lock().unwrap().keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.rows.lock().unwrap().len()
    }

    /// The addresses of messages with this content.
    pub fn refs_of(&self, raw: &[u8]) -> Vec<RemoteRef> {
        let rows = self.rows.lock().unwrap();
        rows.values()
            .filter(|m| content_of(m).is_some_and(|c| c == raw))
            .map(|m| m.r#ref.clone())
            .collect()
    }

    /// The content of all messages, sorted. The ones that came without are represented by their
    /// headers.
    pub fn raws(&self) -> Vec<Vec<u8>> {
        let rows = self.rows.lock().unwrap();
        let mut raws: Vec<_> = rows
            .values()
            .map(|m| match (content_of(m), &m.headers) {
                (Some(raw), _) => raw.to_vec(),
                (None, HeaderData::Raw(header)) => header.to_vec(),
                _ => panic!("no header"),
            })
            .collect();
        raws.sort();
        raws
    }
}

pub fn content_of(message: &RemoteMessage) -> Option<&[u8]> {
    match &message.content {
        Some(RemoteContent::Raw(raw)) => Some(raw),
        _ => None,
    }
}

pub fn scope() -> SyncScope {
    SyncScope {
        id: "pop3".into(),
        mailboxes: vec!["INBOX".into()],
        rank: 0,
        poll: None,
    }
}

/// Everything new.
pub async fn sync(provider: &dyn MailProvider, store: &Store) -> Result<u32> {
    let mut added = 0;
    loop {
        let report = provider.sync(&scope(), store).await?;
        added += report.added;
        if !report.more {
            return Ok(added);
        }
    }
}

/// Everything old.
pub async fn backfill(provider: &dyn MailProvider, store: &Store) -> Result<u32> {
    let mut added = 0;
    loop {
        let report = provider.backfill(&scope(), store).await?;
        added += report.added;
        if report.done {
            return Ok(added);
        }
    }
}

/// Collects what `fetch_content` finds.
#[derive(Default)]
pub struct Sink(pub Mutex<BTreeMap<u64, Result<RemoteContent>>>);

#[async_trait::async_trait]
impl ContentSink for Sink {
    async fn content(&self, token: u64, result: Result<RemoteContent>) -> Result<()> {
        let again = self.0.lock().unwrap().insert(token, result);
        assert!(again.is_none(), "one answer per request");
        Ok(())
    }
}

pub fn request(token: u64, r: &RemoteRef) -> ContentRequest {
    ContentRequest {
        token,
        r#ref: r.clone(),
        parts: Vec::new(),
        want_raw: false,
        max_part_bytes: 256 * 1024,
    }
}

/// A message with a body in which everything can go wrong.
pub fn message(n: usize, dice: &mut Dice) -> Vec<u8> {
    let mut raw = format!(
        "Received: from mx by mail id {n}; Wed, 23 Dec 2026 10:00:00 +0000\r\n\
         Message-ID: <{n}@example.org>\r\nDate: Wed, 23 Dec 2026 09:59:00 +0000\r\n\
         From: Somebody <somebody@example.org>\r\nTo: me@example.org\r\nSubject: Number {n}\r\n\r\n"
    )
    .into_bytes();
    for _ in 0..dice.below(12) {
        let line = [
            "", ".", "..", ".text", "text.", "+OK", "-ERR no", "a\rb", "a\n.\nb", "\r", "x y z",
            ".\r",
        ][dice.below(12)];
        raw.extend(line.as_bytes());
        raw.extend(b"\r\n");
    }
    raw
}
