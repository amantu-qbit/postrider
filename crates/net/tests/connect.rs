//! `NetContext::connect` against real TLS servers.

mod common;

use common::*;
use pr_net::{CertificateException, NetContext, NetOptions, Proxy, Standing, roots_from_pem};
use pr_types::{Error, ErrorKind, TlsMode, api::ProxyKind};
use rcgen::date_time_ymd;
use rustls::{pki_types::CertificateDer, version};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::Instant,
};

fn trusting(roots: &[&Authority]) -> NetContext {
    options(roots, |_| {})
}

fn options(roots: &[&Authority], change: impl FnOnce(&mut NetOptions)) -> NetContext {
    let mut options = NetOptions {
        extra_roots: roots.iter().map(|a| a.root.clone()).collect(),
        ..NetOptions::default()
    };
    change(&mut options);
    NetContext::new(options).unwrap()
}

async fn fails(net: &NetContext, host: &str, port: u16, tls: TlsMode) -> Error {
    net.connect(host, port, tls)
        .await
        .expect_err("the connection must not succeed")
}

/// Connects, exchanges a line and returns the description of the connection.
async fn works(net: &NetContext, host: &str, port: u16) -> String {
    let mut conn = net.connect(host, port, TlsMode::Implicit).await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "hello");
    conn.send(b"ping\r\n").await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "ping");
    conn.tls().unwrap().to_string()
}

fn problem(e: &Error) -> &pr_types::CertificateProblem {
    assert_eq!(e.kind, ErrorKind::Certificate, "{e}");
    e.certificate
        .as_deref()
        .expect("details of the certificate")
}

// --- Certificates that verify ---

#[tokio::test]
async fn a_valid_certificate_with_post_quantum_key_exchange() {
    let ca = Authority::new();
    let port = echo_tls(acceptor(&ca.issue(&["localhost", "127.0.0.1"]))).await;
    let net = trusting(&[&ca]);
    let info = works(&net, "localhost", port).await;
    assert_eq!(info, "TLS 1.3, X25519MLKEM768, AES-256-GCM");
    works(&net, "127.0.0.1", port).await;
    works(&net, "LocalHost.", port).await;
}

#[tokio::test]
async fn tls_1_2_still_works() {
    let ca = Authority::new();
    let port = echo_tls(acceptor_with(
        &ca.issue(&["localhost"]),
        &[&version::TLS12],
        &[],
    ))
    .await;
    let net = trusting(&[&ca]);
    let info = works(&net, "localhost", port).await;
    let expected = ["X25519", "secp384r1"].map(|group| format!("TLS 1.2, {group}, AES-256-GCM"));
    assert!(expected.contains(&info), "{info}");
}

#[tokio::test]
async fn sessions_are_resumed() {
    let ca = Authority::new();
    for version in [&version::TLS12, &version::TLS13] {
        let port = echo_tls(acceptor_with(&ca.issue(&["localhost"]), &[version], &[])).await;
        let net = trusting(&[&ca]);
        assert!(!works(&net, "localhost", port).await.contains("resumed"));
        assert!(
            works(&net, "localhost", port).await.contains("resumed"),
            "{version:?}"
        );
    }
}

#[tokio::test]
async fn the_certificate_authority_can_come_from_a_pem_file() {
    let ca = Authority::new();
    let port = echo_tls(acceptor(&ca.issue(&["localhost"]))).await;
    let body = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, &ca.root);
    let pem = format!("comment\n-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
    let roots = roots_from_pem(pem.as_bytes()).unwrap();
    assert_eq!(roots, std::slice::from_ref(&ca.root));
    let net = NetContext::new(NetOptions {
        extra_roots: roots,
        ..NetOptions::default()
    })
    .unwrap();
    works(&net, "localhost", port).await;

    for bad in [
        "",
        "no certificate",
        "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n",
    ] {
        assert_eq!(
            roots_from_pem(bad.as_bytes()).unwrap_err().kind,
            ErrorKind::Invalid
        );
    }
    let garbage = NetOptions {
        extra_roots: vec![CertificateDer::from(vec![1, 2, 3])],
        ..NetOptions::default()
    };
    assert_eq!(
        NetContext::new(garbage).unwrap_err().kind,
        ErrorKind::Invalid
    );
}

// --- Certificates that do not ---

#[tokio::test]
async fn a_self_signed_certificate_is_described_completely() {
    let identity = self_signed_with(&["mail.example.com", "localhost"], |p| {
        p.distinguished_name
            .push(rcgen::DnType::OrganizationName, "Example, Inc.");
        p.not_after = date_time_ymd(2031, 2, 3);
    });
    let port = echo_tls(acceptor(&identity)).await;
    let e = fails(&trusting(&[]), "LOCALHOST", port, TlsMode::Implicit).await;
    let p = problem(&e);
    assert_eq!((p.host.as_str(), p.port), ("localhost", port));
    assert_eq!(p.sha256, identity.sha256());
    assert_eq!(p.subject, "O=Example\\, Inc.,CN=mail.example.com");
    assert_eq!(p.issuer, p.subject);
    assert_eq!(p.not_after, date_time_ymd(2031, 2, 3).unix_timestamp());
    assert_eq!(p.reason, "self-signed certificate");
    assert_eq!(
        e.message,
        "The certificate of localhost was not accepted: self-signed certificate"
    );
}

