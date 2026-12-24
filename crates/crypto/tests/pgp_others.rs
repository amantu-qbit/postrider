//! OpenPGP against implementations other than GnuPG: those with the common command line "sop", among
//! them Sequoia (`sqop`) and that of Proton (`gosop`), and RNP, which is part of Thunderbird.

mod common;

use common::pki::clock;
use common::*;
use pr_crypto::pgp::{self, Context, PublicKey, Recipients, SecretKey, Segment};
use pr_types::api::{KeySource, KeyTrust, SignatureState};
use std::process::Command;

const TEXT: &str = "Dear Ada,\r\n\r\n- the engine works\r\n-- \r\nFrom here on, trailing blanks  \r\nand \u{fc}ml\u{e4}uts.\r\n";

/// Someone who uses another program, and Ada, who uses this one.
struct Pair {
    ada: SecretKey,
    eve: PublicKey,
}

impl Pair {
    fn new(eve: &[u8]) -> Self {
        let ada = SecretKey::generate(Some("Ada"), "ada@example.org", None, clock() - DAY).unwrap();
        let eve = PublicKey::from_bytes(eve).unwrap();
        let info = eve.describe(KeyTrust::Unverified, KeySource::Imported, clock());
        assert_eq!(
            (&*info.emails, info.revoked),
            (&["eve@example.org".to_owned()][..], false)
        );
        assert_eq!(eve.encryption_problem(clock()), None, "{info:?}");
        Self { ada, eve }
    }

