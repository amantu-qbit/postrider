//! What must not pass: forged, altered, expired, misused and damaged S/MIME.

mod common;

use common::pki::*;
use common::*;
use pr_crypto::Verdict;
use pr_crypto::smime::*;
use pr_types::ErrorKind;
use pr_types::api::{KeyTrust, SignatureState};

const MESSAGE: &[u8] = b"Content-Type: text/plain\r\n\r\nPay 100 to Ada\r\n";
const ADA: &str = "ada@example.org";

struct Setup {
    pki: Pki,
    roots: Roots,
    ada: OwnCertificate,
}

impl Setup {
    fn new() -> Option<Self> {
        let pki = Pki::new()?;
        let ada = pki.person(&Request::default());
        Some(Self {
            roots: pki.roots(),
            ada,
            pki,
        })
    }

    fn context(&self) -> Context<'_> {
        Context {
            own: &[],
            known: &[],
            roots: &self.roots,
            from: Some(ADA),
            now: NOW,
        }
    }

    fn verify(&self, signature: &[u8]) -> Verdict {
        verify_detached(MESSAGE, signature, &self.context()).verdict
    }

    /// A signature made by OpenSSL, which signs with certificates that we refuse to use.
    fn openssl(&self, signer: &str, options: &str) -> Vec<u8> {
        let command = format!(
            "cms -sign -binary -signer {signer}.pem -inkey {signer}.key -certfile mail-ca.pem -outform DER {options}"
        );
        self.pki.run(&command, MESSAGE)
    }

    /// Checks a signature that is genuine, and dated by the clock.
    fn now(&self, signature: &[u8]) -> (SignatureState, String) {
        let checked = verify_detached(
            MESSAGE,
            signature,
            &Context {
                now: clock(),
                ..self.context()
            },
        );
        let security = checked.verdict.security;
        let good = matches!(
            security.signature,
            SignatureState::Trusted | SignatureState::Valid
        );
        assert!(
            good || checked.certificate.is_none(),
            "only certificates behind good signatures are remembered"
        );
        (security.signature, security.problem.unwrap_or_default())
    }
}

fn state(verdict: &Verdict) -> (SignatureState, &str) {
    (
        verdict.security.signature,
        verdict.security.problem.as_deref().unwrap_or_default(),
    )
}

const CHANGED: &str = "The message was changed after it was signed, or the signature is forged.";

#[test]
fn altered_messages_and_signatures() {
    let Some(setup) = Setup::new() else { return };
    let signed = sign_detached(MESSAGE, &setup.ada, NOW).unwrap().der;
    assert_eq!(state(&setup.verify(&signed)), (SignatureState::Trusted, ""));

    let mut altered = MESSAGE.to_vec();
    for i in 0..altered.len() {
        altered[i] ^= 1;
        // Changing CR LF to something else is a change, too.
        let checked = verify_detached(&altered, &signed, &setup.context());
        assert_eq!(
            state(&checked.verdict),
            (SignatureState::Invalid, CHANGED),
            "byte {i}"
        );
        assert_eq!(checked.certificate, None);
        altered[i] ^= 1;
    }
    for other in [
        &b""[..],
        b"Content-Type: text/plain\r\n\r\nPay 100 to Eve\r\n",
    ] {
        assert_eq!(
            state(&verify_detached(other, &signed, &setup.context()).verdict),
            (SignatureState::Invalid, CHANGED)
        );
    }
    // The statement about the signer, with the attributes and the signature.
    let own = setup.ada.certificate().to_bytes();
    let after = signed.windows(100).position(|w| w == &own[..100]).unwrap() + own.len();
    let ignored: Vec<_> = (after..signed.len())
        .filter(|&i| {
            let mut forged = signed.clone();
            forged[i] ^= 0x10;
            matches!(
                setup.verify(&forged).security.signature,
                SignatureState::Trusted | SignatureState::Valid
            )
        })
        .collect();
    // Only the version and the empty parameters of the algorithm have no meaning.
    assert_eq!(signed[after + 8..after + 11], [2, 1, 1]);
    assert_eq!(
        signed[signed.len() - 262..signed.len() - 256],
        [5, 0, 4, 0x82, 1, 0]
    );
    assert_eq!(
        ignored,
        [after + 10, signed.len() - 262, signed.len() - 261]
    );
    let mut opaque = sign_opaque(MESSAGE, &setup.ada, NOW).unwrap();
    assert_eq!(
        state(&open(&opaque, &setup.context()).unwrap().verdict).0,
        SignatureState::Trusted
    );
    let at = opaque.windows(3).position(|w| w == b"100").unwrap();
    opaque[at] = b'9';
    assert_eq!(
        state(&open(&opaque, &setup.context()).unwrap().verdict),
        (SignatureState::Invalid, CHANGED)
    );
}