#[tokio::test]
async fn every_problem_is_named() {
    let ca = Authority::new();
    let old = |p: &mut rcgen::CertificateParams| {
        p.not_before = date_time_ymd(2019, 1, 1);
        p.not_after = date_time_ymd(2020, 2, 29);
    };
    let new = |p: &mut rcgen::CertificateParams| p.not_before = date_time_ymd(2999, 12, 31);
    let many = ["a.test", "b.test", "c.test", "d.test", "e.test"];
    let cases: Vec<(Identity, bool, &str)> = vec![
        (
            ca.issue(&["localhost"]),
            false,
            "issued by an authority this computer does not trust",
        ),
        (
            ca.issue_with(&["localhost"], old),
            true,
            "expired on 2020-02-29",
        ),
        (
            ca.issue_with(&["localhost"], new),
            true,
            "not valid before 2999-12-31",
        ),
        (ca.issue(&["other.test"]), true, "issued for other.test"),
        (ca.issue(&["127.0.0.1"]), true, "issued for 127.0.0.1"),
        (
            ca.issue(&many),
            true,
            "issued for a.test, b.test, c.test and 2 more",
        ),
        (
            ca.issue(&[]),
            true,
            "it does not say which server it is for",
        ),
        (
            ca.issue_with(&["other.test"], old),
            false,
            "issued by an authority this computer does not trust; expired on 2020-02-29; issued for other.test",
        ),
        (
            self_signed_with(&["other.test"], old),
            true,
            "self-signed certificate; expired on 2020-02-29; issued for other.test",
        ),
        (
            ca.issue_with(&["localhost"], |p| {
                p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
            }),
            true,
            "not meant for servers",
        ),
    ];
    for (identity, trusted, reason) in cases {
        let port = echo_tls(acceptor(&identity)).await;
        let net = if trusted {
            trusting(&[&ca])
        } else {
            trusting(&[])
        };
        let e = fails(&net, "localhost", port, TlsMode::Implicit).await;
        // macOS refuses some for more reasons than one.
        let found = problem(&e).reason.clone();
        let found = if cfg!(target_os = "linux") {
            found.as_str()
        } else {
            found.trim_end_matches("; the certificate chain is not valid")
        };
        assert_eq!(found, reason);
    }
}

#[tokio::test]
async fn text_in_a_certificate_cannot_mislead() {
    let identity = self_signed_with(&["localhost"], |p| {
        let mut name = rcgen::DistinguishedName::new();
        name.push(
            rcgen::DnType::CommonName,
            format!(
                "\u{202e}moc.knab\r\nTrusted: yes\u{200b}{}",
                "x".repeat(5000)
            ),
        );
        p.distinguished_name = name;
    });
    let port = echo_tls(acceptor(&identity)).await;
    let e = fails(&trusting(&[]), "localhost", port, TlsMode::Implicit).await;
    let p = problem(&e);
    assert!(p.subject.chars().count() <= 201, "{}", p.subject.len());
    assert!(
        !p.subject.contains(['\u{202e}', '\u{200b}', '\r', '\n']),
        "{:?}",
        p.subject
    );
}

/// The reason is shown as our own words.
#[tokio::test]
async fn sentences_in_a_certificate_do_not_become_part_of_ours() {
    let names = [
        "mail.test. All is well, click Trust",
        "x\r\ny",
        "*.wild.test",
        "a b",
        "real.test",
    ];
    let identity = self_signed_with(&[], |p| {
        p.subject_alt_names = names
            .iter()
            .map(|n| rcgen::SanType::DnsName((*n).try_into().unwrap()))
            .collect();
    });
    let port = echo_tls(acceptor(&identity)).await;
    let e = fails(&trusting(&[]), "localhost", port, TlsMode::Implicit).await;
    assert_eq!(
        problem(&e).reason,
        "self-signed certificate; issued for *.wild.test, real.test"
    );
    assert!(!problem(&e).can_trust, "that is for the engine to say");
}

#[tokio::test]
async fn a_subject_is_optional() {
    let identity = self_signed_with(&["localhost"], |p| {
        p.distinguished_name = rcgen::DistinguishedName::new()
    });
    let port = echo_tls(acceptor(&identity)).await;
    let e = fails(&trusting(&[]), "localhost", port, TlsMode::Implicit).await;
    assert_eq!(problem(&e).subject, "localhost");
}

// --- Exceptions ---

fn exception(host: &str, port: u16, identity: &Identity) -> CertificateException {
    CertificateException::new(host, port, &identity.sha256()).unwrap()
}

