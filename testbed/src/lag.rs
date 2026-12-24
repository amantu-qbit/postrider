//! A TCP proxy that makes a connection slow, narrow or broken.
//!
//! ```no_run
//! use pr_testbed::{Testbed, lag::{Fault, Lag, Side}};
//! use std::time::Duration;
//!
//! let Some(tb) = Testbed::get() else { return };
//! let lag = Lag::to((tb.host(), tb.full().imap_plain));
//! lag.set_rtt(Duration::from_millis(50));
//!
//! // … connect the client under test to 127.0.0.1, port lag.port(), and synchronise …
//! let before = lag.round_trips();
//! // … synchronise again …
//! assert!(lag.round_trips() - before <= 2);
//!
//! // The connection breaks when the server has received the message, but before the client hears
//! // that it was stored.
//! lag.inject(Fault::after_text(Side::Client, "\r\n\r\nHello\r\n"));
//! // … append a message, reconnect, check that it exists once …
//! assert_eq!(lag.fired(), 1);
//! ```
//!
//! It works with threads of its own, so an async test that blocks its runtime does not distort the
//! timing. Text can only be found in connections without TLS; use the `…_plain` ports for that.
//!
//! # What a round trip is
//!
//! [`Lag::round_trips`] is the length of the longest chain "the client sent something after it had
//! received something that the server sent after it had received something …". Requests that a
//! client sends without waiting for answers in between form one round trip, however many they are
//! and on however many connections. A client can therefore never be faster than `round_trips × RTT`,
//! and is about that fast if it does little else.
//!
//! Opening a TCP connection takes a round trip, too, and is counted. The operating system completes
//! the handshake with the proxy at once, so `connect()` returns early; the time it would have taken
//! is added before the first answer.
//!
//! The proxy cannot see why a client sent something late. If an answer arrives before a client has
//! sent all it could send without it, the count is higher than it should be. So set a delay for
//! exact numbers, 50 ms or more if the machine may be busy, and assert on round trips and not on
//! time: other programs that need the processor make everything take longer, never shorter.

use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// One end of a connection, seen from the proxy. Bytes belong to the side that sent them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    /// The program that connected to the proxy.
    Client,
    /// The program the proxy connects to.
    Server,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Self::Client => Self::Server,
            Self::Server => Self::Client,
        }
    }
}

/// What happens when a fault is reached. Data that was sent but had not arrived yet is lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Cut,
    Reset,
    Stall,
}

/// A point in the conversation at which the connection fails.
///
/// Everything up to that point is passed on, and nothing after it. Positions are counted, and texts
/// searched, separately on each connection and from the moment the fault is injected. A fault
/// happens once, on the connection that reaches it first, unless it is made [`Fault::repeated`].
#[derive(Debug, Clone)]
pub struct Fault {
    side: Side,
    /// Empty if counting starts at once.
    text: Vec<u8>,
    /// For the search: how much of the text still matches if the next byte does not.
    fallback: Vec<usize>,
    occurrence: u32,
    bytes: u64,
    action: Action,
    repeated: bool,
}

impl Fault {
    /// When this side has sent `bytes` bytes and the other has received them. With 0, the first
    /// byte does not arrive any more.
    pub fn after_bytes(side: Side, bytes: u64) -> Self {
        let (text, fallback) = (Vec::new(), Vec::new());
        Self {
            side,
            text,
            fallback,
            occurrence: 1,
            bytes,
            action: Action::Cut,
            repeated: false,
        }
    }

    /// When this side has sent `text` and the other has received it.
    pub fn after_text(side: Side, text: impl AsRef<[u8]>) -> Self {
        let text = text.as_ref().to_vec();
        assert!(!text.is_empty(), "nothing to search for");
        // Knuth, Morris and Pratt: finds the text wherever the packet boundaries are.
        let mut fallback = vec![0; text.len()];
        let mut matched = 0;
        for i in 1..text.len() {
            while matched > 0 && text[i] != text[matched] {
                matched = fallback[matched - 1];
            }
            if text[i] == text[matched] {
                matched += 1;
            }
            fallback[i] = matched;
        }
        Self {
            text,
            fallback,
            ..Self::after_bytes(side, 0)
        }
    }

    /// Wait for the `n`th occurrence of the text instead of the first.
    pub fn occurrence(self, n: u32) -> Self {
        assert!(n > 0, "occurrences are counted from 1");
        Self {
            occurrence: n,
            ..self
        }
    }

