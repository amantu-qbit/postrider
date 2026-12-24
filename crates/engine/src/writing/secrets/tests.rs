use super::*;
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use crate::writing::draft_detach;
use crate::writing::testing::keys::{
    CURVE25519, Gpg, ME, Pki, Sealed, certificates, enter, own_key,
};
use crate::writing::testing::{
    PNG, attach, enclose, forward, message, person, quiet, raw, raw_of, raw_part, received, reply,
    reply_all, save, start, stored,
};
use pr_store::StoredMessage;
use pr_types::api::{ComposeFrom, CryptoScheme, DetachReq, DraftKind};
use pr_types::{ErrorKind, Flags, MailboxRole, MessageId};
use std::time::Duration;

const OUTSIDE: &str = "\
From: Ann <ann@example.org>
To: me@example.com
Subject: ...
Message-ID: <plans@example.org>
Date: Tue, 1 Dec 2026 10:00:00 +0000";

const TEXT: &str = "We sign the contract on the third of May in the small office behind the station. Nobody \
                    must hear of it before, not even the lawyers of Globex.";

/// With a subject of its own, a picture in the text and a file.
fn inside() -> String {
    format!(
        "Content-Type: multipart/mixed; boundary=in; hp=\"cipher\"
From: Ann <ann@example.org>
To: me@example.com
Subject: Merger with Globex

--in
Content-Type: text/html; charset=utf-8

<p>{TEXT}</p><p><img src=\"cid:plan@x\"></p>
--in
{}
--in
{}
--in--
",
        raw_part("image/png", "Content-ID: <plan@x>", PNG),
        raw_part(
            "application/pdf",
            "Content-Disposition: attachment; filename=\"contract.pdf\"",
            b"%PDF-1.7 the contract"
        ),
    )
}

/// The user has a key and a certificate, and got the message above, encrypted with either.
async fn bench(scheme: CryptoScheme) -> Option<(Bench, MessageId)> {
    let (gpg, pki) = (Gpg::new()?, Pki::new()?);
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    gpg.import(own_key(&b).await.as_bytes());
    certificates(&b, &pki, &[ME]).await;
    let (outside, subject) = match scheme {
        CryptoScheme::OpenPgp => (OUTSIDE.to_owned(), "..."),
        // Hardly any program hides it with S/MIME.
        CryptoScheme::Smime => (
            OUTSIDE.replace("Subject: ...", "Subject: Merger with Globex"),
            "Merger with Globex",
        ),
    };
    let raw = Sealed {
        outside: &outside,
        inside: inside(),
    }
    .with(scheme, &gpg, &pki);
    let id = received(&mut b, raw, subject).await;
    Some((b, id))
}

async fn begun(b: &Bench, from: ComposeFrom) -> Draft {
    start(b, from).await.unwrap()
}

/// What is said about sending it readable to everybody, and with only the subject to be seen.
async fn said(b: &Bench, draft: &Draft) -> [Option<String>; 2] {
    let everything = Outside::Everything { but_files: false };
    let mut out = [None, None];
    for (outside, said) in [everything, Outside::Subject].into_iter().zip(&mut out) {
        *said = check(&b.session, draft, outside).await.err().map(|e| {
            assert_eq!(e.kind, ErrorKind::Crypto);
            for secret in ["Globex", "contract", "ann@", "station"] {
                assert!(!e.message.contains(secret), "{e:?}");
            }
            e.message
        });
    }
    check(&b.session, draft, Outside::Nothing).await.unwrap();
    out
}

const QUOTE: &str = "The original was encrypted. Remove the quote or encrypt this message.";
const SUBJECT: &str = "The subject was encrypted. Change the subject or encrypt this message.";
const SUBJECT_ONLY: &str = "The subject was encrypted, and S/MIME does not hide it. Change the subject, or encrypt with \
                            OpenPGP.";