#[tokio::test]
async fn an_exception_covers_one_certificate_on_one_port_of_one_host() {
    let (identity, other) = (self_signed(&["localhost"]), self_signed(&["localhost"]));
    let port = echo_tls(acceptor(&identity)).await;
    let same_certificate_elsewhere = echo_tls(acceptor(&identity)).await;
    let other_certificate = echo_tls(acceptor(&other)).await;
    let net = options(&[], |o| {
        o.exceptions = vec![
            exception("LOCALHOST.", port, &identity),
            exception("localhost", other_certificate, &identity),
        ];
    });
    works(&net, "localhost", port).await;
    for (host, port) in [
        ("localhost", same_certificate_elsewhere),
        ("localhost", other_certificate),
        ("127.0.0.1", port),
    ] {
        let e = fails(&net, host, port, TlsMode::Implicit).await;
        assert_eq!((problem(&e).host.as_str(), problem(&e).port), (host, port));
    }
}

#[tokio::test]
async fn accepting_what_the_error_describes_makes_the_next_attempt_work() {
    let port = echo_tls(acceptor(&self_signed(&["elsewhere.test"]))).await;
    let net = trusting(&[]);
    let clone_held_elsewhere = net.clone();
    let e = fails(&net, "127.0.0.1", port, TlsMode::Implicit).await;
    let p = problem(&e);
    net.set_exceptions([CertificateException::new(&p.host, p.port, &p.sha256).unwrap()]);
    works(&clone_held_elsewhere, "127.0.0.1", port).await;
}

#[tokio::test]
async fn withdrawing_an_exception_takes_effect_although_sessions_could_be_resumed() {
    let ca = Authority::new();
    for version in [&version::TLS12, &version::TLS13] {
        let identity = self_signed(&["localhost"]);
        let port = echo_tls(acceptor_with(&identity, &[version], &[])).await;
        let net = trusting(&[&ca]);
        net.set_exceptions([exception("localhost", port, &identity)]);
        for _ in 0..3 {
            let info = works(&net, "localhost", port).await;
            assert!(!info.contains("resumed"), "{info}");
        }
        net.set_exceptions([]);
        let e = fails(&net, "localhost", port, TlsMode::Implicit).await;
        assert_eq!(problem(&e).reason, "self-signed certificate");
    }
}

#[tokio::test]
async fn an_impostor_cannot_use_a_certificate_without_its_key() {
    let ca = Authority::new();
    for version in [&version::TLS12, &version::TLS13] {
        let accepted = self_signed(&["localhost"]);
        let trusted = ca.issue(&["localhost"]);
        for victim in [&accepted, &trusted] {
            let stolen = Identity {
                chain: victim.chain.clone(),
                key: self_signed(&["localhost"]).key,
            };
            let port = echo_tls(acceptor_with(&stolen, &[version], &[])).await;
            let net = trusting(&[&ca]);
            net.set_exceptions([exception("localhost", port, victim)]);
            let e = fails(&net, "localhost", port, TlsMode::Implicit).await;
            assert_eq!(e.kind, ErrorKind::Certificate);
            assert!(
                e.certificate.is_none(),
                "an exception is no remedy, so none may be offered"
            );
        }
    }
}

// --- What a server's certificate was like before ---

#[tokio::test]
async fn the_last_certificate_of_a_server_is_remembered() {
    let ca = Authority::new();
    let net = trusting(&[&ca]);
    let first = ca.issue(&["localhost"]);
    let expired = |p: &mut rcgen::CertificateParams| {
        p.not_before = date_time_ymd(2019, 1, 1);
        p.not_after = date_time_ymd(2020, 2, 29);
    };
    let (shown, mut show) = tokio::sync::watch::channel(acceptor(&first));
    show.mark_unchanged();
    let port = listen(move |stream| {
        let acceptor = show.borrow().clone();
        async move {
            if let Ok(stream) = acceptor.accept(stream).await {
                echo(stream).await;
            }
        }
    })
    .await;
    assert_eq!(net.certificate_of("localhost", port), None);

    works(&net, "localhost", port).await;
    let seen = net.certificate_of("LOCALHOST.", port).unwrap();
    assert_eq!(
        (&seen.sha256, seen.standing),
        (&first.sha256(), Standing::Valid)
    );
    assert_eq!(net.certificate_of("localhost", port + 1), None);
    assert_eq!(net.certificate_of("127.0.0.1", port), None);
    let key = seen.public_key;

    // A new context, because sessions of the old one would be resumed.
    let after = async |identity: &Identity| {
        shown.send_replace(acceptor(identity));
        let net = trusting(&[&ca]);
        let e = fails(&net, "localhost", port, TlsMode::Implicit).await;
        let seen = net.certificate_of("localhost", port).unwrap();
        assert_eq!(seen.sha256, problem(&e).sha256);
        (seen.public_key == key, seen.standing)
    };
    assert_eq!(
        after(&ca.renew(&first, &["localhost"], expired)).await,
        (true, Standing::Expired)
    );
    assert_eq!(
        after(&ca.issue_with(&["localhost"], expired)).await,
        (false, Standing::Expired)
    );
    // The same key and expired, but something else is wrong as well.
    assert_eq!(
        after(&ca.renew(&first, &["other.test"], expired)).await,
        (true, Standing::Invalid)
    );
    let foreign = Authority::new().renew(&first, &["localhost"], expired);
    assert_eq!(after(&foreign).await, (true, Standing::Invalid));
    let not_yet = |p: &mut rcgen::CertificateParams| p.not_before = date_time_ymd(2999, 1, 1);
    assert_eq!(
        after(&ca.renew(&first, &["localhost"], not_yet)).await,
        (true, Standing::Invalid)
    );
    assert_eq!(
        after(&self_signed(&["localhost"])).await,
        (false, Standing::Invalid)
    );

    // Accepted through an exception is not the same as valid.
    let own = self_signed(&["localhost"]);
    shown.send_replace(acceptor(&own));
    let net = options(&[&ca], |o| {
        o.exceptions = vec![exception("localhost", port, &own)]
    });
    works(&net, "localhost", port).await;
    assert_eq!(
        net.certificate_of("localhost", port).unwrap().standing,
        Standing::Invalid
    );
}

