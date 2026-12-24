use crate::servers::{BadTls, Jmap, OAuth, Ports, Server, Submission};
use crate::{Imap, base64};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The running test servers. See the crate documentation for an example.
#[derive(Debug, Clone)]
pub struct Testbed {
    host: String,
    password: String,
    run: PathBuf,
    ca: PathBuf,
    ca_der: Vec<u8>,
    full: Ports,
    minimal: Ports,
    stalwart: Ports,
    postfix: Submission,
    stalwart_submission: Submission,
    stalwart_admin: String,
    jmap: Jmap,
    bad_tls: BadTls,
    oauth: OAuth,
}

/// Somebody with a mailbox. The mailbox comes into being when it is first used.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct User {
    /// Login name and mail address in one.
    pub name: String,
    /// The same for all users.
    pub password: String,
    /// Where the mailbox is.
    pub server: Server,
}

impl User {
    /// The part before the `@`.
    pub fn local(&self) -> &str {
        self.name.split('@').next().unwrap_or_default()
    }
}

/// Longest wait for an answer from a server. Generous, because the machine may be busy compiling.
pub(crate) const PATIENCE: Duration = Duration::from_secs(60);

impl Testbed {
    /// The testbed, or `None` with a note on standard error if it is not running. Tests return
    /// early in that case. `POSTRIDER_TESTBED=0` in the environment has the same effect.
    ///
    /// Panics if the testbed is supposed to be running but does not answer: skipping the test then
    /// would look like success.
    pub fn get() -> Option<Self> {
        let Some(env) = environment() else {
            // Not `eprintln!`, which the test harness hides for tests that pass.
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED {}: the testbed is not running (start it with testbed/up)",
                std::thread::current().name().unwrap_or("a test")
            );
            return None;
        };
        let tb = Self::from_environment(&env);
        if let Err(e) = TcpStream::connect((tb.host.as_str(), tb.full.imap_plain)) {
            panic!(
                "{} says the testbed is running, but connecting to port {} failed ({e}). \
                 Start it again with testbed/up, or stop it properly with testbed/down.",
                tb.run.join("env").display(),
                tb.full.imap_plain
            );
        }
        Some(tb)
    }

    fn from_environment(env: &HashMap<String, String>) -> Self {
        let find = |name: &str| env.get(&format!("POSTRIDER_TESTBED_{name}"));
        let text = |name: &str| -> String {
            find(name).cloned().unwrap_or_else(|| {
                panic!(
                    "POSTRIDER_TESTBED_{name} is missing from the environment; run testbed/up again"
                )
            })
        };
        let number = |name: &str, value: &str| -> u64 {
            value
                .parse()
                .unwrap_or_else(|_| panic!("POSTRIDER_TESTBED_{name} is not a number"))
        };
        let port = |name: String| -> u16 {
            u16::try_from(number(&name, &text(&name)))
                .unwrap_or_else(|_| panic!("{name} is not a port"))
        };
        let ports = |name: &str| {
            // Not every server has every service.
            let optional = |service: &str| {
                find(&format!("{name}_{service}")).map(|_| port(format!("{name}_{service}")))
            };
            Ports {
                imap: port(format!("{name}_IMAP")),
                imaps: port(format!("{name}_IMAPS")),
                imap_plain: port(format!("{name}_IMAP_PLAIN")),
                imap_no_starttls: optional("IMAP_NO_STARTTLS"),
                pop3: port(format!("{name}_POP3")),
                pop3s: port(format!("{name}_POP3S")),
                pop3_plain: port(format!("{name}_POP3_PLAIN")),
                sieve: optional("SIEVE"),
                sieve_plain: optional("SIEVE_PLAIN"),
                lmtp: port(format!("{name}_LMTP")),
            }
        };
        let submission = |prefix: &str| {
            let size_limit = format!("{prefix}SIZE_LIMIT");
            Submission {
                submission: port(format!("{prefix}SUBMISSION")),
                submissions: port(format!("{prefix}SUBMISSIONS")),
                plain: port(format!("{prefix}SMTP")),
                size_limit: number(&size_limit, &text(&size_limit)),
            }
        };
        let ca_der = text("CA_DER");
        Self {
            host: text("HOST"),
            password: text("PASSWORD"),
            run: text("RUN").into(),
            ca: text("CA").into(),
            ca_der: std::fs::read(&ca_der).unwrap_or_else(|e| panic!("cannot read {ca_der}: {e}")),
            full: ports("FULL"),
            minimal: ports("MINIMAL"),
            stalwart: ports("STALWART"),
            postfix: submission(""),
            stalwart_submission: submission("STALWART_"),
            stalwart_admin: text("STALWART_ADMIN"),
            jmap: Jmap {
                session_url: text("STALWART_JMAP"),
                https: port("STALWART_HTTPS".into()),
                https_any_port: port("STALWART_HTTPS_ANY_PORT".into()),
                http: port("STALWART_HTTP".into()),
            },
            bad_tls: BadTls {
                self_signed: port("SELF_SIGNED_IMAPS".into()),
                expired: port("EXPIRED_IMAPS".into()),
                wrong_host: port("WRONG_HOST_IMAPS".into()),
            },
            oauth: OAuth {
                http: port("OAUTH_HTTP".into()),
                https: port("OAUTH_HTTPS".into()),
            },
        }
    }

    // Addresses

    /// `127.0.0.1`. The certificates are valid for this address, for `localhost`, and for names
    /// below the domains of the servers.
    pub fn host(&self) -> &str {
        &self.host
    }
    /// The CA that issued the servers' certificates, as DER.
    pub fn ca_der(&self) -> &[u8] {
        &self.ca_der
    }

    /// The same as a PEM file.
    pub fn ca_file(&self) -> &Path {
        &self.ca
    }

    /// `testbed/run`, with the logs of all servers in `log`.
    pub fn directory(&self) -> &Path {
        &self.run
    }

    /// Ports of [`Server::Full`].
    pub fn full(&self) -> &Ports {
        &self.full
    }

    /// Ports of [`Server::Minimal`].
    pub fn minimal(&self) -> &Ports {
        &self.minimal
    }

    /// Ports of [`Server::Stalwart`].
    pub fn stalwart(&self) -> &Ports {
        &self.stalwart
    }

    /// Ports of a server of your choice, for tests that run on several.
    pub fn ports(&self, server: Server) -> &Ports {
        match server {
            Server::Full => &self.full,
            Server::Minimal => &self.minimal,
            Server::Stalwart => &self.stalwart,
        }
    }

    /// Postfix. It accepts the users of [`Server::Full`] and delivers to the users of all servers.
    /// Mail to any other domain is accepted and dropped.
    pub fn postfix(&self) -> &Submission {
        &self.postfix
    }

    /// Where a user of this server sends mail: Stalwart for its own users, Postfix for all others.
    pub fn submission(&self, server: Server) -> &Submission {
        match server {
            Server::Full | Server::Minimal => &self.postfix,
            Server::Stalwart => &self.stalwart_submission,
        }
    }

    /// The JMAP interface of [`Server::Stalwart`].
    pub fn jmap(&self) -> &Jmap {
        &self.jmap
    }

    /// IMAP ports whose certificates must not be accepted.
    pub fn bad_tls(&self) -> &BadTls {
        &self.bad_tls
    }

    /// The OAuth 2.0 authorization server for [`Server::Full`]. Tests that do not care how a token
    /// is issued get one from [`Testbed::access_token`].
    pub fn oauth(&self) -> &OAuth {
        &self.oauth
    }

    /// Postfix rejects this one at RCPT TO, always. `testbed/README.md` lists more addresses with
    /// special effects.
    pub fn rejected_address(&self) -> &'static str {
        "rejected@full.test"
    }

    // Users

    /// A new user on [`Server::Full`] with an empty inbox and the usual folders. No other test has
    /// the same one. `tag` makes the name recognisable in logs.
    pub fn user(&self, tag: &str) -> User {
        self.user_on(Server::Full, tag)
    }

    /// Like [`Testbed::user`], on a server of your choice.
    pub fn user_on(&self, server: Server, tag: &str) -> User {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let tag: String = tag
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .take(30)
            .collect();
        assert!(
            !tag.starts_with("unknown"),
            "users whose name begins with \"unknown\" do not exist on any server"
        );
        // Unique across threads, processes and time. `testbed/up` recognises names of this form
        // and removes the mailboxes after a few days.
        let name = format!(
            "{tag}-{:x}-{:x}-{:x}",
            unix_now().as_millis(),
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let user = self.named_user(server, &name);
        // The servers create accounts and folders when they are first used, and none of them copes
        // with two connections that do so at once: Stalwart refuses the right password, and
        // Dovecot's delivery process crashes.
        let mut imap = self.imap(&user);
        for folder in imap.folders() {
            imap.status(&folder.name);
        }
        user
    }

    /// The user with this local part, whether or not it was used before. If it was not, open all its
    /// folders on one connection before using several: the servers create a folder when it is first
    /// opened, and cannot do that twice at the same time.
    pub fn named_user(&self, server: Server, local: &str) -> User {
        assert!(
            !local.is_empty()
                && !local.starts_with('.')
                && local
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "{local:?} cannot be a test user: use letters, digits, '.', '_' and '-'"
        );
        User {
            name: format!("{}@{}", local.to_ascii_lowercase(), server.domain()),
            password: self.password.clone(),
            server,
        }
    }

    /// A new user on [`Server::Full`] whose mailbox is full after this many bytes.
    pub fn user_with_quota(&self, tag: &str, bytes: u64) -> User {
        let user = self.user(tag);
        let dir = self.run.join("full");
        let users = dir.join("users");
        let owner = std::fs::metadata(&users)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", users.display()));
        let line = format!(
            "{local}::{}:{}::{}::userdb_quota_rule=*:bytes={bytes}\n",
            owner.uid(),
            owner.gid(),
            users.join(user.local()).display(),
            local = user.local()
        );
        let file = dir.join("overrides").join(user.local());
        std::fs::write(&file, line)
            .unwrap_or_else(|e| panic!("cannot write {}: {e}", file.display()));
        user
    }

    /// Delete everything this user has on the server. Close its connections before.
    ///
    /// Not necessary after an ordinary test. It is meant for mailboxes that take a lot of space.
    pub fn remove(&self, user: &User) {
        if user.server == Server::Stalwart {
            let local = user.local();
            self.stalwart_call(&format!(
                r##"[["x:Account/query",{{"filter":{{"name":"{local}"}}}},"0"],
                    ["x:Account/set",{{"#destroy":{{"resultOf":"0","name":"x:Account/query","path":"/ids"}}}},"1"]]"##
            ));
            return;
        }
        let dir = self.run.join(user.server.directory());
        for part in ["users", "rawlog"] {
            let path = dir.join(part).join(user.local());
            match std::fs::remove_dir_all(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    panic!("cannot remove {}: {e}", path.display())
                }
                _ => {}
            }
        }
        let _ = std::fs::remove_file(dir.join("overrides").join(user.local()));
    }

    /// An access token for XOAUTH2 and OAUTHBEARER on Dovecot and Postfix, as the authorization
    /// server would issue it. With a lifetime of zero it has expired already.
    pub fn access_token(&self, user: &User, lifetime: Duration) -> String {
        self.token('a', user, lifetime)
    }

    /// A refresh token that the token endpoint of the authorization server accepts once.
    pub fn refresh_token(&self, user: &User) -> String {
        self.token('r', user, Duration::from_secs(24 * 3600))
    }

    /// The format is described in `lib/helper.py`.
    fn token(&self, kind: char, user: &User, lifetime: Duration) -> String {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let now = unix_now();
        let nonce = format!(
            "{:x}{:x}",
            now.as_nanos(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let expires = (now + lifetime).as_secs();
        format!(
            "tb1.{kind}.{}.{expires}.{nonce}",
            base64::encode_url(user.name.as_bytes())
        )
    }

    // Mail

    /// Deliver a message to the user's inbox through LMTP. It has arrived when this returns.
    ///
    /// Line endings are sent as given and should be CRLF. The server adds `Return-Path`,
    /// `Delivered-To` and `Received` in front, as it does for real mail; use [`Imap::append`] to
    /// store exact bytes. Filters of the user apply.
    pub fn deliver(&self, user: &User, raw: &[u8]) {
        self.deliver_all(user, [raw]);
    }

    /// Deliver many messages over one connection. They arrive in this order.
    pub fn deliver_all<'a>(&self, user: &User, messages: impl IntoIterator<Item = &'a [u8]>) {
        let mut lmtp = Lmtp::connect(&self.host, self.ports(user.server).lmtp);
        for raw in messages {
            lmtp.command("MAIL FROM:<sender@example.org>", "250");
            lmtp.command(&format!("RCPT TO:<{}>", user.name), "250");
            lmtp.command("DATA", "354");
            lmtp.data(raw);
            if user.server == Server::Stalwart {
                // Dovecot answers after it has stored the message, Stalwart when it is in the queue,
                // from which a later message can overtake it.
                self.wait_for_queue(user);
            }
        }
        lmtp.command("QUIT", "221");
    }

    /// Until Stalwart has delivered everything to this user.
    fn wait_for_queue(&self, user: &User) {
        let query = format!(
            r#"[["x:QueuedMessage/query",{{"filter":{{"to":"{}"}}}},"0"]]"#,
            user.name
        );
        wait_until(PATIENCE, "Stalwart to deliver the message", || {
            let answer = self.stalwart_call(&query);
            answer.contains(r#""ids":[]"#).then_some(())
        });
    }

    /// A separate IMAP connection of this user, to see what the server really has and to change
    /// things "from another device".
    pub fn imap(&self, user: &User) -> Imap {
        Imap::login(
            &self.host,
            self.ports(user.server).imap_plain,
            &user.name,
            &user.password,
        )
    }

    /// The Sieve scripts of a user of [`Server::Full`] by name, as they are on the server's disk.
    pub fn sieve_scripts(&self, user: &User) -> BTreeMap<String, Vec<u8>> {
        assert_eq!(
            user.server,
            Server::Full,
            "only this server keeps scripts in files"
        );
        let dir = self.run.join("full/users").join(user.local()).join("sieve");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return BTreeMap::new();
        };
        entries
            .filter_map(|entry| {
                let path = entry.expect("a readable directory").path();
                let name = path
                    .file_name()?
                    .to_str()?
                    .strip_suffix(".sieve")?
                    .to_owned();
                let script =
                    std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read a script: {e}"));
                Some((name, script))
            })
            .collect()
    }

    /// The name of the script that filters this user's mail.
    pub fn active_sieve_script(&self, user: &User) -> Option<String> {
        assert_eq!(
            user.server,
            Server::Full,
            "only this server keeps scripts in files"
        );
        let link = self
            .run
            .join("full/users")
            .join(user.local())
            .join(".dovecot.sieve");
        let target = std::fs::read_link(link).ok()?;
        Some(
            target
                .file_name()?
                .to_str()?
                .strip_suffix(".sieve")?
                .to_owned(),
        )
    }

    /// Have Dovecot write down everything this user's IMAP and POP3 clients send from now on. It
    /// does so after decryption and decompression, and therefore works with TLS as well.
    pub fn record(&self, user: &User) -> Recording {
        assert_ne!(user.server, Server::Stalwart, "only Dovecot can record");
        let server = self.run.join(user.server.directory());
        let dir = server.join("rawlog").join(user.local());
        let make = || -> std::io::Result<()> {
            std::fs::create_dir_all(&dir)?;
            // The server writes there as the owner of the mail, which may not be us.
            let owner = std::fs::metadata(server.join("users"))?;
            if std::fs::metadata(&dir)?.uid() != owner.uid() {
                std::os::unix::fs::chown(&dir, Some(owner.uid()), Some(owner.gid()))?;
            }
            Ok(())
        };
        make().unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
        Recording { dir }
    }

    /// Method calls to Stalwart with full rights, answered with the unparsed response.
    ///
    /// `calls` is the JSON of `methodCalls`. Accounts of other users are reached with their
    /// account id; settings are objects such as `x:Jmap`.
    pub fn stalwart_call(&self, calls: &str) -> String {
        let body = format!(
            r#"{{"using":["urn:ietf:params:jmap:core","urn:ietf:params:jmap:mail","urn:stalwart:jmap"],"methodCalls":{calls}}}"#
        );
        let login = base64::encode(format!("{}:{}", self.stalwart_admin, self.password).as_bytes());
        let mut stream = TcpStream::connect((self.host.as_str(), self.jmap.http))
            .unwrap_or_else(|e| panic!("Stalwart, port {}: {e}", self.jmap.http));
        stream
            .set_read_timeout(Some(PATIENCE))
            .expect("a timeout can be set");
        let request = format!(
            "POST /jmap/ HTTP/1.1\r\nHost: {}\r\nAuthorization: Basic {login}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.host,
            body.len()
        );
        let mut answer = Vec::new();
        stream
            .write_all(request.as_bytes())
            .and_then(|()| stream.read_to_end(&mut answer))
            .expect("the connection to Stalwart broke");
        let answer = String::from_utf8_lossy(&answer);
        match answer.split_once("\r\n\r\n") {
            Some((head, body)) if head.starts_with("HTTP/1.1 200") => body.to_owned(),
            _ => panic!(
                "Stalwart answered {}",
                answer.lines().next().unwrap_or("nothing")
            ),
        }
    }
}

