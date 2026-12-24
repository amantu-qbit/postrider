//! OpenPGP against GnuPG, in both directions.

mod common;

use common::*;
use pr_crypto::pgp::{self, Context, PublicKey, Recipients, SecretKey};
use pr_types::api::{KeySource, KeyTrust, SignatureState};
use pr_types::{ErrorKind, Timestamp};
use secrecy::SecretString;

fn now() -> Timestamp {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn secret(s: &str) -> SecretString {
    SecretString::from(s.to_owned())
}

/// Test data with lines of all kinds and no particular structure.
fn sample(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_u32;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        match state >> 28 {
            0 => out.extend_from_slice(b"\r\n"),
            n => out.extend(std::iter::repeat_n(
                b'a' + n as u8,
                (state >> 24 & 7) as usize,
            )),
        }
    }
    out.truncate(len);
    out
}

fn ctx<'a>(
    secret: &'a [SecretKey],
    public: &'a dyn Fn(&str) -> Vec<(PublicKey, KeyTrust)>,
    from: Option<&'a str>,
) -> Context<'a> {
    Context {
        secret,
        public,
        from,
        now: now(),
    }
}

#[test]
fn our_keys_work_in_gnupg() {
    let Some(gpg) = Gpg::new() else { return };
    let expires = now() + 365 * DAY;
    let key = SecretKey::generate(
        Some("Ada Lovelace"),
        "ada@example.org",
        Some(expires),
        now(),
    )
    .unwrap();
    gpg.import(key.public().to_armored().unwrap().as_bytes());

    let listing = text(&gpg.run(&["--with-colons", "--list-keys"], b""));
    let rows: Vec<Vec<&str>> = listing.lines().map(|l| l.split(':').collect()).collect();
    let row = |kind: &str| {
        rows.iter()
            .find(|r| r[0] == kind)
            .unwrap_or_else(|| panic!("no {kind} in\n{listing}"))
    };
    assert_eq!(row("fpr")[9], key.fingerprint());
    assert_eq!(row("uid")[9], "Ada Lovelace <ada@example.org>");
    // Curve, capabilities and expiry of both keys.
    assert_eq!(
        (row("pub")[16], row("pub")[6]),
        ("ed25519", &*expires.to_string())
    );
    assert!(row("pub")[11].starts_with("sc"), "{listing}");
    assert_eq!(
        (row("sub")[16], row("sub")[6], row("sub")[11]),
        ("cv25519", &*expires.to_string(), "e")
    );

    // The private key, protected by a password.
    let armored = key.to_armored(&secret("correct horse")).unwrap();
    gpg.run(
        &["--passphrase", "correct horse", "--import"],
        armored.as_bytes(),
    );
    let message = b"Meet me at the engine.";
    let wrong = gpg.try_run(
        &["--passphrase", "wrong", "--detach-sign", "--armor"],
        message,
    );
    assert!(
        text(&wrong.stderr).contains("Bad passphrase"),
        "{}",
        text(&wrong.stderr)
    );
    let signed = gpg.run(
        &["--passphrase", "correct horse", "--detach-sign", "--armor"],
        message,
    );
    let context = ctx(
        std::slice::from_ref(&key),
        &|_| Vec::new(),
        Some("ada@example.org"),
    );
    let verdict = pgp::verify_detached(message, &signed, &context);
    assert_eq!(
        verdict.security.signature,
        SignatureState::Trusted,
        "{verdict:?}"
    );
}

