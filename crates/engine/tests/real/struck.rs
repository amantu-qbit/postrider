//! The program is killed at one certain point after the other on the way of a message, from the key that is
//! pressed to the copy in Sent. [`killed`](crate::killed) does so at random and never knows what was going on.
//!
//! The server for outgoing mail is made here. It stops where it is told to, and says that it has come so far.

use crate::desk::*;
use crate::killed::{come_to_rest, engine_in, words};
use crate::sending::{draft, hasty, request, sent_folder, subjects};
use pr_engine::Engine;
use pr_testbed::User;
use pr_types::api::*;
use pr_types::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DIR: &str = "PR_STRUCK_DIR";
const ME: &str = "PR_STRUCK_ME";
const PORT: &str = "PR_STRUCK_PORT";
const SUBJECT: &str = "PR_STRUCK_SUBJECT";

// ── The program ──

/// Sends one message and goes on until somebody ends it. Without a subject it finishes what is left.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a part of the test below"]
async fn the_program() {
    let var = |name| std::env::var(name).ok();
    let (Some(dir), Some(me), Some(port)) = (var(DIR), var(ME), var(PORT)) else {
        return;
    };
    let (tb, dir) = (testbed().unwrap(), PathBuf::from(dir));
    let me = User {
        name: me,
        ..tb.user("nobody")
    };
    let e = engine_in(&tb, &dir).await;
    let mut events = e.events();
    tokio::spawn(async move {
        while let Some(event) = events.next().await {
            if let AppEvent::Notify { title, body, .. } = event {
                println!("told {title}: {}", body.replace('\n', " "));
            }
        }
    });
    let id = match e.app_bootstrap(Empty {}).await.unwrap().accounts.first() {
        Some(a) => a.id,
        None => added(&e, &tb, &me, port.parse().unwrap()).await,
    };
    println!("ready");
    let Some(subject) = var(SUBJECT) else {
        come_to_rest(&e).await;
        e.stop().await;
        println!("end");
        return;
    };
    let req = request(draft(&e, id, &["ann@example.org"], &subject).await);
    println!("try {subject}");
    e.compose_send(req).await.unwrap();
    println!("sent {subject}");
    std::future::pending().await
}

async fn added(e: &Engine, tb: &pr_testbed::Testbed, me: &User, port: u16) -> AccountId {
    hasty(e).await;
    let mut config = imap(tb, me);
    config.outgoing = Outgoing::Smtp {
        server: ServerConfig {
            tls: TlsMode::None,
            ..server("127.0.0.1", port, &me.name)
        },
    };
    let req = crate::desk::request(me, config);
    e.accounts_add(req).await.unwrap().id
}

// ── The server ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Station {
    Hello,
    SignIn,
    From,
    To,
    Data,
    /// Half of the message is there.
    Half,
    /// All of it, and nobody has been told.
    Accepted,
    /// It has said so.
    Confirmed,
}

struct Line {
    stop_at: Mutex<Option<Station>>,
    reached: Mutex<Sender<()>>,
    /// Subjects of what it has accepted.
    received: Mutex<Vec<String>>,
}

impl Line {
    fn open() -> (Arc<Self>, u16, Receiver<()>) {
        let (reached, stops) = channel();
        let line = Arc::new(Self {
            stop_at: Mutex::default(),
            reached: Mutex::new(reached),
            received: Mutex::default(),
        });
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = door.local_addr().unwrap().port();
        let me = line.clone();
        std::thread::spawn(move || {
            for guest in door.incoming().map_while(Result::ok) {
                let line = me.clone();
                // It ends whenever the program does.
                std::thread::spawn(move || drop(line.serve(guest)));
            }
        });
        (line, port, stops)
    }

    /// Returns whether to go on.
    fn passes(&self, at: Station) -> bool {
        let mut stop = self.stop_at.lock().unwrap();
        if *stop != Some(at) {
            return true;
        }
        *stop = None;
        let _ = self.reached.lock().unwrap().send(());
        false
    }

    fn serve(&self, guest: TcpStream) -> std::io::Result<()> {
        let mut to = guest.try_clone()?;
        let mut from = BufReader::new(guest);
        // Where it stops it says nothing more, until the other side is gone.
        macro_rules! stop_at {
            ($at:expr) => {
                if !self.passes($at) {
                    return from.read_to_end(&mut Vec::new()).map(drop);
                }
            };
        }
        to.write_all(b"220 here\r\n")?;
        let mut line = String::new();
        loop {
            line.clear();
            if from.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let answer = match line.get(..4).unwrap_or_default() {
                "EHLO" => {
                    stop_at!(Station::Hello);
                    "250-here\r\n250-SIZE 50000000\r\n250-8BITMIME\r\n250 AUTH PLAIN\r\n"
                }
                "AUTH" => {
                    stop_at!(Station::SignIn);
                    if line.split_whitespace().count() < 3 {
                        to.write_all(b"334 \r\n")?;
                        from.read_line(&mut line)?;
                    }
                    "235 2.7.0 yes\r\n"
                }
                "MAIL" => {
                    stop_at!(Station::From);
                    "250 2.1.0 yes\r\n"
                }
                "RCPT" => {
                    stop_at!(Station::To);
                    "250 2.1.5 yes\r\n"
                }
                "DATA" => {
                    stop_at!(Station::Data);
                    to.write_all(b"354 go on\r\n")?;
                    let mut subject = String::new();
                    let mut is_half = false;
                    loop {
                        line.clear();
                        if from.read_line(&mut line)? == 0 {
                            return Ok(());
                        }
                        if let Some(s) = line.strip_prefix("Subject: ") {
                            subject = s.trim().to_owned();
                        }
                        if line == ".\r\n" {
                            break;
                        }
                        if !is_half {
                            is_half = true;
                            stop_at!(Station::Half);
                        }
                    }
                    self.received.lock().unwrap().push(subject);
                    stop_at!(Station::Accepted);
                    to.write_all(b"250 2.0.0 mine now\r\n")?;
                    stop_at!(Station::Confirmed);
                    continue;
                }
                "QUIT" => return to.write_all(b"221 bye\r\n"),
                _ => "250 yes\r\n",
            };
            to.write_all(answer.as_bytes())?;
        }
    }
}

