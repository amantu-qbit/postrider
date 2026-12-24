//! How long a search takes. What counts is how often it has to wait for a distant server, so the servers
//! are at a distance here. Run with `--nocapture` to see the numbers.

mod common;

use common::{Mail, Reply, Request, Speaks, World};
use pr_discover::discover;
use serde_json::json;
use std::{collections::HashSet, time::Duration};
use tokio::time::Instant;

const JO: &str = "jo@example.com";
/// Within a city, across a country, and over a mobile network or an ocean.
const ROUND_TRIPS: [u64; 3] = [10, 40, 150];

fn autoconfig(host: &str) -> String {
    let server = |kind: &str, of: &str, port: u16| {
        format!(
            "<{kind}Server type='{of}'><hostname>{host}</hostname><port>{port}</port>
             <socketType>SSL</socketType></{kind}Server>"
        )
    };
    format!(
        "<clientConfig><emailProvider>{}{}</emailProvider></clientConfig>",
        server("incoming", "imap", 993),
        server("outgoing", "smtp", 465)
    )
}

/// A domain with a website, as most are, and a database that does not know it.
fn usual() -> World {
    let world = World::new();
    world.web("example.com", |_| Reply::not_found());
    world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
    world
}

/// JMAP, IMAP and signing in with the browser on one server, like Stalwart.
fn modern(r: &Request) -> Reply {
    let at = |path: &str| format!("https://mail.example.com{path}");
    match r.path.as_str() {
        "/.well-known/user-agent-configuration.json" => {
            let server = json!({ "host": "mail.example.com" });
            let protocols =
                json!({ "jmap": { "url": at("/session") }, "imap": server, "submit": server });
            let sign_in = json!({ "oauth-public": { "issuer": at("") }, "password": true });
            Reply::json(
                200,
                json!({ "protocols": protocols, "authentication": sign_in }),
            )
        }
        "/.well-known/oauth-authorization-server" => Reply::json(
            200,
            json!({
                "issuer": at(""), "authorization_endpoint": at("/authorize"),
                "token_endpoint": at("/token"), "registration_endpoint": at("/register"),
                "authorization_response_iss_parameter_supported": true,
            }),
        ),
        "/session" => Reply::sign_in("Bearer, Basic"),
        _ => Reply::not_found(),
    }
}

fn exchange(r: &Request) -> Reply {
    let url = "https://owa.example.com/EWS/Exchange.asmx";
    match r.path.as_str() {
        "/autodiscover/autodiscover.json" => {
            Reply::json(200, json!({ "Protocol": "EWS", "Url": url }))
        }
        "/EWS/Exchange.asmx" | "/autodiscover/autodiscover.xml" => Reply::sign_in("NTLM"),
        _ => Reply::not_found(),
    }
}

/// The computer with the website ignores all other ports, as many do.
fn with_firewall() -> World {
    let world = usual();
    for port in [993, 143, 465, 587, 995, 110, 4190] {
        world.silent("example.com", port);
    }
    world
}

/// What is known about the domain, and how long the answer may take at most: in round trips, and in
/// milliseconds for servers that never answer.
fn cases() -> Vec<(&'static str, &'static str, World, u32, u64)> {
    let hosted = usual();
    hosted.mx("example.com", 1, "aspmx.l.google.com");

    let file = usual();
    file.page(
        "autoconfig.example.com",
        "/mail/config-v1.1.xml",
        &autoconfig("mail.hoster.net"),
    );
    file.mailbox("mail.hoster.net", "mail.hoster.net");

    let database = usual();
    database.page(
        "autoconfig.thunderbird.net",
        "/v1.1/example.com",
        &autoconfig("mail.hoster.net"),
    );
    database.mailbox("mail.hoster.net", "mail.hoster.net");

    let records = usual();
    records.srv("_imaps._tcp.example.com", 0, "mail.example.com", 993);
    records.srv("_submissions._tcp.example.com", 0, "mail.example.com", 465);
    records.mailbox("mail.example.com", "mail.example.com");

    let browser = usual();
    browser.web("ua-auto-config.example.com", modern);
    browser.web("mail.example.com", modern);
    browser.mail(
        "mail.example.com",
        993,
        Mail::new(Speaks::Imap, "IMAP4rev2 AUTH=OAUTHBEARER AUTH=PLAIN"),
    );
    browser.mail(
        "mail.example.com",
        465,
        Mail::new(Speaks::Smtp, "OAUTHBEARER PLAIN"),
    );

    let company = usual();
    company
        .web("autodiscover.example.com", exchange)
        .web("owa.example.com", exchange);

    let guess = usual();
    guess.mailbox("imap.example.com", "smtp.example.com");

    let behind = with_firewall();
    behind.mailbox("imap.example.com", "smtp.example.com");

    let hoster = usual();
    hoster.mx("example.com", 1, "mx.hoster.net");
    hoster.mailbox("imap.hoster.net", "smtp.hoster.net");

    vec![
        (
            "a provider in the table",
            "jo@gmail.com",
            World::new(),
            0,
            0,
        ),
        (
            "mail is hosted at a provider in the table",
            JO,
            hosted,
            1,
            0,
        ),
        (
            "the domain has a file, the servers are elsewhere",
            JO,
            file,
            10,
            0,
        ),
        ("the database knows the domain", JO, database, 10, 0),
        ("SRV records", JO, records, 7, 0),
        (
            "a server with JMAP and sign-in by browser",
            JO,
            browser,
            9,
            0,
        ),
        ("Exchange of a company", JO, company, 10, 0),
        ("only the usual names", JO, guess, 8, 0),
        (
            "the same, and the website ignores mail ports",
            JO,
            behind,
            8,
            0,
        ),
        ("only the usual names of the hoster", JO, hoster, 16, 0),
        ("nobody knows anything", JO, usual(), 17, 0),
        (
            "nobody knows, and the website ignores mail ports",
            JO,
            with_firewall(),
            0,
            4000,
        ),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answer_takes_a_few_round_trips() {
    println!(
        "{:<52}{:>9}{:>9}{:>9}   servers  lookups",
        "", "10 ms", "40 ms", "150 ms"
    );
    for (name, email, world, trips, waits) in cases() {
        let mut line = format!("{name:<52}");
        for ms in ROUND_TRIPS {
            let round_trip = Duration::from_millis(ms);
            world.far_away(round_trip).forget();
            let net = world.net().await;
            let begin = Instant::now();
            let found = discover(&net, &world, email, &[]).await.unwrap();
            let took = begin.elapsed();
            line += &format!("{:>6} ms", took.as_millis());
            assert_eq!(
                found.candidates.is_empty(),
                name.starts_with("nobody"),
                "{name}: {found:?}"
            );
            // The last part is for a computer that is busy with other tests.
            let limit = round_trip * trips + Duration::from_millis(waits + 1500);
            assert!(took < limit, "{name}: {took:?}");
        }
        let servers: HashSet<_> = world
            .heard()
            .into_iter()
            .map(|h| (h.host, h.port))
            .collect();
        println!("{line}{:>10}{:>9}", servers.len(), world.questions().len());
    }
}
