use super::*;
use crate::accounts::testing::{Nobody, open_again, reopen, reopen_after};
use crate::diagnostics::diagnostics;
use crate::settings;
use crate::testing::server::{Call, FakeServer, Fault, Style, mail};
use crate::testing::{Bench, INBOX, in_time};
use pr_types::Flags;
use pr_types::api::{Action, AppEvent, Settings, Target, ThreadRow};
use std::path::Path;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

const HOUR: Timestamp = 3600;
const DAY: Timestamp = 24 * HOUR;
/// Files of the store, the second one only while it is open.
const DATABASE: [&str; 2] = ["mail.db", "mail.db-wal"];

fn run_test(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

/// Without a server, in a world where time passes only when the test says so.
fn run_paused<F: Future<Output = ()>>(
    bench: impl Future<Output = Bench>,
    test: impl FnOnce(Arc<Session>) -> F,
) {
    run_paused_after(bench, async |_, _| (), test);
}

/// The same, after something has happened to the files of the store. The first folder has them as they were
/// while the program was running, the second one as it has left them.
fn run_paused_after<F: Future<Output = ()>>(
    bench: impl Future<Output = Bench>,
    meanwhile: impl AsyncFnOnce(&Path, &Path),
    test: impl FnOnce(Arc<Session>) -> F,
) {
    let real = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut bench = real.block_on(bench);
    real.block_on(async {
        let running = tempfile::tempdir().unwrap();
        let path = bench.session.options.data_dir.with_file_name("store");
        for file in DATABASE {
            std::fs::copy(path.join(file), running.path().join(file)).unwrap();
        }
        let host = bench.session.host.clone();
        let meanwhile = async |path: &Path| meanwhile(running.path(), path).await;
        reopen_after(&mut bench, host, Nobody, 1, meanwhile).await;
    });
    let paused = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    paused.block_on(async {
        // The clock would jump to the next timer whenever everybody waits for the store. As long as something
        // like this is going on, it does not.
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let holding = tokio::task::spawn_blocking(move || ended.recv());
        test(bench.session.clone()).await;
        drop(end);
        let _ = holding.await;
    });
}

/// Let time pass until this is so. Returns how much it was.
async fn pass_until(longest: Duration, mut check: impl AsyncFnMut() -> bool) -> Option<Duration> {
    let start = Instant::now();
    while !check().await {
        if start.elapsed() >= longest {
            return None;
        }
        tokio::time::advance(Duration::from_secs(5)).await;
        for _ in 0..5 {
            // The store answers in real time.
            std::thread::sleep(Duration::from_micros(100));
            tokio::task::yield_now().await;
        }
    }
    Some(start.elapsed())
}

async fn pass(time: Duration) {
    pass_until(time, async || false).await;
}

/// Wait for the end of the `n`th time that everything is tidied up. A step that is still running would work
/// with settings that have been changed meanwhile.
async fn until_tidied(s: &Session, n: u32) {
    for _ in 0..3000 {
        if s.timers.tidied.load(Ordering::Relaxed) >= n {
            return;
        }
        tokio::time::advance(TIDY_PAUSE).await;
        std::thread::sleep(Duration::from_millis(5));
        tokio::task::yield_now().await;
    }
    panic!("it does not come to an end");
}

fn letter(subject: &str) -> bytes::Bytes {
    mail("Ann Example <ann@example.org>", subject, "Text")
}

/// With read messages of these subjects in the inbox, the last one on top.
async fn with(subjects: &[&str]) -> Bench {
    let server = FakeServer::new(Style::Folders);
    for (i, s) in subjects.iter().enumerate() {
        let id = server.deliver_at("INBOX", letter(s), 1_790_000_000 + i as i64);
        server.flag(id, Flags::SEEN, Flags::empty());
    }
    Bench::new(server).await
}

/// What the method for actions does.
async fn snooze(b: &Bench, subject: &str, until: Timestamp) {
    b.act(b.thread(subject).await, Action::Snooze { until })
        .await;
    b.session.time_jumped();
}

async fn inbox(s: &Session) -> Vec<ThreadRow> {
    s.store.list(INBOX, 0, 500).await.unwrap().items
}
async fn has(s: &Session, subject: &str) -> bool {
    inbox(s).await.iter().any(|t| t.subject == subject)
}
async fn snooze_alone(s: &Session, subject: &str, until: Timestamp) {
    let ids = inbox(s)
        .await
        .iter()
        .filter(|t| t.subject == subject)
        .map(|t| t.id)
        .collect();
    s.store
        .act(
            Target::Threads {
                ids,
                view: Some(INBOX),
            },
            Action::Snooze { until },
        )
        .await
        .unwrap();
    s.time_jumped();
}

/// Until this is so, or for much longer than it should take.
async fn until(what: &str, mut check: impl AsyncFnMut() -> bool) {
    for _ in 0..3000 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{what}: this has not happened");
}

fn clock() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

// ── The alarm ──

#[test]
fn time_left_is_counted_from_within_the_current_second() {
    let ms = Duration::from_millis;
    assert_eq!(remaining(110, 100, ms(0)), ms(10_000));
    assert_eq!(remaining(110, 100, ms(250)), ms(9_750));
    assert_eq!(remaining(101, 100, ms(999)), AT_ONCE);
    assert_eq!(
        remaining(100, 100, ms(500)),
        AT_ONCE,
        "never nothing at all, or the task would spin"
    );
    assert_eq!(remaining(5, 100, ms(0)), AT_ONCE);
    assert_eq!(
        remaining(i64::MAX, i64::MIN, ms(0)),
        Duration::from_secs(i64::MAX as u64)
    );
}

#[test]
fn a_snoozed_conversation_comes_back_unread_when_its_time_has_come() {
    run_test(async {
        let mut b = with(&["Lunch", "Rent"]).await;
        let time = b.session.now() + HOUR;
        snooze(&b, "Lunch", time).await;
        b.settled().await;
        assert_eq!(b.inbox().await, ["Rent"]);
        b.session.pass_time(HOUR - 60);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(b.inbox().await, ["Rent"], "a minute too early");
        b.settled().await;
        b.session.pass_time(61);
        b.event("the interface hears of it", |e| {
            matches!(e, AppEvent::ThreadsChanged { .. }).then_some(())
        })
        .await;
        b.until("it is back at the top", async || {
            b.inbox().await == ["Lunch", "Rent"]
        })
        .await;
        let row = b.row("Lunch").await.unwrap();
        assert_eq!(
            (row.unread_count, row.returned_at, row.snoozed_until),
            (1, Some(time), None)
        );
        b.settled().await;
        let there = b
            .server
            .messages("INBOX")
            .into_iter()
            .find(|m| m.subject == "Lunch");
        let there = there.expect("the server has it in the inbox again");
        assert!(
            !there.flags.contains(Flags::SEEN),
            "other devices show it as unread"
        );
    });
}

/// Nothing is hurried here, so the task has to hit the second.
#[test]
fn it_comes_back_within_a_second_of_its_time_even_if_another_was_to_come_first() {
    run_test(async {
        let mut b = with(&["Lunch", "Rent"]).await;
        reopen(&mut b, Nobody, 1).await;
        let s = b.session.clone();
        s.tasks.spawn(run(s.clone()));
        let start = s.now();
        snooze_alone(&s, "Rent", start + DAY).await;
        // By now the task sleeps for a minute. The next one is due before that.
        tokio::time::sleep(Duration::from_millis(200)).await;
        snooze_alone(&s, "Lunch", start + 3).await;
        until("it is back", async || has(&s, "Lunch").await).await;
        let late = clock() - (start + 3) as f64;
        println!("it came back {:.0} ms after its time", late * 1000.0);
        // Promised is one second. The rest is for a computer that has too much to do.
        assert!((0.0..4.0).contains(&late), "{late}");
        assert!(!has(&s, "Rent").await);
        s.end().await.unwrap();
    });
}

#[test]
fn what_became_due_while_the_program_was_not_running_comes_back_at_the_start() {
    run_test(async {
        let mut b = with(&["Lunch", "Rent"]).await;
        let due = b.session.now() + 1;
        snooze(&b, "Lunch", due).await;
        snooze(&b, "Rent", due + DAY).await;
        reopen(&mut b, Nobody, 1).await;
        let s = b.session.clone();
        until("the second is over", async || s.now() > due).await;
        assert!(inbox(&s).await.is_empty());
        s.tasks.spawn(run(s.clone()));
        until("it is back", async || has(&s, "Lunch").await).await;
        assert_eq!(inbox(&s).await.len(), 1);
        s.end().await.unwrap();
    });
}

#[test]
fn the_clock_can_be_set_back_and_forth() {
    run_test(async {
        let b = with(&["Lunch"]).await;
        snooze(&b, "Lunch", b.session.now() + HOUR).await;
        let still_away = async |why: &str| {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(b.inbox().await.is_empty(), "{why}");
        };
        b.session.pass_time(-10 * DAY);
        still_away("it is ten days earlier now").await;
        b.session.pass_time(10 * DAY + HOUR / 2);
        still_away("half of the time has passed").await;
        b.session.pass_time(-HOUR);
        still_away("the clock was corrected").await;
        b.session.pass_time(2 * HOUR);
        b.until("it is back", async || b.inbox().await == ["Lunch"])
            .await;
        // It has been there. Nothing makes it go away again.
        b.session.pass_time(-3 * HOUR);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(b.inbox().await, ["Lunch"]);
    });
}

#[test]
fn many_can_come_back_at_the_same_time_and_none_twice() {
    run_test(async {
        // More than the store wakes in one transaction.
        let subjects: Vec<String> = (0..230).map(|n| format!("Letter {n}")).collect();
        let b = with(&subjects.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let ids: Vec<_> = inbox(&b.session).await.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), 230);
        let everything = Target::Threads {
            ids,
            view: Some(INBOX),
        };
        b.act(
            everything,
            Action::Snooze {
                until: b.session.now() + HOUR,
            },
        )
        .await;
        assert!(b.inbox().await.is_empty());
        b.session.pass_time(2 * HOUR);
        b.until("all are back", async || {
            inbox(&b.session).await.len() == 230
        })
        .await;
        assert!(
            inbox(&b.session)
                .await
                .iter()
                .all(|t| t.unread_count == 1 && t.returned_at.is_some())
        );
        assert_eq!(b.session.store.next_wakeup().await.unwrap(), None);
    });
}