// ── The world around it ──

struct Run {
    child: Child,
    lines: Receiver<String>,
}

impl Run {
    fn start(dir: &Path, me: &User, port: u16, subject: Option<&str>) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["struck::the_program", "--exact", "--ignored", "--nocapture"])
            .env(DIR, dir)
            .env(ME, &me.name)
            .env(PORT, port.to_string())
            .stdout(Stdio::piped());
        if let Some(subject) = subject {
            command.env(SUBJECT, subject);
        }
        let mut child = command.spawn().unwrap();
        let (tell, lines) = channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                let _ = tell.send(line);
            }
        });
        Self { child, lines }
    }
    /// All lines, and this one is the last.
    fn until(&self, last: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        // The test harness writes its own words before the first one.
        while !out.last().is_some_and(|l| l.ends_with(last)) {
            let line = self.lines.recv_timeout(LIMIT * 2);
            out.push(line.unwrap_or_else(|_| panic!("no {last:?} after {out:?}")));
        }
        out
    }
    fn kill(mut self) -> Vec<String> {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.lines.iter().collect()
    }
}

/// It would go on for ever after a test that has failed.
impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn wherever_the_program_is_killed_a_message_goes_out_once_or_the_user_is_asked() {
    let Some(tb) = testbed() else { return };
    let me = tb.user("engine-struck");
    let dir = tempfile::tempdir().unwrap();
    let (line, port, stops) = Line::open();
    // Where it is struck, and how long after that.
    let mut points: Vec<(String, Option<Station>, u64)> = Vec::new();
    for ms in [0, 4, 12, 30, 80] {
        points.push((format!("key-{ms}"), None, ms));
    }
    use Station::*;
    for at in [Hello, SignIn, From, To, Data, Half, Accepted] {
        points.push((format!("{at:?}"), Some(at), 0));
    }
    for ms in [0, 2, 6, 15, 40, 100, 400, 2500] {
        points.push((format!("{Confirmed:?}-{ms}"), Some(Confirmed), ms));
    }

    let mut lines = Vec::new();
    // The first start adds the account, and the server is not to stop it at that.
    lines.extend(Run::start(dir.path(), &me, port, None).until("end"));
    let mut keys = true;
    for (subject, at, wait) in &points {
        if at.is_some() && std::mem::take(&mut keys) {
            // What waits from before would come first.
            lines.extend(Run::start(dir.path(), &me, port, None).until("end"));
        }
        let run = Run::start(dir.path(), &me, port, Some(subject));
        lines.extend(run.until("ready"));
        *line.stop_at.lock().unwrap() = *at;
        match at {
            None => lines.extend(run.until(&format!("try {subject}"))),
            Some(_) => stops.recv_timeout(LIMIT * 2).expect("it never came so far"),
        }
        std::thread::sleep(Duration::from_millis(*wait));
        lines.extend(run.kill());
        *line.stop_at.lock().unwrap() = None;
    }
    let end = Run::start(dir.path(), &me, port, None).until("end");
    let left: BTreeMap<String, String> = words(&end, "left")
        .into_iter()
        .filter_map(|l| {
            let (subject, state) = l.split_once(' ')?;
            Some((subject.to_owned(), state.to_owned()))
        })
        .collect();
    lines.extend(end);

    let promised = words(&lines, "sent");
    let told: Vec<&String> = lines.iter().filter(|l| l.starts_with("told ")).collect();
    let received = line.received.lock().unwrap().clone();
    let filed = subjects(&tb, &me, &sent_folder(&tb, &me).unwrap());
    println!("received {received:?}\nleft {left:?}\nfiled {filed:?}\n{told:#?}");
    let once: BTreeSet<&String> = received.iter().collect();
    assert_eq!(once.len(), received.len(), "twice");
    for (subject, at, _) in &points {
        let copies = filed.iter().filter(|s| *s == subject).count();
        match left.get(subject).map(String::as_str) {
            // The user is asked about it.
            Some("Uncertain") => {
                assert!(told.iter().any(|t| t.contains(subject)), "{subject}");
                assert_eq!(copies, 0, "{subject}");
            }
            Some(other) => panic!("{subject}: {other}"),
            None if once.contains(subject) => assert_eq!(copies, 1, "{subject}"),
            // Killed before it was safe, and nobody has said that it was.
            None => assert!(at.is_none() && !promised.contains(subject), "{subject}"),
        }
    }
}
