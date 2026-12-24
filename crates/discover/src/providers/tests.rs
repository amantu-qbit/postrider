use super::{table::PROVIDERS, *};
use std::collections::{HashMap, HashSet};

fn who(address: &str) -> Address {
    Address::parse(address).unwrap()
}

fn mx(hosts: &[(u16, &str)]) -> Vec<Mx> {
    hosts
        .iter()
        .map(|&(preference, host)| Mx {
            preference,
            host: host.to_owned(),
        })
        .collect()
}

fn name(provider: Option<&'static Provider>) -> Option<&'static str> {
    provider.map(Provider::name)
}

fn incoming(candidate: &Candidate) -> (String, u16, String) {
    match &candidate.config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => {
            (server.host.clone(), server.port, server.username.clone())
        }
        Incoming::Jmap {
            session_url: url,
            username,
        }
        | Incoming::Ews { url, username } => (host_of(url).unwrap(), 443, username.clone()),
        Incoming::Graph => (GRAPH_HOST.into(), 443, String::new()),
    }
}

fn outgoing(candidate: &Candidate) -> Option<(String, u16, TlsMode, String)> {
    match &candidate.config.outgoing {
        Outgoing::Smtp { server: s } => Some((s.host.clone(), s.port, s.tls, s.username.clone())),
        Outgoing::SameAsIncoming => None,
    }
}

#[test]
fn names_in_the_table_are_in_normal_form_and_belong_to_one_entry() {
    let mut domains = HashSet::new();
    let mut suffixes = HashSet::new();
    for p in PROVIDERS {
        for d in p.domains {
            assert_eq!(
                server_name(d.trim_start_matches('.')).as_deref(),
                Some(d.trim_start_matches('.')),
                "{d}"
            );
            assert!(domains.insert(*d), "{d} is there twice");
        }
        for m in p.mx {
            assert_eq!(server_name(m).as_deref(), Some(*m), "{m}");
            assert!(suffixes.insert(*m), "{m} is there twice");
        }
        for host in p.servers().map(|s| s.host).chain(p.also.iter().copied()) {
            assert!(
                is_loopback(host) || server_name(host).as_deref() == Some(host),
                "{host}"
            );
        }
        assert!(p.source.starts_with("https://"), "{}", p.name);
        assert!(
            !p.domains.is_empty() || !p.mx.is_empty(),
            "{} can never be found",
            p.name
        );
    }
}

#[test]
fn passwords_only_go_to_encrypted_servers() {
    let mut on_this_computer = Vec::new();
    for s in PROVIDERS.iter().flat_map(Provider::servers) {
        assert_ne!(s.tls, TlsMode::None, "{}", s.host);
        if is_loopback(s.host) {
            on_this_computer.push(s.port);
        } else {
            // Port and mode fit together: a mix-up of the two is the usual mistake.
            let starts_encrypted =
                [993, 995, 465].contains(&s.port) || s.host == "mobile.charter.net";
            assert_eq!(
                s.tls == TlsMode::Implicit,
                starts_encrypted,
                "{}:{}",
                s.host,
                s.port
            );
            assert!(
                starts_encrypted || [143, 110, 587, 4190].contains(&s.port),
                "{}:{}",
                s.host,
                s.port
            );
        }
    }
    assert_eq!(on_this_computer, [1143, 1025]);
    for url in PROVIDERS.iter().filter_map(|p| p.jmap) {
        assert!(url.starts_with("https://"));
    }
}