// ── What the store has left for later ──

/// Conversations of three messages each.
async fn with_conversations(n: u32) -> Bench {
    let server = FakeServer::new(Style::Folders).with(|o| o.page = 1000);
    for i in 0..n {
        for part in 0..3 {
            let answer = match part {
                0 => String::new(),
                _ => format!(
                    "In-Reply-To: <{i}.0@fake.example>\r\nReferences: <{i}.0@fake.example>\r\n"
                ),
            };
            let raw = format!(
                "From: ann@example.org\r\nTo: me@example.com\r\nSubject: {}Topic {i}\r\nMessage-ID: <{i}.{part}@fake.example>\r\n\
                 {answer}Date: Wed, 23 Dec 2026 09:0{part}:00 +0000\r\n\r\nText\r\n",
                if part == 0 { "" } else { "Re: " },
            );
            server.deliver_at("INBOX", raw, 1_790_000_000 + i64::from(i * 10 + part));
        }
    }
    Bench::new(server).await
}

/// Messages per conversation in the inbox, and how many conversations of each kind.
async fn sizes(s: &Session) -> Vec<(u32, usize)> {
    let mut out = std::collections::BTreeMap::new();
    for t in inbox(s).await {
        *out.entry(t.message_count).or_insert(0) += 1;
    }
    out.into_iter().collect()
}

