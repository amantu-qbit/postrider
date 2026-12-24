//! A server that follows a script, for conversations no real server here would have.
//!
//! ```text
//! S: * OK ready
//! C: %a SELECT "INBOX"*
//! S: * 3 EXISTS
//! S: %a OK done
//! ```
//!
//! `S:` is sent. `C:` is what the client has to send next; `*` at the end stands for any rest of
//! the line. A word with `%` at the beginning of a line is a tag: the script remembers it when the
//! client uses it. `S|` sends text without a line end, with `\r`, `\n` and `\xNN`. `wait 50` waits
//! for so many milliseconds, and the connection is closed at the end of the script. Every
//! connection gets the next script.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    thread::JoinHandle,
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_secs(10);

pub struct Scripted {
    pub port: u16,
    worker: JoinHandle<Result<(), String>>,
}

impl Scripted {
    pub fn new(scripts: &[&str]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let scripts: Vec<String> = scripts.iter().map(|s| (*s).to_owned()).collect();
        let worker = std::thread::spawn(move || {
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            let mut connections = Vec::new();
            for (i, script) in scripts.into_iter().enumerate() {
                let started = Instant::now();
                let io = loop {
                    match listener.accept() {
                        Ok((io, _)) => break Some(io),
                        Err(_) if started.elapsed() < PATIENCE => {
                            std::thread::sleep(Duration::from_millis(1))
                        }
                        Err(_) => break None,
                    }
                };
                connections.push(std::thread::spawn(move || {
                    let io = io.ok_or(format!("nobody made connection {}", i + 1))?;
                    follow(io, &script).map_err(|e| format!("connection {}: {e}", i + 1))
                }));
            }
            // The first failure is the one that explains the others.
            connections
                .into_iter()
                .try_for_each(|c| c.join().map_err(|_| "a script panicked".to_owned())?)
        });
        Self { port, worker }
    }

    /// Panics if the client did not keep to the script.
    pub fn finish(self) {
        if let Err(e) = self.worker.join().expect("the server ran") {
            panic!("{e}");
        }
    }
}

fn follow(io: TcpStream, script: &str) -> Result<(), String> {
    io.set_nonblocking(false).map_err(|e| e.to_string())?;
    io.set_nodelay(true).map_err(|e| e.to_string())?;
    io.set_read_timeout(Some(PATIENCE))
        .map_err(|e| e.to_string())?;
    let mut writer = io.try_clone().map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(io);
    let mut tags: HashMap<String, String> = HashMap::new();
    for line in script.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(text) = line.strip_prefix("S:") {
            let text = text.strip_prefix(' ').unwrap_or(text);
            let mut text = text.to_owned();
            if text.starts_with('%') {
                let name = text.split(' ').next().unwrap_or_default().to_owned();
                let tag = tags
                    .get(&name)
                    .ok_or(format!("the script uses {name} too early"))?;
                text = text.replacen(&name, tag, 1);
            }
            // The client may have left already, which is its business.
            let _ = writer.write_all(format!("{text}\r\n").as_bytes());
        } else if let Some(text) = line.strip_prefix("S|") {
            let _ = writer.write_all(&unescape(text));
        } else if let Some(ms) = line.strip_prefix("wait ") {
            std::thread::sleep(Duration::from_millis(ms.parse().map_err(|_| "wait what?")?));
        } else if let Some(want) = line.strip_prefix("C:") {
            let want = want.strip_prefix(' ').unwrap_or(want);
            let mut got = Vec::new();
            reader
                .read_until(b'\n', &mut got)
                .map_err(|e| format!("waiting for {want:?}: {e}"))?;
            let got = String::from_utf8_lossy(&got)
                .trim_end_matches(['\r', '\n'])
                .to_owned();
            let (mut want_rest, mut got_rest) = (want.to_owned(), got.clone());
            if want.starts_with('%') {
                let (name, rest) = want.split_once(' ').unwrap_or((want, ""));
                let (tag, got_after) = got.split_once(' ').unwrap_or((&got, ""));
                tags.insert(name.to_owned(), tag.to_owned());
                (want_rest, got_rest) = (rest.to_owned(), got_after.to_owned());
            }
            let fits = match want_rest.strip_suffix('*') {
                Some(start) => got_rest.starts_with(start),
                None => got_rest == want_rest,
            };
            if !fits {
                return Err(format!("expected {want:?}, got {got:?}"));
            }
        } else {
            return Err(format!("not a line of a script: {line}"));
        }
    }
    let _ = writer.flush();
    Ok(())
}

fn unescape(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut bytes = s.trim_start_matches(' ').bytes();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match bytes.next() {
            Some(b'r') => out.push(b'\r'),
            Some(b'n') => out.push(b'\n'),
            Some(b'x') => {
                let hex: String = bytes.by_ref().take(2).map(char::from).collect();
                out.push(u8::from_str_radix(&hex, 16).expect("two hex digits"));
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}
