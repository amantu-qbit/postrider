//! Keeping drafts, as the interface does it.

use super::*;
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use crate::writing::testing::{
    END, PNG, empty, idle, long_table, paste, person, save, stored, uploaded,
};
use crate::writing::{Beginning, draft_discard, draft_get, draft_save};
use pr_types::api::{AppEvent, DraftRef};

async fn try_save(b: &Bench, draft: &Draft, force: bool) -> Result<SaveDraftRes> {
    let draft = draft.clone();
    draft_save(&b.session, SaveDraftReq { draft, force }).await
}

async fn shown(b: &Bench, id: DraftId) -> Result<Draft> {
    draft_get(&b.session, DraftRef { draft_id: id }).await
}

async fn throw_away(b: &Bench, id: DraftId) -> ActionRes {
    draft_discard(&b.session, DraftRef { draft_id: id })
        .await
        .unwrap()
}

#[tokio::test]
async fn what_is_stored_is_clean() {
    let b = idle().await;
    let mut d = empty(&b).await;
    d.to = vec![Address {
        name: Some("Ann\r\nBcc: x@example.org".into()),
        email: " ann@example.org\n".into(),
    }];
    d.cc = vec![Address {
        name: Some(" \n ".into()),
        email: "Bob@Example.org".into(),
    }];
    d.subject = "Lunch\r\nBcc: all@example.org\t at  one ".into();
    d.html = "<div onclick=\"x()\">Hi<script>alert(1)</script><img src=\"https://tracker.example/1.png\"></div>".into();
    save(&b, &mut d).await;
    let s = shown(&b, d.id).await.unwrap();
    assert_eq!(s.to, [person("Ann Bcc: x@example.org", "ann@example.org")]);
    assert_eq!(
        s.cc,
        [Address {
            name: None,
            email: "Bob@Example.org".into()
        }],
        "the domain is not ours to change"
    );
    assert_eq!(s.subject, "Lunch Bcc: all@example.org at one");
    assert!(
        !s.html.contains("script") && !s.html.contains("onclick") && s.html.contains("Hi"),
        "{}",
        s.html
    );
    assert!(!s.html.contains(" src=\"https://tracker"), "{}", s.html);

    // An older version of the program was less strict.
    let dirty = Draft {
        html: "<b onload=\"x()\">x</b>".into(),
        rev: d.rev,
        ..d
    };
    b.session.store.save_draft(dirty, false).await.unwrap();
    assert_eq!(shown(&b, s.id).await.unwrap().html, "<b>x</b>");
}

#[tokio::test]
async fn what_the_engine_knows_better_is_not_taken_from_the_caller() {
    let b = idle().await;
    let mut d = empty(&b).await;
    let a = paste(&b, &d, "a.txt", b"a").await;
    let original = MessageId(77);
    let what = Beginning {
        related: Some(original),
        secret: true,
        ..Beginning::default()
    };
    b.session.writing.begin(d.id, what);
    (d.related, d.quote_encrypted, d.attachments, d.on_server) =
        (Some(MessageId(1)), false, vec![], true);
    d.quote_html = Some("<div class=\"gmail_quote\">x</div>".into());
    save(&b, &mut d).await;
    let s = shown(&b, d.id).await.unwrap();
    assert_eq!(
        (s.related, s.quote_encrypted, s.on_server),
        (Some(original), true, false)
    );
    assert_eq!(s.attachments, [a]);
    // The mark stays without a quote as well, because the text could repeat the original.
    d.quote_html = None;
    save(&b, &mut d).await;
    assert!(shown(&b, d.id).await.unwrap().quote_encrypted);
    let mut claims = Draft {
        quote_encrypted: true,
        ..empty(&b).await
    };
    save(&b, &mut claims).await;
    assert!(
        stored(&b, claims.id).await.quote_encrypted,
        "nobody knows better here"
    );
}