    /// Let this many bytes pass after the text.
    pub fn then_bytes(self, bytes: u64) -> Self {
        Self { bytes, ..self }
    }

    /// Break the connection with RST instead of closing it in an orderly way.
    pub fn reset(self) -> Self {
        Self {
            action: Action::Reset,
            ..self
        }
    }

    /// Do not close the connection, but let nothing through in either direction until
    /// [`Lag::resume`]. This is what a network looks like that went away without a word.
    pub fn stall(self) -> Self {
        Self {
            action: Action::Stall,
            ..self
        }
    }

    /// Happen on every connection that gets there, not only on the first.
    pub fn repeated(self) -> Self {
        Self {
            repeated: true,
            ..self
        }
    }
}

/// How far one connection has come towards one fault.
#[derive(Debug, Clone, Copy, Default)]
struct Progress {
    matched: usize,
    occurrences: u32,
    found: bool,
    bytes: u64,
    done: bool,
}

impl Progress {
    /// Looks at the next data and returns how much of it passes before the fault happens, if it
    /// happens within it.
    fn advance(&mut self, fault: &Fault, data: &[u8]) -> Option<usize> {
        if self.done {
            return None;
        }
        let mut at = 0;
        if !fault.text.is_empty() {
            while !self.found && at < data.len() {
                while self.matched > 0 && data[at] != fault.text[self.matched] {
                    self.matched = fault.fallback[self.matched - 1];
                }
                if data[at] == fault.text[self.matched] {
                    self.matched += 1;
                }
                at += 1;
                if self.matched == fault.text.len() {
                    self.matched = fault.fallback[self.matched - 1];
                    self.occurrences += 1;
                    self.found = self.occurrences == fault.occurrence;
                }
            }
            if !self.found {
                return None;
            }
        }
        let rest = (data.len() - at) as u64;
        let left = fault.bytes - self.bytes;
        if left <= rest {
            return Some(at + left as usize);
        }
        self.bytes += rest;
        None
    }
}

enum Item {
    Data {
        bytes: Vec<u8>,
        /// Round trips behind this data.
        depth: u64,
    },
    /// The sender has nothing more to say.
    End,
    /// The sender broke the connection.
    Broken,
}

/// Bytes on their way from one side to the other.
struct Lane {
    /// Each item with the time it arrives.
    queue: VecDeque<(Instant, Item)>,
    bytes: usize,
    ended: bool,
    /// By the id of the fault.
    progress: BTreeMap<u64, Progress>,
}

/// What the threads of a connection work with besides the shared state.
struct Wires {
    client: TcpStream,
    /// Opened later than the client's.
    server: OnceLock<TcpStream>,
    /// Indexed by the side that sends: there is something to deliver, there is room for more.
    ready: [Condvar; 2],
    room: [Condvar; 2],
}

impl Wires {
    fn wake(&self) {
        self.ready
            .iter()
            .chain(&self.room)
            .for_each(Condvar::notify_all);
    }
}

struct Connection {
    wires: Arc<Wires>,
    /// Indexed by the side that sends.
    lanes: [Lane; 2],
    /// Round trips behind the TCP handshake, including that one.
    depth: u64,
    /// The client has received something. What it sends before travels one round trip longer,
    /// because in reality it could only send it after the handshake.
    answered: bool,
    stalled: bool,
}

/// One lock for everything, held for microseconds at a time.
struct State {
    rtt: Duration,
    /// Bytes per second, indexed by the side that sends.
    rate: [Option<u64>; 2],
    /// When the last byte sent so far has passed the narrow part of the link.
    link_free: [Instant; 2],
    /// Round trips behind the data that has arrived at the client and at the server.
    depth_at: [u64; 2],
    /// Bytes delivered, indexed by the side that sent them.
    delivered: [u64; 2],
    /// Those that are open. Threads end when their connection is not here any more.
    connections: BTreeMap<u64, Connection>,
    opened: usize,
    faults: BTreeMap<u64, Fault>,
    fired: usize,
    next_id: u64,
    stalled: bool,
    online: bool,
    listening: bool,
    stopping: bool,
}

