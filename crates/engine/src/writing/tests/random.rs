//! Two devices and one mailbox, and everything at once: both change, begin and throw away drafts, another program does
//! the same on the server, the connection comes and goes, and each of them can lose its power at any moment. In the
//! end every version that nobody has replaced or thrown away is on the server, and nothing else.

use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Style};
use crate::writing::testing::{blank, raw_if_there, shared, up_to_date};
use crate::writing::{draft_discard, draft_get, draft_save, drafts};
use pr_types::api::{ComposeFrom, ComposeReq, Draft, DraftRef, SaveDraftReq};
use pr_types::{ErrorKind, Flags, MailboxRole, MessageId, Result};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((x ^ (x >> 31)) % n as u64) as usize
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

/// A computer that can lose its power. Whatever runs on it then stops where it is.
struct Computer(Option<Runtime>);

impl Computer {
    fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build();
        Self(Some(runtime.unwrap()))
    }
    fn begin<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> JoinHandle<T> {
        self.0.as_ref().unwrap().spawn(work)
    }
    fn cut(&mut self) {
        let old = std::mem::replace(self, Self::new()).0.take().unwrap();
        old.shutdown_background();
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

struct Device {
    computer: Computer,
    bench: Option<Bench>,
    restarts: usize,
}

impl Device {
    async fn new(server: FakeServer) -> Self {
        let computer = Computer::new();
        let bench = computer.begin(async move { Bench::new(server).await });
        Self {
            bench: Some(bench.await.unwrap()),
            computer,
            restarts: 0,
        }
    }
    fn b(&self) -> &Bench {
        self.bench.as_ref().unwrap()
    }
    async fn restart(&mut self) {
        let mut b = self.bench.take().unwrap();
        let start = self.computer.begin(async move {
            b.restart().await;
            b
        });
        self.bench = Some(start.await.unwrap());
        self.restarts += 1;
    }
}

/// What the list of drafts shows.
#[derive(Debug, Clone, Copy)]
enum Shown {
    Own(pr_types::DraftId),
    OfOthers(MessageId),
}

async fn shown(b: &Bench) -> Vec<Shown> {
    let store = &b.session.store;
    let boxes = store.mailboxes().await.unwrap();
    let drafts = boxes.iter().find(|m| m.role == Some(MailboxRole::Drafts));
    let drafts = drafts.map(|m| m.id);
    let mut all = Vec::new();
    for row in b.list(b.role(MailboxRole::Drafts)).await {
        let Ok(t) = store.thread(row.id).await else {
            continue;
        };
        // A row names one draft, but two that go on with the same one are in the same conversation.
        all.extend(t.detail.drafts.iter().map(|d| Shown::Own(d.id)));
        for m in t.detail.messages {
            // The same conversation can have some in the trash.
            let is_there = drafts.is_some_and(|d| m.mailbox_ids.contains(&d));
            let is_ours = store.draft_of(m.id).await.is_ok_and(|d| d.is_some());
            if is_there && !is_ours {
                all.push(Shown::OfOthers(m.id));
            }
        }
    }
    all
}

struct World {
    name: String,
    dice: Dice,
    server: FakeServer,
    devices: [Device; 2],
    /// Those that have to be there in the end.
    live: BTreeSet<usize>,
    /// Nobody can tell, because the power went at that moment.
    doubtful: BTreeSet<usize>,
    next: usize,
    /// How often another program has done something.
    others: usize,
    log: Vec<String>,
}

impl Drop for World {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("{}\n{}", self.name, self.log.join("\n"));
            println!("What the server has seen:\n{}", self.server.journal());
        }
    }
}

fn version(html: &str) -> usize {
    let (_, rest) = html.split_once(">Version ").unwrap();
    let end = rest.find('.').unwrap();
    rest[..end].parse().unwrap()
}

fn text(version: usize) -> String {
    format!("<div>Version {version}.</div>")
}

