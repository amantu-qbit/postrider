use super::{
    scram::{ChannelBinding, Hash, Scram},
    *,
};
use crate::{
    CertificateException, NetContext, NetOptions,
    testing::{Dice, acceptor_with, echo_tls, self_signed},
};
use base64::prelude::BASE64_STANDARD;
use pr_types::{ErrorKind, TlsMode};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const EXPORTED: [u8; 32] = {
    let mut bytes = [0; 32];
    let mut i = 0;
    while i < 32 {
        bytes[i] = i as u8;
        i += 1;
    }
    bytes
};

fn channel(bound: bool) -> Channel {
    Channel::new(
        "server.example.com".into(),
        143,
        bound.then_some(Binding(EXPORTED)),
    )
}

fn password(s: &str) -> Credential {
    Credential::Password(s.into())
}

fn token(s: &str) -> Credential {
    Credential::Bearer(s.into())
}

fn choose(offered: &str, method: AuthMethod, credential: &Credential, bound: bool) -> Result<Sasl> {
    let offered: Vec<&str> = offered.split_whitespace().collect();
    let options = SaslOptions {
        offered: &offered,
        method,
        username: "user@example.com",
        credential,
    };
    Sasl::new(&options, &channel(bound))
}

fn start(mechanism: &str, username: &str, credential: &Credential) -> Sasl {
    let options = SaslOptions {
        offered: &[mechanism],
        method: AuthMethod::Auto,
        username,
        credential,
    };
    let sasl = Sasl::new(&options, &channel(true)).unwrap();
    assert_eq!(sasl.mechanism(), mechanism);
    sasl
}

fn plain(answer: &str) -> String {
    String::from_utf8(BASE64_STANDARD.decode(answer).unwrap()).unwrap()
}

fn kind<T>(result: Result<T>) -> ErrorKind {
    match result {
        Ok(_) => panic!("must fail"),
        Err(e) => e.kind,
    }
}

// --- SCRAM: known exchanges ---

struct Exchange {
    hash: Hash,
    binding: ChannelBinding,
    username: &'static str,
    password: &'static str,
    nonce: &'static str,
    messages: [&'static str; 4],
}

impl Exchange {
    fn client(&self) -> Scram {
        Scram::new(self.hash, self.username, self.binding, self.nonce.into())
    }