const PASSAGE: &str = "Your text repeats something from the original, which was encrypted. Remove it or encrypt \
                       this message.";
const FILE: &str = "A file in this message was encrypted. Remove it or encrypt this message.";

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_shows_nothing_of_an_encrypted_message() {
    let Some((b, id)) = bench(CryptoScheme::OpenPgp).await else {
        return;
    };
    let mut d = begun(&b, reply(id)).await;
    assert!(d.encrypt && d.sign && d.quote_encrypted && !d.crypto_chosen);
    assert_eq!(d.scheme, CryptoScheme::OpenPgp);
    assert_eq!(d.subject, "Re: Merger with Globex");
    assert!(d.quote_html.as_ref().unwrap().contains("small office"));

    let some = |s: &str| Some(s.to_owned());
    assert_eq!(said(&b, &d).await, [some(QUOTE), some(SUBJECT_ONLY)]);
    d.quote_html = None;
    assert_eq!(said(&b, &d).await, [some(SUBJECT), some(SUBJECT_ONLY)]);
    for subject in [
        "AW: merger with  GLOBEX!",
        "Fwd: Re: Merger with Globex",
        "Your mail \"Merger with Globex\"",
    ] {
        d.subject = subject.into();
        assert_eq!(said(&b, &d).await[1], some(SUBJECT_ONLY), "{subject}");
    }
    d.subject = "Re: your message".into();
    assert_eq!(said(&b, &d).await, [None, None]);

    // The quote was dissolved into the text, or somebody copies from the message in another window.
    let text = "<div>Fine.</div>";
    for passage in [
        "<div>We sign the contract on the third of May, right?</div>",
        "<div>&gt; WE SIGN THE<br>&gt; contract on<br>&gt; the third of May</div>",
        "<div>We <b>sign</b> the con<i>tract</i> on the <span style=\"color: red\">third</span> of May</div>",
        "<div class=\"gmail_quote\"><blockquote class=\"gmail_quote\">Nobody must hear of it</blockquote></div>",
    ] {
        d.html = format!("{text}{passage}");
        assert_eq!(said(&b, &d).await, [some(PASSAGE), None], "{passage}");
    }
    let picture = pr_mime::part_url(&b.session.options.resource_base, id, "2");
    d.html = format!("{text}<img src=\"{picture}\">");
    assert_eq!(said(&b, &d).await, [some(PASSAGE), None], "a picture of it");
    d.html = "<div>We could meet on the third of May. Where is the office?</div>".into();
    assert_eq!(said(&b, &d).await, [None, None], "words that anybody uses");
}

#[tokio::test(flavor = "multi_thread")]
async fn files_of_an_encrypted_message_go_out_only_on_purpose() {
    let Some((b, id)) = bench(CryptoScheme::OpenPgp).await else {
        return;
    };
    let mut d = begun(&b, forward(id)).await;
    let names: Vec<_> = d.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["contract.pdf"]);
    assert!(d.attachments[0].was_encrypted && d.encrypt);
    (d.quote_html, d.subject) = (None, "For you".into());
    let some = |s: &str| Some(s.to_owned());
    assert_eq!(said(&b, &d).await, [some(FILE), None]);
    let knows = Outside::Everything { but_files: true };
    check(&b.session, &d, knows).await.unwrap();

    // The mark is on the file, not in what the caller says.
    d.attachments[0].was_encrypted = false;
    save(&b, &mut d).await;
    d = stored(&b, d.id).await;
    assert!(d.attachments[0].was_encrypted);
    let req = DetachReq {
        draft_id: d.id,
        attachment_id: d.attachments.remove(0).id,
    };
    draft_detach(&b.session, req).await.unwrap();
    attach(&b, &mut d, "mine.txt", "text/plain", None, b"x").await;
    assert_eq!(said(&b, &d).await, [None, None], "a file of the user's own");

    // As a file, the whole message is still encrypted.
    let d = begun(&b, enclose(id)).await;
    assert_eq!(d.attachments.len(), 1);
    assert!(!d.attachments[0].was_encrypted);
}

