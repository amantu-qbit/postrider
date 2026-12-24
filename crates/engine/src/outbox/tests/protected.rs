//! Messages that need everything at once: encryption, files, and recipients whom the others do not know of.

use super::*;
use crate::testing::server::Submitted;
use crate::{keys, reading};
use pr_types::api::{
    AttachReq, AttachSource, BodyReq, ComposeFrom, ComposeReq, ExportKeyReq, GenerateKeyReq,
    ImportKeyReq, MessageBody,
};

const SECRET: &str = "under the apple tree";

/// Somebody else, with a program and a key of their own.
struct Friend {
    b: Bench,
    server: FakeServer,
    account: AccountId,
    key: String,
}

/// Makes a key for an account. Returns what others get of it.
async fn key_for(s: &Arc<Session>, account: AccountId) -> String {
    let row = s.store.account(account).await.unwrap();
    let generate = GenerateKeyReq {
        identity_id: row.identities[0].id,
        expires_days: None,
    };
    let own = keys::generate(s, generate).await.unwrap();
    let export = ExportKeyReq {
        fingerprint: own.fingerprint,
        private: false,
        password: None,
        path: None,
    };
    keys::export(s, export).await.unwrap().data.unwrap()
}

impl Friend {
    async fn new(email: &str) -> Self {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let server = FakeServer::new(Style::Folders);
        let account = b.add_account(email, &server).await;
        let key = key_for(&b.session, account).await;
        Self {
            b,
            server,
            account,
            key,
        }
    }

    /// Gets a message as the server has it, and opens it.
    async fn reads(&self, message: &Submitted) -> MessageBody {
        let store = &self.b.session.store;
        let all = async || {
            let all = store.messages_after(Some(self.account), None, MessageId(0), 10);
            all.await.unwrap()
        };
        let before = all().await.len();
        self.server.deliver("INBOX", message.raw.clone());
        self.b
            .until("the message is here", || async {
                all().await.len() > before
            })
            .await;
        opened(&self.b.session, *all().await.last().unwrap()).await
    }
}

async fn know(b: &Bench, key: &str) {
    let import = ImportKeyReq {
        text: Some(key.into()),
        path: None,
        password: None,
    };
    let got = keys::import(&b.session, import).await.unwrap();
    assert_eq!(got.keys.len(), 1);
}

async fn opened(s: &Arc<Session>, message_id: MessageId) -> MessageBody {
    let open = BodyReq {
        message_id,
        load_images: false,
    };
    reading::body(s, open).await.unwrap()
}

async fn started(b: &Bench, from: ComposeFrom) -> Draft {
    let start = ComposeReq { from };
    writing::start(&b.session, start).await.unwrap()
}

/// The draft of a secret message with a file.
async fn secret(b: &Bench, to: &[&str], bcc: &[&str]) -> Draft {
    let from = ComposeFrom::Blank {
        account_id: Some(b.id),
    };
    let mut d = started(b, from).await;
    (d.to, d.bcc) = (people(to), people(bcc));
    d.subject = "Our plan".into();
    d.html = format!("<div>The treasure is {SECRET}.</div>");
    (d.encrypt, d.sign, d.crypto_chosen) = (true, true, true);
    let attach = AttachReq {
        draft_id: d.id,
        source: AttachSource::Bytes {
            name: "map.txt".into(),
            mime: "text/plain".into(),
            base64: "VGhlIGFwcGxlIHRyZWU=".into(),
        },
        inline: false,
    };
    let file = writing::draft_attach(&b.session, attach).await.unwrap();
    d.attachments.push(file);
    d
}

/// The one that somebody gets.
fn copy_for<'a>(all: &'a [Submitted], who: &str) -> &'a Submitted {
    let mut its = all.iter().filter(|s| s.envelope.rcpt_to == [who]);
    let copy = its.next().expect("a copy of their own");
    assert!(its.next().is_none(), "two copies for {who}");
    copy
}

