//! The index follows the messages, whatever happens to either.

use super::*;
use crate::Content;
use crate::db::{Commit, Lane};
use crate::search::{find, index};
use crate::testing::{block_on, keys};
use pr_types::api::Coverage;
use rand::prelude::*;
use rand::rngs::StdRng;
use rusqlite::Connection;
use std::path::Path;
use std::time::Duration;

impl Home {
    async fn write(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<()> + Send + 'static) {
        let done = self
            .store
            .write(Lane::Normal, Commit::Alone, move |w| Ok(f(w.conn)?));
        done.await.unwrap();
    }

    async fn number(&self, sql: &'static str) -> i64 {
        self.store
            .read(Lane::Normal, move |c| {
                Ok(c.query_row(sql, [], |r| r.get(0))?)
            })
            .await
            .unwrap()
    }

    /// Close the store and open it again.
    async fn restart(&mut self) {
        self.store.close().await.unwrap();
        self.store = open(&self.dir).await;
    }

    async fn coverage(&self) -> Coverage {
        self.page("", 0, 0).await.coverage
    }

    async fn set_text(&self, id: MessageId, text: &str) {
        let body = BodyText {
            text: Some(text.into()),
            ..BodyText::default()
        };
        self.store
            .set_content(
                id,
                Content {
                    body,
                    ..Content::default()
                },
            )
            .await
            .unwrap();
    }

    async fn is_right(&self) {
        assert_eq!(self.store.verify().await.unwrap(), [""; 0]);
    }
}

#[test]
fn a_message_is_found_from_when_it_is_stored_until_it_is_deleted() {
    block_on(async {
        let home = Home::new().await;
        let ids = home
            .add(vec![
                letter("plan").preview("the beginning"),
                letter("other").text("something"),
            ])
            .await;
        let id = ids[0];
        assert_eq!(home.find("beginning is:unread").await, "plan");
        home.set_text(id, "the beginning and the end").await;
        assert_eq!(home.find("\"the end\"").await, "plan");
        home.set_text(id, "all new").await;
        assert_eq!(home.find("\"the end\"").await, "");
        assert_eq!(home.find("\"all new\"").await, "plan");
        home.is_right().await;

        // Deleted from this device, but not from the server.
        home.store
            .write(Lane::Normal, Commit::Alone, move |w| w.drop_content(id.0))
            .await
            .unwrap();
        assert_eq!(home.find("\"all new\"").await, "plan");
        assert_eq!(home.matching("something", &ids).await.matching, [ids[1]]);
        assert_eq!(home.matching("something", &ids).await.text_needed, []);
        home.is_right().await;

        home.store
            .write(Lane::Normal, Commit::Alone, move |w| w.purge(id.0))
            .await
            .unwrap();
        assert_eq!(home.find("\"all new\"").await, "");
        assert_eq!(home.find("plan").await, "");
        assert_eq!(home.matching("plan", &ids).await, Matches::default());
        assert_eq!(home.number("SELECT count(*) FROM search_docsize").await, 1);
        home.is_right().await;
    });
}

#[test]
fn a_search_never_finds_half_of_what_is_being_written() {
    block_on(async {
        let home = Home::new().await;
        home.add(vec![letter("start")]).await;
        let store = home.store.clone();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let is_done = done.clone();
        // Both readers are busy while the writer is.
        let search = move |store: Store| {
            let done = is_done.clone();
            async move {
                let mut most = 0;
                loop {
                    let is_last = done.load(std::sync::atomic::Ordering::Acquire);
                    let view = View::Search {
                        query: "flock".into(),
                        account_id: None,
                    };
                    let req = ListReq {
                        view,
                        offset: 0,
                        limit: 500,
                        preview: false,
                    };
                    let page = store.search(req, Vec::new()).await.unwrap();
                    assert_eq!(page.total as usize, page.items.len());
                    assert_eq!(page.total % 3, 0, "three come at a time");
                    assert!(page.total >= most, "none of them goes away");
                    most = page.total;
                    if is_last {
                        return most;
                    }
                }
            }
        };
        let searches = [
            tokio::spawn(search(store.clone())),
            tokio::spawn(search(store)),
        ];
        for n in 0..40 {
            let bird = |b| letter(&format!("bird {n} {b}")).text("flock");
            home.add((0..3).map(bird).collect()).await;
        }
        done.store(true, std::sync::atomic::Ordering::Release);
        for s in searches {
            assert_eq!(s.await.unwrap(), 120);
        }
        home.is_right().await;
    });
}

