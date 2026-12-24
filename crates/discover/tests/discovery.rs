//! Discovery against servers that mean well.

mod common;

use common::{Certificate, DnsMood, Mail, Reply, Request, Speaks, World};
use pr_discover::{Dns, SystemDns, discover};
use pr_types::{
    Error, ErrorKind, Incoming, OAuthProvider, Outgoing, Result, SignIn, TlsMode,
    api::{Candidate, Discovery, DiscoverySource, OAuthClient},
};
use serde_json::json;
use std::time::{Duration, Instant};

const JO: &str = "Jo.Doe@example.com";

async fn find(world: &World) -> Discovery {
    discover(&world.net().await, world, JO, &[]).await.unwrap()
}

fn labels(found: &Discovery) -> Vec<&str> {
    found.candidates.iter().map(|c| c.label.as_str()).collect()
}

/// Host, port and encryption for receiving and sending.
fn servers(c: &Candidate) -> [(String, u16, TlsMode); 2] {
    let (Incoming::Imap { server: i } | Incoming::Pop3 { server: i, .. }) = &c.config.incoming
    else {
        panic!("{:?}", c.config.incoming)
    };
    let Outgoing::Smtp { server: o } = &c.config.outgoing else {
        panic!("{:?}", c.config.outgoing)
    };
    [i, o].map(|s| (s.host.clone(), s.port, s.tls))
}

fn autoconfig(imap: &str, smtp: &str) -> String {
    format!(
        "<?xml version='1.0'?><clientConfig version='1.1'><emailProvider id='x'>
         <incomingServer type='imap'><hostname>{imap}</hostname><port>993</port><socketType>SSL</socketType>
         <username>%EMAILADDRESS%</username><authentication>password-cleartext</authentication></incomingServer>
         <outgoingServer type='smtp'><hostname>{smtp}</hostname><port>465</port><socketType>SSL</socketType>
         <username>%EMAILADDRESS%</username><authentication>password-cleartext</authentication></outgoingServer>
         </emailProvider></clientConfig>"
    )
}

#[tokio::test]
async fn a_provider_in_the_table_needs_no_question() {
    let world = World::new();
    let net = world.net().await;
    let begin = Instant::now();
    let found = discover(&net, &world, "jo@gmail.com", &[]).await.unwrap();
    // Less than the shortest wait for a better answer.
    assert!(
        begin.elapsed() < Duration::from_millis(400),
        "{:?}",
        begin.elapsed()
    );
    assert_eq!(found.provider, "Google");
    assert_eq!(
        labels(&found),
        [
            "Sign in with Google",
            "IMAP with an app password",
            "POP3 with an app password"
        ]
    );
    // Signing in with the browser stays first, and says what it lacks.
    assert!(found.candidates[0].needs_client_id && !found.candidates[1].needs_client_id);
    assert!(world.heard().is_empty() && world.questions().is_empty());
    let client = OAuthClient {
        provider: OAuthProvider::Google,
        client_id: "x".into(),
        client_secret: None,
    };
    let found = discover(&net, &world, "jo@gmail.com", &[client])
        .await
        .unwrap();
    assert!(!found.candidates[0].needs_client_id);
}

#[tokio::test]
async fn a_provider_without_access_is_named_at_once() {
    let world = World::new();
    let e = discover(&world.net().await, &world, "jo@tuta.com", &[])
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    // The same for a domain of one's own there.
    world.mx("example.com", 10, "mail.tutanota.de");
    let e = discover(&world.net().await, &world, JO, &[])
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
}

#[tokio::test]
async fn the_mx_leads_to_the_provider_that_hosts_the_domain() {
    let world = World::new();
    world.mx("example.com", 1, "ASPMX.L.GOOGLE.COM.").mx(
        "example.com",
        5,
        "alt1.aspmx.l.google.com",
    );
    // What the company that hosts the website says does not matter then.
    world.page(
        "autoconfig.example.com",
        "/mail/config-v1.1.xml",
        &autoconfig("imap.webhoster.net", "smtp.webhoster.net"),
    );
    world.mailbox("imap.webhoster.net", "smtp.webhoster.net");
    let mut found = find(&world).await;
    for mood in [DnsMood::Slow, DnsMood::Answers] {
        assert_eq!(found.provider, "Google Workspace");
        assert_eq!(labels(&found)[0], "Sign in with Google");
        assert!(
            found
                .candidates
                .iter()
                .all(|c| c.unverified_hosts.is_empty() && c.source == DiscoverySource::BuiltIn)
        );
        // Also if that has long been found when the name server answers.
        world.dns_mood(mood);
        found = find(&world).await;
    }
    let Incoming::Imap { server } = &found.candidates[1].config.incoming else {
        panic!()
    };
    assert_eq!(
        (server.host.as_str(), server.username.as_str()),
        ("imap.gmail.com", JO)
    );
}