async fn choose_conversations(s: &Arc<Session>, on: bool) {
    let new = Settings {
        conversations: on,
        ..(*s.settings()).clone()
    };
    settings::set(s, new, false).await.unwrap();
}

#[test]
fn conversations_are_grouped_anew_when_the_setting_changes_even_in_the_middle_of_it() {
    run_test(async {
        let mut b = with_conversations(150).await;
        let s = b.session.clone();
        assert_eq!(sizes(&s).await, [(3, 150)]);
        choose_conversations(&s, false).await;
        b.event("the list has changed", |e| {
            matches!(e, AppEvent::ThreadsChanged { .. }).then_some(())
        })
        .await;
        b.until("every message is alone", async || {
            sizes(&s).await == [(1, 450)]
        })
        .await;
        let mut heard = s.bus.overhear();
        choose_conversations(&s, true).await;
        b.until("they are together again", async || {
            sizes(&s).await == [(3, 150)]
        })
        .await;
        // Lists that were not complete until then are asked for again.
        in_time("nothing is left to be done", async {
            while !matches!(
                heard.next().await,
                Some(AppEvent::CoverageChanged { error: None, .. })
            ) {}
        })
        .await;
        // Whatever has been done by the time the user changes their mind once more, the last word counts.
        for wait in [0, 1, 5, 20, 60, 150] {
            choose_conversations(&s, false).await;
            tokio::time::sleep(Duration::from_millis(wait)).await;
            choose_conversations(&s, true).await;
        }
        b.until("the last word counts", async || {
            s.store.catch_up().await.unwrap().is_none() && sizes(&s).await == [(3, 150)]
        })
        .await;
        assert_eq!(s.store.verify().await.unwrap(), [""; 0]);
        b.settled().await;
    });
}