#[test]
fn what_is_encrypted_does_not_get_into_the_index() {
    block_on(async {
        let home = Home::new().await;
        let secret = letter("envelope")
            .text("treasure island")
            .preview("treasure")
            .file("map.pdf")
            .with(|m| {
                m.headers.content_type = Some("multipart/encrypted".into());
                m.headers.content_protocol = Some("application/pgp-encrypted".into());
            });
        // Known from the start, and found out only when it was downloaded.
        let ids = home
            .add(vec![secret, letter("later").preview("treasure")])
            .await;
        assert_eq!(home.find("treasure").await, "later");
        let headers = MessageHeaders {
            subject: "later".into(),
            content_type: Some("multipart/encrypted".into()),
            content_protocol: Some("application/pgp-encrypted".into()),
            ..MessageHeaders::default()
        };
        let body = BodyText {
            text: Some("treasure".into()),
            ..BodyText::default()
        };
        let content = Content {
            body,
            preview: None,
            parts: Some(vec![part(0, "encrypted.asc")]),
            headers: Some(headers),
        };
        home.store.set_content(ids[1], content).await.unwrap();
        let encrypted = "SELECT count(*) FROM message WHERE traits & 1";
        assert_eq!(
            home.number(encrypted).await,
            2,
            "the test has made two of them"
        );
        assert_eq!(home.find("treasure").await, "");
        assert_eq!(home.find("island").await, "");
        assert_eq!(home.find("envelope").await, "envelope");
        assert_eq!(home.find("filename:map").await, "envelope");
        // There is no text to wait for.
        assert_eq!(home.matching("treasure", &ids).await, Matches::default());
        home.is_right().await;
    });
}

#[test]
fn an_index_of_another_version_is_made_again_in_portions() {
    block_on(async {
        let mut home = Home::new().await;
        home.complete().await;
        let mails = (0..8).map(|n| letter(&format!("mail {n}")).text("common"));
        let ids = home.add(mails.collect()).await;
        assert_eq!(home.coverage().await, Coverage::Complete);
        home.write(|c| {
            c.execute("UPDATE meta SET value = 1 WHERE key = 'search_version'", [])
                .map(drop)
        })
        .await;
        home.restart().await;
        assert_eq!(home.find("common").await, "");
        assert_eq!(home.coverage().await, Coverage::Partial);
        assert_eq!(home.matching("common", &ids).await.text_needed, ids);

        // The newest first, three at a time. What happens meanwhile is not missed.
        assert!(home.store.catch_up().await.unwrap().is_some());
        assert_eq!(home.find("common").await, "mail 7, mail 6, mail 5");
        home.is_right().await;
        home.add(vec![letter("mail 8").text("common")]).await;
        home.set_text(ids[7], "changed").await;
        home.set_text(ids[0], "changed").await;
        let gone = ids[1].0;
        home.store
            .write(Lane::Normal, Commit::Alone, move |w| w.purge(gone))
            .await
            .unwrap();
        assert_eq!(home.find("common").await, "mail 8, mail 6, mail 5");
        home.restart().await;
        assert_eq!(home.coverage().await, Coverage::Partial);
        assert_eq!(home.find("common").await, "mail 8, mail 6, mail 5");
        let mut steps = 0;
        while home.store.catch_up().await.unwrap().is_some() {
            steps += 1;
            home.is_right().await;
        }
        assert_eq!(steps, 2);
        assert_eq!(
            home.find("common").await,
            "mail 8, mail 6, mail 5, mail 4, mail 3, mail 2"
        );
        assert_eq!(home.find("changed").await, "mail 7, mail 0");
        assert_eq!(home.coverage().await, Coverage::Complete);
    });
}