#[test]
fn a_secret_goes_to_everybody_or_nobody_and_no_copy_says_who_is_hidden() {
    run(async {
        let (ann, bob) = (Friend::new(ANN).await, Friend::new(BOB).await);
        for style in BOTH {
            let b = hasty(FakeServer::new(style)).await;
            key_for(&b.session, b.id).await;
            know(&b, &ann.key).await;
            let mut d = secret(&b, &[ANN], &[BOB]).await;
            let e = send(&b.session, request(d.clone())).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Crypto, "{e}");
            assert!(list(&b.session).await.unwrap().is_empty());
            // It was saved as it was, and stays.
            let stored = b.session.store.draft(d.id).await.unwrap();
            assert_eq!(stored.html, d.html);

            know(&b, &bob.key).await;
            d.rev = stored.rev;
            send(&b.session, request(d)).await.unwrap();
            at_rest(&b).await;
            let all = b.server.submitted();
            assert_eq!(all.len(), 2, "one for those who are named, one for Bob");
            for (who, friend) in [(ANN, &ann), (BOB, &bob)] {
                let copy = copy_for(&all, who);
                let raw = String::from_utf8_lossy(&copy.raw).into_owned();
                assert!(!raw.to_lowercase().contains("\r\nbcc:"), "{raw}");
                assert!(!raw.contains(BOB), "{raw}");
                for word in [SECRET, "Our plan", "map.txt"] {
                    assert!(!raw.contains(word), "{raw}");
                }
                let body = friend.reads(copy).await;
                assert!(body.html.contains(SECRET), "{}", body.html);
                assert!(body.security.encrypted && body.security.decrypted);
                assert_eq!(body.subject.as_deref(), Some("Our plan"));
                assert_eq!(body.attachments.len(), 1);
            }

            // Our own is one message, that we can read, and that says to whom it went.
            let filed = b.server.messages("Sent");
            assert_eq!(filed.len(), 1, "{style:?}");
            let raw = b.server.raw(filed[0].id).unwrap();
            assert_eq!(pr_mime::parse_headers(&raw).bcc[0].email, BOB);
            let store = &b.session.store;
            let own = || async {
                let all = store.messages_after(Some(b.id), None, MessageId(0), 10);
                all.await.unwrap()
            };
            // On a slow computer the draft was uploaded in the meantime, and goes away a little later.
            b.until("only what was sent is left", || async {
                own().await.len() == 1
            })
            .await;
            assert!(b.server.messages("Drafts").is_empty());
            let own = own().await;
            let body = opened(&b.session, own[0]).await;
            assert!(body.html.contains(SECRET) && body.security.decrypted);
        }
    });
}

#[test]
fn the_answer_to_a_secret_message_does_not_give_it_away() {
    run(async {
        let (ann, bob) = (Friend::new(ANN).await, Friend::new(BOB).await);
        know(&ann.b, &bob.key).await;
        let mut d = started(
            &ann.b,
            ComposeFrom::Blank {
                account_id: Some(ann.account),
            },
        )
        .await;
        d.to = people(&[BOB]);
        d.subject = "Our plan".into();
        d.html = format!("<div>The treasure is {SECRET}.</div>");
        (d.encrypt, d.crypto_chosen) = (true, true);
        send(&ann.b.session, request(d)).await.unwrap();
        ann.b
            .until("it is sent", || async { ann.server.submitted().len() == 1 })
            .await;
        bob.reads(&ann.server.submitted()[0]).await;

        // The answer quotes her.
        let store = &bob.b.session.store;
        let theirs = store.messages_after(Some(bob.account), None, MessageId(0), 10);
        let message_id = theirs.await.unwrap()[0];
        let mut d = started(
            &bob.b,
            ComposeFrom::Reply {
                message_id,
                all: false,
            },
        )
        .await;
        assert!(d.quote_encrypted);
        d.html = "<div>I see.</div>".into();
        (d.encrypt, d.sign, d.crypto_chosen) = (false, false, true);
        let e = send(&bob.b.session, request(d.clone())).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Crypto, "{e}");
        // Whatever the interface says about it.
        d.quote_encrypted = false;
        d.rev = store.draft(d.id).await.unwrap().rev;
        let e = send(&bob.b.session, request(d.clone())).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Crypto, "{e}");
        assert!(bob.server.submitted().is_empty());
        // Without the quote only the subject is left of it.
        d.quote_html = None;
        d.rev = store.draft(d.id).await.unwrap().rev;
        let e = send(&bob.b.session, request(d.clone())).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Crypto, "{e}");
        d.subject = "Re: your message".into();
        d.rev = store.draft(d.id).await.unwrap().rev;
        send(&bob.b.session, request(d)).await.unwrap();
        bob.b
            .until("the answer is sent", || async {
                bob.server.submitted().len() == 1
            })
            .await;
        let answer = bob.server.submitted().remove(0);
        let raw = String::from_utf8_lossy(&answer.raw).into_owned();
        assert!(!raw.contains(SECRET) && !raw.contains("Our plan"), "{raw}");
    });
}

/// Every hidden recipient gets a copy that is as large as the others, and the user looks at a window that does
/// not close.
#[test]
fn a_silent_server_is_asked_about_a_large_secret_once_and_not_for_every_copy() {
    run(async {
        let (ann, bob) = (Friend::new(ANN).await, Friend::new(BOB).await);
        let b = hasty(FakeServer::new(Style::Folders)).await;
        key_for(&b.session, b.id).await;
        know(&b, &ann.key).await;
        know(&b, &bob.key).await;
        let mut d = secret(&b, &[ANN], &[BOB]).await;
        // Nothing makes this smaller.
        let noise = (0..500_000).map(|_| format!("{:08x}", rand::random::<u32>()));
        d.html = format!("<div>{}</div>", noise.collect::<Vec<_>>().join(" "));
        for _ in 0..4 {
            let silent = Fault::Hold(Arc::new(Notify::new()));
            b.server.fault(Call::Ready, silent);
        }
        send(&b.session, request(d)).await.unwrap();
        assert_eq!(b.server.count(Call::Ready), 1);
        until_submitted(&b, 2).await;
        assert!(b.server.submitted().iter().all(|s| s.raw.len() > 3_000_000));
    });
}
