//! Everything at once, in an order that nobody has thought of: another client that changes things,
//! our own operations, a service that throttles, breaks connections and forgets its links, calls that
//! are given up, a full disk, restarts. When it has calmed down, the store has to be as the server.
//!
//! `SEEDS=100..200` in the environment runs others than the usual ones.

use crate::client::*;
use pr_graph::mock::{GraphServer, Returns};
use pr_types::*;
use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use std::collections::HashMap;
use std::time::Duration;

struct Run {
    seed: u64,
    rng: StdRng,
    server: GraphServer,
    client: Client,
    /// Ids of folders that messages can be in.
    folders: Vec<String>,
    /// Numbers for new messages and folders.
    n: usize,
    /// What was on the server when the store was last known to be the same, by id. Whatever is
    /// changed later is taken out.
    settled: HashMap<String, String>,
    /// The service does not say everything.
    silent: bool,
    /// Every other page of news has none, so it looks as if there always were some.
    empty_pages: bool,
    /// The service tells what was done with a message.
    verbs: bool,
    /// Whether each message was ever answered or forwarded. The service keeps only what was last.
    ever: HashMap<String, Flags>,
    /// What has been done, to be shown when something is wrong.
    history: Vec<String>,
}

impl Drop for Run {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("seed {}:\n{}", self.seed, self.history.join("\n"));
        }
    }
}

impl Run {
    async fn new(seed: u64) -> Self {
        let mut rng = StdRng::seed_from_u64(seed);
        let (server, client) = inbox_with(0).await;
        let silent = rng.random_ratio(1, 6);
        let (empty_pages, verbs) = (rng.random(), rng.random_ratio(7, 8));
        server.quirks(|q| {
            q.delta_page = *[1, 3, 20, 1000].choose(&mut rng).unwrap();
            q.list_page = *[7, 60, 1000].choose(&mut rng).unwrap();
            q.empty_pages = empty_pages;
            q.duplicates = rng.random();
            q.shuffled = rng.random();
            q.partial_updates = rng.random();
            q.replays = rng.random();
            q.returns = if silent {
                Returns::Silent
            } else {
                *[Returns::Shown, Returns::Both, Returns::OnlyRemoval]
                    .choose(&mut rng)
                    .unwrap()
            };
            q.whole_files = rng.random_ratio(1, 8);
            q.no_content_id = rng.random_ratio(1, 8);
            q.no_attachments_in_lists = rng.random_ratio(1, 8);
            q.no_extended_properties = !verbs;
            q.no_permanent_delete = rng.random();
            q.delete_moves = rng.random();
        });
        let m = client.mailbox.clone();
        let mut folders: Vec<String> = ["inbox", "archive", "deleteditems", "sentitems"]
            .iter()
            .map(|f| m.folder(f))
            .collect();
        folders.push(m.add_folder("msgfolderroot", "Projects"));
        let (settled, ever, history) = (HashMap::new(), HashMap::new(), Vec::new());
        let mut run = Self {
            seed,
            rng,
            server,
            client,
            folders,
            n: 0,
            settled,
            silent,
            empty_pages,
            verbs,
            ever,
            history,
        };
        run.server.quirks(|q| run.history.push(format!("{q:?}")));
        // Some of them within the same second.
        let step = *[0, 1, 50, 3600].choose(&mut run.rng).unwrap();
        let most = if step == 0 { 60 } else { 350 };
        for i in 0..run.rng.random_range(0..most) {
            let folder = if run.rng.random_ratio(3, 4) {
                0
            } else {
                run.rng.random_range(0..run.folders.len())
            };
            run.n += 1;
            m.store(&run.folders[folder], mail(run.n), NOON - i * step);
        }
        run
    }

    fn all(&self) -> Vec<String> {
        self.folders
            .iter()
            .flat_map(|f| self.client.mailbox.messages(f))
            .map(|m| m.id)
            .collect()
    }

    fn some_message(&mut self) -> Option<String> {
        let all = self.all();
        // The new ones more often than the others.
        match self.rng.random() {
            true => all.choose(&mut self.rng).cloned(),
            false => all.iter().max().cloned(),
        }
    }

    fn some_folder(&mut self) -> String {
        self.folders.choose(&mut self.rng).unwrap().clone()
    }

    fn some_messages(&mut self) -> Vec<String> {
        let mut all: Vec<String> = (0..self.rng.random_range(1..30))
            .filter_map(|_| self.some_message())
            .collect();
        all.sort();
        all.dedup();
        all
    }