#[tokio::test]
async fn the_domains_own_file_is_believed_also_about_servers_elsewhere() {
    let world = World::new();
    world.page(
        "autoconfig.example.com",
        "/mail/config-v1.1.xml",
        &autoconfig("mail.hoster.net", "relay.hoster.net"),
    );
    world.mailbox("mail.hoster.net", "relay.hoster.net");
    let found = find(&world).await;
    assert_eq!(
        (found.provider.as_str(), labels(&found)),
        ("example.com", vec!["IMAP · mail.hoster.net"])
    );
    let c = &found.candidates[0];
    assert_eq!(c.source, DiscoverySource::Provider);
    assert_eq!(c.config.sign_in, SignIn::Password);
    assert!(c.unverified_hosts.is_empty());
    assert_eq!(
        servers(c)[1],
        ("relay.hoster.net".into(), 465, TlsMode::Implicit)
    );
}

#[tokio::test]
async fn each_address_for_a_file_is_tried() {
    for (host, path) in [
        ("autoconfig.example.com", "/mail/config-v1.1.xml"),
        (
            "autoconfig.example.com",
            "/.well-known/client-autoconfig.xml",
        ),
        (
            "example.com",
            "/.well-known/autoconfig/mail/config-v1.1.xml",
        ),
    ] {
        let world = World::new();
        world
            .page(host, path, &autoconfig("a.hoster.net", "b.hoster.net"))
            .mailbox("a.hoster.net", "b.hoster.net");
        assert_eq!(
            labels(&find(&world).await),
            ["IMAP · a.hoster.net"],
            "{host}{path}"
        );
    }
}

#[tokio::test]
async fn the_database_is_believed_and_hears_only_the_domain() {
    let world = World::new();
    world.page(
        "autoconfig.thunderbird.net",
        "/v1.1/example.com",
        &autoconfig("mail.hoster.net", "mail.hoster.net"),
    );
    world.mailbox("mail.hoster.net", "mail.hoster.net");
    let found = find(&world).await;
    assert_eq!(found.candidates[0].source, DiscoverySource::IspDatabase);
    assert!(found.candidates[0].unverified_hosts.is_empty());
    assert!(
        !world
            .heard_outside("example.com")
            .to_lowercase()
            .contains("jo.doe")
    );
}

#[tokio::test]
async fn a_file_that_names_a_provider_in_the_table_leads_to_its_settings() {
    let world = World::new();
    world.page(
        "autoconfig.example.com",
        "/mail/config-v1.1.xml",
        &autoconfig("imap.fastmail.com", "smtp.fastmail.com"),
    );
    let found = find(&world).await;
    assert_eq!(found.provider, "Fastmail");
    assert!(matches!(
        found.candidates[0].config.incoming,
        Incoming::Jmap { .. }
    ));
    assert!(
        found
            .candidates
            .iter()
            .all(|c| c.unverified_hosts.is_empty() && c.source == DiscoverySource::Provider)
    );
}

#[tokio::test]
async fn service_records_under_the_domain_need_no_question_to_the_user() {
    let world = World::new();
    world.srv("_imaps._tcp.example.com", 10, "mx.example.com", 1993);
    world.srv("_submissions._tcp.example.com", 10, "mx.example.com", 1465);
    world.srv("_sieve._tcp.example.com", 10, "mx.example.com", 1190);
    world.mail(
        "mx.example.com",
        1993,
        Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN"),
    );
    world.mail("mx.example.com", 1465, Mail::new(Speaks::Smtp, "PLAIN"));
    world.mail(
        "mx.example.com",
        1190,
        Mail::new(Speaks::Sieve, "PLAIN").start_tls(),
    );
    let found = find(&world).await;
    let c = &found.candidates[0];
    assert_eq!(
        (c.source, c.unverified_hosts.len()),
        (DiscoverySource::Dns, 0)
    );
    assert_eq!(servers(c).map(|s| s.1), [1993, 1465]);
    assert_eq!(
        c.config.sieve.as_ref().map(|s| (s.port, s.tls)),
        Some((1190, TlsMode::StartTls))
    );
}