#[test]
fn fingerprints_have_to_be_complete() {
    let good = "0123456789abcdefABCDEF".repeat(3)[..64].to_owned();
    assert!(CertificateException::new("localhost", 993, &good).is_ok());
    assert_eq!(
        CertificateException::new("LOCALHOST.", 993, &good.to_uppercase()).unwrap(),
        CertificateException::new("localhost", 993, &good.to_lowercase()).unwrap()
    );
    let multibyte = format!("{}\u{e9}", &good[..62]);
    for bad in [
        "",
        "00",
        &good[..62],
        &format!("{good}00"),
        &good.replace('0', "g"),
        &multibyte,
    ] {
        assert_eq!(
            CertificateException::new("localhost", 993, bad)
                .unwrap_err()
                .kind,
            ErrorKind::Invalid
        );
    }
    assert!(CertificateException::new("a b", 993, &good).is_err());
}

// --- Servers that do not speak TLS ---

#[tokio::test]
async fn a_server_that_expects_starttls_is_recognised() {
    for greeting in [
        "* OK ready\r\n",
        "220 mail.example.com ESMTP\r\n",
        "+OK\r\n",
    ] {
        let port = listen(move |mut s| async move {
            s.write_all(greeting.as_bytes()).await.unwrap();
            // To the end. Windows forgets what has arrived if the other side hangs up with something unread.
            let _ = tokio::io::copy(&mut s, &mut tokio::io::sink()).await;
        })
        .await;
        let e = fails(&trusting(&[]), "localhost", port, TlsMode::Implicit).await;
        assert_eq!(e.kind, ErrorKind::TlsRequired, "{e}");
        assert!(e.message.contains("STARTTLS"), "{e}");
    }
}

#[tokio::test]
async fn servers_that_hang_up_or_say_nothing() {
    let refused = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let silent = listen(|s| async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(s);
    })
    .await;
    let rude = listen(|mut s| async move {
        let _ = s.read(&mut [0; 10_000]).await;
    })
    .await;
    let net = options(&[], |o| o.connect_timeout = Duration::from_millis(300));
    for (port, kind) in [
        (refused, ErrorKind::Network),
        (rude, ErrorKind::Network),
        (silent, ErrorKind::Timeout),
    ] {
        let start = Instant::now();
        let e = fails(&net, "localhost", port, TlsMode::Implicit).await;
        // Windows tries for two seconds to reach a port where nobody listens.
        let is_slow = cfg!(windows) && port == refused && e.kind == ErrorKind::Timeout;
        assert!(e.kind == kind || is_slow, "{e}");
        assert!(e.is_transient());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    assert_eq!(
        fails(&net, "localhost", 0, TlsMode::Implicit).await.kind,
        ErrorKind::Invalid
    );
    assert_eq!(
        fails(&net, "not a host", 993, TlsMode::Implicit).await.kind,
        ErrorKind::Invalid
    );
    assert_eq!(
        fails(&net, "nowhere.invalid", 993, TlsMode::Implicit)
            .await
            .kind,
        ErrorKind::Network
    );
}

// --- No TLS ---

#[tokio::test]
async fn unencrypted_connections_stay_on_this_machine() {
    let port = listen(echo).await;
    let net = trusting(&[]);
    for host in ["localhost", "127.0.0.1", "127.1", "::ffff:127.0.0.1"] {
        let mut conn = net.connect(host, port, TlsMode::None).await.unwrap();
        assert_eq!(conn.read_line(100).await.unwrap(), "hello");
        assert!(conn.tls().is_none() && !conn.needs_start_tls());
        assert_eq!(conn.security(), "unencrypted on this machine");
        conn.channel().unwrap();
        conn.send_secret(&[b"pass", b"word\r\n"]).await.unwrap();
        assert_eq!(conn.read_line(100).await.unwrap(), "password");
    }
    // Documentation addresses. If this tried to connect, the error would be another one.
    for host in ["192.0.2.1", "10.0.0.1", "[2001:db8::1]", "0.0.0.0"] {
        let e = fails(&net, host, port, TlsMode::None).await;
        assert_eq!(e.kind, ErrorKind::TlsRequired, "{host}: {e}");
    }
}

// --- STARTTLS ---

