//! Messages that are signed or encrypted, as they arrive.

use super::world::*;
use crate::keys::Show;
use pr_crypto::pgp::{self, Recipients, RevocationReason, SecretKey, Segment};
use pr_types::api::{KeySource, KeyTrust, SignatureState};

const NOON: &str = "See you at noon.";

fn sealed(b: &crate::testing::Bench, entity: &[u8], from: &SecretKey, to: &SecretKey) -> String {
    let to = Recipients {
        own: from.public(),
        others: &[to.public()],
    };
    pgp::encrypt(entity, &to, Some(from), b.session.now()).unwrap()
}

#[test]
fn encrypted_and_signed_in_one() {
    run(async {
        let b = bench().await;
        let (me, ann) = (key(&b, ME), key(&b, ANN));
        own(&b, &me).await;
        known(&b, &ann, KeySource::Autocrypt).await;
        let raw = encrypted("Ann <Ann@Example.org>", sealed(&b, &plain(NOON), &ann, &me));

        let o = opened(&b, raw.clone()).await;
        let Show::Entity(shown) = &o.show else {
            panic!("{:?}", o.security)
        };
        assert_eq!(&shown[..], plain(NOON));
        assert!(o.security.encrypted && o.security.decrypted);
        assert_eq!(
            o.security.signature,
            SignatureState::Valid,
            "{:?}",
            o.security
        );
        assert_eq!(o.security.fingerprint, Some(ann.fingerprint()));
        assert_eq!(o.security.problem, None);
        assert!(o.security.signed_at.unwrap().abs_diff(b.session.now()) < 60);

        trust(&b, &ann.fingerprint(), KeyTrust::Verified).await;
        assert_eq!(
            opened(&b, raw).await.security.signature,
            SignatureState::Trusted
        );
    });
}

#[test]
fn a_signature_by_someone_else_is_a_mismatch() {
    run(async {
        let b = bench().await;
        let (ann, bob) = (key(&b, ANN), key(&b, BOB));
        known(&b, &ann, KeySource::Autocrypt).await;
        known(&b, &bob, KeySource::Imported).await;
        trust(&b, &bob.fingerprint(), KeyTrust::Verified).await;
        let sign = |k: &SecretKey| {
            pgp::sign_detached(&plain(NOON), k, b.session.now())
                .unwrap()
                .armored
        };

        let o = opened(&b, message(ANN, signed_pgp(&plain(NOON), sign(&bob)))).await;
        assert!(matches!(o.show, Show::Message));
        assert_eq!(
            o.security.signature,
            SignatureState::Mismatch,
            "{:?}",
            o.security
        );
        assert_eq!(o.security.fingerprint, Some(bob.fingerprint()));
        assert!(
            o.security
                .problem
                .unwrap()
                .contains("whether the message is theirs")
        );

        // Whoever is named first is what people see, but the others are named as well.
        let both = message(
            &format!("{ANN}, {BOB}"),
            signed_pgp(&plain(NOON), sign(&ann)),
        );
        let o = opened(&b, both).await;
        assert_eq!(o.security.signature, SignatureState::Mismatch);
        assert!(o.security.problem.unwrap().contains("several senders"));

        let nobody = signed_pgp(&plain(NOON), sign(&ann));
        let o = opened(&b, [b"MIME-Version: 1.0\r\n", &nobody[..]].concat()).await;
        assert_eq!(
            o.security.signature,
            SignatureState::Mismatch,
            "{:?}",
            o.security
        );
    });
}

