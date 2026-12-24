//! The proxy has to be exact, because other tests draw conclusions from it.

use pr_testbed::lag::{Fault, Lag, Side};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Starts a server that runs `f` in a thread for every connection.
fn serve<T: Send + 'static>(
    f: impl Fn(TcpStream) -> T + Clone + Send + 'static,
) -> (SocketAddr, Receiver<T>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let (f, sender, stream) = (f.clone(), sender.clone(), stream.unwrap());
            // Or else the kernel holds back small answers, and that would be measured, too.
            stream.set_nodelay(true).unwrap();
            thread::spawn(move || sender.send(f(stream)));
        }
    });
    (address, receiver)
}

/// Answers every line with the same line in upper case.
fn shout(stream: TcpStream) {
    let mut writer = stream.try_clone().unwrap();
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        if writer
            .write_all(format!("{}\n", line.to_uppercase()).as_bytes())
            .is_err()
        {
            return;
        }
    }
}

/// Reads to the end. Returns what came and how it ended.
fn read_all(mut stream: &TcpStream) -> (Vec<u8>, Option<ErrorKind>) {
    let mut all = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return (all, None),
            Ok(n) => all.extend_from_slice(&buffer[..n]),
            Err(e) => return (all, Some(e.kind())),
        }
    }
}

struct Client(BufReader<TcpStream>);

impl Client {
    fn new(lag: &Lag) -> Self {
        let stream = TcpStream::connect(lag.address()).unwrap();
        stream.set_nodelay(true).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        Self(BufReader::new(stream))
    }
    fn send(&mut self, text: &str) {
        self.0.get_mut().write_all(text.as_bytes()).unwrap();
    }
    fn line(&mut self) -> String {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        line
    }
}

/// Checks that `f` costs exactly this many round trips and this much time.
///
/// Less is an error at once. More is not, because other programs may need the processor just then.
/// It is repeated until it was exact once, and that never happens if the proxy itself is slow or
/// counts wrongly.
fn costs(lag: &Lag, round_trips: u64, time: Duration, mut f: impl FnMut()) {
    exact_once(round_trips, time, || {
        let before = lag.round_trips();
        f();
        lag.round_trips() - before
    });
}

/// The same for the time alone.
fn takes(time: Duration, mut f: impl FnMut()) {
    exact_once(0, time, || {
        f();
        0
    });
}

fn exact_once(round_trips: u64, time: Duration, mut f: impl FnMut() -> u64) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        let start = Instant::now();
        let cost = (f(), start.elapsed());
        assert!(
            cost.0 >= round_trips && cost.1 >= time,
            "cost {cost:?}, which is less than {round_trips} round trips and {time:?}"
        );
        if cost.0 == round_trips && cost.1 < time + time / 20 + ms(3) {
            return;
        }
        seen.push(cost);
    }
    panic!("should cost {round_trips} round trips and {time:?}, but cost {seen:?}");
}

#[test]
fn every_answer_that_is_waited_for_costs_one_round_trip() {
    let lag = Lag::to(serve(shout).0);
    lag.set_rtt(ms(40));
    // The first one includes the handshake.
    costs(&lag, 2, ms(80), || {
        let mut client = Client::new(&lag);
        client.send("a\n");
        assert_eq!(client.line(), "A\n");
    });
    let mut client = Client::new(&lag);
    client.send("a\n");
    client.line();
    costs(&lag, 5, ms(200), || {
        for _ in 0..5 {
            client.send("b\n");
            assert_eq!(client.line(), "B\n");
        }
    });
}

#[test]
fn requests_sent_without_waiting_share_a_round_trip() {
    let lag = Lag::to(serve(shout).0);
    lag.set_rtt(ms(60));
    let mut client = Client::new(&lag);
    client.send("a\n");
    client.line();
    costs(&lag, 1, ms(60), || {
        (0..500).for_each(|i| client.send(&format!("request {i}\n")));
        (0..500).for_each(|i| assert_eq!(client.line(), format!("REQUEST {i}\n")));
    });
    // It is the answer that counts. This client is slow, and the server has the first request long
    // before the second is sent, but the client cannot know that.
    costs(&lag, 1, ms(100), || {
        client.send("a\n");
        thread::sleep(ms(40));
        client.send("b\n");
        assert_eq!((client.line(), client.line()), ("A\n".into(), "B\n".into()));
    });
    // Twelve requests, of which three are on their way at any time.
    costs(&lag, 4, ms(240), || {
        client.send("x\nx\nx\n");
        for _ in 0..9 {
            client.line();
            client.send("x\n");
        }
        (0..3).for_each(|_| drop(client.line()));
    });
}

