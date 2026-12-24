//! Keys from files and pasted text, and into files, with GnuPG and OpenSSL on the other side.

use super::programs::TempDir;
use super::world::*;
use crate::keys::{export, import, list, set_expiry};
use crate::testing::Bench;
use pr_crypto::pgp::{PublicKey, SecretKey};
use pr_types::api::{
    ExportKeyReq, ImportKeyReq, ImportKeyRes, Key, KeyExpiryReq, KeySource, KeyTrust,
    SignatureState,
};
use pr_types::{ErrorKind, Result, Secret};
use std::path::PathBuf;

async fn read_file(
    b: &Bench,
    path: &std::path::Path,
    password: Option<&str>,
) -> Result<ImportKeyRes> {
    b.session.paths.allow(path.to_owned());
    let password = password.map(Secret::from);
    import(
        &b.session,
        ImportKeyReq {
            text: None,
            path: Some(path.to_str().unwrap().into()),
            password,
        },
    )
    .await
}

async fn write_file(b: &Bench, key: &Key, private: bool, path: &std::path::Path) -> Result<()> {
    b.session.paths.allow(path.to_owned());
    let password = private.then(|| Secret::from(PASSWORD));
    let path = Some(path.to_str().unwrap().to_owned());
    let req = ExportKeyReq {
        fingerprint: key.fingerprint.clone(),
        private,
        password,
        path,
    };
    let done = export(&b.session, req).await?;
    assert_eq!(done.data, None);
    Ok(())
}

/// The files other programs write.
#[test]
fn keys_from_gnupg() {
    run(async {
        let Some(gpg) = Gpg::new() else { return };
        let mut b = bench().await;
        let (mine, ann) = (
            gpg.generate(&format!("Me <{ME}>"), RSA3072),
            gpg.generate(&format!("Ann <{ANN}>"), CURVE25519),
        );
        let both = gpg.run(&["--armor", "--export"], b"");
        let done = read_text(&b, &lossy(&both), None).await.unwrap();
        keys_changed(&mut b).await;
        assert_eq!((done.keys.len(), done.skipped), (2, 0));
        assert!(
            done.keys
                .iter()
                .all(|k| !k.private && k.source == KeySource::Imported)
        );
        assert_eq!(
            identity(&b).await.pgp_key,
            None,
            "there is only the public part"
        );

        let protected = |id: &str| {
            let options = [
                "--passphrase",
                PASSWORD,
                "--armor",
                "--export-secret-keys",
                id,
            ];
            // Without a password the key is exported in clear, which is what `%no-protection` made.
            lossy(&gpg.run(&options, b""))
        };
        let done = read_text(&b, &protected(&mine), None).await.unwrap();
        assert!(
            done.keys[0].private && done.keys[0].in_use && done.keys[0].source == KeySource::Own
        );
        assert_eq!(identity(&b).await.pgp_key.as_ref(), Some(&mine));

        let sealed = gpg.run(
            &[
                "--local-user",
                &ann,
                "--recipient",
                &mine,
                "--armor",
                "--sign",
                "--encrypt",
            ],
            &plain("Hello"),
        );
        let o = opened(&b, encrypted(ANN, &sealed)).await;
        assert_eq!(text(&o).trim(), "Hello");
        assert_eq!(
            o.security.signature,
            SignatureState::Valid,
            "{:?}",
            o.security
        );
        let signature = gpg.run(
            &["--local-user", &ann, "--armor", "--detach-sign"],
            &plain("Hello"),
        );
        let o = opened(&b, message(ANN, signed_pgp(&plain("Hello"), &signature))).await;
        assert_eq!(
            o.security.signature,
            SignatureState::Valid,
            "{:?}",
            o.security
        );
        let clear = gpg.run(&["--local-user", &ann, "--clear-sign"], b"Hello\n");
        let o = opened(&b, message(ANN, plain(&lossy(&clear)))).await;
        assert_eq!(
            o.security.signature,
            SignatureState::Valid,
            "{:?}",
            o.security
        );
    });
}

