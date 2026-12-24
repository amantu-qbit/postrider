//! The bridge as a program: who gets in, and that everything works for those who do.

use futures_util::StreamExt as _;
use serde_json::{Value, json};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

struct Bridge {
    child: Child,
    dir: PathBuf,
    port: u16,
    token: String,
}

/// Status, head and body.
struct Answer(u16, String, String);

impl Bridge {
    fn start(args: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!("pr-bridge-{:016x}", rand::random::<u64>()));
        let ui = dir.join("ui/assets");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(dir.join("ui/index.html"), "<!doctype html><title>x</title>").unwrap();
        std::fs::write(ui.join("a.js"), "1").unwrap();
        std::fs::write(dir.join("secret.html"), "secret").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_pr-bridge"))
            .arg("--ui")
            .arg(dir.join("ui"))
            .arg("--data")
            .arg(dir.join("data"))
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let (origin, token) = line.trim().split_once("/?token=").unwrap();
        let port = origin.rsplit(':').next().unwrap().parse().unwrap();
        Self {
            child,
            dir,
            port,
            token: token.to_owned(),
        }
    }

    fn ask(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let mut text = format!(
            "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        if !headers.iter().any(|(n, _)| *n == "Host") {
            text.push_str(&format!("Host: 127.0.0.1:{}\r\n", self.port));
        }
        for (name, value) in headers {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
        s.write_all(format!("{text}\r\n{body}").as_bytes()).unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        Answer(
            head[9..12].parse().unwrap(),
            head.to_ascii_lowercase(),
            body.to_owned(),
        )
    }

    /// As our own page does it, with the cookie.
    fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let (cookie, origin) = (self.cookie(), self.origin());
        let answer = self.ask(
            "POST",
            path,
            &[
                ("Cookie", &cookie),
                ("Origin", &origin),
                ("Sec-Fetch-Site", "same-origin"),
            ],
            &body.to_string(),
        );
        (
            answer.0,
            serde_json::from_str(&answer.2).unwrap_or(Value::Null),
        )
    }

    fn cookie(&self) -> String {
        format!("pr-bridge-{}={}", self.port, self.token)
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn the_address_gives_a_cookie_and_the_cookie_gives_the_page() {
    let b = Bridge::start(&[]);
    let enter = b.ask("GET", &format!("/?token={}", b.token), &[], "");
    assert_eq!(enter.0, 303);
    assert!(enter.1.contains("location: /\r\n"), "{}", enter.1);
    let cookie = enter
        .1
        .lines()
        .find_map(|l| l.strip_prefix("set-cookie: "))
        .unwrap();
    assert!(
        cookie.starts_with(&b.cookie())
            && cookie.contains("httponly")
            && cookie.contains("samesite=strict"),
        "{cookie}"
    );
    let page = b.ask("GET", "/", &[("Cookie", &b.cookie())], "");
    assert_eq!(
        (page.0, page.2.as_str()),
        (200, "<!doctype html><title>x</title>")
    );
    assert!(
        page.1.contains("default-src 'none'")
            && page.1.contains(&format!("ws://127.0.0.1:{}", b.port))
    );
    let script = b.ask("GET", "/assets/a.js", &[("Cookie", &b.cookie())], "");
    assert!(script.0 == 200 && script.1.contains("text/javascript"));
    for outside in [
        "/../secret.html",
        "/%2e%2e/secret.html",
        "/assets/../../secret.html",
        "//secret.html",
    ] {
        assert_eq!(
            b.ask("GET", outside, &[("Cookie", &b.cookie())], "").0,
            404,
            "{outside}"
        );
    }
}

#[test]
fn nobody_gets_in_without_the_token_or_from_another_page() {
    let b = Bridge::start(&[]);
    let (cookie, origin) = (b.cookie(), b.origin());
    let bearer = format!("Bearer {}", b.token);
    let good = [("Cookie", cookie.as_str()), ("Origin", origin.as_str())];
    for path in [
        "/",
        "/index.html",
        "/part/1/1",
        "/img/x",
        "/events",
        "/rpc/app.bootstrap",
        "/test/stop",
        "/test/opened",
        "/nothing",
    ] {
        for method in ["GET", "POST", "OPTIONS"] {
            let refused = |headers: &[(&str, &str)]| {
                let answer = b.ask(method, path, headers, "{}");
                assert_eq!(answer.0, 403, "{method} {path} {headers:?}");
                assert!(!answer.1.contains("access-control"), "{}", answer.1);
            };
            refused(&[]);
            refused(&[("Origin", &origin)]);
            refused(&[(
                "Cookie",
                &format!("pr-bridge-{}={}", b.port, "0".repeat(64)),
            )]);
            refused(&[good[0], ("Origin", "http://evil.example")]);
            refused(&[good[0], ("Origin", "http://127.0.0.1:1")]);
            refused(&[good[0], ("Origin", "null")]);
            refused(&[good[0], ("Sec-Fetch-Site", "same-site")]);
            refused(&[good[0], good[1], ("Host", &format!("localhost:{}", b.port))]);
            refused(&[good[0], ("Host", "evil.example")]);
        }
    }
    assert_eq!(b.ask("GET", "/?token=0", &[], "").0, 403);
    assert_eq!(
        b.ask("POST", &format!("/?token={}", b.token), &[], "").0,
        403
    );
    assert_eq!(
        b.ask(
            "GET",
            &format!("/?token={}", b.token),
            &[("Sec-Fetch-Site", "cross-site")],
            ""
        )
        .0,
        403,
        "a link on another page"
    );
    assert_eq!(
        b.ask(
            "POST",
            "/rpc/app.bootstrap",
            &[("Authorization", &bearer)],
            "{}"
        )
        .0,
        200,
        "a script with the token"
    );
}

#[test]
fn calls_and_events_work_like_in_the_program() {
    let b = Bridge::start(&[]);
    let (status, all) = b.post("/rpc/app.bootstrap", &json!({}));
    assert_eq!(
        (
            status,
            &all["platform"],
            all["resource_base"].as_str().unwrap()
        ),
        (200, &json!("web"), b.origin().as_str())
    );
    let (status, error) = b.post("/rpc/no.such", &json!({}));
    assert_eq!((status, &error["kind"]), (400, &json!("invalid")));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let connect = |cookie: String, origin: String| {
            let mut request = format!("ws://127.0.0.1:{}/events", b.port)
                .into_client_request()
                .unwrap();
            request
                .headers_mut()
                .insert("Cookie", cookie.parse().unwrap());
            request
                .headers_mut()
                .insert("Origin", origin.parse().unwrap());
            tokio_tungstenite::connect_async(request)
        };
        assert!(connect("a=b".into(), b.origin()).await.is_err());
        assert!(
            connect(b.cookie(), "http://evil.example".into())
                .await
                .is_err()
        );
        let (mut socket, _) = connect(b.cookie(), b.origin()).await.unwrap();
        let mut settings = all["settings"].clone();
        settings["density"] = json!("compact");
        assert_eq!(b.post("/rpc/settings.set", &settings).0, 200);
        let mut next = async || -> Value {
            serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap()
        };
        assert_eq!(next().await["type"], "settings_changed");
        assert_eq!(
            b.post(
                "/test/event",
                &json!({ "type": "open_thread", "thread_id": 5 })
            )
            .0,
            200
        );
        assert_eq!(
            next().await,
            json!({ "type": "open_thread", "thread_id": 5 })
        );
    });
    assert_eq!(b.post("/test/event", &json!({ "type": "nonsense" })).0, 400);
}