    fn note(&mut self, what: String) {
        self.history.push(what);
    }

    /// Somebody at another computer.
    fn another_client(&mut self) {
        let m = self.client.mailbox.clone();
        let action = self.rng.random_range(0..20);
        self.note(format!("another client: {action}"));
        if action < 5 {
            self.n += 1;
            m.deliver(mail(self.n));
            return;
        }
        match action {
            5 => {
                // Mail from another account, with its old date.
                self.n += 1;
                let (folder, at) = (
                    self.some_folder(),
                    NOON - self.rng.random_range(0..1_000_000),
                );
                m.store(&folder, mail(self.n), at);
                return;
            }
            6 => {
                self.n += 1;
                let below = self.some_folder();
                self.folders
                    .push(m.add_folder(&below, &format!("Folder {}", self.n)));
                return;
            }
            7 => {
                let folder = self.some_folder();
                m.rename_folder(&folder, &format!("Renamed {}", self.n));
                return;
            }
            8 if self.folders.len() > 5 => {
                let last = self.folders.pop().unwrap();
                // With everything in it.
                for item in m.messages(&last) {
                    self.settled.remove(&item.id);
                }
                m.delete_folder(&last);
                return;
            }
            _ => {}
        }
        for id in self.some_messages() {
            self.settled.remove(&id);
            self.note(format!(
                "    {}, in {}",
                short(&id),
                short(&m.message(&id).unwrap().folder)
            ));
            match action {
                9 | 10 => m.set_read(&id, self.rng.random()),
                11 => m.set_flagged(&id, self.rng.random()),
                12 => m.set_categories(
                    &id,
                    [&[][..], &["Red category"], &["A", "Red category"]]
                        .choose(&mut self.rng)
                        .unwrap(),
                ),
                13 if !self.verbs => {}
                13 => {
                    let (verb, flag) = *[
                        (102, Flags::ANSWERED),
                        (103, Flags::ANSWERED),
                        (104, Flags::FORWARDED),
                    ]
                    .choose(&mut self.rng)
                    .unwrap();
                    m.set_last_verb(&id, Some(verb));
                    self.ever.entry(id).or_insert(Flags::empty()).insert(flag);
                }
                14 => m.delete(&id),
                _ => {
                    let to = self.some_folder();
                    let from = m.message(&id).unwrap().folder;
                    m.move_to(&id, &to);
                    let back = self.rng.random_ratio(1, 3);
                    self.note(format!("        to {}, and back: {back}", short(&to)));
                    if back {
                        m.move_to(&id, &from);
                    }
                }
            }
        }
    }

    /// Carries out an operation as the queue of the engine does: again, until it is done. Now and then
    /// it is given up in the middle.
    async fn queue(&mut self, op: impl Fn(Vec<RemoteRef>) -> RemoteOp<'static>, ids: &[String]) {
        let mut open: Vec<RemoteRef> = ids.iter().cloned().map(RemoteRef::Id).collect();
        let mut retry = false;
        // A copy that the server is still working on when it is given up cannot be seen yet.
        let may_be_given_up = !matches!(op(Vec::new()), RemoteOp::Copy { .. });
        for _ in 0..200 {
            let attempt = self.client.graph.apply(op(open.clone()), retry);
            let attempt = match self.rng.random_range(0..5) {
                0 if may_be_given_up => {
                    let patience = Duration::from_millis(self.rng.random_range(1..20));
                    let Ok(result) = tokio::time::timeout(patience, attempt).await else {
                        retry = true;
                        continue;
                    };
                    result
                }
                _ => attempt.await,
            };
            match attempt {
                Ok(outcome) => {
                    let failed: Vec<RemoteRef> = outcome
                        .failed
                        .into_iter()
                        .map(|(r, e)| {
                            assert!(
                                e.is_transient() || e.kind == ErrorKind::Conflict,
                                "{}: {e:?}",
                                self.seed
                            );
                            r
                        })
                        .collect();
                    if failed.is_empty() {
                        return;
                    }
                    open = failed;
                }
                Err(e) => assert!(e.is_transient(), "{}: {e:?}", self.seed),
            }
            retry = true;
        }
        panic!("{}: an operation is never done", self.seed);
    }

