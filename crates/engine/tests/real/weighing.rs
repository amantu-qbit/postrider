//! Numbers about sending. Run one at a time, because each looks at the whole process:
//! `cargo test -p pr-engine --test real weighing::<name> -- --ignored --exact --nocapture`

use crate::desk::*;
use crate::measuring::{load, memory};
use crate::sending::{draft, hasty, request, sent_folder, subjects};
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Looks at the memory of this process all the time.
struct Scales {
    most: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Scales {
    fn new() -> Self {
        let (most, stop) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (m, s) = (most.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                m.fetch_max((memory() * 1024.0) as u64, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(3));
            }
        });
        Self {
            most,
            stop,
            thread: Some(thread),
        }
    }
    /// The most in MB since the last time.
    fn read(&self) -> f64 {
        self.most.swap(0, Ordering::SeqCst) as f64 / 1024.0
    }
}

impl Drop for Scales {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

async fn heavy(tb: &Testbed, config: fn(&Testbed, &User) -> AccountConfig) {
    let me = tb.user_on(Server::Stalwart, "engine-heavy");
    let ann = tb.user_on(Server::Stalwart, "engine-ann");
    let d = Desk::new(tb).await;
    hasty(&d.engine).await;
    let id = d.add(&me, config(tb, &me)).await.unwrap().id;
    d.until_idle(id).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.bin");
    // Nothing that could be compressed. With the encoding of mail it is a third more.
    let mut noise = Vec::with_capacity(19_000_000);
    let mut x = 7u64;
    while noise.len() < 18_500_000 {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        noise.extend_from_slice(&(x ^ (x >> 29)).to_le_bytes());
    }
    std::fs::write(&path, &noise).unwrap();
    drop(noise);
    // As if it had been chosen in a dialog.
    d.engine.allow_path(&path);

    // Everything has been used once.
    let first = draft(&d.engine, id, &[&ann.name], "small").await;
    d.engine.compose_send(request(first)).await.unwrap();
    let done = async || d.engine.outbox_list(Empty {}).await.unwrap().is_empty();
    d.until("the small one is sent", done).await;
    d.until_idle(id).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    d.engine.trim();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let scales = Scales::new();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = scales.read();
    let large = draft(&d.engine, id, &[&ann.name], "large").await;
    let source = AttachSource::Path {
        path: path.to_str().unwrap().to_owned(),
    };
    let saved = SaveDraftReq {
        draft: large.clone(),
        force: false,
    };
    d.engine.drafts_save(saved).await.unwrap();
    let draft_id = large.id;
    let attach = AttachReq {
        draft_id,
        source,
        inline: false,
    };
    d.engine.drafts_attach(attach).await.unwrap();
    let attaching = scales.read();
    let large = d.engine.drafts_get(DraftRef { draft_id }).await.unwrap();
    assert_eq!(large.attachments.len(), 1);
    let start = Instant::now();
    d.engine.compose_send(request(large)).await.unwrap();
    let (pressed, making) = (start.elapsed(), scales.read());
    // It is only counted. Whoever reads it here has it in the memory that is measured.
    let count = |who: &User, name: &str| tb.imap(who).uids(name).len();
    d.until("the large one is sent", async || count(&ann, "INBOX") == 2)
        .await;
    let (arrived, sending) = (start.elapsed(), scales.read());
    d.until("nothing is left to be done", done).await;
    let sent = sent_folder(tb, &me).unwrap();
    d.until("the copy is in Sent", async || count(&me, &sent) == 2)
        .await;
    d.until_idle(id).await;
    let (filed, filing) = (start.elapsed(), scales.read());
    assert_eq!(subjects(tb, &ann, "INBOX"), ["large", "small"]);
    assert_eq!(subjects(tb, &me, &sent), ["large", "small"]);
    println!(
        "25 MB: at rest {before:.1} MB of memory, attaching {attaching:.1}, compose.send {making:.1} ({pressed:?}), \
         until it has arrived {sending:.1} ({arrived:?}), until everything is filed {filing:.1} ({filed:?}); load {}",
        load()
    );
    d.engine.stop().await;
    // Never in memory as a whole.
    let most = attaching.max(making).max(sending).max(filing);
    assert!(most < before + 15.0, "{most:.1} MB instead of {before:.1}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn a_large_message_by_smtp() {
    let Some(tb) = testbed() else { return };
    heavy(&tb, imap).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn a_large_message_by_jmap() {
    let Some(tb) = testbed() else { return };
    heavy(&tb, jmap).await;
}

/// From the key to the answer, and from there to the inbox of the recipient.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures"]
async fn many_messages() {
    let Some(tb) = testbed() else { return };
    let (me, ann) = (tb.user("engine-many"), tb.user("engine-ann"));
    let d = Desk::new(&tb).await;
    hasty(&d.engine).await;
    let id = d.add(&me, imap(&tb, &me)).await.unwrap().id;
    d.until_idle(id).await;
    let (start, mut took) = (Instant::now(), Vec::new());
    let expected: Vec<String> = (0..200).map(|n| format!("n {n:03}")).collect();
    for subject in &expected {
        let draft = draft(&d.engine, id, &[&ann.name], subject).await;
        let pressed = Instant::now();
        d.engine.compose_send(request(draft)).await.unwrap();
        took.push(pressed.elapsed());
    }
    let written = start.elapsed();
    let count = || tb.imap(&ann).messages("INBOX").len();
    d.until("all have arrived", async || count() >= 200).await;
    let arrived = start.elapsed();
    let sent = sent_folder(&tb, &me).unwrap();
    d.until("all are filed", async || {
        tb.imap(&me).messages(&sent).len() >= 200
    })
    .await;
    let filed = start.elapsed();
    d.until("nothing is left to be done", async || {
        d.engine.outbox_list(Empty {}).await.unwrap().is_empty()
    })
    .await;
    assert_eq!(subjects(&tb, &ann, "INBOX"), expected);
    assert_eq!(subjects(&tb, &me, &sent), expected);
    took.sort();
    println!(
        "compose.send: median {:?}, slowest of 200 {:?}; 200 messages written after {written:?}, arrived after \
         {arrived:?}, filed after {filed:?}; load {}",
        took[100],
        took[199],
        load()
    );
    d.engine.stop().await;
}
