//! Numbers instead of verdicts: how long, how much memory, how much work while nothing happens.
//!
//! Not part of the normal run, because they say something only about a release build on a computer that
//! does nothing else:
//!
//! ```sh
//! cargo build --release -p postrider
//! POSTRIDER_BIN=target/release/postrider cargo test -p postrider --test e2e -- --ignored measure --nocapture
//! ```

use crate::harness::{Desk, Program, Servers, started, until, usage};
use pr_testbed::generate::{Mailbox, Options};
use serde_json::json;
use std::time::{Duration, Instant, SystemTime};

const IDLE: Duration = Duration::from_secs(10);

#[test]
#[ignore = "prints numbers for people to read"]
fn measure() {
    let Some(desk) = Desk::new() else { return };
    let mut hidden = desk.start(&["--background"]);
    desk.others.tray();
    std::thread::sleep(Duration::from_secs(3));
    describe("never had a window", &hidden);
    hidden.signal("TERM");
    hidden.ended();

    let start = Instant::now();
    let mut app = desk.start(&[]);
    let mut window = visible(&desk, "started", start);
    until("the icon", || (desk.others.icons() > 1).then_some(()));
    std::thread::sleep(Duration::from_secs(5));
    describe("window open", &app);
    for round in 1..=2 {
        desk.close(&window);
        desk.no_window();
        until("the webview's processes to end", || {
            (app.processes().len() == 1).then_some(())
        });
        std::thread::sleep(Duration::from_secs(4));
        describe("window closed", &app);
        let start = Instant::now();
        desk.others.click_tray();
        window = visible(&desk, &format!("reopened, time {round}"), start);
        std::thread::sleep(Duration::from_secs(4));
    }
    describe("window open again", &app);
    app.signal("TERM");
    let start = Instant::now();
    app.ended();
    println!("quit after {:.2} s", start.elapsed().as_secs_f64());
}

/// The same with a mailbox that is in use: `POSTRIDER_MEASURE_MESSAGES` says how large it is, 10,000 otherwise.
#[test]
#[ignore = "prints numbers for people to read"]
fn measure_with_mail() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let messages = std::env::var("POSTRIDER_MEASURE_MESSAGES")
        .map_or(10_000, |n| n.parse().expect("a number"));
    let user = servers.user("measured");
    let now = SystemTime::UNIX_EPOCH.elapsed().expect("a clock").as_secs();
    let mut options =
        Options::new(1, i64::try_from(now).expect("this century"), messages).owner(&user.name);
    options.max_attachment = 100_000;
    servers.0.fill(&user, &Mailbox::new(options));

    let start = Instant::now();
    let app = desk.with_account(&servers, &user);
    println!(
        "account added and inbox shown after {:.2} s",
        start.elapsed().as_secs_f64()
    );
    // It may take minutes, which is longer than anything else is waited for here.
    let mut sync = String::new();
    while sync != "idle" && start.elapsed() < Duration::from_secs(600) {
        std::thread::sleep(Duration::from_millis(500));
        sync = app.page.ask("app.bootstrap", &json!({}))["sync"][0]["state"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
    }
    println!(
        "{messages} messages after {:.1} s ({sync})",
        start.elapsed().as_secs_f64()
    );
    app.signal("TERM");
    app.ended();

    // Once more without the driver, which is a program of its own and keeps the page busy.
    let start = Instant::now();
    let app = desk.start_with(&[], servers.trusted());
    let window = visible(&desk, "started with mail", start);
    until("the icon", || (desk.others.icons() > 0).then_some(()));
    std::thread::sleep(Duration::from_secs(8));
    describe("inbox open", &app);
    desk.click_at(&window, 700, 220, 1);
    std::thread::sleep(Duration::from_secs(3));
    desk.screenshot("measured-conversation");
    describe("conversation open", &app);
    desk.close(&window);
    desk.no_window();
    until("the webview's processes to end", || {
        (app.processes().len() == 1).then_some(())
    });
    std::thread::sleep(Duration::from_secs(8));
    describe("window closed, waiting for mail", &app);
    let mut times: Vec<f64> = (1..=5)
        .map(|n| {
            let start = Instant::now();
            servers.deliver(&user, &format!("Number {n}"), "Hello");
            desk.others.notification(n);
            start.elapsed().as_secs_f64()
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!("seconds from handing a message to the server until it is announced: {times:.2?}");
    let start = Instant::now();
    desk.others.click_tray();
    visible(&desk, "reopened with mail", start);
}

/// From the start of the process until the interface has painted something for the first time. The
/// page has noted when that was, so looking takes no time off the clock.
#[test]
#[ignore = "prints numbers for people to read"]
fn measure_start() {
    let mut all: Vec<f64> = (0..7)
        .filter_map(|_| {
            let desk = Desk::new()?;
            let app = desk.driven(&[]);
            let painted = "performance.getEntriesByName('first-contentful-paint')[0]";
            app.page.wait("the first picture", painted);
            let at = app.page.run(&format!(
                "return performance.timeOrigin + {painted}.startTime"
            ));
            Some(at.as_f64()? / 1000.0 - started(app.pid())?)
        })
        .collect();
    all.sort_by(f64::total_cmp);
    println!("seconds until the interface is painted: {all:.2?}");
}

/// Until the window is there, and until there is something in it.
fn visible(desk: &Desk, what: &str, start: Instant) -> String {
    let window = desk.window("Postrider");
    let there = start.elapsed().as_secs_f64();
    desk.painted(&window);
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!(
        "{what}: window after {there:.2} s, interface after {:.2} s (load {})",
        start.elapsed().as_secs_f64(),
        load.split(' ').next().unwrap_or_default()
    );
    window
}

/// Memory now, and what happens while nobody does anything.
fn describe(what: &str, app: &Program) {
    let all = app.processes();
    let now = || usage(all.iter().map(|p| p.0));
    let before = now();
    std::thread::sleep(IDLE);
    let after = now();
    let seconds = IDLE.as_secs_f64();
    println!(
        "{what}: {:.1} MB ({:.1} without code), idle {:.2} % of a processor, {:.1} wake-ups a second",
        after.pss,
        after.own,
        (after.cpu - before.cpu) / seconds * 100.0,
        after.wakeups_since(&before) as f64 / seconds
    );
    for (pid, name) in &all {
        let one = usage([*pid]);
        println!(
            "    {name}: {:.1} MB ({:.1} without code), {:.2} s of work so far",
            one.pss, one.own, one.cpu
        );
    }
}
