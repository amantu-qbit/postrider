//! Measures what `docs/ARCHITECTURE.md` promises under "Budgets", with the real servers of the testbed.
//!
//!     testbed/bench [messages]
//!
//! One process contains the engine and nothing else, so that its memory and its work can be read from
//! outside. This one fills a mailbox, gives the orders of the interface, delivers mail and watches.
//!
//! The numbers depend on the computer and on what else it is doing, so the load is printed with them.
//! Round trips do not: they are counted, not timed.

mod engine;
mod program;

use pr_testbed::generate::{Mailbox, Options};
use pr_testbed::lag::Lag;
use pr_testbed::{Testbed, User, wait_until};
use pr_types::api::*;
use pr_types::*;
use program::{Memory, Program};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MESSAGES: usize = 100_000;
const FOLDERS: usize = 50;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [first, data, roots] = &args[..]
        && first == "engine"
    {
        return match engine::main(Path::new(data), Path::new(roots)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    let messages = match args.first().map(|n| n.parse::<usize>()) {
        None => MESSAGES,
        Some(Ok(n)) if n >= 1_000 => n,
        Some(_) => {
            eprintln!("How many messages? At least 1000. Without a number it is {MESSAGES}.");
            return ExitCode::from(2);
        }
    };
    let Some(testbed) = Testbed::get() else {
        eprintln!("The servers do not run. Start them with `sudo testbed/up`.");
        return ExitCode::FAILURE;
    };
    if cfg!(debug_assertions) {
        eprintln!("This is a debug build: the times mean nothing. Use testbed/bench.");
    }
    let mut report = Report::default();
    large_mailbox(&testbed, messages, &mut report);
    many_folders(&testbed, &mut report);
    report.print();
    if report.0.iter().all(|r| r.held != Some(false)) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

// ───────────────────────────── A large mailbox ─────────────────────────────

fn large_mailbox(testbed: &Testbed, messages: usize, report: &mut Report) {
    let user = Guest::new(testbed, "budgets");
    let options = Options {
        max_attachment: 60_000,
        ..Options::new(7, now(), messages).owner(&user.0.name)
    };
    let mailbox = Mailbox::new(options);
    let from = Instant::now();
    testbed.fill(&user.0, &mailbox);
    eprintln!(
        "{messages} messages are on the server after {:.0?}",
        from.elapsed()
    );

    let dir = tempfile::tempdir().expect("a folder for the engine");
    let mut p = Program::start(dir.path(), testbed.ca_file());
    let start: Bootstrap = p.call("app.bootstrap", &Empty {}).0;
    assert_eq!(start.store, StoreState::Open);
    report.memory("Memory without an account", None, p.memory().resident);

    first_sync(&mut p, testbed, &user.0, messages, report);
    let words = Words::of(&mailbox);
    lists(&mut p, report);
    conversations(&mut p, report);
    searches(&mut p, &words, report);
    actions(&mut p, report);
    arrivals(&mut p, testbed, &user.0, report);
    at_rest(&mut p, report);
}

fn first_sync(
    p: &mut Program,
    testbed: &Testbed,
    user: &User,
    messages: usize,
    report: &mut Report,
) {
    p.forget_peak();
    let from = Instant::now();
    let (_, took): (Account, _) = p.call(
        "accounts.add",
        &account(testbed, user, testbed.full().imaps, TlsMode::Implicit),
    );
    report.time("Checking and adding the account", None, took);
    let first = wait_until(
        Duration::from_secs(60),
        "the first page of the inbox",
        || (!page(p, inbox(), 0, 50).0.items.is_empty()).then(|| from.elapsed()),
    );
    report.time(
        "First page of the inbox, after adding",
        None,
        first.saturating_sub(took),
    );
    let from = Instant::now();
    wait_until(Duration::from_secs(1_200), "all messages", || {
        sleep(Duration::from_millis(200));
        (page(p, everything(), 0, 1).0.coverage == Coverage::Complete).then_some(())
    });
    let seconds = from.elapsed().as_secs_f64();
    #[allow(clippy::cast_precision_loss)]
    let rate = messages as f64 / seconds;
    report.row(
        &format!("First sync of {messages} messages"),
        Some("3000 messages/s"),
        format!("{rate:.0} messages/s, {seconds:.1} s"),
        Some(rate >= 3000.0),
    );
    let done = p.rest(Duration::from_secs(2), Duration::from_secs(600));
    report.time(
        "After that, texts to read offline",
        None,
        from.elapsed()
            .saturating_sub(Duration::from_secs_f64(seconds)),
    );
    assert!(done, "the engine never rests after the first sync");
    report.memory("Highest memory during all that", Some(80), p.memory().peak);
    let d: Diagnostics = p.call("app.diagnostics", &Empty {}).0;
    let size = format!(
        "{} MB database, {} MB files, {} messages",
        d.database_bytes >> 20,
        d.files_bytes >> 20,
        d.messages
    );
    report.row("On the disk", None, size, None);
}

fn lists(p: &mut Program, report: &mut Report) {
    let mut times = Vec::new();
    for view in [
        inbox(),
        everything(),
        role(MailboxRole::Archive),
        View::Starred { account_id: None },
    ] {
        for offset in [0, 100, 1_000, 10_000] {
            times.extend((0..5).map(|_| page(p, view.clone(), offset, 100).1));
        }
    }
    report.times("Page of 100 conversations", 5, times);
}

fn conversations(p: &mut Program, report: &mut Report) {
    let rows = page(p, inbox(), 0, 100).0.items;
    let (mut get, mut body) = (Vec::new(), Vec::new());
    for row in rows {
        let (thread, took): (ThreadDetail, _) =
            p.call("threads.get", &ThreadRef { thread_id: row.id });
        get.push(took);
        if let Some(m) = thread.messages.last().filter(|m| m.body_ready) {
            let (_, took): (MessageBody, _) = p.call(
                "messages.body",
                &BodyReq {
                    message_id: m.id,
                    load_images: false,
                },
            );
            body.push(took);
        }
    }
    report.times("Opening a stored conversation", 10, get);
    report.times("Showing the text of a message", 10, body);
}

fn searches(p: &mut Program, words: &Words, report: &mut Report) {
    let common = vec![
        words.common.clone(),
        format!("{} {}", words.common, words.second),
    ];
    let other = vec![
        words.rare.clone(),
        words.common.chars().take(3).collect(),
        format!("\"{}\"", words.phrase),
        format!("from:{}", words.person),
        "has:attachment is:unread".into(),
        format!("subject:{} -{}", words.common, words.second),
    ];
    for (what, queries) in [
        ("Search for common words", common),
        ("Other searches", other),
    ] {
        let mut times = Vec::new();
        for query in queries {
            // From the index alone. The server's search follows, and it would be measured with it.
            let ask = ListReq {
                view: View::Search {
                    query,
                    account_id: None,
                },
                offset: 0,
                limit: 50,
                preview: true,
            };
            times.extend((0..5).map(|_| p.call::<ThreadPage>("threads.list", &ask).1));
        }
        report.times(what, 50, times);
    }
}

fn actions(p: &mut Program, report: &mut Report) {
    let rows = page(p, inbox(), 0, 40).0.items;
    let mut times = Vec::new();
    for row in &rows {
        let mut act = |action: Action| {
            let target = Target::Threads {
                ids: vec![row.id],
                view: Some(inbox()),
            };
            let (done, took): (ActionRes, _) =
                p.call("actions.apply", &ActionReq { target, action });
            times.push(took);
            done.undo
        };
        act(Action::Star);
        if let Some(action_id) = act(Action::Archive) {
            let (_, took): (Empty, _) = p.call("actions.undo", &UndoReq { action_id });
            times.push(took);
        }
    }
    report.times("From a click to what is stored", 10, times);
    p.rest(Duration::from_secs(1), Duration::from_secs(60));
}

fn arrivals(p: &mut Program, testbed: &Testbed, user: &User, report: &mut Report) {
    let mut times = Vec::new();
    for n in 0..15 {
        sleep(Duration::from_millis(400));
        p.forget_events();
        let mail = format!(
            "From: Ann <ann@example.org>\r\nTo: <{}>\r\nSubject: News {n}\r\nMessage-ID: <budget-{n}-{}@example.org>\r\n\r\nHello\r\n",
            user.name,
            now()
        );
        let from = Instant::now();
        testbed.deliver(user, mail.as_bytes());
        let seen = p.event(Duration::from_secs(20), |e| e["type"] == "threads_changed");
        times.push(
            seen.expect("new mail is announced")
                .saturating_duration_since(from),
        );
        assert_eq!(
            page(p, inbox(), 0, 1).0.items[0].subject,
            format!("News {n}")
        );
    }
    report.times(
        "New mail, from handing it to the server to the event",
        100,
        times,
    );
}

fn at_rest(p: &mut Program, report: &mut Report) {
    let (_, _): (Value, _) = p.call("trim", &json!(null));
    // Idle connections are given back after a minute.
    sleep(Duration::from_secs(65));
    let Memory { resident, own, .. } = p.memory();
    report.memory("Memory at rest", Some(40), resident);
    report.memory("  of which data, not code", None, own);
    let (from, before) = (Instant::now(), p.work());
    sleep(Duration::from_secs(20));
    let share = 100.0 * (p.work() - before).as_secs_f64() / from.elapsed().as_secs_f64();
    report.row(
        "Work at rest",
        Some("0.1 %"),
        format!("{share:.2} % of a processor"),
        Some(share <= 0.1),
    );
}

// ───────────────────────────── Many folders ─────────────────────────────

/// Connecting again when nothing has changed.
fn many_folders(testbed: &Testbed, report: &mut Report) {
    let user = Guest::new(testbed, "budgets-folders");
    let mailbox = Mailbox::new(Options {
        max_attachment: 20_000,
        ..Options::new(8, now(), 2_000).owner(&user.0.name)
    });
    testbed.fill(&user.0, &mailbox);
    let mut imap = testbed.imap(&user.0);
    for n in imap.folders().len()..FOLDERS {
        imap.create(&format!("Folder {n}"));
    }
    drop(imap);

    let lag = Lag::to((testbed.host(), testbed.full().imap_plain));
    let dir = tempfile::tempdir().expect("a folder for the engine");
    let mut p = Program::start(dir.path(), testbed.ca_file());
    let _: Bootstrap = p.call("app.bootstrap", &Empty {}).0;
    let _: Account = p
        .call(
            "accounts.add",
            &account(testbed, &user.0, lag.port(), TlsMode::None),
        )
        .0;
    wait_until(Duration::from_secs(120), "all messages", || {
        sleep(Duration::from_millis(100));
        (page(&mut p, everything(), 0, 1).0.coverage == Coverage::Complete).then_some(())
    });
    p.rest(Duration::from_secs(2), Duration::from_secs(120));

    lag.set_rtt(Duration::from_millis(50));
    p.forget_events();
    let before = lag.round_trips();
    let from = Instant::now();
    lag.cut();
    let back = p.event(Duration::from_secs(60), |e| {
        e["type"] == "sync" && e["status"]["state"] == "idle"
    });
    p.rest(Duration::from_secs(2), Duration::from_secs(60));
    // Connecting, the greeting with what the server can do, and signing in.
    const SIGNING_IN: u64 = 3;
    let trips = (lag.round_trips() - before).saturating_sub(SIGNING_IN);
    let what = format!("Connecting again, nothing new in {FOLDERS} folders");
    let measured = format!(
        "{trips} round trips after signing in, {} connections",
        lag.open_connections()
    );
    report.row(&what, Some("2 round trips"), measured, Some(trips <= 2));
    let took = back.map_or(Duration::MAX, |b| b.saturating_duration_since(from));
    report.time("  the time for it, 50 ms away", None, took);
}

// ───────────────────────────── Helpers ─────────────────────────────

/// A user of our own, who leaves when we are done.
struct Guest<'a>(User, &'a Testbed);
impl<'a> Guest<'a> {
    fn new(testbed: &'a Testbed, tag: &str) -> Self {
        Self(testbed.user(tag), testbed)
    }
}
impl Drop for Guest<'_> {
    fn drop(&mut self) {
        self.1.remove(&self.0);
    }
}

