//! Servers that differ from the one in the testbed, played by a small one of our own.

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Request, Response};
use pr_caldav::CalDav;
use pr_net::{NetContext, NetOptions};
use pr_types::{
    CalendarProvider, Credential, ErrorKind, EventChange, EventData, KnownEvents, StaticCredential,
};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

/// What was asked: method, path, body, and whether there was a sign-in.
#[derive(Debug, Clone)]
struct Asked {
    method: String,
    path: String,
    body: String,
    signed_in: bool,
    /// The answer may be compressed.
    gzip: bool,
}
type Answers = Arc<dyn Fn(&Asked) -> (u16, Vec<(&'static str, String)>, String) + Send + Sync>;

struct Fake {
    port: u16,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Fake {
    async fn start(answers: Answers) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (answers, log) = (answers.clone(), log.clone());
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |r: Request<Incoming>| {
                        let (answers, log) = (answers.clone(), log.clone());
                        async move {
                            let asked = Asked {
                                method: r.method().to_string(),
                                path: r.uri().path().to_owned(),
                                signed_in: r.headers().contains_key("authorization"),
                                gzip: r
                                    .headers()
                                    .get("accept-encoding")
                                    .is_some_and(|v| v.to_str().is_ok_and(|v| v.contains("gzip"))),
                                body: String::from_utf8(
                                    r.into_body().collect().await.unwrap().to_bytes().to_vec(),
                                )
                                .unwrap(),
                            };
                            let (status, headers, body) = answers(&asked);
                            log.lock().unwrap().push(asked);
                            let mut out = Response::builder().status(status);
                            for (n, v) in headers {
                                out = out.header(n, v);
                            }
                            Ok::<_, Infallible>(out.body(Full::new(Bytes::from(body))).unwrap())
                        }
                    });
                    let io = hyper_util::rt::TokioIo::new(stream);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, service)
                        .await;
                });
            }
        });
        Self { port, asked }
    }
    fn client(&self) -> CalDav {
        let net = NetContext::new(NetOptions::default()).unwrap();
        let password = StaticCredential(Credential::Password("secret".to_owned().into()));
        let url = format!("http://127.0.0.1:{}/", self.port);
        CalDav::new(net, &url, "me".into(), Arc::new(password))
    }
    fn calendar(&self) -> String {
        format!("http://127.0.0.1:{}/cal/work/", self.port)
    }
    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }
}

fn multi(inner: &str) -> (u16, Vec<(&'static str, String)>, String) {
    let text = format!(
        r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/">{inner}</d:multistatus>"#
    );
    (207, Vec::new(), text)
}
fn has(href: &str, props: &str) -> String {
    format!(
        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop>\
         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
    )
}
const ICS: &str = "<c:calendar-data>BEGIN:VCALENDAR\nEND:VCALENDAR</c:calendar-data>";

#[tokio::test]
async fn a_server_without_sync_that_writes_addresses_in_its_own_way() {
    let fake = Fake::start(Arc::new(|q| {
        if q.body.contains("sync-collection") {
            return (501, Vec::new(), String::new());
        }
        if q.body.contains("multiget") {
            assert!(q.body.contains("/cal/work/b%20c.ics") && !q.body.contains("a.ics"));
            return multi(&has(
                "/cal/work/b c.ics".replace(' ', "%20").as_str(),
                &format!("<d:getetag>\"2\"</d:getetag>{ICS}"),
            ));
        }
        assert!(q.body.contains("calendar-query"));
        multi(&format!(
            "{}{}{}",
            has("/cal/work/", "<d:getetag>\"0\"</d:getetag>"),
            has("/cal/work/%61.ics", "<d:getetag>\"1\"</d:getetag>"),
            has("/cal/work/b%20c.ics", "<d:getetag>\"2\"</d:getetag>"),
        ))
    }))
    .await;
    let known = KnownEvents::from([
        ("/cal/work/a.ics".to_owned(), Some("\"1\"".to_owned())),
        ("/cal/work/gone.ics".to_owned(), Some("\"9\"".to_owned())),
    ]);
    let c = fake.client();
    let news = c.changes(&fake.calendar(), None, &known).await.unwrap();
    assert_eq!(news.changed.len(), 1);
    assert_eq!(
        news.all.unwrap(),
        ["/cal/work/a.ics", "/cal/work/b%20c.ics"]
    );
    // It is not asked again for what it does not have.
    let before = fake.asked().len();
    c.changes(&fake.calendar(), news.state.as_deref(), &known)
        .await
        .unwrap();
    assert!(
        !fake.asked()[before..]
            .iter()
            .any(|q| q.body.contains("sync-collection"))
    );
}

#[tokio::test]
async fn an_answer_in_parts_is_put_together() {
    let fake = Fake::start(Arc::new(|q| {
        if q.body.contains("multiget") {
            let one = |n: u8| has(&format!("/cal/work/{n}.ics"), &format!("<d:getetag>\"{n}\"</d:getetag>{ICS}"));
            return multi(&format!("{}{}", one(1), one(2)));
        }
        let tag = "<d:getetag>\"x\"</d:getetag>";
        if q.body.contains("<d:sync-token>half</d:sync-token>") {
            return multi(&format!("{}<d:sync-token>end</d:sync-token>", has("/cal/work/2.ics", tag)));
        }
        multi(&format!(
            "{}<d:response><d:href>/cal/work/</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response>\
             <d:sync-token>half</d:sync-token>",
            has("/cal/work/1.ics", tag)
        ))
    }))
    .await;
    let news = fake
        .client()
        .changes(&fake.calendar(), None, &KnownEvents::new())
        .await
        .unwrap();
    assert_eq!((news.changed.len(), news.more), (2, false));
    assert_eq!(news.state.as_deref(), Some("token:end"));
}

#[tokio::test]
async fn nobody_else_gets_the_password() {
    let other = Fake::start(Arc::new(|_| (200, Vec::new(), String::new()))).await;
    let to = format!("http://127.0.0.1:{}/dav/", other.port);
    let fake = Fake::start(Arc::new(move |q| match q.path.as_str() {
        "/.well-known/caldav" => (301, vec![("location", to.clone())], String::new()),
        _ => multi(&has(
            "/",
            &format!("<c:calendar-home-set><d:href>{to}</d:href></c:calendar-home-set>"),
        )),
    }))
    .await;
    assert!(fake.client().calendars().await.is_err());
    let foreign = format!("http://127.0.0.1:{}/cal/", other.port);
    let error = fake
        .client()
        .changes(&foreign, None, &KnownEvents::new())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Permission);
    assert!(other.asked().is_empty(), "{:?}", other.asked());
    assert!(fake.asked().iter().all(|q| q.signed_in));
}

