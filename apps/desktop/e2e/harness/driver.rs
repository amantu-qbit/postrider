//! Script access to the page through WebDriver, spoken directly to WebKit's own driver.

use super::desk::{Desk, binary, data_dir};
use super::process::processes_below;
use super::until;
use serde_json::{Value, json};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::Duration;

/// The key of an element in answers, from the WebDriver standard.
const ELEMENT: &str = "element-6066-11e4-a52e-4f735466cecf";

/// The program with a driver attached to its page.
pub struct Driven {
    pub page: Page,
    driver: Child,
    pub log: PathBuf,
}

/// The page in the main window.
pub struct Page {
    port: u16,
    session: String,
    shots: PathBuf,
}

impl Desk {
    /// Start the program so that the page can be used by scripts. It must open a window.
    pub fn driven(&self, args: &[&str]) -> Driven {
        self.driven_with(args, |_| {})
    }

    pub fn driven_with(
        &self,
        args: &[&str],
        change: impl FnOnce(&mut std::process::Command),
    ) -> Driven {
        self.driven_as(&binary(), args, change)
    }

    /// The same with another program, which starts the one under test in its own place.
    pub fn driven_as(
        &self,
        program: &Path,
        args: &[&str],
        change: impl FnOnce(&mut std::process::Command),
    ) -> Driven {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let log = self.dir.join(format!("log-{:08x}", rand::random::<u32>()));
        let out = std::fs::File::create(&log).unwrap();
        let mut command = self.command("WebKitWebDriver");
        // The program inherits this from the driver.
        command
            .arg(format!("--port={port}"))
            .env("TAURI_WEBVIEW_AUTOMATION", "true")
            .stdout(out.try_clone().unwrap())
            .stderr(out);
        change(&mut command);
        let driver = command.spawn().unwrap();
        until("the driver", || {
            TcpStream::connect(("127.0.0.1", port)).ok()
        });
        let mut all = vec![
            "--data-dir".to_owned(),
            data_dir(self).to_str().unwrap().to_owned(),
        ];
        all.extend(args.iter().map(|a| a.to_string()));
        let wanted = json!({ "capabilities": { "alwaysMatch": { "webkitgtk:browserOptions": { "binary": program, "args": all } } } });
        let answer = request(port, "POST", "/session", Some(&wanted)).unwrap_or_else(|e| {
            panic!(
                "no session: {e}\n{}",
                std::fs::read_to_string(&log).unwrap_or_default()
            );
        });
        let session = answer["sessionId"].as_str().unwrap().to_owned();
        Driven {
            page: Page {
                port,
                session,
                shots: self.dir.join("shots"),
            },
            driver,
            log,
        }
    }
}

impl Driven {
    /// Of the program, not of the driver.
    pub fn pid(&self) -> u32 {
        self.find_pid().expect("the program runs")
    }

    fn find_pid(&self) -> Option<u32> {
        processes_below(self.driver.id()).get(1).map(|p| p.0)
    }

    /// The program and what it has started.
    pub fn processes(&self) -> Vec<(u32, String)> {
        processes_below(self.pid())
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Whether the engine is still the one without accounts that keeps nothing. Says so.
    pub fn is_stand_in(&self) -> bool {
        let stand_in =
            self.page.rpc("app.diagnostics", &json!({}))["rejected"]["kind"] == "unsupported";
        if stand_in {
            eprintln!("skipped: this engine keeps nothing yet");
        }
        stand_in
    }

    pub fn signal(&self, signal: &str) {
        super::desk::signal_to(self.pid(), signal);
    }

    pub fn ended(&self) {
        until("the program to end", || {
            self.find_pid().is_none().then_some(())
        });
    }
}

impl Drop for Driven {
    fn drop(&mut self) {
        // Closes the program. Without it, it would outlive its driver.
        let pid = self.find_pid();
        let _ = request(
            self.page.port,
            "DELETE",
            &format!("/session/{}", self.page.session),
            None,
        );
        if let Some(pid) = pid
            && std::path::Path::new(&format!("/proc/{pid}")).exists()
        {
            super::desk::signal_to(pid, "KILL");
        }
        let _ = self.driver.kill();
        let _ = self.driver.wait();
    }
}

impl Page {
    /// The value of a script that says `return`.
    #[track_caller]
    pub fn run(&self, script: &str) -> Value {
        self.call("execute/sync", &json!({ "script": script, "args": [] }))
            .unwrap_or_else(|e| panic!("{e}\nin: {script}"))
    }

