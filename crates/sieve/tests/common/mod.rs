//! What the tests of this crate have in common.

#![allow(dead_code, reason = "every test binary uses another part of this")]

pub mod fake;
pub mod model;

use pr_net::{NetContext, NetOptions};
use pr_sieve::{Action, Condition, Rule, SieveClient};
use pr_testbed::{Server, Testbed, User, imap::decode_name, wait_until};
use pr_types::{AuthMethod, Credential, ServerConfig, StaticCredential, TlsMode};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Small pseudo-random numbers, the same in every run.
pub struct Dice(pub u64);

impl Dice {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }

    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

/// A number from the environment, for looking further than usual.
pub fn number(name: &str, usual: u64) -> u64 {
    let value = std::env::var(name).ok();
    value.map_or(usual, |v| v.parse().expect("a number"))
}

pub fn net(tb: &Testbed) -> NetContext {
    NetContext::new(NetOptions {
        extra_roots: vec![tb.ca_der().to_vec().into()],
        ..NetOptions::default()
    })
    .unwrap()
}

pub fn net_without_testbed() -> NetContext {
    NetContext::new(NetOptions::default()).unwrap()
}

pub fn server(port: u16, tls: TlsMode, user: &str) -> ServerConfig {
    ServerConfig {
        host: "localhost".into(),
        port,
        tls,
        username: user.into(),
        auth: AuthMethod::Auto,
    }
}

/// The filters of a user on a real server.
pub fn client(tb: &Testbed, user: &User) -> SieveClient {
    let port = tb.ports(user.server).sieve.expect("a server with filters");
    let password = Credential::Password(user.password.clone().into());
    SieveClient::new(
        net(tb),
        server(port, TlsMode::StartTls, &user.name),
        Arc::new(StaticCredential(password)),
    )
}

/// The same server, but as if it knew these extensions only.
pub async fn weaker(tb: &Testbed, user: &User, extensions: &str) -> SieveClient {
    let target = tb
        .ports(user.server)
        .sieve_plain
        .expect("a port without encryption");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let line = format!("\"SIEVE\" \"{extensions}\"\r\n");
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = tokio::net::TcpStream::connect(("127.0.0.1", target))
                .await
                .unwrap();
            let line = line.clone();
            tokio::spawn(async move {
                let (mut from_client, mut to_client) = client.into_split();
                let (from_server, mut to_server) = server.into_split();
                let up = tokio::io::copy(&mut from_client, &mut to_server);
                let down = async {
                    let mut from_server = tokio::io::BufReader::new(from_server);
                    let mut said = Vec::new();
                    while from_server
                        .read_until(b'\n', &mut said)
                        .await
                        .is_ok_and(|n| n > 0)
                    {
                        if said.starts_with(b"\"SIEVE\" ") {
                            said = line.clone().into_bytes();
                        }
                        if to_client.write_all(&said).await.is_err() {
                            break;
                        }
                        said.clear();
                    }
                };
                tokio::select! { _ = up => (), () = down => () }
            });
        }
    });
    let password = Credential::Password(user.password.clone().into());
    let server = server(port, TlsMode::None, &user.name);
    SieveClient::new(net(tb), server, Arc::new(StaticCredential(password)))
}

/// The servers that have filters.
pub const SERVERS: [Server; 2] = [Server::Full, Server::Stalwart];

pub fn rule(id: &str, condition: Condition, actions: &[Action]) -> Rule {
    Rule {
        id: id.into(),
        name: format!("rule {id}"),
        condition,
        actions: actions.to_vec(),
        stop: false,
        source: format!("source of {id}"),
    }
}

/// A message whose identifier is `id@example.org`.
pub fn mail(id: &str, from: &str, to: &str, subject: &str) -> String {
    format!(
        "Message-ID: <{id}@example.org>\r\nDate: Wed, 23 Dec 2026 10:00:00 +0000\r\nFrom: {from}\r\n\
         To: {to}\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nHello.\r\n"
    )
}

/// Delivers a message in the name of somebody who can get a reply.
pub fn send(tb: &Testbed, from: &str, to: &User, raw: &str) {
    let stream = TcpStream::connect((tb.host(), tb.ports(to.server).lmtp)).unwrap();
    let mut server = BufReader::new(stream);
    let mut say = |line: &str, code: &str| {
        if !line.is_empty() {
            server.get_mut().write_all(line.as_bytes()).unwrap();
        }
        loop {
            let mut answer = String::new();
            server.read_line(&mut answer).unwrap();
            assert!(answer.starts_with(code), "{line}: {answer}");
            if answer.as_bytes()[3] == b' ' {
                break;
            }
        }
    };
    say("", "220");
    say("LHLO localhost\r\n", "250");
    say(&format!("MAIL FROM:<{from}>\r\n"), "250");
    say(&format!("RCPT TO:<{}>\r\n", to.name), "250");
    say("DATA\r\n", "354");
    say(&format!("{raw}.\r\n"), "250");
    say("QUIT\r\n", "221");
}

/// Where every message is, by the name `mail` gave it, with its flags. Waits until there are so
/// many, copies included.
pub fn places(
    tb: &Testbed,
    user: &User,
    count: usize,
) -> BTreeMap<String, Vec<(String, BTreeSet<String>)>> {
    let mut imap = tb.imap(user);
    wait_until(Duration::from_secs(20), "all messages", || {
        let mut places: BTreeMap<String, Vec<_>> = BTreeMap::new();
        for folder in imap.folders() {
            if folder.has_attribute("\\Noselect") {
                continue;
            }
            for message in imap.messages(&folder.name) {
                let id = message.message_id.unwrap_or_default();
                let id = id
                    .trim_matches(['<', '>'])
                    .trim_end_matches("@example.org")
                    .to_owned();
                // Dovecot notes with `$HasAttachment` and the like what it has seen.
                let is_ours = |f: &String| f != "\\Recent" && !f.starts_with('$');
                let flags = message.flags.into_iter().filter(is_ours).collect();
                places
                    .entry(id)
                    .or_default()
                    .push((decode_name(&folder.name), flags));
            }
        }
        places.values_mut().for_each(|p| p.sort());
        (places.values().map(Vec::len).sum::<usize>() >= count).then_some(places)
    })
}

/// The folders only.
pub fn folders(tb: &Testbed, user: &User, count: usize) -> BTreeMap<String, Vec<String>> {
    let places = places(tb, user, count).into_iter();
    places
        .map(|(id, places)| (id, places.into_iter().map(|(folder, _)| folder).collect()))
        .collect()
}
