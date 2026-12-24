use super::*;
use crate::testing::{Scripted, connector, password};
use bytes::Bytes;
use pr_types::{
    ContentRequest, ContentSink, ErrorKind, Flags, PartRole, RemoteContent, RemotePart,
    TransferEncoding,
};
use std::sync::Mutex;

#[derive(Default)]
struct Sink(Mutex<Vec<(u64, String)>>);

#[async_trait::async_trait]
impl ContentSink for Sink {
    async fn content(&self, token: u64, result: Result<RemoteContent>) -> Result<()> {
        let show = |b: &Bytes| String::from_utf8_lossy(b).into_owned();
        let text = match result {
            Ok(RemoteContent::Raw(b)) => format!("raw {}", show(&b)),
            Ok(RemoteContent::Encoded(parts)) => {
                let one = |p: &pr_types::EncodedPart| {
                    format!(
                        "{}={}{}",
                        p.part.id,
                        show(&p.data),
                        if p.truncated { "…" } else { "" }
                    )
                };
                parts.iter().map(one).collect::<Vec<_>>().join("|")
            }
            Ok(other) => format!("{other:?}"),
            Err(e) => format!("{:?}", e.kind),
        };
        self.0.lock().unwrap().push((token, text));
        Ok(())
    }
}

fn part(id: &str, mime: &str) -> RemotePart {
    RemotePart {
        id: id.into(),
        mime: mime.into(),
        charset: None,
        encoding: TransferEncoding::QuotedPrintable,
        name: None,
        size: 10,
        content_id: None,
        role: if mime.starts_with("text/") {
            PartRole::Body
        } else {
            PartRole::Attachment
        },
        in_text: mime == "text/plain",
        in_html: mime == "text/html",
    }
}

fn at(mailbox: &str, uid: u32) -> RemoteRef {
    RemoteRef::Uid {
        mailbox: mailbox.into(),
        uidvalidity: 7,
        uid,
    }
}

fn request(uid: u32, parts: &[&str]) -> ContentRequest {
    let parts = parts.iter().map(|p| part(p, "text/plain")).collect();
    ContentRequest {
        token: u64::from(uid),
        r#ref: at("INBOX", uid),
        parts,
        want_raw: false,
        max_part_bytes: 9,
    }
}

/// What comes out for each request, in the order of the tokens.
async fn texts(script: &str, requests: &[ContentRequest]) -> Vec<String> {
    let server = Scripted::new(&[&format!(
        "S: * PREAUTH [CAPABILITY IMAP4rev1] ready\n{script}"
    )]);
    let mut s = connector(server.port, password("secret"))
        .open()
        .await
        .unwrap();
    let sink = Sink::default();
    let mut texts = Texts::new(requests, &sink).await.unwrap();
    let done = texts.fetch(&mut s).await;
    let clean = s.is_clean();
    drop(s);
    server.finish();
    done.unwrap();
    assert!(texts.is_done() && clean);
    let mut got = sink.0.into_inner().unwrap();
    got.sort();
    let tokens: Vec<u64> = got.iter().map(|(t, _)| *t).collect();
    let mut wanted: Vec<u64> = requests.iter().map(|r| r.token).collect();
    wanted.sort_unstable();
    assert_eq!(tokens, wanted, "each request is answered once");
    got.into_iter().map(|(_, text)| text).collect()
}

const OPEN: &str = "C: %a EXAMINE \"INBOX\"\n";
const OPENED: &str = "S: * FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)
S: * OK [PERMANENTFLAGS ()] Read-only mailbox.
S: * OK [UIDVALIDITY 7] valid
S: %a OK [READ-ONLY]
";

/// A literal in a line that begins with `S|`.
fn literal(text: &str) -> String {
    format!(
        "{{{}}}\\r\\n{}",
        text.len(),
        text.replace('\r', "\\r").replace('\n', "\\n")
    )
}

