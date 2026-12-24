//! Which pictures are shown, and what is asked of whom for that.

use super::*;
use crate::reading::{resource, sender_trust};
use pr_types::api::{BlockSenderReq, RemoteImages, TrustSenderReq};
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

pub(super) const BASE: &str = "pr-resource://localhost";

/// Addresses of the pictures in a text, without what they all begin with.
pub(super) fn sources(html: &str) -> Vec<String> {
    let after = html
        .split("src=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next());
    after
        .map(|s| {
            s.strip_prefix(BASE)
                .unwrap_or_else(|| panic!("{s} is not ours"))
                .replace("&amp;", "&")
        })
        .collect()
}

/// The picture at this address, if there is one.
pub(super) async fn picture(b: &Bench, path: &str) -> Option<Vec<u8>> {
    let r = resource(&b.session, path).await;
    match r.status {
        200 => {
            assert!(r.content_type.starts_with("image/"), "{}", r.content_type);
            Some(r.body)
        }
        404 => {
            assert!(r.body.is_empty());
            None
        }
        other => panic!("{other}"),
    }
}

/// A newsletter with one picture from the web.
fn newsletter(subject: &str, more: &str) -> Bytes {
    mail(
        &format!("Subject: {subject}\n{more}"),
        &html(&format!(
            "<p>Look <img src=\"https://img.example.org/{subject}.png\" alt=\"x\"></p>"
        )),
    )
}

fn everything_is_a_picture(b: &Bench) {
    web(b, |_| async { Ok(PNG.into()) });
}

/// Whether the pictures of this message are shown without being asked for.
async fn shows(b: &Bench, subject: &str) -> bool {
    b.session.reading.web.clear();
    let id = message(b, subject).await.id;
    let body = read(b, id, false).await.unwrap();
    let addresses = sources(&body.html);
    assert_eq!(
        (body.images_loaded, body.blocked_images),
        (!addresses.is_empty(), u32::from(addresses.is_empty())),
        "{subject}"
    );
    for a in &addresses {
        assert!(picture(b, a).await.is_some(), "{subject}");
    }
    let asked = asked(b);
    assert_eq!(asked.len(), addresses.len(), "{subject}: {asked:?}");
    !addresses.is_empty()
}

async fn trust(b: &Bench, sender: &str, allow_images: bool) {
    sender_trust(
        &b.session,
        TrustSenderReq {
            sender: sender.into(),
            allow_images,
        },
    )
    .await
    .unwrap();
}

#[test]
fn nothing_is_loaded_unless_the_user_wants_it() {
    run(async {
        for style in BOTH {
            let b = with(style, [newsletter("One", ""), newsletter("Two", "")]).await;
            everything_is_a_picture(&b);
            let id = message(&b, "One").await.id;
            let body = read(&b, id, false).await.unwrap();
            assert_eq!((body.blocked_images, body.images_loaded), (1, false));
            assert!(!body.html.contains("img.example.org"), "{}", body.html);
            assert!(asked(&b).is_empty());

            // Only this once.
            let body = read(&b, id, true).await.unwrap();
            assert_eq!((body.blocked_images, body.images_loaded), (0, true));
            // Making the text asks for nothing, showing it does.
            assert!(asked(&b).is_empty());
            let address = sources(&body.html).pop().unwrap();
            assert_eq!(picture(&b, &address).await.unwrap(), PNG);
            assert_eq!(asked(&b), ["GET https://img.example.org/One.png"]);
            // Scrolling back needs no second request.
            assert!(picture(&b, &address).await.is_some());
            assert!(asked(&b).is_empty());
            assert!(!shows(&b, "Two").await);
            assert!(!read(&b, id, false).await.unwrap().images_loaded);
        }
    });
}

#[test]
fn an_address_that_we_did_not_make_leads_nowhere() {
    run(async {
        let b = with(
            Style::Folders,
            [newsletter("One", ""), newsletter("Two", "")],
        )
        .await;
        everything_is_a_picture(&b);
        let id = message(&b, "One").await.id;
        let address = sources(&read(&b, id, true).await.unwrap().html)
            .pop()
            .unwrap();
        let other = message(&b, "Two").await.id;
        let mut wrong: Vec<String> = [
            "",
            "/",
            "/img",
            "/img/",
            "/img/1",
            "/img/1/x/https://img.example.org/One.png",
            "//img.example.org/One.png",
            "https://img.example.org/One.png",
            "/IMG/1",
            "/etc/passwd",
            "/part",
            "/part/",
            "/part/1",
            "/part/x/1",
            "/part/1/%zz",
            "/part/99999999/1",
            "/part/-1/1",
            "/part/1/../../x",
            "/draft/1/x",
            "/draft/",
            "/draft/x/y",
            "/\u{0}",
            "/img/%00",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        wrong.push(address.replace(&format!("/{}/", id.0), &format!("/{}/", other.0)));
        // Another signature, another address, or a part of it.
        for at in address.rfind(&format!("/{}/", id.0)).unwrap() + 3..address.len() {
            let other = if address[at..].starts_with('A') {
                "B"
            } else {
                "A"
            };
            wrong.push(format!("{}{other}{}", &address[..at], &address[at + 1..]));
            wrong.push(address[..at].to_owned());
        }
        for address in &wrong {
            assert!(picture(&b, address).await.is_none(), "{address}");
        }
        assert!(asked(&b).is_empty());
        // Another start of the program makes other addresses.
        let mut b = b;
        b.restart().await;
        everything_is_a_picture(&b);
        assert!(picture(&b, &address).await.is_none());
        assert!(asked(&b).is_empty());
    });
}

#[test]
fn a_trusted_sender_has_to_be_the_real_one() {
    let passed = verdict("dmarc=pass header.from=example.org");
    let failed = verdict("dmarc=fail header.from=example.org");
    let silent = verdict("spf=pass smtp.mailfrom=example.org");
    let mails = [
        newsletter("Passed", &passed),
        newsletter("Failed", &failed),
        newsletter("Silent", &silent),
        newsletter("Unchecked", ""),
        newsletter(
            "Another",
            &format!(
                "From: Eve <eve@example.net>\n{}",
                verdict("dmarc=pass header.from=example.net")
            ),
        ),
        newsletter(
            "Both",
            &format!("From: ann@example.org, eve@example.net\n{passed}"),
        ),
    ];
    run(async move {
        for (n, how) in ["allowed", "domain", "saved", "written to"]
            .into_iter()
            .enumerate()
        {
            let b = with(BOTH[n % 2], mails.clone()).await;
            everything_is_a_picture(&b);
            match how {
                "allowed" => trust(&b, "ann@example.org", true).await,
                "domain" => trust(&b, "@example.org", true).await,
                "saved" => contact(&b, "Ann", "ann@example.org").await,
                _ => wrote_to(&b, "ann@example.org").await,
            }
            let by_decision = matches!(how, "allowed" | "domain");
            // The usual setting is that only a decision counts.
            assert_eq!(shows(&b, "Unchecked").await, by_decision, "{how}");
            set(&b, |s| s.load_remote_images = RemoteImages::Contacts);
            // A server that never says anything about senders is no reason to load nothing at all.
            for (subject, expected) in [
                ("Passed", true),
                ("Failed", true),
                ("Silent", true),
                ("Unchecked", true),
                ("Another", false),
                ("Both", false),
            ] {
                assert_eq!(
                    shows(&b, subject).await,
                    expected,
                    "{how}, not checked: {subject}"
                );
            }
            checks_senders(&b);
            for (subject, expected) in [
                ("Passed", true),
                ("Failed", false),
                ("Silent", false),
                ("Unchecked", false),
                ("Another", false),
                ("Both", false),
            ] {
                assert_eq!(
                    shows(&b, subject).await,
                    expected,
                    "{how}, checked: {subject}"
                );
            }
        }
    });
}

#[test]
fn other_settings_for_pictures() {
    run(async {
        let b = with(
            Style::Folders,
            [
                newsletter("In", ""),
                newsletter("Forged", &verdict("dmarc=fail header.from=example.org")),
            ],
        )
        .await;
        b.server.deliver("Junk", newsletter("Junk", ""));
        let mut b = b;
        b.settled().await;
        everything_is_a_picture(&b);
        checks_senders(&b);
        set(&b, |s| s.load_remote_images = RemoteImages::Always);
        assert!(shows(&b, "In").await);
        // It would only tell them that somebody reads what they send.
        assert!(!shows(&b, "Junk").await);
        set(&b, |s| s.load_remote_images = RemoteImages::Contacts);
        assert!(!shows(&b, "In").await);
        contact(&b, "Ann", "ann@example.org").await;
        assert!(
            !shows(&b, "In").await,
            "the server has said nothing about this one"
        );
        // Whoever is blocked is not trusted, whatever else was said about them.
        let b = with(Style::Folders, [newsletter("In", "")]).await;
        everything_is_a_picture(&b);
        trust(&b, "ann@example.org", true).await;
        assert!(shows(&b, "In").await);
        crate::reading::sender_block(
            &b.session,
            BlockSenderReq {
                sender: "ann@example.org".into(),
                blocked: true,
            },
        )
        .await
        .unwrap();
        assert!(!shows(&b, "In").await);
    });
}

#[test]
fn taking_trust_back_works_at_once() {
    run(async {
        let b = with(Style::Folders, [newsletter("In", "")]).await;
        everything_is_a_picture(&b);
        trust(&b, "ann@example.org", true).await;
        let address = sources(&shown(&b, "In").await.html).pop().unwrap();
        trust(&b, "ann@example.org", false).await;
        assert!(picture(&b, &address).await.is_none());
        assert!(asked(&b).is_empty());
        // The user may still ask for them.
        let id = message(&b, "In").await.id;
        read(&b, id, true).await.unwrap();
        assert!(picture(&b, &address).await.is_some());
    });
}

#[test]
fn only_pictures_are_passed_on() {
    run(async {
        let b = with(Style::Folders, [newsletter("In", "")]).await;
        let id = message(&b, "In").await.id;
        let address = sources(&read(&b, id, true).await.unwrap().html)
            .pop()
            .unwrap();
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
        for wrong in [
            "",
            "<html></html>",
            svg,
            "<?xml version=\"1.0\"?><svg/>",
            "GIF",
            "%PDF-1.4",
        ] {
            let answer = Bytes::copy_from_slice(wrong.as_bytes());
            web(&b, move |_| std::future::ready(Ok(answer.clone())));
            assert!(picture(&b, &address).await.is_none(), "{wrong}");
        }
        let huge: Bytes = [PNG, &vec![0; 10 << 20]].concat().into();
        web(&b, move |_| std::future::ready(Ok(huge.clone())));
        assert!(picture(&b, &address).await.is_none());
        // What went wrong is tried again.
        assert_eq!(asked(&b).len(), 7);
        everything_is_a_picture(&b);
        assert!(picture(&b, &address).await.is_some());
    });
}

#[test]
fn six_at_a_time_and_each_once() {
    run(async {
        let many: String = (0..40)
            .map(|i| format!("<img src=\"https://img.example.org/{i}.png\">"))
            .collect();
        let b = Arc::new(with(Style::Folders, [mail("Subject: In", &html(&many))]).await);
        let id = message(&b, "In").await.id;
        let addresses = sources(&read(&b, id, true).await.unwrap().html);
        assert_eq!(addresses.len(), 40);
        let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (n, m) = (now.clone(), most.clone());
        web(&b, move |_| {
            let (n, m) = (n.clone(), m.clone());
            async move {
                m.fetch_max(n.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
                n.fetch_sub(1, Ordering::SeqCst);
                Ok(PNG.into())
            }
        });
        // The webview asks for all of them, and a second window does the same.
        let mut tasks = Vec::new();
        for a in addresses.iter().chain(&addresses) {
            let (b, a) = (b.clone(), a.clone());
            tasks.push(tokio::spawn(async move { picture(&b, &a).await }));
        }
        for t in tasks {
            assert!(t.await.unwrap().is_some());
        }
        assert_eq!(most.load(Ordering::SeqCst), 6);
        assert_eq!(asked(&b).len(), 40);
    });
}

#[test]
fn nobody_loads_pictures_after_the_lock() {
    run(async {
        let many: String = (0..8)
            .map(|i| format!("<img src=\"https://img.example.org/{i}.png\">"))
            .collect();
        let b = Arc::new(with(Style::Folders, [mail("Subject: In", &html(&many))]).await);
        let id = message(&b, "In").await.id;
        let addresses = sources(&read(&b, id, true).await.unwrap().html);
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let g = gate.clone();
        web(&b, move |_| {
            let g = g.clone();
            async move {
                g.acquire().await.unwrap().forget();
                Ok(PNG.into())
            }
        });
        let tasks: Vec<_> = addresses
            .into_iter()
            .map(|a| (b.clone(), a))
            .map(|(b, a)| tokio::spawn(async move { picture(&b, &a).await }))
            .collect();
        while b.session.reading.web.stand_in.lock().unwrap().asked.len() < 6 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        b.session.shut(true);
        crate::reading::forget(&b.session);
        gate.add_permits(100);
        for t in tasks {
            t.await.unwrap();
        }
        // Two were waiting for their turn. They are not asked for any more, and nothing is kept.
        assert_eq!(asked(&b).len(), 6);
        assert_eq!(b.session.reading.web.kept(), 0);
    });
}

#[test]
fn whoever_looks_away_ends_the_download() {
    run(async {
        let b = Arc::new(with(Style::Folders, [newsletter("In", "")]).await);
        let id = message(&b, "In").await.id;
        let address = sources(&read(&b, id, true).await.unwrap().html)
            .pop()
            .unwrap();
        struct Going(Arc<AtomicUsize>);
        impl Drop for Going {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let gone = Arc::new(AtomicUsize::new(0));
        let g = gone.clone();
        web(&b, move |_| {
            let going = Going(g.clone());
            async move {
                std::future::pending::<()>().await;
                drop(going);
                Ok(PNG.into())
            }
        });
        let (first, a) = (b.clone(), address.clone());
        let first = tokio::spawn(async move { picture(&first, &a).await });
        while b
            .session
            .reading
            .web
            .stand_in
            .lock()
            .unwrap()
            .asked
            .is_empty()
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        first.abort();
        while gone.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        everything_is_a_picture(&b);
        assert!(picture(&b, &address).await.is_some());
    });
}