#[test]
fn line_ends_changed_on_the_way() {
    let Some(setup) = Setup::new() else { return };
    let signed = sign_detached(MESSAGE, &setup.ada, NOW).unwrap().der;
    let unix = text(MESSAGE).replace("\r\n", "\n");
    assert_eq!(
        verify_detached(unix.as_bytes(), &signed, &setup.context())
            .verdict
            .security
            .signature,
        SignatureState::Trusted
    );
}

#[test]
fn somebody_elses_certificate() {
    let Some(setup) = Setup::new() else { return };
    let eve = setup.pki.person(&Request {
        name: "eve",
        email: Some("eve@example.org"),
        ..Default::default()
    });
    let signed = sign_detached(MESSAGE, &eve, NOW).unwrap().der;
    let checked = verify_detached(MESSAGE, &signed, &setup.context());
    let (state, problem) = state(&checked.verdict);
    assert_eq!(state, SignatureState::Mismatch);
    assert!(
        problem.contains("does not belong to the address"),
        "{problem}"
    );
    assert_eq!(
        checked.verdict.security.signer.as_deref(),
        Some("eve <eve@example.org>")
    );
    assert_eq!(checked.certificate, None);
    // Without a sender there is nothing to compare with.
    let nobody = Context {
        from: None,
        ..setup.context()
    };
    assert_eq!(
        verify_detached(MESSAGE, &signed, &nobody)
            .verdict
            .security
            .signature,
        SignatureState::Trusted
    );
}

/// Anybody can create an authority with the same names and issue what they want.
#[test]
fn forged_authority() {
    let Some(setup) = Setup::new() else { return };
    let forger = Pki::new().unwrap();
    let ada = forger.person(&Request::default());
    let signed = sign_detached(MESSAGE, &ada, NOW).unwrap().der;
    let problem = "The certificate names a trusted authority, but was not signed by it.";
    assert_eq!(
        state(&setup.verify(&signed)),
        (SignatureState::Valid, problem)
    );
    assert!(ada.certificate().check(&setup.roots, NOW).is_err());
    assert!(ada.certificate().check(&forger.roots(), NOW).is_ok());
    // Not even with the true authority attached.
    let mixed = [
        ada.certificate().to_bytes(),
        setup.pki.der("mail-ca"),
        setup.pki.der("root"),
    ]
    .concat();
    assert!(
        Certificate::from_bytes(&mixed)
            .unwrap()
            .check(&setup.roots, NOW)
            .is_err()
    );

    // A person is not an authority, even with a genuine certificate.
    setup.pki.issue(&Request {
        name: "victim",
        email: Some("victim@example.org"),
        issuer: "ada",
        ..Default::default()
    });
    let chain = [
        setup.pki.der("victim"),
        setup.pki.der("ada"),
        setup.pki.der("mail-ca"),
    ]
    .concat();
    let error = Certificate::from_bytes(&chain)
        .unwrap()
        .check(&setup.roots, NOW)
        .unwrap_err();
    assert!(!error.is_empty());
}

