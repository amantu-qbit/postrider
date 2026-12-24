//! S/MIME in both directions with OpenSSL, GnuPG and NSS, the library behind Thunderbird.

mod common;

use common::pki::*;
use common::*;
use pr_crypto::Verdict;
use pr_crypto::smime::*;
use pr_types::api::{CryptoScheme, KeySource, KeyTrust, SignatureState};
use secrecy::SecretString;

const MESSAGE: &[u8] = b"Content-Type: text/plain; charset=utf-8\r\n\r\nGr\xc3\xbc\xc3\x9fe\r\n";

fn context<'a>(own: &'a [OwnCertificate], roots: &'a Roots, from: &'a str) -> Context<'a> {
    Context {
        own,
        known: &[],
        roots,
        from: Some(from),
        now: clock(),
    }
}

fn assert_trusted(verdict: &Verdict, who: &str) {
    let security = &verdict.security;
    assert_eq!(
        (security.signature, security.problem.as_deref()),
        (SignatureState::Trusted, None)
    );
    assert_eq!(security.scheme, Some(CryptoScheme::Smime));
    assert_eq!(security.signer.as_deref(), Some(who));
}

/// Files made by OpenSSL, for computers without it. Those with `.ber` come in pieces of a length
/// that is not known in advance, as from programs that write while they read.
#[test]
fn stored_examples() {
    use rustls_pki_types::{CertificateDer, pem::PemObject as _};
    let own = import(include_bytes!("fixtures/smime.pem"), None)
        .unwrap()
        .own;
    let roots =
        Roots::new([
            CertificateDer::from_pem_slice(include_bytes!("fixtures/smime-root.pem")).unwrap(),
        ]);
    let ctx = context(&[], &roots, "ada@example.org");
    let text = b"Content-Type: text/plain\r\n\r\nHello, Postrider\r\n";
    let opened = open(include_bytes!("fixtures/smime-signed.ber"), &ctx).unwrap();
    assert_eq!(opened.data, text);
    assert_trusted(&opened.verdict, "ada <ada@example.org>");
    assert_eq!(opened.certificate.as_ref(), Some(own[0].certificate()));
    let ctx = Context { own: &own, ..ctx };
    assert_eq!(
        open(include_bytes!("fixtures/smime-encrypted.ber"), &ctx)
            .unwrap()
            .data,
        text
    );
    let old = import(
        include_bytes!("fixtures/smime-old.p12"),
        Some(&"secret".into()),
    )
    .unwrap();
    assert_eq!(old.own[0].to_bytes().unwrap(), own[0].to_bytes().unwrap());
    for own in &own {
        assert!(own.certificate().check(&roots, NOW).is_ok());
    }
}

/// Content of every length up to some blocks, and a large one.
#[test]
fn every_length() {
    let own = import(include_bytes!("fixtures/smime.pem"), None)
        .unwrap()
        .own;
    let roots = Roots::default();
    let ctx = context(&own, &roots, "ada@example.org");
    let (ada, bob) = (own[0].certificate(), own[1].certificate());
    for len in (0..50).chain([1000, 65_535, 65_536, 1 << 20]) {
        let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        for (own, others) in [(bob, &[][..]), (bob, &[ada])] {
            let message = encrypt(&data, &Recipients { own, others }, NOW).unwrap();
            assert!(
                open(&message.der, &ctx).unwrap().data == data,
                "{len} {}",
                message.smime_type
            );
        }
        let signed = sign_opaque(&data, &own[1], NOW).unwrap();
        let opened = open(
            &signed,
            &Context {
                from: Some("bob@example.org"),
                now: NOW,
                ..ctx
            },
        )
        .unwrap();
        assert!(opened.data == data);
        assert_eq!(opened.verdict.security.signature, SignatureState::Trusted);
    }
}