#[test]
fn gnupg_keys_work_here() {
    let Some(gpg) = Gpg::new() else { return };
    for (name, parameters, algorithm) in [
        ("curve25519", CURVE25519, "Ed25519, Curve25519"),
        ("rsa", RSA3072, "RSA 3072"),
        ("p256", P256, "ECDSA P-256, ECDH P-256"),
        ("p384", P384, "ECDSA P-384, ECDH P-384"),
        ("p521", P521, "ECDSA P-521, ECDH P-521"),
        (
            "brainpool",
            BRAINPOOL256,
            "ECDSA brainpoolP256r1, ECDH brainpoolP256r1",
        ),
    ] {
        let user = format!("Bob {name} <bob@{name}.example>");
        let fingerprint = gpg.generate(&user, parameters);
        let public =
            PublicKey::from_bytes(&gpg.run(&["--armor", "--export", &fingerprint], b"")).unwrap();
        let info = public.describe(KeyTrust::Unverified, KeySource::Imported, now());
        assert_eq!(info.fingerprint, fingerprint);
        assert_eq!(info.user_ids, [user]);
        assert_eq!(info.emails, [format!("bob@{name}.example")]);
        assert_eq!(info.algorithm, algorithm);
        assert_eq!(
            (info.expires, info.revoked, info.private),
            (None, false, false)
        );
        assert!((now() - info.created).abs() < 120);

        // Binary and armored exports of the private key are the same.
        let binary = gpg.run(&["--export-secret-keys", &fingerprint], b"");
        let own = SecretKey::from_bytes(&binary).unwrap();
        assert_eq!(own.fingerprint(), fingerprint);
        let armored = gpg.run(&["--armor", "--export-secret-keys", &fingerprint], b"");
        assert_eq!(
            *SecretKey::from_bytes(&armored).unwrap().to_bytes().unwrap(),
            *own.to_bytes().unwrap()
        );

        let own = [own];
        let from = format!("bob@{name}.example");
        let context = ctx(&own, &|_| Vec::new(), Some(&from));
        // Every size around chunk boundaries that could go wrong.
        for len in [0, 1, 190, 8190, 8192, 70_000] {
            let data = sample(len);
            let args = [
                "--recipient",
                &fingerprint,
                "--local-user",
                &fingerprint,
                "--sign",
                "--encrypt",
                "--armor",
            ];
            let read = pgp::decrypt(&gpg.run(&args, &data), &context).unwrap();
            assert_eq!(read.data, data, "{name} {len}");
            assert_eq!(
                read.verdict.security.signature,
                SignatureState::Trusted,
                "{:?}",
                read.verdict
            );
            assert!(read.verdict.security.encrypted && read.verdict.security.decrypted);
            assert!((read.verdict.signed_at.unwrap() - now()).abs() < 120);

            let to = Recipients {
                own: own[0].public(),
                others: &[],
            };
            let message = pgp::encrypt(&data, &to, Some(&own[0]), now()).unwrap();
            let out = gpg.run_full(&["--decrypt"], message.as_bytes());
            assert_eq!(out.stdout, data, "{name} {len}");
            let status = text(&out.stderr);
            assert!(
                status.contains("GOODSIG")
                    && status.contains("DECRYPTION_OKAY")
                    && status.contains("GOODMDC"),
                "{status}"
            );
        }
        let signature = pgp::sign_detached(b"text\r\n", &own[0], now()).unwrap();
        let file = gpg.home.write("text", "text\r\n");
        let sig = gpg.home.write("text.asc", &signature.armored);
        let status = gpg.run_full(
            &["--verify", sig.to_str().unwrap(), file.to_str().unwrap()],
            b"",
        );
        assert!(text(&status.stderr).contains("GOODSIG"), "{name}");
        let used = text(&status.stderr);
        let used = used.lines().find(|l| l.contains("VALIDSIG")).unwrap();
        let hash = used.split_whitespace().nth(9).unwrap();
        let expected = match hash {
            "8" => "pgp-sha256",
            "9" => "pgp-sha384",
            "10" => "pgp-sha512",
            other => panic!("{other}"),
        };
        assert_eq!(signature.micalg, expected, "{name}");
    }
}

#[test]
fn password_protected_import() {
    let Some(gpg) = Gpg::new() else { return };
    let fingerprint = gpg.generate("Carol <carol@example.org>", CURVE25519);
    let plain = gpg.run(&["--export-secret-keys", &fingerprint], b"");
    let key = SecretKey::from_bytes(&plain).unwrap();
    let other = Gpg::new().unwrap();
    let locked = key.to_armored(&secret("pass phrase")).unwrap();
    other.run(
        &["--passphrase", "pass phrase", "--import"],
        locked.as_bytes(),
    );
    let exported = other.run(
        &[
            "--passphrase",
            "pass phrase",
            "--armor",
            "--export-secret-keys",
        ],
        b"",
    );

    for file in [exported, locked.into_bytes()] {
        let missing = pgp::import(&file, None).unwrap_err();
        assert_eq!(
            (missing.kind, &*missing.message),
            (
                ErrorKind::Auth,
                "The private key is protected by a password."
            )
        );
        let wrong = pgp::import(&file, Some(&secret("pass phrasE"))).unwrap_err();
        assert_eq!(
            (wrong.kind, &*wrong.message),
            (ErrorKind::Auth, "The password of the private key is wrong.")
        );
        let found = pgp::import(&file, Some(&secret("pass phrase"))).unwrap();
        assert_eq!((found.public.len(), found.secret.len()), (0, 1));
        assert_eq!(found.secret[0].fingerprint(), fingerprint);
        assert_eq!(
            *found.secret[0].to_bytes().unwrap(),
            *key.to_bytes().unwrap()
        );
    }
}

