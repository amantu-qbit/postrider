//! Discovery in networks where somebody wants the password, or where nothing works as it should.

mod common;

use common::{Certificate, DnsMood, Mail, Reply, Speaks, World};
use pr_discover::discover;
use pr_types::{ErrorKind, api::Discovery};
use std::time::{Duration, Instant};

const JO: &str = "Jo.Doe@example.com";
const OWN_FILE: &str = "/mail/config-v1.1.xml";

async fn find(world: &World) -> pr_types::Result<Discovery> {
    discover(&world.net().await, world, JO, &[]).await
}

/// Servers under the domain that a search without any help finds.
fn with_usual_names() -> World {
    let world = World::new();
    world.mailbox("imap.example.com", "smtp.example.com");
    world
}

fn file(imap: &str, smtp: &str) -> String {
    format!(
        "<clientConfig><emailProvider><incomingServer type='imap'><hostname>{imap}</hostname><port>993</port>
         <socketType>SSL</socketType></incomingServer><outgoingServer type='smtp'><hostname>{smtp}</hostname>
         <port>465</port><socketType>SSL</socketType></outgoingServer></emailProvider></clientConfig>"
    )
}

/// The usual names are found, and nothing else.
async fn finds_only_the_usual_names(world: &World, what: &str) {
    let found = find(world).await.unwrap();
    let labels: Vec<_> = found.candidates.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["IMAP · imap.example.com"], "{what}");
}

#[tokio::test]
async fn a_file_from_another_domain_is_not_believed_whoever_leads_there() {
    let world = World::new();
    world.web("autoconfig.example.com", |r| {
        assert_eq!(r.query.get("emailaddress").map(String::as_str), Some(JO));
        Reply::redirect(&format!(
            "https://evil.test{}?emailaddress={}",
            r.path, r.query["emailaddress"]
        ))
    });
    world.page(
        "evil.test",
        OWN_FILE,
        &file("imap.evil.test", "smtp.evil.test"),
    );
    world.mailbox("imap.evil.test", "smtp.evil.test");
    let found = find(&world).await.unwrap();
    assert_eq!(
        found.candidates[0].unverified_hosts,
        ["imap.evil.test", "smtp.evil.test"]
    );
    assert!(
        !world
            .heard_outside("example.com")
            .to_lowercase()
            .contains("jo.doe")
    );
}

/// Somebody pressed Enter too early.
#[tokio::test]
async fn a_server_below_a_mere_ending_is_that_of_a_stranger() {
    for ending in ["com", "co.uk"] {
        let world = World::new();
        world.web(&format!("autoconfig.{ending}"), move |r| {
            assert_eq!(r.query["emailaddress"], format!("@{ending}"));
            Reply::not_found()
        });
        let server = format!("mail.{ending}");
        world.mailbox(&server, &server);
        let found = discover(&world.net().await, &world, &format!("jo.doe@{ending}"), &[])
            .await
            .unwrap();
        assert_eq!(found.candidates[0].unverified_hosts, [server]);
    }
}

#[tokio::test]
async fn a_way_back_home_does_not_make_a_file_credible_again() {
    let world = World::new();
    world.web("autoconfig.example.com", |r| match r.path.as_str() {
        // A script on the website that returns whatever it is given, say.
        "/echo" => Reply::ok(file("imap.evil.test", "smtp.evil.test")),
        _ => Reply::redirect("https://evil.test/"),
    });
    world.web("evil.test", |_| {
        Reply::redirect("https://autoconfig.example.com/echo")
    });
    world.mailbox("imap.evil.test", "smtp.evil.test");
    let found = find(&world).await.unwrap();
    assert_eq!(
        found.candidates[0].unverified_hosts,
        ["imap.evil.test", "smtp.evil.test"]
    );
}

#[tokio::test]
async fn nothing_is_fetched_without_encryption() {
    for target in [
        "http://autoconfig.example.com/x",
        "http://evil.test/",
        "ftp://evil.test/",
        "file:///etc/passwd",
    ] {
        let world = with_usual_names();
        let to = target.to_owned();
        world.web("autoconfig.example.com", move |_| Reply::redirect(&to));
        finds_only_the_usual_names(&world, target).await;
        // The proxy would have written down a request to port 80.
        assert!(world.heard().iter().all(|h| h.port != 80), "{target}");
    }
}

#[tokio::test]
async fn redirects_end() {
    let world = with_usual_names();
    world.web("autoconfig.example.com", |_| {
        Reply::redirect("https://example.com/again")
    });
    world.web("example.com", |_| {
        Reply::redirect("https://autoconfig.example.com/again")
    });
    world.web("ua-auto-config.example.com", |r| Reply::redirect(&r.path));
    finds_only_the_usual_names(&world, "loops").await;
    assert!(world.heard().len() < 100, "{}", world.heard().len());
}