#[test]
fn sign_and_encrypt_with_every_kind_of_key() {
    let Some(pki) = Pki::new() else { return };
    let roots = pki.roots();
    for (name, key) in [
        ("rsa", "rsa:2048"),
        ("p256", "P-256"),
        ("p384", "P-384"),
        ("p521", "P-521"),
        ("brain256", "brainpoolP256r1"),
        ("brain384", "brainpoolP384r1"),
    ] {
        let email = format!("{name}@example.org");
        let own = [pki.person(&Request {
            name,
            key,
            email: Some(&email),
            ..Default::default()
        })];
        let ctx = context(&[], &roots, &email);
        let who = format!("{name} <{email}>");

        // Ours to OpenSSL.
        let detached = sign_detached(MESSAGE, &own[0], NOW).unwrap();
        pki.dir.write("data", MESSAGE);
        pki.verify("-binary -inform DER -content data", &detached.der);
        let opaque = sign_opaque(MESSAGE, &own[0], NOW).unwrap();
        assert_eq!(pki.verify("-binary -inform DER", &opaque), MESSAGE);
        let recipients = Recipients {
            own: own[0].certificate(),
            others: &[],
        };
        for modern in [false, true] {
            let others: &[&Certificate] = if modern {
                &[]
            } else {
                &[&pki.certificate(name)]
            };
            // Our own copy alone uses the newer format.
            let encrypted = encrypt(
                MESSAGE,
                &Recipients {
                    others,
                    ..recipients
                },
                NOW,
            )
            .unwrap();
            let same = others.first().is_none_or(|c| *c == own[0].certificate());
            assert!(same);
            let decrypted = pki.run(
                &format!("cms -decrypt -binary -inform DER -inkey {name}.key -recip {name}.pem"),
                &encrypted.der,
            );
            assert_eq!(decrypted, MESSAGE, "{name} {}", encrypted.smime_type);
        }

        // OpenSSL to us.
        let sign =
            format!("cms -sign -binary -signer {name}.pem -inkey {name}.key -certfile mail-ca.pem");
        for options in [
            "",
            "-md sha384",
            "-md sha512",
            "-keyid",
            "-nosmimecap",
            "-cades",
            "-noattr",
            "-indef -stream",
        ] {
            let signature = pki.run(&format!("{sign} -outform DER {options}"), MESSAGE);
            let checked = verify_detached(MESSAGE, &signature, &ctx);
            assert_trusted(&checked.verdict, &who);
            assert_eq!(
                checked.certificate.as_ref(),
                Some(own[0].certificate()),
                "{options}"
            );
            let opaque = pki.run(&format!("{sign} -outform DER -nodetach {options}"), MESSAGE);
            let opened = open(&opaque, &ctx).unwrap();
            assert_eq!(opened.data, MESSAGE);
            assert_trusted(&opened.verdict, &who);
            assert!(!opened.verdict.security.encrypted);
        }
        let ctx = context(&own, &roots, &email);
        for options in [
            "-aes256",
            "-aes128",
            "-aes192",
            "-aes-256-gcm",
            "-aes-128-gcm",
            "-des3",
            "-aes256 -keyid",
            "-aes256 -indef -stream",
        ] {
            let message = pki.run(
                &format!("cms -encrypt -binary -outform DER {options} -recip {name}.pem"),
                MESSAGE,
            );
            let opened = open(&message, &ctx).unwrap_or_else(|e| panic!("{name} {options}: {e:?}"));
            assert_eq!(opened.data, MESSAGE);
            let security = opened.verdict.security;
            assert_eq!(
                (security.encrypted, security.signature),
                (true, SignatureState::None)
            );
            assert_eq!(security.problem.is_some(), options == "-des3");
        }
    }
}