#[test]
fn a_server_that_speaks_first_is_heard_after_two_round_trips() {
    let greet = |mut stream: TcpStream| {
        stream.write_all(b"hello\n").unwrap();
        shout(stream);
    };
    let lag = Lag::to(serve(greet).0);
    lag.set_rtt(ms(50));
    costs(&lag, 2, ms(100), || {
        assert_eq!(Client::new(&lag).line(), "hello\n");
    });
    // Not waiting for the greeting saves one.
    costs(&lag, 2, ms(100), || {
        let mut client = Client::new(&lag);
        client.send("a\n");
        assert_eq!(
            (client.line(), client.line()),
            ("hello\n".into(), "A\n".into())
        );
    });
}

#[test]
fn connections_side_by_side_count_once_and_one_after_the_other_add_up() {
    let lag = Lag::to(serve(shout).0);
    lag.set_rtt(ms(50));
    let ask = || {
        let mut client = Client::new(&lag);
        client.send("a\n");
        client.line();
    };
    costs(&lag, 2, ms(100), || {
        let before = lag.connections();
        thread::scope(|s| (0..5).for_each(|_| drop(s.spawn(ask))));
        assert_eq!(lag.connections() - before, 5);
    });
    costs(&lag, 6, ms(300), || (0..3).for_each(|_| ask()));
}

#[test]
fn data_the_server_sends_by_itself_is_no_round_trip() {
    let push = |stream: TcpStream| {
        let mut writer = stream.try_clone().unwrap();
        BufReader::new(stream).lines().next().unwrap().unwrap();
        for _ in 0..5 {
            writer.write_all(b"news\n").unwrap();
            thread::sleep(ms(5));
        }
    };
    let lag = Lag::to(serve(push).0);
    lag.set_rtt(ms(20));
    let mut client = Client::new(&lag);
    client.send("subscribe\n");
    (0..5).for_each(|_| assert_eq!(client.line(), "news\n"));
    assert_eq!(lag.round_trips(), 2);
}