#[test]
fn decisions_of_the_user() {
    let Some(setup) = Setup::new() else { return };
    let pki = &setup.pki;
    // Signed by itself, as made by the owner without any authority.
    let ada = pki.person(&Request {
        name: "selfmade",
        issuer: "selfmade",
        ..Default::default()
    });
    let signed = sign_detached(MESSAGE, &ada, NOW).unwrap().der;
    let check = |known: &[(Certificate, KeyTrust)]| {
        let checked = verify_detached(
            MESSAGE,
            &signed,
            &Context {
                known,
                ..setup.context()
            },
        );
        (
            checked.verdict.security.signature,
            checked.verdict.security.problem,
        )
    };
    let cert = || ada.certificate().clone();
    assert_eq!(check(&[]), (SignatureState::Valid, None));
    assert_eq!(
        check(&[(cert(), KeyTrust::Unverified)]),
        (SignatureState::Valid, None)
    );
    assert_eq!(
        check(&[(cert(), KeyTrust::Verified)]),
        (SignatureState::Trusted, None)
    );
    let (state, problem) = check(&[(cert(), KeyTrust::Rejected)]);
    assert_eq!(
        (state, problem.as_deref()),
        (
            SignatureState::Mismatch,
            Some("You decided not to trust this certificate.")
        )
    );
    // Rejecting counts even if an authority vouches.
    let signed = sign_detached(MESSAGE, &setup.ada, NOW).unwrap().der;
    let known = [(setup.ada.certificate().clone(), KeyTrust::Rejected)];
    let verdict = verify_detached(
        MESSAGE,
        &signed,
        &Context {
            known: &known,
            ..setup.context()
        },
    )
    .verdict;
    assert_eq!(verdict.security.signature, SignatureState::Mismatch);
    // Our own signatures are fine without an authority.
    let own = [ada];
    let signed = sign_detached(MESSAGE, &own[0], NOW).unwrap().der;
    let verdict = verify_detached(
        MESSAGE,
        &signed,
        &Context {
            own: &own,
            ..setup.context()
        },
    )
    .verdict;
    assert_eq!(verdict.security.signature, SignatureState::Trusted);
}

#[test]
fn signer_without_certificate() {
    let Some(setup) = Setup::new() else { return };
    let signed = setup.openssl("ada", "-nocerts");
    assert_eq!(
        setup.now(&signed),
        (
            SignatureState::UnknownKey,
            "The certificate of the signer is not known.".into()
        )
    );
    let known = [(setup.ada.certificate().clone(), KeyTrust::Unverified)];
    let ctx = Context {
        known: &known,
        now: clock(),
        ..setup.context()
    };
    assert_eq!(
        verify_detached(MESSAGE, &signed, &ctx)
            .verdict
            .security
            .signature,
        SignatureState::Trusted
    );
}

#[test]
fn dates() {
    let Some(setup) = Setup::new() else { return };
    let signed_at = |at: i64, now: i64| {
        let signed = sign_detached(MESSAGE, &setup.ada, at).unwrap().der;
        let checked = verify_detached(
            MESSAGE,
            &signed,
            &Context {
                now,
                ..setup.context()
            },
        );
        assert_eq!(checked.verdict.signed_at, Some(at));
        (
            checked.verdict.security.signature,
            checked.verdict.security.problem.unwrap_or_default(),
        )
    };
    let (start, end) = (1_735_689_600, 2_493_072_000);
    assert_eq!(signed_at(NOW, NOW).0, SignatureState::Trusted);
    assert_eq!(
        signed_at(NOW, NOW - DAY / 2).0,
        SignatureState::Trusted,
        "clocks disagree"
    );
    assert_eq!(
        signed_at(NOW, NOW - 2 * DAY),
        (
            SignatureState::Invalid,
            "The signature is dated in the future.".into()
        )
    );
    // A signature stays good when the certificate expires later on.
    assert_eq!(
        signed_at(end - DAY, end + 1000 * DAY).0,
        SignatureState::Trusted
    );
    // Not even we sign with an expired certificate, or one that is not valid yet.
    let error = sign_detached(MESSAGE, &setup.ada, end + 1).unwrap_err();
    assert_eq!(error.message, "Your certificate expired on 2049-01-01.");
    assert!(
        sign_opaque(MESSAGE, &setup.ada, start - 1)
            .unwrap_err()
            .message
            .contains("not valid before 2025-01-01")
    );

    setup.pki.issue(&Request {
        name: "old",
        from: "20200101000000Z",
        until: "20210101000000Z",
        ..Default::default()
    });
    let old = setup.openssl("old", "");
    let expired = "The certificate had expired on 2021-01-01 when this was signed.";
    assert_eq!(setup.now(&old), (SignatureState::Invalid, expired.into()));
    setup.pki.issue(&Request {
        name: "new",
        from: "20480101000000Z",
        ..Default::default()
    });
    let (state, problem) = setup.now(&setup.openssl("new", ""));
    assert_eq!(state, SignatureState::Invalid);
    assert!(problem.contains("older than the certificate"), "{problem}");
    // Without a date of its own, today counts.
    let (state, _) = setup.now(&setup.openssl("old", "-noattr"));
    assert_eq!(state, SignatureState::Invalid);
}