fn unix_now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

/// What the clients of one user sent. See [`Testbed::record`].
#[derive(Debug, Clone)]
pub struct Recording {
    dir: PathBuf,
}

impl Recording {
    /// Everything received so far after signing in, one element per connection, oldest first.
    ///
    /// The server writes a line when it has read it, so wait for an answer to your last command
    /// before looking.
    pub fn sessions(&self) -> Vec<String> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", self.dir.display()))
            .map(|entry| entry.expect("a readable directory").path())
            .filter(|path| path.extension().is_some_and(|e| e == "in"))
            .collect();
        // Named after the time and the process.
        files.sort();
        files
            .iter()
            .map(|f| {
                String::from_utf8_lossy(&std::fs::read(f).expect("a readable recording"))
                    .into_owned()
            })
            .collect()
    }
}

/// Settings from the process environment or, for tests started without it, from `testbed/run/env`.
fn environment() -> Option<HashMap<String, String>> {
    let wanted = std::env::var("POSTRIDER_TESTBED").ok();
    if wanted.as_deref() == Some("0") {
        return None;
    }
    if std::env::var_os("POSTRIDER_TESTBED_HOST").is_some() {
        return Some(
            std::env::vars()
                .filter(|(k, _)| k.starts_with("POSTRIDER_TESTBED"))
                .collect(),
        );
    }
    let run = std::env::var_os("POSTRIDER_TESTBED_RUN").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("run"),
        PathBuf::from,
    );
    let file = run.join("env");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Asked for by the environment, so its absence is an error and not a reason to skip.
            assert!(
                wanted.is_none(),
                "POSTRIDER_TESTBED is set, but {} does not exist. Run testbed/up.",
                file.display()
            );
            return None;
        }
        Err(e) => panic!("cannot read {}: {e}", file.display()),
    };
    Some(
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
    )
}