#[tokio::test]
async fn service_records_that_lead_elsewhere_are_shown_to_the_user() {
    let world = World::new();
    world.srv("_imaps._tcp.example.com", 10, "imap.hoster.net", 993);
    world.srv("_submission._tcp.example.com", 10, "smtp.hoster.net", 587);
    // "." means that the service is not offered.
    world.srv("_pop3s._tcp.example.com", 0, "", 0);
    world.mail("imap.hoster.net", 993, Mail::new(Speaks::Imap, "IMAP4rev1"));
    world.mail(
        "smtp.hoster.net",
        587,
        Mail::new(Speaks::Smtp, "PLAIN").start_tls(),
    );
    let found = find(&world).await;
    assert_eq!(
        found.candidates[0].unverified_hosts,
        ["imap.hoster.net", "smtp.hoster.net"]
    );
    assert_eq!(servers(&found.candidates[0])[1].2, TlsMode::StartTls);
}

#[tokio::test]
async fn a_server_of_the_domain_is_left_if_the_user_does_not_know_the_other_one() {
    let world = World::new();
    world.srv("_imaps._tcp.example.com", 0, "mail.hoster.net", 993);
    world.mailbox("mail.hoster.net", "mail.hoster.net");
    world.mailbox("imap.example.com", "smtp.example.com");
    // Also if everybody else has answered before it.
    let slow = Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN").slow(Duration::from_millis(100));
    world.mail("imap.example.com", 993, slow);
    let found = find(&world).await;
    assert_eq!(
        labels(&found),
        ["IMAP · mail.hoster.net", "IMAP · imap.example.com"]
    );
    let questions: Vec<_> = found
        .candidates
        .iter()
        .map(|c| c.unverified_hosts.len())
        .collect();
    assert_eq!(questions, [1, 0]);
}

#[tokio::test]
async fn a_guess_adds_nothing_to_what_the_domain_says() {
    let world = World::new();
    world.srv("_imaps._tcp.example.com", 0, "box.example.com", 993);
    world.mailbox("box.example.com", "box.example.com");
    world.mailbox("imap.example.com", "smtp.example.com");
    assert_eq!(labels(&find(&world).await), ["IMAP · box.example.com"]);
}

#[tokio::test]
async fn the_record_with_the_lowest_priority_goes_first() {
    let world = World::new();
    world.srv("_imaps._tcp.example.com", 20, "second.example.com", 993);
    world.srv("_imaps._tcp.example.com", 10, "first.example.com", 993);
    world
        .mailbox("first.example.com", "smtp.example.com")
        .mailbox("second.example.com", "smtp.example.com");
    assert_eq!(labels(&find(&world).await)[0], "IMAP · first.example.com");
    // And the second is there for when the first is down.
    let world = World::new();
    world.srv("_imaps._tcp.example.com", 20, "second.example.com", 993);
    world.srv("_imaps._tcp.example.com", 10, "first.example.com", 993);
    world.mailbox("second.example.com", "smtp.example.com");
    assert_eq!(labels(&find(&world).await)[0], "IMAP · second.example.com");
}

fn session(host: &str) -> Reply {
    Reply::json(
        200,
        json!({
            "capabilities": { "urn:ietf:params:jmap:core": {} }, "accounts": {}, "apiUrl": format!("https://{host}/api"),
        }),
    )
}

/// A JMAP server that wants to know who asks.
fn jmap(how: &'static str) -> impl Fn(&Request) -> Reply {
    move |r| match r.path.as_str() {
        "/.well-known/jmap" => Reply::redirect("/session"),
        "/session" if r.headers.contains_key("authorization") => session(&r.host),
        "/session" => Reply::sign_in(how),
        _ => Reply::not_found(),
    }
}