#[test]
fn certificates_for_something_else() {
    let Some(setup) = Setup::new() else { return };
    let base = "basicConstraints=critical,CA:FALSE; subjectKeyIdentifier=hash; authorityKeyIdentifier=keyid";
    for (name, extensions, sign, encrypt_to) in [
        (
            "server",
            "keyUsage=digitalSignature,keyEncipherment; extendedKeyUsage=serverAuth",
            false,
            false,
        ),
        (
            "signing",
            "keyUsage=digitalSignature; extendedKeyUsage=emailProtection",
            true,
            false,
        ),
        (
            "legal",
            "keyUsage=nonRepudiation; extendedKeyUsage=emailProtection",
            true,
            false,
        ),
        (
            "reading",
            "keyUsage=keyEncipherment; extendedKeyUsage=emailProtection",
            false,
            true,
        ),
        (
            "anything",
            "extendedKeyUsage=anyExtendedKeyUsage",
            true,
            true,
        ),
        ("unrestricted", "", true, true),
    ] {
        let extensions = format!("{base}; {extensions}");
        let person = setup.pki.person(&Request {
            name,
            extensions: extensions.trim_end_matches("; "),
            ..Default::default()
        });
        let (state, problem) = setup.now(&setup.openssl(name, ""));
        let verdict = if sign {
            SignatureState::Trusted
        } else {
            SignatureState::Invalid
        };
        assert_eq!(state, verdict, "{name}: {problem}");
        assert_eq!(
            problem.contains("may not be used for mail"),
            !sign,
            "{name}: {problem}"
        );
        assert_eq!(person.signing_problem(NOW).is_none(), sign, "{name}");
        assert_eq!(
            person.certificate().encryption_problem(NOW).is_none(),
            encrypt_to,
            "{name}"
        );
        let result = encrypt(
            MESSAGE,
            &Recipients {
                own: person.certificate(),
                others: &[],
            },
            NOW,
        );
        assert_eq!(result.is_ok(), encrypt_to);
    }
    // Some people have one certificate for signing and one for encryption, and send both. The
    // second one is outside of the signature, where anybody on the way can exchange it.
    let extensions = format!("{base}; keyUsage=keyEncipherment; extendedKeyUsage=emailProtection");
    setup.pki.issue(&Request {
        name: "forged",
        issuer: "forged",
        extensions: &extensions,
        ..Default::default()
    });
    let reading = Some(setup.pki.certificate("reading"));
    for (attached, state, expected) in [
        (
            &["mail-ca", "reading"][..],
            SignatureState::Trusted,
            &reading,
        ),
        (
            &["mail-ca", "forged", "reading"],
            SignatureState::Trusted,
            &reading,
        ),
        (&["mail-ca", "forged"], SignatureState::Trusted, &None),
        // Without the authority nobody vouches for either, so the second is as good as the first.
        (&["reading"], SignatureState::Valid, &reading),
    ] {
        let files = attached
            .iter()
            .flat_map(|name| setup.pki.dir.read(&format!("{name}.pem")))
            .collect::<Vec<u8>>();
        setup.pki.dir.write("attached.pem", files);
        let signed = setup.openssl("signing", "-certfile attached.pem");
        let checked = verify_detached(
            MESSAGE,
            &signed,
            &Context {
                now: clock(),
                ..setup.context()
            },
        );
        assert_eq!(
            checked.verdict.security.signer.as_deref(),
            Some("signing <ada@example.org>")
        );
        assert_eq!(checked.verdict.security.signature, state, "{attached:?}");
        assert_eq!(checked.certificate, *expected, "{attached:?}");
    }
}

