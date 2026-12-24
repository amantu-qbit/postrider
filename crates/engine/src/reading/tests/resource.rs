//! Pictures that are in a message, or attached to a draft.

use super::pictures::{BASE, picture, sources};
use super::*;
use crate::testing::server::{Call, Fault};
use pr_store::NewAttachment;
use pr_types::ErrorKind;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

/// A message with a picture inside of its text, and a file that only claims to be one.
fn with_pictures() -> Bytes {
    let picture = file_with(
        "Content-ID: <logo@example>\nContent-Disposition: inline; filename=\"logo.png\"",
        "image/png",
        PNG,
    );
    let false_one = file(
        "photo.png",
        "image/png",
        b"<html><script>alert(1)</script></html>",
    );
    let report = file("report.pdf", "application/pdf", b"%PDF-1.4");
    let page = html("<p>Hi <img src=\"cid:logo@example\"></p>");
    mail(
        "Subject: In",
        &multipart(
            "mixed",
            &[
                multipart("related", &[page, picture]),
                false_one,
                report,
                file("photo.jpg", "image/jpeg", b"\xff\xd8\xff\xe0 and so on"),
            ],
        ),
    )
}

#[test]
fn pictures_inside_of_a_message() {
    run(async {
        for style in BOTH {
            let b = with(style, [with_pictures()]).await;
            let m = message(&b, "In").await;
            // Known before the message was opened, for the list of files below it.
            let previews: Vec<_> = m
                .attachments
                .iter()
                .map(|a| (a.name.as_str(), a.preview_url.is_some()))
                .collect();
            assert_eq!(
                previews,
                [
                    ("photo.png", true),
                    ("report.pdf", false),
                    ("photo.jpg", true)
                ]
            );
            let body = read(&b, m.id, false).await.unwrap();
            assert_eq!((body.blocked_images, body.images_loaded), (0, false));
            let address = sources(&body.html).pop().unwrap();
            assert_eq!(picture(&b, &address).await.unwrap(), PNG);
            // The one in the text is not listed below it.
            let listed: Vec<_> = body
                .attachments
                .iter()
                .filter(|a| !a.inline)
                .map(|a| a.name.as_str())
                .collect();
            assert_eq!(listed, ["photo.png", "report.pdf", "photo.jpg"]);
            let of = |name: &str| body.attachments.iter().find(|a| a.name == name).unwrap();
            let preview = of("photo.jpg").preview_url.clone().unwrap();
            assert!(
                picture(&b, preview.strip_prefix(BASE).unwrap())
                    .await
                    .unwrap()
                    .starts_with(b"\xff\xd8\xff")
            );
            let false_one = of("photo.png").preview_url.clone().unwrap();
            assert!(
                picture(&b, false_one.strip_prefix(BASE).unwrap())
                    .await
                    .is_none()
            );
            // Not offered, so somebody has guessed it.
            assert!(
                picture(&b, &format!("/part/{}/{}", m.id.0, of("report.pdf").part))
                    .await
                    .is_none()
            );
            assert!(asked(&b).is_empty());

            // What was fetched once is here, also without a connection.
            let fetched = b.server.count(Call::Part) + b.server.count(Call::Raw);
            b.server.offline(true);
            crate::reading::forget(&b.session);
            assert_eq!(picture(&b, &address).await.unwrap(), PNG);
            assert_eq!(
                b.server.count(Call::Part) + b.server.count(Call::Raw),
                fetched
            );
        }
    });
}

#[test]
fn a_picture_that_many_ask_for_is_fetched_once() {
    run(async {
        for style in BOTH {
            let b = Arc::new(with(style, [with_pictures()]).await);
            let body = shown(&b, "In").await;
            let address = sources(&body.html).pop().unwrap();
            let before = b.server.count(Call::Part);
            let gate = Arc::new(Notify::new());
            b.server.fault(Call::Part, Fault::Hold(gate.clone()));
            let tasks: Vec<_> = (0..10)
                .map(|_| (b.clone(), address.clone()))
                .map(|(b, a)| tokio::spawn(async move { picture(&b, &a).await }))
                .collect();
            while b.server.count(Call::Part) == before {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            // One of them goes away. The others get it all the same.
            tasks[0].abort();
            gate.notify_one();
            for t in tasks.into_iter().skip(1) {
                assert_eq!(t.await.unwrap().unwrap(), PNG);
            }
            assert_eq!(b.server.count(Call::Part) - before, 1);
        }
    });
}

#[test]
fn pictures_that_the_user_attaches() {
    run(async {
        let b = with(Style::Folders, []).await;
        let store = &b.session.store;
        let (draft, other) = (
            store.reserve_draft().await.unwrap(),
            store.reserve_draft().await.unwrap(),
        );
        let mut attached = Vec::new();
        for (name, data) in [
            ("a.png", PNG),
            ("b.png", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
        ] {
            let mut file = store.create_file().unwrap();
            file.write_all(data).await.unwrap();
            let new = NewAttachment {
                name: name.into(),
                mime: "image/png".into(),
                content_id: None,
                was_encrypted: false,
            };
            attached.push(
                store
                    .attach(draft, new, file.finish(true).await.unwrap())
                    .await
                    .unwrap()
                    .id,
            );
        }
        assert_eq!(
            picture(&b, &format!("/draft/{}/{}", draft.0, attached[0]))
                .await
                .unwrap(),
            PNG
        );
        // Whatever it says it is.
        assert!(
            picture(&b, &format!("/draft/{}/{}", draft.0, attached[1]))
                .await
                .is_none()
        );
        assert!(
            picture(&b, &format!("/draft/{}/{}", other.0, attached[0]))
                .await
                .is_none()
        );
        assert!(
            picture(&b, &format!("/part/{}/{}", draft.0, attached[0]))
                .await
                .is_none()
        );
        store.detach(draft, &attached[0]).await.unwrap();
        assert!(
            picture(&b, &format!("/draft/{}/{}", draft.0, attached[0]))
                .await
                .is_none()
        );
    });
}

#[test]
fn a_connection_that_fails_costs_one_picture_and_is_noticed() {
    run(async {
        let b = with(Style::Labels, [with_pictures()]).await;
        let address = sources(&shown(&b, "In").await.html).pop().unwrap();
        b.server
            .fault(Call::Part, Fault::Before(ErrorKind::Network));
        assert!(picture(&b, &address).await.is_none());
        assert_eq!(picture(&b, &address).await.unwrap(), PNG);
    });
}
