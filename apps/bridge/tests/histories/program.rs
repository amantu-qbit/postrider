//! The program under test: the engine behind the bridge, as a process that can be killed.

use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

/// Whatever takes longer than this hangs, even on a computer that is busy.
const PATIENCE: Duration = Duration::from_secs(120);

pub struct Program {
    /// Its data, its log, and a folder that passes for the interface.
    pub dir: PathBuf,
    ca: PathBuf,
    running: Option<Running>,
    events: Arc<Mutex<Vec<Value>>>,
}

struct Running {
    child: Child,
    port: u16,
    token: String,
}

#[derive(Debug)]
pub enum Refusal {
    /// The program said no, and why.
    No(u16, Value),
    /// It was gone before it had answered, so nobody knows whether it has done it.
    Gone,
}

impl Program {
    pub fn new(ca: &Path) -> Self {
        let dir = std::env::temp_dir().join(format!("pr-history-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::write(dir.join("ui/index.html"), "<!doctype html><title>x</title>").unwrap();
        Self {
            dir,
            ca: ca.to_owned(),
            running: None,
            events: Arc::default(),
        }
    }

    pub fn data(&self) -> PathBuf {
        self.dir.join("data")
    }

    pub fn start(&mut self) {
        assert!(self.running.is_none(), "it is running already");
        let log = File::options()
            .create(true)
            .append(true)
            .open(self.dir.join("log"))
            .unwrap();
        // As in `ui/e2e/real`: another build than the one next to this test.
        let program =
            std::env::var_os("PR_BRIDGE").unwrap_or_else(|| env!("CARGO_BIN_EXE_pr-bridge").into());
        let mut child = Command::new(program)
            .arg("--ui")
            .arg(self.dir.join("ui"))
            .arg("--data")
            .arg(self.data())
            .arg("--ca")
            .arg(&self.ca)
            .env("POSTRIDER_LOG", "1")
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let Some((origin, token)) = line.trim().split_once("/?token=") else {
            panic!("the program did not start: {line:?}, {:?}", child.wait());
        };
        let port = origin.rsplit(':').next().unwrap().parse().unwrap();
        let running = Running {
            child,
            port,
            token: token.to_owned(),
        };
        self.events
            .lock()
            .unwrap()
            .push(json!({ "type": "started" }));
        self.listen(&running);
        self.running = Some(running);
    }

    /// Everything the program tells is kept.
    fn listen(&self, running: &Running) {
        let mut request = format!("ws://127.0.0.1:{}/events", running.port)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert("Cookie", running.cookie().parse().unwrap());
        headers.insert("Origin", running.origin().parse().unwrap());
        let stream = TcpStream::connect(("127.0.0.1", running.port)).unwrap();
        let (mut socket, _) = tokio_tungstenite::tungstenite::client(request, stream).unwrap();
        let events = self.events.clone();
        std::thread::spawn(move || {
            while let Ok(message) = socket.read() {
                if let Ok(event) = serde_json::from_str(message.to_text().unwrap_or_default()) {
                    events.lock().unwrap().push(event);
                }
            }
        });
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// As when the power goes, except that what was given to the disk is there.
    pub fn kill(&mut self) {
        let mut running = self.running.take().expect("it runs");
        running.child.kill().unwrap();
        running.child.wait().unwrap();
    }

    /// For killing it from another thread while it does something.
    pub fn pid(&self) -> u32 {
        self.running.as_ref().expect("it runs").child.id()
    }

    /// As when the user quits.
    pub fn stop(&mut self) {
        let mut running = self.running.take().expect("it runs");
        signal(running.child.id(), "TERM");
        let start = Instant::now();
        while running.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < PATIENCE, "the program does not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What it has told since the last time.
    pub fn events(&self) -> Vec<Value> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, Refusal> {
        self.post(&format!("/rpc/{method}"), &params)
    }

    /// Something that nobody else can prevent.
    pub fn ask(&self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|e| panic!("{method} was refused: {e:?}"))
    }

    pub fn post(&self, path: &str, params: &Value) -> Result<Value, Refusal> {
        let running = self.running.as_ref().expect("it runs");
        let start = Instant::now();
        let answer = running.post(path, &params.to_string());
        assert!(
            start.elapsed() < PATIENCE,
            "{path} was not answered within {PATIENCE:?}"
        );
        let (status, body) = answer.ok_or(Refusal::Gone)?;
        let body = serde_json::from_str(&body).unwrap_or(Value::Null);
        match status {
            200 => Ok(body),
            _ => Err(Refusal::No(status, body)),
        }
    }

    /// Conversations in a mailbox, as the list shows them.
    pub fn rows(&self, view: &Value) -> Vec<Value> {
        let mut rows = Vec::new();
        loop {
            let req = json!({ "view": view, "offset": rows.len(), "limit": 100 });
            let page = self.ask("threads.list", req);
            let items = page["items"].as_array().unwrap();
            rows.extend(items.iter().cloned());
            if items.is_empty() || rows.len() as u64 >= page["total"].as_u64().unwrap() {
                return rows;
            }
        }
    }
}

impl Running {
    fn cookie(&self) -> String {
        format!("pr-bridge-{}={}", self.port, self.token)
    }
    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// `None` if the program ended before it had answered.
    fn post(&self, path: &str, body: &str) -> Option<(u16, String)> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nCookie: {}\r\n\
             Origin: {}\r\nSec-Fetch-Site: same-origin\r\nContent-Length: {}\r\n\r\n",
            self.port,
            self.cookie(),
            self.origin(),
            body.len()
        );
        stream.write_all(head.as_bytes()).ok()?;
        stream.write_all(body.as_bytes()).ok()?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).ok()?;
        let answer = String::from_utf8(answer).ok()?;
        let (head, body) = answer.split_once("\r\n\r\n")?;
        let length = head.to_ascii_lowercase().lines().find_map(|l| {
            l.strip_prefix("content-length:")
                .and_then(|n| n.trim().parse::<usize>().ok())
        });
        if length.is_some_and(|n| n != body.len()) {
            return None;
        }
        Some((head.get(9..12)?.parse().ok()?, body.to_owned()))
    }
}

pub fn signal(pid: u32, name: &str) {
    // The process may have ended already.
    let _ = Command::new("kill")
        .arg(format!("-{name}"))
        .arg(pid.to_string())
        .stderr(Stdio::null())
        .status();
}

impl Drop for Program {
    fn drop(&mut self) {
        if let Some(running) = &mut self.running {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
        // Whoever looks for a mistake needs what is left of it.
        if !std::thread::panicking() && std::env::var_os("HISTORY_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}
