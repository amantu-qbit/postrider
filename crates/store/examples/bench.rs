//! How fast the store is, and how much memory it takes, with a large mailbox.
//!
//! `cargo run -p pr-store --profile bench-fast --example bench -- [messages] [directory]`

use pr_store::{
    Batch, BodyText, Change, Checkup, Content, IncomingMessage, MailboxSettings, NewAccount, Store,
    StoreKeys,
};
use pr_types::api::{Action, Target, View};
use pr_types::{
    AccountConfig, AccountId, Address, Category, Flags, Incoming, MailboxId, MailboxKind,
    MailboxRole, MessageHeaders, MessageId, OpOutcome, Outgoing, ProviderCaps, RemoteFlags,
    RemoteMailbox, RemoteOp, RemoteRef, SignIn, SyncScope, SyncState, ThreadId,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Of the account, each with a scope of its own.
const FOLDERS: u32 = 200;
const BATCH: u32 = 200;
/// Of the newest messages, the text is here as well.
const TEXTS: u32 = 10_000;
const NOW: i64 = 1_760_000_000;

/// Repeatable numbers that look like chance.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn words(&mut self, n: u64) -> String {
        const WORDS: [&str; 24] = [
            "budget", "meeting", "Friday", "invoice", "the", "plan", "for", "next", "week",
            "about", "your", "order", "release", "notes", "with", "lunch", "report", "quarter",
            "please", "review", "and", "holiday", "new", "team",
        ];
        let words: Vec<&str> = (0..n).map(|_| WORDS[self.below(24) as usize]).collect();
        words.join(" ")
    }
}

fn person(n: u64) -> Address {
    const NAMES: [&str; 12] = [
        "Ada", "Grace", "Alan", "Edsger", "Barbara", "Donald", "Margaret", "Ken", "Radia",
        "Dennis", "Frances", "Linus",
    ];
    let name = format!(
        "{} {}",
        NAMES[(n % 12) as usize],
        NAMES[(n / 12 % 12) as usize]
    );
    Address {
        name: Some(name),
        email: format!("person{n}@example{}.com", n % 97),
    }
}

/// Message `n` of a mailbox in which most conversations have two or three messages and some many.
fn message(n: u32) -> IncomingMessage {
    let mut dice = Dice(u64::from(n));
    // An answer refers to a message that is up to 500 older.
    let answers = dice.below(100) < 55 && n > 500;
    let first = if answers {
        n - 1 - dice.below(500) as u32
    } else {
        n
    };
    let topic = Dice(u64::from(first) ^ 0xFF).words(4);
    let id = |n: u32| {
        format!(
            "CAF{n:08x}.{:016x}@mail.example.com",
            Dice(u64::from(n)).next()
        )
    };
    let mut flags = Flags::empty();
    if dice.below(100) < 93 {
        flags |= Flags::SEEN;
    }
    if dice.below(100) < 2 {
        flags |= Flags::FLAGGED;
    }
    let preview = dice.words(25);
    let category = match dice.below(10) {
        0 | 1 => Category::Promotions,
        2 => Category::Updates,
        3 => Category::Social,
        _ => Category::Primary,
    };
    let folder = match n % 10 {
        0..=6 => "INBOX",
        7 | 8 => "Archive",
        _ => "Sent",
    };
    let me = Address {
        name: Some("Me".into()),
        email: "me@example.org".into(),
    };
    let other = person(dice.below(2000));
    let received_at = NOW - i64::from(200_000 - n.min(200_000)) * 600;
    let (from, to) = if folder == "Sent" {
        (me, other)
    } else {
        (other, me)
    };
    IncomingMessage {
        r#ref: RemoteRef::Uid {
            mailbox: folder.into(),
            uidvalidity: 1,
            uid: n,
        },
        global_id: None,
        thread_key: None,
        mailboxes: vec![folder.into()],
        flags: RemoteFlags {
            known: Flags::all(),
            set: flags,
        },
        revision: None,
        received_at,
        size: 5000 + dice.below(50_000),
        headers: MessageHeaders {
            message_id: Some(id(n)),
            references: if answers { vec![id(first)] } else { Vec::new() },
            subject: if answers {
                format!("Re: {topic}")
            } else {
                topic
            },
            from: vec![from],
            to: vec![to, person(dice.below(2000))],
            date: Some(received_at),
            ..MessageHeaders::default()
        },
        parts: Vec::new(),
        preview: Some(preview),
        category,
        body: None,
        raw: None,
        from_verified: true,
    }
}

