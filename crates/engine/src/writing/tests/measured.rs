//! What writing costs. The memory is that of the whole program, so these run alone, one after the other:
//! `cargo test -p pr-engine --lib writing::tests::measured -- --ignored --nocapture --test-threads 1`

use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use crate::writing::testing::keys::{ANN, BOB, Gpg, friend, own_key};
use crate::writing::testing::{
    blank, empty, forward, idle, paste, person, raw, raw_part, received, reply_all, save, start,
    stored,
};
use crate::writing::{build, upload};
use pr_types::MessageSource;
use pr_types::api::Draft;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

const MB: usize = 1 << 20;

/// What the system says that this program needs, in kilobytes: now, and at the highest.
fn memory() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let field = |name: &str| {
        let value = status.lines().find_map(|l| l.strip_prefix(name)).unwrap();
        value.trim().split(' ').next().unwrap().parse().unwrap()
    };
    (field("VmRSS:"), field("VmHWM:"))
}

/// Does it, and says how long it took and how much memory it needed. Returns the megabytes.
async fn costs<T>(what: &str, work: impl Future<Output = T>) -> (T, u64) {
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let (before, _) = memory();
    let began = Instant::now();
    let done = work.await;
    let took = began.elapsed();
    let more = memory().1.saturating_sub(before) / 1024;
    println!("{what}: {took:.1?}, {more} MB of memory");
    (done, more)
}

/// The usual, the worst of twenty, and the worst.
async fn times<F: Future<Output = ()>>(what: &str, mut work: impl FnMut(usize) -> F) -> Duration {
    let mut all = Vec::new();
    for n in 0..100 {
        let began = Instant::now();
        work(n).await;
        all.push(began.elapsed());
    }
    all.sort_unstable();
    println!("{what}: {:.1?}, {:.1?}, {:.1?}", all[50], all[95], all[99]);
    all[50]
}

/// Paragraphs, as people write them.
fn prose(length: usize) -> String {
    let mut out = String::new();
    for n in 0.. {
        if out.len() >= length {
            break;
        }
        out.push_str(&format!(
            "<div>This is line {n} of a <b>message</b> that somebody has written &amp; formatted.</div>\n"
        ));
    }
    out
}

fn html(subject: &str, length: usize) -> String {
    let head = format!(
        "From: Ann <ann@example.org>\nTo: Me <me@example.com>, Bob <bob@example.org>\nSubject: {subject}\n\
         Message-ID: <{subject}@example.org>\nMIME-Version: 1.0\nContent-Type: text/html; charset=utf-8"
    );
    raw(&head, &prose(length))
}

/// Everything but the network: that is what a user waits for when a composer opens or a sentence is stored.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement"]
async fn ordinary_messages() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let short = received(&mut b, html("short", 10_000), "short").await;
    let long = received(&mut b, html("long", MB), "long").await;
    let files = |name: &str| {
        let header = format!("Content-Disposition: attachment; filename={name}");
        raw_part("application/pdf", &header, &vec![b'x'; MB])
    };
    let body = format!(
        "--x\nContent-Type: text/plain\n\nThree files\n--x\n{}\n--x\n{}\n--x\n{}\n--x--\n",
        files("1.pdf"),
        files("2.pdf"),
        files("3.pdf")
    );
    let head = "From: Ann <ann@example.org>\nSubject: files\nMessage-ID: <f@x>\nMIME-Version: 1.0\n\
                Content-Type: multipart/mixed; boundary=x";
    let three = received(&mut b, raw(head, &body), "files").await;
    // The first time, its files come from the server.
    start(&b, forward(three)).await.unwrap();

    times("begin an empty message", |_| async {
        drop(blank(&b).await)
    })
    .await;
    times("answer 10 KB of HTML", |_| async {
        drop(start(&b, reply_all(short)).await.unwrap())
    })
    .await;
    times("answer 1 MB of HTML", |_| async {
        drop(start(&b, reply_all(long)).await.unwrap())
    })
    .await;
    times("forward three files of 1 MB", |_| async {
        drop(start(&b, forward(three)).await.unwrap())
    })
    .await;

    for (what, from) in [("10 KB", reply_all(short)), ("1 MB", reply_all(long))] {
        let d = std::cell::RefCell::new(start(&b, from).await.unwrap());
        let usual = times(&format!("save with a quote of {what}"), |n| {
            let mut next = d.borrow().clone();
            next.html = prose(50 * n);
            let (b, d) = (&b, &d);
            async move {
                save(b, &mut next).await;
                *d.borrow_mut() = next;
            }
        })
        .await;
        assert!(usual < Duration::from_millis(500), "{usual:?}");
        let d = d.into_inner();
        times(&format!("build with a quote of {what}"), |_| async {
            drop(build::build(&b.session, &d, 1_800_000_000).await.unwrap())
        })
        .await;
    }
}