#[test]
fn authorities_that_may_not() {
    let Some(setup) = Setup::new() else { return };
    let long_ago = ("20200101000000Z", "20491231000000Z");
    for (name, extensions, (from, until), expected) in [
        (
            "web-ca",
            format!("{AUTHORITY}; extendedKeyUsage=serverAuth"),
            long_ago,
            "may not issue certificates for mail",
        ),
        (
            "mail-only-ca",
            format!("{AUTHORITY}; extendedKeyUsage=emailProtection"),
            long_ago,
            "",
        ),
        (
            "other-ca",
            format!("{AUTHORITY}; nameConstraints=critical,permitted;email:other.example"),
            long_ago,
            "certain names",
        ),
        (
            "expired-ca",
            AUTHORITY.to_owned(),
            ("20200101000000Z", "20210101000000Z"),
            "had expired",
        ),
        ("not-a-ca", PERSON.to_owned(), long_ago, "?"),
    ] {
        setup.pki.issue(&Request {
            name,
            email: None,
            key: "P-256",
            issuer: "root",
            from,
            until,
            extensions: &extensions,
            ..Default::default()
        });
        let person = format!("by-{name}");
        setup.pki.issue(&Request {
            name: &person,
            key: "P-256",
            issuer: name,
            ..Default::default()
        });
        let (state, problem) = setup.now(&setup.openssl(&person, &format!("-certfile {name}.pem")));
        if expected.is_empty() {
            assert_eq!(
                (state, problem.as_str()),
                (SignatureState::Trusted, ""),
                "{name}"
            );
        } else {
            assert_eq!(state, SignatureState::Valid, "{name}");
            assert!(
                expected == "?" || problem.contains(expected),
                "{name}: {problem}"
            );
        }
    }
    // An address in the subject does not get around restrictions either.
    setup.pki.issue(&Request {
        name: "strict-ca",
        email: None,
        key: "P-256",
        issuer: "root",
        extensions: &format!("{AUTHORITY}; nameConstraints=permitted;DNS:example.net"),
        ..Default::default()
    });
    setup.pki.run("req -new -key ada.key -out sneaky.csr -subj /CN=Ada/emailAddress=ada@example.org -config /dev/null", &[]);
    setup
        .pki
        .dir
        .write("sneaky.cnf", "extendedKeyUsage=emailProtection\n");
    setup.pki.run("x509 -req -in sneaky.csr -CA strict-ca.pem -CAkey strict-ca.key -days 9000 -extfile sneaky.cnf -out sneaky.pem", &[]);
    std::fs::copy(
        setup.pki.dir.path().join("ada.key"),
        setup.pki.dir.path().join("sneaky.key"),
    )
    .unwrap();
    let (state, problem) = setup.now(&setup.openssl("sneaky", "-certfile strict-ca.pem"));
    assert_eq!(state, SignatureState::Valid);
    assert!(problem.contains("certain names"), "{problem}");
    // Neither does one in the newer form for other letters, which nobody compares with restrictions.
    setup.pki.issue(&Request {
        name: "narrow-ca",
        email: None,
        key: "P-256",
        issuer: "root",
        extensions: &format!("{AUTHORITY}; nameConstraints=critical,permitted;email:other.example"),
        ..Default::default()
    });
    let newer = "subjectAltName=otherName:1.3.6.1.5.5.7.8.9;UTF8:ada@example.org";
    for (name, issuer, expected) in [
        ("narrow", "narrow-ca", SignatureState::Valid),
        ("wide", "mail-ca", SignatureState::Trusted),
    ] {
        setup.pki.issue(&Request {
            name,
            key: "P-256",
            issuer,
            extensions: &format!("{PERSON}; {newer}"),
            ..Default::default()
        });
        let (state, problem) = setup.now(&setup.openssl(name, &format!("-certfile {issuer}.pem")));
        assert_eq!(state, expected, "{problem}");
        assert_eq!(problem.contains("certain names"), issuer == "narrow-ca");
    }
}

