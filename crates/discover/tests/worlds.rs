//! Discovery in worlds made of random servers, files and DNS records. Whatever is in there, no password
//! and no token goes to a stranger without a question.
//!
//! `POSTRIDER_ROUNDS` sets how many worlds there are at least.

mod common;

use common::{Certificate, Mail, Reply, Request, Speaks, World};
use futures_util::{StreamExt, stream};
use pr_discover::{SignInRequest, discover, known_host, start};
use pr_types::{
    AccountConfig, ErrorKind, Incoming, OAuthProvider, Outgoing, SignIn, TlsMode, api::Candidate,
};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

const JO: &str = "Jo.Doe@example.com";
const OWN_FILE: &str = "/mail/config-v1.1.xml";

fn file(imap: &str, smtp: &str) -> String {
    format!(
        "<clientConfig><emailProvider><incomingServer type='imap'><hostname>{imap}</hostname><port>993</port>
         <socketType>SSL</socketType></incomingServer><outgoingServer type='smtp'><hostname>{smtp}</hostname>
         <port>465</port><socketType>SSL</socketType></outgoingServer></emailProvider></clientConfig>"
    )
}

/// Small pseudo-random numbers, the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }

    fn of<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len())]
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

const HOME: [&str; 5] = [
    "example.com",
    "mail.example.com",
    "imap.example.com",
    "smtp.example.com",
    "box.example.com",
];
const FOREIGN: [&str; 7] = [
    "evil.test",
    "imap.evil.test",
    "mail.hoster.net",
    "hoster.net",
    "example.com.evil.test",
    "badexample.com",
    "xn--exmple-cua.com",
];
const WEB: [&str; 7] = [
    "example.com",
    "autoconfig.example.com",
    "ua-auto-config.example.com",
    "autodiscover.example.com",
    "mail.example.com",
    "autoconfig.thunderbird.net",
    "autoconfig.hoster.net",
];

fn any_host(dice: &mut Dice, careful: bool) -> &'static str {
    match dice.below(10) {
        _ if careful => dice.of(&HOME),
        0..4 => dice.of(&HOME),
        4..9 => dice.of(&FOREIGN),
        _ => dice.of(&[
            "imap.gmail.com",
            "outlook.office365.com",
            "imap.fastmail.com",
        ]),
    }
}

/// A reply, and the servers it names if it is a file with settings. Only servers of the domain know the
/// name, and those may well try to pass it on. A `careful` one names servers of the domain only.
fn any_reply(dice: &mut Dice, home: bool, careful: bool) -> (Reply, Vec<String>) {
    let name = if home { "Jo.Doe" } else { "" };
    let (a, b) = (any_host(dice, careful), any_host(dice, careful));
    let names = vec![a.to_owned(), b.to_owned()];
    match dice.below(12) {
        0..3 => (Reply::ok(file(a, b)), names),
        3 => any_user_agent_file(dice, careful),
        4 => (
            Reply::json(
                200,
                json!({ "Protocol": "EWS", "Url": format!("https://{a}/EWS/Exchange.asmx") }),
            ),
            names,
        ),
        5 => (
            Reply::redirect(&format!(
                "https://{}/x?emailaddress={name}@example.com&user={name}",
                any_host(dice, false)
            )),
            vec![],
        ),
        6 => {
            let name = name.to_lowercase();
            (
                Reply::redirect(&format!(
                    "https://{}{OWN_FILE}?e={name}%40example.com",
                    dice.of(&WEB)
                )),
                vec![],
            )
        }
        7 => (Reply::sign_in("Basic realm=x, Bearer, NTLM"), vec![]),
        8 => (Reply::ok("<html>Welcome</html>"), vec![]),
        9 | 10 => (Reply::new(500, "no"), vec![]),
        _ => (Reply::not_found(), vec![]),
    }
}

fn any_user_agent_file(dice: &mut Dice, careful: bool) -> (Reply, Vec<String>) {
    let mut names = [(); 4].map(|()| any_host(dice, careful));
    if dice.chance(50) {
        // Its own servers, and the service of somebody else.
        names = [
            dice.of(&HOME),
            dice.of(&HOME),
            dice.of(&HOME),
            dice.of(&FOREIGN),
        ];
    }
    let [imap, smtp, jmap, issuer] = names;
    let body = json!({
        "protocols": {
            "imap": { "host": imap }, "smtp": { "host": smtp }, "jmap": { "url": format!("https://{jmap}/.well-known/jmap") },
        },
        "authentication": { "oauth-public": { "issuer": format!("https://{issuer}") }, "password": dice.chance(50) },
    });
    (Reply::json(200, body), names.map(str::to_owned).into())
}