/// A draft with a file of this many megabytes that cannot be compressed.
async fn with_file(b: &Bench, size: usize) -> Draft {
    let mut d = empty(b).await;
    let mut data = vec![0u8; size * MB];
    rand::fill(&mut data[..]);
    paste(b, &d, "film.mp4", &data).await;
    drop(data);
    save(b, &mut d).await;
    // As it is in the store, with the file.
    let d = stored(b, d.id).await;
    assert_eq!(d.attachments[0].size, (size * MB) as u64);
    d
}

/// `size`: of the file that has to be in it, in megabytes.
async fn read(m: &Arc<dyn MessageSource>, size: usize) {
    let (mut from, mut buffer, mut length) = (m.open().await.unwrap(), vec![0; 65536], 0);
    loop {
        let n = from.read(&mut buffer).await.unwrap();
        if n == 0 {
            break;
        }
        length += n as u64;
    }
    assert_eq!(length, m.len());
    assert!(length > (size * MB) as u64, "{length} bytes");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures the memory of the whole program, so it has to run alone"]
async fn a_large_file_that_is_sent_openly() {
    let b = idle().await;
    let d = with_file(&b, 25).await;
    let (built, more) = costs("build with a file of 25 MB", async {
        build::build(&b.session, &d, 1_800_000_000).await.unwrap()
    })
    .await;
    assert!(more < 8, "{more} MB");
    let ((), more) = costs("read the message with it", read(&built.copies[0].1, 25)).await;
    assert!(more < 8, "{more} MB");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures the memory of the whole program, so it has to run alone"]
async fn a_large_file_that_is_encrypted_for_many() {
    let Some(gpg) = Gpg::new() else { return };
    let b = idle().await;
    let mut d = with_file(&b, 25).await;
    own_key(&b).await;
    for email in [ANN, BOB, "carl@example.net", "dora@example.net"] {
        friend(&b, &gpg, email).await;
    }
    d.to = vec![person("Ann", ANN)];
    d.bcc = [BOB, "carl@example.net", "dora@example.net"]
        .map(|email| person("", email))
        .to_vec();
    (d.sign, d.encrypt) = (true, true);
    save(&b, &mut d).await;
    let (built, more) = costs("encrypt a file of 25 MB four times", async {
        build::build(&b.session, &d, 1_800_000_000).await.unwrap()
    })
    .await;
    assert_eq!(built.copies.len(), 4);
    assert!(more < 24, "{more} MB");
    let ((), more) = costs("read a copy of it", read(&built.copies[0].1, 25)).await;
    assert!(more < 8, "{more} MB");
}

/// What a sentence costs in a draft with a large file: writing the message for the queue.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures the memory of the whole program, so it has to run alone"]
async fn a_copy_of_a_draft_with_a_large_file() {
    let b = idle().await;
    let mut d = with_file(&b, 20).await;
    for n in 0..3 {
        d.html = format!("<div>Sentence {n}</div>");
        costs("save the next sentence", save(&b, &mut d)).await;
        let (done, more) = costs(
            "queue the draft with its file of 20 MB",
            upload::upload(&b.session, d.id),
        )
        .await;
        done.unwrap();
        assert!(more < 8, "{more} MB");
    }
}