fn account(testbed: &Testbed, user: &User, port: u16, tls: TlsMode) -> AddAccountReq {
    let server = |port, tls| ServerConfig {
        host: testbed.host().into(),
        port,
        tls,
        username: user.name.clone(),
        auth: AuthMethod::Auto,
    };
    AddAccountReq {
        email: user.name.clone(),
        name: String::new(),
        display_name: "Robin Hartwell".into(),
        color: None,
        config: AccountConfig {
            incoming: Incoming::Imap {
                server: server(port, tls),
            },
            outgoing: Outgoing::Smtp {
                server: server(testbed.postfix().submissions, TlsMode::Implicit),
            },
            sieve: None,
            sign_in: SignIn::Password,
        },
        password: Some(user.password.clone().into()),
        smtp_password: None,
        oauth_flow: None,
    }
}

fn role(role: MailboxRole) -> View {
    View::Role {
        role,
        account_id: None,
        category: None,
    }
}
fn inbox() -> View {
    role(MailboxRole::Inbox)
}
fn everything() -> View {
    View::All { account_id: None }
}
fn page(p: &mut Program, view: View, offset: u32, limit: u32) -> (ThreadPage, Duration) {
    p.call(
        "threads.list",
        &ListReq {
            view,
            offset,
            limit,
            preview: false,
        },
    )
}
fn now() -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock that is not in 1969");
    i64::try_from(now.as_secs()).expect("a date")
}

