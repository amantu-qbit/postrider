//! Many recipients and large attachments.

use super::world::*;
use pr_mime::Content;
use pr_types::api::KeySource;
use pr_types::{ErrorKind, MessageSource, Result};
use std::sync::Arc;

#[test]
fn a_hundred_recipients() {
    run(async {
        let b = bench().await;
        own(&b, &key(&b, ME)).await;
        let people: Vec<String> = (0..100).map(|n| format!("p{n}@example.org")).collect();
        let mut last = None;
        for p in &people {
            let k = key(&b, p);
            known(&b, &k, KeySource::Autocrypt).await;
            last = Some(k);
        }
        let to: Vec<&str> = people.iter().map(String::as_str).collect();
        let (visible, hidden) = to.split_at(90);
        let bcc = hidden.iter().map(|e| (*e).to_owned()).collect();
        let copies = Letter {
            bcc,
            ..Letter::to(visible, "To all")
        }
        .send(&b)
        .await;
        assert_eq!(copies.len(), 11);
        assert_eq!(copies.iter().map(|(to, _)| to.len()).sum::<usize>(), 100);

        // The last of them gets the keys of the others, too.
        let mut theirs = bench_of(&people[99]).await;
        own(&theirs, &last.unwrap()).await;
        known(&theirs, &key(&theirs, ME), KeySource::Autocrypt).await;
        let raw = copies.last().unwrap().1.clone();
        assert_eq!(text(&receive(&theirs, raw).await.unwrap()).trim(), "To all");
        keys_changed(&mut theirs).await;
        theirs
            .until("everybody is known", async || {
                let known = crate::keys::list(&theirs.session).await.unwrap();
                known
                    .iter()
                    .filter(|k| k.emails[0].starts_with('p'))
                    .count()
                    == 91
            })
            .await;
    });
}

/// Something large that is made while it is read, and fails if it has to.
struct Large {
    length: u64,
    fails: bool,
}

#[async_trait::async_trait]
impl MessageSource for Large {
    fn len(&self) -> u64 {
        self.length
    }
    async fn open(&self) -> Result<Box<dyn tokio::io::AsyncRead + Send + Unpin>> {
        use tokio::io::AsyncReadExt as _;
        let there = if self.fails {
            self.length / 2
        } else {
            self.length
        };
        Ok(Box::new(tokio::io::repeat(b'x').take(there)))
    }
}

async fn with_attachment(length: u64, fails: bool) -> pr_mime::Entity {
    let attachment = pr_mime::Attachment {
        name: "data.bin".into(),
        mime: "application/octet-stream".into(),
        content_id: None,
        source: Arc::new(Large { length, fails }),
    };
    let text = Some("Look at this".into());
    Content {
        text,
        attachments: vec![attachment],
        ..Content::default()
    }
    .into_entity()
    .await
    .unwrap()
}

#[test]
fn large_attachments() {
    run(async {
        let b = bench().await;
        own(&b, &key(&b, ME)).await;
        let me = identity(&b).await;
        let wish = || Letter::to(&[ME], "").wish(&b);
        let mut copies = crate::keys::protect(
            &b.session,
            &me,
            with_attachment(90 << 20, false).await,
            wish(),
        )
        .await
        .unwrap();
        let copy = copies.next().await.unwrap().unwrap();
        assert!(copies.next().await.unwrap().is_none());
        assert!(
            copy.content.len() < 4 << 20,
            "it is easy to compress: {}",
            copy.content.len()
        );

        // Only in pieces, or not at all.
        let mut only_signed = wish();
        only_signed.encrypt = false;
        let e = crate::keys::protect(
            &b.session,
            &me,
            with_attachment(90 << 20, false).await,
            only_signed,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(e.kind, ErrorKind::Invalid);
        assert!(e.message.contains("too large"));

        // An attachment that cannot be read must not be sent as half of one.
        let mut copies = crate::keys::protect(
            &b.session,
            &me,
            with_attachment(1 << 20, true).await,
            wish(),
        )
        .await
        .unwrap();
        for _ in 0..2 {
            assert!(copies.next().await.is_err());
        }
    });
}

/// Whoever stops waiting for a copy can ask for it again.
#[test]
fn a_copy_that_was_given_up_is_not_lost() {
    run(async {
        let b = bench().await;
        own(&b, &key(&b, ME)).await;
        known(&b, &key(&b, ANN), KeySource::Autocrypt).await;
        let letter = Letter {
            bcc: vec![ANN.into()],
            ..Letter::to(&[ME], "x")
        };
        let mut copies = letter.protect(&b).await.unwrap();
        let mut who = Vec::new();
        for _ in 0..5 {
            // On a fast computer it may be there at once.
            if let Ok(Ok(Some(copy))) =
                tokio::time::timeout(std::time::Duration::ZERO, copies.next()).await
            {
                who.extend(copy.recipients);
            }
        }
        while let Some(copy) = copies.next().await.unwrap() {
            who.extend(copy.recipients);
        }
        assert_eq!(who, [ME, ANN]);
    });
}