/// One key of ours that GnuPG knows completely.
fn shared_key(gpg: &Gpg, name: &str) -> SecretKey {
    let key = SecretKey::generate(
        Some(name),
        &format!("{}@example.org", name.to_lowercase()),
        None,
        now(),
    )
    .unwrap();
    let armored = key.to_armored(&secret("x")).unwrap();
    gpg.run(&["--passphrase", "x", "--import"], armored.as_bytes());
    key
}

#[test]
fn everything_gnupg_can_send() {
    let Some(gpg) = Gpg::new() else { return };
    let own = [shared_key(&gpg, "Ada")];
    let id = own[0].fingerprint();
    let context = ctx(&own, &|_| Vec::new(), Some("ada@example.org"));
    let data = sample(300_000);
    let base = ["--passphrase", "x", "--recipient", &id, "--encrypt"];
    let outdated = Some("The sender used an outdated kind of encryption.");
    for (options, problem) in [
        (&["--armor"][..], None),
        (&["--compress-algo", "none"], None),
        (&["--compress-algo", "zip"], None),
        (&["--compress-algo", "zlib"], None),
        (&["--compress-algo", "bzip2"], None),
        (&["--force-ocb"], None),
        (&["--force-ocb", "--chunk-size", "6"], None),
        (&["--rfc4880", "--armor"], None),
        (&["--openpgp"], None),
        (&["--textmode"], None),
        (&["--cipher-algo", "AES128"], None),
        (&["--cipher-algo", "TWOFISH"], None),
        (&["--cipher-algo", "CAMELLIA256"], None),
        (
            &["--allow-old-cipher-algos", "--cipher-algo", "3DES"],
            outdated,
        ),
        (
            &["--allow-old-cipher-algos", "--cipher-algo", "CAST5"],
            outdated,
        ),
        (
            &["--allow-old-cipher-algos", "--cipher-algo", "BLOWFISH"],
            outdated,
        ),
        (&["--hidden-encrypt-to", &id], None),
        (&["--throw-keyids"], None),
        (&["--sign"], None),
        (&["--sign", "--digest-algo", "SHA256"], None),
        (&["--sign", "--digest-algo", "SHA384", "--force-ocb"], None),
        (&["--sign", "--textmode", "--compress-algo", "none"], None),
        (&["--sign", "--rfc4880"], None),
    ] {
        let args = [options, &base].concat();
        let message = gpg.run(&args, &data);
        let read = pgp::decrypt(&message, &context).unwrap_or_else(|e| panic!("{options:?}: {e}"));
        if options.contains(&"--textmode") {
            assert_eq!(
                text(&read.data).replace("\r\n", "\n"),
                text(&data).replace("\r\n", "\n")
            );
        } else {
            assert_eq!(read.data, data, "{options:?}");
        }
        let security = read.verdict.security;
        assert_eq!(security.problem.as_deref(), problem, "{options:?}");
        let expected = if options.contains(&"--sign") {
            SignatureState::Trusted
        } else {
            SignatureState::None
        };
        assert_eq!(security.signature, expected, "{options:?}");

        // Whatever the kind of encryption: a cut or changed message is refused.
        if !options.contains(&"--armor") {
            for cut in [
                message.len() - 1,
                message.len() - 30,
                message.len() / 2,
                100,
            ] {
                assert!(
                    pgp::decrypt(&message[..cut], &context).is_err(),
                    "{options:?} cut at {cut}"
                );
            }
            for at in [
                message.len() - 1,
                message.len() - 25,
                message.len() / 2,
                message.len() / 7,
            ] {
                let mut changed = message.clone();
                changed[at] ^= 1;
                assert!(
                    pgp::decrypt(&changed, &context).is_err(),
                    "{options:?} changed at {at}"
                );
            }
        }
    }

    // Signed, not encrypted, in several ways.
    for options in [
        &["--sign"][..],
        &["--sign", "--armor"],
        &["--sign", "--compress-algo", "none"],
    ] {
        let message = gpg.run(&[&["--passphrase", "x"], options].concat(), &data);
        let read = pgp::decrypt(&message, &context).unwrap();
        assert_eq!(read.data, data);
        assert_eq!(read.verdict.security.signature, SignatureState::Trusted);
        assert!(!read.verdict.security.encrypted);
    }
}

