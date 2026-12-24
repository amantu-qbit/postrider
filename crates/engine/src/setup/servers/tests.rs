use super::*;
use pr_types::{AuthMethod, ErrorKind, OAuthProvider, SignIn};

fn server(host: &str, port: u16, tls: TlsMode, username: &str) -> ServerConfig {
    ServerConfig {
        host: host.into(),
        port,
        tls,
        username: username.into(),
        auth: AuthMethod::Auto,
    }
}
fn imap(host: &str, user: &str) -> AccountConfig {
    AccountConfig {
        incoming: Incoming::Imap {
            server: server(host, 993, TlsMode::Implicit, user),
        },
        outgoing: Outgoing::Smtp {
            server: server("smtp.example.org", 465, TlsMode::Implicit, user),
        },
        sieve: None,
        sign_in: SignIn::Password,
    }
}
fn jmap(url: &str, username: &str) -> AccountConfig {
    AccountConfig {
        incoming: Incoming::Jmap {
            session_url: url.into(),
            username: username.into(),
        },
        outgoing: Outgoing::SameAsIncoming,
        sieve: None,
        sign_in: SignIn::Password,
    }
}

#[test]
fn a_server_has_one_name_however_it_is_written() {
    for (written, name) in [
        (" IMAP.Example.org. ", "imap.example.org"),
        ("m\u{fc}ller.example", "xn--mller-kva.example"),
        ("my_server", "my_server"),
        ("[::1]", "::1"),
        ("::1", "::1"),
        ("0:0::1", "::1"),
        ("::ffff:127.0.0.1", "127.0.0.1"),
        ("127.0.0.1", "127.0.0.1"),
        ("0x7f.1", "127.0.0.1"),
    ] {
        assert_eq!(host_name(written).as_deref(), Some(name), "{written}");
    }
    let long = "a".repeat(64);
    for bad in [
        "",
        " ",
        "a b",
        "-a.org",
        "a..b",
        "a%2eb",
        "https://a.org",
        "a.org/x",
        "a.org:993",
        "a@b",
        &long,
    ] {
        assert_eq!(host_name(bad), None, "{bad}");
    }
}

#[test]
fn only_this_computer_needs_no_encryption() {
    for here in [
        "localhost",
        "imap.localhost",
        "127.0.0.1",
        "127.9.9.9",
        "::1",
    ] {
        assert!(is_this_machine(here), "{here}");
    }
    for there in [
        "localhost.example.org",
        "notlocalhost",
        "10.0.0.1",
        "0.0.0.0",
        "127.0.0.1.example.org",
        "::",
    ] {
        assert!(!is_this_machine(there), "{there}");
    }
    let kind = |host, tls| {
        let mut config = imap("imap.example.org", "anna");
        config.outgoing = Outgoing::Smtp {
            server: server(host, 25, tls, "anna"),
        };
        check(config).map_err(|e| (e.kind, e.server))
    };
    assert!(kind("localhost", TlsMode::None).is_ok());
    assert!(kind("smtp.example.org", TlsMode::StartTls).is_ok());
    let refused = Err((ErrorKind::TlsRequired, Some(ServerPart::Outgoing)));
    for host in ["smtp.example.org", "10.0.0.1", "127.0.0.1.nip.example"] {
        assert_eq!(kind(host, TlsMode::None), refused, "{host}");
    }
    let url = |url: &str| check(jmap(url, "anna")).map_err(|e| e.kind);
    assert!(url("http://localhost:8080/jmap").is_ok());
    assert_eq!(url("http://jmap.example.org/"), Err(ErrorKind::TlsRequired));
    for bad in [
        "ftp://localhost/",
        "jmap.example.org",
        "https://",
        "https://anna:secret@example.org/",
        "file:///x",
    ] {
        assert_eq!(url(bad), Err(ErrorKind::Invalid), "{bad}");
    }
}

#[test]
fn settings_come_out_in_their_normal_form() {
    let mut config = imap("IMAP.Example.org.", " anna ");
    config.sieve = Some(server("Sieve.example.org", 4190, TlsMode::StartTls, "anna"));
    let checked = check(config).unwrap();
    let Incoming::Imap { server } = &checked.incoming else {
        unreachable!()
    };
    assert_eq!(
        (server.host.as_str(), server.username.as_str()),
        ("imap.example.org", "anna")
    );
    assert_eq!(
        checked.sieve.as_ref().map(|s| s.host.as_str()),
        Some("sieve.example.org")
    );
    assert_eq!(check(checked.clone()).unwrap(), checked, "once is enough");
    assert_eq!(all(&checked).len(), 3);

    let checked =
        check(jmap(" https://JMAP.example.org.:8443/session?x=1#top ", "")).map_err(|e| e.kind);
    assert_eq!(checked, Err(ErrorKind::Invalid), "a password needs a name");
    let token = AccountConfig {
        sign_in: SignIn::ApiToken,
        ..jmap(" https://JMAP.example.org.:443/s?x=1#top ", "")
    };
    let checked = check(token).unwrap();
    assert_eq!(
        checked.incoming,
        jmap("https://jmap.example.org/s?x=1", "").incoming
    );
    assert_eq!(
        all(&checked),
        [Endpoint {
            host: "jmap.example.org".into(),
            port: 443
        }]
    );
    let here = check(jmap("http://[0:0::1]:8080/", "anna")).unwrap();
    assert_eq!(here.incoming, jmap("http://[::1]:8080/", "anna").incoming);

    let graph = AccountConfig {
        incoming: Incoming::Graph,
        ..jmap("", "")
    };
    assert!(check(graph.clone()).is_err());
    let sign_in = SignIn::Oauth {
        provider: OAuthProvider::Microsoft,
    };
    assert!(all(&check(AccountConfig { sign_in, ..graph }).unwrap()).is_empty());
}