struct Shared {
    target: Vec<SocketAddr>,
    address: SocketAddr,
    state: Mutex<State>,
    /// `online`, `listening` or `stopping` has changed.
    switched: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A thread that panicked cannot have left anything half done that matters here.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Closes a connection. Its threads notice and end.
    fn close(&mut self, id: u64, action: Action) {
        let Some(connection) = self.connections.remove(&id) else {
            return;
        };
        let wires = &connection.wires;
        if action == Action::Reset {
            // Closing a socket like this sends RST. Until it happens, with the end of the last
            // thread, only reading may be shut down: anything else would send FIN first.
            for socket in std::iter::once(&wires.client).chain(wires.server.get()) {
                let _ = socket2::SockRef::from(socket).set_linger(Some(Duration::ZERO));
                let _ = socket.shutdown(Shutdown::Read);
            }
        } else {
            let _ = wires.client.shutdown(Shutdown::Both);
            // The server is still allowed to read everything it was sent and to answer, see
            // `drain`. A closed socket would answer with RST, and that can overtake the data.
            if let Some(server) = wires.server.get() {
                let _ = server.shutdown(Shutdown::Write);
            }
        }
        wires.wake();
    }

    fn close_all(&mut self) {
        let ids: Vec<u64> = self.connections.keys().copied().collect();
        ids.into_iter().for_each(|id| self.close(id, Action::Cut));
    }

    /// Most data on its way in one direction of a connection. Whoever sends more has to wait, as
    /// with a real network.
    fn window(&self, from: Side) -> usize {
        match self.rate[from as usize] {
            None => 16 * 1024 * 1024,
            // What fits into the link, and a tenth of a second in the buffers of routers.
            Some(rate) => (rate as f64 * (self.rtt.as_secs_f64() + 0.1)) as usize + CHUNK,
        }
    }

    /// Puts data that has just been read on its way.
    fn send(&mut self, id: u64, from: Side, data: &[u8]) {
        let now = Instant::now();
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let mut delay = self.rtt / 2;
        let depth = match from {
            Side::Client => {
                if !connection.answered {
                    delay += self.rtt;
                }
                1 + self.depth_at[Side::Client as usize].max(connection.depth)
            }
            Side::Server => self.depth_at[Side::Server as usize],
        };
        let rate = self.rate[from as usize];
        // On a narrow link data trickles in. Pieces are 5 ms long, but at least one packet.
        let piece = rate.map_or(CHUNK, |r| (r / 200).clamp(1460, CHUNK as u64) as usize);
        let lane = &mut connection.lanes[from as usize];
        for bytes in data.chunks(piece) {
            let mut passed = now;
            if let Some(rate) = rate {
                let free = &mut self.link_free[from as usize];
                *free = now.max(*free) + Duration::from_secs_f64(bytes.len() as f64 / rate as f64);
                passed = *free;
            }
            lane.push(
                passed + delay,
                Item::Data {
                    bytes: bytes.to_vec(),
                    depth,
                },
            );
        }
        connection.wires.ready[from as usize].notify_all();
    }

    /// Announces the end of what one side sends.
    fn finish(&mut self, id: u64, from: Side, how: Item) {
        let delay = self.rtt / 2;
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.lanes[from as usize].push(Instant::now() + delay, how);
            connection.wires.ready[from as usize].notify_all();
        }
    }

    /// Finds the first fault within data that is about to be delivered, and how much of the data
    /// is delivered before it.
    fn find_fault(&mut self, id: u64, from: Side, data: &[u8]) -> (usize, Option<Action>) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return (0, None);
        };
        let progress = &mut connection.lanes[from as usize].progress;
        let faults = || self.faults.iter().filter(|(_, fault)| fault.side == from);
        let mut first: Option<(usize, u64)> = None;
        for (&fault_id, fault) in faults() {
            let mut p = progress.get(&fault_id).copied().unwrap_or_default();
            if let Some(at) = p.advance(fault, data)
                && first.is_none_or(|(other, _)| at < other)
            {
                first = Some((at, fault_id));
            }
        }
        let passed = first.map_or(data.len(), |(at, _)| at);
        for (&fault_id, fault) in faults() {
            progress
                .entry(fault_id)
                .or_default()
                .advance(fault, &data[..passed]);
        }
        let Some((_, fault_id)) = first else {
            return (passed, None);
        };
        self.fired += 1;
        progress.entry(fault_id).or_default().done = true;
        let action = self.faults.get(&fault_id).map(|fault| fault.action);
        self.faults
            .retain(|&other, fault| other != fault_id || fault.repeated);
        (passed, action)
    }
}

impl Lane {
    fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            bytes: 0,
            ended: false,
            progress: BTreeMap::new(),
        }
    }
    fn push(&mut self, due: Instant, item: Item) {
        // A shorter delay than before must not make data overtake what was sent earlier.
        let due = self.queue.back().map_or(due, |(last, _)| due.max(*last));
        if let Item::Data { bytes, .. } = &item {
            self.bytes += bytes.len();
        }
        self.queue.push_back((due, item));
    }
}