    fn check(&self) {
        let [client_first, server_first, client_final, server_final] = self.messages;
        let mut scram = self.client();
        assert_eq!(
            *scram.respond(b"", self.password).unwrap(),
            client_first.as_bytes()
        );
        let answer = scram
            .respond(server_first.as_bytes(), self.password)
            .unwrap();
        assert_eq!(std::str::from_utf8(&answer).unwrap(), client_final);
        assert!(!scram.verified());
        assert!(
            scram
                .respond(server_final.as_bytes(), self.password)
                .unwrap()
                .is_empty()
        );
        assert!(scram.verified());
    }
}

/// RFC 5802, section 5.
const RFC_5802: Exchange = Exchange {
    hash: Hash::Sha1,
    binding: ChannelBinding::Unavailable,
    username: "user",
    password: "pencil",
    nonce: "fyko+d2lbbFgONRv9qkxdawL",
    messages: [
        "n,,n=user,r=fyko+d2lbbFgONRv9qkxdawL",
        "r=fyko+d2lbbFgONRv9qkxdawL3rfcNHYJY1ZVvWVs7j,s=QSXCR+Q6sek8bf92,i=4096",
        "c=biws,r=fyko+d2lbbFgONRv9qkxdawL3rfcNHYJY1ZVvWVs7j,p=v0X8v3Bz2T0CJGbJQyF0X+HI4Ts=",
        "v=rmF9pqV8S7suAoZWja4dJRkFsKQ=",
    ],
};

/// RFC 7677, section 3.
const RFC_7677: Exchange = Exchange {
    hash: Hash::Sha256,
    binding: ChannelBinding::Unavailable,
    username: "user",
    password: "pencil",
    nonce: "rOprNGfwEbeRWgbNEkqO",
    messages: [
        "n,,n=user,r=rOprNGfwEbeRWgbNEkqO",
        "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096",
        "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=",
        "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=",
    ],
};

#[test]
fn scram_examples_of_the_standards() {
    RFC_5802.check();
    RFC_7677.check();
}

/// Recorded from both sides of the Python package scramp 1.5.0: escaping, SASLprep and channel
/// binding, for which the standards have no examples.
#[test]
fn scram_exchanges_of_another_implementation() {
    use ChannelBinding::{Unavailable, Used};
    const NONCE: &str = "0123456789abcdefghijklmn";
    const SERVER_FIRST: &str =
        "r=0123456789abcdefghijklmnSERVERNONCE%$,s=MDEyMzQ1Njc4OWFiY2RlZg==,i=5000";
    const PREPARED: &str = "\u{b5}\u{b4}\u{aa}\u{a0}\u{ad}x\u{2168}";
    let cases = [
        (
            Hash::Sha1,
            Unavailable,
            "us=er,n",
            "p\u{e4}ss w\u{f6}rd",
            "n,,n=us=3Der=2Cn,r=0123456789abcdefghijklmn",
            "c=biws,r=0123456789abcdefghijklmnSERVERNONCE%$,p=t4FlLvDUMqAzobTd1Uf+LJXlURY=",
            "v=0GC0Rn6rT1CJnXi8hZ5uHiWoQfQ=",
        ),
        (
            Hash::Sha1,
            Unavailable,
            "user",
            PREPARED,
            "n,,n=user,r=0123456789abcdefghijklmn",
            "c=biws,r=0123456789abcdefghijklmnSERVERNONCE%$,p=8khFzC9YFCftwzAczelbIFx5AqI=",
            "v=51G5J3gO38v5lyvu3aOYtCJ6e3c=",
        ),
        (
            Hash::Sha1,
            Used(EXPORTED),
            "user",
            "pencil",
            "p=tls-exporter,,n=user,r=0123456789abcdefghijklmn",
            "c=cD10bHMtZXhwb3J0ZXIsLAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f,r=0123456789abcdefghijklmnSERVERNONCE%$,p=vr5UKTXeZ5HnnfO+QDlpHCfr+QU=",
            "v=Kjc+xqqGjsIUzBOOk+s7T32Pqs8=",
        ),
        (
            Hash::Sha256,
            Unavailable,
            "us=er,n",
            "p\u{e4}ss w\u{f6}rd",
            "n,,n=us=3Der=2Cn,r=0123456789abcdefghijklmn",
            "c=biws,r=0123456789abcdefghijklmnSERVERNONCE%$,p=RdqgcEX11xYftCp/HZ0tC5Uw6LZsPr2V/r6t/P8ey+c=",
            "v=bc3q5RaZXhnOgTsnPEgmoTCKrH5uxSZoK9GSDfdWPeY=",
        ),
        (
            Hash::Sha256,
            Unavailable,
            "user",
            PREPARED,
            "n,,n=user,r=0123456789abcdefghijklmn",
            "c=biws,r=0123456789abcdefghijklmnSERVERNONCE%$,p=YjIe79PqMVs2baM0K2DV0x4j20JlURp4DkGeqKmnhHc=",
            "v=2cPoS5pBcAk4845jmHOv2/cuwlI/gAsYmuDQMPyZMkE=",
        ),
        (
            Hash::Sha256,
            Used(EXPORTED),
            "user",
            "pencil",
            "p=tls-exporter,,n=user,r=0123456789abcdefghijklmn",
            "c=cD10bHMtZXhwb3J0ZXIsLAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f,r=0123456789abcdefghijklmnSERVERNONCE%$,p=w1mvWGNu+7oiVYHmtKwPDJTnEqqxBATvu5J+q3WfeWc=",
            "v=n+jx7F646rbRuTF1aK/Q1NwXuR6O3SPrJG/zMQJSOL4=",
        ),
    ];
    for (hash, binding, username, password, first, last, proof) in cases {
        let messages = [first, SERVER_FIRST, last, proof];
        Exchange {
            hash,
            binding,
            username,
            password,
            nonce: NONCE,
            messages,
        }
        .check();
    }
}

/// The examples of RFC 4013, section 3, as far as they are not errors there.
#[test]
fn passwords_are_prepared() {
    // Two passwords are the same to SCRAM if they lead to the same proof.
    let proof = |password: &str| {
        let mut scram = RFC_7677.client();
        scram.respond(b"", password).unwrap();
        scram
            .respond(RFC_7677.messages[1].as_bytes(), password)
            .unwrap()
            .to_vec()
    };
    for (given, prepared) in [
        ("I\u{ad}X", "IX"),
        ("\u{aa}", "a"),
        ("\u{2168}", "IX"),
        ("a\u{3000}b", "a b"),
        ("u\u{308}", "\u{fc}"),
    ] {
        assert_eq!(proof(given), proof(prepared), "{given:?}");
        assert!(scram::is_ambiguous("user", given));
        assert!(!scram::is_ambiguous("user", prepared));
    }
    assert_ne!(proof("USER"), proof("user"));
}

// --- SCRAM: dishonest servers ---

fn after_first(exchange: &Exchange, server_first: &str) -> Result<Scram> {
    let mut scram = exchange.client();
    scram.respond(b"", exchange.password)?;
    scram.respond(server_first.as_bytes(), exchange.password)?;
    Ok(scram)
}

#[test]
fn a_server_that_does_not_know_the_password_is_found_out() {
    let [_, server_first, _, server_final] = RFC_7677.messages;
    let flipped = server_final.replace("6rri", "7rri");
    let truncated =
        BASE64_STANDARD.encode(&BASE64_STANDARD.decode(&server_final[2..]).unwrap()[..16]);
    let of_another_exchange = RFC_5802.messages[3];
    for wrong in [
        flipped.as_str(),
        "v=",
        "v=AAAA",
        &format!("v={truncated}"),
        of_another_exchange,
        "",
        "x=1",
        "v=?",
    ] {
        let mut scram = after_first(&RFC_7677, server_first).unwrap();
        assert_eq!(
            kind(scram.respond(wrong.as_bytes(), "pencil")),
            ErrorKind::Protocol,
            "{wrong}"
        );
        assert!(!scram.verified());
    }
    let mut scram = after_first(&RFC_7677, server_first).unwrap();
    assert_eq!(
        kind(scram.respond(b"e=invalid-proof", "pencil")),
        ErrorKind::Auth
    );
}

#[test]
fn unreasonable_first_messages_are_refused() {
    let [_, good, ..] = RFC_7677.messages;
    after_first(&RFC_7677, good).unwrap();
    after_first(&RFC_7677, &format!("{good},future=extension")).unwrap();
    let nonce = RFC_7677.nonce;
    let rest = "s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
    let bad = [
        // A nonce that is not ours, lacks the server's part, or merely contains ours.
        good.replace("r=rOpr", "r=rOpq"),
        format!("r={nonce},{rest}"),
        format!("r=x{nonce}y,{rest}"),
        format!("r=,{rest}"),
        format!("r={nonce}\u{7f},{rest}"),
        format!("r={nonce} x,{rest}"),
        // Too little and too much work.
        good.replace("i=4096", "i=4095"),
        good.replace("i=4096", "i=1"),
        good.replace("i=4096", "i=0"),
        good.replace("i=4096", "i=1000001"),
        good.replace("i=4096", "i=4294967295"),
        good.replace("i=4096", "i=4294971392"),
        good.replace("i=4096", "i=-4096"),
        good.replace("i=4096", "i="),
        // Damaged.
        good.replace("s=W22ZaJ0SNY7soEsUEjb6gQ==", "s="),
        good.replace("s=W22", "s=!!!"),
        good.replace(",s=", ",t="),
        good.replace(",i=4096", ""),
        format!("m=mandatory,{good}"),
        String::new(),
        ",,,".into(),
    ];
    for message in bad {
        assert_eq!(
            kind(after_first(&RFC_7677, &message)),
            ErrorKind::Protocol,
            "{message}"
        );
    }
    let mut scram = RFC_7677.client();
    scram.respond(b"", "pencil").unwrap();
    assert_eq!(
        kind(scram.respond(b"\xff\xfe", "pencil")),
        ErrorKind::Protocol
    );
    assert_eq!(
        kind(after_first(&RFC_7677, "e=unknown-user")),
        ErrorKind::Auth
    );
    assert_eq!(
        kind(after_first(&RFC_7677, "e=other-error,x")),
        ErrorKind::Network
    );
    assert_eq!(
        kind(after_first(&RFC_7677, "e=channel-bindings-dont-match")),
        ErrorKind::Protocol
    );
}

/// The server's side of an exchange that is not predetermined, so that the whole of [`Sasl`] can
/// take part.
fn serve_scram(first: &str, password: &str) -> (String, impl Fn(&str) -> String) {
    use aws_lc_rs::{hmac, pbkdf2};
    let bare = first.split_once(",,").unwrap().1.to_owned();
    let nonce = bare.rsplit_once("r=").unwrap().1.to_owned() + "server";
    let server_first = format!("r={nonce},s=c2FsdA==,i=4096");
    let mut salted = [0; 32];
    let rounds = std::num::NonZeroU32::new(4096).unwrap();
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        rounds,
        b"salt",
        password.as_bytes(),
        &mut salted,
    );
    let challenge = server_first.clone();
    let prove = move |client_final: &str| {
        let unproven = client_final.rsplit_once(",p=").unwrap().0;
        let key = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &salted), b"Server Key");
        let signed = format!("{bare},{server_first},{unproven}");
        let proof = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, key.as_ref()),
            signed.as_bytes(),
        );
        format!("v={}", BASE64_STANDARD.encode(proof))
    };
    (challenge, prove)
}