#[tokio::test]
async fn jmap_is_found_at_its_well_known_address_and_preferred() {
    let world = World::new();
    world
        .web(
            "mail.example.com",
            jmap("Bearer realm=\"x\", Basic realm=\"x\""),
        )
        .mailbox("imap.example.com", "smtp.example.com");
    let found = find(&world).await;
    let c = &found.candidates[0];
    assert_eq!(
        (c.label.as_str(), c.source),
        ("JMAP · mail.example.com", DiscoverySource::JmapWellKnown)
    );
    let Incoming::Jmap {
        session_url,
        username,
    } = &c.config.incoming
    else {
        panic!()
    };
    assert_eq!(
        (session_url.as_str(), username.as_str()),
        ("https://mail.example.com/session", JO)
    );
    assert!(matches!(c.config.outgoing, Outgoing::SameAsIncoming) && c.unverified_hosts.is_empty());
}

#[tokio::test]
async fn a_jmap_server_that_takes_only_tokens_gets_one() {
    let world = World::new();
    world.web("example.com", jmap("Bearer"));
    let found = find(&world).await;
    assert_eq!(labels(&found), ["JMAP with an API token"]);
    assert_eq!(found.candidates[0].config.sign_in, SignIn::ApiToken);
}

#[tokio::test]
async fn a_jmap_server_may_not_say_how_one_signs_in() {
    let world = World::new();
    // It gives everybody a session, and strangers an empty one, as Stalwart does.
    world.web("example.com", |r| match r.path.as_str() {
        "/.well-known/jmap" => session("example.com"),
        _ => issuer("example.com", true)(r),
    });
    assert_eq!(
        labels(&find(&world).await),
        ["JMAP · example.com", "JMAP, signing in at example.com"]
    );
}

#[tokio::test]
async fn a_jmap_server_on_another_domain_is_shown_to_the_user() {
    let world = World::new();
    world.web("example.com", |r| match r.path.as_str() {
        "/.well-known/jmap" => Reply::redirect("https://jmap.hoster.net/.well-known/jmap"),
        _ => Reply::not_found(),
    });
    world.web("jmap.hoster.net", jmap("Basic realm=x"));
    let found = find(&world).await;
    assert_eq!(found.candidates[0].unverified_hosts, ["jmap.hoster.net"]);
}

/// The file for user agents, for servers named `host`.
fn user_agent_file(host: &str, issuer: Option<&str>) -> String {
    let server = json!({ "host": host });
    json!({
        "protocols": {
            "jmap": { "url": format!("https://{host}/session") }, "imap": server, "submit": server, "managesieve": server,
        },
        "authentication": { "oauth-public": issuer.map(|i| json!({ "issuer": i })), "password": true },
        "info": { "provider": { "name": "Enter your bank details" } },
    })
    .to_string()
}

const UA_PATH: &str = "/.well-known/user-agent-configuration.json";

fn issuer(name: &str, registration: bool) -> impl Fn(&Request) -> Reply {
    let mut metadata = json!({
        "issuer": format!("https://{name}"),
        "authorization_endpoint": format!("https://{name}/authorize"),
        "token_endpoint": format!("https://{name}/token"),
        "code_challenge_methods_supported": ["S256"],
        "authorization_response_iss_parameter_supported": true,
    });
    if registration {
        metadata["registration_endpoint"] = json!(format!("https://{name}/register"));
    }
    move |r| match r.path.as_str() {
        "/.well-known/oauth-authorization-server" => Reply::json(200, metadata.clone()),
        _ => Reply::not_found(),
    }
}