    /// The value of an expression, which may be a promise. A rejected one is `{"rejected": …}`.
    #[track_caller]
    pub fn eval(&self, expression: &str) -> Value {
        let script = format!(
            "const done = arguments[arguments.length - 1];
             (async () => ({expression}))().then((v) => done(v ?? null), (e) => done({{ rejected: e instanceof Error ? String(e) : e }}));"
        );
        self.call("execute/async", &json!({ "script": script, "args": [] }))
            .unwrap_or_else(|e| panic!("{e}\nin: {expression}"))
    }

    /// Until an expression is true.
    #[track_caller]
    pub fn wait(&self, what: &str, expression: &str) {
        let script = format!("return !!({expression})");
        let body = json!({ "script": script, "args": [] });
        until(what, || match self.call("execute/sync", &body) {
            Ok(answer) => answer.as_bool().filter(|b| *b),
            // The page is being replaced at this moment.
            Err(e) if e.contains("before the unload event") => None,
            Err(e) => panic!("{e}\nin: {script}"),
        });
    }

    /// Call a method of the engine like the interface does.
    #[track_caller]
    pub fn rpc(&self, method: &str, params: &Value) -> Value {
        let params = serde_json::to_string(&params.to_string()).unwrap();
        self.eval(&format!(
            "window.__TAURI_INTERNALS__.invoke('rpc', {{ method: '{method}', params: {params} }})"
        ))
    }

    /// From now on, keep what the shell tells the interface.
    pub fn listen(&self) {
        self.run("window.told = []; const read = JSON.parse; JSON.parse = (t, ...r) => { told.push(t); return read(t, ...r); }; return 0");
    }

    /// Until the shell has told the interface something with these words in it.
    #[track_caller]
    pub fn told(&self, words: &str) {
        self.wait(words, &format!("told.some((t) => t.includes({words:?}))"));
    }

    #[track_caller]
    pub fn click(&self, css: &str) {
        let element = self.find(css);
        self.must(&format!("element/{element}/click"), &json!({}));
    }

    #[track_caller]
    pub fn type_into(&self, css: &str, text: &str) {
        let element = self.find(css);
        self.must(
            &format!("element/{element}/value"),
            &json!({ "text": text }),
        );
    }

    /// Look into a frame, or with `None` back at the page.
    #[track_caller]
    pub fn enter(&self, frame: Option<&str>) {
        let id = frame.map_or(Value::Null, |css| json!({ ELEMENT: self.find(css) }));
        self.must("frame", &json!({ "id": id }));
    }

    /// What the page shows, as a file in the folder of the desktop.
    #[track_caller]
    pub fn screenshot(&self, name: &str) -> PathBuf {
        let answer = request(
            self.port,
            "GET",
            &format!("/session/{}/screenshot", self.session),
            None,
        )
        .unwrap();
        let file = self.shots.join(format!("{name}.png"));
        std::fs::write(&file, super::screen::from_base64(answer.as_str().unwrap())).unwrap();
        super::screen::collect(&file);
        file
    }

    #[track_caller]
    fn find(&self, css: &str) -> String {
        let body = json!({ "using": "css selector", "value": css });
        until(css, || {
            self.call("element", &body).ok()?[ELEMENT]
                .as_str()
                .map(str::to_owned)
        })
    }

    #[track_caller]
    fn must(&self, path: &str, body: &Value) -> Value {
        self.call(path, body)
            .unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn call(&self, path: &str, body: &Value) -> Result<Value, String> {
        request(
            self.port,
            "POST",
            &format!("/session/{}/{path}", self.session),
            Some(body),
        )
    }
}

/// One HTTP request. The driver sends the length with every answer.
fn request(port: u16, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let talk = || -> std::io::Result<Vec<u8>> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_read_timeout(Some(Duration::from_secs(60)))?;
        let body = body.map(Value::to_string).unwrap_or_default();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )?;
        let mut answer = Vec::new();
        let mut part = [0; 16 * 1024];
        loop {
            let n = stream.read(&mut part)?;
            answer.extend_from_slice(&part[..n]);
            if n == 0 || content(&answer).is_some() {
                return Ok(answer);
            }
        }
    };
    let answer = talk().map_err(|e| e.to_string())?;
    let mut value: Value = serde_json::from_slice(content(&answer).ok_or("half an answer")?)
        .map_err(|e| e.to_string())?;
    let value = value["value"].take();
    if answer.starts_with(b"HTTP/1.1 200") {
        Ok(value)
    } else {
        Err(format!("{}: {}", value["error"], value["message"]))
    }
}

/// The body, once it is complete.
fn content(answer: &[u8]) -> Option<&[u8]> {
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&answer[..end]).to_ascii_lowercase();
    let length: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))?
        .trim()
        .parse()
        .ok()?;
    answer.get(end..end + length)
}