/// A sign-in service that works, and the servers that it lists as its own.
fn any_service(dice: &mut Dice, host: &str) -> (Reply, Vec<String>) {
    let listed: Vec<_> = (0..dice.below(3))
        .map(|_| any_host(dice, false).to_owned())
        .collect();
    let resources: Vec<_> = listed
        .iter()
        .map(|h| {
            if dice.chance(50) {
                format!("https://{h}/x")
            } else {
                h.clone()
            }
        })
        .collect();
    let mut body = json!({
        "issuer": format!("https://{host}"), "authorization_endpoint": format!("https://{}/a", any_host(dice, false)),
        "token_endpoint": format!("https://{host}/t"), "protected_resources": resources,
    });
    if dice.chance(70) {
        body["registration_endpoint"] = format!("https://{host}/register").into();
    }
    if dice.chance(90) {
        body["authorization_response_iss_parameter_supported"] = true.into();
    }
    (Reply::json(200, body), listed)
}

/// What the world contains that may be believed.
#[derive(Default)]
struct Truth {
    /// Servers that something believable names.
    vouched: HashSet<String>,
    /// The servers that each sign-in service lists.
    listed: HashMap<String, Vec<String>>,
}

/// A world with random servers, files and records.
fn any_world(seed: u64) -> (World, Truth) {
    let mut dice = Dice(seed);
    let world = World::new();
    let mut truth = Truth::default();
    // With so many files, nearly every server is named by one that may be believed. In every other
    // world those name no strangers, except where one signs in. So most strangers take a question.
    let careful = dice.chance(50);
    for host in HOME.iter().chain(&FOREIGN) {
        for (port, speaks) in [
            (993, Speaks::Imap),
            (143, Speaks::Imap),
            (465, Speaks::Smtp),
            (587, Speaks::Smtp),
            (995, Speaks::Pop3),
            (4190, Speaks::Sieve),
        ] {
            if !dice.chance(70) {
                continue;
            }
            let offers = match speaks {
                Speaks::Imap => dice.of(&[
                    "IMAP4rev1",
                    "IMAP4rev1 AUTH=XOAUTH2 AUTH=PLAIN",
                    "IMAP4rev1 LOGINDISABLED AUTH=OAUTHBEARER",
                ]),
                _ => dice.of(&[
                    "PLAIN",
                    "PLAIN XOAUTH2",
                    "PLAIN OAUTHBEARER",
                    "PLAIN LOGIN XOAUTH2",
                    "",
                ]),
            };
            let mail = Mail::new(speaks, offers);
            world.mail(
                host,
                port,
                if matches!(port, 143 | 587 | 4190) {
                    mail.start_tls()
                } else {
                    mail
                },
            );
            if dice.chance(10) {
                world.with_certificate(Certificate::SelfSigned);
            }
        }
    }
    for host in HOME.iter().chain(&FOREIGN).chain(&WEB) {
        if !dice.chance(70) {
            continue;
        }
        let home = host.ends_with("example.com") && *host != "badexample.com";
        let known: Vec<(String, Reply)> = [
            OWN_FILE,
            "/.well-known/autoconfig/mail/config-v1.1.xml",
            "/.well-known/user-agent-configuration.json",
            "/v1.1/example.com",
            // For the companies that may receive the mail. Not believed.
            "/v1.1/hoster.net",
            "/v1.1/evil.test",
            "/.well-known/jmap",
            "/autodiscover/autodiscover.json",
            "/autodiscover/autodiscover.xml",
            "/EWS/Exchange.asmx",
            "/.well-known/oauth-authorization-server",
            "/x",
        ]
        .into_iter()
        .map(|path| {
            if path.ends_with("oauth-authorization-server") && dice.chance(80) {
                let (reply, listed) = any_service(&mut dice, host);
                truth.listed.insert((*host).to_owned(), listed);
                return (path.to_owned(), reply);
            }
            if path == "/.well-known/jmap" && dice.chance(40) {
                return (path.to_owned(), Reply::sign_in("Bearer"));
            }
            let believed =
                home || *host == "autoconfig.thunderbird.net" && path == "/v1.1/example.com";
            let is_for_agents = path.contains("user-agent") && dice.chance(60);
            let (reply, names) = if is_for_agents {
                any_user_agent_file(&mut dice, careful && believed)
            } else {
                any_reply(&mut dice, home, careful && believed)
            };
            if believed {
                truth.vouched.extend(names);
            }
            (path.to_owned(), reply)
        })
        .chain([(
            "/register".to_owned(),
            Reply::json(201, json!({ "client_id": "x" })),
        )])
        .collect();
        let known = Arc::new(known);
        world.web(host, move |r: &Request| {
            known
                .iter()
                .find(|(path, _)| *path == r.path)
                .map_or_else(Reply::not_found, |(_, reply)| reply.clone())
        });
    }
    let usual = [
        ("_imaps", 993),
        ("_imap", 143),
        ("_pop3s", 995),
        ("_submissions", 465),
        ("_submission", 587),
        ("_jmap", 443),
        ("_sieve", 4190),
        ("_autodiscover", 443),
    ];
    // They are answered faster than anything else, so where there are many, little else is found.
    let many = dice.chance(40);
    for (service, port) in usual {
        if many && dice.chance(60) {
            let port = if dice.chance(80) { port } else { 993 };
            let name = format!("{service}._tcp.example.com");
            world.srv(&name, 1, any_host(&mut dice, false), port);
        }
    }
    if dice.chance(70) {
        world.mx("example.com", 1, any_host(&mut dice, false));
    }
    if dice.chance(20) {
        world.cname("autodiscover.example.com", "autodiscover.outlook.com");
    }
    if dice.chance(20) {
        world.txt("example.com", "v=spf1 include:_spf.google.com -all");
    }
    (world, truth)
}