#[test]
fn every_open_provider_offers_complete_settings_with_distinct_labels() {
    for p in PROVIDERS {
        for customer in [false, true] {
            let found = p.candidates(&who("jo@example.com"), customer, &[]);
            assert_eq!(found.is_empty(), p.closed.is_some(), "{}", p.name);
            assert!(p.is_open().is_ok() || p.closed.is_some());
            let labels: HashSet<_> = found.iter().map(|c| &c.label).collect();
            assert_eq!(labels.len(), found.len(), "{}: {labels:?}", p.name);
            for c in &found {
                assert!(c.unverified_hosts.is_empty());
                assert_eq!(c.source, DiscoverySource::BuiltIn);
                // Whoever has to do something first is told where.
                let needs_secret =
                    matches!(c.config.sign_in, SignIn::AppPassword | SignIn::ApiToken);
                assert!(
                    !needs_secret || c.hint.is_some() && c.help_url.is_some(),
                    "{}",
                    c.label
                );
                // Finding the entry again by its servers is what everything else depends on.
                let again =
                    known(&c.config).unwrap_or_else(|| panic!("{} is not found again", c.label));
                let same = p.authserv == Authserv::Unknown || again.authserv == p.authserv;
                assert!(same, "{}, {}", p.name, c.label);
            }
            let pop3 = found
                .iter()
                .position(|c| matches!(c.config.incoming, Incoming::Pop3 { .. }));
            assert!(
                pop3.is_none_or(|i| i == found.len() - 1),
                "{}: POP3 is not last",
                p.name
            );
        }
    }
}

#[test]
fn the_best_way_comes_first() {
    let first = |address: &str| {
        let who = who(address);
        let c = by_domain(who.domain())
            .unwrap()
            .candidates(&who, false, &[])
            .swap_remove(0);
        (c.label, c.config.sign_in, c.needs_client_id)
    };
    let oauth = |provider| SignIn::Oauth { provider };
    assert_eq!(
        first("jo@gmail.com"),
        (
            "Sign in with Google".into(),
            oauth(OAuthProvider::Google),
            true
        )
    );
    assert_eq!(
        first("jo@hotmail.co.uk"),
        (
            "Sign in with Microsoft".into(),
            oauth(OAuthProvider::Microsoft),
            true
        )
    );
    // Fastmail registers programs by itself, so there is nothing to enter.
    assert_eq!(
        first("jo@fastmail.com"),
        (
            "Sign in with Fastmail".into(),
            oauth(OAuthProvider::Fastmail),
            false
        )
    );
    assert_eq!(
        first("jo@icloud.com"),
        (
            "IMAP with an app password".into(),
            SignIn::AppPassword,
            false
        )
    );
    assert_eq!(
        first("jo@freenet.de"),
        ("IMAP · mx.freenet.de".into(), SignIn::Password, false)
    );
}

#[test]
fn microsoft_is_offered_over_graph_and_then_over_imap() {
    let who = who("jo@contoso.example");
    let client = OAuthClient {
        provider: OAuthProvider::Microsoft,
        client_id: "id".into(),
        client_secret: None,
    };
    let p = by_mx(&mx(&[(0, "contoso-example.mail.protection.outlook.com")])).unwrap();
    assert_eq!(p.name_for(true), "Microsoft 365");
    let found = p.candidates(&who, true, &[client]);
    assert_eq!(
        found.len(),
        2,
        "POP3 is not offered, because it would need a password"
    );
    assert!(matches!(found[0].config.incoming, Incoming::Graph));
    assert!(matches!(found[0].config.outgoing, Outgoing::SameAsIncoming));
    assert_eq!(
        incoming(&found[1]),
        (
            "outlook.office365.com".into(),
            993,
            "jo@contoso.example".into()
        )
    );
    assert_eq!(outgoing(&found[1]).unwrap().0, "smtp.office365.com");
    assert!(found.iter().all(|c| !c.needs_client_id));
}

#[test]
fn some_providers_want_only_the_first_part_of_the_address() {
    let users = |address: &str, customer| {
        let who = who(address);
        let p = by_domain(who.domain()).unwrap();
        let c = p.candidates(&who, customer, &[]).swap_remove(0);
        (incoming(&c).2, outgoing(&c).unwrap().3)
    };
    assert_eq!(users("jo@web.de", false), ("jo".into(), "jo".into()));
    // iCloud wants different ones for receiving and sending.
    assert_eq!(users("jo@me.com", false), ("jo".into(), "jo@me.com".into()));
    assert_eq!(
        users("jo@gmx.de", false),
        ("jo@gmx.de".into(), "jo@gmx.de".into())
    );
}