/// A private key that is kept elsewhere, and only what is needed every day is here.
#[test]
fn parts_of_a_private_key_come_together() {
    run(async {
        let Some(gpg) = Gpg::new() else { return };
        let b = bench().await;
        let id = gpg.generate(&format!("Me <{ME}>"), CURVE25519);
        let partial = lossy(&gpg.run(&["--armor", "--export-secret-subkeys", &id], b""));
        let whole = lossy(&gpg.run(&["--armor", "--export-secret-keys", &id], b""));
        let done = read_text(&b, &partial, None).await.unwrap();
        assert!(done.keys[0].private);
        let expiry = |expires| KeyExpiryReq {
            fingerprint: id.clone(),
            expires,
        };
        let later = b.session.now() + 100 * DAY;
        let e = set_expiry(&b.session, expiry(Some(later)))
            .await
            .unwrap_err();
        assert!(e.message.contains("not on this computer"), "{}", e.message);

        read_text(&b, &whole, None).await.unwrap();
        assert_eq!(
            set_expiry(&b.session, expiry(Some(later)))
                .await
                .unwrap()
                .expires,
            Some(later)
        );
        // The smaller file again must not take anything away.
        read_text(&b, &partial, None).await.unwrap();
        assert_eq!(
            set_expiry(&b.session, expiry(None)).await.unwrap().expires,
            None
        );
        let sealed = gpg.run(
            &["--recipient", &id, "--armor", "--encrypt"],
            &plain("Hello"),
        );
        assert_eq!(
            text(&opened(&b, encrypted(ANN, &sealed)).await).trim(),
            "Hello"
        );
    });
}

#[test]
fn passwords() {
    run(async {
        let mut b = bench().await;
        let mine = key(&b, ME);
        let armored = mine.to_armored(&PASSWORD.into()).unwrap();
        for wrong in [None, Some("wrong"), Some("")] {
            assert_eq!(
                kind(read_text(&b, &armored, wrong).await),
                ErrorKind::Auth,
                "{wrong:?}"
            );
        }
        assert!(list(&b.session).await.unwrap().is_empty() && quiet(&mut b).await);
        read_text(&b, &armored, Some(PASSWORD)).await.unwrap();

        let Some(pki) = Pki::new() else { return };
        pki.issue(&Request {
            name: "me",
            email: Some(ME),
            key: "P-256",
            ..Default::default()
        });
        let file = pki.dir.path().join("me.p12");
        for wrong in [None, Some("wrong")] {
            assert_eq!(
                kind(read_file(&b, &file, wrong).await),
                ErrorKind::Auth,
                "{wrong:?}"
            );
        }
        let done = read_file(&b, &file, Some(PASSWORD)).await.unwrap();
        let own: Vec<_> = done.keys.iter().filter(|k| k.private).collect();
        assert_eq!(own.len(), 1);
        assert_eq!(
            own[0].issuer_trusted,
            Some(false),
            "nobody has heard of this authority"
        );
        assert_eq!(
            identity(&b).await.smime_cert.as_ref(),
            Some(&own[0].fingerprint)
        );
    });
}