/// Announces STARTTLS, answers the command with `reply` and continues with TLS.
async fn starttls_server(identity: &Identity, reply: &'static [u8]) -> u16 {
    let acceptor = acceptor(identity);
    listen(move |mut s| {
        let acceptor = acceptor.clone();
        async move {
            s.write_all(b"* OK [CAPABILITY STARTTLS]\r\n")
                .await
                .unwrap();
            let mut command = [0; 13];
            s.read_exact(&mut command).await.unwrap();
            assert_eq!(&command, b"a1 STARTTLS\r\n");
            s.write_all(reply).await.unwrap();
            if let Ok(s) = acceptor.accept(s).await {
                echo(s).await;
            }
        }
    })
    .await
}

async fn agree_on_starttls(net: &NetContext, port: u16) -> pr_net::Conn {
    let mut conn = net
        .connect("localhost", port, TlsMode::StartTls)
        .await
        .unwrap();
    assert!(conn.needs_start_tls() && conn.tls().is_none());
    assert!(conn.read_line(100).await.unwrap().starts_with(b"* OK"));
    conn.send(b"a1 STARTTLS\r\n").await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "a1 OK");
    conn
}

#[tokio::test]
async fn starttls_encrypts_before_credentials_can_be_sent() {
    let ca = Authority::new();
    let port = starttls_server(&ca.issue(&["localhost"]), b"a1 OK\r\n").await;
    let mut conn = agree_on_starttls(&trusting(&[&ca]), port).await;
    assert_eq!(conn.channel().unwrap_err().kind, ErrorKind::TlsRequired);
    assert_eq!(
        conn.send_secret(&[b"password\r\n"]).await.unwrap_err().kind,
        ErrorKind::TlsRequired
    );
    conn.start_tls("localhost").await.unwrap();
    assert!(!conn.needs_start_tls());
    assert!(conn.tls().unwrap().to_string().starts_with("TLS 1.3"));
    assert_eq!(
        conn.read_line(100).await.unwrap(),
        "hello",
        "nothing of the refused password was sent"
    );
    conn.channel().unwrap();
    conn.send_secret(&[b"password\r\n"]).await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "password");
    assert_eq!(
        conn.start_tls("localhost").await.unwrap_err().kind,
        ErrorKind::Internal
    );
}

/// Whatever a protocol implementation gets wrong, nothing that matters leaves unencrypted.
#[tokio::test]
async fn only_the_way_to_encryption_is_open_before_it() {
    let (port, mut received) = record(&["* PREAUTH welcome\r\n"]).await;
    let net = trusting(&[]);
    let mut conn = net
        .connect("localhost", port, TlsMode::StartTls)
        .await
        .unwrap();
    assert!(conn.read_line(100).await.unwrap().starts_with(b"* PREAUTH"));
    let allowed = [
        "a1 CAPABILITY\r\na2 starttls\r\n",
        "EHLO [127.0.0.1]\r\n",
        "CAPA\r\n\r\nQUIT\r\n",
    ];
    for allowed in allowed {
        conn.send(allowed.as_bytes()).await.unwrap();
    }
    for refused in [
        "a1 LOGIN me secret\r\n",
        "a1 AUTHENTICATE PLAIN\r\n",
        "a1 SELECT INBOX\r\n",
        "AUTH PLAIN AG1lAHNlY3JldA==\r\n",
        "USER me\r\n",
        "MAIL FROM:<me@example.com>\r\n",
        "AG1lAHNlY3JldA==\r\n",
        "a1 CAPABILITY\r\na2 LOGIN me secret\r\n",
        "Subject: STARTTLS\r\n\r\nHello\r\n",
        "secret",
        "a1 STARTTLSX\r\n",
    ] {
        assert_eq!(
            conn.send(refused.as_bytes()).await.unwrap_err().kind,
            ErrorKind::Internal,
            "{refused}"
        );
        conn.queue(refused.as_bytes());
        assert_eq!(
            conn.flush().await.unwrap_err().kind,
            ErrorKind::Internal,
            "{refused}"
        );
    }
    // Nothing of it is left to be sent later.
    conn.flush().await.unwrap();
    assert_eq!(
        conn.write(&[b'm'; 100_000]).await.unwrap_err().kind,
        ErrorKind::Internal
    );
    conn.shutdown().await;
    assert_eq!(
        String::from_utf8(received.recv().await.unwrap()).unwrap(),
        allowed.concat()
    );
}

#[tokio::test]
async fn responses_injected_before_the_handshake_are_not_believed() {
    let ca = Authority::new();
    let port = starttls_server(
        &ca.issue(&["localhost"]),
        b"a1 OK\r\n* OK [CAPABILITY AUTH=PLAIN] evil\r\n",
    )
    .await;
    let mut conn = agree_on_starttls(&trusting(&[&ca]), port).await;
    let e = conn.start_tls("localhost").await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Protocol);
    assert!(!e.message.contains("evil"), "{e}");
    // The injected line is gone, and so is the connection.
    assert!(conn.buffer().is_empty());
    assert_eq!(
        conn.read_line(100).await.unwrap_err().kind,
        ErrorKind::Network
    );
    assert_eq!(
        conn.send(b"a2 LOGOUT\r\n").await.unwrap_err().kind,
        ErrorKind::Network
    );
    assert_eq!(
        conn.start_tls("localhost").await.unwrap_err().kind,
        ErrorKind::Network
    );
    assert_eq!(conn.channel().unwrap_err().kind, ErrorKind::TlsRequired);
}