#[test]
fn describes_certificates() {
    let Some(pki) = Pki::new() else { return };
    let ada = pki.person(&Request {
        extensions: &format!(
            "{PERSON}; subjectAltName=email:Ada@Example.ORG,email:ada@work.example,DNS:x.example"
        ),
        ..Default::default()
    });
    let key = ada.describe();
    assert_eq!(key.scheme, CryptoScheme::Smime);
    assert_eq!(key.emails, ["ada@example.org", "ada@work.example"]);
    assert_eq!(
        key.user_ids,
        ["ada <ada@example.org>", "ada <ada@work.example>"]
    );
    assert_eq!(
        (key.created, key.expires),
        (1_735_689_600, Some(2_493_072_000))
    );
    assert_eq!(key.algorithm, "RSA 2048");
    assert_eq!(key.issuer.as_deref(), Some("mail-ca"));
    assert_eq!(
        (key.private, key.trust, key.source),
        (true, KeyTrust::Verified, KeySource::Own)
    );
    let printed = text(&pki.run("x509 -in ada.pem -noout -fingerprint -sha256", &[]));
    assert_eq!(
        key.fingerprint,
        printed.trim().rsplit_once('=').unwrap().1.replace(':', "")
    );
    let other = ada
        .certificate()
        .describe(KeyTrust::Unverified, KeySource::Message);
    assert_eq!(
        (other.private, other.trust, other.source),
        (false, KeyTrust::Unverified, KeySource::Message)
    );
}

#[test]
fn files_from_openssl() {
    let Some(pki) = Pki::new() else { return };
    let ada = pki.person(&Request::default());
    let password = SecretString::from(PASSWORD);
    for options in [
        "",
        "-legacy",
        "-legacy -descert",
        "-legacy -keypbe PBE-SHA1-RC2-128 -certpbe PBE-SHA1-RC2-40",
        "-legacy -keypbe PBE-SHA1-2DES -certpbe NONE",
        "-keypbe NONE -certpbe NONE",
        "-keypbe AES-128-CBC -certpbe AES-192-CBC -macalg sha512 -iter 10000",
        "-nomac",
        "-nomaciter -noiter",
        "-macalg sha384",
    ] {
        pki.export("ada", options);
        let own = pki.own("ada");
        assert_eq!(own.certificate(), ada.certificate(), "{options}");
        assert_eq!(
            own.to_bytes().unwrap(),
            ada.to_bytes().unwrap(),
            "{options}"
        );
    }
    pki.export("ada", "");
    let file = pki.dir.read("ada.p12");
    use pr_types::ErrorKind::*;
    assert_eq!(import(&file, None).unwrap_err().kind, Auth);
    assert_eq!(import(&file, Some(&"wrong".into())).unwrap_err().kind, Auth);
    assert_eq!(
        import(&file[..file.len() - 1], Some(&password))
            .unwrap_err()
            .kind,
        Invalid
    );
    assert_eq!(import(b"hello", Some(&password)).unwrap_err().kind, Invalid);
}

#[test]
fn other_forms_of_rsa_and_ecdh() {
    let Some(pki) = Pki::new() else { return };
    let roots = pki.roots();
    let rsa = pki.person(&Request {
        name: "rsa",
        ..Default::default()
    });
    let ec = pki.person(&Request {
        name: "ec",
        key: "P-384",
        ..Default::default()
    });
    let own = [rsa, ec];
    let ctx = context(&own, &roots, "ada@example.org");
    for (name, options) in [
        ("rsa", "-keyopt rsa_padding_mode:oaep"),
        (
            "rsa",
            "-keyopt rsa_padding_mode:oaep -keyopt rsa_oaep_md:sha256",
        ),
        (
            "rsa",
            "-keyopt rsa_padding_mode:oaep -keyopt rsa_oaep_md:sha256 -keyopt rsa_mgf1_md:sha1",
        ),
        (
            "rsa",
            "-keyopt rsa_padding_mode:oaep -keyopt rsa_oaep_md:sha512 -keyopt rsa_oaep_label:6162",
        ),
        ("ec", "-keyopt ecdh_kdf_md:sha256"),
        (
            "ec",
            "-keyopt ecdh_kdf_md:sha384 -keyopt ecdh_cofactor_mode:1",
        ),
        ("ec", "-keyopt ecdh_kdf_md:sha512 -aes128"),
    ] {
        let cipher = if options.contains("-aes") {
            ""
        } else {
            "-aes256"
        };
        let message = pki.run(
            &format!("cms -encrypt -binary -outform DER {cipher} -recip {name}.pem {options}"),
            MESSAGE,
        );
        let opened = open(&message, &ctx).unwrap_or_else(|e| panic!("{options}: {e:?}"));
        assert_eq!(opened.data, MESSAGE);
    }
    for salt in ["digest", "max", "0", "20"] {
        let command = format!(
            "cms -sign -binary -outform DER -signer rsa.pem -inkey rsa.key -certfile mail-ca.pem \
             -keyopt rsa_padding_mode:pss -keyopt rsa_pss_saltlen:{salt}"
        );
        let checked = verify_detached(MESSAGE, &pki.run(&command, MESSAGE), &ctx);
        assert_eq!(
            checked.verdict.security.signature,
            SignatureState::Trusted,
            "salt {salt}"
        );
    }
}