#[test]
fn addresses_are_addresses() {
    for good in [
        "anna@example.org",
        " anna+tag@example.org ",
        "\"a b\"@example.org",
        "\u{e4}@m\u{fc}ller.example",
    ] {
        assert_eq!(address(good).unwrap(), good.trim());
    }
    let long = format!("{}@example.org", "a".repeat(400));
    for bad in [
        "",
        "anna",
        "@example.org",
        "anna@",
        "a b@example.org",
        "a@b@c.org",
        "anna@127.0.0.1",
        "a@b c",
        "a\n@b.org",
        &long,
    ] {
        assert!(address(bad).is_err(), "{bad}");
    }
    assert!(same_address("Anna@Example.org", " anna@EXAMPLE.org."));
    assert!(!same_address("anna@example.org", "ann@example.org"));
}

#[test]
fn a_mailbox_is_a_user_on_a_server() {
    let same = |a: &AccountConfig, b: &AccountConfig| {
        is_same_mailbox(("a@example.org", a), ("b@example.org", b))
    };
    let imap_there = imap("mail.example.org", "anna@example.org");
    assert!(same(
        &imap_there,
        &imap("MAIL.example.org", "Anna@example.org")
    ));
    // Through another protocol it is the same mail.
    assert!(same(
        &imap_there,
        &jmap("https://mail.example.org/jmap/session", "anna@example.org")
    ));
    assert!(!same(
        &imap_there,
        &imap("mail.example.org", "ben@example.org")
    ));
    assert!(!same(
        &imap_there,
        &imap("mail.example.net", "anna@example.org")
    ));
    // Many servers take the part before the @ as well.
    let short = imap("mail.example.org", "Anna");
    let anna = |a: &AccountConfig, b: &AccountConfig| {
        is_same_mailbox(("anna@example.org", a), ("anna@example.org", b))
    };
    assert!(anna(&imap_there, &short) && anna(&short, &imap_there));
    assert!(
        !same(&imap_there, &short),
        "whose address is another one, may be another Anna"
    );
    assert!(stays_the_mailbox("anna@example.org", &short, &imap_there));
    // A token does not say whose it is, so the address has to.
    let token = AccountConfig {
        sign_in: SignIn::ApiToken,
        ..jmap("https://api.example.org/s", "")
    };
    assert!(!same(&token, &token));
    assert!(is_same_mailbox(
        ("a@example.org", &token),
        ("A@example.org", &token)
    ));
    // Tunnels to two servers, on this computer.
    let tunnel = |port| AccountConfig {
        incoming: Incoming::Imap {
            server: server("localhost", port, TlsMode::None, "anna"),
        },
        ..imap("", "")
    };
    assert!(!same(&tunnel(1143), &tunnel(2143)) && same(&tunnel(1143), &tunnel(1143)));

    let stays = |new: &AccountConfig| stays_the_mailbox("a@example.org", &imap_there, new);
    let mut port = imap_there.clone();
    port.incoming = Incoming::Imap {
        server: server(
            "mail.example.org",
            143,
            TlsMode::StartTls,
            "anna@example.org",
        ),
    };
    assert!(stays(&port));
    assert!(!stays(&jmap(
        "https://mail.example.org/jmap/session",
        "anna@example.org"
    )));
    assert!(!stays(&imap("mail.example.org", "ben@example.org")));
}

#[test]
fn a_door_is_what_a_password_was_entered_for() {
    let config = imap("mail.example.org", "anna");
    let door = |c: &AccountConfig, part| Door::at(c, part);
    assert!(door(&config, ServerPart::Incoming) != door(&config, ServerPart::Outgoing));
    assert!(door(&config, ServerPart::Filters).is_none());
    // Whoever sends without signing in shows nobody a password.
    let mut open = config.clone();
    open.outgoing = Outgoing::Smtp {
        server: server("smtp.example.org", 25, TlsMode::StartTls, ""),
    };
    assert!(door(&open, ServerPart::Outgoing).is_none());
    // How to sign in is no other door.
    let mut plain = config.clone();
    if let Incoming::Imap { server } = &mut plain.incoming {
        server.auth = AuthMethod::Plain;
    }
    assert!(door(&config, ServerPart::Incoming) == door(&plain, ServerPart::Incoming));
    let (a, b) = (
        jmap("https://example.org/a", "anna"),
        jmap("http://example.org:443/a", "anna"),
    );
    assert!(door(&a, ServerPart::Incoming) != door(&b, ServerPart::Incoming));
    assert!(door(&a, ServerPart::Incoming) == door(&a, ServerPart::Outgoing));
}