impl World {
    async fn new(style: Style, seed: u64) -> Self {
        let server = shared(style).with(|o| o.poll = Duration::from_secs(4));
        let (a, b) = tokio::join!(Device::new(server.clone()), Device::new(server.clone()));
        Self {
            name: format!("{style:?}, seed {seed}"),
            dice: Dice(seed),
            server,
            devices: [a, b],
            live: BTreeSet::new(),
            doubtful: BTreeSet::new(),
            next: 0,
            others: 0,
            log: Vec::new(),
        }
    }

    /// Do something on this device, and perhaps lose its power meanwhile. `None`: nobody knows what came of it.
    async fn try_to<T: Send + 'static>(
        &mut self,
        on: usize,
        work: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Option<Result<T>> {
        let work = self.devices[on].computer.begin(work);
        if self.dice.one_in(8) {
            tokio::time::sleep(Duration::from_micros(self.dice.below(8000) as u64)).await;
            self.log.push("   the power is gone".into());
            self.devices[on].computer.cut();
            // If it comes to an answer, that one also says when it was cut short. Work that was thrown away in the
            // middle says so as a mistake; nobody is there any more to read it.
            let answer = work.await.ok();
            self.devices[on].restart().await;
            return answer.filter(|a| !matches!(a, Err(e) if matches!(e.kind, ErrorKind::Cancelled | ErrorKind::Internal)));
        }
        Some(work.await.unwrap())
    }

    async fn shown(&mut self, on: usize) -> Option<Shown> {
        let all = shown(self.devices[on].b()).await;
        (!all.is_empty()).then(|| all[self.dice.below(all.len())])
    }

    async fn open(&mut self, on: usize) -> Option<Draft> {
        let restarts = self.devices[on].restarts;
        let shown = self.shown(on).await?;
        let s = self.devices[on].b().session.clone();
        let opened = async move {
            match shown {
                Shown::Own(draft_id) => draft_get(&s, DraftRef { draft_id }).await,
                Shown::OfOthers(message_id) => {
                    let from = ComposeFrom::Continue { message_id };
                    crate::writing::start(&s, ComposeReq { from }).await
                }
            }
        };
        let opened = self.try_to(on, opened).await?;
        if self.devices[on].restarts > restarts {
            // And with the power the window is gone.
            return None;
        }
        if let Err(e) = &opened {
            self.log
                .push(format!("{on}: {shown:?} cannot be opened: {e}"));
        }
        opened.ok()
    }

    async fn is_stored(&self, on: usize, d: &Draft, n: usize) -> bool {
        let stored = drafts::stored(&self.devices[on].b().session, d.id)
            .await
            .unwrap();
        stored.is_some_and(|d| version(&d.html) == n)
    }

    async fn save(&mut self, on: usize, mut d: Draft, base: Option<usize>) {
        let n = self.next;
        self.next += 1;
        self.log
            .push(format!("{on}: version {n} for {base:?} in {:?}", d.id));
        d.html = text(n);
        let s = self.devices[on].b().session.clone();
        let req = SaveDraftReq {
            draft: d.clone(),
            force: false,
        };
        let answer = self
            .try_to(on, async move { draft_save(&s, req).await })
            .await;
        let is_saved = match answer {
            Some(Ok(_)) => true,
            Some(Err(e)) => {
                self.log.push(format!("   refused: {e}"));
                assert!(
                    matches!(e.kind, ErrorKind::Conflict | ErrorKind::NotFound),
                    "{e:?}"
                );
                false
            }
            None => self.is_stored(on, &d, n).await,
        };
        self.log.push(format!("   saved: {is_saved}"));
        if is_saved {
            self.live.insert(n);
            if let Some(base) = base {
                self.live.remove(&base);
            }
        }
    }