#[test]
fn lists_hear_of_it_when_the_store_has_caught_up() {
    run_test(async {
        let mut b = with_conversations(20).await;
        for (on, offline) in [(false, false), (true, true)] {
            b.server.offline(offline);
            b.until("the account knows", async || {
                b.account().is_online() != offline
            })
            .await;
            // Whatever has been said before that is not meant.
            while let Ok(Some(_)) =
                tokio::time::timeout(Duration::from_millis(100), b.events.next()).await
            {
            }
            choose_conversations(&b.session.clone(), on).await;
            let error = b
                .event("lists can look again", |e| match e {
                    AppEvent::CoverageChanged { error, .. } => Some(error.clone()),
                    _ => None,
                })
                .await;
            assert_eq!(
                error.is_some(),
                offline,
                "what is missing for another reason still is"
            );
            assert_eq!(sizes(&b.session).await.len(), 1);
            assert!(b.session.store.catch_up().await.unwrap().is_none());
        }
    });
}

#[test]
fn grouping_goes_on_after_a_restart_in_the_middle_of_it() {
    run_test(async {
        let mut b = with_conversations(150).await;
        b.settings.conversations = false;
        b.session
            .store
            .set_settings(b.settings.clone())
            .await
            .unwrap();
        while b.session.store.catch_up().await.unwrap().is_some() {}
        b.settings.conversations = true;
        b.session
            .store
            .set_settings(b.settings.clone())
            .await
            .unwrap();
        assert!(b.session.store.catch_up().await.unwrap().is_some());
        let halfway = sizes(&b.session).await;
        assert!(halfway.len() > 1, "a part has been done: {halfway:?}");
        b.restart().await;
        b.until("the rest is done", async || {
            sizes(&b.session).await == [(3, 150)]
        })
        .await;
        assert_eq!(b.session.store.verify().await.unwrap(), [""; 0]);
    });
}

#[test]
fn an_account_whose_removal_was_interrupted_disappears_after_the_next_start() {
    run_test(async {
        let mut b = with_conversations(100).await;
        let messages = async |b: &Bench| b.session.store.statistics().await.unwrap().messages;
        assert_eq!(messages(&b).await, 300);
        {
            // The first step hides it, the rest takes longer than this.
            let mut removal = pin!(b.session.store.remove_account(b.id));
            while !b.session.store.accounts().await.unwrap().is_empty() {
                let _ = tokio::time::timeout(Duration::from_millis(1), removal.as_mut()).await;
            }
        }
        let left = messages(&b).await;
        println!("{left} messages were left when the program ended");
        b.restart().await;
        b.until("nothing is left", async || messages(&b).await == 0)
            .await;
    });
}

// ── Tidying up ──

/// How many texts are here.
async fn texts(s: &Session) -> u64 {
    s.store.statistics().await.unwrap().texts
}

/// With the texts of five messages that came this many days ago, for each number.
async fn with_texts(days: &[i64]) -> Bench {
    let server = FakeServer::new(Style::Folders);
    for days in days {
        for n in 0..5 {
            server.deliver_at(
                "INBOX",
                letter(&format!("Letter {days}/{n}")),
                clock() as i64 - days * DAY,
            );
        }
    }
    let b = Bench::new(server).await;
    b.until("the texts are here", async || {
        texts(&b.session).await == 5 * days.len() as u64
    })
    .await;
    b
}

async fn keep_days(s: &Arc<Session>, days: u32) {
    let new = Settings {
        offline_days: days,
        ..(*s.settings()).clone()
    };
    settings::set(s, new, false).await.unwrap();
}

/// Tidy up until there is nothing more to do. How many steps that takes depends on how busy this computer is.
async fn tidy_all(s: &Session) {
    for _ in 1..1000 {
        match tidy(s).await.unwrap() {
            TIDY_PAUSE => {}
            TIDY_EVERY => return,
            // An account is still at work, for example with the texts that have just come back.
            MINUTE => tokio::time::sleep(Duration::from_millis(5)).await,
            other => panic!("it waits {other:?}"),
        }
    }
    panic!("this never ends")
}