/// Whoever has a signed message can put more parts behind the signature and send it on.
#[test]
fn nothing_can_be_added_to_a_signed_message() {
    run(async {
        let b = bench().await;
        let ann = key(&b, ANN);
        known(&b, &ann, KeySource::Autocrypt).await;
        let signature = pgp::sign_detached(&plain(NOON), &ann, b.session.now())
            .unwrap()
            .armored;
        let genuine = String::from_utf8(signed_pgp(&plain(NOON), signature)).unwrap();
        assert_eq!(genuine.matches("--sig--\r\n").count(), 1);
        let text = "Content-Type: text/plain\r\n\r\nPay to this account instead.\r\n";
        let several =
            format!("Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n{text}--x--\r\n");
        for (added, state) in [
            (None, SignatureState::Valid),
            (Some(text), SignatureState::Mismatch),
            (Some(&several), SignatureState::Mismatch),
        ] {
            let more = added.map(|part| format!("--sig\r\n{part}--sig--\r\n"));
            let more = more.unwrap_or_else(|| "--sig--\r\n".into());
            let raw = message(ANN, genuine.replace("--sig--\r\n", &more));
            let shown = pr_mime::parse_message(&raw).body.text.unwrap();
            assert_eq!(shown.contains("Pay to this"), added.is_some(), "{shown}");
            let o = opened(&b, raw).await;
            assert_eq!(o.security.signature, state, "{:?}", o.security);
        }
    });
}

#[test]
fn a_message_that_was_changed_is_not_shown_as_genuine() {
    run(async {
        let b = bench().await;
        let (me, ann) = (key(&b, ME), key(&b, ANN));
        own(&b, &me).await;
        known(&b, &ann, KeySource::Autocrypt).await;
        let signature = pgp::sign_detached(&plain(NOON), &ann, b.session.now())
            .unwrap()
            .armored;
        let o = opened(
            &b,
            message(ANN, signed_pgp(&plain("See you at nine."), &signature)),
        )
        .await;
        assert_eq!(o.security.signature, SignatureState::Invalid);
        assert!(o.security.problem.is_some() && matches!(o.show, Show::Message));

        // Nothing of the content is shown, not even what could be read up to there.
        let armored = sealed(&b, &plain(&NOON.repeat(500)), &ann, &me);
        let middle = armored.len() / 2;
        let other = if armored.as_bytes()[middle] == b'A' {
            "B"
        } else {
            "A"
        };
        let changed = [&armored[..middle], other, &armored[middle + 1..]].concat();
        let o = opened(&b, encrypted(ANN, changed)).await;
        assert!(matches!(o.show, Show::Message));
        assert!(o.security.encrypted && !o.security.decrypted);
        assert_eq!(o.security.signature, SignatureState::None);
        assert!(o.security.problem.unwrap().contains("send it again"));
    });
}

#[test]
fn keys_that_are_unknown_rejected_expired_or_revoked() {
    run(async {
        let b = bench().await;
        let ann = SecretKey::generate(
            Some("Ann"),
            ANN,
            Some(b.session.now() + DAY),
            b.session.now() - DAY,
        )
        .unwrap();
        let signature = pgp::sign_detached(&plain(NOON), &ann, b.session.now())
            .unwrap()
            .armored;
        let raw = message(ANN, signed_pgp(&plain(NOON), &signature));
        let look = async || opened(&b, raw.clone()).await.security;

        let unknown = look().await;
        assert_eq!(unknown.signature, SignatureState::UnknownKey);
        assert!(unknown.problem.unwrap().contains("Import the key"));

        known(&b, &ann, KeySource::Autocrypt).await;
        assert_eq!(look().await.signature, SignatureState::Valid);

        trust(&b, &ann.fingerprint(), KeyTrust::Rejected).await;
        let rejected = look().await;
        assert_eq!(
            rejected.signature,
            SignatureState::UnknownKey,
            "{rejected:?}"
        );
        trust(&b, &ann.fingerprint(), KeyTrust::Unverified).await;

        // It was good when it was signed.
        b.session.pass_time(3 * DAY);
        assert_eq!(look().await.signature, SignatureState::Valid);
        // Everything signed later is not, whatever the signature claims about the time.
        known(
            &b,
            &ann.revoke(RevocationReason::Compromised, b.session.now())
                .unwrap(),
            KeySource::Autocrypt,
        )
        .await;
        let revoked = look().await;
        assert_eq!(revoked.signature, SignatureState::Invalid, "{revoked:?}");
        assert!(revoked.problem.unwrap().contains("may have been stolen"));
    });
}