#[test]
fn files_that_are_no_keys() {
    run(async {
        let b = bench().await;
        let dir = TempDir::new();
        for junk in [
            "",
            "Hello",
            "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nAAAA\n-----END PGP PUBLIC KEY BLOCK-----",
        ] {
            let e = read_text(&b, junk, None).await.unwrap_err();
            assert!(
                !e.message.is_empty() && e.kind != ErrorKind::Internal,
                "{junk:?}: {e:?}"
            );
        }
        let large = dir.write("large", vec![b'x'; (4 << 20) + 1]);
        let e = read_file(&b, &large, None).await.unwrap_err();
        assert!(e.message.contains("too large"), "{e:?}");
        // Windows does not even let us look into a folder as if it were a file.
        let expected = if cfg!(windows) {
            ErrorKind::Permission
        } else {
            ErrorKind::Invalid
        };
        assert_eq!(kind(read_file(&b, dir.path(), None).await), expected);
        assert_eq!(
            kind(read_file(&b, &dir.path().join("gone"), None).await),
            ErrorKind::NotFound
        );
        // A page that was taken over cannot make us read files the user has not chosen.
        let elsewhere = TempDir::new();
        let secret = elsewhere.write("secret", "x");
        let req = |text, path| ImportKeyReq {
            text,
            path,
            password: None,
        };
        let path = Some(secret.to_str().unwrap().to_owned());
        assert_eq!(
            kind(import(&b.session, req(None, path.clone())).await),
            ErrorKind::Permission
        );
        assert_eq!(
            kind(import(&b.session, req(None, None)).await),
            ErrorKind::Invalid
        );
        assert_eq!(
            kind(import(&b.session, req(Some("x".into()), path)).await),
            ErrorKind::Invalid
        );
    });
}

#[test]
fn a_known_key_is_added_to_and_never_replaced() {
    run(async {
        let b = bench().await;
        let now = b.session.now();
        let ann = key(&b, ANN);
        known(&b, &ann, KeySource::Autocrypt).await;
        trust(&b, &ann.fingerprint(), KeyTrust::Verified).await;
        let longer = ann.set_expiry(Some(now + 300 * DAY), now).unwrap();
        let revoked = ann
            .revoke(pr_crypto::pgp::RevocationReason::Retired, now)
            .unwrap();
        let done = read_text(&b, &longer.public().to_armored().unwrap(), None)
            .await
            .unwrap();
        let k = &done.keys[0];
        assert_eq!(
            (k.trust, k.source, k.expires),
            (
                KeyTrust::Verified,
                KeySource::Imported,
                Some(now + 300 * DAY)
            )
        );
        read_text(&b, &revoked.public().to_armored().unwrap(), None)
            .await
            .unwrap();
        // An old copy does not make it valid again.
        let done = read_text(&b, &ann.public().to_armored().unwrap(), None)
            .await
            .unwrap();
        assert!(done.keys[0].revoked && !done.keys[0].in_use);
    });
}

/// Whether only the owner can read it. On Windows it is in a folder for which that is so.
fn is_private(path: &PathBuf) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777 == 0o600
    }
    #[cfg(not(unix))]
    path.is_file()
}

#[test]
fn a_backup_can_be_read_by_others_and_by_us() {
    run(async {
        let b = bench().await;
        let mine = new_key(&b).await;
        let sealed = Letter::to(&[ME], "x").send(&b).await.remove(0).1;
        let dir = TempDir::new();
        for name in ["key.asc", "key.gpg"] {
            let path = dir.path().join(name);
            write_file(&b, &mine, true, &path).await.unwrap();
            assert!(is_private(&path));
            let data = std::fs::read(&path).unwrap();
            assert_eq!(
                data.starts_with(b"-----BEGIN PGP PRIVATE KEY BLOCK-----"),
                name == "key.asc"
            );
            let other = bench().await;
            assert_eq!(
                kind(read_file(&other, &path, None).await),
                ErrorKind::Auth,
                "it is protected"
            );
            read_file(&other, &path, Some(PASSWORD)).await.unwrap();
            assert_eq!(text(&opened(&other, sealed.clone()).await).trim(), "x");
            if let Some(gpg) = Gpg::new() {
                gpg.run(
                    &["--passphrase", PASSWORD, "--import", path.to_str().unwrap()],
                    b"",
                );
                assert!(
                    lossy(&gpg.run(&["--passphrase", PASSWORD, "--decrypt"], &sealed))
                        .contains('x')
                );
            }
        }
        for name in ["public.asc", "public.pgp"] {
            let path = dir.path().join(name);
            write_file(&b, &mine, false, &path).await.unwrap();
            let data = std::fs::read(&path).unwrap();
            assert_eq!(
                data.starts_with(b"-----BEGIN PGP PUBLIC KEY BLOCK-----"),
                name == "public.asc"
            );
            assert_eq!(
                PublicKey::from_bytes(&data).unwrap().fingerprint(),
                mine.fingerprint
            );
            assert!(SecretKey::from_bytes(&data).is_err());
        }
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 4, "nothing unfinished stays behind: {left:?}");
    });
}