#[test]
fn success_without_proof_is_not_success() {
    let b64 = |s: &str| BASE64_STANDARD.encode(s);
    let run = |knows: &str| {
        let mut sasl = start("SCRAM-SHA-256", "user", &password("pencil"));
        let first = plain(&sasl.initial().unwrap().unwrap());
        assert!(sasl.initial().unwrap().is_none(), "only once");
        let (challenge, prove) = serve_scram(&first, knows);
        let answer = plain(&sasl.respond(b64(&challenge).as_bytes()).unwrap());
        let proof = b64(&prove(&answer));
        (sasl, proof)
    };
    // As a challenge of its own, answered with nothing.
    let (mut sasl, proof) = run("pencil");
    assert_eq!(*sasl.respond(proof.as_bytes()).unwrap(), "");
    sasl.finish(None).unwrap();
    // Along with the success.
    let (sasl, proof) = run("pencil");
    sasl.finish(Some(proof.as_bytes())).unwrap();

    let (sasl, _) = run("pencil");
    assert_eq!(kind(sasl.finish(None)), ErrorKind::Protocol);
    let (sasl, _) = run("pencil");
    assert_eq!(kind(sasl.finish(Some(b""))), ErrorKind::Protocol);
    let (sasl, proof) = run("something else");
    assert_eq!(
        kind(sasl.finish(Some(proof.as_bytes()))),
        ErrorKind::Protocol
    );

    // Success before the client has proven anything.
    let mut sasl = start("SCRAM-SHA-256", "user", &password("pencil"));
    sasl.initial().unwrap();
    assert_eq!(kind(sasl.finish(None)), ErrorKind::Protocol);
}