#[tokio::test]
async fn calendars_by_way_of_the_user() {
    let fake = Fake::start(Arc::new(|q| match (q.path.as_str(), q.method.as_str()) {
        ("/.well-known/caldav", _) => (404, Vec::new(), String::new()),
        ("/", _) => multi(&has("/", "<d:current-user-principal><d:href>/me/</d:href></d:current-user-principal>")),
        ("/me/", _) => multi(&has("/me/", "<c:calendar-home-set><d:href>/cal/</d:href></c:calendar-home-set>")),
        ("/cal/", _) => {
            let kind = "<d:resourcetype><d:collection/><c:calendar/></d:resourcetype>";
            multi(&[
                has("/cal/", "<d:resourcetype><d:collection/></d:resourcetype>"),
                has("/cal/work/", &format!("{kind}<d:displayname>Work &amp; more</d:displayname><a:calendar-color>#FF0000FF</a:calendar-color>")),
                has("/cal/tasks/", &format!("{kind}<c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set>")),
                has("/cal/read%20me/", &format!("{kind}<d:current-user-privilege-set><d:privilege><d:read/></d:privilege></d:current-user-privilege-set>")),
            ].concat())
        }
        _ => (404, Vec::new(), String::new()),
    }))
    .await;
    let all = fake.client().calendars().await.unwrap();
    let short: Vec<_> = all
        .iter()
        .map(|c| (c.name.as_str(), c.writable, c.color.as_deref()))
        .collect();
    assert_eq!(
        short,
        [
            ("Work & more", true, Some("#ff0000")),
            ("read me", false, None)
        ]
    );
    assert_eq!(all[0].remote_id, fake.calendar());
}

#[tokio::test]
async fn a_server_that_changes_what_it_gets_is_asked_again() {
    let fake = Fake::start(Arc::new(|_| {
        (201, vec![("etag", "W/\"1\"".to_owned())], String::new())
    }))
    .await;
    let change = EventChange {
        remote_id: None,
        version: None,
        uid: "a/b".into(),
        ics: "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".into(),
        data: EventData::default(),
        before: None,
    };
    let written = fake.client().save(&fake.calendar(), &change).await.unwrap();
    assert_eq!(written.version, None);
    assert!(written.remote_id.starts_with("/cal/work/a_b-"));
    // Without a version nothing is overwritten.
    let blind = EventChange {
        remote_id: Some(written.remote_id),
        ..change
    };
    let n = fake.asked().len();
    assert_eq!(
        fake.client()
            .save(&fake.calendar(), &blind)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Conflict
    );
    assert_eq!(fake.asked().len(), n);
}

#[tokio::test]
async fn a_state_that_the_server_has_forgotten_leads_to_a_list() {
    let fake = Fake::start(Arc::new(|q| {
        if q.body.contains("sync-collection") {
            let text = r#"<d:error xmlns:d="DAV:"><d:valid-sync-token/></d:error>"#;
            return (403, Vec::new(), text.to_owned());
        }
        multi(&has("/cal/work/a.ics", "<d:getetag>\"1\"</d:getetag>"))
    }))
    .await;
    let known = KnownEvents::from([("/cal/work/a.ics".to_owned(), Some("\"1\"".to_owned()))]);
    let news = fake
        .client()
        .changes(&fake.calendar(), Some("token:old"), &known)
        .await
        .unwrap();
    assert!(news.changed.is_empty());
    assert_eq!(news.all.unwrap(), ["/cal/work/a.ics"]);
}

/// Apache writes `"1-gzip"`, and nginx `W/"1"`. No server takes either of them for its own `"1"`.
#[tokio::test]
async fn the_version_of_an_event_is_not_that_of_a_compressed_answer() {
    let fake = Fake::start(Arc::new(|asked| {
        let etag = if asked.gzip { "\"1-gzip\"" } else { "\"1\"" };
        (200, vec![("etag", etag.into())], "BEGIN:VCALENDAR".into())
    }))
    .await;
    let calendar = fake.calendar();
    let event = fake.client().event(&calendar, "1.ics").await.unwrap();
    assert_eq!(event.version.as_deref(), Some("\"1\""));
}