const CHUNK: usize = 64 * 1024;
/// How long blocked reads and writes take to notice that the connection was closed meanwhile.
const TICK: Duration = Duration::from_millis(200);

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .name(format!("lag {name}"))
        .spawn(f)
        .expect("a new thread");
}

fn accept(shared: &Arc<Shared>, listener: TcpListener) {
    let mut listener = Some(listener);
    loop {
        // A connection from outside, or from `wake_acceptor` because something has changed.
        let accepted = match &listener {
            Some(listener) => listener.accept().map(|(client, _)| client),
            None => match TcpListener::bind(shared.address) {
                Ok(new) => {
                    listener = Some(new);
                    shared.lock().listening = true;
                    shared.switched.notify_all();
                    continue;
                }
                Err(e) => Err(e),
            },
        };
        let mut state = shared.lock();
        if state.stopping {
            return;
        }
        if !state.online {
            drop(accepted);
            listener = None;
            state.listening = false;
            shared.switched.notify_all();
            while !state.online && !state.stopping {
                state = shared
                    .switched
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if state.stopping {
                return;
            }
            continue;
        }
        let Ok(client) = accepted else {
            // Out of file descriptors, or somebody took the port while we were offline.
            drop(state);
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        let start = Instant::now();
        let _ = client.set_nodelay(true);
        let _ = client.set_write_timeout(Some(TICK));
        if cfg!(windows) {
            // There, shutting down a socket for reading does not wake whoever reads from it.
            let _ = client.set_read_timeout(Some(Duration::from_millis(10)));
        }
        let wires = Arc::new(Wires {
            client,
            server: OnceLock::new(),
            ready: [Condvar::new(), Condvar::new()],
            room: [Condvar::new(), Condvar::new()],
        });
        let id = state.new_id();
        state.opened += 1;
        let depth = state.depth_at[Side::Client as usize] + 1;
        let lanes = [Lane::new(), Lane::new()];
        let connection = Connection {
            wires: wires.clone(),
            lanes,
            depth,
            answered: false,
            stalled: false,
        };
        state.connections.insert(id, connection);
        drop(state);
        spawn("from client", {
            let (shared, wires) = (shared.clone(), wires.clone());
            move || read(&shared, &wires, id, Side::Client)
        });
        spawn("to client", {
            let (shared, wires) = (shared.clone(), wires.clone());
            move || deliver(&shared, &wires, id, Side::Server)
        });
        spawn("to server", {
            let shared = shared.clone();
            move || {
                if connect(&shared, &wires, id, start) {
                    spawn("from server", {
                        let (shared, wires) = (shared.clone(), wires.clone());
                        move || read(&shared, &wires, id, Side::Server)
                    });
                    deliver(&shared, &wires, id, Side::Client);
                }
            }
        });
    }
}

/// Opens the connection to the server when the last packet of the client's handshake would have
/// arrived there.
fn connect(shared: &Shared, wires: &Wires, id: u64, start: Instant) -> bool {
    let mut state = shared.lock();
    loop {
        if !state.connections.contains_key(&id) {
            return false;
        }
        let left = (start + state.rtt * 3 / 2).saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let ready = &wires.ready[Side::Client as usize];
        state = ready
            .wait_timeout(state, left)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
    drop(state);
    let server = TcpStream::connect(shared.target.as_slice()).and_then(|server| {
        server.set_nodelay(true)?;
        server.set_read_timeout(Some(TICK))?;
        server.set_write_timeout(Some(TICK))?;
        Ok(server)
    });
    let mut state = shared.lock();
    let Ok(server) = server else {
        state.close(id, Action::Cut);
        return false;
    };
    let _ = wires.server.set(server);
    let Some(connection) = state.connections.get(&id) else {
        return false;
    };
    let depth = connection.depth + 1;
    let at_server = &mut state.depth_at[Side::Server as usize];
    *at_server = depth.max(*at_server);
    true
}

/// Reads what one side sends and puts it on its way, until the end of the connection.
fn read(shared: &Shared, wires: &Wires, id: u64, from: Side) {
    let mut source = match from {
        Side::Client => &wires.client,
        Side::Server => wires
            .server
            .get()
            .expect("the connection was opened before"),
    };
    let mut buffer = vec![0; CHUNK];
    loop {
        let result = source.read(&mut buffer);
        let mut state = shared.lock();
        if !state.connections.contains_key(&id) {
            drop(state);
            if from == Side::Server {
                drain(source, result, &mut buffer);
            }
            return;
        }
        match result {
            Ok(0) => return state.finish(id, from, Item::End),
            Ok(n) => state.send(id, from, &buffer[..n]),
            Err(e) if is_timeout(&e) => {}
            Err(_) => return state.finish(id, from, Item::Broken),
        }
        while state
            .connections
            .get(&id)
            .is_some_and(|c| c.lanes[from as usize].bytes >= state.window(from))
        {
            state = wires.room[from as usize]
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// After a cut, lets the server finish what it is doing with what it has received.
fn drain(mut server: &TcpStream, mut result: std::io::Result<usize>, buffer: &mut [u8]) {
    let start = Instant::now();
    loop {
        match result {
            Ok(0) => return,
            Err(e) if !is_timeout(&e) => return,
            _ if start.elapsed() > Duration::from_secs(5) => return,
            _ => result = server.read(buffer),
        }
    }
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// Hands over what one side has sent to the other when it is due.
fn deliver(shared: &Shared, wires: &Wires, id: u64, from: Side) {
    let target = match from {
        Side::Client => wires
            .server
            .get()
            .expect("the connection was opened before"),
        Side::Server => &wires.client,
    };
    // Set when the receiver has closed its socket. The other direction goes on: what the receiver
    // said before still has to arrive.
    let mut deaf = false;
    let ready = &wires.ready[from as usize];
    let mut state = shared.lock();
    loop {
        let stalled = state.stalled;
        let Some(connection) = state.connections.get_mut(&id) else {
            return;
        };
        let lane = &mut connection.lanes[from as usize];
        let due = lane.queue.front().map(|(due, _)| *due);
        let Some(due) = due.filter(|_| !stalled && !connection.stalled) else {
            state = ready.wait(state).unwrap_or_else(PoisonError::into_inner);
            continue;
        };
        let left = due.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            state = ready
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            continue;
        }
        let Some((_, item)) = lane.queue.pop_front() else {
            continue;
        };
        match item {
            Item::Data { mut bytes, depth } => {
                lane.bytes -= bytes.len();
                wires.room[from as usize].notify_all();
                let (passed, action) = state.find_fault(id, from, &bytes);
                let rest = bytes.split_off(passed);
                if passed > 0 {
                    // Noted before the receiver can react.
                    let to = from.other() as usize;
                    state.depth_at[to] = state.depth_at[to].max(depth);
                    state.delivered[from as usize] += passed as u64;
                    if from == Side::Server
                        && let Some(connection) = state.connections.get_mut(&id)
                    {
                        connection.answered = true;
                    }
                    drop(state);
                    deaf = deaf || !write(shared, target, id, &bytes);
                    state = shared.lock();
                }
                match action {
                    None => {}
                    Some(Action::Stall) => {
                        let Some(connection) = state.connections.get_mut(&id) else {
                            return;
                        };
                        connection.stalled = true;
                        let lane = &mut connection.lanes[from as usize];
                        lane.bytes += rest.len();
                        if !rest.is_empty() {
                            lane.queue
                                .push_front((due, Item::Data { bytes: rest, depth }));
                        }
                    }
                    Some(action) => return state.close(id, action),
                }
            }
            Item::End => {
                lane.ended = true;
                if connection.lanes.iter().all(|lane| lane.ended) {
                    state.connections.remove(&id);
                }
                let _ = target.shutdown(Shutdown::Write);
                return;
            }
            Item::Broken => return state.close(id, Action::Reset),
        }
    }
}

/// Returns false if the receiver does not listen any more.
fn write(shared: &Shared, mut target: &TcpStream, id: u64, mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        match target.write(bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(e) if is_timeout(&e) => {
                if !shared.lock().connections.contains_key(&id) {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    true
}

/// A running proxy. When it is dropped, it stops and all its connections break.
pub struct Lag {
    shared: Arc<Shared>,
    acceptor: Option<std::thread::JoinHandle<()>>,
}

impl Lag {
    /// Start a proxy for connections to `target`. It listens on a free port of 127.0.0.1 and does
    /// nothing but forward until told otherwise.
    pub fn to(target: impl ToSocketAddrs) -> Self {
        Self::listen((Ipv4Addr::LOCALHOST, 0), target).expect("a free port on 127.0.0.1")
    }

    /// Like [`Lag::to`], at an address of your choice.
    pub fn listen(
        address: impl ToSocketAddrs,
        target: impl ToSocketAddrs,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        let now = Instant::now();
        let shared = Arc::new(Shared {
            target: target.to_socket_addrs()?.collect(),
            address: listener.local_addr()?,
            state: Mutex::new(State {
                rtt: Duration::ZERO,
                rate: [None; 2],
                link_free: [now; 2],
                depth_at: [0; 2],
                delivered: [0; 2],
                connections: BTreeMap::new(),
                opened: 0,
                faults: BTreeMap::new(),
                fired: 0,
                next_id: 0,
                stalled: false,
                online: true,
                listening: true,
                stopping: false,
            }),
            switched: Condvar::new(),
        });
        let acceptor = std::thread::Builder::new().name("lag".into()).spawn({
            let shared = shared.clone();
            move || accept(&shared, listener)
        })?;
        Ok(Self {
            shared,
            acceptor: Some(acceptor),
        })
    }

    /// The port to connect to instead of the server's.
    pub fn port(&self) -> u16 {
        self.shared.address.port()
    }

    /// The address to connect to instead of the server's.
    pub fn address(&self) -> SocketAddr {
        self.shared.address
    }

    /// The time from sending something to receiving the answer of a server that needs no time.
    /// Applies to everything sent from now on.
    pub fn set_rtt(&self, rtt: Duration) {
        self.shared.lock().rtt = rtt;
    }

    /// Limit how many bytes per second the client and the server can send. All connections share
    /// the limit.
    pub fn set_bandwidth(&self, client: Option<u64>, server: Option<u64>) {
        assert!(
            client != Some(0) && server != Some(0),
            "use `stall` to stop everything"
        );
        self.shared.lock().rate = [client, server];
    }

    /// Round trips so far, see the [module documentation](self). Compare the values before and
    /// after an operation to know how many it took.
    pub fn round_trips(&self) -> u64 {
        self.shared.lock().depth_at[Side::Client as usize]
    }

    /// Connections accepted so far, whether or not they are still open.
    pub fn connections(&self) -> usize {
        self.shared.lock().opened
    }

    /// Connections that exist now.
    pub fn open_connections(&self) -> usize {
        self.shared.lock().connections.len()
    }

    /// Bytes sent by this side that have reached the other.
    pub fn bytes(&self, side: Side) -> u64 {
        self.shared.lock().delivered[side as usize]
    }

    /// Prepare a fault.
    pub fn inject(&self, fault: Fault) {
        let mut state = self.shared.lock();
        let id = state.new_id();
        state.faults.insert(id, fault);
    }

    /// Forget all faults that have not happened yet.
    pub fn clear_faults(&self) {
        self.shared.lock().faults.clear();
    }

    /// How many faults have happened. A test about a fault should check that there was one.
    pub fn fired(&self) -> usize {
        self.shared.lock().fired
    }

    /// Close all connections now. New ones are accepted.
    pub fn cut(&self) {
        self.shared.lock().close_all();
    }

    /// Hold back everything, on all connections and on new ones, until [`Lag::resume`].
    pub fn stall(&self) {
        self.shared.lock().stalled = true;
    }

    /// Undo [`Lag::stall`] and [`Fault::stall`]. What was held back is delivered.
    pub fn resume(&self) {
        let mut state = self.shared.lock();
        state.stalled = false;
        for connection in state.connections.values_mut() {
            connection.stalled = false;
            connection.wires.wake();
        }
    }

    /// With `false`, close all connections and refuse new ones, like a server that is not running.
    /// With `true`, accept them again. Has taken effect when it returns.
    pub fn set_online(&self, online: bool) {
        let mut state = self.shared.lock();
        state.online = online;
        self.shared.switched.notify_all();
        if !online {
            state.close_all();
            drop(state);
            self.wake_acceptor();
            state = self.shared.lock();
        }
        while state.listening != online && state.online == online {
            state = self
                .shared
                .switched
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// `accept` can only be interrupted by a connection.
    fn wake_acceptor(&self) {
        let _ = TcpStream::connect(self.shared.address);
    }
}

impl std::fmt::Debug for Lag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lag")
            .field("address", &self.shared.address)
            .field("target", &self.shared.target)
            .finish_non_exhaustive()
    }
}

impl Drop for Lag {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.stopping = true;
        state.close_all();
        drop(state);
        self.shared.switched.notify_all();
        self.wake_acceptor();
        if let Some(acceptor) = self.acceptor.take() {
            let _ = acceptor.join();
        }
    }
}