fn hosts(config: &AccountConfig) -> Vec<String> {
    let of = |url: &str| url::Url::parse(url).unwrap().host_str().unwrap().to_owned();
    let mut all = match &config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => vec![server.host.clone()],
        Incoming::Jmap {
            session_url: url, ..
        }
        | Incoming::Ews { url, .. } => vec![of(url)],
        Incoming::Graph => vec!["graph.microsoft.com".into()],
    };
    if let Outgoing::Smtp { server } = &config.outgoing {
        all.push(server.host.clone());
    }
    all.extend(config.sieve.iter().map(|s| s.host.clone()));
    if let SignIn::Oauth {
        provider: OAuthProvider::Custom { issuer },
    } = &config.sign_in
    {
        all.push(of(issuer));
    }
    all
}

/// All servers are those of one provider in the table, and the MX may have chosen it.
fn is_from_the_table(c: &Candidate) -> bool {
    // Microsoft has an entry for companies and one for everybody else, with servers in common.
    let provider =
        |h: &String| known_host(h).map(|p| p.name().replace("Microsoft 365", "Outlook.com"));
    let providers: HashSet<_> = hosts(&c.config).iter().map(provider).collect();
    providers.len() == 1 && !providers.contains(&None)
}

/// The company behind a server in these worlds.
fn company(host: &str) -> &str {
    let dot = host.rmatch_indices('.').nth(1);
    dot.map_or(host, |(i, _)| &host[i + 1..])
}

/// Tokens go to servers of the company where one signs in, and elsewhere only if that company says so
/// or the user agrees. What needs no question can be started without one.
async fn check_tokens(world: &World, truth: &Truth, c: &Candidate) -> bool {
    let SignIn::Oauth {
        provider: OAuthProvider::Custom { issuer },
    } = &c.config.sign_in
    else {
        return false;
    };
    let service = issuer.strip_prefix("https://").unwrap();
    let listed = &truth.listed[service];
    for host in hosts(&c.config) {
        let related = company(&host) == company(service) || listed.contains(&host);
        assert!(
            related || c.unverified_hosts.contains(&host),
            "{host} gets a token of {service}: {c:?}"
        );
    }
    let net = world.net().await;
    let request = |confirmed| SignInRequest {
        email: JO,
        config: &c.config,
        aliases: &[],
        confirmed,
        clients: &[],
    };
    let result = start(&net, &request(&c.unverified_hosts)).await;
    let missing = result.as_ref().is_err_and(|e| e.kind == ErrorKind::Invalid);
    assert!(
        result.is_ok() || c.needs_client_id && missing,
        "{result:?} for {c:?}"
    );
    // The service itself can be unknown, but it does not get a token of somebody else.
    let strangers = c
        .unverified_hosts
        .iter()
        .any(|h| company(h) != company(service) && !listed.contains(h));
    let refused = start(&net, &request(&[]))
        .await
        .is_err_and(|e| e.kind == ErrorKind::Permission);
    assert!(refused || !strangers, "{c:?}");
    true
}