#[tokio::test]
async fn the_sender_belongs_to_the_account() {
    let b = idle().await;
    let other = b
        .add_account("other@example.com", &FakeServer::new(Style::Labels))
        .await;
    let mut d = empty(&b).await;
    save(&b, &mut d).await;
    let theirs = b
        .session
        .store
        .account(other)
        .await
        .unwrap()
        .identities
        .remove(0)
        .id;
    for (account, identity) in [
        (b.id, theirs),
        (other, d.identity_id),
        (pr_types::AccountId(99), d.identity_id),
    ] {
        let bad = Draft {
            account_id: account,
            identity_id: identity,
            ..d.clone()
        };
        let e = try_save(&b, &bad, false).await.unwrap_err();
        assert!(
            matches!(e.kind, ErrorKind::Invalid | ErrorKind::NotFound),
            "{e:?}"
        );
    }
    assert_eq!(stored(&b, d.id).await.rev, d.rev);
}

#[tokio::test]
async fn nobody_overwrites_what_they_have_not_seen() {
    let b = idle().await;
    let mut d = empty(&b).await;
    save(&b, &mut d).await;
    let mut other = d.clone();
    d.html = "<div>first</div>".into();
    save(&b, &mut d).await;
    other.html = "<div>second</div>".into();
    assert_eq!(
        try_save(&b, &other, false).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(stored(&b, d.id).await.html, "<div>first</div>");
    let done = try_save(&b, &other, true).await.unwrap();
    assert_eq!(done.draft_id, d.id);
    assert_eq!(stored(&b, d.id).await.html, "<div>second</div>");
    let thread = b.session.store.thread(done.thread_id).await.unwrap().detail;
    let all: Vec<_> = thread.drafts.iter().map(|d| d.html.as_str()).collect();
    assert!(
        all.contains(&"<div>first</div>") && all.len() == 2,
        "{all:?}"
    );
    // The same once more changes nothing.
    other.rev = done.rev;
    assert_eq!(try_save(&b, &other, false).await.unwrap().rev, done.rev);
}

#[tokio::test]
async fn of_two_at_once_one_is_told() {
    let b = idle().await;
    let mut d = empty(&b).await;
    save(&b, &mut d).await;
    for round in 0..10 {
        let version = |n: u32| Draft {
            html: format!("<div>{round} {n}</div>"),
            ..d.clone()
        };
        let (one, two) = (version(1), version(2));
        let both = tokio::join!(try_save(&b, &one, false), try_save(&b, &two, false));
        let (won, lost) = match both {
            (Ok(done), Err(e)) => ((one, done), e),
            (Err(e), Ok(done)) => ((two, done), e),
            other => panic!("{other:?}"),
        };
        assert_eq!(lost.kind, ErrorKind::Conflict);
        let s = stored(&b, d.id).await;
        assert_eq!((s.html, s.rev), (won.0.html, won.1.rev));
        d.rev = won.1.rev;
    }
}

#[tokio::test]
async fn one_that_was_thrown_away_comes_back() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let mut d = empty(&b).await;
    paste(&b, &d, "a.txt", b"a").await;
    save(&b, &mut d).await;
    uploaded(&mut b, d.id).await;
    let done = throw_away(&b, d.id).await;
    assert_eq!(done.count, 1);
    b.event("it is gone", |e| match e {
        AppEvent::DraftChanged {
            draft_id,
            gone: true,
        } if *draft_id == d.id => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(shown(&b, d.id).await.unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(
        try_save(&b, &d, false).await.unwrap_err().kind,
        ErrorKind::Conflict,
        "a late save"
    );
    b.settled().await;
    assert_eq!(b.server.subjects("Drafts"), Vec::<String>::new());
    assert_eq!(throw_away(&b, d.id).await.count, 0, "a second click");

    b.undo(done.undo.unwrap()).await;
    let back = shown(&b, d.id).await.unwrap();
    assert_eq!((back.html, back.attachments.len()), (d.html, 1));
    uploaded(&mut b, d.id).await;
    assert_eq!(b.server.subjects("Drafts"), ["Lunch"]);
}

#[tokio::test]
async fn one_that_was_never_saved_leaves_nothing() {
    let b = idle().await;
    let d = empty(&b).await;
    paste(&b, &d, "a.txt", b"a").await;
    b.session.writing.begin(d.id, Beginning::default());
    let done = throw_away(&b, d.id).await;
    assert_eq!((done.count, done.undo), (0, None));
    assert!(b.session.writing.begun(d.id).is_none());
    assert_eq!(throw_away(&b, DraftId(4711)).await.count, 0);
}

#[tokio::test]
async fn pictures_can_be_shown() {
    let b = idle().await;
    let mut d = empty(&b).await;
    let base = "pr-resource://localhost";
    let related = Some(MessageId(5));
    b.session.writing.begin(
        d.id,
        Beginning {
            related,
            ..Beginning::default()
        },
    );
    // The caller has not noted it yet.
    let picture = paste(&b, &d, "cat.png", PNG).await;
    let own = format!(
        "<img src=\"{base}/draft/{}/{}\" alt=\"cat\">",
        d.id, picture.id
    );
    let theirs = "<img src=\"pr-resource://localhost/part/5/1.2\" alt=\"dog\">";
    let foreign = "<img src=\"pr-resource://localhost/part/6/1.2\" alt=\"fox\">";
    d.html = format!("<div>{own}{foreign}</div>");
    d.quote_html = Some(format!("<div class=\"gmail_quote\">{theirs}</div>"));
    save(&b, &mut d).await;
    let s = shown(&b, d.id).await.unwrap();
    assert!(
        s.html
            .contains(&format!("cid:{}\"", picture.content_id.as_deref().unwrap())),
        "{}",
        s.html
    );
    assert!(
        !s.html.contains("/part/6/"),
        "of a message that has nothing to do with it: {}",
        s.html
    );
    // The original does not even exist, and that does not take its pictures away.
    assert!(s.quote_html.unwrap().contains("/part/5/1.2"));
    assert_eq!(
        s.attachments[0].preview_url,
        Some(format!("{base}/draft/{}/{}", d.id, picture.id))
    );
}

#[tokio::test]
async fn another_account_takes_the_copy_with_it() {
    for (from, to) in [
        (Style::Folders, Style::Labels),
        (Style::Labels, Style::Folders),
    ] {
        let mut b = Bench::new(FakeServer::new(from)).await;
        let theirs = FakeServer::new(to);
        let other = b.add_account("other@example.com", &theirs).await;
        let mut d = empty(&b).await;
        paste(&b, &d, "a.txt", b"a").await;
        save(&b, &mut d).await;
        uploaded(&mut b, d.id).await;
        assert_eq!(b.server.subjects("Drafts"), ["Lunch"]);

        let me = b
            .session
            .store
            .account(other)
            .await
            .unwrap()
            .identities
            .remove(0)
            .id;
        (d.account_id, d.identity_id) = (other, me);
        save(&b, &mut d).await;
        assert!(!stored(&b, d.id).await.on_server);
        b.until("the copy has moved", || async {
            b.server.subjects("Drafts").is_empty() && theirs.subjects("Drafts") == ["Lunch"]
        })
        .await;
        let id = theirs.messages("Drafts")[0].id;
        let raw = String::from_utf8(theirs.raw(id).unwrap().to_vec()).unwrap();
        assert!(
            raw.contains("other@example.com")
                && raw.contains("a.txt")
                && !raw.contains("me@example.com"),
            "{raw}"
        );
    }
}

/// Whoever takes a text apart stops after so many elements.
#[tokio::test]
async fn a_text_is_stored_to_its_end_or_not_at_all() {
    let b = idle().await;
    let mut d = empty(&b).await;
    d.html = long_table(60_000);
    save(&b, &mut d).await;
    let before = shown(&b, d.id).await.unwrap().html;
    assert!(before.contains(END));
    d.html = long_table(100_000);
    let e = try_save(&b, &d, false).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Quota);
    assert_eq!(shown(&b, d.id).await.unwrap().html, before);
}

#[tokio::test]
async fn quotes_are_cleaned_once() {
    let b = idle().await;
    let mut d = empty(&b).await;
    d.quote_html = Some("<div class=\"gmail_quote\" onclick=\"x()\">x</div>".into());
    save(&b, &mut d).await;
    let clean = shown(&b, d.id).await.unwrap().quote_html.unwrap();
    assert!(!clean.contains("onclick"));
    let quote = |html, secret| Quote {
        html,
        related: None,
        secret,
    };
    assert!(b.session.writing.is_clean(&quote(&clean, false)));
    assert!(
        !b.session
            .writing
            .is_clean(&quote(d.quote_html.as_deref().unwrap(), false))
    );
    assert!(!b.session.writing.is_clean(&quote(&clean, true)));
}