#[test]
fn pictures_have_the_headers_of_the_program() {
    let b = Bridge::start(&[]);
    let answer = b.ask(
        "GET",
        "/part/1/1",
        &[("Cookie", &b.cookie()), ("Sec-Fetch-Site", "same-origin")],
        "",
    );
    assert!([403, 404].contains(&answer.0));
    for header in [
        "content-security-policy: sandbox; default-src 'none'",
        "x-content-type-options: nosniff",
        "cache-control: no-store",
    ] {
        assert!(answer.1.contains(header), "{}", answer.1);
    }
}

#[test]
fn stops_when_told_and_starts_again_with_the_same_data() {
    let mut b = Bridge::start(&["--keychain", "missing"]);
    for (path, body) in [
        ("/test/allow", json!({ "paths": ["/tmp/x"] })),
        ("/test/wake", json!({})),
        ("/test/trim", json!({})),
        ("/test/keychain", json!("file")),
        ("/shell/active", json!({})),
    ] {
        assert_eq!(b.post(path, &body).0, 200, "{path}");
    }
    assert_eq!(b.post("/test/keychain", &json!("none")).0, 400);
    assert_eq!(b.post("/test/opened", &json!({})), (200, json!([])));
    assert_eq!(b.post("/test/stop", &json!({})).0, 200);
    assert!(b.child.wait().unwrap().success());
}