/// What to search for: taken from what is there.
struct Words {
    common: String,
    second: String,
    rare: String,
    phrase: String,
    person: String,
}
impl Words {
    fn of(mailbox: &Mailbox) -> Self {
        let mut seen: HashMap<String, u32> = HashMap::new();
        let (mut phrase, mut person) = (String::new(), String::new());
        for mail in mailbox.messages().take(3_000) {
            let headers = pr_mime::parse_headers(&mail.raw);
            let words: Vec<String> = headers
                .subject
                .split_whitespace()
                .map(str::to_lowercase)
                .collect();
            let plain = |w: &&String| w.len() >= 4 && w.bytes().all(|b| b.is_ascii_lowercase());
            for word in words.iter().filter(plain) {
                *seen.entry(word.clone()).or_default() += 1;
            }
            if let Some(pair) = words.windows(2).find(|w| w.iter().all(|w| plain(&w))) {
                phrase = pair.join(" ");
            }
            if let Some(from) = headers.from.first().filter(|a| a.email.is_ascii()) {
                person.clone_from(&from.email);
            }
        }
        let mut words: Vec<(u32, String)> = seen.into_iter().map(|(w, n)| (n, w)).collect();
        words.sort_unstable_by(|a, b| b.cmp(a));
        let word = |i: usize| words[i].1.clone();
        Self {
            common: word(0),
            second: word(1),
            rare: word(words.len() - 1),
            phrase,
            person,
        }
    }
}