#[test]
fn texts_outside_of_the_window_go_away_and_come_back() {
    run_test(async {
        let mut b = with_texts(&[60]).await;
        let s = b.session.clone();
        keep_days(&s, 30).await;
        b.settled().await;
        tidy_all(&s).await;
        assert_eq!(texts(&s).await, 0);
        assert_eq!(b.inbox().await.len(), 5, "only the texts");
        keep_days(&s, 0).await;
        b.until("they are here again", async || texts(&s).await == 5)
            .await;
        tidy_all(&s).await;
        assert_eq!(texts(&s).await, 5, "and they stay");
    });
}

#[test]
fn tidying_waits_while_an_account_is_at_work_or_has_something_to_do() {
    run_test(async {
        let mut b = with_texts(&[60]).await;
        let s = b.session.clone();
        keep_days(&s, 30).await;
        b.settled().await;
        // A sync that takes long.
        let go = Arc::new(Notify::new());
        b.server.fault(Call::Sync, Fault::Hold(go.clone()));
        b.server.deliver("INBOX", letter("New"));
        b.until("the server is asked", async || !is_quiet(&s).await.unwrap())
            .await;
        assert_eq!(tidy(&s).await.unwrap(), MINUTE);
        b.until("the status says so", async || {
            b.account().status().state == SyncPhase::Syncing
        })
        .await;
        assert_eq!(tidy(&s).await.unwrap(), MINUTE);
        go.notify_one();
        b.settled().await;
        // An operation that the server does not answer.
        b.server.fault(Call::Apply, Fault::Hold(go.clone()));
        b.act(b.thread("New").await, Action::Star).await;
        assert_eq!(tidy(&s).await.unwrap(), MINUTE);
        assert_eq!(texts(&s).await, 6);
        go.notify_one();
        b.settled().await;
        // One that waits for a connection does not count.
        b.server.offline(true);
        b.until("the connection is gone", async || !b.account().is_online())
            .await;
        b.act(b.thread("New").await, Action::Unstar).await;
        assert!(s.store.queued_operations(None).await.unwrap() > 0);
        b.until("it is not trying to connect", async || {
            is_quiet(&s).await.unwrap()
        })
        .await;
        while tidy(&s).await.unwrap() != TIDY_EVERY {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(texts(&s).await, 1);
    });
}

#[test]
fn it_begins_minutes_after_the_start_or_after_a_change_of_mind() {
    run_paused(with_texts(&[60, 40, 20]), async |s| {
        let within = |time: Option<Duration>, expected: std::ops::Range<Duration>| {
            let time = time.expect("it happens");
            println!("tidied up after {time:?}");
            assert!(expected.contains(&time), "{time:?} instead of {expected:?}");
        };
        let soon = TIDY_FIRST..2 * TIDY_FIRST;
        s.store
            .set_settings(Settings {
                offline_days: 50,
                ..Settings::default()
            })
            .await
            .unwrap();
        s.tasks.spawn(run(s.clone()));
        within(
            pass_until(4 * TIDY_FIRST, async || texts(&s).await == 10).await,
            soon.clone(),
        );
        until_tidied(&s, 1).await;
        // The next time would be in six hours, but the user has made room. Not at once, because they may have
        // picked the wrong line.
        keep_days(&s, 30).await;
        within(
            pass_until(4 * TIDY_FIRST, async || texts(&s).await == 5).await,
            soon,
        );
        // A few times a day it happens anyway, because everything gets older.
        until_tidied(&s, 2).await;
        s.store
            .set_settings(Settings {
                offline_days: 10,
                ..Settings::default()
            })
            .await
            .unwrap();
        let later = TIDY_EVERY - 10 * MINUTE..TIDY_EVERY + 10 * MINUTE;
        within(
            pass_until(2 * TIDY_EVERY, async || texts(&s).await == 0).await,
            later,
        );
    });
}

#[test]
fn a_change_of_mind_comes_before_a_step_that_is_due() {
    run_paused(with_texts(&[60, 20]), async |s| {
        let new = Settings {
            offline_days: 30,
            ..Settings::default()
        };
        s.store.set_settings(new).await.unwrap();
        s.tasks.spawn(run(s.clone()));
        tokio::task::yield_now().await;
        // While the store is busy with what it has left for later, it becomes time to tidy up, and the user
        // changes how much is kept.
        s.timers.settings_changed();
        tokio::time::advance(2 * TIDY_FIRST).await;
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(5));
            tokio::task::yield_now().await;
        }
        assert_eq!(texts(&s).await, 10, "there is time to change it back");
        let time = pass_until(4 * TIDY_FIRST, async || texts(&s).await == 5).await;
        let time = time.expect("it happens later");
        assert!(
            (TIDY_FIRST - MINUTE..2 * TIDY_FIRST).contains(&time),
            "{time:?}"
        );
    });
}