    async fn discard(&mut self, on: usize) {
        let Some(mut d) = self.open(on).await else {
            return;
        };
        let n = version(&d.html);
        self.log.push(format!("{on}: throw away version {n}"));
        let is_theirs = d.rev == 0;
        if is_theirs {
            // The interface stores it first, because then it can come back. If that is all that happens, there are two.
            d.html = text(self.next);
            self.log.push(format!("   as version {}", self.next));
            self.next += 1;
        }
        let s = self.devices[on].b().session.clone();
        let (draft_id, draft) = (d.id, d.clone());
        let work = async move {
            if is_theirs {
                draft_save(&s, SaveDraftReq { draft, force: true }).await?;
            }
            draft_discard(&s, DraftRef { draft_id }).await
        };
        let stored = version(&d.html);
        match self.try_to(on, work).await {
            Some(answer) => {
                answer.unwrap();
                self.live.remove(&n);
            }
            None if self.is_stored(on, &d, stored).await => {
                if is_theirs {
                    self.live.remove(&n);
                    self.live.insert(stored);
                }
            }
            None => {
                self.live.remove(&n);
                self.doubtful.insert(n);
            }
        }
    }

    /// Open a draft of the other device, and close the window again. Nothing may come of that.
    async fn look(&mut self, on: usize) {
        let Some(d) = self.open(on).await.filter(|d| d.rev == 0) else {
            return;
        };
        self.log
            .push(format!("{on}: look at version {}", version(&d.html)));
        let s = self.devices[on].b().session.clone();
        let close = async move { draft_discard(&s, DraftRef { draft_id: d.id }).await };
        if let Some(answer) = self.try_to(on, close).await {
            answer.unwrap();
        }
    }

    /// Another program sends one of the drafts on the server, throws it away or goes on with it.
    fn other_program(&mut self) {
        let all = self.server.messages("Drafts");
        if all.is_empty() {
            return;
        }
        let m = &all[self.dice.below(all.len())];
        let Some(raw) = raw_if_there(&self.server, m) else {
            return;
        };
        let raw = raw.replace("=\r\n", "");
        let n = version(&raw);
        // If a device has not heard yet that its copy has arrived, it may put it there once more.
        self.live.remove(&n);
        self.doubtful.insert(n);
        self.others += 1;
        let done = match self.dice.below(5) {
            0 => {
                self.server.delete(m.id);
                "deletes it".into()
            }
            1 => {
                self.server.move_to(m.id, "Trash");
                "throws it away".into()
            }
            2 => {
                self.server.move_to(m.id, "Sent");
                "sends it".into()
            }
            what => {
                let next = self.next;
                self.next += 1;
                // Without another name, only the size and the date tell that this is another message. Every program
                // writes a new date; without one, nothing could tell if we never heard where our copy is.
                let longer = format!("Version {next}. {}", ".".repeat(next));
                let mut new = raw.replace(&format!("Version {n}."), &longer);
                let date = new.lines().find(|l| l.starts_with("Date: ")).unwrap();
                let hour = format!(
                    "Date: Mon, 4 Jan 2027 {:02}:{:02}:00 +0000",
                    next / 60,
                    next % 60
                );
                new = new.replacen(&date.to_owned(), &hour, 1);
                if what == 3 {
                    let id = m.message_id.as_deref().unwrap();
                    new = new.replace(id, &format!("{next}@phone.example"));
                }
                let id = self.server.deliver("Drafts", new);
                let flags = Flags::DRAFT | Flags::SEEN;
                self.server.flag(id, flags, Flags::empty());
                self.server.delete(m.id);
                self.live.insert(next);
                format!("makes version {next} of it, also a new name: {}", what == 3)
            }
        };
        self.log
            .push(format!("another program has version {n}, and {done}"));
    }