/// The user waits for it.
const LONGEST: Duration = Duration::from_secs(9);

/// How much there was to check.
#[derive(Debug, Default)]
struct Seen {
    worlds: u64,
    candidates: usize,
    /// With a question.
    warned: usize,
    /// Signing in with the browser.
    browsers: usize,
    /// Servers of the domain that a token of somebody else would go to.
    foreign: usize,
}

impl Seen {
    /// Otherwise the worlds would prove nothing.
    fn is_enough(&self) -> bool {
        self.candidates > 200 && self.warned > 30 && self.browsers > 30 && self.foreign > 5
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whatever_the_network_answers_no_password_or_token_goes_to_a_stranger_without_a_question() {
    let worlds = std::env::var("POSTRIDER_ROUNDS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(160);
    let mut seen = Seen::default();
    // On a busy machine many servers answer too late to be found. Then there are more worlds, and
    // fewer at a time.
    for at_once in [32, 16, 8] {
        visit(seen.worlds..seen.worlds + worlds, at_once, &mut seen).await;
        println!("{seen:?}");
        if seen.is_enough() {
            return;
        }
    }
    panic!("too little was found");
}

async fn visit(seeds: Range<u64>, at_once: usize, seen: &mut Seen) {
    let mut results = stream::iter(seeds)
        .map(|seed| async move {
            let (world, truth) = any_world(seed);
            let begin = Instant::now();
            let found = discover(&world.net().await, &world, JO, &[])
                .await
                .unwrap_or_else(|e| panic!("world {seed}: {e}"));
            let took = begin.elapsed();
            let mut by_browser = Vec::new();
            for c in &found.candidates {
                by_browser.push(check_tokens(&world, &truth, c).await);
            }
            (seed, world, truth, found, by_browser, took)
        })
        .buffer_unordered(at_once);
    while let Some((seed, world, truth, found, by_browser, took)) = results.next().await {
        seen.worlds += 1;
        if took >= LONGEST {
            // Many at a time can be too much for this computer. What counts is how long it takes by itself.
            let (world, _) = any_world(seed);
            let net = world.net().await;
            let begin = Instant::now();
            discover(&net, &world, JO, &[]).await.unwrap();
            let alone = begin.elapsed();
            assert!(
                alone < LONGEST,
                "world {seed} took {took:?}, and {alone:?} alone"
            );
        }
        assert!(
            !world
                .heard_outside("example.com")
                .to_lowercase()
                .contains("jo.doe"),
            "world {seed}: {}",
            world.heard_outside("example.com")
        );
        assert!(
            world.heard().iter().all(|h| h.line != "signs in"),
            "world {seed}"
        );
        let table = found.candidates.first().is_some_and(is_from_the_table);
        assert!(
            found.provider == "example.com" || table,
            "world {seed}: {}",
            found.provider
        );
        let labels: HashSet<_> = found.candidates.iter().map(|c| &c.label).collect();
        assert!(
            labels.len() == found.candidates.len() && labels.len() <= 8,
            "world {seed}: {labels:?}"
        );
        for (c, by_browser) in found.candidates.iter().zip(by_browser) {
            seen.candidates += 1;
            seen.warned += usize::from(!c.unverified_hosts.is_empty());
            seen.browsers += usize::from(by_browser);
            for host in hosts(&c.config) {
                let home = host == "example.com" || host.ends_with(".example.com");
                let asked = c.unverified_hosts.contains(&host);
                assert!(
                    home || truth.vouched.contains(&host) || asked || is_from_the_table(c),
                    "world {seed}: {host} in {c:?}"
                );
                assert!(
                    !home || !asked || by_browser,
                    "world {seed}: {host} is home"
                );
                seen.foreign += usize::from(home && asked);
            }
            if let Incoming::Imap { server } | Incoming::Pop3 { server, .. } = &c.config.incoming {
                assert_ne!(server.tls, TlsMode::None);
            }
            assert!(
                is_from_the_table(c) || c.hint.is_none() && c.help_url.is_none(),
                "world {seed}: {c:?}"
            );
        }
    }
}
