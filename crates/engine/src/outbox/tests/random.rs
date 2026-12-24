//! Everything at once, at random. What the server has got in the end has to fit what the user was told.

use super::*;
use pr_types::{DraftId, Flags};
use std::cell::Cell;
use std::collections::BTreeMap;
use tokio::sync::Notify;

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
    fn pick<'a, T>(&mut self, all: &'a [T]) -> Option<&'a T> {
        (!all.is_empty()).then(|| &all[self.below(all.len())])
    }
}

/// What the user knows about a message.
struct Written {
    /// `None` for one of several copies, which was not made from a draft.
    draft: Option<DraftId>,
    to: Vec<&'static str>,
    /// What pressing the key has answered. `None` if there was no answer.
    answer: Option<bool>,
    taken_back: bool,
    /// The user has sent it again because nobody knew whether it had arrived.
    again: usize,
    /// The user has sent it again to those who were refused.
    rest: bool,
    /// The user has said that it is done, whatever is in doubt and whoever was refused.
    settled: bool,
}

impl Written {
    /// What the server says about it comes in more than one answer.
    fn is_divided(&self) -> bool {
        self.draft.is_none() || self.rest
    }
}

struct World {
    name: String,
    dice: Dice,
    computer: Computer,
    server: FakeServer,
    bench: Option<Bench>,
    ears: Vec<Ears>,
    written: BTreeMap<String, Written>,
    /// How often an answer of the server may have been lost.
    lost: usize,
    /// The server puts a copy into Sent, whether or not it says so.
    files: bool,
    log: Vec<String>,
}

/// Nobody could repeat it otherwise.
impl Drop for World {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("{}\n{}", self.name, self.log.join("\n"));
            println!("What the server has seen:\n{}", self.server.journal());
        }
    }
}

impl World {
    async fn new(style: Style, seed: u64) -> Self {
        let files = seed % 3 < 2;
        let server = FakeServer::new(style).with(|o| {
            o.poll = Duration::from_secs(4);
            o.saves_sent = files && seed.is_multiple_of(3);
            o.saves_silently = files && !o.saves_sent;
        });
        server.refuse(CAT);
        let computer = Computer::new();
        let start = {
            let server = server.clone();
            computer.begin(async move { hasty(server).await })
        };
        let mut bench = start.await.unwrap();
        Self {
            name: format!("{style:?}, seed {seed}"),
            dice: Dice(seed),
            computer,
            server,
            ears: vec![Ears::of(&mut bench)],
            bench: Some(bench),
            written: BTreeMap::new(),
            lost: 0,
            files,
            log: Vec::new(),
        }
    }

    fn b(&self) -> &Bench {
        self.bench.as_ref().unwrap()
    }

    /// Do something, and perhaps the program ends meanwhile. `None`: nobody knows what came of it.
    async fn try_to<T: Send + 'static>(
        &mut self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> Option<T> {
        let work = self.computer.begin(work);
        let end = self.dice.below(18);
        if end > 2 {
            return Some(work.await.unwrap());
        }
        tokio::time::sleep(Duration::from_micros(self.dice.below(9000) as u64)).await;
        // What it says while its tasks end one after the other is seen by nobody.
        let is_heard = work.is_finished();
        if end > 0 {
            self.log.push("   the power is gone".into());
            self.computer.cut().await;
        } else {
            self.log.push("   somebody closes the program".into());
        }
        self.restart().await;
        work.await.ok().filter(|_| is_heard)
    }

    async fn restart(&mut self) {
        self.lost += 1;
        let mut b = self.bench.take().unwrap();
        b.settings.undo_send_secs = [0, 0, 10][self.dice.below(3)];
        let start = self.computer.begin(async move {
            b.restart().await;
            b
        });
        let mut b = start.await.unwrap();
        self.ears.push(Ears::of(&mut b));
        self.bench = Some(b);
    }