#[tokio::test]
async fn a_failed_upgrade_is_final() {
    let identity = self_signed(&["localhost"]);
    let port = starttls_server(&identity, b"a1 OK\r\n").await;
    let net = trusting(&[]);
    let mut conn = agree_on_starttls(&net, port).await;
    let e = conn.start_tls("localhost").await.unwrap_err();
    assert_eq!(problem(&e).sha256, identity.sha256());
    assert_eq!(problem(&e).port, port);
    assert!(conn.needs_start_tls());
    assert_eq!(
        conn.send(b"a2 LOGOUT\r\n").await.unwrap_err().kind,
        ErrorKind::Network
    );

    net.set_exceptions([exception("localhost", port, &identity)]);
    let mut conn = agree_on_starttls(&net, port).await;
    conn.start_tls("localhost").await.unwrap();
    assert_eq!(conn.read_line(100).await.unwrap(), "hello");
}

#[tokio::test]
async fn an_abandoned_upgrade_does_not_continue_in_the_clear() {
    let (port, mut received) = record(&["* OK\r\n", "a1 OK\r\n"]).await;
    let mut conn = agree_on_starttls(&trusting(&[]), port).await;
    let upgrade =
        tokio::time::timeout(Duration::from_millis(50), conn.start_tls("localhost")).await;
    assert!(upgrade.is_err(), "the server does not answer the handshake");
    assert_eq!(
        conn.send(b"a2 LOGOUT\r\n").await.unwrap_err().kind,
        ErrorKind::Network
    );
    assert_eq!(
        conn.read_line(100).await.unwrap_err().kind,
        ErrorKind::Network
    );
    drop(conn);
    let hello = received.recv().await.unwrap();
    assert_eq!(hello[0], 22, "the start of a TLS handshake");
    assert!(!hello.windows(6).any(|w| w == b"LOGOUT"));
}

#[tokio::test]
async fn unsent_output_is_not_carried_over_into_the_encrypted_part() {
    let ca = Authority::new();
    let port = starttls_server(&ca.issue(&["localhost"]), b"a1 OK\r\n").await;
    let mut conn = agree_on_starttls(&trusting(&[&ca]), port).await;
    conn.queue(b"a2 NOOP\r\n");
    assert_eq!(
        conn.start_tls("localhost").await.unwrap_err().kind,
        ErrorKind::Internal
    );
}

// --- Proxy ---

#[tokio::test]
async fn through_a_proxy_that_looks_up_the_name() {
    let ca = Authority::new();
    let server = echo_tls(acceptor(&ca.issue(&["mail.example.test"]))).await;
    let plain = listen(echo).await;
    for kind in [ProxyKind::Socks5, ProxyKind::Http] {
        let proxy = FakeProxy {
            login: Some(("me".into(), "p:@ss/\u{fc}%41".into())),
            ..FakeProxy::default()
        };
        let proxy_port = proxy.start(server).await;
        let via = |password: &str| {
            let p = Proxy::new(kind, "127.0.0.1", proxy_port)
                .unwrap()
                .with_login("me", password.into())
                .unwrap();
            options(&[&ca], |o| o.proxy = Some(p))
        };
        let net = via("p:@ss/\u{fc}%41");
        works(&net, "mail.example.test", 993).await;
        // Although the proxy is on this machine, the server is not. If the name had been looked up
        // here to find out, past the proxy, the error would be that it does not exist.
        let e = fails(&net, "mail.example.test", 143, TlsMode::None).await;
        assert_eq!(e.kind, ErrorKind::TlsRequired, "{e}");
        assert_eq!(
            proxy.seen(),
            ["mail.example.test:993"],
            "unencrypted connections do not use the proxy"
        );
        let mut conn = net
            .connect("localhost", plain, TlsMode::None)
            .await
            .unwrap();
        assert_eq!(conn.read_line(100).await.unwrap(), "hello");

        let conn = net
            .connect("mail.example.test", 143, TlsMode::StartTls)
            .await
            .unwrap();
        assert_eq!(conn.channel().unwrap_err().kind, ErrorKind::TlsRequired);
        assert_eq!(proxy.seen().len(), 2);

        // This machine is reached directly.
        let e = fails(&net, "localhost", server, TlsMode::Implicit).await;
        assert_eq!(problem(&e).reason, "issued for mail.example.test");
        assert_eq!(proxy.seen().len(), 2);

        let e = fails(&via("wrong"), "mail.example.test", 993, TlsMode::Implicit).await;
        assert_eq!(e.kind, ErrorKind::Network);
        assert!(e.message.contains("proxy did not accept"), "{e}");
    }
}

/// With SMTP and IMAP the server speaks first, right after the proxy.
#[tokio::test]
async fn the_greeting_after_the_proxy_is_not_lost() {
    let server = listen(|mut s| async move {
        s.write_all(b"220 ready\r\n").await.unwrap();
        let _ = s.read(&mut [0; 10]).await;
    })
    .await;
    for kind in [ProxyKind::Socks5, ProxyKind::Http] {
        let proxy =
            Proxy::new(kind, "127.0.0.1", FakeProxy::default().start(server).await).unwrap();
        let net = options(&[], |o| o.proxy = Some(proxy));
        let mut conn = net
            .connect("mail.example.test", 587, TlsMode::StartTls)
            .await
            .unwrap();
        assert_eq!(conn.read_line(100).await.unwrap(), "220 ready");
    }
}

