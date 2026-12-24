//! One connection to the server, from the greeting to the goodbye.
//!
//! Commands are pipelined wherever the protocol allows it. [`Session::run`] takes several at once
//! and returns how each of them went. [`Session::send`] and [`Session::next`] are for long answers
//! that are worked on while they arrive.
//!
//! The session keeps track of what the server says about itself and about the open mailbox, whoever
//! is reading. It also sends a few commands of its own along with others, for example to switch on
//! extensions. Their results are nobody else's business and never show up.
//!
//! When something goes wrong in the middle of a response, or a future is dropped before the last
//! command has ended, the place in the conversation is lost. [`Session::is_clean`] tells, and the
//! pool then throws the connection away.

mod caps;
mod compress;
mod error;
mod events;
mod login;
mod memory;
mod reader;
mod selected;
#[cfg(test)]
mod tests;
mod upload;

pub(crate) use caps::Caps;
pub(crate) use error::{Refused, is_connection_limit, is_outdated};
pub(crate) use events::Event;
pub(crate) use login::Connector;
pub(crate) use memory::Memory;
pub(crate) use selected::Selected;
pub(crate) use upload::appended;

use crate::{
    quirks::Quirks,
    wire::{
        command::Command,
        response::{Answer, Response, Status},
    },
};
use error::{During, refused};
use pr_net::{Conn, Sasl};
use pr_types::{Error, ErrorKind, Result};
use reader::Reader;
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio::{io::AsyncWrite, time::Instant};

/// How long the server may be silent while it looks up something it should know.
pub(crate) const SHORT: Duration = Duration::from_secs(30);
/// The same while it opens, searches, copies or removes: it may have to read every message for
/// that.
pub(crate) const LONG: Duration = Duration::from_secs(300);
/// The same after the connection has not been used for a while. The network may have changed since,
/// and nobody tells.
const PROBE: Duration = Duration::from_secs(8);
/// No command takes longer than this in total, whatever the server sends to keep us waiting.
const LONGEST: Duration = Duration::from_secs(20 * 60);

pub(crate) struct Session {
    conn: Conn,
    reader: Reader,
    next_tag: u32,
    /// Commands that have not ended, oldest first.
    pending: VecDeque<Pending>,
    /// What the server may repeat when it turns something down: the user, and the names in the
    /// command that has just ended.
    names: Vec<String>,
    /// When the oldest one became the oldest.
    since: Instant,
    pub caps: Caps,
    /// `caps` are from after the login.
    caps_fresh: bool,
    /// The server has not agreed to the login yet, or never will.
    unconfirmed: bool,
    pub quirks: Quirks,
    pub selected: Option<Selected>,
    memory: Arc<Memory>,
    _counted: memory::Counted,
    /// Names are in UTF-8.
    pub utf8: bool,
    pub compressed: bool,
    /// What the server said when it left.
    farewell: Option<Error>,
    broken: bool,
    /// A sign of life is due soon.
    probing: bool,
    /// Something has been received since [`Session::resume`].
    heard: bool,
    asked: Option<Instant>,
    /// The shortest time in which it has answered.
    pub round_trip: Option<Duration>,
}

struct Pending {
    tag: u32,
    kind: Kind,
    /// The names in the command.
    names: Vec<String>,
    started: bool,
}

enum Kind {
    Command,
    /// Opens a mailbox: its `remote_id`, and whether only for reading.
    Open(String, bool),
    // The rest is sent by the session itself.
    /// The end of the login, when it is not waited for.
    Login(Box<Sasl>),
    Enable,
    /// `NOOP`, `ID`, `CAPABILITY`
    Aside,
}

/// The end of a command that worked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Done {
    /// The response code in upper case.
    pub code: String,
    pub args: Vec<u8>,
}

/// How a command went. Failures of the connection are not among it.
pub(crate) type Outcome = std::result::Result<Done, Refused>;

fn during_login(answer: &Answer<'_>) -> Refused {
    refused(answer, During::Login)
}