#[test]
fn a_domain_of_ones_own_at_icloud_needs_the_icloud_address() {
    let p = by_mx(&mx(&[
        (10, "mx01.mail.icloud.com"),
        (10, "mx02.mail.icloud.com"),
    ]))
    .unwrap();
    let c = p
        .candidates(&who("jo@example.com"), true, &[])
        .swap_remove(0);
    assert_eq!(incoming(&c).2, "jo@example.com");
    assert!(c.hint.unwrap().contains("iCloud address"));
}

#[test]
fn mailboxes_that_moved_to_yahoo_are_looked_for_there_first() {
    let who = who("jo@comcast.net");
    let found = by_domain(who.domain())
        .unwrap()
        .candidates(&who, false, &[]);
    let hosts: Vec<_> = found.iter().map(|c| incoming(c).0).collect();
    assert_eq!(
        hosts,
        [
            "imap.mail.yahoo.com",
            "imap.comcast.net",
            "mail.comcast.net"
        ]
    );
    assert_eq!(outgoing(&found[0]).unwrap().0, "smtp.mail.yahoo.com");
    assert_eq!(outgoing(&found[2]).unwrap().0, "smtp.comcast.net");
}

#[test]
fn providers_without_access_say_so() {
    for address in ["jo@tuta.com", "jo@hey.com"] {
        let p = by_domain(who(address).domain()).unwrap();
        let e = p.is_open().unwrap_err();
        assert_eq!(e.kind, pr_types::ErrorKind::Unsupported);
        assert!(p.candidates(&who(address), false, &[]).is_empty());
        assert!(!provider_names().any(|n| n == p.name()));
    }
}

#[test]
fn hosted_domains_are_recognised_by_their_mail_servers() {
    let by = |hosts: &[(u16, &str)]| name(by_mx(&mx(hosts)));
    assert_eq!(
        by(&[(1, "ASPMX.L.GOOGLE.COM."), (5, "alt1.aspmx.l.google.com.")]),
        Some("Google")
    );
    assert_eq!(
        by(&[(10, "in1-smtp.messagingengine.com")]),
        Some("Fastmail")
    );
    assert_eq!(by(&[(10, "mx.zoho.eu")]), Some("Zoho Mail"));
    // The more precise name wins: both end in yahoodns.net, and both end in outlook.com.
    assert_eq!(by(&[(1, "mx-aol.mail.gm0.yahoodns.net")]), Some("AOL"));
    assert_eq!(by(&[(1, "mta5.am0.yahoodns.net")]), Some("Yahoo Mail"));
    assert_eq!(
        by(&[(1, "x.olc.protection.outlook.com")]),
        Some("Outlook.com")
    );
    assert_eq!(by(&[(1, "mxbiz1.qq.com")]), Some("Tencent Exmail"));
}

#[test]
fn mail_servers_that_only_step_in_say_nothing() {
    let by = |hosts: &[(u16, &str)]| name(by_mx(&mx(hosts)));
    assert_eq!(
        by(&[(10, "mail.example.com"), (20, "aspmx.l.google.com")]),
        None
    );
    assert_eq!(
        by(&[(10, "gateway.example.net"), (10, "aspmx.l.google.com")]),
        Some("Google")
    );
    assert_eq!(by(&[]), None);
    // Names that only look similar.
    for host in [
        "notgoogle.com",
        "google.com.evil.example",
        "mail.protection.outlook.com.evil.example",
        "",
        "192.0.2.1",
    ] {
        assert_eq!(by(&[(1, host)]), None, "{host}");
    }
}

#[test]
fn a_dot_in_front_stands_for_everything_below_a_domain() {
    assert_eq!(
        name(by_domain("contoso.onmicrosoft.com")),
        Some("Microsoft 365")
    );
    assert_eq!(name(by_domain("onmicrosoft.com")), None);
    assert_eq!(name(by_domain("nc.rr.com")), Some("Spectrum"));
    // Everywhere else a domain is exactly that.
    assert_eq!(name(by_domain("mail.gmail.com")), None);
}

