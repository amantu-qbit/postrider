//! People with keys. GnuPG and OpenSSL play those on the other side.

use super::{identity, raw, raw_part};
use crate::keys;
use crate::testing::{Bench, programs};
use pr_types::Secret;
use pr_types::api::{CryptoScheme, ExportKeyReq, GenerateKeyReq, ImportKeyReq};

pub use programs::pki::{Pki, Request};
pub use programs::{CURVE25519, Gpg, have, run, text as lossy};

use programs::pki::PASSWORD;

pub const ME: &str = "me@example.com";
pub const ANN: &str = "ann@example.org";
pub const BOB: &str = "bob@example.net";

/// Enter keys or certificates as if the user had pasted them.
pub async fn enter(b: &Bench, keys: &[u8]) {
    let req = ImportKeyReq {
        text: Some(Secret::from(lossy(keys))),
        path: None,
        password: None,
    };
    let done = keys::import(&b.session, req).await.unwrap();
    assert!(!done.keys.is_empty() && done.skipped == 0);
}

/// The user makes an OpenPGP key. Returns the public part of it.
pub async fn own_key(b: &Bench) -> String {
    let req = GenerateKeyReq {
        identity_id: identity(b).await.id,
        expires_days: None,
    };
    keys::generate(&b.session, req).await.unwrap();
    public_key(b).await
}

pub async fn public_key(b: &Bench) -> String {
    let req = ExportKeyReq {
        fingerprint: identity(b).await.pgp_key.unwrap(),
        private: false,
        password: None,
        path: None,
    };
    keys::export(&b.session, req).await.unwrap().data.unwrap()
}

/// The user takes their key along to another device.
pub async fn take_key(from: &Bench, to: &Bench) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("key.asc");
    from.session.paths.allow(file.clone());
    to.session.paths.allow(file.clone());
    let path = Some(file.to_str().unwrap().to_owned());
    let password = Some(Secret::from("correct horse".to_owned()));
    let req = ExportKeyReq {
        fingerprint: identity(from).await.pgp_key.unwrap(),
        private: true,
        password: password.clone(),
        path: path.clone(),
    };
    keys::export(&from.session, req).await.unwrap();
    let req = ImportKeyReq {
        text: None,
        path,
        password,
    };
    keys::import(&to.session, req).await.unwrap();
    assert_eq!(identity(to).await.pgp_key, identity(from).await.pgp_key);
}

/// Somebody with GnuPG, whose key the user has. Returns its fingerprint.
pub async fn friend(b: &Bench, gpg: &Gpg, email: &str) -> String {
    let fingerprint = gpg.generate(&format!("Somebody <{email}>"), CURVE25519);
    enter(b, &gpg.run(&["--armor", "--export", &fingerprint], b"")).await;
    fingerprint
}

/// Everybody here trusts the authority, and these people have a certificate from it, called as the part of
/// their address in front of the @. The first one is the user, and the others are known here.
pub async fn certificates(b: &Bench, pki: &Pki, people: &[&str]) {
    *b.session.keys.authority.lock().unwrap() = vec![pki.der("root")];
    for (n, email) in people.iter().enumerate() {
        let name = email.split('@').next().unwrap();
        pki.issue(&Request {
            name,
            email: Some(email),
            key: "P-256",
            ..Default::default()
        });
        if n > 0 {
            enter(b, &pki.dir.read(&format!("{name}.pem"))).await;
            continue;
        }
        let file = pki.dir.path().join(format!("{name}.p12"));
        b.session.paths.allow(file.clone());
        let req = ImportKeyReq {
            text: None,
            path: Some(file.to_str().unwrap().to_owned()),
            password: Some(Secret::from(PASSWORD.to_owned())),
        };
        keys::import(&b.session, req).await.unwrap();
        assert!(identity(b).await.smime_cert.is_some());
    }
}

/// A message that is encrypted to the key of the user. `inside` begins with a header of its own.
pub struct Sealed<'a> {
    pub outside: &'a str,
    pub inside: String,
}

impl Sealed<'_> {
    pub fn with_gpg(&self, gpg: &Gpg) -> String {
        let inside = self.inside.replace('\n', "\r\n");
        let args = ["--armor", "--encrypt", "--recipient", ME];
        let armored = lossy(&gpg.run(&args, inside.as_bytes()));
        let head = "MIME-Version: 1.0\nContent-Type: multipart/encrypted; \
                    protocol=\"application/pgp-encrypted\"; boundary=enc";
        let body = format!(
            "--enc\nContent-Type: application/pgp-encrypted\n\nVersion: 1\n\n--enc\n\
             Content-Type: application/octet-stream; name=\"encrypted.asc\"\n\n{armored}\n--enc--\n"
        );
        raw(&format!("{}\n{head}", self.outside.trim()), &body)
    }

    /// For the certificate that is called `me`.
    pub fn with_openssl(&self, pki: &Pki) -> String {
        let inside = self.inside.replace('\n', "\r\n");
        let der = pki.run(
            "cms -encrypt -binary -aes-256-cbc -outform DER me.pem",
            inside.as_bytes(),
        );
        let part = raw_part(
            "application/pkcs7-mime; smime-type=enveloped-data; name=\"smime.p7m\"",
            "Content-Disposition: attachment; filename=\"smime.p7m\"",
            &der,
        );
        let (head, body) = part.split_once("\n\n").unwrap();
        raw(
            &format!("{}\nMIME-Version: 1.0\n{head}", self.outside.trim()),
            body,
        )
    }

    pub fn with(&self, scheme: CryptoScheme, gpg: &Gpg, pki: &Pki) -> String {
        match scheme {
            CryptoScheme::OpenPgp => self.with_gpg(gpg),
            CryptoScheme::Smime => self.with_openssl(pki),
        }
    }
}
