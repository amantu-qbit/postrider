//! A user who has everything, with friends who have GnuPG, OpenSSL and Python.

use super::{CARL, DORA, SUBJECT};
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use crate::writing::testing::keys::{
    ANN, BOB, Gpg, ME, Pki, certificates, friend, have, lossy, own_key, run,
};
use crate::writing::testing::{
    PNG, attach, identity, person, raw, raw_part, received, reply_all, save, start, stored,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use pr_types::api::{CryptoScheme, Draft};
use serde_json::Value;
use std::process::Command;

pub struct World {
    pub b: Bench,
    gpg: Gpg,
    pki: Pki,
    /// Everything there is to be had: an answer to all, with pictures, files and a quote.
    pub draft: Draft,
}

pub const PICTURE: &str = "data:image/gif;base64,R0lGODlhAQABAAAAACw=";

/// `None` if GnuPG, OpenSSL or Python are missing.
pub async fn world() -> Option<World> {
    let (gpg, pki) = (Gpg::new()?, Pki::new()?);
    if !have("python3") {
        return None;
    }
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    gpg.import(own_key(&b).await.as_bytes());
    for email in [ANN, BOB, CARL, DORA] {
        friend(&b, &gpg, email).await;
    }
    certificates(&b, &pki, &[ME, ANN, BOB, CARL, DORA]).await;
    let mut me = identity(&b).await;
    me.name = "Jürgen Müller".into();
    me.reply_to = Some("office@example.com".into());
    me.signature_html = format!("<div>Jürgen<img src=\"{PICTURE}\"></div>");
    b.session.store.save_identity(me).await.unwrap();

    let letter = raw(
        "From: Ann <ann@example.org>
To: me@example.com, Carl <carl@example.com>
Cc: Bob <bob@example.net>
Subject: Raum
Message-ID: <raum@example.org>
References: <first@example.org>
Date: Tue, 1 Dec 2026 10:00:00 +0000
MIME-Version: 1.0
Content-Type: multipart/related; boundary=r",
        &format!(
            "--r\nContent-Type: text/html; charset=utf-8\n\n<p>Im Hinterzimmer<img src=\"cid:plan@x\"></p>\n--r\n{}\n--r--\n",
            raw_part("image/png", "Content-ID: <plan@x>", PNG)
        ),
    );
    let id = received(&mut b, letter, "Raum").await;
    let mut draft = start(&b, reply_all(id)).await.unwrap();
    draft.cc = vec![person("Bob", BOB)];
    draft.to = vec![person("Ann", ANN)];
    // One of them is in the message that is answered. Nobody may learn that he gets this one, too.
    draft.bcc = vec![person("Carl", CARL), person("", DORA)];
    draft.subject = SUBJECT.into();
    draft.html = format!(
        "<div>Der Mietvertrag endet.</div><div><img src=\"cid:logo@draft\"></div>{}",
        draft.html
    );
    (draft.high_priority, draft.request_receipt) = (true, true);
    attach(
        &b,
        &mut draft,
        "logo.png",
        "image/png",
        Some("logo@draft"),
        PNG,
    )
    .await;
    for (name, mime, data) in [
        (
            "Übersicht 2026.pdf",
            "application/pdf",
            &b"%PDF-1.7 Schl\xc3\xbcsselbund \0\x01\xff"[..],
        ),
        (
            "notes.txt",
            "text/plain",
            "Schlüsselbund\r\nohne Ende\r\n".as_bytes(),
        ),
        (
            "letter.eml",
            "message/rfc822",
            b"From: a@b.c\r\nSubject: Attached\r\n\r\nHello\r\n",
        ),
    ] {
        attach(&b, &mut draft, name, mime, None, data).await;
    }
    save(&b, &mut draft).await;
    let draft = stored(&b, draft.id).await;
    Some(World { b, gpg, pki, draft })
}

/// What Python makes of it.
pub fn read(raw: &[u8]) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("message.eml");
    std::fs::write(&path, raw).unwrap();
    let mut python = Command::new("python3");
    python
        .args(["-I", "-c", include_str!("peer.py")])
        .arg(&path)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1");
    let out = run(&mut python, b"");
    assert!(
        out.status.success(),
        "{}\n{}",
        lossy(&out.stderr),
        lossy(raw)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

pub fn text_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().replace("\r\n", "\n")
}

pub fn data(part: &Value) -> Vec<u8> {
    STANDARD.decode(part["data"].as_str().unwrap()).unwrap()
}

impl World {
    /// Open a copy as somebody who got it. Returns what was inside, and checks who has signed it.
    pub fn open(&self, raw: &[u8], draft: &Draft, reader: &str) -> Vec<u8> {
        let mine = self.fingerprint(ME);
        let name = reader.split('@').next().unwrap();
        match (draft.scheme, draft.encrypt, draft.sign) {
            (_, false, false) => raw.to_vec(),
            (CryptoScheme::OpenPgp, true, signed) => {
                let out = self.gpg.run_full(&["--decrypt"], raw);
                let said = lossy(&out.stderr);
                assert_eq!(said.contains(&format!("VALIDSIG {mine}")), signed, "{said}");
                out.stdout
            }
            (CryptoScheme::OpenPgp, false, true) => {
                let parsed = pr_mime::parse_message(raw);
                let Some(pr_mime::Protection::Signed {
                    signed, signature, ..
                }) = parsed.protection
                else {
                    panic!("it is not signed")
                };
                let content = pr_mime::part_raw(raw, &signed).unwrap();
                let home = &self.gpg.home;
                let content_file = home.write("content", content);
                let signature =
                    home.write("signature", pr_mime::part_bytes(raw, &signature).unwrap());
                let files = [signature.to_str().unwrap(), content_file.to_str().unwrap()];
                let out = self.gpg.run_full(&["--verify", files[0], files[1]], b"");
                assert!(lossy(&out.stderr).contains(&format!("VALIDSIG {mine}")));
                content.to_vec()
            }
            (CryptoScheme::Smime, encrypt, sign) => {
                let dir = &self.pki.dir;
                dir.write("message", raw);
                let mut next = "message";
                if encrypt {
                    let command = format!(
                        "cms -decrypt -in message -inkey {name}.key -recip {name}.pem -out inside"
                    );
                    self.pki.run(&command, b"");
                    next = "inside";
                }
                if sign {
                    // With these two it changes no line end.
                    let command = format!(
                        "cms -verify -binary -crlfeol -in {next} -CAfile root.pem -purpose smimesign -out content"
                    );
                    self.pki.run(&command, b"");
                    next = "content";
                }
                dir.read(next)
            }
        }
    }

    fn fingerprint(&self, email: &str) -> String {
        let listing = lossy(&self.gpg.run(&["--with-colons", "--list-keys", email], b""));
        let line = listing.lines().find(|l| l.starts_with("fpr:")).unwrap();
        line.split(':').nth(9).unwrap().to_owned()
    }
}