fn imap_at(host: &str, port: u16, smtp: &str) -> AccountConfig {
    let server = |host: &str, port| ServerConfig {
        host: host.into(),
        port,
        tls: TlsMode::Implicit,
        username: "jo".into(),
        auth: AuthMethod::Auto,
    };
    AccountConfig {
        incoming: Incoming::Imap {
            server: server(host, port),
        },
        outgoing: Outgoing::Smtp {
            server: server(smtp, 465),
        },
        sieve: None,
        sign_in: SignIn::Password,
    }
}

#[test]
fn accounts_are_recognised_by_their_servers() {
    let by = |host, smtp| name(known(&imap_at(host, 993, smtp)));
    assert_eq!(by("IMAP.gmail.com.", "smtp.gmail.com"), Some("Google"));
    assert_eq!(
        by("outlook.office365.com", "smtp.office365.com"),
        Some("Microsoft 365")
    );
    assert_eq!(
        by("outlook.office365.com", "smtp-mail.outlook.com"),
        Some("Outlook.com")
    );
    // Yahoo runs these, whatever the address is.
    assert_eq!(
        by("imap.mail.yahoo.com", "smtp.mail.yahoo.com"),
        Some("Yahoo Mail")
    );
    for stranger in [
        "imap.example.com",
        "gmail.com.example.com",
        "ximap.gmail.com",
        "mail.google.com",
        "",
    ] {
        assert_eq!(by(stranger, "smtp.gmail.com"), None, "{stranger}");
    }
    assert_eq!(name(known_host("outlook.office.com")), Some("Outlook.com"));
    assert_eq!(name(known_host("graph.microsoft.com")), Some("Outlook.com"));
    assert_eq!(known_host("127.0.0.1").map(Provider::name), None);
}

#[test]
fn only_the_bridge_on_this_computer_may_have_a_certificate_of_its_own() {
    for p in PROVIDERS {
        assert_eq!(
            p.allows_certificate_exception(),
            p.name == "Proton Mail",
            "{}",
            p.name
        );
    }
    for host in ["127.0.0.1", "localhost", "::1", "[::1]", "LocalHost"] {
        assert_eq!(
            name(known(&imap_at(host, 1143, "127.0.0.1"))),
            Some("Proton Mail"),
            "{host}"
        );
    }
    // Something else on this computer.
    assert_eq!(name(known(&imap_at("127.0.0.1", 993, "127.0.0.1"))), None);
    // Another computer with the same port.
    assert_eq!(name(known(&imap_at("192.0.2.1", 1143, "192.0.2.1"))), None);
}

#[test]
fn ids_in_authentication_results_belong_to_providers() {
    for id in [
        "mx.google.com",
        "MX.Google.com",
        "yahoo.com",
        "atlas-production.v2-mail-prod1-gq1.omega.yahoo.com",
        "spf.icloud.com",
        "dkim-verifier.icloud.com",
        "gmx.net",
    ] {
        assert!(is_authserv(id), "{id}");
    }
    for id in [
        "",
        "google.com",
        "mx.google.com.evil.example",
        "evilyahoo.com",
        "mx.home.example",
    ] {
        assert!(!is_authserv(id), "{id}");
    }
}

#[test]
fn providers_that_file_sent_mail_themselves_are_few() {
    let names: HashSet<_> = PROVIDERS
        .iter()
        .filter(|p| p.saves_sent())
        .map(Provider::name)
        .collect();
    assert_eq!(
        names,
        HashSet::from(["Google", "Outlook.com", "Microsoft 365", "Proton Mail"])
    );
}

/// A server that two entries claim belongs to the first. If their ids differed, mail of the second
/// would be judged by the wrong one.
#[test]
fn shared_servers_agree_about_who_vouches() {
    let mut seen: HashMap<&str, &Provider> = HashMap::new();
    for p in PROVIDERS.iter().filter(|p| p.authserv != Authserv::Unknown) {
        for s in p.servers().filter(|s| !is_loopback(s.host)) {
            let first = seen.entry(s.host).or_insert(p);
            assert_eq!(first.authserv, p.authserv, "{}", s.host);
        }
    }
}