    async fn our_operation(&mut self) {
        let ids = self.some_messages();
        let m = self.client.mailbox.clone();
        m.set_full(false);
        ids.iter().for_each(|id| drop(self.settled.remove(id)));
        let done = [Flags::ANSWERED, Flags::FORWARDED];
        let flag = *[Flags::SEEN, Flags::FLAGGED, done[0], done[1]]
            .choose(&mut self.rng)
            .unwrap();
        let exists = |id: &&String| m.message(id).is_some();
        let what = self.rng.random_range(0..6);
        self.note(format!(
            "we: {what} with {:?}",
            ids.iter().map(|id| short(id)).collect::<Vec<_>>()
        ));
        match what {
            0 if done.contains(&flag) => {
                if self.verbs {
                    let (add, remove) = (flag, Flags::empty());
                    self.queue(|refs| RemoteOp::SetFlags { refs, add, remove }, &ids)
                        .await;
                    assert!(
                        ids.iter()
                            .all(|id| flags_of(&m.message(id).unwrap()).contains(flag)),
                        "{}",
                        self.seed
                    );
                    for id in ids {
                        self.ever.entry(id).or_insert(Flags::empty()).insert(flag);
                    }
                }
            }
            0 => {
                let add: bool = self.rng.random();
                let (add, remove) = if add {
                    (flag, Flags::empty())
                } else {
                    (Flags::empty(), flag)
                };
                self.queue(|refs| RemoteOp::SetFlags { refs, add, remove }, &ids)
                    .await;
                let now = |id: &String| flags_of(&m.message(id).unwrap());
                assert!(
                    ids.iter()
                        .all(|id| now(id).contains(add) && !now(id).intersects(remove)),
                    "{}",
                    self.seed
                );
            }
            1 => {
                let (add, remove) = (
                    vec!["kw:Ours".to_owned()],
                    vec!["kw:Red category".to_owned()],
                );
                self.queue(
                    |refs| RemoteOp::SetLabels {
                        refs,
                        add: add.clone(),
                        remove: remove.clone(),
                    },
                    &ids,
                )
                .await;
                for id in &ids {
                    let now = m.message(id).unwrap().categories;
                    assert!(
                        now.iter().any(|c| c == "Ours") && !now.iter().any(|c| c == "Red category"),
                        "{}",
                        self.seed
                    );
                }
            }
            2 => {
                let (from, to) = (self.some_folder(), self.some_folder());
                self.note(format!("    from {} to {}", short(&from), short(&to)));
                let before: HashMap<&String, String> = ids
                    .iter()
                    .map(|id| (id, m.message(id).unwrap().folder))
                    .collect();
                self.queue(
                    |refs| RemoteOp::Move {
                        refs,
                        from: from.clone(),
                        to: to.clone(),
                    },
                    &ids,
                )
                .await;
                for (id, before) in before {
                    let expected = if before == from { &to } else { &before };
                    assert_eq!(&m.message(id).unwrap().folder, expected, "{}", self.seed);
                }
            }
            3 => {
                let to = self.some_folder();
                let count = |name: &str| {
                    let named = |i: &&pr_graph::mock::Item| {
                        i.raw.windows(name.len()).any(|w| w == name.as_bytes())
                    };
                    m.messages(&to).iter().filter(named).count()
                };
                let name = |id: &String| {
                    let name = pr_mime::parse_headers(&m.message(id).unwrap().raw)
                        .message_id
                        .unwrap();
                    format!("<{name}>")
                };
                // Not more of them than have different names.
                let mut names: HashMap<String, (String, usize)> = HashMap::new();
                for id in &ids {
                    names
                        .entry(name(id))
                        .or_insert_with(|| (id.clone(), count(&name(id))));
                }
                let ids: Vec<String> = names.values().map(|(id, _)| id.clone()).collect();
                self.queue(
                    |refs| RemoteOp::Copy {
                        refs,
                        to: to.clone(),
                    },
                    &ids,
                )
                .await;
                for (name, (_, before)) in &names {
                    let now = count(name);
                    assert!(
                        now >= 1 && now <= before + 1,
                        "{}: {before} and now {now} copies",
                        self.seed
                    );
                }
            }
            4 => {
                let ids = ids.get(..3).unwrap_or(&ids);
                self.queue(|refs| RemoteOp::Delete { refs }, ids).await;
                assert_eq!(ids.iter().filter(exists).count(), 0, "{}", self.seed);
            }
            _ => self.our_draft().await,
        }
    }