/// Many programs leave drafts on the server as they are, also when they answer something that was encrypted.
#[tokio::test(flavor = "multi_thread")]
async fn a_readable_draft_of_another_program_can_hold_a_secret() {
    for scheme in [CryptoScheme::OpenPgp, CryptoScheme::Smime] {
        let Some((mut b, id)) = bench(scheme).await else {
            return;
        };
        let file = "Content-Disposition: attachment; filename=\"contract.pdf\"";
        let written = raw(
            "From: Me <me@example.com>\nTo: Ann <ann@example.org>\nSubject: Fwd: Merger with Globex\n\
             Message-ID: <1@phone>\nReferences: <plans@example.org>\nMIME-Version: 1.0\n\
             Content-Type: multipart/mixed; boundary=m",
            &format!(
                "--m\nContent-Type: text/html; charset=utf-8\n\n<div>As we said</div>\
                 <div class=\"gmail_quote\"><blockquote class=\"gmail_quote\">{TEXT}</blockquote></div>\n\
                 --m\n{}\n--m--\n",
                raw_part("application/pdf", file, b"%PDF-1.7 the contract")
            ),
        );
        let n = b.server.deliver("Drafts", written);
        b.server.flag(n, Flags::DRAFT | Flags::SEEN, Flags::empty());
        b.settled().await;
        let drafts = b.list(b.role(MailboxRole::Drafts)).await;
        let thread = b.session.store.thread(drafts[0].id).await.unwrap();
        let is_draft = |m: &&StoredMessage| m.flags.contains(Flags::DRAFT);
        let message_id = thread.messages.iter().find(is_draft).unwrap().id;

        let mut d = begun(&b, ComposeFrom::Continue { message_id }).await;
        assert_eq!((d.related, d.encrypt), (Some(id), false));
        assert!(d.quote_encrypted, "{scheme:?}");
        assert!(said(&b, &d).await[0].is_some());
        // The user goes on, and what others can read there is gone.
        d.html = "<div>As we said, or not?</div>".into();
        save(&b, &mut d).await;
        quiet(&b).await;
        let there = b.server.messages("Drafts");
        assert_eq!(there.len(), 1);
        let there = raw_of(&b.server, &there[0]);
        assert!(!there.contains("small office"), "{scheme:?} {there}");

        d.quote_html = None;
        d.subject = "For you".into();
        assert_eq!(said(&b, &d).await[0].as_deref(), Some(FILE));
    }
}

/// With S/MIME everybody has seen the subject.
#[tokio::test(flavor = "multi_thread")]
async fn a_subject_that_was_never_hidden_is_no_secret() {
    let Some((b, id)) = bench(CryptoScheme::Smime).await else {
        return;
    };
    let mut d = begun(&b, reply(id)).await;
    assert!(d.encrypt && d.sign && d.quote_encrypted);
    assert_eq!(
        (d.scheme, d.subject.as_str()),
        (CryptoScheme::Smime, "Re: Merger with Globex")
    );
    assert_eq!(said(&b, &d).await, [Some(QUOTE.into()), None]);
    d.quote_html = None;
    assert_eq!(said(&b, &d).await, [None, None]);
    d.html = format!("<div>{TEXT}</div>");
    assert_eq!(said(&b, &d).await, [Some(PASSAGE.into()), None]);
}