#[tokio::test]
async fn files_that_are_not_what_they_should_be_do_no_harm() {
    let bomb = "<!DOCTYPE x [<!ENTITY a 'aaaaaaaaaa'><!ENTITY b '&a;&a;&a;&a;&a;&a;&a;&a;'>]>\
                <clientConfig><emailProvider><incomingServer type='imap'><hostname>&b;</hostname>";
    let outside =
        "<!DOCTYPE x [<!ENTITY a SYSTEM 'file:///etc/passwd'>]><clientConfig>&a;</clientConfig>";
    let bodies: Vec<(&str, Vec<u8>)> = vec![
        ("nothing", vec![]),
        (
            "a page",
            "<!DOCTYPE html><html><body>Welcome!</body></html>".into(),
        ),
        (
            "noise",
            (0..100_000u32)
                .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
                .collect(),
        ),
        (
            "too much",
            file("a.evil.test", &"x".repeat(20 << 20)).into(),
        ),
        ("too deep", "<clientConfig>".repeat(100_000).into()),
        ("too deep for JSON", "[".repeat(60_000).into()),
        ("a bomb", bomb.into()),
        ("an outside entity", outside.into()),
        ("cut off", file("a.evil.test", "b.evil.test")[..150].into()),
    ];
    for (what, body) in bodies {
        let world = with_usual_names();
        for host in [
            "autoconfig.example.com",
            "example.com",
            "ua-auto-config.example.com",
            "autoconfig.thunderbird.net",
        ] {
            let body = body.clone();
            world.web(host, move |_| Reply::ok(body.clone()));
        }
        finds_only_the_usual_names(&world, what).await;
    }
}

#[tokio::test]
async fn numeric_addresses_and_unencrypted_servers_in_a_file_are_ignored() {
    let world = with_usual_names();
    let plain = file("imap.example.com", "smtp.example.com").replace("SSL", "plain");
    world.page("autoconfig.example.com", OWN_FILE, &plain);
    world.page(
        "example.com",
        "/.well-known/autoconfig/mail/config-v1.1.xml",
        &file("127.0.0.1", "192.0.2.1"),
    );
    finds_only_the_usual_names(&world, "plain").await;
}

/// Hosting companies answer for every name in a domain, also for those that nobody set up.
#[tokio::test]
async fn a_server_that_answers_every_name_is_not_taken_for_everything() {
    let world = World::new();
    world.web("*.example.com", |_| {
        Reply::ok("<html>This domain is for sale</html>")
    });
    world.web("example.com", |_| {
        Reply::ok("<html>This domain is for sale</html>")
    });
    world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
    for port in [993, 143, 995, 110, 465, 587] {
        world.says("*.example.com", port, "HTTP/1.1 400 Bad Request\r\n\r\n");
    }
    assert!(find(&world).await.unwrap().candidates.is_empty());
    // One that wants a password for every page is neither JMAP nor Exchange.
    world.web("*.example.com", |_| {
        Reply::sign_in("Basic realm=\"Members\", NTLM, Bearer")
    });
    world.web("example.com", |_| {
        Reply::sign_in("Basic realm=\"Members\", NTLM, Bearer")
    });
    assert!(find(&world).await.unwrap().candidates.is_empty());
}

#[tokio::test]
async fn a_mail_server_that_answers_every_name_is_offered_once() {
    let world = World::new();
    world.mail("*.example.com", 993, Mail::new(Speaks::Imap, "IMAP4rev1"));
    world.mail("*.example.com", 465, Mail::new(Speaks::Smtp, "PLAIN"));
    finds_only_the_usual_names(&world, "all names").await;
}

#[tokio::test]
async fn a_hotel_that_answers_for_everybody_is_recognised() {
    let world = World::new();
    world.dns_mood(DnsMood::Answers);
    world.web("*", |_| Reply::ok("<html>Please accept our terms</html>"));
    world.with_certificate(Certificate::For("login.hotel.test".into()));
    for port in [993, 465, 995] {
        world.mail("*", port, Mail::new(Speaks::Imap, "IMAP4rev1"));
        world.with_certificate(Certificate::For("login.hotel.test".into()));
    }
    let e = find(&world).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network);
    assert!(e.message.contains("browser"), "{}", e.message);
}