/// `VmHWM` and `VmRSS` in MiB. The first is the highest value since the last call.
fn memory() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let of = |name: &str| {
        let line = status
            .lines()
            .find(|l| l.starts_with(name))
            .unwrap_or("0 0");
        line.split_whitespace()
            .nth(1)
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0)
            / 1024
    };
    let out = (of("VmHWM"), of("VmRSS"));
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    out
}

/// Processor time of the threads of the store so far. On a busy computer it says more than the clock.
fn worked() -> Duration {
    let own = std::process::id().to_string();
    let tasks = std::fs::read_dir("/proc/self/task")
        .into_iter()
        .flatten()
        .flatten();
    let others = tasks.filter(|t| t.file_name().to_str() != Some(&own));
    let nanoseconds = others.filter_map(|t| {
        let text = std::fs::read_to_string(t.path().join("schedstat")).ok()?;
        text.split(' ').next()?.parse::<u64>().ok()
    });
    Duration::from_nanos(nanoseconds.sum())
}

/// When something began, by the clock and by the work done so far.
struct Watch(Duration, Instant);
impl Watch {
    fn start() -> Self {
        Self(worked(), Instant::now())
    }
    fn stop(&self) -> (Duration, Duration) {
        let clock = self.1.elapsed();
        (clock, worked().saturating_sub(self.0))
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Prints the middle, the 95th percentile and the worst of the times, and the middle of the work.
fn show(what: &str, times: Vec<(Duration, Duration)>) {
    let (mut clock, mut work): (Vec<_>, Vec<_>) = times.into_iter().unzip();
    clock.sort();
    work.sort();
    let at = |all: &[Duration], p: usize| ms(all[(all.len() * p / 100).min(all.len() - 1)]);
    println!(
        "{what:<44} {:>8.2} {:>8.2} {:>8.2} {:>8.2} ms  ({} times)",
        at(&clock, 50),
        at(&clock, 95),
        at(&clock, 100),
        at(&work, 50),
        clock.len()
    );
}

fn show_one(what: &str, watch: &Watch) {
    let (clock, work) = watch.stop();
    println!("{what:<44} {:>8.2} {:>26.2} ms", ms(clock), ms(work));
}

async fn times<T, F: Future<Output = T>>(
    n: u32,
    mut f: impl FnMut(u32) -> F,
) -> Vec<(Duration, Duration)> {
    let mut out = Vec::new();
    for i in 0..n {
        let watch = Watch::start();
        f(i).await;
        out.push(watch.stop());
    }
    out
}

fn keys() -> StoreKeys {
    StoreKeys {
        db: [1; 32],
        files: [2; 32],
        secrets: [3; 32],
    }
}

async fn fill(store: &Store, messages: u32) -> pr_types::Result<()> {
    let config = AccountConfig {
        incoming: Incoming::Graph,
        outgoing: Outgoing::SameAsIncoming,
        sieve: None,
        sign_in: SignIn::Password,
    };
    let new = NewAccount {
        email: "me@example.org".into(),
        name: "Mail".into(),
        display_name: "Me".into(),
        config,
        caps: ProviderCaps {
            keywords: true,
            create_mailboxes: true,
            ..ProviderCaps::default()
        },
    };
    let account = store.add_account(new).await?.id;
    let roles = [
        ("INBOX", MailboxRole::Inbox),
        ("Archive", MailboxRole::Archive),
        ("Sent", MailboxRole::Sent),
        ("Trash", MailboxRole::Trash),
    ];
    // Some people have many folders, and most of what they get is not in them.
    let others = (roles.len() as u32..FOLDERS).map(|n| (format!("Folder {n}"), None));
    let named = roles.map(|(name, role)| (name.to_owned(), Some(role)));
    let all: Vec<_> = named.into_iter().chain(others).collect();
    let list = all.iter().map(|(name, role)| RemoteMailbox {
        remote_id: name.clone(),
        path: vec![name.clone()],
        parent: None,
        stable_id: None,
        role: *role,
        kind: MailboxKind::Folder,
        selectable: true,
        subscribed: true,
        can_rename: true,
        can_delete: true,
        total: None,
        unread: None,
        color: None,
    });
    store.reconcile_mailboxes(account, list.collect()).await?;
    let scopes: Vec<SyncScope> = all
        .iter()
        .map(|(n, _)| SyncScope {
            id: n.clone(),
            mailboxes: vec![n.clone()],
            rank: 0,
            poll: None,
        })
        .collect();
    store.set_scopes(account, scopes.clone()).await?;

    // Newest first, as backfill does.
    let mut waiting = (Duration::ZERO, Duration::ZERO);
    let mut last = messages;
    while last > 0 {
        let first = last.saturating_sub(BATCH);
        let all: Vec<IncomingMessage> = (first + 1..=last).rev().map(message).collect();
        let mut by_scope: Vec<Vec<Change>> = scopes.iter().map(|_| Vec::new()).collect();
        for m in all {
            let at = scopes
                .iter()
                .position(|s| m.mailboxes.contains(&s.id))
                .unwrap_or(0);
            by_scope[at].push(Change::Upsert(Box::new(m)));
        }
        let watch = Watch::start();
        for (scope, changes) in scopes.iter().zip(by_scope).filter(|(_, c)| !c.is_empty()) {
            let pass = store.begin_backfill(account, scope).await?;
            let state = Some(SyncState(b"state".to_vec()));
            store
                .apply_batch(
                    &pass,
                    Batch {
                        changes,
                        state,
                        durable: false,
                    },
                )
                .await?;
            store.end_backfill(&pass, first == 0).await?;
        }
        let (clock, work) = watch.stop();
        waiting = (waiting.0 + clock, waiting.1 + work);
        last = first;
    }
    for scope in &scopes[roles.len()..] {
        let pass = store.begin_backfill(account, scope).await?;
        store.end_backfill(&pass, true).await?;
    }
    let rate = |d: Duration| f64::from(messages) / d.as_secs_f64();
    println!(
        "initial sync: {messages} messages in {:.1} s, {:.0}/s; {:.1} s of work, {:.0}/s",
        waiting.0.as_secs_f64(),
        rate(waiting.0),
        waiting.1.as_secs_f64(),
        rate(waiting.1)
    );
    let (peak, now) = memory();
    println!("memory during it: at most {peak} MiB, {now} MiB at the end");
    Ok(())
}

/// Thousands of messages were moved, and the server has not said where they are now. Whatever else the user does with
/// them has to wait for the next sync, and until then nobody should notice.
async fn wait(store: &Store, account: AccountId) -> pr_types::Result<()> {
    let sent = store.mailboxes().await?;
    let sent = sent.iter().find(|m| m.role == Some(MailboxRole::Sent));
    let view = View::Mailbox {
        mailbox_id: sent.map_or(MailboxId(0), |m| m.id),
    };
    let mut ids = Vec::new();
    for page in 0..4 {
        let rows = store.list(view.clone(), page * 500, 500).await?.items;
        ids.extend(rows.into_iter().map(|r| r.id));
    }
    let on = |ids: Vec<ThreadId>| Target::Threads {
        ids,
        view: Some(view.clone()),
    };
    store.act(on(ids.clone()), Action::Trash).await?;
    while let Some(op) = store.next_operation(account).await?.operation {
        let mut outcome = OpOutcome::default();
        if let RemoteOp::Move { refs, .. } = op.remote() {
            outcome.moved = refs.into_iter().map(|r| (r, None)).collect();
        }
        store.complete(op, outcome).await?;
    }
    let trash = Target::Threads {
        ids,
        view: Some(View::Role {
            role: MailboxRole::Trash,
            account_id: None,
            category: None,
        }),
    };
    store.act(trash, Action::Star).await?;
    let waiting = store.queued_operations(Some(account)).await?;
    show(
        &format!("next operation, while {waiting} wait"),
        times(20, |_| store.next_operation(account)).await,
    );
    Ok(())
}

/// Until there is nothing left to do. While a step is under way, whoever wants to change something waits.
async fn tidy(store: &Store, what: &str) -> pr_types::Result<()> {
    let mut steps = Vec::new();
    loop {
        let watch = Watch::start();
        let more = store.tidy(Duration::ZERO).await?;
        steps.push(watch.stop());
        if !more {
            break;
        }
    }
    show(what, steps);
    Ok(())
}

async fn run(dir: &Path, messages: u32) -> pr_types::Result<()> {
    println!("before: {} MiB", memory().1);
    let store = Store::open(dir, keys()).await?;
    fill(&store, messages).await?;
    let account = store.accounts().await?[0].id;

    let watch = Watch::start();
    let texts = store.missing_bodies(account, 0, TEXTS).await?;
    for m in texts.chunks(50) {
        for m in m {
            let text = Some(Dice(m.id.0 as u64).words(400));
            let html = Some(format!(
                "<html><body><p>{}</p></body></html>",
                Dice(m.id.0 as u64).words(900)
            ));
            let body = BodyText {
                text,
                html,
                ..BodyText::default()
            };
            store
                .set_content(
                    m.id,
                    Content {
                        body,
                        ..Content::default()
                    },
                )
                .await?;
        }
    }
    let (clock, work) = watch.stop();
    println!(
        "{} texts in {:.1} s, {:.1} s of work",
        texts.len(),
        clock.as_secs_f64(),
        work.as_secs_f64()
    );
    drop(texts);
    let start = Instant::now();
    store.close().await?;
    println!("closed in {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
    drop(store);

    let start = Instant::now();
    let store = Store::open(dir, keys()).await?;
    let inbox = View::Role {
        role: MailboxRole::Inbox,
        account_id: None,
        category: None,
    };
    let page = store.list(inbox.clone(), 0, 100).await?;
    println!(
        "opened, and first page read, in {:.0} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    println!(
        "{} conversations in the inbox, {} unread",
        page.total, page.unread
    );
    let _ = memory();

    println!(
        "\n{:<44} {:>8} {:>8} {:>8} {:>8}",
        "", "middle", "95 %", "worst", "work"
    );
    let last = page.total.saturating_sub(100);
    let tab = View::Role {
        role: MailboxRole::Inbox,
        account_id: Some(account),
        category: Some(Category::Primary),
    };
    for (what, view, offset) in [
        ("page of 100 in the inbox, first", &inbox, 0),
        ("page of 100 in the inbox, middle", &inbox, last / 2),
        ("page of 100 in a tab, first", &tab, 0),
        (
            "page of 100 of everything, first",
            &View::All { account_id: None },
            0,
        ),
        (
            "page of 100 of everything, last",
            &View::All { account_id: None },
            messages / 4,
        ),
        (
            "page of 100 with a star, first",
            &View::Starred { account_id: None },
            0,
        ),
    ] {
        show(
            what,
            times(100, |i| {
                store.list(view.clone(), offset.saturating_sub(i), 100)
            })
            .await,
        );
    }
    show(
        "mailboxes and tabs",
        times(100, |_| async {
            (store.mailboxes().await, store.tabs().await)
        })
        .await,
    );
    for (what, view) in [
        ("what is missing in the inbox", &inbox),
        (
            "what is missing of everything",
            &View::All { account_id: None },
        ),
    ] {
        show(
            what,
            times(100, |_| store.view_coverage(view.clone())).await,
        );
    }
    let rows: Vec<_> = store.list(inbox.clone(), 0, 500).await?.items;
    let row = |i: u32| rows[i as usize % rows.len()].id;
    show(
        "open a conversation",
        times(400, |i| store.thread(row(i))).await,
    );
    let open = async |i: u32| {
        let t = store.thread(row(i)).await?;
        for m in &t.detail.messages {
            store.body(m.id).await?;
        }
        Ok::<_, pr_types::Error>(())
    };
    show("open a conversation with all texts", times(400, open).await);

    let view = Some(inbox.clone());
    let on = |i: u32| Target::Threads {
        ids: vec![row(i)],
        view: view.clone(),
    };
    show("star", times(100, |i| store.act(on(i), Action::Star)).await);
    show(
        "archive",
        times(100, |i| store.act(on(i), Action::Archive)).await,
    );
    show(
        "throw away",
        times(100, |i| store.act(on(i + 100), Action::Trash)).await,
    );
    let watch = Watch::start();
    let hundred = Target::Threads {
        ids: (200..300).map(row).collect(),
        view: view.clone(),
    };
    let undo = store.act(hundred, Action::Archive).await?.undo;
    show_one("archive 100 conversations at once", &watch);
    let watch = Watch::start();
    if let Some(undo) = undo {
        store.undo(undo).await?;
    }
    show_one("undo that", &watch);

    let mut sent = Vec::new();
    loop {
        let watch = Watch::start();
        let Some(op) = store.next_operation(account).await?.operation else {
            break;
        };
        let mut outcome = OpOutcome::default();
        if let RemoteOp::Move { refs, to, .. } = op.remote() {
            let new = |r: &RemoteRef| match r {
                RemoteRef::Uid { uid, .. } => Some(RemoteRef::Uid {
                    mailbox: to.clone(),
                    uidvalidity: 1,
                    uid: uid + 1_000_000,
                }),
                RemoteRef::Id(_) => None,
            };
            outcome.moved = refs.iter().map(|r| (r.clone(), new(r))).collect();
        }
        store.complete(op, outcome).await?;
        sent.push(watch.stop());
    }
    show("fetch and answer an operation", sent);
    wait(&store, account).await?;

    let mut new = 0;
    let mut news = |n: u32| {
        let mut m = message(messages + n);
        m.r#ref = RemoteRef::Uid {
            mailbox: "INBOX".into(),
            uidvalidity: 1,
            uid: messages + n + 1,
        };
        m.mailboxes = vec!["INBOX".into()];
        new += 1;
        m
    };
    let scope = SyncScope {
        id: "INBOX".into(),
        mailboxes: vec!["INBOX".into()],
        rank: 0,
        poll: None,
    };
    let mut arrive = Vec::new();
    for n in 0..100 {
        let changes = vec![Change::Upsert(Box::new(news(n)))];
        let watch = Watch::start();
        let pass = store.begin_sync(account, &scope).await?;
        store
            .apply_batch(
                &pass,
                Batch {
                    changes,
                    state: Some(SyncState(b"s".to_vec())),
                    durable: false,
                },
            )
            .await?;
        store.end_sync(&pass, false).await?;
        arrive.push(watch.stop());
    }
    show("take in one new message", arrive);
    show(
        "uids of a folder",
        times(20, |_| store.known_uids(account, "INBOX", 1)).await,
    );
    show(
        "next 1000 messages by id",
        times(20, |i| {
            store.messages_after(None, None, MessageId(i64::from(i) * 1000), 1000)
        })
        .await,
    );
    let inbox_id = store
        .mailboxes()
        .await?
        .iter()
        .find(|m| m.role == Some(MailboxRole::Inbox))
        .map_or(MailboxId(0), |m| m.id);

    let (peak, now) = memory();
    println!("\nmemory while working: at most {peak} MiB, {now} MiB at the end");
    store.trim().await?;
    println!("memory at rest: {} MiB", memory().1);

    let watch = Watch::start();
    let everything = Target::Everything {
        view: View::Mailbox {
            mailbox_id: inbox_id,
        },
        up_to: MessageId(i64::MAX),
    };
    let acted = store.act(everything, Action::MarkRead).await?;
    println!("\nmark all as read, {} conversations", acted.count);
    show_one("", &watch);

    println!();
    let (mut check, mut parts, mut problems) = (Checkup::default(), Vec::new(), 0);
    loop {
        let watch = Watch::start();
        let Some(found) = store.verify_step(&mut check).await? else {
            break;
        };
        parts.push(watch.stop());
        problems += found.wrong.len();
    }
    show(&format!("a part of a check, {problems} problems"), parts);
    tidy(&store, "a step of cleaning up").await?;
    // Every fifth message, and most of them are in a conversation that stays.
    let all = store.mailboxes().await?;
    if let Some(archive) = all.iter().find(|m| m.role == Some(MailboxRole::Archive)) {
        let off = MailboxSettings {
            synced: Some(false),
            ..MailboxSettings::default()
        };
        store.set_mailbox_settings(archive.id, off).await?;
        tidy(&store, "the same after a folder was given up").await?;
    }
    let stats = store.statistics().await?;
    let bytes = stats.database_bytes / u64::from(messages.max(1));
    println!(
        "database: {} MiB, {bytes} bytes per message; {stats:?}",
        stats.database_bytes >> 20
    );
    store.close().await?;
    Ok(())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let messages = args.next().and_then(|n| n.parse().ok()).unwrap_or(100_000);
    let own = std::env::temp_dir().join(format!("pr-store-bench-{}", std::process::id()));
    let dir = args.next().map_or(own.clone(), PathBuf::from);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let result = runtime.map(|r| r.block_on(run(&dir, messages)));
    if dir == own {
        let _ = std::fs::remove_dir_all(&own);
    }
    match result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => println!("{e}"),
        Err(e) => println!("{e}"),
    }
}