#[test]
fn bandwidth_is_limited_for_all_connections_together() {
    let (address, received) = serve(|stream| read_all(&stream).0.len());
    let lag = Lag::to(address);
    lag.set_bandwidth(Some(2_000_000), None);
    let upload = |bytes: usize| {
        let mut stream = TcpStream::connect(lag.address()).unwrap();
        stream.write_all(&vec![7; bytes]).unwrap();
    };
    takes(ms(200), || {
        upload(400_000);
        assert_eq!(received.recv().unwrap(), 400_000);
    });
    takes(ms(200), || {
        thread::scope(|s| (0..4).for_each(|_| drop(s.spawn(|| upload(100_000)))));
        (0..4).for_each(|_| assert_eq!(received.recv().unwrap(), 100_000));
    });
    // The other direction is not affected.
    let (address, _received) = serve(|mut stream| stream.write_all(&[7; 4_000_000]));
    let lag = Lag::to(address);
    lag.set_bandwidth(Some(1000), None);
    let start = Instant::now();
    assert_eq!(
        read_all(&TcpStream::connect(lag.address()).unwrap())
            .0
            .len(),
        4_000_000
    );
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_cut_after_n_bytes_is_exact_in_both_directions() {
    let (address, received) = serve(|mut stream| {
        stream.write_all(b"greeting").unwrap();
        read_all(&stream)
    });
    let sent = b"0123456789";
    for n in 0..=sent.len() {
        let lag = Lag::to(address);
        lag.inject(Fault::after_bytes(Side::Client, n as u64));
        let mut stream = TcpStream::connect(lag.address()).unwrap();
        for byte in sent {
            // Fails when the connection is closed already.
            let _ = stream.write_all(&[*byte]);
        }
        // The server sees an orderly end, so it has read everything there was.
        assert_eq!(received.recv().unwrap(), (sent[..n].to_vec(), None));
        read_all(&stream);
        assert_eq!((lag.fired(), lag.bytes(Side::Client)), (1, n as u64));
        assert_eq!(lag.open_connections(), 0);
    }
    for n in 0..=8 {
        let lag = Lag::to(address);
        lag.inject(Fault::after_bytes(Side::Server, n as u64));
        let stream = TcpStream::connect(lag.address()).unwrap();
        assert_eq!(read_all(&stream).0, b"greeting"[..n]);
        assert_eq!((lag.fired(), lag.bytes(Side::Server)), (1, n as u64));
        received.recv().unwrap();
    }
}

#[test]
fn a_text_is_found_across_packets_and_overlaps() {
    let (address, received) = serve(|stream| read_all(&stream).0);
    let cases = [
        ("aab", 1, 0, "xaaaab|cd"),
        ("abab", 2, 0, "ababab|ab"),
        ("abcabd", 1, 0, "abcabcabd|x"),
        ("\r\n.\r\n", 1, 0, "body\r\n.x\r\n\r\n.\r\n|QUIT\r\n"),
        ("a2 ", 1, 3, "a1 NOOP\r\na2 STA|TUS\r\n"),
        ("x", 3, 1, "x-x-xy|-"),
    ];
    for (text, occurrence, more, conversation) in cases {
        let (want, rest) = conversation.split_once('|').unwrap();
        let all = format!("{want}{rest}");
        for packet in [1, 2, 3, 1000] {
            let lag = Lag::to(address);
            lag.inject(
                Fault::after_text(Side::Client, text)
                    .occurrence(occurrence)
                    .then_bytes(more),
            );
            let mut stream = TcpStream::connect(lag.address()).unwrap();
            stream.set_nodelay(true).unwrap();
            for bytes in all.as_bytes().chunks(packet) {
                let _ = stream.write_all(bytes);
                thread::sleep(Duration::from_micros(200));
            }
            let got = received.recv().unwrap();
            assert_eq!(
                String::from_utf8(got).unwrap(),
                want,
                "{text:?} in packets of {packet}"
            );
            assert_eq!(lag.fired(), 1);
        }
    }
}

/// The situation every upload has to survive: the server has the message, the client cannot know.
#[test]
fn the_server_can_work_on_what_it_received_before_the_cut() {
    let (address, received) = serve(|stream| {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        thread::sleep(ms(50));
        let answered = (&stream).write_all(b"stored\n").is_ok();
        (line, answered, read_all(&stream))
    });
    let lag = Lag::to(address);
    lag.set_rtt(ms(10));
    lag.inject(Fault::after_text(Side::Client, "message\n"));
    let mut client = Client::new(&lag);
    client.send("message\nand more\n");
    assert_eq!(read_all(client.0.get_ref()).0, b"");
    assert_eq!(
        received.recv().unwrap(),
        ("message\n".into(), true, (Vec::new(), None))
    );
}

#[test]
fn a_reset_is_a_reset_on_both_sides() {
    let (address, received) = serve(|mut stream| {
        stream.write_all(b"hello\n").unwrap();
        read_all(&stream).1
    });
    let lag = Lag::to(address);
    lag.inject(Fault::after_text(Side::Client, "now\n").reset());
    let mut client = Client::new(&lag);
    client.line();
    client.send("now\n");
    assert_eq!(
        read_all(client.0.get_ref()).1,
        Some(ErrorKind::ConnectionReset)
    );
    assert_eq!(received.recv().unwrap(), Some(ErrorKind::ConnectionReset));
}

#[test]
fn nothing_passes_a_stalled_connection_until_it_resumes() {
    let lag = Lag::to(serve(shout).0);
    lag.inject(Fault::after_text(Side::Client, "tw").stall());
    let mut client = Client::new(&lag);
    client.send("one\n");
    assert_eq!(client.line(), "ONE\n");
    client.send("two\nthree\n");
    client.0.get_ref().set_read_timeout(Some(ms(100))).unwrap();
    let error = client.0.read_line(&mut String::new()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
    assert_eq!((lag.fired(), lag.bytes(Side::Client)), (1, 6));
    // Other connections are not affected, and the fault does not happen again.
    let mut other = Client::new(&lag);
    other.send("two\n");
    assert_eq!(other.line(), "TWO\n");
    lag.resume();
    client.0.get_ref().set_read_timeout(Some(ms(5000))).unwrap();
    assert_eq!(
        (client.line(), client.line()),
        ("TWO\n".into(), "THREE\n".into())
    );
    // By hand, for everybody.
    lag.stall();
    client.send("four\n");
    client.0.get_ref().set_read_timeout(Some(ms(100))).unwrap();
    assert!(client.0.read_line(&mut String::new()).is_err());
    lag.resume();
    assert_eq!(client.line(), "FOUR\n");
}

#[test]
fn a_fault_happens_once_unless_it_is_repeated() {
    let lag = Lag::to(serve(shout).0);
    let survives = || {
        let mut client = Client::new(&lag);
        client.send("one\ntwo\n");
        (client.line(), client.line()) == ("ONE\n".into(), "TWO\n".into())
    };
    lag.inject(Fault::after_text(Side::Server, "ONE\n"));
    assert_eq!([survives(), survives()], [false, true]);
    lag.inject(Fault::after_bytes(Side::Server, 4).repeated());
    assert_eq!([survives(), survives(), survives()], [false; 3]);
    assert_eq!(lag.fired(), 4);
    lag.clear_faults();
    assert!(survives());
    // Positions count from the moment of injection.
    let mut client = Client::new(&lag);
    client.send("0123456789\n");
    client.line();
    lag.inject(Fault::after_bytes(Side::Server, 3));
    client.send("abcdef\n");
    assert_eq!(client.line(), "ABC");
}

#[test]
fn one_direction_can_end_before_the_other() {
    let (address, _received) = serve(|mut stream| {
        let (request, _) = read_all(&stream);
        stream.write_all(&request).unwrap();
        stream.write_all(b" was all").unwrap();
    });
    let lag = Lag::to(address);
    lag.set_rtt(ms(10));
    let mut stream = TcpStream::connect(lag.address()).unwrap();
    stream.write_all(b"this").unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    assert_eq!(read_all(&stream), (b"this was all".to_vec(), None));
}

/// A client that says goodbye and closes at once must not lose its last words.
#[test]
fn the_last_words_of_a_client_arrive() {
    let (address, received) = serve(|mut stream| {
        stream.write_all(&[b'x'; 100_000]).unwrap();
        read_all(&stream).0
    });
    let lag = Lag::to(address);
    lag.set_rtt(ms(30));
    let mut client = Client::new(&lag);
    client.0.read_exact(&mut [0; 1000]).unwrap();
    client.send("STORE\nLOGOUT\n");
    drop(client);
    assert_eq!(received.recv().unwrap(), b"STORE\nLOGOUT\n");
}

#[test]
fn large_transfers_arrive_unchanged() {
    // Different everywhere, so that a mixed-up order shows.
    let pattern: Vec<u8> = (0..20_000_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let (address, _received) = serve(|stream| {
        let mut writer = stream.try_clone().unwrap();
        std::io::copy(&mut &stream, &mut writer).unwrap();
        writer.shutdown(Shutdown::Write).unwrap();
    });
    let lag = Lag::to(address);
    lag.set_rtt(ms(20));
    let start = Instant::now();
    let stream = TcpStream::connect(lag.address()).unwrap();
    let echoed = thread::scope(|s| {
        s.spawn(|| {
            let mut rest = pattern.as_slice();
            let mut size = 1;
            while !rest.is_empty() {
                let (packet, tail) = rest.split_at(size.min(rest.len()));
                (&stream).write_all(packet).unwrap();
                rest = tail;
                size = size * 7 % 100_003 + 1;
            }
            stream.shutdown(Shutdown::Write).unwrap();
        });
        read_all(&stream).0
    });
    assert!(echoed == pattern);
    println!("20 MB there and back in {:?}", start.elapsed());
}

#[test]
fn a_proxy_that_is_offline_refuses_connections() {
    let lag = Lag::to(serve(shout).0);
    let client = Client::new(&lag);
    lag.set_online(false);
    assert_eq!(read_all(client.0.get_ref()).0, b"");
    let error = TcpStream::connect(lag.address()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
    lag.set_online(true);
    let mut client = Client::new(&lag);
    client.send("back\n");
    assert_eq!(client.line(), "BACK\n");
    lag.set_online(false);
    let address = lag.address();
    drop(lag);
    assert!(TcpStream::connect(address).is_err());
}

#[test]
fn dropping_the_proxy_ends_everything() {
    let (address, received) = serve(|stream| read_all(&stream));
    let lag = Lag::to(address);
    lag.stall();
    let mut client = Client::new(&lag);
    client.send("never\n");
    thread::sleep(ms(20));
    let port = lag.address();
    drop(lag);
    assert_eq!(read_all(client.0.get_ref()).0, b"");
    assert_eq!(received.recv().unwrap().0, b"");
    assert!(TcpStream::connect(port).is_err());
}

#[test]
fn a_server_that_is_not_there_closes_the_connection() {
    let nobody = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let lag = Lag::to(nobody);
    assert_eq!(read_all(Client::new(&lag).0.get_ref()).0, b"");
}