/// Whoever is told about a forgery every day stops listening.
#[test]
fn a_method_we_do_not_know_is_no_forgery() {
    let Some(setup) = Setup::new() else { return };
    for key in ["brainpoolP512r1", "secp256k1"] {
        setup.pki.issue(&Request {
            name: key,
            key,
            ..Default::default()
        });
    }
    for (name, options) in [
        ("brainpoolP512r1", ""),
        ("secp256k1", "-noattr"),
        ("ada", "-md sha224"),
    ] {
        let signature = setup.openssl(name, options);
        let (state, problem) = setup.now(&signature);
        assert_eq!(state, SignatureState::UnknownKey, "{name}: {problem}");
        assert!(problem.contains("cannot be checked"), "{name}: {problem}");
    }
}

#[test]
fn outdated_methods() {
    let Some(setup) = Setup::new() else { return };
    for hash in ["md5", "sha1"] {
        let (state, problem) = setup.now(&setup.openssl("ada", &format!("-md {hash}")));
        assert_eq!(state, SignatureState::Invalid);
        assert!(problem.contains("can be forged"), "{hash}: {problem}");
    }
    let weak = setup.pki.person(&Request {
        name: "weak",
        key: "rsa:1024",
        ..Default::default()
    });
    let (state, problem) = setup.now(&setup.openssl("weak", ""));
    assert_eq!(state, SignatureState::Valid);
    assert!(problem.contains("1024"), "{problem}");
    assert!(
        sign_detached(MESSAGE, &weak, NOW)
            .unwrap_err()
            .message
            .contains("1024")
    );
    let error = encrypt(
        MESSAGE,
        &Recipients {
            own: setup.ada.certificate(),
            others: &[weak.certificate()],
        },
        NOW,
    )
    .unwrap_err();
    assert!(
        error.message.contains("was not encrypted") && error.message.contains("1024"),
        "{}",
        error.message
    );
    // Issued with SHA-1, which an authority can be tricked into signing for somebody else.
    setup.pki.issue(&Request {
        name: "sha1",
        key: "P-256",
        digest: "sha1",
        ..Default::default()
    });
    let (state, problem) = setup.now(&setup.openssl("sha1", ""));
    assert_eq!(state, SignatureState::Valid);
    assert!(problem.contains("outdated"), "{problem}");
}

#[test]
fn nothing_leaves_unless_everyone_can_read_it() {
    let Some(setup) = Setup::new() else { return };
    let expired = setup.pki.person(&Request {
        name: "old",
        from: "20200101000000Z",
        until: "20210101000000Z",
        ..Default::default()
    });
    let future = setup.pki.person(&Request {
        name: "new",
        from: "20480101000000Z",
        ..Default::default()
    });
    let good = setup.pki.person(&Request {
        name: "bob",
        ..Default::default()
    });
    for (bad, expected) in [
        (&expired, "expired on 2021-01-01."),
        (&future, "is not valid before 2048-01-01."),
    ] {
        let others = [good.certificate(), bad.certificate()];
        let error = encrypt(
            MESSAGE,
            &Recipients {
                own: setup.ada.certificate(),
                others: &others,
            },
            NOW,
        )
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Crypto);
        assert!(error.message.ends_with(expected), "{}", error.message);
        // Which one it was, but no address: errors are logged.
        let fingerprint = bad.fingerprint();
        assert!(
            error
                .message
                .contains(&fingerprint[fingerprint.len() - 8..])
                && !error.message.contains('@')
        );
        let error = encrypt(
            MESSAGE,
            &Recipients {
                own: bad.certificate(),
                others: &[],
            },
            NOW,
        );
        assert!(error.is_err());
    }
}