    async fn write(&mut self, step: usize) {
        let subject = format!("n {step:03}");
        let all: [&[&'static str]; 5] = [&[ANN], &[ANN, BOB], &[CAT], &[ANN, CAT], &[BOB]];
        let to = self.dice.pick(&all).copied().unwrap();
        // Of a server that files each of them there would be several in Sent.
        if !self.files && self.dice.one_in(5) {
            return self.write_copies(step, to).await;
        }
        let b = self.b();
        let mut req = request(draft(b, to, &subject).await);
        let (s, id) = (b.session.clone(), req.draft.id);
        if self.dice.one_in(6) {
            req.send_at = Some(s.now() + self.dice.below(40_000) as Timestamp);
        }
        let twice = self.dice.one_in(5);
        self.log.push(format!("{step}: write {subject} to {to:?}"));
        let answer = self
            .try_to(async move {
                if twice {
                    let (one, other) = tokio::join!(send(&s, req.clone()), send(&s, req.clone()));
                    assert_eq!(one.is_ok(), other.is_ok());
                    return one;
                }
                send(&s, req).await
            })
            .await;
        if let Some(Err(e)) = &answer {
            self.log.push(format!("   refused: {e:?}"));
        }
        self.knows_of(subject, Some(id), to, answer.map(|a| a.is_ok()));
    }

    /// Everybody gets one of their own, as with encryption.
    async fn write_copies(&mut self, step: usize, to: &'static [&'static str]) {
        let subject = format!("n {step:03}");
        self.log
            .push(format!("{step}: write {subject} to each of {to:?}"));
        let (s, account, about) = (self.b().session.clone(), self.b().id, subject.clone());
        let answer = self
            .try_to(async move { copies_to(&s, account, to, &[], &about).await })
            .await;
        self.knows_of(subject, None, to, answer.map(|_| true));
    }

    fn knows_of(
        &mut self,
        subject: String,
        draft: Option<DraftId>,
        to: &[&'static str],
        answer: Option<bool>,
    ) {
        let written = Written {
            draft,
            to: to.to_vec(),
            answer,
            taken_back: false,
            again: 0,
            rest: false,
            settled: false,
        };
        self.written.insert(subject, written);
    }

    async fn is_draft(&self, subject: &str) -> bool {
        let b = self.b();
        match self.written[subject].draft {
            Some(id) => b.session.store.draft(id).await.is_ok(),
            None => {
                let drafts = b.subjects(b.role(MailboxRole::Drafts)).await;
                drafts.iter().any(|d| d == subject)
            }
        }
    }

    async fn some_item(&mut self) -> Option<OutboxItem> {
        let all = list(&self.b().session).await.unwrap();
        self.dice.pick(&all).cloned()
    }

    async fn take_back(&mut self) {
        let Some(i) = self.some_item().await else {
            return;
        };
        self.log
            .push(format!("   take back {} ({:?})", i.subject, i.state));
        let s = self.b().session.clone();
        let id = i.id;
        let answer = self.try_to(async move { cancel(&s, by(id)).await }).await;
        let taken_back = match &answer {
            Some(Ok(d)) => {
                assert_eq!(d.subject, i.subject);
                true
            }
            Some(Err(e)) => {
                assert!(
                    matches!(e.kind, ErrorKind::Conflict | ErrorKind::NotFound),
                    "{e}"
                );
                let w = &self.written[&i.subject];
                // Of an attempt before the last one nobody knows whether it has arrived.
                let was_in_doubt = w.again > 0;
                let nobody_has_it =
                    i.state == OutboxState::Failed && !w.is_divided() && !was_in_doubt;
                assert!(!nobody_has_it, "{i:?} {e}");
                false
            }
            // Whether it is a draft again tells.
            None => self.is_draft(&i.subject).await,
        };
        self.log.push(format!("   taken back: {taken_back}"));
        self.written.get_mut(&i.subject).unwrap().taken_back |= taken_back;
    }

    async fn insist(&mut self) {
        let Some(i) = self.some_item().await else {
            return;
        };
        let is_for_the_user = matches!(i.state, OutboxState::Uncertain | OutboxState::Sent);
        if is_for_the_user && self.dice.one_in(3) {
            return self.settle(i).await;
        }
        self.log
            .push(format!("   send {} now ({:?})", i.subject, i.state));
        let s = self.b().session.clone();
        let id = i.id;
        let answer = self.try_to(async move { send_now(&s, by(id)).await }).await;
        self.log.push(format!("   {answer:?}"));
        if !matches!(answer, Some(Err(_))) {
            let w = self.written.get_mut(&i.subject).unwrap();
            w.again += usize::from(i.state == OutboxState::Uncertain);
            w.rest |= i.state == OutboxState::Sent;
        }
    }

    async fn settle(&mut self, i: OutboxItem) {
        self.log
            .push(format!("   settle {} ({:?})", i.subject, i.state));
        let s = self.b().session.clone();
        let id = i.id;
        let answer = self.try_to(async move { settle(&s, by(id)).await }).await;
        self.log.push(format!("   {answer:?}"));
        if !matches!(answer, Some(Err(_))) {
            self.written.get_mut(&i.subject).unwrap().settled = true;
        }
    }

    async fn trouble(&mut self) {
        use ErrorKind::*;
        let kinds = [
            Network,
            Network,
            Timeout,
            RateLimited,
            Protocol,
            Internal,
            Auth,
            Certificate,
            Permission,
            Quota,
        ];
        let kind = *self.dice.pick(&kinds).unwrap();
        let (call, fault) = match self.dice.below(8) {
            0 => (Call::Ready, Fault::Before(kind)),
            1 => (Call::Submit, Fault::Before(Uncertain)),
            2 | 3 => {
                self.lost += 1;
                (Call::Submit, Fault::After(Uncertain))
            }
            4 => {
                let gate = Arc::new(Notify::new());
                let wait = Duration::from_millis(self.dice.below(60) as u64);
                tokio::spawn({
                    let gate = gate.clone();
                    async move {
                        tokio::time::sleep(wait).await;
                        gate.notify_one();
                    }
                });
                (Call::Submit, Fault::Hold(gate))
            }
            _ => (Call::Submit, Fault::Before(kind)),
        };
        self.log.push(format!("   {call:?} will meet {fault:?}"));
        self.server.fault(call, fault);
    }

    async fn step(&mut self, step: usize) {
        match self.dice.below(28) {
            0..=8 => self.write(step).await,
            9..=11 => self.take_back().await,
            12 | 13 => self.insist().await,
            14..=17 => self.trouble().await,
            18 => {
                self.log.push("   offline".into());
                self.server.offline(true);
            }
            19 | 20 => {
                self.log.push("   online".into());
                self.server.offline(false);
            }
            21 | 22 => {
                let seconds = [7, 15, 700, 9000, 30_000, -50, -9000][self.dice.below(7)];
                self.log.push(format!("   {seconds} seconds pass"));
                pass(self.b(), seconds);
            }
            23 => {
                let s = self.b().session.clone();
                let id = self.b().id;
                self.try_to(async move {
                    let row = s.store.account(id).await.unwrap();
                    s.start_account(row).await.unwrap();
                    s.send(AppEvent::AccountsChanged);
                })
                .await;
            }
            24 => {
                let on = self.dice.one_in(2);
                self.log.push(format!("   switched on: {on}"));
                accounts::switch(self.b(), on).await;
            }
            25 => {
                let wait = Duration::from_secs(300);
                self.log.push("   Bob is put off".into());
                self.server.put_off(BOB, wait);
            }
            26 => {
                self.log.push("   restart".into());
                self.restart().await;
            }
            _ => {
                let s = self.b().session.clone();
                let left = self
                    .try_to(async move { finish(&s, Duration::from_millis(100)).await })
                    .await;
                let left = left.map(|l| {
                    l.unwrap()
                        .into_iter()
                        .map(|i| (i.subject, i.state))
                        .collect::<Vec<_>>()
                });
                self.log.push(format!("   quit with {left:?}"));
                self.restart().await;
            }
        }
        if self.dice.one_in(3) {
            tokio::time::sleep(Duration::from_millis(self.dice.below(25) as u64)).await;
        }
    }

    /// Until there is nothing left that would happen by itself.
    async fn end(&mut self) -> Vec<OutboxItem> {
        self.server.heal();
        // Accept certificates, sign in again.
        let b = self.b();
        accounts::switch(b, true).await;
        let quiet = Cell::new(0);
        b.until("everything has been tried", || async {
            // Everything is due now: what is planned, and what waits for a moment of its own or for the server.
            pass(b, 2 * HOUR);
            lock(&b.session.outbox.roads).insist(b.id);
            // Returns when nothing is due any more. The list does not tell that: if one copy of a message is in
            // doubt, it does not show that another still waits.
            finish(&b.session, Duration::from_secs(5)).await.unwrap();
            let all = list(&b.session).await.unwrap();
            use OutboxState::*;
            let is_quiet = all
                .iter()
                .all(|i| matches!(i.state, Failed | Uncertain | Sent));
            // Twice, because an answer from before the server was well again may have come in between.
            quiet.set(if is_quiet { quiet.get() + 1 } else { 0 });
            quiet.get() > 1
        })
        .await;
        b.until("all copies are filed", || async {
            b.session.store.unfiled().await.unwrap().is_empty()
        })
        .await;
        b.until("nobody looks for a message in doubt any more", || async {
            let all = list(&b.session).await.unwrap();
            let searches = &b.session.outbox.searches;
            !all.iter().any(|i| searches.are_on(i.id))
        })
        .await;
        list(&b.session).await.unwrap()
    }

    /// Everything the user was told, as soon as they know of all these.
    async fn told(&mut self, left: &[OutboxItem]) -> Vec<String> {
        let mut told: Vec<String> = Vec::new();
        for _ in 0..50 {
            for ears in &mut self.ears {
                told.extend(ears.all().await.into_iter().map(|(_, body)| body));
            }
            let knows = |i: &OutboxItem| told.iter().any(|body| body.contains(&i.subject));
            if left.iter().all(knows) {
                break;
            }
        }
        told
    }

    async fn check(&mut self) {
        let left = self.end().await;
        let told = self.told(&left).await;
        let mut got: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
        for (who, subject) in received(&self.server) {
            *got.entry(subject).or_default().entry(who).or_default() += 1;
        }
        let (mut in_sent, mut unsaid) = (BTreeMap::new(), 0);
        for (subject, w) in &self.written {
            let nobody = BTreeMap::new();
            let got = got.get(subject).unwrap_or(&nobody);
            let item = left.iter().find(|i| i.subject == *subject);
            let state = item.map(|i| i.state);
            let is_draft = self.is_draft(subject).await;
            let knows = told.iter().any(|body| body.contains(subject.as_str()));
            let what = format!(
                "{subject} to {:?}: answer {:?}, taken back {}, sent again {}, settled {}; got {got:?}, {state:?}, draft {is_draft}, told {knows}",
                w.to, w.answer, w.taken_back, w.again, w.settled
            );
            assert!(got.values().all(|n| *n <= 1 + w.again), "twice: {what}");
            if w.taken_back || w.answer == Some(false) {
                assert!(got.is_empty() && item.is_none(), "it was not sent: {what}");
                assert!(is_draft || w.answer == Some(false), "it is lost: {what}");
                continue;
            }
            if w.answer.is_none() && item.is_none() && got.is_empty() && !w.settled {
                // The program has ended before the message was safe, and nobody was told that it was.
                continue;
            }
            let mut others = w.to.iter().filter(|who| **who != CAT);
            let others = others.all(|who| got.contains_key(*who));
            match state {
                None if w.settled => assert!(!is_draft, "{what}"),
                None => {
                    assert!(
                        others && !got.is_empty() && !is_draft,
                        "without a word: {what}"
                    );
                    unsaid += usize::from(w.to.contains(&CAT));
                }
                Some(OutboxState::Failed) => {
                    assert!(knows, "{what}");
                    // Nobody has it, unless the first attempt was in doubt, or the program has ended before
                    // it was written down that somebody has it.
                    let is_known = w.again == 0 && !(w.is_divided() && self.lost > 0);
                    assert!(got.is_empty() || !is_known, "{what}");
                }
                Some(OutboxState::Uncertain) => assert!(knows, "{what}"),
                Some(OutboxState::Sent) => {
                    // Who has a message in doubt is what the user says. Who was refused is said.
                    let refused =
                        |who: &str| item.is_some_and(|i| i.rejected.iter().any(|r| r.email == who));
                    let mut missing = w.to.iter().filter(|who| !got.contains_key(**who));
                    let others = others || w.settled || missing.all(|who| refused(who));
                    assert!(knows && others && !got.contains_key(CAT), "{what}");
                }
                other => panic!("{other:?}: {what}"),
            }
            // Those who were refused were asked again after the others had it.
            if w.rest || !matches!(state, Some(OutboxState::Failed | OutboxState::Uncertain)) {
                // A server that keeps copies does so whenever the user sends it.
                let most = if self.files { 1 + w.again } else { 1 };
                in_sent.insert(subject.clone(), most);
            }
        }

        // Who was refused is said in the answer. If that is lost, the copy in Sent only tells that the
        // message was accepted.
        assert!(
            unsaid == 0 || self.files && unsaid <= self.lost,
            "nobody has heard of {unsaid}"
        );

        // What is in doubt can be in Sent only if the server has put it there, and then it is no doubt.
        let b = self.bench.as_mut().unwrap();
        settled(b).await;
        let there = b.server.messages("Sent");
        assert!(there.iter().all(|m| m.flags.contains(Flags::SEEN)));
        for m in &there {
            let left = in_sent.get(&m.subject).copied().unwrap_or(0);
            assert!(left > 0, "{} should not be in Sent", m.subject);
            in_sent.insert(m.subject.clone(), left - 1);
        }
        for (subject, left) in in_sent {
            let copies = there.iter().filter(|m| m.subject == subject).count();
            assert!(copies > 0, "{subject} is missing in Sent, {left} left");
        }
    }
}

async fn wild(style: Style, seed: u64, steps: usize) {
    let mut w = World::new(style, seed).await;
    for step in 0..steps {
        w.step(step).await;
    }
    w.check().await;
}

#[test]
fn whatever_happens_the_user_knows_what_was_sent() {
    let number = |name| std::env::var(name).ok().and_then(|s| s.parse().ok());
    let (seeds, from) = (number("SEEDS").unwrap_or(10), number("SEED").unwrap_or(0));
    run(async {
        for seed in from..from + seeds {
            wild(BOTH[seed as usize % 2], seed, 70).await;
        }
    });
}