#[test]
fn several_recipients_and_signers() {
    let Some(gpg) = Gpg::new() else { return };
    let (ada, bob, carol) = (
        shared_key(&gpg, "Ada"),
        shared_key(&gpg, "Bob"),
        shared_key(&gpg, "Carol"),
    );
    let ids = [ada.fingerprint(), bob.fingerprint(), carol.fingerprint()];
    let public = |id: &str| {
        let known = [(bob.public(), KeyTrust::Verified)];
        known
            .into_iter()
            .filter(|(k, _)| k.key_ids().iter().any(|i| i == id))
            .map(|(k, t)| (k.clone(), t))
            .collect()
    };
    let message = gpg.run(
        &[
            "--passphrase",
            "x",
            "--sign",
            "--encrypt",
            "--local-user",
            &ids[1],
            "--local-user",
            &ids[2],
            "--recipient",
            &ids[1],
            "--hidden-recipient",
            &ids[0],
        ],
        b"to Bob, and secretly to Ada",
    );
    let own = [ada.clone()];
    let read = pgp::decrypt(&message, &ctx(&own, &public, Some("bob@example.org"))).unwrap();
    assert_eq!(read.data, b"to Bob, and secretly to Ada");
    // Carol's key is not known, but Bob's signature is enough.
    assert_eq!(
        read.verdict.security.signature,
        SignatureState::Trusted,
        "{:?}",
        read.verdict
    );
    assert_eq!(
        read.verdict.security.signer.as_deref(),
        Some("Bob <bob@example.org>")
    );
    let read = pgp::decrypt(
        &message,
        &ctx(&own, &|_| Vec::new(), Some("bob@example.org")),
    )
    .unwrap();
    assert_eq!(read.verdict.security.signature, SignatureState::UnknownKey);
    let stranger = [carol.clone()];
    assert!(pgp::decrypt(&message, &ctx(&stranger, &public, None)).is_err());

    // Ours, read by GnuPG as every one of the recipients.
    // GnuPG must not even complain, because other programs built on it give up if it does.
    let to = Recipients {
        own: ada.public(),
        others: &[bob.public(), carol.public()],
    };
    let data = sample(200_000);
    let message = pgp::encrypt(&data, &to, Some(&ada), now()).unwrap();
    for key in [&ada, &bob, &carol] {
        let only = Gpg::new().unwrap();
        only.run(
            &["--passphrase", "x", "--import"],
            key.to_armored(&secret("x")).unwrap().as_bytes(),
        );
        only.import(ada.public().to_armored().unwrap().as_bytes());
        let out = only.run_full(&["--passphrase", "x", "--decrypt"], message.as_bytes());
        assert_eq!(out.stdout, data);
        assert!(text(&out.stderr).contains("GOODSIG"));
    }
    // Attachments are compressed, which outweighs that the message grows by a third in armor.
    assert!(message.len() < data.len());
}

fn shown(read: &pgp::Inline) -> String {
    match &read.segments[..] {
        [pgp::Segment::Protected { data, .. }] => text(data),
        other => panic!("{other:?}"),
    }
}