    /// Several versions of a draft, each of which replaces the last one.
    async fn our_draft(&mut self) {
        let m = self.client.mailbox.clone();
        let mut last: Option<(RemoteRef, Option<String>)> = None;
        self.n += 1;
        // A request that was given up may still arrive, and changes the last version once more.
        let mut may_change = false;
        for version in 0..self.rng.random_range(1..4) {
            let name = format!("draft{}.{version}@here.example", self.n);
            let raw: bytes::Bytes = mail(self.n)
                .replace(&format!("m{}@else.example", self.n), &name)
                .replace("From: ", "From: me@here.example\r\nX: ")
                .into();
            let (mut retry, mut given_up) = (false, false);
            let outcome = loop {
                let op = RemoteOp::Append {
                    mailbox: m.folder("drafts"),
                    message: &raw,
                    flags: Flags::DRAFT | Flags::SEEN,
                    received_at: None,
                    message_id: name.clone(),
                    replace: last.clone(),
                };
                let attempt = self.client.graph.apply(op, retry);
                let patience = match self.rng.random_range(0..4) {
                    0 => Duration::from_millis(self.rng.random_range(1..30)),
                    _ => Duration::from_secs(300),
                };
                let Ok(result) = tokio::time::timeout(patience, attempt).await else {
                    (retry, given_up) = (true, true);
                    continue;
                };
                match result {
                    Ok(outcome) if outcome.failed.iter().all(|(_, e)| !e.is_transient()) => {
                        break outcome;
                    }
                    Ok(_) => {}
                    Err(e) => assert!(e.is_transient(), "{}: {e:?}", self.seed),
                }
                retry = true;
            };
            let kept = may_change
                && outcome
                    .failed
                    .iter()
                    .any(|(_, e)| e.kind == ErrorKind::Conflict);
            assert!(
                outcome.failed.is_empty() || kept,
                "{}: {outcome:?}",
                self.seed
            );
            let created = outcome.created.unwrap();
            let ours = |n: &str| {
                let named = |i: &&pr_graph::mock::Item| {
                    pr_mime::parse_headers(&i.raw).message_id.as_deref() == Some(n)
                };
                m.messages("drafts")
                    .iter()
                    .filter(named)
                    .map(|i| RemoteRef::Id(i.id.clone()))
                    .collect::<Vec<_>>()
            };
            let now = ours(&name);
            assert!(now.contains(&created), "{}", self.seed);
            if let Some((old, _)) = &last {
                let RemoteRef::Id(old) = old else {
                    unreachable!()
                };
                assert_eq!(
                    m.message(old).is_some(),
                    kept,
                    "{}: the last version",
                    self.seed
                );
            }
            let RemoteRef::Id(id) = &created else {
                unreachable!()
            };
            let revision = m.message(id).unwrap().version;
            last = Some((created, Some(revision)));
            // On a busy computer it may arrive much later.
            may_change |= given_up;
        }
    }

    /// What the engine does all the time. It may fail, or be given up.
    async fn some_work(&mut self) {
        let give_up = match self.rng.random_range(0..4) {
            0 => Duration::from_millis(self.rng.random_range(1..60)),
            _ => Duration::from_secs(300),
        };
        let scopes = self.client.scopes();
        let what = self.rng.random_range(0..6);
        let scope = scopes.choose(&mut self.rng).cloned();
        let name = scope.as_ref().map(|s| short(&s.id).to_owned());
        let client = &self.client;
        let work = async {
            match (what, scope) {
                (0, _) | (_, None) => client.list().await,
                (1, Some(scope)) => client.sync_once(&scope).await.map(drop),
                (2 | 3, Some(scope)) if !client.is_complete(&scope) => {
                    client.backfill_once(&scope).await.map(drop)
                }
                _ => client.poll().await.map(drop),
            }
        };
        let allowed = |e: &Error| {
            use ErrorKind as K;
            e.is_transient()
                || matches!(
                    e.kind,
                    K::StateExpired | K::NotFound | K::Storage | K::Quota | K::Permission
                )
        };
        let result = tokio::time::timeout(give_up, work).await;
        self.note(format!("work {what} in {name:?}: {result:?}"));
        if let Ok(Err(e)) = result {
            assert!(allowed(&e), "{}: {e:?}", self.seed);
        }
        self.check_the_settled();
    }

    /// A message that nobody has touched never disappears from the store.
    fn check_the_settled(&self) {
        let rows = self.client.rows();
        for (id, folder) in &self.settled {
            let at = &rows[id].at;
            assert!(
                at.contains(folder),
                "{}: a message that nobody has touched was in {folder} and is in {at:?}",
                self.seed
            );
        }
    }