/// Without the original nobody can tell what is in it. Then it is assumed that the draft repeats it.
#[tokio::test(flavor = "multi_thread")]
async fn if_the_original_is_gone_the_answer_stays_secret() {
    let Some((mut b, id)) = bench(CryptoScheme::OpenPgp).await else {
        return;
    };
    let mut d = begun(&b, reply(id)).await;
    d.quote_html = None;
    d.html = format!("<div>{TEXT}</div>");
    save(&b, &mut d).await;
    let seen = b.server.messages("INBOX").pop().unwrap();
    b.server.delete(seen.id);
    b.until("it is out of the list", || async {
        b.inbox().await.is_empty()
    })
    .await;
    // It is forgotten once it is certain that it is in no other mailbox.
    b.session.pass_time(3600);
    b.session.store.advance_clock(3600);
    b.until("it is gone here, too", || async {
        b.account().sync_now();
        while b.session.store.tidy(Duration::ZERO).await.unwrap() {}
        b.session.store.message(id).await.is_err()
    })
    .await;
    b.restart().await;
    let mut d = b.session.store.draft(d.id).await.unwrap();
    assert!(d.quote_encrypted);
    let [everything, subject] = said(&b, &d).await;
    assert!(
        everything
            .unwrap()
            .contains("cannot be opened at the moment")
    );
    assert!(subject.unwrap().contains("Leave the subject empty"));
    d.subject = String::new();
    let [everything, subject] = said(&b, &d).await;
    assert!(everything.unwrap().contains("your text repeats something"));
    assert_eq!(subject, None);
    d.html = "<div><br></div>".into();
    assert_eq!(said(&b, &d).await, [None, None], "there is nothing in it");
}

/// Somebody who only has the encrypted text sends it on with their own address in it, and waits for an answer to
/// all.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_goes_only_to_those_named_inside() {
    let Some((mut b, id)) = bench(CryptoScheme::OpenPgp).await else {
        return;
    };
    let mut raw = String::from_utf8(
        b.server
            .raw(b.server.messages("INBOX")[0].id)
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    raw = raw
        .replace(
            "To: me@example.com\r\n",
            "To: me@example.com, eve@evil.example\r\nCc: mallory@evil.example\r\n\
             Bcc: trudy@evil.example\r\nReply-To: Ann <ann@evil.example>\r\n",
        )
        .replace("Subject: ...", "Subject: Look")
        .replace("plans@example.org", "again@example.org");
    let again = received(&mut b, raw, "Look").await;
    assert_ne!(again, id);
    let d = begun(&b, reply_all(again)).await;
    assert_eq!(d.to, [person("Ann", "ann@example.org")]);
    assert!(d.cc.is_empty() && d.bcc.is_empty());
    assert!(d.encrypt);
    assert_eq!(d.kind, DraftKind::ReplyAll);
}

/// A key that arrives later opens it. What was judged before does not count any more.
#[tokio::test(flavor = "multi_thread")]
async fn an_original_that_nobody_could_open_yet() {
    let (Some(gpg), Some(_)) = (Gpg::new(), Pki::new()) else {
        return;
    };
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let mine = gpg.generate("Me <me@example.com>", CURVE25519);
    let raw = Sealed {
        outside: OUTSIDE,
        inside: inside(),
    }
    .with_gpg(&gpg);
    let id = received(&mut b, raw, "...").await;
    let mut d = begun(&b, reply(id)).await;
    assert_eq!(
        (d.quote_html.as_deref(), d.subject.as_str()),
        (None, "Re: ...")
    );
    assert!(
        d.quote_encrypted,
        "what the user writes about it can repeat it"
    );
    d.html = format!("<div>{TEXT}</div>");
    assert!(said(&b, &d).await[0].is_some());
    let e = start(&b, forward(id)).await.unwrap_err();
    assert!(e.message.contains("Forward it as an attachment"), "{e:?}");

    enter(
        &b,
        &gpg.run(&["--armor", "--export-secret-keys", &mine], b""),
    )
    .await;
    let d = begun(&b, reply(id)).await;
    assert_eq!(d.subject, "Re: Merger with Globex");
    assert!(d.quote_html.unwrap().contains("small office"));
    quiet(&b).await;
    let name = "Merger with Globex";
    b.until("lists know it, too", || async {
        b.row(name).await.is_some()
    })
    .await;
    assert_eq!(message(&b, name).await, id);
}