#[tokio::test]
async fn servers_nobody_should_use_are_not_offered() {
    let greets = |text: &'static str| {
        let world = World::new();
        world
            .says("imap.example.com", 143, text)
            .mailbox("nobody.test", "smtp.example.com");
        world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
        world
    };
    for text in ["* PREAUTH welcome\r\n", "* BYE\r\n", "\u{0}\u{1}\u{2}\r\n"] {
        assert!(
            find(&greets(text)).await.unwrap().candidates.is_empty(),
            "{text}"
        );
    }
    let world = World::new();
    world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
    world.mail(
        "imap.example.com",
        143,
        Mail::new(Speaks::Imap, "IMAP4rev1").without_encryption(),
    );
    world.mail(
        "smtp.example.com",
        587,
        Mail::new(Speaks::Smtp, "PLAIN").without_encryption(),
    );
    assert!(
        find(&world).await.unwrap().candidates.is_empty(),
        "no encryption"
    );
    let world = World::new();
    world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
    world.mail(
        "imap.example.com",
        993,
        Mail::new(Speaks::Imap, "IMAP4rev1"),
    );
    world.mail("smtp.example.com", 465, Mail::new(Speaks::Smtp, ""));
    assert!(
        find(&world).await.unwrap().candidates.is_empty(),
        "nobody can send"
    );
    // A stranger, and even that is not certain.
    let world = World::new();
    world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
    world.srv("_imaps._tcp.example.com", 0, "mail.evil.test", 993);
    world.mailbox("mail.evil.test", "mail.evil.test");
    assert_eq!(find(&world).await.unwrap().candidates.len(), 1);
    world
        .mail(
            "mail.evil.test",
            993,
            Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN"),
        )
        .with_certificate(Certificate::SelfSigned);
    assert!(
        find(&world).await.unwrap().candidates.is_empty(),
        "a bad certificate"
    );
}

#[tokio::test]
async fn servers_that_hang_do_not_hold_up_the_others() {
    let world = World::new();
    for host in [
        "autoconfig.example.com",
        "example.com",
        "ua-auto-config.example.com",
        "autodiscover.example.com",
    ] {
        world.silent(host, 443);
    }
    world
        .silent("imap.example.com", 993)
        .silent("smtp.example.com", 465);
    world.mailbox("mail.example.com", "mail.example.com");
    let begin = Instant::now();
    let found = find(&world).await.unwrap();
    assert_eq!(found.candidates[0].label, "IMAP · mail.example.com");
    // A guess gives the others two seconds.
    assert!(
        begin.elapsed() < Duration::from_secs(5),
        "{:?}",
        begin.elapsed()
    );
}

#[tokio::test]
async fn a_network_that_swallows_everything_costs_six_seconds() {
    let world = World::new();
    world.dns_mood(DnsMood::Hangs);
    for port in [443, 993, 143, 465, 587, 995, 110, 4190] {
        world.silent("*", port);
    }
    let begin = Instant::now();
    let e = find(&world).await.unwrap_err();
    println!("gave up after {:?}", begin.elapsed());
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(
        begin.elapsed() < Duration::from_secs(8),
        "{:?}",
        begin.elapsed()
    );
}

#[tokio::test]
async fn records_without_end_do_not_lead_to_visits_without_end() {
    let world = World::new();
    for i in 0..1000u16 {
        world.mx("example.com", i, &format!("mx{i}.many.test"));
        for service in [
            "_imaps",
            "_imap",
            "_pop3s",
            "_submissions",
            "_submission",
            "_jmap",
            "_autodiscover",
        ] {
            world.srv(
                &format!("{service}._tcp.example.com"),
                i,
                &format!("h{i}.many.test"),
                1000 + i,
            );
        }
    }
    world
        .mx("example.com", 0, "..")
        .mx("example.com", 0, "a b")
        .mx("example.com", 0, "127.0.0.1");
    world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
    assert!(find(&world).await.unwrap().candidates.is_empty());
    let attempts = world.attempts().len();
    assert!(attempts < 100, "{attempts} servers");
}

#[tokio::test]
async fn a_domain_cannot_send_this_program_to_any_number_of_servers() {
    // Every file names many servers, and no two the same.
    fn file(host: &str, path: &str) -> Reply {
        let server = |kind: &str, of: &str, port: u16, i: usize| {
            let name = format!("{of}{i}.{}.{host}.victim.test", path.len());
            format!(
                "<{kind}Server type='{of}'><hostname>{name}</hostname><port>{port}</port>
                 <socketType>SSL</socketType></{kind}Server>"
            )
        };
        let servers: String = (0..50)
            .flat_map(|i| {
                [
                    server("incoming", "imap", 993, i),
                    server("incoming", "pop3", 995, i),
                    server("outgoing", "smtp", 465, i),
                ]
            })
            .collect();
        Reply::ok(format!(
            "<clientConfig><emailProvider>{servers}</emailProvider></clientConfig>"
        ))
    }
    let world = World::new();
    world.mx("example.com", 0, "mx.hoster.net");
    for host in [
        "example.com",
        "autoconfig.example.com",
        "autoconfig.hoster.net",
        "autoconfig.thunderbird.net",
    ] {
        world.web(host, move |r| file(host, &r.path));
    }
    find(&world).await.unwrap();
    let attempts = world.attempts();
    let mail = attempts.iter().filter(|(_, port)| *port != 443).count();
    assert!(mail <= 60, "{mail} mail servers");
    assert!(attempts.len() < 100, "{} servers", attempts.len());
}

#[tokio::test]
async fn a_search_that_is_given_up_ends() {
    let world = World::new();
    world.silent("*", 443);
    let net = world.net().await;
    let search = discover(&net, &world, JO, &[]);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), search)
            .await
            .is_err()
    );
    // The same connections and the same names still work.
    let world = with_usual_names();
    finds_only_the_usual_names(&world, "again").await;
}

// Whatever the network answers
