//! What becomes of a message when the server does not simply send it. The server here keeps account
//! of what it was told to do, so every outcome that is reported can be compared with the truth.

use crate::support::script::{Say, Script, session_at};
use bytes::Bytes;
use pr_types::{Envelope, ErrorKind, MailSubmitter, Result, SubmitReceipt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the server does with a submission.
enum Act {
    /// Sends the message. This is the delivery status of the recipients.
    Send(Value),
    /// Sends it, and does nothing about `onSuccessUpdateEmail`.
    SendOnly,
    /// Does not, for this reason.
    Refuse(Value),
    /// The method fails with this error.
    Fail(&'static str),
    /// Sends it and does not say so.
    Omit,
    /// Sends it, and then this happens to the answer.
    SendAnd(fn() -> Say),
    /// The request as a whole is turned down, and nothing is done.
    TurnDown(fn() -> Say),
}

#[derive(Default)]
struct Post {
    acts: VecDeque<Act>,
    /// Why it does not store messages.
    refuses_import: Option<Value>,
    /// Why nothing can be changed about messages.
    refuses_updates: Option<Value>,
    /// The messages it has, and their mailboxes.
    messages: BTreeMap<String, BTreeSet<String>>,
    imports: usize,
    /// What it was told to send, whether it did or not.
    submissions: Vec<Value>,
    sent: usize,
    /// How often it was asked for the identities. They have another id each time.
    looks: usize,
}

fn places(mailboxes: &Value) -> BTreeSet<String> {
    mailboxes.as_object().unwrap().keys().cloned().collect()
}

impl Post {
    fn that(acts: impl IntoIterator<Item = Act>) -> Self {
        Self {
            acts: acts.into_iter().collect(),
            ..Self::default()
        }
    }

    fn answer(&mut self, body: &[u8]) -> Say {
        let body: Value = serde_json::from_slice(body).unwrap();
        let calls = body["methodCalls"].as_array().unwrap();
        let sends = calls.iter().any(|c| c[0] == "EmailSubmission/set");
        let act = if sends {
            self.acts.pop_front().unwrap_or(Act::Send(Value::Null))
        } else {
            Act::SendOnly
        };
        if let Act::TurnDown(say) = act {
            return say();
        }
        let mut answers = Vec::new();
        let mut new = None;
        let mut status = Value::Null;
        for call in calls {
            let (method, arguments) = (call[0].as_str().unwrap(), &call[1]);
            let mut say = |name: &str, value: Value| answers.push(json!([name, value, call[2]]));
            match method {
                "Mailbox/get" => {
                    let mailbox = |id: &str, name: &str| json!({ "id": id, "name": name, "role": name.to_lowercase() });
                    let list = [
                        mailbox("I", "Inbox"),
                        mailbox("D", "Drafts"),
                        mailbox("S", "Sent"),
                    ];
                    say(method, json!({ "state": "1", "list": list }));
                }
                "Identity/get" => {
                    self.looks += 1;
                    let me = json!({ "id": format!("me{}", self.looks), "name": "Me", "email": "me@example.org" });
                    say(method, json!({ "state": "1", "list": [me] }));
                }
                "Email/import" => match &self.refuses_import {
                    Some(e) => say(
                        method,
                        json!({ "created": null, "notCreated": { "mail": e } }),
                    ),
                    None => {
                        self.imports += 1;
                        let id = format!("M{}", self.imports);
                        self.messages.insert(
                            id.clone(),
                            places(&arguments["emails"]["mail"]["mailboxIds"]),
                        );
                        say(
                            method,
                            json!({ "created": { "mail": { "id": id, "threadId": "T", "blobId": "B" } } }),
                        );
                        new = Some(id);
                    }
                },
                "EmailSubmission/set" => {
                    let submission = arguments["create"]["sending"].clone();
                    let email = submission["emailId"].as_str().unwrap().to_owned();
                    let email = if email == "#mail" {
                        new.clone()
                    } else {
                        Some(email)
                    };
                    self.submissions.push(submission);
                    let Some(email) = email else {
                        let error =
                            json!({ "type": "invalidProperties", "properties": ["emailId"] });
                        say(method, json!({ "notCreated": { "sending": error } }));
                        continue;
                    };
                    match &act {
                        Act::Refuse(error) => {
                            say(method, json!({ "notCreated": { "sending": error } }))
                        }
                        Act::Fail(kind) => say("error", json!({ "type": kind })),
                        other => {
                            self.sent += 1;
                            if !matches!(other, Act::Omit) {
                                say(
                                    method,
                                    json!({ "created": { "sending": { "id": "X" } }, "notCreated": null }),
                                );
                            }
                            if let Act::Send(of_recipients) = other {
                                status = of_recipients.clone();
                                let patch = &arguments["onSuccessUpdateEmail"]["#sending"];
                                self.move_as_told(&email, patch);
                                say(
                                    "Email/set",
                                    json!({ "updated": { (email.as_str()): null } }),
                                );
                            }
                        }
                    }
                }
                "EmailSubmission/get" => {
                    say(
                        method,
                        json!({ "list": [{ "id": "X", "deliveryStatus": status }], "notFound": [] }),
                    );
                }
                "Email/set" => {
                    let destroyed = arguments["destroy"].as_array().cloned().unwrap_or_default();
                    for id in &destroyed {
                        self.messages
                            .remove(id.as_str().unwrap())
                            .expect("it is there");
                    }
                    let (mut updated, mut not_updated) = (json!({}), json!({}));
                    for (id, patch) in arguments["update"].as_object().into_iter().flatten() {
                        match &self.refuses_updates {
                            Some(e) => not_updated[id] = e.clone(),
                            None => {
                                self.move_as_told(id, patch);
                                updated[id] = Value::Null;
                            }
                        }
                    }
                    let done = json!({ "destroyed": destroyed, "updated": updated, "notUpdated": not_updated });
                    say(method, done);
                }
                other => panic!("nobody has asked for {other}"),
            }
        }
        match act {
            Act::SendAnd(say) => say(),
            _ => Say::Json(json!({ "methodResponses": answers, "sessionState": "s0" })),
        }
    }

    fn move_as_told(&mut self, id: &str, patch: &Value) {
        assert_eq!(patch["keywords/$draft"], Value::Null);
        assert!(
            patch.as_object().unwrap().contains_key("keywords/$draft"),
            "it would stay a draft"
        );
        let places = self.messages.get_mut(id).unwrap();
        for (pointer, value) in patch.as_object().unwrap() {
            match pointer.strip_prefix("mailboxIds/") {
                Some(mailbox) if value.is_null() => _ = places.remove(mailbox),
                Some(mailbox) => _ = places.insert(mailbox.to_owned()),
                None => {}
            }
        }
    }

    /// Which messages there are, for comparisons.
    fn has(&self) -> Vec<(&str, Vec<&str>)> {
        self.messages
            .iter()
            .map(|(id, at)| (id.as_str(), at.iter().map(String::as_str).collect()))
            .collect()
    }
}

const TO: [&str; 3] = ["a@example.com", "b@example.com", "Hidden@example.net"];

async fn open(post: Post) -> (Script, Arc<Mutex<Post>>) {
    let post = Arc::new(Mutex::new(post));
    let office = post.clone();
    let script = Script::new(move |request, port| match request.path.as_str() {
        "/session" => Say::Json(session_at(port)),
        "/api" => office.lock().unwrap().answer(&request.body),
        _ => Say::Json(
            json!({ "accountId": "A1", "blobId": "B1", "type": "x", "size": request.body.len() }),
        ),
    })
    .await;
    (script, post)
}

fn letter() -> (Envelope, Bytes) {
    let to = TO.iter().map(|to| (*to).to_owned()).collect();
    let envelope = Envelope {
        mail_from: "me@example.org".into(),
        rcpt_to: to,
        require_tls: false,
    };
    (
        envelope,
        Bytes::from_static(
            b"From: Me <me@example.org>\r\nTo: a@example.com\r\nMessage-ID: <1@x>\r\n\r\nHello\r\n",
        ),
    )
}

/// Sends a message, and returns what is reported and what has happened.
async fn send(post: Post) -> (Result<SubmitReceipt>, Post) {
    let (script, post) = open(post).await;
    let (envelope, message) = letter();
    let outcome = script.provider().submit(&envelope, &message).await;
    drop(script);
    let post = std::mem::take(&mut *post.lock().unwrap());
    (outcome, post)
}

fn recipients(submission: &Value) -> Vec<&str> {
    let to = submission["envelope"]["rcptTo"].as_array().unwrap();
    to.iter().map(|r| r["email"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn as_it_should_be() {
    let (outcome, post) = send(Post::that([])).await;
    let receipt = outcome.unwrap();
    assert!(receipt.rejected.is_empty() && receipt.saved_to_sent);
    assert_eq!(receipt.server_id.as_deref(), Some("M1"));
    assert_eq!((post.sent, post.has()), (1, vec![("M1", vec!["S"])]));
    assert_eq!(recipients(&post.submissions[0]), TO);
    assert_eq!(
        post.submissions[0]["envelope"]["mailFrom"]["email"],
        "me@example.org"
    );
}

#[tokio::test]
async fn what_became_of_each_recipient() {
    let status = |reply: &str, delivered: &str| json!({ "smtpReply": reply, "delivered": delivered, "displayed": "unknown" });
    let some = json!({
        "a@example.com": status("250 2.0.0 OK", "queued"),
        "b@example.com": status("550 5.1.1 Nobody here", "no"),
        "hidden@example.net": status("250 OK", "yes"),
    });
    let (outcome, post) = send(Post::that([Act::Send(some)])).await;
    let receipt = outcome.unwrap();
    let rejected: Vec<_> = receipt
        .rejected
        .iter()
        .map(|r| (r.email.as_str(), r.code))
        .collect();
    assert_eq!(
        (rejected, receipt.saved_to_sent),
        (vec![("b@example.com", Some(550))], true)
    );
    assert_eq!(post.has(), [("M1", vec!["S"])]);

    // Nobody has got it, so it was not sent.
    let no = |reply| status(reply, "no");
    let none = json!({
        "a@example.com": no("552 5.2.2 Full"), "b@example.com": no("550 5.1.1 Nobody"), "Hidden@example.net": no("550"),
    });
    let (outcome, post) = send(Post::that([Act::Send(none)])).await;
    assert_eq!(outcome.unwrap_err().kind, ErrorKind::Quota);
    assert_eq!((post.submissions.len(), post.has()), (1, vec![]));

    // Servers that do not tell, or tell something else.
    for odd in [
        json!({}),
        json!([]),
        json!("250"),
        json!({ "a@example.com": null }),
        json!({ "a@example.com": 7 }),
    ] {
        let (outcome, post) = send(Post::that([Act::Send(odd)])).await;
        assert!(outcome.unwrap().rejected.is_empty());
        assert_eq!(post.sent, 1);
    }
}

#[tokio::test]
async fn the_copy_is_not_filed_by_itself() {
    let (outcome, post) = send(Post::that([Act::SendOnly])).await;
    assert!(outcome.unwrap().saved_to_sent);
    assert_eq!((post.sent, post.has()), (1, vec![("M1", vec!["S"])]));

    // It cannot be filed at all. It must not stay as a draft that somebody sends again.
    let post = Post {
        refuses_updates: Some(json!({ "type": "forbidden" })),
        ..Post::that([Act::SendOnly])
    };
    let (outcome, post) = send(post).await;
    let receipt = outcome.unwrap();
    assert!(!receipt.saved_to_sent && receipt.server_id.is_none());
    assert_eq!((post.sent, post.has()), (1, vec![]));
}

#[tokio::test]
async fn recipients_the_server_does_not_take() {
    let invalid =
        |who: Value| Act::Refuse(json!({ "type": "invalidRecipients", "invalidRecipients": who }));
    let (outcome, post) = send(Post::that([
        invalid(json!(["B@example.com"])),
        invalid(json!([TO[0]])),
    ]))
    .await;
    let receipt = outcome.unwrap();
    let rejected: Vec<_> = receipt.rejected.iter().map(|r| r.email.as_str()).collect();
    assert_eq!(rejected, ["b@example.com", "a@example.com"]);
    assert_eq!(recipients(&post.submissions[1]), [TO[0], TO[2]]);
    assert_eq!(recipients(&post.submissions[2]), [TO[2]]);
    assert_eq!(
        (post.imports, post.sent, post.has()),
        (1, 1, vec![("M1", vec!["S"])])
    );

    // All of them, or the server does not say which.
    for who in [
        json!(TO),
        json!([]),
        Value::Null,
        json!(["somebody@else.example"]),
    ] {
        let (outcome, post) = send(Post::that([invalid(who)])).await;
        assert_eq!(outcome.unwrap_err().kind, ErrorKind::Invalid);
        assert_eq!(
            (post.submissions.len(), post.sent, post.has()),
            (1, 0, vec![])
        );
    }
}

#[tokio::test]
async fn objections_that_can_be_met() {
    let property =
        |name: &str| Act::Refuse(json!({ "type": "invalidProperties", "properties": [name] }));
    // The server does not know the message that was made in the same request.
    let (outcome, post) = send(Post::that([property("emailId")])).await;
    assert!(outcome.unwrap().saved_to_sent);
    assert_eq!(
        (post.imports, post.sent, post.has()),
        (1, 1, vec![("M1", vec!["S"])])
    );
    assert_eq!(post.submissions[1]["emailId"], "M1");

    // The identity we know of does not exist any more.
    let (outcome, post) = send(Post::that([property("identityId")])).await;
    outcome.unwrap();
    assert_eq!(
        (
            &post.submissions[0]["identityId"],
            &post.submissions[1]["identityId"]
        ),
        (&json!("me1"), &json!("me2"))
    );
    assert_eq!((post.imports, post.sent), (1, 1));

    // Once is enough.
    let (outcome, post) = send(Post::that([property("emailId"), property("emailId")])).await;
    assert_eq!(outcome.unwrap_err().kind, ErrorKind::Invalid);
    assert_eq!(
        (post.submissions.len(), post.sent, post.has()),
        (2, 0, vec![])
    );
}

/// Some servers keep each message once, and here is the draft that the user has written.
#[tokio::test]
async fn the_message_exists_already() {
    let exists = |acts: Vec<Act>| Post {
        refuses_import: Some(json!({ "type": "alreadyExists", "existingId": "mine" })),
        messages: BTreeMap::from([("mine".into(), BTreeSet::from(["D".into()]))]),
        ..Post::that(acts)
    };
    let (outcome, post) = send(exists(vec![Act::Send(Value::Null)])).await;
    assert_eq!(outcome.unwrap().server_id.as_deref(), Some("mine"));
    assert_eq!((post.sent, post.has()), (1, vec![("mine", vec!["S"])]));

    // It was there before, so it stays when it cannot be sent.
    let forbidden = || Act::Refuse(json!({ "type": "forbiddenToSend" }));
    let (outcome, post) = send(exists(vec![Act::SendOnly, forbidden()])).await;
    assert_eq!(outcome.unwrap_err().kind, ErrorKind::Permission);
    assert_eq!((post.sent, post.has()), (0, vec![("mine", vec!["D"])]));
}

#[tokio::test]
async fn refusals_that_are_final() {
    use ErrorKind::{Invalid, Permission, Protocol, Quota, RateLimited};
    let reasons = [
        ("forbiddenFrom", Permission),
        ("forbiddenMailFrom", Permission),
        ("forbiddenToSend", Permission),
        ("tooLarge", Quota),
        ("tooManyRecipients", Quota),
        ("overQuota", Quota),
        ("noRecipients", Invalid),
        ("invalidEmail", Invalid),
        ("rateLimit", RateLimited),
        ("somethingNew", Protocol),
    ];
    for (reason, kind) in reasons {
        let (outcome, post) = send(Post::that([Act::Refuse(json!({ "type": reason }))])).await;
        assert_eq!(outcome.unwrap_err().kind, kind, "{reason}");
        // The user still has the message, in the outbox. Nothing is left on the server.
        assert_eq!(
            (post.submissions.len(), post.sent, post.has()),
            (1, 0, vec![]),
            "{reason}"
        );
    }
    let (outcome, post) = send(Post {
        refuses_import: Some(json!({ "type": "overQuota" })),
        ..Post::default()
    })
    .await;
    assert_eq!(outcome.unwrap_err().kind, ErrorKind::Quota);
    assert_eq!((post.sent, post.has()), (0, vec![]));
}

/// After these errors nothing has been done, which the standard promises.
#[tokio::test]
async fn failures_that_leave_no_doubt() {
    use ErrorKind::{Network, Permission, Protocol, RateLimited};
    let cases: Vec<(Act, ErrorKind)> = vec![
        (Act::Fail("serverUnavailable"), Network),
        (Act::Fail("serverFail"), Protocol),
        (Act::Fail("rateLimit"), RateLimited),
        (Act::Fail("accountReadOnly"), Permission),
        (
            Act::TurnDown(|| Say::Http(429, "Retry-After: 9\r\n", Vec::new())),
            RateLimited,
        ),
        (Act::TurnDown(|| Say::Http(503, "", Vec::new())), Network),
        (Act::TurnDown(|| Say::Http(403, "", Vec::new())), Permission),
        (Act::TurnDown(|| Say::Http(400, "", Vec::new())), Protocol),
    ];
    for (act, kind) in cases {
        let (outcome, post) = send(Post::that([act])).await;
        assert_eq!(outcome.unwrap_err().kind, kind);
        assert_eq!((post.sent, post.has()), (0, vec![]), "{kind:?}");
    }
}

/// The message has been sent, and nobody says so. This must not look like a failure, after which it
/// would be sent once more, nor may it be tried again here.
#[tokio::test]
async fn answers_that_leave_it_open() {
    const LONG: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n{\"methodRes";
    let acts = [
        Act::Omit,
        Act::Fail("serverPartialFail"),
        Act::SendAnd(|| Say::Raw(Vec::new())),
        Act::SendAnd(|| Say::Raw(LONG.into())),
        Act::SendAnd(|| Say::Raw(b"HTTP/1.1 200 OK\r\nContent-Le".to_vec())),
        Act::SendAnd(|| Say::Raw(b"What?\r\n\r\n".to_vec())),
        Act::SendAnd(|| Say::Http(502, "", Vec::new())),
        Act::SendAnd(|| Say::Http(504, "Retry-After: 1\r\n", Vec::new())),
        Act::SendAnd(|| {
            Say::Http(
                500,
                "Content-Type: application/problem+json\r\n",
                b"{}".to_vec(),
            )
        }),
        Act::SendAnd(|| Say::Http(200, "Content-Type: text/html\r\n", b"<html>".to_vec())),
        Act::SendAnd(|| Say::Json(json!({}))),
        Act::SendAnd(|| Say::Json(json!({ "methodResponses": [["EmailSubmission/set", 7, "1"]] }))),
    ];
    for (n, act) in acts.into_iter().enumerate() {
        let (outcome, post) = send(Post::that([act])).await;
        assert_eq!(outcome.unwrap_err().kind, ErrorKind::Uncertain, "case {n}");
        assert_eq!((post.submissions.len(), post.imports), (1, 1), "case {n}");
    }
}

/// The server takes the request and is never heard of again.
#[tokio::test]
async fn a_server_that_falls_silent() {
    let (script, post) = open(Post::that([Act::SendAnd(|| Say::Nothing)])).await;
    let provider = script.provider();
    let (envelope, message) = letter();
    let sending = tokio::spawn(async move { provider.submit(&envelope, &message).await });
    while post.lock().unwrap().submissions.is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // From here on nothing comes over the network, so time can fly.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(30)).await;
    assert!(!sending.is_finished(), "a server may take its time");
    let outcome = tokio::time::timeout(Duration::from_secs(3600), sending)
        .await
        .expect("it gives up some time");
    assert_eq!(outcome.unwrap().unwrap_err().kind, ErrorKind::Uncertain);
    assert_eq!(post.lock().unwrap().submissions.len(), 1);
}
