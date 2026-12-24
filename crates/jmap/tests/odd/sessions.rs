//! The session object: who gets the credential, and what if it is no session object.

use crate::answers::attachment;
use crate::support::script::{Say, Script, one_mailbox, plain_net, session_at};
use async_trait::async_trait;
use pr_jmap::JmapProvider;
use pr_types::{
    Credential, CredentialSource, ErrorKind, MailProvider, Priority, RemoteRef, RemoteSignal,
    Result,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::mpsc;

async fn error_with(session: Vec<u8>) -> ErrorKind {
    let s = Script::new(move |_, _| {
        Say::Http(200, "Content-Type: application/json\r\n", session.clone())
    })
    .await;
    MailProvider::verify(&s.provider()).await.unwrap_err().kind
}

#[tokio::test]
async fn what_is_no_session() {
    use ErrorKind::{Permission, Protocol, Unsupported};
    assert_eq!(error_with(b"".to_vec()).await, Protocol);
    assert_eq!(
        error_with(b"<!DOCTYPE html><html><body>Sign in</body></html>".to_vec()).await,
        Protocol
    );
    assert_eq!(
        error_with("[".repeat(3_000_000).into_bytes()).await,
        Protocol
    );
    assert_eq!(error_with(vec![b' '; 5_000_000]).await, Protocol);
    let with = |change: fn(&mut Value)| {
        let mut session = session_at(1);
        change(&mut session);
        session.to_string().into_bytes()
    };
    assert_eq!(error_with(with(|s| s["apiUrl"] = 5.into())).await, Protocol);
    assert_eq!(
        error_with(with(|s| s["apiUrl"] = "http://[".into())).await,
        Protocol
    );
    let no_mail = with(|s| {
        s["capabilities"] = json!({ "urn:ietf:params:jmap:core": {} });
        s["primaryAccounts"] = json!({});
    });
    assert_eq!(error_with(no_mail).await, Unsupported);
    let no_access = with(|s| {
        s["accounts"] = json!({});
        s["primaryAccounts"] = json!({});
    });
    assert_eq!(error_with(no_access).await, Permission);
}

/// Not every server says which account is the main one.
#[tokio::test]
async fn the_only_account_is_the_one() {
    let s = Script::jmap(
        |s| s["primaryAccounts"] = json!({}),
        |_, _| ("error".into(), json!({})),
    )
    .await;
    MailProvider::verify(&s.provider()).await.unwrap();
}

/// Everything that needs an address from the session object.
async fn use_everything(p: &JmapProvider) -> Vec<ErrorKind> {
    let (signals, _rest) = mpsc::channel::<RemoteSignal>(1);
    let id = RemoteRef::Id("m1".into());
    let mut out = Vec::new();
    let draft = pr_types::RemoteOp::Append {
        mailbox: "P1".into(),
        message: &bytes::Bytes::from_static(b"Subject: x\r\n\r\nx"),
        flags: pr_types::Flags::DRAFT,
        received_at: None,
        message_id: "x@y".into(),
        replace: None,
    };
    vec![
        p.fetch_part(&id, &attachment(), Priority::Interactive, &mut out)
            .await
            .unwrap_err()
            .kind,
        p.apply(draft, false).await.unwrap_err().kind,
        p.watch(&[], signals).await.unwrap_err().kind,
    ]
}

#[tokio::test]
async fn the_credential_goes_nowhere_else() {
    let trap = Script::at("127.0.0.2", |_, _| Say::Json(json!({}))).await;
    let elsewhere = format!("http://127.0.0.2:{}/x", trap.port);

    let api = elsewhere.clone();
    let s = Script::jmap(
        move |s| s["apiUrl"] = api.clone().into(),
        |_, _| ("error".into(), json!({})),
    )
    .await;
    let error = MailProvider::verify(&s.provider()).await.unwrap_err();
    assert_eq!(
        (error.kind, error.detail.as_deref()),
        (ErrorKind::Permission, Some("127.0.0.2"))
    );

    let there = elsewhere.clone();
    let s = Script::jmap(
        move |s| {
            for name in ["uploadUrl", "downloadUrl", "eventSourceUrl"] {
                s[name] = there.clone().into();
            }
            let url = there.replace("http:", "ws:");
            s["capabilities"]["urn:ietf:params:jmap:websocket"] =
                json!({ "url": url, "supportsPush": true });
        },
        |method, _| (method.into(), json!({ "state": "1", "list": [] })),
    )
    .await;
    let p = s.provider();
    MailProvider::verify(&p).await.unwrap();
    // Without announcements the account can still be used.
    assert_eq!(
        use_everything(&p).await,
        [
            ErrorKind::Permission,
            ErrorKind::Permission,
            ErrorKind::Unsupported
        ]
    );

    // Redirects, of the session object and of everything else.
    let location: &'static str = format!("Location: {elsewhere}\r\n").leak();
    let s = Script::new(move |_, _| Say::Http(307, location, Vec::new())).await;
    assert_eq!(
        MailProvider::verify(&s.provider()).await.unwrap_err().kind,
        ErrorKind::Protocol
    );
    let s = Script::new(move |request, port| match request.path.as_str() {
        "/session" => Say::Json(session_at(port)),
        _ => Say::Http(307, location, Vec::new()),
    })
    .await;
    let p = s.provider();
    assert!(p.list_mailboxes().await.is_err());
    assert!(!use_everything(&p).await.contains(&ErrorKind::Auth));

    assert!(trap.seen().is_empty(), "{:?}", trap.seen());
}

#[tokio::test]
async fn redirects_on_the_way_to_the_session() {
    let s = Script::new(|request, port| match request.path.as_str() {
        "/session" => Say::Http(301, "Location: /real/session\r\n", Vec::new()),
        "/real/session" => {
            let mut session = session_at(port);
            session["apiUrl"] = "../api".into();
            Say::Json(session)
        }
        "/api" => Say::Json(one_mailbox()),
        other => panic!("{other}"),
    })
    .await;
    let p = s.provider();
    assert_eq!(p.list_mailboxes().await.unwrap().len(), 1);
    assert!(s.seen().iter().all(|r| r.field("authorization").is_some()));
    let round = Script::new(|_, _| Say::Http(302, "Location: /session\r\n", Vec::new())).await;
    assert!(MailProvider::verify(&round.provider()).await.is_err());
    assert!(round.seen().len() < 20);
    for (status, kind) in [
        (404, ErrorKind::Unsupported),
        (403, ErrorKind::Permission),
        (500, ErrorKind::Network),
    ] {
        let s = Script::new(move |_, _| Say::Http(status, "", b"no".to_vec())).await;
        assert_eq!(
            MailProvider::verify(&s.provider()).await.unwrap_err().kind,
            kind
        );
    }
}

#[tokio::test]
async fn addresses_that_are_none() {
    let credentials = || Arc::new(pr_types::StaticCredential(Credential::Password("x".into())));
    for url in [
        "",
        "mail.example.org",
        "ftp://example.org/",
        "file:///etc/passwd",
        "https://",
    ] {
        let p = JmapProvider::new(plain_net(), url.into(), "me".into(), credentials());
        assert_eq!(
            MailProvider::verify(&p).await.unwrap_err().kind,
            ErrorKind::Invalid,
            "{url}"
        );
        assert!(p.security().is_none());
    }
    // Not without encryption to another machine, whatever the user has entered.
    let p = JmapProvider::new(
        plain_net(),
        "http://192.0.2.1/jmap".into(),
        "me".into(),
        credentials(),
    );
    assert_eq!(
        MailProvider::verify(&p).await.unwrap_err().kind,
        ErrorKind::TlsRequired
    );
    // A sign-in within the address is not used.
    let s = Script::jmap(|_| {}, |_, _| ("error".into(), json!({}))).await;
    let url = s.url().replace("http://", "http://eve:other@");
    let p = JmapProvider::new(plain_net(), url, "me".into(), credentials());
    MailProvider::verify(&p).await.unwrap();
    assert_eq!(s.seen()[0].field("authorization"), Some("Basic bWU6eA=="));
}

/// Hands out a new token whenever the old one is refused.
#[derive(Default)]
struct Tokens(AtomicUsize);

#[async_trait]
impl CredentialSource for Tokens {
    async fn credential(&self) -> Result<Credential> {
        Ok(Credential::Bearer(
            format!("t{}", self.0.load(Ordering::SeqCst)).into(),
        ))
    }
    async fn invalidate(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_token_that_has_expired() {
    let accepted = |at_least: usize| {
        Script::new(move |request, port| {
            let token = request
                .field("authorization")
                .unwrap()
                .strip_prefix("Bearer t")
                .unwrap();
            if token.parse::<usize>().unwrap() < at_least {
                return Say::Http(401, "WWW-Authenticate: Bearer\r\n", Vec::new());
            }
            match request.path.as_str() {
                "/session" => Say::Json(session_at(port)),
                _ => Say::Json(one_mailbox()),
            }
        })
    };
    let s = accepted(1).await;
    let tokens = Arc::new(Tokens::default());
    let p = Arc::new(JmapProvider::new(
        plain_net(),
        s.url(),
        "me".into(),
        tokens.clone(),
    ));
    p.list_mailboxes().await.unwrap();
    assert_eq!((s.seen().len(), tokens.0.load(Ordering::SeqCst)), (3, 1));

    // It expires while several requests are under way. Only one of them may ask for another.
    let s = accepted(2).await;
    let p = Arc::new(JmapProvider::new(
        plain_net(),
        s.url(),
        "me".into(),
        tokens.clone(),
    ));
    let requests: Vec<_> = (0..4)
        .map(|_| {
            let p = p.clone();
            tokio::spawn(async move { p.list_mailboxes().await.map(|_| ()) })
        })
        .collect();
    for request in requests {
        request.await.unwrap().unwrap();
    }
    assert_eq!(tokens.0.load(Ordering::SeqCst), 2);

    // Refused for good: asked twice, and not again and again.
    let s = accepted(100).await;
    let p = JmapProvider::new(plain_net(), s.url(), "me".into(), tokens);
    assert_eq!(p.list_mailboxes().await.unwrap_err().kind, ErrorKind::Auth);
    assert_eq!(s.seen().len(), 2);
}

/// Every answer names the state of the session object. When it changes, so may everything in it.
#[tokio::test]
async fn a_session_that_changes() {
    let state = Arc::new(AtomicUsize::new(1));
    let (now, never) = (state.clone(), Arc::new(AtomicUsize::new(0)));
    let says_other = never.clone();
    let s = Script::new(move |request, port| {
        let state = now.load(Ordering::SeqCst);
        match request.path.as_str() {
            "/session" => {
                let mut session = session_at(port);
                session["state"] = format!("s{state}").into();
                session["apiUrl"] = format!("/api/{state}").into();
                Say::Json(session)
            }
            _ => {
                let state = if says_other.load(Ordering::SeqCst) > 0 {
                    "another".to_owned()
                } else {
                    format!("s{state}")
                };
                let mut answer = one_mailbox();
                answer["sessionState"] = state.into();
                Say::Json(answer)
            }
        }
    })
    .await;
    let p = s.provider();
    let paths = |from: usize| {
        s.seen()[from..]
            .iter()
            .map(|r| r.path.clone())
            .collect::<Vec<_>>()
    };
    p.list_mailboxes().await.unwrap();
    p.list_mailboxes().await.unwrap();
    assert_eq!(paths(0), ["/session", "/api/1", "/api/1"]);
    state.store(2, Ordering::SeqCst);
    for _ in 0..3 {
        p.list_mailboxes().await.unwrap();
    }
    assert_eq!(paths(3), ["/api/1", "/session", "/api/2", "/api/2"]);
    // A server that names a state it does not have in the object itself is asked once.
    never.store(1, Ordering::SeqCst);
    for _ in 0..4 {
        p.list_mailboxes().await.unwrap();
    }
    assert_eq!(
        paths(7),
        ["/api/2", "/session", "/api/2", "/api/2", "/api/2"]
    );
}