/// Call `check` until it returns something, for up to `limit`. Panics if it never does.
pub fn wait_until<T>(limit: Duration, what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(
            start.elapsed() < limit,
            "waited {limit:?} in vain for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Lmtp {
    stream: BufReader<TcpStream>,
}

impl Lmtp {
    fn connect(host: &str, port: u16) -> Self {
        let stream =
            TcpStream::connect((host, port)).unwrap_or_else(|e| panic!("LMTP port {port}: {e}"));
        stream
            .set_read_timeout(Some(PATIENCE))
            .expect("a timeout can be set");
        stream.set_nodelay(true).expect("Nagle can be switched off");
        let mut lmtp = Self {
            stream: BufReader::new(stream),
        };
        lmtp.expect("the greeting", "220");
        lmtp.command("LHLO testbed.test", "250");
        lmtp
    }

    fn command(&mut self, line: &str, want: &str) {
        self.send(format!("{line}\r\n").as_bytes());
        self.expect(line, want);
    }

    fn data(&mut self, raw: &[u8]) {
        let mut out = Vec::with_capacity(raw.len() + 64);
        for line in raw.split_inclusive(|&b| b == b'\n') {
            if line.first() == Some(&b'.') {
                out.push(b'.');
            }
            out.extend_from_slice(line);
        }
        if !out.is_empty() && !out.ends_with(b"\r\n") {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b".\r\n");
        self.send(&out);
        self.expect("the message", "250");
    }

    fn send(&mut self, bytes: &[u8]) {
        self.stream
            .get_mut()
            .write_all(bytes)
            .expect("LMTP connection broke while sending");
    }

    fn expect(&mut self, after: &str, want: &str) {
        loop {
            let mut line = String::new();
            self.stream
                .read_line(&mut line)
                .expect("LMTP connection broke while waiting for a reply");
            assert!(
                line.starts_with(want),
                "LMTP server answered {:?} to {after}",
                line.trim_end()
            );
            if line.as_bytes().get(3) != Some(&b'-') {
                return;
            }
        }
    }
}