#[test]
fn several_recipients() {
    let Some(pki) = Pki::new() else { return };
    let roots = pki.roots();
    let people = [
        ("ada", "rsa:2048"),
        ("bob", "P-256"),
        ("eve", "rsa:3072"),
        ("dan", "P-521"),
    ];
    let [ada, bob, eve, dan] = people.map(|(name, key)| {
        let email = format!("{name}@example.org");
        pki.person(&Request {
            name,
            key,
            email: Some(&email),
            ..Default::default()
        })
    });
    // Named twice, as when somebody writes to their own address.
    let others = [
        bob.certificate(),
        eve.certificate(),
        ada.certificate(),
        bob.certificate(),
    ];
    let message = encrypt(
        MESSAGE,
        &Recipients {
            own: ada.certificate(),
            others: &others,
        },
        NOW,
    )
    .unwrap();
    assert_eq!(message.smime_type, "enveloped-data");
    for (name, person) in [("ada", &ada), ("bob", &bob), ("eve", &eve)] {
        let own = [dan.clone(), person.clone()];
        assert_eq!(
            open(&message.der, &context(&own, &roots, "x@example.org"))
                .unwrap()
                .data,
            MESSAGE
        );
        let command =
            format!("cms -decrypt -binary -inform DER -inkey {name}.key -recip {name}.pem");
        assert_eq!(pki.run(&command, &message.der), MESSAGE);
    }
    let error = open(
        &message.der,
        &context(std::slice::from_ref(&dan), &roots, "x@example.org"),
    )
    .unwrap_err();
    assert_eq!(
        error.message,
        "The message is encrypted, but not to any of your certificates."
    );
    let listed = text(&pki.run("cms -cmsout -print -noout -inform DER", &message.der));
    assert_eq!(
        listed.matches("d.ktri").count() + listed.matches("d.kari").count(),
        3,
        "{listed}"
    );

    // And from OpenSSL to several of ours.
    let command = "cms -encrypt -binary -outform DER -aes-256-gcm -recip eve.pem -recip bob.pem -recip dan.pem";
    let message = pki.run(command, MESSAGE);
    for person in [bob, eve, dan] {
        assert_eq!(
            open(&message, &context(&[person], &roots, "x@example.org"))
                .unwrap()
                .data,
            MESSAGE
        );
    }
    assert!(open(&message, &context(&[ada], &roots, "x@example.org")).is_err());
}

/// A program says in its signatures what it can read. Ours says that it reads AES-GCM.
#[test]
fn newer_encryption_only_where_announced() {
    let Some(pki) = Pki::new() else { return };
    let roots = pki.roots();
    let ada = pki.person(&Request::default());
    let bob = pki.person(&Request {
        name: "bob",
        email: Some("bob@example.org"),
        ..Default::default()
    });

    let signature = sign_detached(MESSAGE, &bob, clock()).unwrap();
    let from_postrider = verify_detached(
        MESSAGE,
        &signature.der,
        &context(&[], &roots, "bob@example.org"),
    )
    .certificate
    .unwrap();
    let command = "cms -sign -binary -signer bob.pem -inkey bob.key -outform DER";
    let from_openssl = verify_detached(
        MESSAGE,
        &pki.run(command, MESSAGE),
        &context(&[], &roots, "bob@example.org"),
    );
    let from_openssl = from_openssl.certificate.unwrap();
    assert_eq!(from_postrider, from_openssl);

    let send = |others: &[&Certificate]| {
        encrypt(
            MESSAGE,
            &Recipients {
                own: ada.certificate(),
                others,
            },
            NOW,
        )
        .unwrap()
    };
    for (cert, expected) in [
        (&from_postrider, "authEnveloped-data"),
        (&from_openssl, "enveloped-data"),
    ] {
        // What was announced has to survive being stored.
        let cert = Certificate::from_bytes(&cert.to_bytes()).unwrap();
        let message = send(&[&cert]);
        assert_eq!(message.smime_type, expected);
        assert_eq!(
            pki.run(
                "cms -decrypt -binary -inform DER -inkey bob.key -recip bob.pem",
                &message.der
            ),
            MESSAGE
        );
        assert_eq!(
            open(
                &message.der,
                &context(std::slice::from_ref(&bob), &roots, "x")
            )
            .unwrap()
            .data,
            MESSAGE
        );
    }
    assert_eq!(
        send(&[&from_postrider, &from_openssl]).smime_type,
        "enveloped-data"
    );
}

