//! What people see and save is what was sent, whichever server describes the message to us. Each of them
//! says in its own way what a message consists of, and whoever misunderstands one shows the wrong letters
//! or saves broken files.

use crate::desk::*;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use pr_testbed::generate::{self, Foreign, Kind, Mailbox, Options};
use pr_testbed::{Server, Testbed, User};
use pr_types::api::{Mailbox as Folder, *};
use pr_types::*;
use std::collections::{BTreeSet, HashMap};

type Way = fn(&Testbed, &User) -> AccountConfig;

#[tokio::test(flavor = "multi_thread")]
async fn over_imap_with_every_extension() {
    read_everything(Server::Full, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn over_imap_without_extensions() {
    read_everything(Server::Minimal, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn over_imap_on_another_server() {
    read_everything(Server::Stalwart, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn over_jmap() {
    read_everything(Server::Stalwart, jmap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn over_pop3() {
    read_everything(Server::Full, pop3).await;
}

/// Letters of the alphabet that only one of the usual character sets has in this place.
const TEXT: &str = "Gr\u{fc}\u{df}e aus K\u{f6}ln, 5 \u{20ac}";

/// Bytes that no text has.
fn noise(len: usize, seed: u32) -> Vec<u8> {
    let mut n = seed;
    let mut next = || {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (n >> 16) as u8
    };
    (0..len).map(|_| next()).collect()
}

fn png(len: usize) -> Vec<u8> {
    [&b"\x89PNG\r\n\x1a\n"[..], &noise(len, 3)].concat()
}

/// What is in the files, by name.
fn files() -> HashMap<&'static str, Vec<u8>> {
    let table = b"a;b\r\n\xfc;\xdf\r\n".to_vec();
    HashMap::from([
        (
            "Bericht M\u{e4}rz.pdf",
            [&b"%PDF-1.7\n"[..], &noise(300_000, 1)].concat(),
        ),
        ("table.csv", table),
        ("empty.bin", Vec::new()),
        ("scan.pdf", [&b"%PDF-1.4\n"[..], &noise(5_000, 2)].concat()),
        ("signed.bin", noise(70_000, 4)),
        ("inside.bin", noise(1_000, 5)),
        ("logo.png", png(2_000)),
    ])
}

fn in_base64(content: &[u8]) -> String {
    let text = BASE64_STANDARD.encode(content);
    let lines: Vec<&str> = text
        .as_bytes()
        .chunks(76)
        .map(|l| std::str::from_utf8(l).unwrap())
        .collect();
    lines.join("\n")
}

/// Messages of every shape, by subject.
fn shapes() -> Vec<(&'static str, String)> {
    let files = files();
    let file = |name: &str| in_base64(&files[name]);
    let forwarded = format!(
        "From: Eva <eva@example.net>\nSubject: Inside\nMIME-Version: 1.0\n\
         Content-Type: multipart/mixed; boundary=\"inner\"\n\n\
         --inner\nContent-Type: text/plain\n\nThe text inside\n\
         --inner\nContent-Type: application/octet-stream; name=\"inside.bin\"\n\
         Content-Transfer-Encoding: base64\n\n{}\n--inner--\n",
        file("inside.bin")
    );
    vec![
        (
            "Everything",
            format!(
                "Content-Type: multipart/mixed; boundary=\"mixed\"\n\n\
                 --mixed\nContent-Type: multipart/related; boundary=\"related\"\n\n\
                 --related\nContent-Type: multipart/alternative; boundary=\"either\"\n\n\
                 --either\nContent-Type: text/plain; charset=utf-8\n\
                 Content-Transfer-Encoding: quoted-printable\n\n\
                 Not shown\n\
                 --either\nContent-Type: text/html; charset=windows-1252\n\
                 Content-Transfer-Encoding: quoted-printable\n\n\
                 <p>Gr=FC=DFe aus K=F6ln, 5 =80 <img src=3D\"cid:logo@example.com\"></p>\n\
                 --either--\n\
                 --related\nContent-Type: image/png; name=\"logo.png\"\n\
                 Content-ID: <logo@example.com>\nContent-Disposition: inline; filename=\"logo.png\"\n\
                 Content-Transfer-Encoding: base64\n\n{}\n--related--\n\
                 --mixed\nContent-Type: application/pdf\n\
                 Content-Disposition: attachment; filename*=UTF-8''Bericht%20M%C3%A4rz.pdf\n\
                 Content-Transfer-Encoding: base64\n\n{}\n\
                 --mixed\nContent-Type: text/csv; charset=iso-8859-1; name=\"table.csv\"\n\
                 Content-Disposition: attachment; filename=\"table.csv\"\n\
                 Content-Transfer-Encoding: quoted-printable\n\n\
                 a;b=0D=0A=FC;=DF=0D=0A=\n\n\
                 --mixed\nContent-Type: application/octet-stream\n\
                 Content-Disposition: attachment; filename=\"empty.bin\"\n\
                 Content-Transfer-Encoding: base64\n\n\n\
                 --mixed\nContent-Type: message/rfc822\nContent-Disposition: attachment\n\n\
                 {forwarded}\n--mixed--\n",
                file("logo.png"),
                file("Bericht M\u{e4}rz.pdf"),
            ),
        ),
        (
            "Only a file",
            format!(
                "Content-Type: application/pdf; name=\"scan.pdf\"\n\
                 Content-Disposition: attachment; filename=\"scan.pdf\"\n\
                 Content-Transfer-Encoding: base64\n\n{}\n",
                file("scan.pdf")
            ),
        ),
        (
            "Signed",
            format!(
                "Content-Type: multipart/signed; boundary=\"outer\"; micalg=pgp-sha256;\n\
                 \tprotocol=\"application/pgp-signature\"\n\n\
                 --outer\nContent-Type: multipart/mixed; boundary=\"mixed\"\n\n\
                 --mixed\nContent-Type: text/plain; charset=iso-8859-15\n\
                 Content-Transfer-Encoding: base64\n\n{}\n\
                 --mixed\nContent-Type: application/octet-stream\n\
                 Content-Disposition: attachment; filename=\"signed.bin\"\n\
                 Content-Transfer-Encoding: base64\n\n{}\n--mixed--\n\
                 --outer\nContent-Type: application/pgp-signature; name=\"signature.asc\"\n\n\
                 -----BEGIN PGP SIGNATURE-----\n\nbm9uZQ==\n-----END PGP SIGNATURE-----\n\
                 --outer--\n",
                BASE64_STANDARD.encode(b"Gr\xfc\xdfe aus K\xf6ln, 5 \xa4"),
                file("signed.bin")
            ),
        ),
        // Whoever wrote this has not said where the parts begin.
        (
            "Without parts",
            format!("Content-Type: multipart/mixed; boundary=\"nowhere\"\n\n{TEXT}\n"),
        ),
    ]
}

fn write((subject, rest): &(&str, String)) -> Vec<u8> {
    let head = format!(
        "From: Max <max@example.com>\nTo: Anna <anna@example.org>\nSubject: {subject}\n\
         Date: Tue, 14 Nov 2023 22:13:20 +0000\nMessage-ID: <{}@example.com>\nMIME-Version: 1.0\n",
        subject.replace(' ', "-")
    );
    (head + rest).replace('\n', "\r\n").into_bytes()
}

struct Reader<'a> {
    d: &'a Desk,
    way: String,
    wrong: Vec<String>,
}

async fn read_everything(server: Server, config: Way) {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(server, "engine-reads");
    let foreign = generate::foreign();
    let own: Vec<Vec<u8>> = shapes().iter().map(write).collect();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    // Many of the usual kind, and a few that no standard allows.
    let mailbox = Mailbox::new(Options {
        max_attachment: 200_000,
        ..Options::new(21, now, 200).owner("anna@example.org")
    });
    let on_server: Vec<Vec<u8>> = tokio::task::block_in_place(|| {
        tb.fill(&user, &mailbox);
        let mut imap = tb.imap(&user);
        let mine = foreign.iter().map(|f| &f.raw).chain(&own);
        let mine: Vec<(&[u8], &[&str], i64)> = mine
            .zip(now - 10_000..)
            .map(|(raw, at)| (raw.as_slice(), &[][..], at))
            .collect();
        for some in mine.chunks(20) {
            imap.append_all("INBOX", some);
        }
        // A server may have its own opinion about the ends of lines.
        let folders = imap.folders();
        let mut all = Vec::new();
        for folder in folders.iter().filter(|f| !f.has_attribute("\\Noselect")) {
            for uid in imap.uids(&folder.name) {
                all.push(imap.raw(&folder.name, uid));
            }
        }
        all
    });

    let d = Desk::new(&tb).await;
    let config = config(&tb, &user);
    let way = format!("{server:?} {}", kind_of(&config));
    let id = d.add(&user, config).await.unwrap().id;
    d.until_idle(id).await;
    let mut reader = Reader {
        d: &d,
        way,
        wrong: Vec::new(),
    };
    let mut threads = BTreeSet::new();
    for folder in d
        .state()
        .await
        .mailboxes
        .iter()
        .filter(|m| m.account_id == id)
    {
        threads.extend(reader.threads_in(folder).await);
    }
    let mut seen = 0;
    for thread_id in threads {
        let detail = d.engine.threads_get(ThreadRef { thread_id }).await.unwrap();
        for m in detail.messages {
            seen += usize::from(reader.read(&m, &on_server, &foreign).await);
        }
    }
    assert!(
        reader.wrong.is_empty(),
        "{}:\n{}",
        reader.way,
        reader.wrong.join("\n")
    );
    assert_eq!(seen, foreign.len() + own.len(), "{}", reader.way);
    d.engine.stop().await;
}

fn kind_of(config: &AccountConfig) -> &'static str {
    match config.incoming {
        Incoming::Imap { .. } => "IMAP",
        Incoming::Pop3 { .. } => "POP3",
        Incoming::Jmap { .. } => "JMAP",
        _ => "?",
    }
}

fn plain(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Reader<'_> {
    async fn threads_in(&self, folder: &Folder) -> Vec<ThreadId> {
        let mut all = Vec::new();
        loop {
            let req = ListReq {
                view: View::Mailbox {
                    mailbox_id: folder.id,
                },
                offset: all.len() as u32,
                limit: 100,
                preview: false,
            };
            let page = self.d.engine.threads_list(req).await.unwrap();
            if page.items.is_empty() {
                return all;
            }
            all.extend(page.items.iter().map(|t| t.id));
        }
    }

    fn check(&mut self, is_right: bool, what: impl FnOnce() -> String) {
        if !is_right {
            self.wrong.push(what());
        }
    }

    /// Whether it is one of those whose content is known.
    async fn read(&mut self, m: &Message, on_server: &[Vec<u8>], foreign: &[Foreign]) -> bool {
        let d = self.d;
        let engine = &d.engine;
        let name = format!("{:?} from {}", m.subject, m.from.email);
        let body = engine
            .messages_body(BodyReq {
                message_id: m.id,
                load_images: false,
            })
            .await;
        let body = match body {
            Ok(body) => body,
            Err(e) => {
                self.wrong.push(format!("{name}: {e:?}"));
                return false;
            }
        };
        let saved = engine
            .messages_export(ExportReq {
                message_id: m.id,
                path: None,
            })
            .await
            .unwrap();
        let raw = std::fs::read(&saved.paths[0]).unwrap();
        std::fs::remove_file(&saved.paths[0]).unwrap();
        self.check(on_server.contains(&raw), || {
            format!("{name}: exported something else")
        });
        let source = engine
            .messages_source(MessageRef { message_id: m.id })
            .await
            .unwrap();
        // Up to the first byte that is not text.
        let start = String::from_utf8_lossy(&raw[..raw.len().min(500)]).replace("\r\n", "\n");
        let start = start.split(['\u{fffd}', '\r']).next().unwrap();
        self.check(start.len() > 20 && source.source.starts_with(start), || {
            format!("{name}: shows another source")
        });
        self.files_of(m, &body, &raw, &name).await;

        let shown = plain(&pr_mime::html_to_text(&body.html));
        let own = shapes()
            .into_iter()
            .find(|(subject, _)| m.subject == *subject);
        if own.is_some() {
            if m.subject != "Only a file" {
                self.check(shown.starts_with(TEXT), || format!("{name}: {shown}"));
            }
            return true;
        }
        let Some(f) = foreign.iter().find(|f| f.raw == raw) else {
            return false;
        };
        let who = (m.from.name.as_deref(), &m.subject);
        self.check(who == (Some(&f.name), &f.subject), || {
            format!("{} {who:?}", f.charset)
        });
        self.check(shown == plain(&f.text), || {
            format!("{} {name}: {shown}", f.charset)
        });
        true
    }

    /// Everything that can be saved, and the pictures in the text.
    async fn files_of(&mut self, m: &Message, body: &MessageBody, raw: &[u8], name: &str) {
        let d = self.d;
        let engine = &d.engine;
        let inside: Vec<(String, Vec<u8>)> = pr_mime::parse_message(raw)
            .parts
            .into_iter()
            .filter_map(|p| Some((p.mime, pr_mime::part_bytes(raw, &p.id)?)))
            .collect();
        for a in &body.attachments {
            let req = SaveAttachmentsReq {
                message_id: m.id,
                parts: vec![a.part.clone()],
                path: None,
            };
            let paths = match engine.attachments_save(req).await {
                Ok(saved) => saved.paths,
                Err(e) => {
                    self.wrong
                        .push(format!("{name}: {} {}: {e:?}", a.part, a.mime));
                    continue;
                }
            };
            let content = std::fs::read(&paths[0]).unwrap();
            std::fs::remove_file(&paths[0]).unwrap();
            self.check(
                inside
                    .iter()
                    .any(|(mime, c)| *mime == a.mime && *c == content),
                || {
                    format!(
                        "{name}: {} {} is another file, {} bytes",
                        a.part,
                        a.mime,
                        content.len()
                    )
                },
            );
            let known = files();
            if let Some(expected) = known.get(a.name.as_str()) {
                self.check(content == *expected, || {
                    format!("{name}: {} is broken", a.name)
                });
            }
        }
        let expected: &[&str] = match m.subject.as_str() {
            "Everything" => &["Bericht M\u{e4}rz.pdf", "table.csv", "empty.bin", ".eml"],
            "Only a file" => &["scan.pdf"],
            "Signed" => &["signed.bin"],
            _ => return,
        };
        let names: Vec<&str> = body.attachments.iter().map(|a| a.name.as_str()).collect();
        // Not every server tells the subject of a message inside.
        let is_right = names.len() == expected.len()
            && names.iter().zip(expected).all(|(n, e)| n.ends_with(e));
        self.check(is_right, || format!("{name}: {names:?}"));
        if m.subject == "Everything" {
            let picture = body.html.split("src=\"pr-resource://localhost").nth(1);
            let path = picture
                .and_then(|p| p.split('"').next())
                .unwrap_or_default();
            let picture = engine.resource(path).await;
            self.check(
                picture.status == 200 && picture.body == files()["logo.png"],
                || format!("{name}: no picture at {path:?}, {}", picture.status),
            );
            self.enclosed(m.id, body, name).await;
        }
    }

    /// The message that is attached to this one.
    async fn enclosed(&mut self, message_id: MessageId, body: &MessageBody, name: &str) {
        let engine = &self.d.engine;
        let Some(file) = body.attachments.iter().find(|a| a.name.ends_with(".eml")) else {
            return;
        };
        let opened = engine
            .attachments_open(OpenAttachmentReq {
                message_id,
                part: file.part.clone(),
                confirmed: false,
            })
            .await
            .unwrap();
        let Some(inner) = opened.message else {
            return self
                .wrong
                .push(format!("{name}: {} is not a message", file.name));
        };
        self.check(
            (inner.from[0].email.as_str(), inner.subject.as_str()) == ("eva@example.net", "Inside"),
            || format!("{name}: {inner:?}"),
        );
        let body = engine
            .messages_body(BodyReq {
                message_id: inner.id,
                load_images: false,
            })
            .await
            .unwrap();
        self.check(
            plain(&pr_mime::html_to_text(&body.html)) == "The text inside",
            || format!("{name}: {}", body.html),
        );
        let saved = engine
            .attachments_save(SaveAttachmentsReq {
                message_id: inner.id,
                parts: Vec::new(),
                path: None,
            })
            .await
            .unwrap();
        let content = std::fs::read(&saved.paths[0]).unwrap();
        std::fs::remove_file(&saved.paths[0]).unwrap();
        self.check(content == files()["inside.bin"], || {
            format!("{name}: the file inside is broken")
        });
    }
}

/// The generator makes what it says, or the tests above would show nothing.
#[test]
fn there_is_something_of_everything() {
    let kinds: BTreeSet<Kind> = Mailbox::new(Options::new(21, 1_700_000_000, 200))
        .messages()
        .map(|m| m.kind)
        .collect();
    assert!(kinds.len() > 6, "{kinds:?}");
}
