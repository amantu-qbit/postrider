//! A ManageSieve server that does what it is told, and misbehaves when that is wanted.

use super::{net_without_testbed, server};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use pr_sieve::SieveClient;
use pr_types::{Credential, CredentialSource, StaticCredential, TlsMode};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

pub const EVERYTHING: &str = "fileinto copy imap4flags variables regex mailbox include vacation \
                              date relational body mime envelope";

/// What the server holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scripts {
    pub scripts: BTreeMap<String, String>,
    pub active: Option<String>,
}

/// How it behaves.
#[derive(Clone)]
pub struct Manners {
    pub extensions: String,
    /// Bytes per packet.
    pub piece: usize,
    /// It hangs up after it has said so many bytes, over all connections.
    pub silent_after: Option<usize>,
    /// It hangs up after it has heard so many bytes.
    pub deaf_after: Option<usize>,
    /// Other answers to commands that begin like this. `{}` is what it would have said. After an
    /// answer that does not end with a line break it hangs up.
    pub answers: Vec<(String, Vec<u8>)>,
    /// Scripts that contain this are refused, with the number of the line.
    pub dislikes: Option<String>,
    pub starttls: bool,
    /// The only token it accepts. Otherwise the password is `secret`.
    pub token: Option<String>,
}

impl Default for Manners {
    fn default() -> Self {
        Self {
            extensions: EVERYTHING.into(),
            piece: usize::MAX,
            silent_after: None,
            deaf_after: None,
            answers: Vec::new(),
            dislikes: None,
            starttls: false,
            token: None,
        }
    }
}

#[derive(Clone)]
pub struct Fake {
    pub port: u16,
    pub state: Arc<Mutex<Scripts>>,
    pub manners: Arc<Mutex<Manners>>,
    /// Commands it has got, without what follows the first word.
    pub heard: Arc<Mutex<Vec<String>>>,
    /// Bytes said and heard.
    pub bytes: Arc<Mutex<(usize, usize)>>,
}

impl Fake {
    pub async fn start(manners: Manners) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = Self {
            port: listener.local_addr().unwrap().port(),
            state: Arc::default(),
            manners: Arc::new(Mutex::new(manners)),
            heard: Arc::default(),
            bytes: Arc::default(),
        };
        let this = fake.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut session = Session {
                    stream: BufReader::new(stream),
                    fake: this.clone(),
                };
                tokio::spawn(async move { session.run().await });
            }
        });
        fake
    }

    pub fn put(&self, name: &str, script: &str, active: bool) {
        let mut state = self.state.lock().unwrap();
        state.scripts.insert(name.into(), script.into());
        if active {
            state.active = Some(name.into());
        }
    }

    pub fn scripts(&self) -> Scripts {
        self.state.lock().unwrap().clone()
    }

    pub fn change(&self, change: impl FnOnce(&mut Manners)) {
        change(&mut self.manners.lock().unwrap());
        *self.bytes.lock().unwrap() = (0, 0);
    }

    pub fn client(&self) -> SieveClient {
        let password = Credential::Password("secret".into());
        self.client_with(TlsMode::None, Arc::new(StaticCredential(password)))
    }

    pub fn client_with(&self, tls: TlsMode, credentials: Arc<dyn CredentialSource>) -> SieveClient {
        SieveClient::new(
            net_without_testbed(),
            server(self.port, tls, "me"),
            credentials,
        )
    }
}

struct Session {
    stream: BufReader<TcpStream>,
    fake: Fake,
}

impl Session {
    fn manners(&self) -> Manners {
        self.fake.manners.lock().unwrap().clone()
    }

    /// `None` ends the session.
    async fn say(&mut self, command: &str, answer: &str) -> Option<()> {
        let manners = self.manners();
        let answer = manners
            .answers
            .iter()
            .find(|(c, _)| command.starts_with(c))
            .map_or_else(
                || answer.as_bytes().to_vec(),
                |(_, other)| match other.windows(2).position(|w| w == b"{}") {
                    Some(at) => [&other[..at], answer.as_bytes(), &other[at + 2..]].concat(),
                    None => other.clone(),
                },
            );
        for piece in answer.chunks(manners.piece) {
            let room = {
                let mut bytes = self.fake.bytes.lock().unwrap();
                let room = manners
                    .silent_after
                    .map_or(piece.len(), |n| n.saturating_sub(bytes.0));
                bytes.0 += piece.len();
                room.min(piece.len())
            };
            self.stream.get_mut().write_all(&piece[..room]).await.ok()?;
            self.stream.get_mut().flush().await.ok()?;
            if room < piece.len() {
                return None;
            }
            if manners.piece < 100 {
                tokio::task::yield_now().await;
            }
        }
        (answer.is_empty() || answer.ends_with(b"\n")).then_some(())
    }

    fn count(&self, heard: usize) -> Option<()> {
        let limit = self.manners().deaf_after;
        let mut bytes = self.fake.bytes.lock().unwrap();
        bytes.1 += heard;
        limit.is_none_or(|n| bytes.1 <= n).then_some(())
    }

    async fn line(&mut self) -> Option<String> {
        let mut line = String::new();
        let n = self.stream.read_line(&mut line).await.ok()?;
        self.count(n)?;
        (n > 0).then_some(line)
    }