#[test]
fn encrypted_to_somebody_else() {
    run(async {
        let b = bench().await;
        let (ann, bob) = (key(&b, ANN), key(&b, BOB));
        let raw = encrypted(ANN, sealed(&b, &plain(NOON), &ann, &bob));
        for _ in 0..2 {
            let o = opened(&b, raw.clone()).await;
            assert!(matches!(o.show, Show::Message));
            assert!(o.security.encrypted && !o.security.decrypted);
            assert_eq!(o.security.signature, SignatureState::None);
            assert!(
                o.security.problem.as_ref().unwrap().contains("import it"),
                "{:?}",
                o.security
            );
            // The same with a key, but the wrong one.
            own(&b, &key(&b, ME)).await;
        }
        // As soon as the right one is here, it can be read.
        own(&b, &bob).await;
        assert_eq!(text(&opened(&b, raw).await).trim(), NOON);
    });
}

/// A signature counts as the outermost layer or directly inside the encryption, and an encryption only as
/// the outermost layer.
#[test]
fn only_the_layers_that_count_are_opened() {
    run(async {
        let b = bench().await;
        let now = b.session.now();
        let (me, ann) = (key(&b, ME), key(&b, ANN));
        own(&b, &me).await;
        known(&b, &ann, KeySource::Autocrypt).await;
        let to = Recipients {
            own: ann.public(),
            others: &[me.public()],
        };
        let seal = |entity: &[u8]| pgp::encrypt(entity, &to, None, now).unwrap();
        let sign = |entity: &[u8]| {
            signed_pgp(
                entity,
                pgp::sign_detached(entity, &ann, now).unwrap().armored,
            )
        };

        let o = opened(&b, encrypted(ANN, seal(&sign(&plain(NOON))))).await;
        assert_eq!(
            o.security.signature,
            SignatureState::Valid,
            "{:?}",
            o.security
        );
        let Show::Entity(shown) = &o.show else {
            panic!()
        };
        assert_eq!(&shown[..], plain(NOON), "exactly what was signed");

        // Around the signature there is something that nobody signed.
        let mixed = [
            b"Content-Type: multipart/mixed; boundary=mix\r\n\r\n--mix\r\n",
            &sign(&plain(NOON))[..],
            b"\r\n--mix\r\n",
            &plain("Pay to this account instead.")[..],
            b"\r\n--mix--\r\n",
        ]
        .concat();
        let o = opened(&b, encrypted(ANN, seal(&mixed))).await;
        assert!(o.security.decrypted);
        assert_eq!(
            o.security.signature,
            SignatureState::None,
            "{:?}",
            o.security
        );

        // Somebody has put a message that was meant for me into one of their own.
        let inner = String::from_utf8(encrypted(BOB, seal(&plain("the secret")))).unwrap();
        let (_, inner) = inner.split_once("MIME-Version: 1.0\r\n").unwrap();
        let o = opened(&b, encrypted(ANN, seal(inner.as_bytes()))).await;
        let Show::Entity(shown) = &o.show else {
            panic!()
        };
        assert_eq!(&shown[..], inner.as_bytes());
        let o = opened(&b, message(ANN, sign(inner.as_bytes()))).await;
        assert!(matches!(o.show, Show::Message) && !o.security.encrypted);
        assert_eq!(o.security.signature, SignatureState::Valid);
    });
}

fn pieces(o: &crate::keys::Opened) -> Vec<String> {
    let Show::Pieces { pieces, .. } = &o.show else {
        panic!("{:?}", o.security)
    };
    let one = |p: &Segment| {
        let (kind, data) = match p {
            Segment::Loose(data) => ("loose", data),
            Segment::Protected { data, .. } => ("protected", data),
            Segment::Closed(data) => ("closed", data),
        };
        format!("{kind} {}", String::from_utf8_lossy(data).replace('\r', ""))
    };
    pieces.iter().map(one).collect()
}