#[test]
fn files_for_other_programs() {
    let Some(pki) = Pki::new() else { return };
    let password = SecretString::from(PASSWORD);
    for key in ["rsa:2048", "P-256"] {
        let name = key.split(':').next().unwrap();
        let person = pki.person(&Request {
            name,
            key,
            ..Default::default()
        });
        let file = person.to_pkcs12(&password).unwrap();
        let own = import(&file, Some(&password)).unwrap().own.remove(0);
        assert_eq!(
            (own.to_bytes().unwrap(), own.certificate()),
            (person.to_bytes().unwrap(), person.certificate())
        );
        assert_eq!(
            import(&file, Some(&"wrong".into())).unwrap_err().kind,
            pr_types::ErrorKind::Auth
        );

        let path = pki.dir.write("ours.p12", &file);
        let mut command = pki.openssl("pkcs12 -in ours.p12 -nodes");
        let shown = text(&succeed(
            command.arg("-passin").arg(format!("pass:{PASSWORD}")),
            &[],
        ));
        assert_eq!(shown.matches("BEGIN CERTIFICATE").count(), 2);
        let key = text(&pki.run(&format!("pkey -in {name}.key"), &[]));
        assert!(shown.contains(key.trim()));

        if let Some(gpgsm) = Gpgsm::new(&pki, &[]) {
            gpgsm.import(&path);
            assert!(text(&gpgsm.run("--list-secret-keys", &[])).contains("ada@example.org"));
        }
        if let Some(nss) = Nss::new(&pki, &[]) {
            nss.import(&path.display().to_string());
            assert!(text(&nss.run("certutil", "-K")).contains("rsa") || name != "rsa");
        }
    }
    let ada = pki.person(&Request::default());
    assert_eq!(
        ada.to_pkcs12(&"".into()).unwrap_err().kind,
        pr_types::ErrorKind::Invalid
    );
}