#[derive(Default)]
struct Report(Vec<Row>);
struct Row {
    what: String,
    budget: String,
    measured: String,
    held: Option<bool>,
}
impl Report {
    fn row(&mut self, what: &str, budget: Option<&str>, measured: String, held: Option<bool>) {
        eprintln!("  {what}: {measured}");
        self.0.push(Row {
            what: what.into(),
            budget: budget.unwrap_or_default().into(),
            measured,
            held,
        });
    }
    /// Kilobytes, and a limit in megabytes.
    fn memory(&mut self, what: &str, budget: Option<u64>, measured: u64) {
        let limit = budget.map(|b| format!("{b} MB"));
        self.row(
            what,
            limit.as_deref(),
            format!("{} MB", measured.div_ceil(1024)),
            budget.map(|b| measured <= b * 1024),
        );
    }
    fn time(&mut self, what: &str, budget: Option<u64>, took: Duration) {
        let limit = budget.map(|b| format!("{b} ms"));
        self.row(
            what,
            limit.as_deref(),
            format!("{took:.1?}"),
            budget.map(|b| took <= Duration::from_millis(b)),
        );
    }
    /// The middle counts, and the slowest is named.
    fn times(&mut self, what: &str, budget: u64, mut all: Vec<Duration>) {
        all.sort_unstable();
        let Some(slowest) = all.last().copied() else {
            return self.row(what, None, "nothing to measure".into(), None);
        };
        let (middle, most) = (all[all.len() / 2], all[all.len() * 95 / 100]);
        let measured = format!("{middle:.1?}, 95 % below {most:.1?}, slowest {slowest:.1?}");
        self.row(
            what,
            Some(&format!("{budget} ms")),
            measured,
            Some(middle <= Duration::from_millis(budget)),
        );
    }
    fn print(&self) {
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        let load = load.split(' ').take(3).collect::<Vec<_>>().join(" ");
        let cores = std::thread::available_parallelism().map_or(0, usize::from);
        println!("\nWith {cores} processors and a load of {load}\n");
        println!("| What | Budget | Measured | |\n| --- | --- | --- | --- |");
        for r in &self.0 {
            let held = r.held.map_or("", |h| if h { "ok" } else { "MISSED" });
            println!(
                "| {} | {} | {} | {held} |",
                r.what.trim(),
                r.budget,
                r.measured
            );
        }
    }
}