const NOT_OPENED: &str = "The message could not be opened. It is damaged, was changed on the way or is meant for someone else.";

#[test]
fn altered_encryption() {
    let Some(setup) = Setup::new() else { return };
    let bob = setup.pki.person(&Request {
        name: "bob",
        key: "P-256",
        ..Default::default()
    });
    let own = [setup.ada.clone(), bob];
    let ctx = Context {
        own: &own,
        ..setup.context()
    };
    let bob = setup.pki.certificate("bob");

    // With authentication, no change of the content, the tag or the parameters goes unnoticed.
    let good = encrypt(
        MESSAGE,
        &Recipients {
            own: setup.ada.certificate(),
            others: &[],
        },
        NOW,
    )
    .unwrap();
    assert_eq!(good.smime_type, "authEnveloped-data");
    assert_eq!(open(&good.der, &ctx).unwrap().data, MESSAGE);
    let mut errors = std::collections::BTreeSet::new();
    let content = good.der.len() - MESSAGE.len() - 18;
    for i in content..good.der.len() {
        for bit in [0, 7] {
            let mut bad = good.der.clone();
            bad[i] ^= 1 << bit;
            let error = open(&bad, &ctx)
                .err()
                .unwrap_or_else(|| panic!("byte {i} of {} from {content}", good.der.len()));
            // The two bytes in front of the tag are its structure.
            if !(good.der.len() - 18..good.der.len() - 16).contains(&i) {
                errors.insert(error.message);
            }
        }
    }
    assert_eq!(errors.into_iter().collect::<Vec<_>>(), [NOT_OPENED]);
    let nonce = good
        .der
        .windows(9)
        .rposition(|w| w == [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 1, 46])
        .unwrap()
        + 13;
    let mut bad = good.der.clone();
    bad[nonce] ^= 1;
    assert_eq!(open(&bad, &ctx).unwrap_err().message, NOT_OPENED);

    // Without it the content can be garbled, but every failure looks the same.
    for own_cert in [setup.ada.certificate(), &bob] {
        let good = encrypt(
            MESSAGE,
            &Recipients {
                own: own_cert,
                others: &[&bob],
            },
            NOW,
        )
        .unwrap()
        .der;
        assert_eq!(open(&good, &ctx).unwrap().data, MESSAGE);
        let blocks = MESSAGE.len() / 16 + 1;
        let (mut errors, mut failures) = (std::collections::BTreeSet::new(), 0);
        for i in good.len() - blocks * 16..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 1;
            match open(&bad, &ctx) {
                Ok(opened) => assert_ne!(opened.data, MESSAGE),
                Err(error) => {
                    failures += 1;
                    errors.insert((format!("{:?}", error.kind), error.message));
                }
            }
        }
        assert!(failures > 10, "{failures}");
        assert_eq!(
            errors.into_iter().collect::<Vec<_>>(),
            [("Crypto".to_owned(), NOT_OPENED.to_owned())]
        );
    }
}

/// A wrong key for the content and damaged padding around that key must look the same.
#[test]
fn altered_keys() {
    let Some(setup) = Setup::new() else { return };
    let own = [setup.ada.clone()];
    let ctx = Context {
        own: &own,
        ..setup.context()
    };
    let good = setup.pki.run(
        "cms -encrypt -binary -outform DER -aes256 -recip ada.pem",
        MESSAGE,
    );
    let key = good.windows(4).position(|w| w == [4, 0x82, 1, 0]).unwrap() + 4;
    let mut garbage = 0;
    for i in 0..256 {
        let mut bad = good.clone();
        bad[key + i] ^= 0x55;
        match open(&bad, &ctx) {
            Err(error) => assert_eq!(
                (error.kind, error.message.as_str()),
                (ErrorKind::Crypto, NOT_OPENED)
            ),
            Ok(opened) => {
                garbage += 1;
                assert_ne!(opened.data, MESSAGE);
            }
        }
    }
    assert!(garbage < 10, "{garbage}");
}