/// A mailbox that has been used for a while.
async fn used(dice: &mut StdRng) -> (Home, Vec<MessageId>) {
    let home = Home::new().await;
    let mut ids = Vec::new();
    for n in 0..20 {
        let text: String = (0..30)
            .map(|_| format!("word{} ", dice.random_range(0..200)))
            .collect();
        ids.extend(
            home.add(vec![
                letter(&format!("mail {n}")).text(&text),
                letter("same"),
            ])
            .await,
        );
    }
    (home, ids)
}

#[test]
fn a_damaged_index_is_made_again() {
    let mut dice = StdRng::seed_from_u64(3);
    let damage = [
        "UPDATE search_data SET block = zeroblob(length(block)) WHERE id > 10",
        "UPDATE search_data SET block = substr(block, 1, length(block) / 2) WHERE id > 10",
        "DELETE FROM search_data WHERE id > 10",
        "UPDATE search_fact SET data = x'0102'",
        "UPDATE search_fact SET data = substr(data, 1, length(data) - 1)",
    ];
    for sql in damage {
        for who in ["search", "write", "verify"] {
            block_on(async {
                let (mut home, ids) = used(&mut dice).await;
                home.complete().await;
                let before = home.find("word1 OR word2 OR word3").await;
                // Straight into the tables, which FTS5 forbids for good reasons.
                home.write(move |c| c.execute(sql, []).map(drop)).await;
                // What it has in memory would hide it.
                home.restart().await;
                match who {
                    "search" => {
                        let page = home.page("word1", 0, 10).await;
                        assert!(
                            page.items.is_empty() && page.coverage == Coverage::Partial,
                            "{sql}"
                        );
                    }
                    // Mail must come in, whatever the index is like.
                    "write" => home.set_text(ids[0], "word1").await,
                    _ => assert_ne!(home.store.verify().await.unwrap(), [""; 0], "{sql}"),
                }
                while home.store.catch_up().await.unwrap().is_some() {}
                if who != "write" {
                    home.is_right().await;
                    assert_eq!(
                        home.find("word1 OR word2 OR word3").await,
                        before,
                        "{sql} {who}"
                    );
                    assert_eq!(home.coverage().await, Coverage::Complete);
                }
            });
        }
    }
}

#[test]
fn what_nobody_would_notice_is_found_by_looking_for_it() {
    let mut dice = StdRng::seed_from_u64(5);
    for sql in [
        "DELETE FROM search_idx",
        "DELETE FROM search_docsize WHERE id % 2",
        "UPDATE search_docsize SET sz = x'0100000000000000'",
        "DELETE FROM search_fact",
    ] {
        block_on(async {
            let (mut home, _) = used(&mut dice).await;
            let before = home.find("word1 OR word2 OR word3").await;
            home.write(move |c| c.execute(sql, []).map(drop)).await;
            home.restart().await;
            assert_ne!(home.store.verify().await.unwrap(), [""; 0], "{sql}");
            while home.store.catch_up().await.unwrap().is_some() {}
            home.is_right().await;
            assert_eq!(home.find("word1 OR word2 OR word3").await, before, "{sql}");
        });
    }
}