#[test]
fn keys_and_certificates_in_other_files() {
    let Some(pki) = Pki::new() else { return };
    let password = SecretString::from(PASSWORD);
    let ada = pki.person(&Request {
        name: "ada",
        ..Default::default()
    });
    let bob = pki.person(&Request {
        name: "bob",
        key: "P-256",
        email: Some("bob@example.org"),
        ..Default::default()
    });
    let chain = text(&pki.dir.read("mail-ca.pem"));
    let root = text(&pki.dir.read("root.pem"));
    for (name, person) in [("ada", &ada), ("bob", &bob)] {
        let certificate = text(&pki.dir.read(&format!("{name}.pem")));
        let old = if name == "ada" {
            "rsa -traditional"
        } else {
            "ec"
        };
        for command in [
            format!("pkcs8 -topk8 -nocrypt -in {name}.key"),
            format!(
                "pkcs8 -topk8 -in {name}.key -v2 aes-256-cbc -v2prf hmacWithSHA512 -passout stdin"
            ),
            format!("pkcs8 -topk8 -in {name}.key -v2 des3 -passout stdin"),
            format!("pkcs8 -topk8 -in {name}.key -v1 PBE-SHA1-3DES -passout stdin"),
            format!("{old} -in {name}.key"),
        ] {
            let key = text(&pki.run(&command, format!("{PASSWORD}\n").as_bytes()));
            // In whatever order, with whatever between them.
            for file in [
                format!("{key}{certificate}{chain}{root}"),
                format!("notes\r\n{chain}\n\n{certificate}{key}"),
            ]
            .map(String::into_bytes)
            .into_iter()
            // OpenSSL writes names in whatever encoding they have above the certificate.
            .chain([[
                b"friendlyName: Schl\xfcssel\n",
                key.as_bytes(),
                certificate.as_bytes(),
            ]
            .concat()])
            {
                let import =
                    import(&file, Some(&password)).unwrap_or_else(|e| panic!("{command}: {e:?}"));
                assert_eq!(
                    (import.own.len(), import.certificates.len()),
                    (1, 0),
                    "{command}"
                );
                assert_eq!(import.own[0].certificate(), person.certificate());
                // The authority is found, too, and the root is not needed.
                if text(&file).contains(&chain) {
                    assert_eq!(
                        import.own[0].to_bytes().unwrap(),
                        person.to_bytes().unwrap(),
                        "{command}"
                    );
                }
            }
            let error = import(key.as_bytes(), Some(&password)).unwrap_err();
            assert!(
                error.message.contains("not the certificate"),
                "{command}: {error:?}"
            );
        }
    }
    // Certificates of others.
    let bundle = pki.run(
        "crl2pkcs7 -nocrl -certfile bob.pem -certfile mail-ca.pem -certfile root.pem",
        &[],
    );
    let bundle_der = pki.run("pkcs7 -outform DER", &bundle);
    let signed_only = pki.run(
        "cms -sign -binary -signer bob.pem -inkey bob.key -certfile mail-ca.pem -outform DER",
        b"x",
    );
    for file in [
        bundle,
        bundle_der,
        signed_only,
        text(&pki.dir.read("bob.pem")).into_bytes(),
        pki.der("bob"),
    ] {
        let import = import(&file, None).unwrap();
        assert_eq!(
            (import.own.len(), &import.certificates[..]),
            (0, &[bob.certificate().clone()][..])
        );
    }
    let both = [pki.dir.read("ada.pem"), pki.dir.read("bob.pem")].concat();
    assert_eq!(import(&both, None).unwrap().certificates.len(), 2);
    let error = import(root.as_bytes(), None).unwrap_err();
    assert!(error.message.contains("authorities"), "{error:?}");
    // The key of somebody else.
    let mixed = [pki.dir.read("ada.pem"), pki.dir.read("bob.key")].concat();
    assert!(
        import(&mixed, None)
            .unwrap_err()
            .message
            .contains("not the certificate")
    );
    // One that is left over, such as from before a renewal, does not keep the others from being used.
    let left_over = [
        &mixed[..],
        &pki.dir.read("bob.pem"),
        &pki.dir.read("mail-ca.key"),
    ]
    .concat();
    let import = import(&left_over, None).unwrap();
    let counts = (import.own.len(), import.certificates.len(), import.skipped);
    assert_eq!(counts, (1, 1, 1));
}