/// Whatever a server says, nothing panics, and SCRAM believes only one that knows the password.
#[test]
fn any_message_at_all_can_be_handled() {
    let mut dice = Dice(11);
    let mut answered = 0;
    for mechanism in [
        "SCRAM-SHA-256",
        "SCRAM-SHA-256-PLUS",
        "SCRAM-SHA-1",
        "PLAIN",
        "LOGIN",
        "CRAM-MD5",
        "XOAUTH2",
        "OAUTHBEARER",
    ] {
        let credential = match mechanism {
            "XOAUTH2" | "OAUTHBEARER" => token("t"),
            _ => password("pencil"),
        };
        for _ in 0..250 {
            let mut sasl = start(mechanism, "user", &credential);
            let first = sasl.initial().unwrap().unwrap_or_default();
            let mut message = if mechanism.starts_with("SCRAM") {
                serve_scram(&plain(&first), "something else").0
            } else {
                r#"{"status":"400","schemes":"bearer","scope":"mail"}"#.to_owned()
            }
            .into_bytes();
            for step in 0..4 {
                for _ in 0..dice.below(3) {
                    let at = dice.below(message.len() + 1);
                    let value = dice.below(256) as u8;
                    match (dice.below(4), message.get_mut(at)) {
                        (0, Some(byte)) => *byte = value,
                        (1, Some(byte)) => *byte = b"0123456789,=\0"[usize::from(value % 13)],
                        (2, _) => message.truncate(at),
                        _ => message.insert(at, value),
                    }
                }
                let text = match dice.below(10) {
                    0 => message.clone(),
                    _ => BASE64_STANDARD.encode(&message).into_bytes(),
                };
                if sasl.respond(&text).is_err() {
                    break;
                }
                answered += 1;
                if step == 0 {
                    message = format!("v={}", BASE64_STANDARD.encode([7; 32])).into_bytes();
                }
            }
            if mechanism.starts_with("SCRAM") {
                assert!(sasl.finish(None).is_err());
            }
        }
    }
    assert!(answered > 500, "only {answered} got past the first check");
}

#[test]
fn nonces_differ() {
    let first = || {
        plain(
            &start("SCRAM-SHA-256", "user", &password("pencil"))
                .initial()
                .unwrap()
                .unwrap(),
        )
    };
    let (a, b) = (first(), first());
    assert_ne!(a, b);
    assert!(a.rsplit_once("r=").unwrap().1.len() >= 24);
}

// --- The simple mechanisms ---

/// RFC 2195, section 2.
#[test]
fn cram_md5_example() {
    let mut sasl = start("CRAM-MD5", "tim", &password("tanstaaftanstaaf"));
    assert!(sasl.initial().unwrap().is_none());
    let challenge = b"PDE4OTYuNjk3MTcwOTUyQHBvc3RvZmZpY2UucmVzdG9uLm1jaS5uZXQ+";
    assert_eq!(
        *sasl.respond(challenge).unwrap(),
        "dGltIGI5MTNhNjAyYzdlZGE3YTQ5NWI0ZTZlNzMzNGQzODkw"
    );
    sasl.finish(None).unwrap();

    let mut sasl = start("CRAM-MD5", "tim", &password("tanstaaftanstaaf"));
    assert_eq!(kind(sasl.respond(b"not base64!")), ErrorKind::Protocol);
}