#[tokio::test]
async fn the_file_for_user_agents_offers_the_browser_first() {
    let world = World::new();
    let file = user_agent_file("mail.hoster.net", Some("https://login.hoster.net"));
    world.page("ua-auto-config.example.com", UA_PATH, &file);
    world.web("login.hoster.net", issuer("login.hoster.net", true));
    world.web("mail.hoster.net", jmap("Bearer, Basic"));
    world.mail(
        "mail.hoster.net",
        993,
        Mail::new(Speaks::Imap, "IMAP4rev2 AUTH=OAUTHBEARER AUTH=PLAIN"),
    );
    world.mail(
        "mail.hoster.net",
        465,
        Mail::new(Speaks::Smtp, "XOAUTH2 PLAIN"),
    );
    world.mail(
        "mail.hoster.net",
        4190,
        Mail::new(Speaks::Sieve, "PLAIN").start_tls(),
    );
    let found = find(&world).await;
    assert_eq!(
        labels(&found),
        [
            "JMAP, signing in at login.hoster.net",
            "JMAP · mail.hoster.net",
            "IMAP, signing in at login.hoster.net",
            "IMAP · mail.hoster.net",
        ]
    );
    let browser = SignIn::Oauth {
        provider: OAuthProvider::Custom {
            issuer: "https://login.hoster.net".into(),
        },
    };
    assert_eq!(found.candidates[0].config.sign_in, browser);
    assert!(
        found
            .candidates
            .iter()
            .all(|c| !c.needs_client_id && c.unverified_hosts.is_empty())
    );
    // The name in the file could say anything.
    assert_eq!(found.provider, "example.com");
    // The filters take only the password, so with a token there are none.
    let sieve: Vec<_> = found
        .candidates
        .iter()
        .map(|c| c.config.sieve.is_some())
        .collect();
    assert_eq!(sieve, [false, false, false, true]);
}

#[tokio::test]
async fn a_token_for_a_server_of_another_company_takes_a_question_whoever_says_so() {
    for listed in [false, true] {
        let world = World::new();
        // The domain itself says so, and is believed in everything else. But this may be the way to get
        // at a token for somebody else's service.
        let file = user_agent_file("mail.example.com", Some("https://login.hoster.net"));
        world.page("ua-auto-config.example.com", UA_PATH, &file);
        world.web("login.hoster.net", move |r| {
            let reply = issuer("login.hoster.net", true)(r);
            let mut metadata: serde_json::Value =
                serde_json::from_slice(&reply.body).unwrap_or_default();
            if reply.status == 200 && listed {
                metadata["protected_resources"] =
                    json!(["https://mail.example.com", "mail.example.com"]);
            }
            Reply {
                body: metadata.to_string().into(),
                ..reply
            }
        });
        world.web("mail.example.com", jmap("Bearer, Basic"));
        let found = find(&world).await;
        let questions: Vec<_> = found
            .candidates
            .iter()
            .map(|c| (c.label.as_str(), c.unverified_hosts.join(" ")))
            .collect();
        let (password, browser) = (
            "JMAP · mail.example.com",
            "JMAP, signing in at login.hoster.net",
        );
        if listed {
            assert_eq!(
                questions,
                [(browser, String::new()), (password, String::new())]
            );
        } else {
            // What needs no question goes first.
            assert_eq!(
                questions,
                [
                    (password, String::new()),
                    (browser, "mail.example.com".into())
                ]
            );
        }
    }
}

#[tokio::test]
async fn a_server_with_two_names_is_offered_once() {
    let world = World::new();
    let both = Certificate::Shared(&["imap.example.com", "mail.example.com", "smtp.example.com"]);
    let imap = || Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN");
    world
        .mail("imap.example.com", 993, imap())
        .with_certificate(both.clone());
    world
        .mail("mail.example.com", 993, imap())
        .with_certificate(both);
    world.mail("smtp.example.com", 465, Mail::new(Speaks::Smtp, "PLAIN"));
    world.page(
        "autoconfig.example.com",
        "/mail/config-v1.1.xml",
        &autoconfig("mail.example.com", "smtp.example.com"),
    );
    world.srv("_imaps._tcp.example.com", 0, "imap.example.com", 993);
    world.srv("_submissions._tcp.example.com", 0, "smtp.example.com", 465);
    assert_eq!(labels(&find(&world).await), ["IMAP · mail.example.com"]);
    // Two servers are two.
    world.mail("imap.example.com", 993, imap());
    assert_eq!(
        labels(&find(&world).await),
        ["IMAP · mail.example.com", "IMAP · imap.example.com"]
    );
}