    async fn step(&mut self) {
        let on = self.dice.below(2);
        // More than two that disappear at the same time would be taken for a mistake of the server.
        let dice = if self.live.len() > 2 {
            18
        } else {
            self.dice.below(29)
        };
        match dice {
            0..=3 if self.live.len() < 2 => {
                let d = blank(self.devices[on].b()).await;
                self.save(on, d, None).await;
            }
            0..=13 => {
                if let Some(d) = self.open(on).await {
                    let base = version(&d.html);
                    self.save(on, d, Some(base)).await;
                }
            }
            14..=17 => {
                let wait = Duration::from_millis(self.dice.below(60) as u64);
                tokio::time::sleep(wait).await;
            }
            18 | 19 => self.discard(on).await,
            23 | 24 => self.look(on).await,
            20 => {
                let offline = self.dice.one_in(2);
                self.log.push(format!("   offline: {offline}"));
                self.server.offline(offline);
            }
            21 | 22 => {
                let fault = if self.dice.one_in(2) {
                    Fault::After(ErrorKind::Network)
                } else {
                    Fault::Before(ErrorKind::Network)
                };
                self.log.push(format!("   a change will meet {fault:?}"));
                self.server.fault(Call::Apply, fault);
            }
            26..=28 => self.other_program(),
            _ => {
                self.log.push(format!("{on}: restart"));
                self.devices[on].restart().await;
            }
        }
        if self.dice.one_in(3) {
            let wait = Duration::from_millis(self.dice.below(25) as u64);
            tokio::time::sleep(wait).await;
        }
    }

    fn there(&self) -> Vec<usize> {
        let all = self.server.messages("Drafts");
        let mut all: Vec<usize> = all
            .iter()
            .filter_map(|m| raw_if_there(&self.server, m))
            .map(|raw| version(&raw.replace("=\r\n", "")))
            .collect();
        all.sort_unstable();
        all
    }

    async fn check(&mut self) {
        self.server.heal();
        let is_right = |there: &[usize]| {
            let once: BTreeSet<usize> = there.iter().copied().collect();
            let known = |n: &usize| self.live.contains(n) || self.doubtful.contains(n);
            once.len() == there.len() && self.live.is_subset(&once) && once.iter().all(known)
        };
        for d in &self.devices {
            up_to_date(d.b()).await;
        }
        let began = Instant::now();
        // Right, and it stays so.
        let mut right = 0;
        while right < 10 {
            let there = self.there();
            right = if is_right(&there) { right + 1 } else { 0 };
            assert!(
                began.elapsed() < Duration::from_secs(30),
                "{:?} should be there, perhaps {:?}, and there is {there:?}",
                self.live,
                self.doubtful
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for d in &self.devices {
            up_to_date(d.b()).await;
        }
        assert!(is_right(&self.there()), "{:?}", self.there());
        for on in 0..2 {
            self.check_lists(on, self.there().len()).await;
        }
    }

    /// Nothing is missing in Drafts, nothing is there twice, and nothing that was thrown away elsewhere.
    async fn check_lists(&self, on: usize, count: usize) {
        let (b, restarts) = (self.devices[on].b(), self.devices[on].restarts);
        // Without a connection it can miss that several are gone, and then hear of all of them at once.
        let can_have_more = restarts > 0 || self.others > 2;
        let began = Instant::now();
        loop {
            let all = shown(b).await;
            let mut only_here = 0;
            for one in &all {
                if let Shown::Own(id) = one {
                    let stored = drafts::stored(&b.session, *id).await.unwrap();
                    only_here += usize::from(stored.is_some_and(|d| !d.on_server));
                }
            }
            // It takes a moment to note that the copy of a draft is gone. One whose copy went just before the end
            // stays in the list, until the user throws it away.
            if all.len() == count + only_here && (only_here == 0 || can_have_more) {
                break;
            }
            assert!(
                began.elapsed() < Duration::from_secs(30),
                "{on} should show {count}, and shows {all:?}, {only_here} of them only here, after {restarts} restarts"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// `SEED=17 cargo test … random` repeats one of them, as far as threads can be repeated, and `CASES=1000` looks for
/// more.
#[tokio::test(flavor = "multi_thread")]
async fn no_word_is_lost_between_two_devices() {
    let var = |name| std::env::var(name).ok().map(|v| v.parse::<u64>().unwrap());
    let seeds = match var("SEED") {
        Some(seed) => seed..seed + 1,
        None => 0..var("CASES").unwrap_or(10),
    };
    for seed in seeds {
        let style = if seed.is_multiple_of(2) {
            Style::Folders
        } else {
            Style::Labels
        };
        let mut world = World::new(style, seed).await;
        for _ in 0..30 {
            world.step().await;
        }
        world.check().await;
    }
}