    async fn step(&mut self) {
        let what = self.rng.random_range(0..100);
        if what >= 88 {
            self.note(format!("step {what}"));
        }
        match what {
            0..35 => self.another_client(),
            35..45 => self.our_operation().await,
            45..88 => self.some_work().await,
            88..90 => self.client.mailbox.expire_links(),
            90 => self.client.mailbox.set_full(true),
            91..93 => self.client.mailbox.set_full(false),
            93 => drop(self.client.mailbox.renew_token()),
            94 => self
                .client
                .broken_commits
                .store(2, std::sync::atomic::Ordering::Relaxed),
            95 => self.client.advance(self.rng.random_range(0..30_000)),
            96 => self.restart().await,
            97 => self.client.graph.trim().await,
            _ => self.settle(false).await,
        }
    }

    async fn restart(&mut self) {
        let client = std::mem::replace(&mut self.client, inbox_with(0).await.1);
        self.client = client.restarted(&self.server);
    }

    /// Nothing goes wrong any more, and then the store has to be right.
    async fn settle(&mut self, at_the_end: bool) {
        let context = format!("seed {}", self.seed);
        self.server.chaos(0, 0);
        self.client
            .broken_commits
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.client.mailbox.set_full(false);
        self.client.advance(7 * 3600);
        if self.silent {
            // What it did not say comes out when it has to say everything.
            self.client.mailbox.expire_links();
        }
        self.client.settle().await.expect(&context);
        if self.client.is_without_feed() {
            // Too many links have expired today. Tomorrow there are others.
            self.client.advance(24 * 3600);
            self.restart().await;
        }
        for _ in 0..2 {
            self.client.settle().await.expect(&context);
        }
        for round in 0.. {
            if self.client.poll().await.expect(&context).is_empty()
                || self.empty_pages && round == 8
            {
                break;
            }
            assert!(round < 50, "{context}: there is always something new");
        }
        let differences = self.client.differences();
        assert!(
            differences.is_empty(),
            "{context}, at the end: {at_the_end}: {differences:#?}"
        );
        for (id, row) in self.client.rows() {
            let ever = self.ever.get(&id).copied().unwrap_or(Flags::empty());
            let more = row.flags & (Flags::ANSWERED | Flags::FORWARDED);
            assert!(
                ever.contains(more),
                "{context}: {} has {more:?} and only {ever:?} were ever set",
                short(&id)
            );
        }
        self.settled.clear();
        for folder in self.folders.clone() {
            for item in self.client.mailbox.messages(&folder) {
                self.settled.insert(item.id, folder.clone());
            }
        }
        if !at_the_end {
            self.chaos();
        }
    }

    fn chaos(&mut self) {
        let per_mille = *[0, 5, 20, 60].choose(&mut self.rng).unwrap();
        self.server.chaos(self.rng.random(), per_mille);
    }
}

async fn run(seed: u64) {
    let mut run = Run::new(seed).await;
    run.chaos();
    let _ = run.client.list().await;
    for _ in 0..90 {
        run.step().await;
    }
    run.settle(true).await;
    let violations = run.server.violations();
    assert!(violations.is_empty(), "{seed}: {violations:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn whatever_happens_the_store_is_right_in_the_end() {
    let seeds = std::env::var("SEEDS").unwrap_or_else(|_| "0..20".into());
    let (from, to) = seeds.split_once("..").unwrap();
    let (from, to): (u64, u64) = (from.parse().unwrap(), to.parse().unwrap());
    let mut all = tokio::task::JoinSet::new();
    let mut failed = Vec::new();
    for seed in from..to {
        if all.len() >= 10 {
            failed.extend(all.join_next().await.unwrap().err());
        }
        all.spawn(run(seed));
    }
    failed.extend(all.join_all_results().await);
    assert!(failed.is_empty(), "{} runs failed", failed.len());
}

/// So that one failure does not hide the others.
trait Results {
    async fn join_all_results(self) -> Vec<tokio::task::JoinError>;
}

impl Results for tokio::task::JoinSet<()> {
    async fn join_all_results(mut self) -> Vec<tokio::task::JoinError> {
        let mut out = Vec::new();
        while let Some(done) = self.join_next().await {
            out.extend(done.err());
        }
        out
    }
}