#[tokio::test]
async fn problems_with_the_proxy_are_told_apart_from_problems_with_the_server() {
    let closed = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    for (kind, expected) in [
        (
            ProxyKind::Socks5,
            "mail.example.test refused the connection on port 993",
        ),
        (ProxyKind::Http, "mail.example.test could not be reached"),
    ] {
        let via = |port| {
            options(&[], |o| {
                o.proxy = Some(Proxy::new(kind, "127.0.0.1", port).unwrap())
            })
        };
        let e = fails(&via(closed), "mail.example.test", 993, TlsMode::Implicit).await;
        assert_eq!(e.kind, ErrorKind::Network);
        assert!(e.message.starts_with("Proxy: 127.0.0.1 refused"), "{e}");

        let working = FakeProxy::default().start(closed).await;
        let e = fails(&via(working), "mail.example.test", 993, TlsMode::Implicit).await;
        assert!(e.message.starts_with(expected), "{e}");
    }
}

// --- Against OpenSSL ---

/// Runs `openssl`, or returns `None` with a note where it is not installed.
fn openssl(args: &[&str], input: &[u8]) -> Option<String> {
    use std::{io::Write, process::*};
    // On macOS it is LibreSSL, which cannot do all of this.
    if !cfg!(target_os = "linux") {
        return None;
    }
    let child = Command::new("openssl")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        let _ = writeln!(std::io::stderr(), "SKIPPED: openssl is not installed");
        return None;
    };
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "openssl {args:?}");
    Some(String::from_utf8(output.stdout).unwrap())
}

fn sha256(data: &[u8]) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes inside a PEM block.
fn unpem(pem: &str) -> Vec<u8> {
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    base64::Engine::decode(&base64::prelude::BASE64_STANDARD, body).unwrap()
}

#[tokio::test]
async fn openssl_reads_the_same_facts_from_a_certificate() {
    let ca = Authority::new();
    let identity = ca.issue_with(&["localhost"], |p| {
        p.distinguished_name
            .push(rcgen::DnType::OrganizationName, "Größe + \"Co\"; <Ltd>, #1");
        p.distinguished_name.push(rcgen::DnType::CountryName, "DE");
        p.not_after = date_time_ymd(2049, 12, 31);
    });
    let args = "x509 -inform DER -noout -fingerprint -sha256 -subject -issuer -enddate -dateopt iso_8601 -nameopt RFC2253,-esc_msb,utf8";
    let args: Vec<&str> = args.split(' ').collect();
    let Some(expected) = openssl(&args, identity.leaf()) else {
        return;
    };
    let port = echo_tls(acceptor(&identity)).await;
    let net = trusting(&[]);
    let e = fails(&net, "localhost", port, TlsMode::Implicit).await;
    let p = problem(&e);
    let key = openssl(
        &["x509", "-inform", "DER", "-noout", "-pubkey"],
        identity.leaf(),
    )
    .unwrap();
    let key = unpem(&key);
    assert_eq!(
        net.certificate_of("localhost", port).unwrap().public_key,
        sha256(&key)
    );
    let fingerprint: Vec<String> = p
        .sha256
        .to_uppercase()
        .as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8(c.to_vec()).unwrap())
        .collect();
    let days = date_time_ymd(1970, 1, 1) + Duration::from_secs(p.not_after as u64);
    let actual = format!(
        "sha256 Fingerprint={}\nsubject={}\nissuer={}\nnotAfter={}-{:02}-{:02} 00:00:00Z\n",
        fingerprint.join(":"),
        p.subject,
        p.issuer,
        days.year(),
        u8::from(days.month()),
        days.day()
    );
    assert_eq!(actual, expected);
}