#[test]
fn gnupg() {
    let Some(pki) = Pki::new() else { return };
    let ada = pki.person(&Request::default());
    let bob = pki.person(&Request {
        name: "bob",
        key: "P-256",
        email: Some("bob@example.org"),
        ..Default::default()
    });
    let Some(gpgsm) = Gpgsm::new(&pki, &["ada", "bob"]) else {
        return;
    };
    let roots = pki.roots();
    let file = pki.dir.write("data", MESSAGE);
    for (name, person) in [("ada", ada), ("bob", bob)] {
        let email = format!("{name}@example.org");
        let own = [person];
        let ctx = context(&own, &roots, &email);

        let signature = gpgsm.with_key(&format!("--local-user {email} --detach-sign"), &file);
        assert_trusted(
            &verify_detached(MESSAGE, &signature, &ctx).verdict,
            &format!("{name} <{email}>"),
        );
        let signed = gpgsm.with_key(&format!("--local-user {email} --sign"), &file);
        let opened = open(&signed, &ctx).unwrap();
        assert_eq!(opened.data, MESSAGE);
        assert_trusted(&opened.verdict, &format!("{name} <{email}>"));
        for cipher in ["AES256", "AES128", "3DES"] {
            let options =
                format!("--cipher-algo {cipher} --recipient {email} --output - --encrypt");
            let opened = open(&gpgsm.run(&options, MESSAGE), &ctx)
                .unwrap_or_else(|e| panic!("{name} {cipher}: {e:?}"));
            assert_eq!(opened.data, MESSAGE);
        }

        let detached = pki.dir.write(
            "ours.p7s",
            sign_detached(MESSAGE, &own[0], clock()).unwrap().der,
        );
        gpgsm.run(
            &format!("--verify {} {}", detached.display(), file.display()),
            &[],
        );
        let opaque = pki
            .dir
            .write("ours.p7m", sign_opaque(MESSAGE, &own[0], clock()).unwrap());
        assert_eq!(
            gpgsm.run(&format!("--output - --verify {}", opaque.display()), &[]),
            MESSAGE
        );
        // Version 2.4.4 does not read AES-GCM, neither ours nor that of OpenSSL.
        let certificate = pki.certificate(name);
        let encrypted = encrypt(
            MESSAGE,
            &Recipients {
                own: own[0].certificate(),
                others: &[&certificate],
            },
            clock(),
        )
        .unwrap();
        let encrypted = pki.dir.write("ours.p7m", encrypted.der);
        assert_eq!(gpgsm.with_key("--decrypt", &encrypted), MESSAGE);
    }
}

#[test]
fn nss() {
    let Some(pki) = Pki::new() else { return };
    let ada = pki.person(&Request::default());
    let bob = pki.person(&Request {
        name: "bob",
        key: "P-256",
        email: Some("bob@example.org"),
        ..Default::default()
    });
    let Some(nss) = Nss::new(&pki, &["ada", "bob"]) else {
        return;
    };
    let roots = pki.roots();
    let file = pki.dir.write("data", MESSAGE);
    let file = file.display();
    for (name, person) in [("ada", ada), ("bob", bob)] {
        let email = format!("{name}@example.org");
        let own = [person];
        let ctx = context(&own, &roots, &email);
        for hash in ["SHA256", "SHA384", "SHA512"] {
            // NSS knows people by the name in the PKCS #12 file or by their address.
            let sign = format!("-S -N {email} -G -P -H {hash} -i {file}");
            let checked =
                verify_detached(MESSAGE, &nss.run("cmsutil", &format!("{sign} -T")), &ctx);
            assert_trusted(&checked.verdict, &format!("{name} <{email}>"));
            assert!(
                checked
                    .verdict
                    .signed_at
                    .is_some_and(|at| (at - clock()).abs() < 1000)
            );
            assert_eq!(
                open(&nss.run("cmsutil", &sign), &ctx).unwrap().data,
                MESSAGE
            );
        }

        let detached = pki.dir.write(
            "ours.p7s",
            sign_detached(MESSAGE, &own[0], clock()).unwrap().der,
        );
        nss.run(
            "cmsutil",
            &format!("-D -u 5 -c {file} -i {}", detached.display()),
        );
        let opaque = pki
            .dir
            .write("ours.p7m", sign_opaque(MESSAGE, &own[0], clock()).unwrap());
        assert_eq!(
            nss.run("cmsutil", &format!("-D -u 5 -i {}", opaque.display())),
            MESSAGE
        );
        let certificate = pki.certificate(name);
        let encrypted = encrypt(
            MESSAGE,
            &Recipients {
                own: own[0].certificate(),
                others: &[&certificate],
            },
            clock(),
        )
        .unwrap();
        let encrypted = pki.dir.write("ours.p7m", encrypted.der);
        // This version can only read messages to RSA keys from the command line.
        if name == "ada" {
            assert_eq!(
                nss.run("cmsutil", &format!("-D -i {}", encrypted.display())),
                MESSAGE
            );
            let theirs = nss.run("cmsutil", &format!("-E -r {email} -i {file}"));
            assert_eq!(open(&theirs, &ctx).unwrap().data, MESSAGE);
        }
    }
}
