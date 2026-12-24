//! How long the user waits until something is safely on the disk. Not a test, so it has to be asked for:
//! `cargo test --profile bench-fast -p pr-store --lib speed -- --ignored --nocapture`

use super::{Outgoing, sent};
use crate::model::desk::{Desk, Kind, Style};
use crate::testing::block_on;
use crate::{NewAttachment, NewFile};
use pr_types::api::Draft;
use std::time::Instant;
use tokio::io::AsyncWriteExt;

const MB: usize = 1024 * 1024;

fn print(what: &str, mut ms: Vec<f64>) {
    ms.sort_by(f64::total_cmp);
    let at = |share: usize| ms[(ms.len() - 1) * share / 100];
    println!(
        "{what:<58} n {:>3}   median {:>7.1}   p95 {:>7.1}   max {:>7.1} ms",
        ms.len(),
        at(50),
        at(95),
        at(100)
    );
}

async fn big_file(d: &Desk, size: usize) -> NewFile {
    let mut f = d.store.create_file().unwrap();
    let portion = vec![b'x'; 64 * 1024];
    for _ in 0..size / portion.len() {
        f.write_all(&portion).await.unwrap();
    }
    f.finish(false).await.unwrap()
}

#[test]
#[ignore = "measures"]
fn what_waits_for_the_disk() {
    block_on(async {
        let mut d = Desk::open(Style::plain(Kind::Folders), 1, true).await;
        let (mut save, mut attach, mut write) = (Vec::new(), Vec::new(), Vec::new());
        let (mut enqueue, mut hand_out, mut answer) = (Vec::new(), Vec::new(), Vec::new());
        let since = |start: Instant| start.elapsed().as_secs_f64() * 1000.0;

        let mut draft = d.draft("Long").await;
        for n in 0..100 {
            let word = format!("<p>word {n} and another one</p>");
            let html = word.repeat(100 * 1024 / word.len());
            let new = Draft { html, ..draft };
            let start = Instant::now();
            d.store.save_draft(new, false).await.unwrap();
            save.push(since(start));
            draft = d
                .store
                .draft(d.store.draft_uploads().await.unwrap()[0].id)
                .await
                .unwrap();
        }

        for n in 0..10 {
            let id = d.draft(&format!("Letter {n}")).await.id;
            let new = NewAttachment {
                name: "big.bin".into(),
                ..NewAttachment::default()
            };
            let file = big_file(&d, 20 * MB).await;
            let start = Instant::now();
            d.store.attach(id, new, file).await.unwrap();
            attach.push(since(start));

            let mut m: Outgoing = d.outgoing(id).await;
            let start = Instant::now();
            // As it is sent, in Base64.
            m.copies[0].file = big_file(&d, 27 * MB).await;
            write.push(since(start));
            m.send_at = d.store.now();
            let start = Instant::now();
            d.store.enqueue(m).await.unwrap();
            enqueue.push(since(start));
            let start = Instant::now();
            let s = d.hand_out().await.unwrap();
            hand_out.push(since(start));
            let start = Instant::now();
            sent(&d, &s).await;
            answer.push(since(start));
        }
        print("save_draft, 100 KB of text", save);
        print("attach, 20 MB (written before)", attach);
        print(
            "create_file, write, finish, 27 MB (done by the engine)",
            write,
        );
        print("enqueue, a message of 27 MB", enqueue);
        print("next_sending", hand_out);
        print("sent", answer);
        println!(
            "load: {}",
            std::fs::read_to_string("/proc/loadavg").unwrap_or_default()
        );
    });
}