#[test]
fn plain_with_and_without_initial_response() {
    let credential = password("p\u{e4}\u{a0}ss");
    let mut sasl = start("PLAIN", "us\u{fc}r", &credential);
    let expected = BASE64_STANDARD.encode("\0us\u{fc}r\0p\u{e4}\u{a0}ss");
    assert_eq!(
        *sasl.initial().unwrap().unwrap(),
        expected,
        "UTF-8, unchanged"
    );
    sasl.finish(None).unwrap();
    // The empty challenge comes in three spellings.
    for empty in [&b""[..], b" ", b"="] {
        let mut sasl = start("PLAIN", "us\u{fc}r", &credential);
        assert_eq!(*sasl.respond(empty).unwrap(), expected);
        assert_eq!(
            kind(sasl.respond(b"")),
            ErrorKind::Protocol,
            "nothing left to say"
        );
    }
}

#[test]
fn login_does_not_care_how_it_is_asked() {
    // Base64 of "Username:", an old Exchange server's plain text, and nothing.
    for (user, pass) in [
        (&b"VXNlcm5hbWU6"[..], &b"UGFzc3dvcmQ6"[..]),
        (b"Username:", b"Password:"),
        (b"", b""),
    ] {
        let mut sasl = start("LOGIN", "user", &password("pencil"));
        assert!(sasl.initial().unwrap().is_none());
        assert_eq!(plain(&sasl.respond(user).unwrap()), "user");
        assert_eq!(plain(&sasl.respond(pass).unwrap()), "pencil");
        sasl.finish(None).unwrap();
    }
    let mut sasl = start("LOGIN", "user", &password("pencil"));
    sasl.respond(b"").unwrap();
    assert_eq!(
        kind(sasl.finish(None)),
        ErrorKind::Protocol,
        "success before the password"
    );
}

/// Google's documentation and RFC 7628, section 4.1.
#[test]
fn token_examples() {
    let google = "ya29.vF9dft4qmTc2Nvb3RlckBhdHRhdmlzdGEuY29tCg";
    let mut sasl = start("XOAUTH2", "someuser@example.com", &token(google));
    assert_eq!(
        *sasl.initial().unwrap().unwrap(),
        "dXNlcj1zb21ldXNlckBleGFtcGxlLmNvbQFhdXRoPUJlYXJlciB5YTI5LnZGOWRmdDRxbVRjMk52YjNSbGNrQmhkSFJoZG1semRHRXVZMjl0Q2cBAQ=="
    );
    let mut sasl = start(
        "OAUTHBEARER",
        "user@example.com",
        &token("vF9dft4qmTc2Nvb3RlckBhbHRhdmlzdGEuY29tCg=="),
    );
    assert_eq!(
        plain(&sasl.initial().unwrap().unwrap()),
        "n,a=user@example.com,\x01host=server.example.com\x01port=143\x01\
         auth=Bearer vF9dft4qmTc2Nvb3RlckBhbHRhdmlzdGEuY29tCg==\x01\x01"
    );
    let mut sasl = start("OAUTHBEARER", "a=b,c", &token("t"));
    assert!(plain(&sasl.initial().unwrap().unwrap()).starts_with("n,a=a=3Db=2Cc,\x01"));
}