#[test]
fn inline_pgp_both_ways() {
    let Some(gpg) = Gpg::new() else { return };
    let own = [shared_key(&gpg, "Ada")];
    let context = ctx(&own, &|_| Vec::new(), Some("ada@example.org"));
    for message in [
        "Hello\r\n",
        "",
        "- a list\n- with dashes\n--\nFrom here on\n-----BEGIN PGP MESSAGE-----\nnot really\n",
        "trailing spaces   \nand tabs\t\t\n\n\nempty lines \n \n\n",
        "Gr\u{fc}\u{df}e, \u{1f600}\n",
        "no newline at the end",
        "\n\nfirst lines empty",
    ] {
        let visible = |t: &str| {
            t.lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
                .trim_end()
                .to_owned()
        };
        // GnuPG signs, we check.
        let signed = gpg.run(&["--passphrase", "x", "--clearsign"], message.as_bytes());
        for signed in [
            signed.clone(),
            text(&signed).replace('\n', "\r\n").into_bytes(),
        ] {
            let read = pgp::read_inline(&signed, &context).unwrap();
            assert_eq!(read.segments.len(), 1, "{message:?}");
            assert_eq!(
                read.verdict.security.signature,
                SignatureState::Trusted,
                "{message:?} {:?}",
                read.verdict
            );
            assert_eq!(visible(&shown(&read)), visible(message));
        }
        // We sign, GnuPG and we check.
        let signed = pgp::sign_inline(message, &own[0], now()).unwrap();
        for signed in [signed.clone(), signed.replace("\r\n", "\n")] {
            let out = gpg.run_full(&["--decrypt"], signed.as_bytes());
            assert!(text(&out.stderr).contains("GOODSIG"));
            assert_eq!(visible(&text(&out.stdout)), visible(message));
            let read = pgp::read_inline(signed.as_bytes(), &context).unwrap();
            assert_eq!(read.verdict.security.signature, SignatureState::Trusted);
            assert_eq!(visible(&shown(&read)), visible(message));
        }
    }
}

#[test]
fn detached_both_ways() {
    let Some(gpg) = Gpg::new() else { return };
    let own = [shared_key(&gpg, "Ada")];
    let context = ctx(&own, &|_| Vec::new(), Some("ada@example.org"));
    let part = b"Content-Type: text/plain; charset=utf-8\r\n\r\nHello,\r\n\r\nworld.\r\n";
    for options in [
        &["--armor"][..],
        &[],
        &["--textmode", "--armor"],
        &["--rfc4880"],
        &["--digest-algo", "SHA256"],
    ] {
        let signature = gpg.run(
            &[&["--passphrase", "x", "--detach-sign"], options].concat(),
            part,
        );
        let verdict = pgp::verify_detached(part, &signature, &context);
        assert_eq!(
            verdict.security.signature,
            SignatureState::Trusted,
            "{options:?}"
        );
        let verdict = pgp::verify_detached(&part[1..], &signature, &context);
        assert_eq!(
            verdict.security.signature,
            SignatureState::Invalid,
            "{options:?}"
        );
    }
    for weak in ["SHA1", "RIPEMD160"] {
        let id = gpg.generate(
            &format!("Old {weak} <old@{}.example>", weak.to_lowercase()),
            RSA3072,
        );
        let args = [
            "--local-user",
            &id,
            "--detach-sign",
            "--digest-algo",
            weak,
            "--allow-weak-digest-algos",
        ];
        let signature = gpg.run(&args, part);
        let key = PublicKey::from_bytes(&gpg.run(&["--export", &id], b"")).unwrap();
        let public = |_: &str| vec![(key.clone(), KeyTrust::Verified)];
        let security = pgp::verify_detached(part, &signature, &ctx(&[], &public, None)).security;
        assert_eq!(security.signature, SignatureState::Invalid);
        assert!(security.problem.unwrap().contains("outdated method"));
    }
}

/// Every signature on this curve has a twin. GnuPG writes either of them, the library takes only one.
#[test]
fn the_curve_of_bitcoin() {
    let Some(gpg) = Gpg::new() else { return };
    let parameters = P256.replace("nistp256", "secp256k1");
    let ids: Vec<String> = (0..8)
        .map(|n| gpg.generate(&format!("Ada <ada{n}@example.org>"), &parameters))
        .collect();
    let file = gpg.run(&["--export-secret-keys"], b"");
    let import = pgp::import(&file, None).unwrap();
    // Only signatures: each key has a part for encryption, which nothing can be done with here.
    assert_eq!(
        (import.secret.len(), import.skipped),
        (ids.len(), ids.len())
    );
    let keys: Vec<PublicKey> = import.secret.iter().map(|k| k.public().clone()).collect();
    let find = |id: &str| {
        let has = |k: &&PublicKey| k.key_ids().iter().any(|i| i == id);
        let found = keys.iter().filter(has);
        found.map(|k| (k.clone(), KeyTrust::Verified)).collect()
    };
    let ctx = ctx(&[], &find, None);
    for id in &ids {
        let signature = gpg.run(&["--local-user", id, "--detach-sign"], b"x");
        let state = |data| {
            pgp::verify_detached(data, &signature, &ctx)
                .security
                .signature
        };
        assert_eq!(state(b"x"), SignatureState::Trusted);
        assert_eq!(state(b"y"), SignatureState::Invalid);
    }
    let own = &import.secret[0];
    let signature = pgp::sign_detached(b"x", own, now()).unwrap().armored;
    let file = gpg.home.write("x", b"x");
    let file = file.to_str().unwrap();
    gpg.run(&["--verify", "-", file], signature.as_bytes());
}