    /// The strings of a command.
    async fn strings(&mut self, mut rest: String) -> Option<Vec<String>> {
        let mut strings = Vec::new();
        loop {
            let text = rest.trim_start_matches(' ').to_owned();
            if text.trim().is_empty() {
                return Some(strings);
            }
            if let Some(quoted) = text.strip_prefix('"') {
                let (mut string, mut escaped, mut end) = (String::new(), false, None);
                for (at, c) in quoted.char_indices() {
                    match c {
                        _ if escaped => {
                            string.push(c);
                            escaped = false;
                        }
                        '\\' => escaped = true,
                        '"' => {
                            end = Some(at + 1);
                            break;
                        }
                        c => string.push(c),
                    }
                }
                strings.push(string);
                rest = quoted[end.expect("a closing quote")..].to_owned();
            } else {
                let length = text
                    .trim_end()
                    .strip_prefix('{')?
                    .strip_suffix("+}")?
                    .parse()
                    .ok()?;
                let mut literal = vec![0; length];
                self.stream.read_exact(&mut literal).await.ok()?;
                self.count(length)?;
                strings.push(String::from_utf8(literal).ok()?);
                rest = self.line().await?;
            }
        }
    }

    fn capabilities(&self) -> String {
        let manners = self.manners();
        let starttls = if manners.starttls {
            "\"STARTTLS\"\r\n"
        } else {
            ""
        };
        let sasl = if manners.token.is_some() {
            "OAUTHBEARER"
        } else {
            "PLAIN"
        };
        format!(
            "\"IMPLEMENTATION\" \"Fake\"\r\n\"SIEVE\" \"{}\"\r\n\"SASL\" \"{sasl}\"\r\n{starttls}\
             \"VERSION\" \"1.0\"\r\nOK\r\n",
            manners.extensions
        )
    }

    async fn run(&mut self) -> Option<()> {
        let greeting = self.capabilities();
        self.say("GREETING", &greeting).await?;
        loop {
            let line = self.line().await?;
            let (command, rest) = line.split_once([' ', '\r']).unwrap_or((&line, ""));
            let command = command.to_ascii_uppercase();
            self.fake.heard.lock().unwrap().push(command.clone());
            let strings = self
                .strings(rest.trim_start_matches('\n').to_owned())
                .await?;
            let is_other = |(c, a): &(String, Vec<u8>)| {
                command.starts_with(c) && !a.windows(2).any(|w| w == b"{}")
            };
            // Whoever answers something else has not done it either.
            let answer = match self.manners().answers.iter().any(is_other) {
                true => String::new(),
                false => self.answer(&command, &strings),
            };
            self.say(&command, &answer).await?;
            if command == "LOGOUT" {
                return None;
            }
        }
    }

    fn answer(&self, command: &str, strings: &[String]) -> String {
        let manners = self.manners();
        let mut state = self.fake.state.lock().unwrap();
        let name = strings.first().cloned().unwrap_or_default();
        let missing = || "NO (NONEXISTENT) \"no such script\"\r\n".to_owned();
        match command {
            "CAPABILITY" => {
                drop(state);
                self.capabilities()
            }
            "AUTHENTICATE" => {
                let sent = String::from_utf8(STANDARD.decode(&strings[1]).unwrap()).unwrap();
                let is_right = match &manners.token {
                    Some(token) => sent.contains(&format!("auth=Bearer {token}\u{1}")),
                    None => sent == "\0me\0secret",
                };
                if is_right {
                    "OK\r\n".into()
                } else {
                    "NO \"wrong\"\r\n".into()
                }
            }
            "LISTSCRIPTS" => {
                let list = state.scripts.keys().map(|name| {
                    let active = if state.active.as_ref() == Some(name) {
                        " ACTIVE"
                    } else {
                        ""
                    };
                    format!("\"{name}\"{active}\r\n")
                });
                list.collect::<String>() + "OK\r\n"
            }
            "GETSCRIPT" => state.scripts.get(&name).map_or_else(missing, |script| {
                format!("{{{}}}\r\n{script}\r\nOK\r\n", script.len())
            }),
            "PUTSCRIPT" | "CHECKSCRIPT" => {
                let script = strings.last().unwrap();
                let bad = |l: &str| {
                    let bad = manners.dislikes.as_ref();
                    !l.starts_with('#') && bad.is_some_and(|b| l.contains(b.as_str()))
                };
                if let Some(line) = script.lines().position(bad) {
                    let words = format!("script: line {}: error: I do not like this", line + 1);
                    return format!("NO {{{}}}\r\n{words}\r\n", words.len());
                }
                if command == "PUTSCRIPT" {
                    state.scripts.insert(name, script.clone());
                }
                "OK\r\n".into()
            }
            "SETACTIVE" if name.is_empty() => {
                state.active = None;
                "OK\r\n".into()
            }
            "SETACTIVE" if !state.scripts.contains_key(&name) => missing(),
            "SETACTIVE" => {
                state.active = Some(name);
                "OK\r\n".into()
            }
            "DELETESCRIPT" if state.active.as_ref() == Some(&name) => {
                "NO (ACTIVE) \"in use\"\r\n".into()
            }
            "DELETESCRIPT" => match state.scripts.remove(&name) {
                Some(_) => "OK\r\n".into(),
                None => missing(),
            },
            "STARTTLS" | "LOGOUT" => "OK\r\n".into(),
            _ => "NO \"unknown command\"\r\n".into(),
        }
    }
}