/// What was read last.
fn response<'a>(reader: &'a Reader, names: &'a [String]) -> Response<'a> {
    let mut response = Response::parse(reader.frame());
    if let Response::Done(_, answer) | Response::Status(answer) = &mut response {
        answer.sent = names;
    }
    response
}

/// Reads the end of a command.
pub(crate) fn outcome(answer: &Answer<'_>) -> Outcome {
    if answer.status == Status::Ok {
        Ok(Done {
            code: answer.code.name(),
            args: answer.code.args.to_vec(),
        })
    } else {
        Err(refused(answer, During::Command))
    }
}

/// Gets responses together with the number of the command they came with.
pub(crate) type OnResponse<'a> = &'a mut (dyn FnMut(usize, Response<'_>) + Send);

impl Session {
    fn new(conn: Conn, memory: Arc<Memory>, user: &str) -> Self {
        let counted = memory.count(conn.security());
        Self {
            conn,
            _counted: counted,
            reader: Reader::default(),
            next_tag: 1,
            pending: VecDeque::new(),
            names: vec![user.to_owned()],
            since: Instant::now(),
            caps: Caps::default(),
            caps_fresh: false,
            unconfirmed: false,
            quirks: Quirks::default(),
            selected: None,
            memory,
            utf8: false,
            compressed: false,
            farewell: None,
            broken: false,
            probing: false,
            heard: false,
            asked: None,
            round_trip: None,
        }
    }

    /// Whether another command can follow, whatever happened before.
    pub fn is_clean(&self) -> bool {
        !self.broken
            && self.farewell.is_none()
            && self.pending.is_empty()
            && self.reader.is_between_responses()
    }

    /// The server has said something since [`resume`](Self::resume), other than goodbye.
    pub fn has_been_heard(&self) -> bool {
        self.heard
    }

    /// Whether the server has let us in. As long as it has not, no command was carried out.
    pub fn is_signed_in(&self) -> bool {
        !self.unconfirmed
    }

    /// `SELECT` can bring a mailbox up to date (RFC 7162).
    pub fn qresync(&self) -> bool {
        // ENABLE is always sent before anything else is.
        self.caps.has("QRESYNC") && self.caps.has("ENABLE")
    }

    // --- Commands ---

    /// Sends commands and waits until they have ended. `wait` is how long the server may be silent.
    pub async fn run(
        &mut self,
        commands: &[Command],
        wait: Duration,
        on: OnResponse<'_>,
    ) -> Result<Vec<Outcome>> {
        let mut batch = Batch {
            first: self.next_tag,
            outcomes: commands.iter().map(|_| None).collect(),
        };
        for command in commands {
            let segments = self.segments(command);
            if segments.len() > 1 {
                // The server's request to go on does not say with which command.
                while !self.pending.is_empty() {
                    self.step(&mut batch, wait, on).await?;
                }
            }
            self.begin(command);
            for (i, segment) in segments.iter().enumerate() {
                while i > 0 && !self.pending.is_empty() && !self.step(&mut batch, wait, on).await? {
                }
                if self.pending.is_empty() {
                    // Turned down before it was complete.
                    break;
                }
                self.conn.queue(segment);
            }
        }
        while !self.pending.is_empty() {
            self.step(&mut batch, wait, on).await?;
        }
        let complete: Option<Vec<Outcome>> = batch.outcomes.into_iter().collect();
        complete.ok_or_else(|| Error::internal("A command has no outcome"))
    }

    /// Deals with one response. `true` if the server waits for the rest of a command.
    async fn step(
        &mut self,
        batch: &mut Batch,
        wait: Duration,
        on: OnResponse<'_>,
    ) -> Result<bool> {
        let during = self.pending.front().map_or(0, |p| p.tag);
        if !self.receive(wait).await? {
            return Ok(false);
        }
        match response(&self.reader, &self.names) {
            Response::Continue(_) => return Ok(true),
            Response::Done(tag, answer) => {
                if let Some(slot) = batch.slot(tag).and_then(|i| batch.outcomes.get_mut(i)) {
                    *slot = Some(outcome(&answer));
                }
            }
            other => {
                if let Some(i) = batch.slot(during) {
                    on(i, other);
                }
            }
        }
        Ok(false)
    }

    /// Sends one command and waits for its end, without interest in other responses.
    pub async fn ask(&mut self, command: Command, wait: Duration) -> Result<Outcome> {
        let mut outcomes = self.run(&[command], wait, &mut |_, _| {}).await?;
        outcomes
            .pop()
            .ok_or_else(|| Error::internal("A command has no outcome"))
    }

    /// Queues a command whose responses the caller reads with [`next`](Self::next), up to
    /// `Done` with the number returned here. It goes out with the next read.
    pub async fn send(&mut self, command: &Command) -> Result<u32> {
        let mut segments = self.segments(command);
        if segments.len() > 1 && !self.pending.is_empty() {
            if self
                .pending
                .iter()
                .any(|p| matches!(p.kind, Kind::Command | Kind::Open(..)))
            {
                return Err(Error::internal("This command cannot be pipelined"));
            }
            // The server's request to go on does not say with which command.
            self.settle().await?;
            segments = self.segments(command);
        }
        let tag = self.begin(command);
        for (i, segment) in segments.iter().enumerate() {
            if i > 0 {
                self.told_to_go_on(tag).await?;
            }
            self.conn.queue(segment);
        }
        Ok(tag)
    }

    /// Waits until the server wants the next part of this command.
    async fn told_to_go_on(&mut self, tag: u32) -> Result<()> {
        loop {
            match self.next(SHORT).await?.1 {
                Response::Continue(_) => return Ok(()),
                Response::Done(t, answer) if t == tag => {
                    return Err(refused(&answer, During::Command).error);
                }
                _ => {}
            }
        }
    }

    fn segments(&self, command: &Command) -> Vec<Vec<u8>> {
        command.segments(self.next_tag, |size| self.caps.literal_at_once(size))
    }

    fn begin(&mut self, command: &Command) -> u32 {
        tracing::trace!(tag = self.next_tag, command = %command.name(), "sending");
        let kind = match &command.opens {
            Some((id, read_only)) => Kind::Open(id.clone(), *read_only),
            None => Kind::Command,
        };
        self.push(kind, command.names.clone())
    }

    fn push(&mut self, kind: Kind, names: Vec<String>) -> u32 {
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        if self.pending.is_empty() {
            self.asked = Some(Instant::now());
        }
        self.pending.push_back(Pending {
            tag,
            kind,
            names,
            started: false,
        });
        self.start_next();
        tag
    }

    /// Queues a command of our own.
    fn aside(&mut self, kind: Kind, text: &str) {
        let command = Command::new(text);
        for segment in self.segments(&command) {
            self.conn.queue(&segment);
        }
        self.push(kind, Vec::new());
    }

    /// Before new work begins. If there is doubt about the connection, something has to come back
    /// within seconds, whatever the first command is.
    pub fn resume(&mut self, doubt: bool) {
        self.heard = false;
        self.set_literal_limit(None);
        if doubt {
            self.probing = true;
            self.aside(Kind::Aside, "NOOP");
        }
    }

    /// Whether an answer is still to come.
    pub fn is_busy(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Waits for the end of everything that has been sent, without interest in it.
    pub async fn settle(&mut self) -> Result<()> {
        while !self.pending.is_empty() {
            self.receive(SHORT).await?;
        }
        Ok(())
    }

    /// Sends bytes that belong to no command, such as the end of `IDLE`.
    pub fn queue_raw(&mut self, bytes: &[u8]) {
        self.conn.queue(bytes);
    }

    /// Stops using an extension that the server announces, but does not know after all. Later
    /// connections will not try it again.
    pub fn give_up(&mut self, extension: &'static str) {
        tracing::debug!(extension, "announced, but refused");
        self.memory.give_up(extension);
        self.caps.remove(extension);
    }

    /// Says goodbye.
    pub async fn close(mut self) {
        if self.is_clean() {
            self.aside(Kind::Aside, "LOGOUT");
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                while self.next(PROBE).await.is_ok() {}
            })
            .await;
        }
        self.conn.shutdown().await;
    }

    // --- Responses ---

    /// The next response that is of interest to somebody, and the number of the command the server
    /// was working on. When the last command ends that the session has sent for itself, that is
    /// `Other`.
    ///
    /// Can be dropped at any time, and called again.
    pub async fn next(&mut self, wait: Duration) -> Result<(u32, Response<'_>)> {
        loop {
            let during = self.pending.front().map_or(0, |p| p.tag);
            let busy = self.is_busy();
            if self.receive(wait).await? {
                return Ok((during, response(&self.reader, &self.names)));
            }
            if busy && !self.is_busy() {
                // Nothing is on its way any more, so nobody should go on waiting.
                return Ok((during, Response::Other));
            }
        }
    }

    /// Reads one response. `false` if it was only for the session itself.
    async fn receive(&mut self, wait: Duration) -> Result<bool> {
        self.before_reading().await?;
        let wait = if self.probing { wait.min(PROBE) } else { wait };
        match self.reader.next(&mut self.conn, wait).await {
            Ok(()) => self.after_reading(),
            Err(e) => Err(self.fail(e)),
        }
    }

    /// Like [`next`](Self::next), but the content of a body section goes to `out`, and its size is
    /// returned. The connection is lost when this is dropped.
    pub async fn next_into(
        &mut self,
        wait: Duration,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<(Option<u64>, Response<'_>)> {
        loop {
            let busy = self.is_busy();
            self.before_reading().await?;
            let size = match self.reader.next_into(&mut self.conn, wait, out).await {
                Ok(size) => size,
                Err(e) => return Err(self.fail(e)),
            };
            if size.is_some() {
                // Moving much data takes the time it takes.
                self.since = Instant::now();
            }
            if self.after_reading()? {
                return Ok((size, response(&self.reader, &self.names)));
            }
            if busy && !self.is_busy() {
                return Ok((size, Response::Other));
            }
        }
    }

    /// The largest literal that is collected. For content that is not streamed.
    pub fn set_literal_limit(&mut self, limit: Option<usize>) {
        self.reader.literal = limit.unwrap_or(reader::LITERAL);
    }

    async fn before_reading(&mut self) -> Result<()> {
        if self.broken {
            return Err(Error::network("The connection to the server was given up"));
        }
        if !self.pending.is_empty() && self.since.elapsed() > LONGEST {
            return Err(self.fail(Error::timeout("The server did not finish in time")));
        }
        match self.conn.flush().await {
            Ok(()) => Ok(()),
            Err(e) => Err(self.last_words(e).await),
        }
    }

    fn after_reading(&mut self) -> Result<bool> {
        self.probing = false;
        if let Some(took) = self.asked.take().map(|t| t.elapsed()) {
            self.round_trip = Some(self.round_trip.map_or(took, |t| t.min(took)));
        }
        let noted = self.note();
        // To hear that the server has hung up is no sign of life. It may have been there for hours.
        self.heard |= self.farewell.is_none();
        self.broken |= noted.is_err();
        noted
    }

    /// The connection failed.
    fn fail(&mut self, e: Error) -> Error {
        self.broken = true;
        match e.kind {
            ErrorKind::Network | ErrorKind::Timeout => self.farewell.take().unwrap_or(e),
            _ => e,
        }
    }

    /// The server does not listen any more. It may have said why.
    async fn last_words(&mut self, e: Error) -> Error {
        self.broken = true;
        for _ in 0..100 {
            if self.farewell.is_some()
                || self
                    .reader
                    .next(&mut self.conn, Duration::from_secs(1))
                    .await
                    .is_err()
            {
                break;
            }
            if let Err(e) = self.note() {
                return e;
            }
        }
        self.fail(e)
    }

    /// Takes note of what a response means for the connection. `false` if nobody else needs it.
    fn note(&mut self) -> Result<bool> {
        let response = Response::parse(self.reader.frame());
        match response {
            Response::Done(tag, mut answer) => {
                let Some(at) = self.pending.iter().position(|p| p.tag == tag) else {
                    return Ok(false);
                };
                let ended = self.pending.remove(at);
                if answer.status != Status::Ok {
                    self.names.truncate(1);
                    self.names
                        .extend(ended.iter().flat_map(|p| &p.names).cloned());
                    answer.sent = &self.names;
                }
                if answer.code.is("CAPABILITY") {
                    self.caps = self.memory.usable(Caps::parse(answer.code.args));
                    self.caps_fresh = true;
                }
                let ok = answer.status == Status::Ok;
                let wanted = match ended.map(|p| p.kind) {
                    Some(Kind::Command) => true,
                    Some(Kind::Open(_, read_only)) => {
                        match &mut self.selected {
                            Some(s) if ok => {
                                s.ready = true;
                                s.read_only = read_only || answer.code.is("READ-ONLY");
                            }
                            // Nothing is open after a failure (RFC 3501, 6.3.1).
                            _ => self.selected = None,
                        }
                        true
                    }
                    Some(Kind::Login(sasl)) => {
                        if !ok {
                            return Err(login::rejection(Some(&sasl), &answer));
                        }
                        sasl.finish(None)?;
                        self.unconfirmed = false;
                        false
                    }
                    Some(Kind::Enable) => {
                        if !ok {
                            self.memory.give_up("QRESYNC");
                            self.caps.remove("QRESYNC");
                        }
                        false
                    }
                    Some(Kind::Aside) | None => false,
                };
                self.start_next();
                return Ok(wanted);
            }
            Response::Continue(proof) => {
                if let Some(Pending {
                    kind: Kind::Login(sasl),
                    ..
                }) = self.pending.front_mut()
                {
                    // The empty answer has been sent already.
                    sasl.respond(proof)?;
                    return Ok(false);
                }
            }
            Response::Capability(words) => {
                self.caps = self.memory.usable(Caps::parse(words));
                self.caps_fresh = true;
            }
            Response::Status(mut answer) => {
                if answer.status == Status::Bye {
                    self.names.truncate(1);
                    self.names
                        .extend(self.selected.iter().map(|s| s.id.clone()));
                    let current = self.pending.front();
                    self.names
                        .extend(current.iter().flat_map(|p| &p.names).cloned());
                    answer.sent = &self.names;
                    let during = if self.caps_fresh {
                        During::Command
                    } else {
                        During::Login
                    };
                    self.farewell = Some(refused(&answer, during).error);
                } else if answer.code.is("CAPABILITY") {
                    self.caps = self.memory.usable(Caps::parse(answer.code.args));
                    self.caps_fresh = true;
                }
                if let Some(s) = &mut self.selected {
                    s.note(&response);
                }
            }
            _ => {
                if let Some(s) = &mut self.selected {
                    s.note(&response);
                }
            }
        }
        Ok(true)
    }

    /// The server works on its commands in order, so from now on it talks about the next one.
    fn start_next(&mut self) {
        if let Some(p) = self.pending.front_mut()
            && !p.started
        {
            p.started = true;
            self.since = Instant::now();
            if let Kind::Open(id, read_only) = &p.kind {
                self.selected = Some(Selected::new(id.clone(), *read_only));
            }
        }
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("pending", &self.pending.len())
            .field("broken", &self.broken)
            .finish_non_exhaustive()
    }
}

struct Batch {
    first: u32,
    outcomes: Vec<Option<Outcome>>,
}

impl Batch {
    fn slot(&self, tag: u32) -> Option<usize> {
        usize::try_from(tag.checked_sub(self.first)?).ok()
    }
}