#[test]
fn refused_tokens() {
    let refuse = |mechanism: &str, explanation: &str| {
        let mut sasl = start(mechanism, "user@example.com", &token("t"));
        sasl.initial().unwrap();
        let answer = sasl.respond(explanation.as_bytes()).unwrap();
        (answer.to_string(), sasl)
    };
    // "eyJ…" is {"status":"400","schemes":"Bearer","scope":"https://mail.google.com/"}
    let (answer, sasl) = refuse(
        "XOAUTH2",
        "eyJzdGF0dXMiOiI0MDAiLCJzY2hlbWVzIjoiQmVhcmVyIiwic2NvcGUiOiJodHRwczovL21haWwuZ29vZ2xlLmNvbS8ifQ==",
    );
    assert_eq!(answer, "");
    assert_eq!(sasl.rejected().kind, ErrorKind::Auth);
    assert_eq!(kind(sasl.finish(None)), ErrorKind::Protocol);

    let (answer, sasl) = refuse(
        "OAUTHBEARER",
        &BASE64_STANDARD.encode(r#"{"status":"insufficient_scope","scope":"x"}"#),
    );
    assert_eq!(plain(&answer), "\x01");
    assert!(
        sasl.rejected()
            .message
            .contains("does not include access to mail")
    );

    // Whatever it says, the exchange can be brought to its end.
    let nested = "[".repeat(100_000);
    for odd in [
        "",
        "=",
        "garbage",
        "bnVsbA==",
        r#"{"status":1}"#,
        &BASE64_STANDARD.encode(nested),
    ] {
        let (_, sasl) = refuse("OAUTHBEARER", odd);
        assert_eq!(sasl.rejected().kind, ErrorKind::Auth);
    }
    let (_, mut sasl) = refuse("XOAUTH2", "");
    assert_eq!(
        kind(sasl.respond(b"")),
        ErrorKind::Protocol,
        "asking again and again"
    );
}

// --- Choosing ---

const DOVECOT: &str = "PLAIN LOGIN CRAM-MD5 SCRAM-SHA-1 SCRAM-SHA-256 XOAUTH2 OAUTHBEARER";

#[test]
fn the_strongest_mechanism_wins() {
    use AuthMethod::*;
    let pw = password("pencil");
    let t = token("t");
    let cases = [
        (DOVECOT, Auto, &pw, true, "SCRAM-SHA-256"),
        ("scram-sha-1 plain", Auto, &pw, true, "SCRAM-SHA-1"),
        ("CRAM-MD5 LOGIN PLAIN", Auto, &pw, true, "PLAIN"),
        ("CRAM-MD5 LOGIN", Auto, &pw, true, "LOGIN"),
        ("GSSAPI CRAM-MD5", Auto, &pw, true, "CRAM-MD5"),
        (
            "SCRAM-SHA-256 SCRAM-SHA-256-PLUS PLAIN",
            Auto,
            &pw,
            true,
            "SCRAM-SHA-256-PLUS",
        ),
        (
            "SCRAM-SHA-256 SCRAM-SHA-256-PLUS PLAIN",
            Auto,
            &pw,
            false,
            "SCRAM-SHA-256",
        ),
        (
            "SCRAM-SHA-256 SCRAM-SHA-1-PLUS SCRAM-SHA-1",
            Auto,
            &pw,
            true,
            "SCRAM-SHA-1-PLUS",
        ),
        ("SCRAM-SHA-256-PLUS PLAIN", Auto, &pw, false, "PLAIN"),
        (DOVECOT, Plain, &pw, true, "PLAIN"),
        (DOVECOT, Login, &pw, true, "LOGIN"),
        (DOVECOT, CramMd5, &pw, true, "CRAM-MD5"),
        (DOVECOT, ScramSha1, &pw, true, "SCRAM-SHA-1"),
        (DOVECOT, ScramSha256, &pw, true, "SCRAM-SHA-256"),
        (
            "SCRAM-SHA-1 SCRAM-SHA-1-PLUS SCRAM-SHA-256-PLUS",
            ScramSha1,
            &pw,
            true,
            "SCRAM-SHA-1-PLUS",
        ),
        (DOVECOT, Auto, &t, true, "OAUTHBEARER"),
        (DOVECOT, OAuth2, &t, true, "OAUTHBEARER"),
        ("PLAIN XOAUTH2", Auto, &t, true, "XOAUTH2"),
    ];
    for (offered, method, credential, bound, expected) in cases {
        let sasl = choose(offered, method, credential, bound).unwrap();
        assert_eq!(sasl.mechanism(), expected, "{offered} {method:?} {bound}");
    }
}

/// A mechanism the user chose is never replaced by a weaker one, and a token is never sent as a
/// password or the other way round.
#[test]
fn no_choice_is_better_than_a_wrong_one() {
    use AuthMethod::*;
    let pw = password("pencil");
    let t = token("t");
    let cases = [
        ("PLAIN LOGIN", ScramSha256, &pw, ErrorKind::Unsupported),
        (
            "SCRAM-SHA-1 PLAIN",
            ScramSha256,
            &pw,
            ErrorKind::Unsupported,
        ),
        // It does take passwords, only not this way.
        ("PLAIN XOAUTH2", ScramSha256, &pw, ErrorKind::Unsupported),
        ("XOAUTH2", ScramSha256, &pw, ErrorKind::Auth),
        ("GSSAPI NTLM", Auto, &pw, ErrorKind::Unsupported),
        ("", Auto, &pw, ErrorKind::Unsupported),
        ("PLAINTEXT XPLAIN", Auto, &pw, ErrorKind::Unsupported),
        ("XOAUTH2 OAUTHBEARER", Auto, &pw, ErrorKind::Auth),
        (DOVECOT, OAuth2, &pw, ErrorKind::Auth),
        ("PLAIN LOGIN", Auto, &t, ErrorKind::Unsupported),
        (DOVECOT, Plain, &t, ErrorKind::Invalid),
        (DOVECOT, ScramSha256, &t, ErrorKind::Invalid),
    ];
    for (offered, method, credential, expected) in cases {
        assert_eq!(
            kind(choose(offered, method, credential, true)),
            expected,
            "{offered} {method:?}"
        );
    }
    assert_eq!(
        kind(choose("SCRAM-SHA-256-PLUS", Auto, &pw, false)),
        ErrorKind::Unsupported
    );
}

#[test]
fn passwords_servers_disagree_about_are_left_to_the_server() {
    let ambiguous = password("50\u{b5}g");
    let pick = |offered: &str, credential: &Credential| {
        choose(offered, AuthMethod::Auto, credential, true)
            .unwrap()
            .mechanism()
    };
    assert_eq!(pick(DOVECOT, &ambiguous), "PLAIN");
    assert_eq!(pick("SCRAM-SHA-1 LOGIN", &ambiguous), "LOGIN");
    assert_eq!(pick("SCRAM-SHA-1 CRAM-MD5", &ambiguous), "SCRAM-SHA-1");
    assert_eq!(
        pick(
            DOVECOT,
            &password("\u{fc}ber \u{43f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}")
        ),
        "SCRAM-SHA-256"
    );
}

/// RFC 5802, section 6: how a server that does support binding notices that somebody removed it
/// from the list.
#[test]
fn the_server_learns_whether_binding_was_possible() {
    let header = |offered: &str, bound: bool| {
        let mut sasl =
            choose(offered, AuthMethod::ScramSha256, &password("pencil"), bound).unwrap();
        let first = plain(&sasl.initial().unwrap().unwrap());
        first.split_once(",,").unwrap().0.to_owned()
    };
    assert_eq!(
        header("SCRAM-SHA-256 SCRAM-SHA-256-PLUS", true),
        "p=tls-exporter"
    );
    assert_eq!(header("SCRAM-SHA-256", true), "y");
    assert_eq!(header("SCRAM-SHA-256", false), "n");
    assert_eq!(header("SCRAM-SHA-256 SCRAM-SHA-256-PLUS", false), "n");
    // It was offered, only not with this hash. Saying `y` would make the server give up.
    assert_eq!(header("SCRAM-SHA-256 SCRAM-SHA-1-PLUS", true), "n");
}

#[test]
fn characters_that_would_change_the_message_are_refused() {
    for username in ["", "a\0b", "a\x01b", "a\r\nb"] {
        for credential in [password("pencil"), token("t")] {
            let options = SaslOptions {
                offered: &[DOVECOT],
                method: AuthMethod::Auto,
                username,
                credential: &credential,
            };
            assert_eq!(
                kind(Sasl::new(&options, &channel(true))),
                ErrorKind::Invalid,
                "{username:?}"
            );
        }
    }
    assert_eq!(
        kind(choose("PLAIN", AuthMethod::Auto, &password("a\0b"), true)),
        ErrorKind::Invalid
    );
    for bad in ["a b", "a\x01auth=Bearer b", "a\r\n", "\u{fc}"] {
        assert_eq!(
            kind(choose("XOAUTH2", AuthMethod::Auto, &token(bad), true)),
            ErrorKind::Invalid
        );
    }
}

#[test]
fn debug_output_has_no_secrets() {
    let credential = password("pencil");
    let options = SaslOptions {
        offered: &["PLAIN"],
        method: AuthMethod::Auto,
        username: "user@example.com",
        credential: &credential,
    };
    let sasl = Sasl::new(&options, &channel(true)).unwrap();
    let text = format!("{options:?} {sasl:?} {:?}", channel(true));
    assert!(
        !text.contains("pencil") && !text.contains("user@"),
        "{text}"
    );
    assert!(text.contains("PLAIN"));
}

// --- Against other implementations ---

fn skip(program: &str) {
    eprintln!("SKIPPED: {program} is not installed");
}

/// GNU SASL plays the server: all SCRAM variants, including channel binding, and CRAM-MD5.
#[tokio::test]
async fn gnu_sasl_accepts_us_and_we_accept_it() {
    for mechanism in [
        "SCRAM-SHA-1",
        "SCRAM-SHA-256",
        "SCRAM-SHA-1-PLUS",
        "SCRAM-SHA-256-PLUS",
        "CRAM-MD5",
    ] {
        for right in [true, false] {
            // Told that binding was possible but not offered, it would ask whether that is right.
            let binding: &[&str] = if mechanism.ends_with("-PLUS") {
                &[]
            } else {
                &["--no-cb"]
            };
            let server = tokio::process::Command::new("gsasl")
                .args([
                    "--server",
                    "--quiet",
                    "--authentication-id=user",
                    "--password=pencil",
                ])
                .args(binding)
                .args(["--mechanism", mechanism])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn();
            let Ok(mut server) = server else {
                return skip("gsasl");
            };
            let mut to = server.stdin.take().unwrap();
            let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
            assert_eq!(lines.next_line().await.unwrap().unwrap(), mechanism);

            let mut sasl = start(
                mechanism,
                "user",
                &password(if right { "pencil" } else { "pen" }),
            );
            let patience = std::time::Duration::from_secs(10);
            while let Ok(Some(line)) = tokio::time::timeout(patience, lines.next_line())
                .await
                .unwrap()
            {
                // The prompt for the channel binding stands before the challenge that follows it.
                let challenge = line.rsplit(": ").next().unwrap_or_default();
                // Having accepted CRAM-MD5, the tool wants one more line, which has to be empty.
                if matches!(sasl.step, Step::Sent) {
                    let _ = to.write_all(b"\n").await;
                    break;
                }
                let Ok(answer) = sasl.respond(challenge.as_bytes()) else {
                    break;
                };
                let _ = to.write_all(format!("{}\n", *answer).as_bytes()).await;
                if plain(&answer).starts_with("p=") {
                    to.write_all(format!("{}\n", BASE64_STANDARD.encode(EXPORTED)).as_bytes())
                        .await
                        .unwrap();
                }
                if matches!(sasl.step, Step::Verified) {
                    break;
                }
            }
            drop(to);
            let status = server.wait().await.unwrap();
            assert_eq!((status.success(), mechanism), (right, mechanism));
            // Whether SCRAM has seen the server's proof. A wrong password never gets that far.
            assert_eq!(
                matches!(sasl.step, Step::Verified),
                right && mechanism.starts_with("SCRAM")
            );
        }
    }
}

/// OpenSSL derives the same value for the channel binding (RFC 9266).
#[tokio::test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "often another program with the same name"
)]
async fn the_channel_binding_is_what_openssl_says() {
    let identity = self_signed(&["localhost"]);
    let dir = std::env::temp_dir().join(format!("pr-net-binding-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("server.pem");
    let pem = |label: &str, der: &[u8]| {
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            BASE64_STANDARD.encode(der)
        )
    };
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
            "-tls1_3",
            "-keymatexport",
            "EXPORTER-Channel-Binding",
            "-keymatexportlen",
            "32",
        ])
        .arg("-accept")
        .arg(format!("127.0.0.1:{port}"))
        .arg("-cert")
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut server) = server else {
        return skip("openssl");
    };
    let exception = CertificateException::new("localhost", port, &identity.sha256()).unwrap();
    let net = NetContext::new(NetOptions {
        exceptions: vec![exception],
        ..NetOptions::default()
    })
    .unwrap();
    let conn = loop {
        match net.connect("localhost", port, TlsMode::Implicit).await {
            Ok(conn) => break conn,
            Err(e) => assert!(e.message.contains("refused the connection"), "{e}"),
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let ours: String = conn
        .channel()
        .unwrap()
        .binding
        .unwrap()
        .0
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    let mut output = String::new();
    let mut from = BufReader::new(server.stdout.take().unwrap());
    while !output.contains("Keying material: ") {
        output.clear();
        assert_ne!(
            from.read_line(&mut output).await.unwrap(),
            0,
            "openssl ended"
        );
    }
    assert_eq!(output.trim().rsplit(' ').next().unwrap(), ours);
    drop(conn);
    let mut rest = Vec::new();
    server.start_kill().unwrap();
    from.read_to_end(&mut rest).await.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn the_binding_needs_tls_1_3() {
    let identity = self_signed(&["localhost"]);
    for (version, bound) in [
        (&rustls::version::TLS12, false),
        (&rustls::version::TLS13, true),
    ] {
        let port = echo_tls(acceptor_with(&identity, &[version], &[])).await;
        let exception = CertificateException::new("localhost", port, &identity.sha256()).unwrap();
        let net = NetContext::new(NetOptions {
            exceptions: vec![exception],
            ..NetOptions::default()
        })
        .unwrap();
        let conn = net
            .connect("localhost", port, TlsMode::Implicit)
            .await
            .unwrap();
        assert_eq!(conn.channel().unwrap().binding.is_some(), bound);
    }
}