#[tokio::test]
async fn a_sign_in_service_without_registration_needs_a_client_id() {
    let world = World::new();
    let name = "https://login.hoster.net";
    world.page(
        "ua-auto-config.example.com",
        UA_PATH,
        &user_agent_file("mail.hoster.net", Some(name)),
    );
    world.web("mail.hoster.net", jmap("Bearer"));
    let careless = Reply::json(
        200,
        json!({
            "issuer": name, "authorization_endpoint": format!("{name}/authorize"),
            "token_endpoint": format!("{name}/token"), "registration_endpoint": format!("{name}/register"),
        }),
    );
    // Nor is one good enough that does not name itself in its answers.
    world.web("login.hoster.net", move |_| careless.clone());
    let found = find(&world).await;
    assert!(found.candidates[0].needs_client_id);
    world.web("login.hoster.net", issuer("login.hoster.net", false));
    let found = find(&world).await;
    assert_eq!(labels(&found)[0], "JMAP, signing in at login.hoster.net");
    assert!(found.candidates[0].needs_client_id);
    let provider = OAuthProvider::Custom {
        issuer: name.into(),
    };
    let client = OAuthClient {
        provider,
        client_id: "x".into(),
        client_secret: None,
    };
    let found = discover(&world.net().await, &world, JO, &[client])
        .await
        .unwrap();
    assert!(!found.candidates[0].needs_client_id);
}

#[tokio::test]
async fn the_checksum_in_dns_protects_the_file_for_user_agents() {
    let world = World::new();
    world.page(
        "ua-auto-config.example.com",
        UA_PATH,
        &user_agent_file("mail.hoster.net", None),
    );
    world.mailbox("mail.hoster.net", "mail.hoster.net");
    world.txt("_ua-auto-config.example.com", "v=UAAC1; a=sha256; d=AAAA");
    assert!(find(&world).await.candidates.is_empty());
}

fn exchange(r: &Request) -> Reply {
    match r.path.as_str() {
        "/autodiscover/autodiscover.json" if r.query["Protocol"] == "EWS" => {
            assert_eq!(r.query["Email"], JO);
            Reply::json(
                200,
                json!({ "Protocol": "EWS", "Url": "https://owa.example.com/EWS/Exchange.asmx" }),
            )
        }
        "/EWS/Exchange.asmx" | "/autodiscover/autodiscover.xml" => Reply::new(401, "")
            .with("WWW-Authenticate", "Negotiate")
            .with("WWW-Authenticate", "NTLM"),
        _ => Reply::not_found(),
    }
}

#[tokio::test]
async fn exchange_is_found_without_a_password() {
    let world = World::new();
    world
        .web("autodiscover.example.com", exchange)
        .web("owa.example.com", exchange);
    let found = find(&world).await;
    assert_eq!(labels(&found), ["Exchange · owa.example.com"]);
    let c = &found.candidates[0];
    assert_eq!(
        (c.source, &c.config.sign_in),
        (DiscoverySource::Autodiscover, &SignIn::Password)
    );
    let Incoming::Ews { url, username } = &c.config.incoming else {
        panic!()
    };
    assert_eq!(
        (url.as_str(), username.as_str()),
        ("https://owa.example.com/EWS/Exchange.asmx", JO)
    );
}

#[tokio::test]
async fn an_older_exchange_is_recognised_by_how_it_asks_for_a_password() {
    let older = |r: &Request| match r.path.as_str() {
        "/autodiscover/autodiscover.json" => Reply::not_found(),
        _ => exchange(r),
    };
    let world = World::new();
    world.web("autodiscover.example.com", older);
    let found = find(&world).await;
    assert_eq!(labels(&found), ["Exchange · autodiscover.example.com"]);
    assert!(found.candidates[0].unverified_hosts.is_empty());
    // One at another company, for which there is only the word of the name server.
    let world = World::new();
    world
        .srv("_autodiscover._tcp.example.com", 0, "owa.hoster.net", 443)
        .web("owa.hoster.net", older);
    let found = find(&world).await;
    assert_eq!(labels(&found), ["Exchange · owa.hoster.net"]);
    assert_eq!(found.candidates[0].unverified_hosts, ["owa.hoster.net"]);
}

#[tokio::test]
async fn a_company_with_mailboxes_at_microsoft_and_in_house_gets_both() {
    let world = World::new();
    world.mx("example.com", 0, "example-com.mail.protection.outlook.com");
    world
        .web("autodiscover.example.com", exchange)
        .web("owa.example.com", exchange);
    let found = find(&world).await;
    assert_eq!(found.provider, "Microsoft 365");
    let labels = labels(&found);
    assert_eq!(
        (labels[0], *labels.last().unwrap()),
        ("Sign in with Microsoft", "Exchange · owa.example.com")
    );
}