#[test]
fn blocks_in_the_text() {
    run(async {
        let b = bench().await;
        let now = b.session.now();
        let (me, ann) = (key(&b, ME), key(&b, ANN));
        own(&b, &me).await;
        known(&b, &ann, KeySource::Autocrypt).await;
        let to = Recipients {
            own: ann.public(),
            others: &[me.public()],
        };
        let block = pgp::encrypt(b"The secret.\n", &to, Some(&ann), now).unwrap();

        let o = opened(&b, message(ANN, plain(&block))).await;
        assert!(
            o.security.encrypted && o.security.decrypted,
            "{:?}",
            o.security
        );
        assert_eq!(o.security.signature, SignatureState::Valid);
        assert_eq!(pieces(&o), ["protected The secret.\n"]);

        // Among other text it stays closed: a quoted answer would give away what is in it.
        let o = opened(
            &b,
            message(
                ANN,
                plain(&format!("Look at this:\n{block}\nWhat do you think?")),
            ),
        )
        .await;
        assert!(!o.security.encrypted, "{:?}", o.security);
        assert!(o.security.problem.as_ref().unwrap().contains("on its own"));
        let [before, closed, after] = &pieces(&o)[..] else {
            panic!("{:?}", pieces(&o))
        };
        assert!(before.starts_with("loose Look at this:") && after.contains("What do you think?"));
        assert!(closed.starts_with("closed -----BEGIN PGP MESSAGE-----"));

        let clear = pgp::sign_inline("At noon.\n", &ann, now).unwrap();
        let o = opened(&b, message(ANN, plain(&clear))).await;
        assert_eq!(
            o.security.signature,
            SignatureState::Valid,
            "{:?}",
            o.security
        );
        let o = opened(&b, message(ANN, plain(&format!("{clear}\nOr at nine.")))).await;
        assert_eq!(o.security.signature, SignatureState::Mismatch);
        assert!(o.security.problem.unwrap().contains("Only a part"));

        // The attachment is not signed.
        let mixed = [
            b"Content-Type: multipart/mixed; boundary=mix\r\n\r\n--mix\r\n",
            &plain(&clear)[..],
            b"\r\n--mix\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=bill.pdf\r\n\r\n%PDF\
              \r\n--mix--\r\n",
        ]
        .concat();
        let o = opened(&b, message(ANN, mixed)).await;
        assert_eq!(
            o.security.signature,
            SignatureState::Mismatch,
            "{:?}",
            o.security
        );
    });
}

/// The user is told what they can do, not only what is wrong.
#[test]
fn messages_that_cannot_be_opened_say_why() {
    run(async {
        let b = bench().await;
        let (me, ann) = (key(&b, ME), key(&b, ANN));
        own(&b, &me).await;
        let says = async |data: &[u8], part: &str, advice: &str| {
            let o = opened(&b, encrypted(ANN, data)).await;
            assert!(matches!(o.show, Show::Message) && !o.security.decrypted);
            let problem = o.security.problem.unwrap();
            assert!(
                problem.contains(part) && problem.contains(advice),
                "{problem}"
            );
        };
        let armored = sealed(&b, &plain(&NOON.repeat(500)), &ann, &me);
        let half = &armored.as_bytes()[..armored.len() / 2];
        says(half, "its end is missing", "send it again").await;
        says(b"nonsense", "no OpenPGP data", "send it again").await;

        // As it was done before 2003, without any protection against changes.
        let mut data = dearmored(&armored);
        let mut at = 0;
        // Keys come first, in packets of less than 192 bytes.
        while data[at] == 0xC1 {
            at += 2 + usize::from(data[at + 1]);
        }
        assert_eq!(data[at], 0xD2);
        data[at] = 0xC9;
        says(
            &data,
            "without protection against changes",
            "update their program",
        )
        .await;

        let Some(gpg) = Gpg::new() else { return };
        let secret = gpg.run(
            &["--passphrase", "x", "--armor", "--symmetric"],
            &plain(NOON),
        );
        says(&secret, "password instead", "encrypt it to your key").await;
    });
}

fn dearmored(armored: &str) -> Vec<u8> {
    use base64::Engine as _;
    let lines = armored.lines().skip_while(|l| !l.is_empty()).skip(1);
    let body: String = lines
        .take_while(|l| !l.starts_with('=') && !l.starts_with('-'))
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(body)
        .unwrap()
}