    fn read<T>(&self, read: impl Fn(&Context<'_>) -> T) -> T {
        let public = |_: &str| vec![(self.eve.clone(), KeyTrust::Unverified)];
        let secret = std::slice::from_ref(&self.ada);
        read(&Context {
            secret,
            public: &public,
            from: Some("eve@example.org"),
            now: clock(),
        })
    }

    fn encrypt(&self, data: &[u8]) -> String {
        let to = Recipients {
            own: self.ada.public(),
            others: &[&self.eve],
        };
        pgp::encrypt(data, &to, Some(&self.ada), clock()).unwrap()
    }

    /// Reads a message from Eve, encrypted and signed.
    fn check(&self, message: &[u8], data: &[u8]) {
        let read = self.read(|ctx| pgp::decrypt(message, ctx)).unwrap();
        assert!(read.data == data);
        let security = read.verdict.security;
        assert_eq!(
            (security.signature, security.problem),
            (SignatureState::Valid, None)
        );
        assert_eq!(security.signer.as_deref(), Some("Eve <eve@example.org>"));
    }

    fn check_detached(&self, data: &[u8], signature: &[u8]) {
        let state = |data: &[u8]| {
            self.read(|ctx| pgp::verify_detached(data, signature, ctx))
                .security
                .signature
        };
        assert_eq!(state(data), SignatureState::Valid);
        assert_eq!(state(&[data, b"!"].concat()), SignatureState::Invalid);
    }

    /// Reads `signed`, which was signed so that it stays readable.
    fn check_inline(&self, message: &[u8], signed: &str) {
        let inline = self.read(|ctx| pgp::read_inline(message, ctx)).unwrap();
        assert_eq!(
            inline.verdict.security.signature,
            SignatureState::Valid,
            "{inline:?}"
        );
        let [Segment::Protected { data, .. }] = &inline.segments[..] else {
            panic!("{inline:?}")
        };
        // Blanks at the end of a line are not signed, and thus not shown.
        let lines = |text: &str| {
            text.trim_end()
                .lines()
                .map(|l| l.trim_end().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            text(data).trim_end().lines().collect::<Vec<_>>(),
            lines(signed)
        );
    }
}

/// Short, and long enough to be compressed.
fn samples() -> Vec<Vec<u8>> {
    let numbers = || (0..200_000_u32).map(|i| i.wrapping_mul(2_654_435_761));
    let lines = numbers().map(|n| format!("{n}\r\n")).collect::<String>();
    vec![
        vec![b'x'],
        TEXT.into(),
        lines.into(),
        numbers().flat_map(u32::to_be_bytes).collect(),
    ]
}

/// `text_only` is for a program that takes everything it decrypts for text, whoever encrypted it.
fn sop(program: &str, text_only: bool) {
    if !installed(program) {
        return;
    }
    let samples: Vec<_> = samples()
        .into_iter()
        .filter(|data| !text_only || std::str::from_utf8(data).is_ok())
        .collect();
    let returned = |data: &[u8]| {
        if text_only {
            text(data).replace("\r\n", "\n").into()
        } else {
            data.to_vec()
        }
    };
    let dir = TempDir::new();
    let command = |args: &[&str], input: &[u8]| {
        run(
            Command::new(program).current_dir(dir.path()).args(args),
            input,
        )
    };
    let sop = |args: &[&str], input: &[u8]| {
        succeed(
            Command::new(program).current_dir(dir.path()).args(args),
            input,
        )
    };

    // Not every program has profiles.
    let profiles = text(&command(&["list-profiles", "generate-key"], b"").stdout);
    let mut kinds: Vec<Vec<&str>> = vec![vec![]];
    kinds.extend(
        profiles
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(name, _)| vec!["--profile", name]),
    );
    for kind in kinds {
        let key = sop(
            &[&["generate-key"], &kind[..], &["Eve <eve@example.org>"]].concat(),
            b"",
        );
        dir.write("eve.key", &key);
        let pair = Pair::new(&sop(&["extract-cert"], &key));
        assert_eq!(
            SecretKey::from_bytes(&key).unwrap().public().fingerprint(),
            pair.eve.fingerprint()
        );
        dir.write("ada.key", pair.ada.to_bytes().unwrap());
        dir.write("ada.cert", pair.ada.public().to_armored().unwrap());

        for data in &samples {
            let message = pair.encrypt(data);
            for reader in ["eve.key", "ada.key"] {
                let _ = std::fs::remove_file(dir.path().join("verified"));
                let args = [
                    "decrypt",
                    "--verify-with",
                    "ada.cert",
                    "--verify-out",
                    "verified",
                    reader,
                ];
                assert!(sop(&args, message.as_bytes()) == returned(data));
                let verified = text(&dir.read("verified"));
                assert!(
                    verified.to_uppercase().contains(&pair.ada.fingerprint()),
                    "{verified}"
                );
            }
            pair.check(
                &sop(&["encrypt", "--sign-with", "eve.key", "ada.cert"], data),
                data,
            );

            pair.check_detached(data, &sop(&["sign", "eve.key"], data));
            dir.write(
                "signature",
                pgp::sign_detached(data, &pair.ada, clock())
                    .unwrap()
                    .armored,
            );
            sop(&["verify", "signature", "ada.cert"], data);
            assert!(
                !command(&["verify", "signature", "ada.cert"], b"other")
                    .status
                    .success()
            );
        }

        // `gosop` does not mark lines that start with a dash. GnuPG rejects such a signature as well.
        let signed = if program == "gosop" {
            &TEXT.replace("\r\n-", "\r\n")
        } else {
            TEXT
        };
        pair.check_inline(
            &sop(
                &["inline-sign", "--as", "clearsigned", "eve.key"],
                signed.as_bytes(),
            ),
            signed,
        );
        let ours = pgp::sign_inline(TEXT, &pair.ada, clock()).unwrap();
        sop(&["inline-verify", "ada.cert"], ours.as_bytes());
        let forged = ours.replace("works", "burns");
        assert!(
            !command(&["inline-verify", "ada.cert"], forged.as_bytes())
                .status
                .success()
        );
    }
}

#[test]
fn sequoia() {
    sop("sqop", false);
}

#[test]
fn proton() {
    sop("gosop", true);
}

#[test]
fn rnp() {
    if !installed("rnp") || !installed("rnpkeys") {
        return;
    }
    let home = TempDir::new();
    let command = |program: &str, args: &[&str], input: &[u8]| {
        let mut command = Command::new(program);
        command
            .current_dir(home.path())
            .args(["--homedir", ".", "--notty", "--password", ""])
            .args(args);
        run(&mut command, input)
    };
    let good = |program: &str, args: &[&str], input: &[u8]| {
        let out = command(program, args, input);
        assert!(
            out.status.success(),
            "{program} {args:?}\n{}",
            text(&out.stderr)
        );
        out.stdout
    };
    good(
        "rnpkeys",
        &[
            "--generate-key",
            "--numbits",
            "3072",
            "--userid",
            "Eve <eve@example.org>",
        ],
        b"",
    );
    let pair = Pair::new(&good(
        "rnpkeys",
        &["--export-key", "eve@example.org", "--output", "-"],
        b"",
    ));
    let own = SecretKey::from_bytes(&good(
        "rnpkeys",
        &[
            "--export-key",
            "--secret",
            "eve@example.org",
            "--output",
            "-",
        ],
        b"",
    ));
    assert_eq!(own.unwrap().fingerprint(), pair.eve.fingerprint());
    home.write("ada.key", pair.ada.to_bytes().unwrap());
    good("rnpkeys", &["--import-keys", "ada.key"], b"");

    let write = [
        "--recipient",
        "ada@example.org",
        "--userid",
        "eve@example.org",
        "--armor",
        "--output",
        "-",
    ];
    for data in samples() {
        home.write("message", pair.encrypt(&data));
        assert!(good("rnp", &["--decrypt", "message", "--output", "-"], b"") == data);
        for encryption in [
            &["--encrypt"][..],
            &["--encrypt", "--aead=OCB"],
            &["--encrypt", "--aead=EAX"],
        ] {
            let message = good("rnp", &[encryption, &["--sign"], &write].concat(), &data);
            pair.check(&message, &data);
        }

        home.write("data", &data);
        let signature = good(
            "rnp",
            &[
                "--sign",
                "--detach",
                "--userid",
                "eve@example.org",
                "--output",
                "-",
                "data",
            ],
            b"",
        );
        pair.check_detached(&data, &signature);
        home.write(
            "data.asc",
            pgp::sign_detached(&data, &pair.ada, clock())
                .unwrap()
                .armored,
        );
        good("rnp", &["--verify", "data.asc", "--source", "data"], b"");
        home.write("data", b"other");
        assert!(
            !command("rnp", &["--verify", "data.asc", "--source", "data"], b"")
                .status
                .success()
        );
    }

    pair.check_inline(
        &good(
            "rnp",
            &[
                "--clearsign",
                "--userid",
                "eve@example.org",
                "--output",
                "-",
            ],
            TEXT.as_bytes(),
        ),
        TEXT,
    );
    let ours = pgp::sign_inline(TEXT, &pair.ada, clock()).unwrap();
    good("rnp", &["--verify"], ours.as_bytes());
    assert!(
        !command(
            "rnp",
            &["--verify"],
            ours.replace("works", "burns").as_bytes()
        )
        .status
        .success()
    );
}