#[test]
fn no_damage_of_the_index_makes_the_store_panic_or_refuse_mail() {
    for seed in 0..30 {
        let mut dice = StdRng::seed_from_u64(seed);
        block_on(async {
            let (mut home, ids) = used(&mut dice).await;
            let bytes: [u32; 6] = dice.random();
            home.write(move |c| {
                let mut s =
                    c.prepare("SELECT id, block FROM search_data ORDER BY random() LIMIT 3")?;
                let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let rows = rows.collect::<rusqlite::Result<Vec<(i64, Vec<u8>)>>>()?;
                for ((id, mut block), n) in rows.into_iter().zip(bytes.chunks(2)) {
                    let at = n[0] as usize % block.len().max(1);
                    if let Some(b) = block.get_mut(at) {
                        *b = n[1].to_le_bytes()[0];
                    }
                    c.execute(
                        "UPDATE search_data SET block = ?2 WHERE id = ?1",
                        rusqlite::params![id, block],
                    )?;
                }
                Ok(())
            })
            .await;
            home.restart().await;
            for word in 0..20 {
                home.page(
                    &format!("word{word} OR \"word{} word{word}\"", word + 1),
                    0,
                    10,
                )
                .await;
            }
            home.add(vec![letter("new").text("word1")]).await;
            home.set_text(ids[dice.random_range(0..ids.len())], "word1")
                .await;
            home.store.verify().await.unwrap();
            while home.store.catch_up().await.unwrap().is_some() {}
            while home.store.tidy(Duration::ZERO).await.unwrap() {}
            home.is_right().await;
        });
    }
}

#[test]
fn many_small_changes_leave_an_index_that_is_quick_to_search() {
    block_on(async {
        let mut dice = StdRng::seed_from_u64(4);
        let home = Home::new().await;
        for n in 0..300 {
            let text: String = (0..40)
                .map(|_| format!("word{} ", dice.random_range(0..2000)))
                .collect();
            home.add(vec![letter(&format!("mail {n}")).text(&text)])
                .await;
        }
        let before = home.find("word1 OR word2 OR word3").await;
        // Every piece has to be looked at for every word.
        let pieces = "SELECT count(DISTINCT segid) FROM search_idx";
        let many = home.number(pieces).await;
        while home.store.tidy(Duration::ZERO).await.unwrap() {}
        let few = home.number(pieces).await;
        assert!(few <= 12 && few <= many, "{few} of {many}");
        assert_eq!(home.find("word1 OR word2 OR word3").await, before);
        home.is_right().await;

        // Each page of the index has a page of the file for itself.
        let spilled =
            "SELECT count(*) FROM dbstat WHERE name = 'search_data' AND pagetype = 'overflow'";
        assert_eq!(home.number(spilled).await, 0);
        let longest = home
            .number("SELECT max(length(block)) FROM search_data")
            .await;
        assert!((3500..=3981).contains(&longest), "{longest}");
    });
}

#[test]
fn a_crash_loses_neither_mail_nor_its_words() {
    block_on(async {
        let mut home = Home::new().await;
        let mut place = home.dir.path().join("store");
        for n in 0..12 {
            home.add(vec![letter(&format!("mail {n}")).text("common")])
                .await;
            // What a program that was killed leaves behind.
            let copy = home.dir.path().join(format!("copy{n}"));
            copy_all(&place, &copy);
            home.store = Store::open_with(copy.clone(), keys(), false).await.unwrap();
            place = copy;
            home.is_right().await;
            assert_eq!(home.page("common", 0, 0).await.total, n + 1);
        }
    });
}

fn copy_all(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_all(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

#[test]
fn what_runs_often_uses_an_index() {
    block_on(async {
        let home = Home::new().await;
        let plans = home.store.read(Lane::Normal, |c| {
            let mut out = Vec::new();
            for sql in [
                find::HITS,
                find::NEXT_BLOCK,
                index::OLDER,
                index::FACT,
                index::PLACES,
            ] {
                let mut s = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                let n = s.parameter_count();
                let plan = s.query_map(rusqlite::params_from_iter((0..n).map(|_| 1)), |r| {
                    r.get::<_, String>(3)
                })?;
                out.push((sql, plan.collect::<rusqlite::Result<Vec<_>>>()?.join("; ")));
            }
            Ok(out)
        });
        for (sql, plan) in plans.await.unwrap() {
            assert!(
                !plan.contains("SCAN") || plan.contains("VIRTUAL TABLE INDEX"),
                "{sql}\n{plan}"
            );
            assert!(!plan.contains("TEMP B-TREE"), "{sql}\n{plan}");
        }
    });
}