#[test]
fn a_private_key_leaves_only_with_a_password_and_into_a_file() {
    run(async {
        let b = bench().await;
        let mine = new_key(&b).await;
        let ann = key(&b, ANN);
        known(&b, &ann, KeySource::Autocrypt).await;
        let dir = TempDir::new();
        let path = dir.path().join("key.asc").to_str().unwrap().to_owned();
        let req = |fingerprint: &str, password: Option<&str>, path: Option<&String>| ExportKeyReq {
            fingerprint: fingerprint.into(),
            private: true,
            password: password.map(Secret::from),
            path: path.cloned(),
        };
        let fails = async |r| kind(export(&b.session, r).await);
        assert_eq!(
            fails(req(&mine.fingerprint, Some(PASSWORD), None)).await,
            ErrorKind::Invalid
        );
        assert_eq!(
            fails(req(&mine.fingerprint, Some(PASSWORD), Some(&path))).await,
            ErrorKind::Permission
        );
        b.session.paths.allow(path.clone().into());
        for password in [None, Some("")] {
            assert_eq!(
                fails(req(&mine.fingerprint, password, Some(&path))).await,
                ErrorKind::Invalid
            );
        }
        assert_eq!(
            fails(req(&ann.fingerprint(), Some(PASSWORD), Some(&path))).await,
            ErrorKind::Invalid
        );
        assert_eq!(
            fails(req("00", Some(PASSWORD), Some(&path))).await,
            ErrorKind::NotFound
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        // A file that is there already keeps its content if the new one cannot be written.
        let path = dir.path().join("folder");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("in it"), "x").unwrap();
        assert!(write_file(&b, &mine, true, &path).await.is_err());
        assert!(
            write_file(&b, &mine, true, &dir.path().join("no such folder/key.asc"))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    });
}

#[test]
fn certificates_go_out_in_the_form_the_file_name_promises() {
    run(async {
        let Some(pki) = Pki::new() else { return };
        let b = bench().await;
        *b.session.keys.authority.lock().unwrap() = vec![pki.der("root")];
        pki.issue(&Request {
            name: "me",
            email: Some(ME),
            key: "P-256",
            ..Default::default()
        });
        let done = read_file(&b, &pki.dir.path().join("me.p12"), Some(PASSWORD))
            .await
            .unwrap();
        let mine = done.keys.iter().find(|k| k.private).unwrap();
        assert_eq!(
            (mine.issuer_trusted, mine.trust),
            (Some(true), KeyTrust::Verified)
        );
        for (name, command) in [
            ("a.pem", "x509 -in a.pem -noout -fingerprint -sha256"),
            (
                "b.cer",
                "x509 -in b.cer -inform DER -noout -fingerprint -sha256",
            ),
        ] {
            write_file(&b, mine, false, &pki.dir.path().join(name))
                .await
                .unwrap();
            let said = lossy(&pki.run(command, b"")).replace(':', "");
            assert!(
                said.trim()
                    .to_uppercase()
                    .ends_with(&mine.fingerprint.to_uppercase()),
                "{said} {}",
                mine.fingerprint
            );
        }
        let backup = pki.dir.path().join("backup.p12");
        write_file(&b, mine, true, &backup).await.unwrap();
        assert!(is_private(&backup));
        let other = bench().await;
        let done = read_file(&other, &backup, Some(PASSWORD)).await.unwrap();
        assert!(
            done.keys
                .iter()
                .any(|k| k.private && k.fingerprint == mine.fingerprint)
        );
    });
}