/// Whoever is told about a forgery every day stops listening.
#[test]
fn a_method_we_do_not_know_is_no_forgery() {
    let Some(gpg) = Gpg::new() else { return };
    let parameters = BRAINPOOL256.replace("brainpoolP256r1", "brainpoolP512r1");
    let id = gpg.generate("Eve <eve@example.org>", &parameters);
    let error = pgp::import(&gpg.run(&["--export", &id], b""), None).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    // A subkey of that kind below a key of another kind.
    let id = gpg.generate("Ada <ada@example.org>", CURVE25519);
    let add = [
        "--passphrase",
        "",
        "--quick-add-key",
        &id,
        "brainpoolP512r1/ecdsa",
        "sign",
    ];
    gpg.run(&add, b"");
    let key = PublicKey::from_bytes(&gpg.run(&["--export", &id], b"")).unwrap();
    let find = |_: &str| vec![(key.clone(), KeyTrust::Verified)];
    let signature = gpg.run(&["--local-user", &id, "--detach-sign"], b"x");
    let security = pgp::verify_detached(b"x", &signature, &ctx(&[], &find, None)).security;
    assert_eq!(security.signature, SignatureState::UnknownKey);
    let problem = security.problem.unwrap();
    assert!(problem.contains("cannot be checked"), "{problem}");
}

#[test]
fn weak_keys_are_refused_for_encryption() {
    let Some(gpg) = Gpg::new() else { return };
    let ada = SecretKey::generate(None, "ada@example.org", None, now()).unwrap();
    for (parameters, reason) in [
        (
            RSA1024,
            "The key uses RSA 1024, which is too weak to protect a message.",
        ),
        (
            DSA_ELGAMAL,
            "The key uses ElGamal, which is too weak to protect a message.",
        ),
    ] {
        let id = gpg.generate("Weak <weak@example.org>", parameters);
        let key = PublicKey::from_bytes(&gpg.run(&["--export", &id], b"")).unwrap();
        assert_eq!(key.encryption_problem(now()).as_deref(), Some(reason));
        let to = Recipients {
            own: ada.public(),
            others: &[&key],
        };
        let error = pgp::encrypt(b"x", &to, None, now()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Crypto);
        assert!(
            error.message.contains("too weak") && error.message.contains(&id[32..]),
            "{error}"
        );
        // Signatures still tell something, but nothing to rely on.
        let own = [ada.clone()];
        let public = |_: &str| vec![(key.clone(), KeyTrust::Verified)];
        let signature = gpg.run(
            &[
                "--local-user",
                &id,
                "--detach-sign",
                "--digest-algo",
                "SHA256",
            ],
            b"x",
        );
        let security = pgp::verify_detached(
            b"x",
            &signature,
            &ctx(&own, &public, Some("weak@example.org")),
        )
        .security;
        let expected = if parameters == RSA1024 {
            SignatureState::Valid
        } else {
            SignatureState::Trusted
        };
        assert_eq!(security.signature, expected, "{security:?}");
        // Old mail encrypted to such a key can still be read, except with ElGamal.
        let secret = SecretKey::from_bytes(&gpg.run(&["--export-secret-keys", &id], b"")).unwrap();
        let message = gpg.run(&["--recipient", &id, "--encrypt"], b"old");
        let read = pgp::decrypt(&message, &ctx(&[secret], &|_| Vec::new(), None)).map(|d| d.data);
        assert_eq!(read.is_ok(), parameters == RSA1024);
    }
}