/// Same sections together, too much is cut, quoted strings are fine, and some news in between.
#[tokio::test]
async fn many_messages_in_one_command() {
    let script = format!(
        "{OPEN}C: %b UID FETCH 1:3 (UID BODY.PEEK[1]<0.10>)
         C: %c UID FETCH 4 (UID BODY.PEEK[1]<0.10> BODY.PEEK[2.1]<0.10>)
         {OPENED}S| * 3 FETCH (UID 3 BODY[1]<0> {})\\r\\n
         S: * 1 FETCH (BODY[1]<0> \"one\" UID 1)
         S: * 2 FETCH (FLAGS (\\Seen) UID 2)
         S: * 7 EXISTS
         S: %b OK
         S: * 4 FETCH (UID 4 BODY[1]<0> \"a\")
         S| * 4 FETCH (UID 4 BODY[2.1]<0> {})\\r\\n
         S: %c OK",
        literal("longer=20than"),
        literal("")
    );
    let requests = [
        request(3, &["1"]),
        request(1, &["1"]),
        request(2, &["1"]),
        request(4, &["1", "2.1"]),
    ];
    assert_eq!(
        texts(&script, &requests).await,
        ["1=one", "NotFound", "1=longer=20…", "1=a|2.1="]
    );
}

/// Nothing to read, and what cannot be asked for.
#[tokio::test]
async fn answers_without_the_server() {
    let image = ContentRequest {
        parts: vec![part("1", "image/png")],
        ..request(1, &[])
    };
    let strange = request(2, &["1 BODY[]"]);
    let elsewhere = ContentRequest {
        r#ref: RemoteRef::Id("x".into()),
        ..request(3, &["1"])
    };
    let sink = Sink::default();
    let all = [image, strange, elsewhere];
    let texts = Texts::new(&all, &sink).await.unwrap();
    assert!(texts.is_done());
    let got = sink.0.into_inner().unwrap();
    assert_eq!(
        got.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(),
        ["", "Invalid", "Invalid"]
    );
}

/// The server refuses three messages because of one of them.
#[tokio::test]
async fn one_bad_message_does_not_spoil_the_others() {
    let script = format!(
        "{OPEN}C: %b UID FETCH 1:3 (UID BODY.PEEK[1]<0.10>)
         {OPENED}S: * 1 FETCH (UID 1 BODY[1]<0> \"one\")
         S: %b NO [SERVERBUG] Internal error
         C: %a UID FETCH 2 (UID BODY.PEEK[1]<0.10>)
         C: %b UID FETCH 3 (UID BODY.PEEK[1]<0.10>)
         S: %a NO [SERVERBUG] Internal error
         S: * 3 FETCH (UID 3 BODY[1]<0> \"three\")
         S: %b OK
         C: %a UID FETCH 2 (UID BODY.PEEK[])
         S| * 2 FETCH (UID 2 BODY[] {})\\r\\n
         S: %a OK",
        literal("two\r\n")
    );
    let got = texts(
        &script,
        &[request(1, &["1"]), request(2, &["1"]), request(3, &["1"])],
    )
    .await;
    assert_eq!(got, ["1=one", "raw two\r\n", "1=three"]);
}

/// The structure is unknown, or the message is signed: all of it. One is gone, one is not sent.
#[tokio::test]
async fn whole_messages() {
    let script = format!(
        "{OPEN}C: %b UID FETCH 1 (UID BODY.PEEK[])
         C: %c UID FETCH 2 (UID BODY.PEEK[])
         C: %d UID FETCH 3 (UID BODY.PEEK[])
         C: %e UID FETCH 4 (UID BODY.PEEK[])
         {OPENED}S| * 1 FETCH (UID 1 BODY[] {})\\r\\n
         S: %b OK
         S: %c OK
         S: * 3 FETCH (BODY[] \"short\" UID 3)
         S: %d OK
         S: %e NO [EXPUNGEISSUED] gone",
        literal("a\r\nb")
    );
    let signed = |uid| ContentRequest {
        want_raw: true,
        ..request(uid, &["1"])
    };
    let got = texts(&script, &[signed(1), request(2, &[]), signed(3), signed(4)]).await;
    assert_eq!(got, ["raw a\r\nb", "NotFound", "raw short", "NotFound"]);
}

/// Nothing may be taken from a mailbox that is not the one that was meant.
#[tokio::test]
async fn another_uidvalidity() {
    let script = "C: %a EXAMINE \"INBOX\"
         C: %b UID FETCH 1 (UID BODY.PEEK[1]<0.10>)
         S: * OK [UIDVALIDITY 8] valid
         S: %a OK [READ-ONLY]
         S: * 1 FETCH (UID 1 BODY[1]<0> \"wrong\")
         S: %b OK
         C: %a EXAMINE \"Gone\"
         C: %b UID FETCH 2 (UID BODY.PEEK[1]<0.10>)
         S: %a NO [NONEXISTENT] no such mailbox
         S: %b BAD nothing is open";
    let gone = ContentRequest {
        r#ref: at("Gone", 2),
        ..request(2, &["1"])
    };
    assert_eq!(
        texts(
            script,
            &[
                request(1, &["1"]),
                gone,
                ContentRequest {
                    want_raw: true,
                    ..request(3, &["1"])
                }
            ]
        )
        .await,
        ["StateExpired", "NotFound", "StateExpired"]
    );
}

/// The mailbox is open since a time when two of the messages were not there yet.
#[tokio::test]
async fn new_messages_in_an_open_mailbox() {
    let script = format!(
        "{OPEN}{OPENED}C: %a UID FETCH 1:3 (UID BODY.PEEK[1]<0.10>)
         S: * 1 FETCH (UID 1 BODY[1]<0> \"one\")
         S: %a OK
         C: %a NOOP
         S: * 2 EXISTS
         S: %a OK
         C: %a UID FETCH 2:3 (UID BODY.PEEK[1]<0.10>)
         S: * 2 FETCH (UID 2 BODY[1]<0> \"two\")
         S: %a OK"
    );
    let server = Scripted::new(&[&format!(
        "S: * PREAUTH [CAPABILITY IMAP4rev1] ready\n{script}"
    )]);
    let mut s = connector(server.port, password("secret"))
        .open()
        .await
        .unwrap();
    s.ask(Command::open("INBOX", true, false, ""), LONG)
        .await
        .unwrap()
        .unwrap();
    let sink = Sink::default();
    let requests = [request(1, &["1"]), request(2, &["1"]), request(3, &["1"])];
    let done = Texts::new(&requests, &sink)
        .await
        .unwrap()
        .fetch(&mut s)
        .await;
    drop(s);
    server.finish();
    done.unwrap();
    let got: Vec<String> = sink
        .0
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|(_, s)| s)
        .collect();
    assert_eq!(got, ["1=one", "1=two", "NotFound"]);
}

async fn stream(script: &str, which: Option<RemotePart>) -> (Result<u64>, Vec<u8>) {
    let server = Scripted::new(&[&format!(
        "S: * PREAUTH [CAPABILITY IMAP4rev1] ready\n{script}"
    )]);
    let mut s = connector(server.port, password("secret"))
        .open()
        .await
        .unwrap();
    let mut out = Vec::new();
    let done = match which {
        Some(p) => super::part(&mut s, &at("INBOX", 5), &p, &mut out).await,
        None => raw(&mut s, &at("INBOX", 5), &mut out).await,
    };
    drop(s);
    server.finish();
    (done, out)
}

#[tokio::test]
async fn a_part_is_decoded_on_its_way() {
    let script = format!(
        "{OPEN}C: %b UID FETCH 5 (UID BODY.PEEK[2])
         {OPENED}S| * 5 FETCH (UID 5 BODY[2] {})\\r\\n
         S: %b OK",
        literal("a=20b=\r\nc=C3")
    );
    let (n, out) = stream(&script, Some(part("2", "image/png"))).await;
    assert_eq!((n.unwrap(), out.as_slice()), (5, &b"a bc\xc3"[..]));
}

/// Without parts there is no section 1 for some servers.
#[tokio::test]
async fn the_text_of_a_simple_message() {
    let script = format!(
        "{OPEN}C: %b UID FETCH 5 (UID BODY.PEEK[1])
         {OPENED}S: * 5 FETCH (UID 5 BODY[1] NIL)
         S: %b OK
         C: %b UID FETCH 5 (UID BODY.PEEK[TEXT])
         S: * 5 FETCH (UID 5 BODY[TEXT] \"hi\")
         S: %b OK"
    );
    let (n, out) = stream(&script, Some(part("1", "text/plain"))).await;
    assert_eq!((n.unwrap(), out.as_slice()), (2, &b"hi"[..]));
}

#[tokio::test]
async fn what_can_go_wrong_with_a_whole_message() {
    let ask = format!("{OPEN}C: %b UID FETCH 5 (UID BODY.PEEK[])\n");
    for (answer, kind) in [
        (format!("{OPENED}S: %b OK"), ErrorKind::NotFound),
        (
            format!("{OPENED}S: * 5 FETCH (UID 5 BODY[] NIL)\nS: %b OK"),
            ErrorKind::Protocol,
        ),
        (
            format!("{OPENED}S: %b NO [UNAVAILABLE] later"),
            ErrorKind::RateLimited,
        ),
        (
            "S: * OK [UIDVALIDITY 9] v\nS: %a OK\nS: * 5 FETCH (UID 5 BODY[] \"wrong\")\nS: %b OK"
                .into(),
            ErrorKind::StateExpired,
        ),
        (
            "S: %a NO [NONEXISTENT] gone\nS: %b BAD what?".into(),
            ErrorKind::NotFound,
        ),
    ] {
        let (done, out) = stream(&format!("{ask}{answer}"), None).await;
        assert_eq!((done.unwrap_err().kind, out.len()), (kind, 0), "{answer}");
    }
}

#[tokio::test]
async fn messages_for_the_list() {
    let server = Scripted::new(&["S: * PREAUTH [CAPABILITY IMAP4rev1 PREVIEW] ready
         C: %a EXAMINE \"Work\"
         C: %b UID FETCH 2,9 (UID FLAGS INTERNALDATE RFC822.SIZE PREVIEW BODY.PEEK[*
         S: * OK [UIDVALIDITY 7] valid
         S: %a OK [READ-ONLY]
         S: %b BAD what is a PREVIEW?
         C: %b UID FETCH 2,9 (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[*
         S: * 1 FETCH (UID 2 FLAGS () RFC822.SIZE 5)
         S: %b OK
         C: %a EXAMINE \"INBOX\"
         C: %b UID FETCH 1 *
         S: * OK [UIDVALIDITY 7] valid
         S: %a OK [READ-ONLY]
         S: * 1 FETCH (UID 1 FLAGS (\\Seen) RFC822.SIZE 6)
         S: %b OK"]);
    let mut s = connector(server.port, password("secret"))
        .open()
        .await
        .unwrap();
    let refs = [at("Work", 9), at("Work", 2), at("INBOX", 1)];
    let got = messages(&mut s, &Facts::default(), &refs).await;
    drop(s);
    server.finish();
    let got = got.unwrap();
    assert_eq!(
        got.iter()
            .map(|m| (m.r#ref.clone(), m.size))
            .collect::<Vec<_>>(),
        [(at("Work", 2), 5), (at("INBOX", 1), 6)]
    );
}

/// What a mailbox that is open already says at the end of the command is newer than the answer itself.
#[tokio::test]
async fn flags_that_have_changed_since_the_mailbox_was_opened() {
    let script = format!(
        "{OPEN}{OPENED}C: %a UID FETCH 1:5 (UID FLAGS *
         S: * 1 FETCH (UID 1 FLAGS (\\Seen) RFC822.SIZE 5)
         S: * 2 FETCH (UID 2 FLAGS () RFC822.SIZE 5)
         S: * 3 FETCH (UID 3 FLAGS () RFC822.SIZE 5)
         S: * 4 FETCH (UID 4 FLAGS () RFC822.SIZE 5)
         S: * 5 FETCH (UID 5 FLAGS (\\Seen) RFC822.SIZE 5)
         S: * 2 FETCH (FLAGS (\\Seen \\Flagged $label1))
         S: * 3 FETCH (UID 3 FLAGS (\\Deleted))
         S: * 9 FETCH (UID 9 FLAGS (\\Seen))
         S: * 1 FETCH (MODSEQ (12))
         S: * 1 EXPUNGE
         S: * 3 FETCH (FLAGS (\\Flagged))
         S: * 4 FETCH (UID 5 FLAGS ())
         S: %a OK
         C: %a NOOP
         S: %a OK
         C: %a UID FETCH 3 (UID FLAGS *
         S: %a OK"
    );
    let server = Scripted::new(&[&format!(
        "S: * PREAUTH [CAPABILITY IMAP4rev1] ready\n{script}"
    )]);
    let mut s = connector(server.port, password("secret"))
        .open()
        .await
        .unwrap();
    s.ask(Command::open("INBOX", true, false, ""), LONG)
        .await
        .unwrap()
        .unwrap();
    let refs: Vec<_> = (1..=5).map(|uid| at("INBOX", uid)).collect();
    let got = messages(&mut s, &Facts::default(), &refs).await;
    drop(s);
    server.finish();
    let shown: Vec<_> = got
        .unwrap()
        .iter()
        .map(|m| (uid_of(&m.r#ref).unwrap(), m.flags.set, m.mailboxes.len()))
        .collect();
    let (read, both) = (Flags::SEEN, Flags::SEEN | Flags::FLAGGED);
    // The one that was removed has moved the numbers, so what is said about the third says nothing.
    let none = Flags::empty();
    assert_eq!(
        shown,
        [(1, read, 1), (2, both, 2), (4, none, 1), (5, none, 1)]
    );
}