#[test]
fn other_kinds_of_content() {
    let Some(setup) = Setup::new() else { return };
    let own = [setup.ada.clone()];
    let ctx = Context {
        own: &own,
        ..setup.context()
    };
    let run = |command: &str| setup.pki.run(command, MESSAGE);
    for (command, kind, expected) in [
        (
            "cms -encrypt -binary -outform DER -camellia256 -recip ada.pem",
            ErrorKind::Unsupported,
            "a method that Postrider does not know",
        ),
        (
            "cms -digest_create -binary -outform DER",
            ErrorKind::Unsupported,
            "unknown kind",
        ),
        (
            "cms -EncryptedData_encrypt -binary -outform DER -aes128 -secretkey 000102030405060708090a0b0c0d0e0f",
            ErrorKind::Unsupported,
            "unknown kind",
        ),
        (
            "cms -encrypt -binary -outform DER -aes256 -secretkey 000102030405060708090a0b0c0d0e0f -secretkeyid 01",
            ErrorKind::Crypto,
            "not to any of your",
        ),
        (
            "cms -encrypt -binary -outform DER -aes256 -pwri_password secret",
            ErrorKind::Crypto,
            "not to any of your",
        ),
        (
            "crl2pkcs7 -nocrl -certfile ada.pem -outform DER",
            ErrorKind::Invalid,
            "certificates only",
        ),
        (
            "cms -sign -binary -outform DER -signer ada.pem -inkey ada.key",
            ErrorKind::Invalid,
            "without the message",
        ),
    ] {
        let error = open(&run(command), &ctx).unwrap_err();
        assert_eq!(error.kind, kind, "{command}: {error:?}");
        assert!(error.message.contains(expected), "{command}: {error:?}");
    }
    // From the nineties, but still readable.
    let old = open(&run("cms -encrypt -binary -outform DER -rc2-40-cbc -provider legacy -provider default -recip ada.pem"), &ctx).unwrap();
    assert_eq!(old.data, MESSAGE);
    assert!(old.verdict.security.problem.unwrap().contains("outdated"));
    for data in [
        &b""[..],
        b"\x30",
        b"\x30\x80",
        b"hello",
        &[0x30; 1000],
        &[0xff; 1000],
    ] {
        assert_eq!(open(data, &ctx).unwrap_err().kind, ErrorKind::Crypto);
        assert_eq!(
            state(&setup.verify(data)),
            (
                SignatureState::Invalid,
                "The signature is damaged and cannot be checked."
            )
        );
        assert_eq!(import(data, None).unwrap_err().kind, ErrorKind::Invalid);
    }
}

/// Neither errors nor debug output may show secrets.
#[test]
fn nothing_secret_is_printed() {
    let Some(setup) = Setup::new() else { return };
    let signed = sign_opaque(MESSAGE, &setup.ada, NOW).unwrap();
    let opened = format!("{:?}", open(&signed, &setup.context()).unwrap());
    assert!(!opened.contains("Pay") && opened.contains(&format!("{} bytes", MESSAGE.len())));
    let as_numbers = format!("{MESSAGE:?}");
    assert!(!opened.contains(&as_numbers[1..20]));

    let printed = format!(
        "{:?} {:?}",
        setup.ada,
        import(&setup.pki.dir.read("ada.p12"), Some(&PASSWORD.into())).unwrap()
    );
    let key = setup.ada.to_bytes().unwrap();
    assert!(printed.len() < 400, "{printed}");
    assert!(!printed.contains(PASSWORD));
    for piece in key.windows(8).step_by(8) {
        let hex: String = piece.iter().map(|b| format!("{b:02x}")).collect();
        let list = format!("{piece:?}");
        assert!(
            !printed.to_lowercase().contains(&hex)
                && !printed.contains(list.trim_matches(['[', ']']))
        );
    }
}