#[test]
fn expiry_and_revocation_agree_with_gnupg() {
    let Some(gpg) = Gpg::new() else { return };
    let status = |gpg: &Gpg, id: &str| {
        let listing = text(&gpg.run(&["--with-colons", "--list-keys", id], b""));
        let field = |kind: &str, n: usize| {
            let line = listing.lines().find(|l| l.starts_with(kind)).unwrap();
            line.split(':').nth(n).unwrap().to_owned()
        };
        (field("pub:", 1), field("pub:", 6), field("sub:", 6))
    };
    let made = now() - 100 * DAY;
    let key =
        SecretKey::generate(Some("Ada"), "ada@example.org", Some(now() - 10 * DAY), made).unwrap();
    let id = key.fingerprint();
    gpg.import(&key.public().to_bytes());
    assert_eq!(status(&gpg, &id).0, "e");
    assert!(
        key.public()
            .encryption_problem(now())
            .unwrap()
            .starts_with("The key expired on ")
    );

    let later = now() + 30 * DAY;
    let extended = key.set_expiry(Some(later), now()).unwrap();
    gpg.import(&extended.public().to_bytes());
    assert_eq!(
        status(&gpg, &id),
        ("-".into(), later.to_string(), later.to_string())
    );
    assert_eq!(extended.public().encryption_problem(now()), None);
    let own = [extended.clone()];
    let message = gpg.run(&["--recipient", &id, "--encrypt"], b"x");
    assert_eq!(
        pgp::decrypt(&message, &ctx(&own, &|_| Vec::new(), None))
            .unwrap()
            .data,
        b"x"
    );

    let forever = extended.set_expiry(None, now()).unwrap();
    gpg.import(&forever.public().to_bytes());
    assert_eq!(
        status(&gpg, &id),
        ("-".into(), String::new(), String::new())
    );

    let revoked = forever
        .revoke(pgp::RevocationReason::Compromised, now())
        .unwrap();
    gpg.import(revoked.public().to_armored().unwrap().as_bytes());
    assert_eq!(status(&gpg, &id).0, "r");
    assert!(
        revoked
            .public()
            .encryption_problem(now())
            .unwrap()
            .starts_with("The key was revoked by its owner on ")
    );

    // The other way round: GnuPG extends and revokes.
    let gpg = Gpg::new().unwrap();
    let id = gpg.generate(
        "Bob <bob@example.org>",
        &CURVE25519.replace("Expire-Date: 0", "Expire-Date: 2d"),
    );
    let export = || PublicKey::from_bytes(&gpg.run(&["--export", &id], b"")).unwrap();
    let short = export();
    let info = |k: &PublicKey| k.describe(KeyTrust::Unverified, KeySource::Imported, now());
    assert!((info(&short).expires.unwrap() - now() - 2 * DAY).abs() < 120);
    assert!(short.encryption_problem(now() + 3 * DAY).is_some());
    gpg.run(&["--quick-set-expire", &id, "90d"], b"");
    // The subkey still ends early, and with it the use of the key.
    assert!((info(&export()).expires.unwrap() - now() - 2 * DAY).abs() < 120);
    gpg.run(&["--quick-set-expire", &id, "60d", "*"], b"");
    let long = export();
    assert!((info(&long).expires.unwrap() - now() - 60 * DAY).abs() < 120);
    // Whichever version comes first, the newer statement wins.
    for merged in [short.merge(&long).unwrap(), long.merge(&short).unwrap()] {
        assert_eq!(info(&merged).expires, info(&long).expires);
    }

    // The certificate that GnuPG prepares for emergencies is inert until its first colon is removed.
    let file = gpg.home.read(&format!("openpgp-revocs.d/{id}.rev"));
    let certificate = text(&file).replace(":-----BEGIN", "-----BEGIN");
    gpg.import(certificate.as_bytes());
    let revoked = export();
    assert!(info(&revoked).revoked);
    assert!(
        revoked
            .encryption_problem(now())
            .unwrap()
            .contains("revoked")
    );
    // A copy from before must not bring the key back.
    for merged in [long.merge(&revoked).unwrap(), revoked.merge(&long).unwrap()] {
        assert!(info(&merged).revoked);
    }
}