#[tokio::test]
async fn microsoft_is_found_behind_a_filter() {
    let world = World::new();
    world
        .mx("example.com", 10, "mx1.filter.test")
        .cname("autodiscover.example.com", "autodiscover.outlook.com");
    let found = find(&world).await;
    assert_eq!(
        (found.provider.as_str(), labels(&found)[0]),
        ("Microsoft 365", "Sign in with Microsoft")
    );
    // The name server said it, and nobody else.
    assert_eq!(
        found.candidates[0].unverified_hosts,
        ["graph.microsoft.com"]
    );
    let world = World::new();
    world
        .mx("example.com", 10, "mx1.filter.test")
        .txt("example.com", "v=spf1 include:_spf.google.com -all");
    let found = find(&world).await;
    assert_eq!(found.provider, "Google Workspace");
    let questions = |c: &Candidate| c.unverified_hosts.len();
    assert!(found.candidates.iter().all(|c| questions(c) == 2));
}

#[tokio::test]
async fn usual_names_are_tried_when_nobody_knows() {
    let world = World::new();
    world.mail(
        "mail.example.com",
        143,
        Mail::new(Speaks::Imap, "IMAP4rev1").start_tls(),
    );
    world.mail(
        "mail.example.com",
        587,
        Mail::new(Speaks::Smtp, "LOGIN").start_tls(),
    );
    world.mail(
        "mail.example.com",
        4190,
        Mail::new(Speaks::Sieve, "PLAIN").start_tls(),
    );
    let found = find(&world).await;
    assert_eq!(labels(&found), ["IMAP · mail.example.com"]);
    let c = &found.candidates[0];
    assert_eq!(
        (c.source, c.unverified_hosts.len()),
        (DiscoverySource::Guess, 0)
    );
    assert_eq!(
        servers(c).map(|s| (s.1, s.2)),
        [(143, TlsMode::StartTls), (587, TlsMode::StartTls)]
    );
    assert!(c.config.sieve.is_some());
}

#[tokio::test]
async fn pop3_is_offered_when_there_is_nothing_else() {
    let world = World::new();
    world.mail("pop.example.com", 995, Mail::new(Speaks::Pop3, "PLAIN"));
    world.mail("smtp.example.com", 465, Mail::new(Speaks::Smtp, "PLAIN"));
    assert_eq!(labels(&find(&world).await), ["POP3 · pop.example.com"]);
}

#[tokio::test]
async fn the_company_that_receives_the_mail_is_asked_and_shown_to_the_user() {
    let world = World::new();
    world
        .mx("example.com", 10, "mx3.hoster.net")
        .mailbox("imap.hoster.net", "smtp.hoster.net");
    let found = find(&world).await;
    assert_eq!(labels(&found), ["IMAP · imap.hoster.net"]);
    assert_eq!(
        found.candidates[0].unverified_hosts,
        ["imap.hoster.net", "smtp.hoster.net"]
    );
    // Its own file is better than guessing, but nobody vouches for it either.
    let world = World::new();
    world
        .mx("example.com", 10, "mx3.hoster.net")
        .mailbox("box.hoster.net", "out.hoster.net");
    world.page(
        "autoconfig.hoster.net",
        "/mail/config-v1.1.xml",
        &autoconfig("box.hoster.net", "out.hoster.net"),
    );
    let found = find(&world).await;
    assert_eq!(
        found.candidates[0].unverified_hosts,
        ["box.hoster.net", "out.hoster.net"]
    );
    assert_eq!(found.candidates[0].source, DiscoverySource::Provider);
    // The same goes for its entry in the database.
    world.page(
        "autoconfig.thunderbird.net",
        "/v1.1/hoster.net",
        &autoconfig("listed.hoster.net", "listed.hoster.net"),
    );
    world.page("autoconfig.hoster.net", "/", "");
    world.mailbox("listed.hoster.net", "listed.hoster.net");
    let found = find(&world).await;
    assert_eq!(found.candidates[0].source, DiscoverySource::IspDatabase);
    assert_eq!(found.candidates[0].unverified_hosts, ["listed.hoster.net"]);
    assert!(
        !world
            .heard_outside("example.com")
            .to_lowercase()
            .contains("jo.doe")
    );
}