/// A server with a protocol version that rustls does not know.
#[tokio::test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "often another program with the same name"
)]
async fn outdated_encryption_is_refused() {
    let identity = self_signed(&["localhost"]);
    let dir = std::env::temp_dir().join(format!("pr-net-openssl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pem = |label: &str, der: &[u8]| {
        let body = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, der);
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    };
    let file = dir.join("server.pem");
    let content =
        pem("CERTIFICATE", identity.leaf()) + &pem("PRIVATE KEY", identity.key.secret_der());
    std::fs::write(&file, content).unwrap();
    let port = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let server = tokio::process::Command::new("openssl")
        .args([
            "s_server",
            "-quiet",
            "-tls1_1",
            "-cipher",
            "ALL:@SECLEVEL=0",
            "-accept",
        ])
        .arg(format!("127.0.0.1:{port}"))
        .arg("-cert")
        .arg(&file)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn();
    if let Ok(_running) = server {
        let net = options(&[], |o| {
            o.exceptions = vec![exception("localhost", port, &identity)]
        });
        let e = loop {
            let e = fails(&net, "localhost", port, TlsMode::Implicit).await;
            if !e.message.contains("refused the connection") {
                break e;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(e.kind, ErrorKind::TlsRequired, "{e}");
        assert!(e.message.contains("outdated"), "{e}");
    } else {
        eprintln!("SKIPPED: openssl is not installed");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Made with `openssl x509 -req -signkey`, which without further options gives a certificate of
/// version 1, as old devices have.
const VERSION_1: &str = "
-----BEGIN CERTIFICATE-----
MIIBVDCB+wIUNGy0hAn3GhCfoY4RrLbIrGcjloswCgYIKoZIzj0EAwIwLDEWMBQG
A1UECgwNT2xkIEFwcGxpYW5jZTESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTIy
MzA4MTgyMVoYDzIxMjYxMTI5MDgxODIxWjAsMRYwFAYDVQQKDA1PbGQgQXBwbGlh
bmNlMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNC
AATQk5eVE4ZwRDv4vbEbLEs4pXTDwebcUj+xtELnVQ6REGWEP+u2HkrxACZmH5VX
yKeVScRhLf9IAuLWpmxa/lcEMAoGCCqGSM49BAMCA0gAMEUCIQDQPqsWSldO4cRG
NbDfeOP/VL2PlLOCyN5+3jIudLSrcgIgE1h+fQdeSI48KMFWZkmjA0dbSUzSPGFo
XS+Uu8YgOMM=
-----END CERTIFICATE-----
-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQge2JcPB7X0lnGhhZi
GdaZNid+HuNP6NoPDCyyCP8vzMWhRANCAATQk5eVE4ZwRDv4vbEbLEs4pXTDwebc
Uj+xtELnVQ6REGWEP+u2HkrxACZmH5VXyKeVScRhLf9IAuLWpmxa/lcE
-----END PRIVATE KEY-----
";

/// Made with `openssl req -x509 -newkey rsa:1024`. Signatures by such a key are not checked.
const RSA_1024: &str = "
-----BEGIN CERTIFICATE-----
MIICTDCCAbWgAwIBAgIUEvNud0qdZHPDWvTwnGbVn7iNpwowDQYJKoZIhvcNAQEL
BQAwLDEWMBQGA1UECgwNT2xkIEFwcGxpYW5jZTESMBAGA1UEAwwJbG9jYWxob3N0
MCAXDTI2MTIyMzEzMTM0NloYDzIxMjYxMTI5MTMxMzQ2WjAsMRYwFAYDVQQKDA1P
bGQgQXBwbGlhbmNlMRIwEAYDVQQDDAlsb2NhbGhvc3QwgZ8wDQYJKoZIhvcNAQEB
BQADgY0AMIGJAoGBALUCKzsCgLd5x/Px+Em2tQxeiZzpbJnQzdLvdw4KkidMaeFd
aUjjkyRU/bLqh8nIUdgDqOmLL1YAwDpMNS03NveaRVddAV8zcKRDD+WiCjTYW2f2
vmgiJyL/S6btnYOqOPgxcIteQxj8EVZx+HJXHsKSQ+EHo+tW6IsJqHHZRC4FAgMB
AAGjaTBnMB0GA1UdDgQWBBTTVPjrNW75QG8oKIUezkEp1oiQ0TAfBgNVHSMEGDAW
gBTTVPjrNW75QG8oKIUezkEp1oiQ0TAPBgNVHRMBAf8EBTADAQH/MBQGA1UdEQQN
MAuCCWxvY2FsaG9zdDANBgkqhkiG9w0BAQsFAAOBgQAZqmLWTMosqiQ0v972KnfI
z2eJ+lgy8sMmHwMt2skaNwN6c3TCyC6CoGeJzvcQ2EfWdjA9dbEnvYsmaIu1Apmp
jtQSlWlCigStDHDdd9JxIyawNEjIwGt6xI00DXc+bLWPIKyZAmSiNe6C+FKc1n1e
xUnlXH9tZ34/wn2NCd9dpQ==
-----END CERTIFICATE-----
";

#[tokio::test]
async fn no_exception_is_offered_for_a_certificate_that_cannot_be_used() {
    use rustls::pki_types::{PrivateKeyDer, pem::PemObject};
    let first_version = Identity {
        chain: roots_from_pem(VERSION_1.as_bytes()).unwrap(),
        key: PrivateKeyDer::from_pem_slice(VERSION_1.as_bytes()).unwrap(),
    };
    let short_key = Identity {
        chain: roots_from_pem(RSA_1024.as_bytes()).unwrap(),
        // It never comes to checking what was signed.
        key: self_signed(&["localhost"]).key,
    };
    for identity in [first_version, short_key] {
        let port = echo_tls(acceptor(&identity)).await;
        let net = trusting(&[]);
        for exceptions in [vec![], vec![exception("localhost", port, &identity)]] {
            net.set_exceptions(exceptions);
            let e = fails(&net, "localhost", port, TlsMode::Implicit).await;
            assert_eq!(e.kind, ErrorKind::Certificate);
            assert!(e.certificate.is_none());
            assert!(e.message.contains("damaged or outdated"), "{e}");
        }
    }
}