#[test]
fn subkeys_and_user_ids_from_gnupg() {
    let Some(gpg) = Gpg::new() else { return };
    let id = gpg.generate("Bob <bob@example.org>", CURVE25519);
    gpg.run(
        &["--quick-add-uid", &id, "Robert <robert@example.net>"],
        b"",
    );
    gpg.run(&["--quick-add-uid", &id, "Old Bob <old@example.com>"], b"");
    gpg.run(
        &["--quick-revoke-uid", &id, "Old Bob <old@example.com>"],
        b"",
    );
    gpg.run(
        &[
            "--passphrase",
            "",
            "--quick-add-key",
            &id,
            "ed25519",
            "sign",
            "1y",
        ],
        b"",
    );
    gpg.run(
        &[
            "--passphrase",
            "",
            "--quick-add-key",
            &id,
            "rsa2048",
            "encrypt",
            "1y",
        ],
        b"",
    );
    let public = PublicKey::from_bytes(&gpg.run(&["--export", &id], b"")).unwrap();
    let info = public.describe(KeyTrust::Unverified, KeySource::Imported, now());
    let mut emails = info.emails.clone();
    emails.sort();
    assert_eq!(emails, ["bob@example.org", "robert@example.net"]);
    assert!(
        public.has_email("Robert@Example.net", now())
            && !public.has_email("old@example.com", now())
    );
    assert_eq!(public.key_ids().len(), 4);

    // GnuPG signs with the subkey. The answer names the whole key, not the subkey.
    let signature = gpg.run(&["--detach-sign"], b"x");
    let lookup = |k: &str| {
        if public.key_ids().iter().any(|i| i == k) {
            vec![(public.clone(), KeyTrust::Verified)]
        } else {
            vec![]
        }
    };
    let verdict = pgp::verify_detached(
        b"x",
        &signature,
        &ctx(&[], &lookup, Some("robert@example.net")),
    );
    assert_eq!(
        verdict.security.signature,
        SignatureState::Trusted,
        "{verdict:?}"
    );
    assert_eq!(verdict.security.fingerprint.as_deref(), Some(&*id));
    assert_eq!(
        verdict.security.signer.as_deref(),
        Some("Robert <robert@example.net>")
    );

    // Encryption goes to the newest subkey, like GnuPG does it.
    let ada = SecretKey::generate(None, "ada@example.org", None, now()).unwrap();
    let to = Recipients {
        own: ada.public(),
        others: &[&public],
    };
    let message = pgp::encrypt(b"x", &to, None, now()).unwrap();
    let out = gpg.run_full(&["--decrypt"], message.as_bytes());
    assert_eq!(out.stdout, b"x");
    let theirs = gpg.run_full(&["--recipient", &id, "--encrypt"], b"x");
    let packets = |m: &[u8]| {
        let listing = text(&gpg.run(&["--list-packets"], m));
        listing
            .lines()
            .filter(|l| l.contains("pubkey enc packet"))
            .map(|l| l.split("keyid ").nth(1).unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(packets(message.as_bytes())[1], packets(&theirs.stdout)[0]);

    // An owner who keeps the primary key in a safe exports only the subkeys.
    let partial = gpg.run(&["--export-secret-subkeys", &id], b"");
    let secret_key = SecretKey::from_bytes(&partial).unwrap();
    assert_eq!(secret_key.fingerprint(), id);
    assert_eq!(secret_key.signing_problem(now()), None);
    let read = pgp::decrypt(
        &theirs.stdout,
        &ctx(std::slice::from_ref(&secret_key), &|_| Vec::new(), None),
    )
    .unwrap();
    assert_eq!(read.data, b"x");
    let signature = pgp::sign_detached(b"y", &secret_key, now()).unwrap();
    let verdict =
        pgp::verify_detached(b"y", signature.armored.as_bytes(), &ctx(&[], &lookup, None));
    assert_eq!(verdict.security.signature, SignatureState::Trusted);
    let error = secret_key.set_expiry(None, now()).unwrap_err();
    assert!(error.message.contains("not on this computer"));
    // It survives storing and exporting without gaining or losing anything.
    let stored = SecretKey::from_bytes(&secret_key.to_bytes().unwrap()).unwrap();
    assert_eq!(*stored.to_bytes().unwrap(), *secret_key.to_bytes().unwrap());
    let armored = secret_key.to_armored(&secret("x")).unwrap();
    let again = pgp::import(armored.as_bytes(), Some(&secret("x")))
        .unwrap()
        .secret
        .pop()
        .unwrap();
    assert_eq!(*again.to_bytes().unwrap(), *secret_key.to_bytes().unwrap());
    let other = Gpg::new().unwrap();
    other.run(&["--passphrase", "x", "--import"], armored.as_bytes());
    assert_eq!(
        other.run(&["--passphrase", "x", "--decrypt"], &theirs.stdout),
        b"x"
    );
}