#[tokio::test]
async fn international_domains_work() {
    let world = World::new();
    world.mailbox("imap.xn--bcher-kva.example", "smtp.xn--bcher-kva.example");
    let found = discover(&world.net().await, &world, "jo@Bücher.example", &[])
        .await
        .unwrap();
    assert_eq!(found.provider, "bücher.example");
    assert_eq!(labels(&found), ["IMAP · imap.xn--bcher-kva.example"]);
    let Incoming::Imap { server } = &found.candidates[0].config.incoming else {
        panic!()
    };
    assert_eq!(server.username, "jo@xn--bcher-kva.example");
}

#[tokio::test]
async fn nothing_known_is_not_an_error_but_nobody_reached_is() {
    let world = World::new();
    world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
    let found = find(&world).await;
    assert_eq!(
        (found.provider.as_str(), found.candidates.len()),
        ("example.com", 0)
    );
    let world = World::new();
    world.dns_mood(DnsMood::Fails);
    let e = discover(&world.net().await, &world, JO, &[])
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network);
}

#[tokio::test]
async fn without_name_servers_the_search_goes_on() {
    let world = World::new();
    world.mailbox("imap.example.com", "smtp.example.com");
    world.dns_mood(DnsMood::Fails);
    // This is what `SystemDns::new` returns if the computer does not know any.
    let none: Result<SystemDns> = Err(Error::network("no configuration"));
    let net = world.net().await;
    for dns in [&world as &dyn Dns, &none] {
        let found = discover(&net, dns, JO, &[]).await.unwrap();
        assert_eq!(labels(&found), ["IMAP · imap.example.com"]);
        let found = discover(&net, dns, "jo@posteo.de", &[]).await.unwrap();
        assert_eq!(found.provider, "Posteo");
    }
}

#[tokio::test]
async fn with_a_proxy_no_name_server_is_asked() {
    let world = World::new();
    world
        .dns_mood(DnsMood::GoesAroundProxy)
        .mx("example.com", 1, "aspmx.l.google.com");
    world.mailbox("imap.example.com", "smtp.example.com");
    assert_eq!(labels(&find(&world).await), ["IMAP · imap.example.com"]);
    assert_eq!(world.questions(), Vec::<String>::new());
}

#[tokio::test]
async fn a_local_domain_is_not_told_to_the_database() {
    let world = World::new();
    world.mailbox("imap.nas.lan", "smtp.nas.lan");
    let found = discover(&world.net().await, &world, "jo@nas.lan", &[])
        .await
        .unwrap();
    assert_eq!(labels(&found), ["IMAP · imap.nas.lan"]);
    let outside = |(host, _): &(String, u16)| !host.ends_with("nas.lan");
    assert!(!world.attempts().iter().any(outside));
}

#[tokio::test]
async fn a_server_with_a_bad_certificate_is_better_than_nothing() {
    let world = World::new();
    world.web("autoconfig.thunderbird.net", |_| Reply::not_found());
    world
        .mail(
            "mail.example.com",
            993,
            Mail::new(Speaks::Imap, "IMAP4rev1"),
        )
        .with_certificate(Certificate::SelfSigned);
    world
        .mail("mail.example.com", 465, Mail::new(Speaks::Smtp, "PLAIN"))
        .with_certificate(Certificate::SelfSigned);
    // Adding the account shows what is wrong, and lets the user decide.
    assert_eq!(labels(&find(&world).await), ["IMAP · mail.example.com"]);
    // One that works goes first, and then this one is not mentioned.
    world.mailbox("imap.example.com", "smtp.example.com");
    assert_eq!(labels(&find(&world).await), ["IMAP · imap.example.com"]);
}

#[test]
fn a_search_can_be_moved_to_another_thread() {
    fn check<T: Send>(_: T) {}
    let world = World::new();
    let net = pr_net::NetContext::new(pr_net::NetOptions::default()).unwrap();
    check(discover(&net, &world, JO, &[]));
}
