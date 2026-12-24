//! The measured process, seen from outside.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Longer than anything takes that is measured here.
const LIMIT: Duration = Duration::from_secs(120);

pub struct Program {
    child: Child,
    orders: ChildStdin,
    heard: Arc<Heard>,
    last: u64,
}

#[derive(Default)]
struct Heard {
    lines: Mutex<Lines>,
    more: Condvar,
}
#[derive(Default)]
struct Lines {
    answers: HashMap<u64, Value>,
    events: Vec<(Instant, Value)>,
    over: bool,
}

/// Kilobytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Memory {
    /// What the system says that it occupies, code included.
    pub resident: u64,
    /// The highest value of that since [`Program::forget_peak`].
    pub peak: u64,
    /// The part of it that is data of its own, and not a file that can be read again.
    pub own: u64,
}

impl Program {
    pub fn start(data: &Path, roots: &Path) -> Self {
        let me = std::env::current_exe().expect("the path of this program");
        let mut child = Command::new(me)
            .arg("engine")
            .args([data, roots])
            // As in the desktop program, which calls `mallopt`.
            .env("MALLOC_ARENA_MAX", "2")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the engine's process starts");
        let orders = child.stdin.take().expect("standard input");
        let lines = BufReader::new(child.stdout.take().expect("standard output")).lines();
        let heard = Arc::new(Heard::default());
        let listener = heard.clone();
        thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                let now = Instant::now();
                let Ok(mut line) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let mut all = listener.lines.lock().unwrap();
                match line.get("id").and_then(Value::as_u64) {
                    Some(id) => _ = all.answers.insert(id, line),
                    None => all.events.push((now, line["event"].take())),
                }
                listener.more.notify_all();
            }
            listener.lines.lock().unwrap().over = true;
            listener.more.notify_all();
        });
        Self {
            child,
            orders,
            heard,
            last: 0,
        }
    }

    /// Call a method. Returns what it answers and how long it took inside of the process.
    pub fn call<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &impl Serialize,
    ) -> (T, Duration) {
        self.last += 1;
        let id = self.last;
        let params = serde_json::to_string(params).expect("parameters");
        writeln!(self.orders, "{id} {method} {params}").expect("the engine's process listens");
        let mut lines = self.heard.lines.lock().unwrap();
        let until = Instant::now() + LIMIT;
        let mut answer = loop {
            if let Some(answer) = lines.answers.remove(&id) {
                break answer;
            }
            let left = until.saturating_duration_since(Instant::now());
            assert!(!lines.over && !left.is_zero(), "{method}: no answer");
            lines = self.heard.more.wait_timeout(lines, left).unwrap().0;
        };
        assert!(
            answer.get("error").is_none(),
            "{method}: {}",
            answer["error"]
        );
        let took = Duration::from_micros(answer["us"].as_u64().unwrap_or_default());
        (
            serde_json::from_value(answer["ok"].take()).expect(method),
            took,
        )
    }

    /// Forget what was announced so far.
    pub fn forget_events(&self) {
        self.heard.lines.lock().unwrap().events.clear();
    }

    /// The moment of the first event since [`Program::forget_events`] that is one of these.
    pub fn event(&self, limit: Duration, is: impl Fn(&Value) -> bool) -> Option<Instant> {
        let until = Instant::now() + limit;
        let mut lines = self.heard.lines.lock().unwrap();
        loop {
            if let Some((at, _)) = lines.events.iter().find(|(_, e)| is(e)) {
                return Some(*at);
            }
            let left = until.saturating_duration_since(Instant::now());
            if lines.over || left.is_zero() {
                return None;
            }
            lines = self.heard.more.wait_timeout(lines, left).unwrap().0;
        }
    }

    pub fn memory(&self) -> Memory {
        let status =
            fs::read_to_string(format!("/proc/{}/status", self.child.id())).unwrap_or_default();
        let field = |name: &str| {
            let line = status
                .lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'));
            line.and_then(|l| l.split_whitespace().next()?.parse().ok())
                .unwrap_or(0)
        };
        Memory {
            resident: field("VmRSS"),
            peak: field("VmHWM"),
            own: field("RssAnon"),
        }
    }
    /// Measure the peak from here on.
    pub fn forget_peak(&self) {
        fs::write(format!("/proc/{}/clear_refs", self.child.id()), "5")
            .expect("the peak can be reset");
    }

    /// Processor time used so far.
    pub fn work(&self) -> Duration {
        let stat =
            fs::read_to_string(format!("/proc/{}/stat", self.child.id())).unwrap_or_default();
        // The name in parentheses can contain anything. After it, user and system time are 12th and 13th.
        let rest = stat.rsplit_once(')').map_or("", |(_, rest)| rest);
        let ticks: u64 = rest
            .split_whitespace()
            .skip(11)
            .take(2)
            .filter_map(|n| n.parse::<u64>().ok())
            .sum();
        Duration::from_millis(ticks * 10)
    }
    /// Wait until it has nothing to do for `quiet`.
    pub fn rest(&self, quiet: Duration, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        while Instant::now() < until {
            let before = self.work();
            thread::sleep(quiet);
            if self.work() - before <= quiet / 50 {
                return true;
            }
        }
        false
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