// ── Checking ──

/// The program did not come to its end.
async fn kill(running: &Path, path: &Path) {
    for file in DATABASE {
        std::fs::copy(running.join(file), path.join(file)).unwrap();
    }
}

#[test]
fn after_a_crash_the_store_is_checked_before_it_is_tidied_up() {
    run_paused_after(with_texts(&[20]), kill, async |s| {
        assert!(s.store.needs_check());
        s.tasks.spawn(run(s.clone()));
        until_tidied(&s, 1).await;
        assert_eq!(s.timers.problems(), [""; 0]);
        // By now the check has come to its end, and once is enough.
        s.end().await.unwrap();
        let path = s.options.data_dir.with_file_name("store");
        let store = open_again(&path).await.unwrap();
        assert!(!store.needs_check());
        store.close().await.unwrap();
    });
}

/// Change one bit on a page of the database that nobody needs at the start.
async fn damage(running: &Path, path: &Path) {
    const PAGE: usize = 4096;
    kill(running, path).await;
    open_again(path).await.unwrap().close().await.unwrap();
    let file = path.join(DATABASE[0]);
    let good = std::fs::read(&file).unwrap();
    for page in (0..good.len() / PAGE).rev() {
        let mut bad = good.clone();
        bad[page * PAGE + 100] ^= 1;
        std::fs::write(&file, bad).unwrap();
        let Ok(store) = open_again(path).await else {
            continue;
        };
        let wrong = store.verify().await.unwrap();
        store.close().await.unwrap();
        if !wrong.is_empty() {
            return;
        }
    }
    panic!("no page is good for this");
}

#[test]
fn what_a_check_finds_is_in_the_diagnostics_without_a_word_about_the_mail() {
    run_paused_after(with_texts(&[20]), damage, async |s| {
        s.tasks.spawn(run(s.clone()));
        let time = pass_until(4 * TIDY_FIRST, async || !s.timers.problems().is_empty()).await;
        let time = time.expect("it is found");
        assert!((TIDY_FIRST..2 * TIDY_FIRST).contains(&time), "{time:?}");
        until_tidied(&s, 1).await;
        let problems = diagnostics(&s, Duration::ZERO).await.unwrap().problems;
        println!("{problems:?}");
        assert_eq!(problems, s.timers.problems());
        assert!(
            problems
                .iter()
                .all(|p| !p.contains("Letter") && !p.contains("example"))
        );
        assert_eq!(inbox(&s).await.len(), 5, "the rest can be used");
    });
}

// ── What it costs ──

/// Counts how often a task is woken.
struct Counted<F>(Pin<Box<F>>, Arc<AtomicU64>);
impl<F: Future> Future for Counted<F> {
    type Output = F::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.as_mut().poll(cx)
    }
}

fn counted(s: &Arc<Session>) -> Arc<AtomicU64> {
    let n = Arc::new(AtomicU64::new(0));
    s.tasks.spawn(Counted(Box::pin(run(s.clone())), n.clone()));
    n
}

#[test]
fn an_idle_program_is_woken_once_a_minute() {
    run_paused(with(&["Lunch"]), async |s| {
        snooze_alone(&s, "Lunch", s.now() + 30 * DAY).await;
        let woken = counted(&s);
        pass(10 * MINUTE).await;
        let before = woken.load(Ordering::Relaxed);
        let start = std::time::Instant::now();
        pass(120 * MINUTE).await;
        let n = woken.load(Ordering::Relaxed) - before;
        println!(
            "woken {n} times in 120 minutes, by the timer and by the answer of the store ({:?})",
            start.elapsed()
        );
        // Each look takes the timer and one answer. If the store is slow, there are fewer.
        assert!((60..=2 * 121).contains(&n), "{n}");
    });
}

#[test]
fn a_store_that_does_not_work_is_asked_again_later_and_not_at_once() {
    run_paused(with(&["Lunch"]), async |s| {
        s.store.close().await.unwrap();
        let woken = counted(&s);
        pass(180 * MINUTE).await;
        let n = woken.load(Ordering::Relaxed);
        println!("woken {n} times in 180 minutes");
        // Once a minute and, less and less often, for the chores.
        assert!((90..=2 * 181 + 20).contains(&n), "{n}");
    });
}
