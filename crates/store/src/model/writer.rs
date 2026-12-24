//! Random histories of somebody who writes letters, in several windows and with changes of mind. The
//! sender does not always learn what became of them, another device works in the same mailboxes, and
//! the program is killed now and then.
//!
//! The model knows what the user has written, who really got what, and what the user was told.

use super::desk::{Desk, person};
use super::server::{Dice, Kind, Letter as Mail, Style};
use crate::testing::block_on;
use crate::{AccountSettings, NextSending, OutgoingCopy, Sending, Store};
use pr_types::api::{Action, Draft, DraftKind, Message, OutboxItem, OutboxState, SendRes};
use pr_types::{
    ActionId, DraftId, Envelope, Error, ErrorKind, Flags, MailboxKind, MailboxRole, MessageId,
    OutboxId, RejectedRecipient, SubmitReceipt, ThreadId, Timestamp,
};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const STEPS: usize = 40;
const ROUNDS: usize = 2;

/// A draft whose id the user does not know, because another version has taken it.
const UNKNOWN: DraftId = DraftId(0);

/// A draft as the user has left it.
#[derive(Clone)]
struct Paper {
    draft: Draft,
    files: Vec<(String, Vec<u8>)>,
    /// It must not be on the server.
    withdrawn: bool,
}

/// One copy of a message.
struct Slip {
    content: Vec<u8>,
    state: OutboxState,
    due: Timestamp,
    /// Who does not have it, as far as the user was told.
    rest: Vec<String>,
    rejected: bool,
    accepted: bool,
    /// Nobody knows what became of an attempt.
    doubt: bool,
    /// The user wants it to be sent all the same.
    asked: bool,
}

/// A message on its way.
struct Letter {
    paper: Paper,
    message_id: String,
    keep: bool,
    /// The user had to do something about it at some time.
    trouble: bool,
    /// The user chose the time.
    scheduled: bool,
    slips: Vec<Slip>,
    /// The question it answers, if that was archived with it.
    archived: Option<String>,
}

/// A message to the user.
struct Question {
    id: MessageId,
    answered: bool,
    in_inbox: bool,
}

struct Writer {
    d: Desk,
    /// The server puts everything that is sent through it into Sent.
    saves: bool,
    n: usize,
    papers: BTreeMap<DraftId, Paper>,
    /// What is shown in the windows. Another one may have saved since.
    windows: Vec<Draft>,
    discarded: Vec<(ActionId, Paper)>,
    letters: BTreeMap<OutboxId, Letter>,
    /// Nobody has to deal with these any more.
    sent: Vec<Letter>,
    on_the_way: Vec<Sending>,
    questions: BTreeMap<String, Question>,
    /// How often somebody got a message, by Message-ID and address.
    delivered: BTreeMap<(String, String), u32>,
    /// How often that may have happened.
    allowed: BTreeMap<(String, String), u32>,
    /// Subjects of what was thrown away, or changed by another device.
    strays: BTreeSet<String>,
    /// Messages on the server that another device has written, or has sent or filed. Nobody but that device deletes
    /// them.
    theirs: BTreeSet<u32>,
    /// What the program has written by itself, and the answer it got.
    own: Vec<(String, SendRes)>,
    log: Arc<Mutex<Vec<String>>>,
}

fn text(d: &Draft) -> Draft {
    Draft {
        thread_id: None,
        attachments: Vec::new(),
        on_server: false,
        updated_at: 0,
        ..d.clone()
    }
}

fn state(l: &Letter) -> OutboxState {
    use OutboxState::*;
    let any = |s| l.slips.iter().any(|x| x.state == s);
    match [Sending, Uncertain, Failed, Waiting, Scheduled, Sent]
        .into_iter()
        .find(|s| any(*s))
    {
        // Some have it already.
        Some(Scheduled) if any(Sent) => Sending,
        s => s.unwrap(),
    }
}

fn is_trouble(s: OutboxState) -> bool {
    matches!(s, OutboxState::Failed | OutboxState::Uncertain)
}

fn is_over(l: &Letter) -> bool {
    state(l) == OutboxState::Sent && !l.slips.iter().any(|s| s.rejected)
}

fn error(kind: ErrorKind) -> Error {
    Error::new(kind, "for the test")
}

async fn live_drafts(store: &Store) -> BTreeSet<DraftId> {
    let ids = |c: &rusqlite::Connection| -> crate::fault::Res<BTreeSet<DraftId>> {
        let mut s = c.prepare_cached("SELECT id FROM draft WHERE phase = 0")?;
        Ok(s.query_map([], |r| Ok(DraftId(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    store.read(crate::db::Lane::Normal, ids).await.unwrap()
}

impl Writer {
    async fn new(seed: u64, log: Arc<Mutex<Vec<String>>>) -> Self {
        let mut dice = Dice::new(seed);
        let style = Style::roll(&mut dice);
        let saves = dice.often(50);
        let d = Desk::with(style, seed).await;
        let mut caps = style.caps();
        caps.auto_saves_sent = saves;
        let new = AccountSettings {
            caps: Some(caps),
            ..AccountSettings::default()
        };
        d.store.update_account(d.account, new).await.unwrap();
        let w = Self {
            d,
            saves,
            n: 0,
            papers: BTreeMap::new(),
            windows: Vec::new(),
            discarded: Vec::new(),
            letters: BTreeMap::new(),
            sent: Vec::new(),
            on_the_way: Vec::new(),
            questions: BTreeMap::new(),
            delivered: BTreeMap::new(),
            allowed: BTreeMap::new(),
            strays: BTreeSet::new(),
            theirs: BTreeSet::new(),
            own: Vec::new(),
            log,
        };
        w.say(format!("{style:?}, saves {saves}"));
        w
    }

    fn say(&self, s: String) {
        self.log.lock().unwrap().push(s);
    }

    fn often(&mut self, percent: usize) -> bool {
        self.d.dice.often(percent)
    }

    fn name(&mut self, kind: &str) -> String {
        self.n += 1;
        format!("{kind}{}", self.n)
    }

    fn any_paper(&mut self) -> Option<DraftId> {
        let ids: Vec<DraftId> = self.papers.keys().copied().collect();
        self.d.dice.pick(&ids)
    }

    // ── What the user does ──

    async fn write(&mut self) {
        if self.papers.len() > 4 {
            return;
        }
        let name = self.name("V");
        let mut d = self.d.letter(&name).await;
        let mut people: Vec<_> = (1..=4).map(person).collect();
        self.d.dice.shuffle(&mut people);
        people.truncate(1 + self.d.dice.below(4));
        d.to = people.split_off(people.len() - 1);
        d.bcc = people.split_off(self.d.dice.below(people.len() + 1));
        d.cc = people;
        let all: Vec<String> = self.questions.keys().cloned().collect();
        let question = self.d.dice.pick(&all).filter(|_| self.often(60));
        if let Some(q) = &question {
            (d.related, d.kind) = (Some(self.questions[q].id), DraftKind::Reply);
        }
        let mut files = Vec::new();
        if self.often(20) {
            files.push(self.new_file(d.id).await);
        }
        let draft = self.d.save(d).await;
        self.say(format!(
            "writes {name}, draft {}, about {question:?}",
            draft.id
        ));
        self.windows.push(draft.clone());
        let withdrawn = false;
        self.papers.insert(
            draft.id,
            Paper {
                draft,
                files,
                withdrawn,
            },
        );
    }

    async fn new_file(&mut self, id: DraftId) -> (String, Vec<u8>) {
        let content = self.name("content ").into_bytes();
        let file = self.d.attach(id, "a.txt", &content).await;
        (file, content)
    }

    fn open(&mut self) {
        if let Some(id) = self.any_paper() {
            self.windows.push(self.papers[&id].draft.clone());
        }
        if self.windows.len() > 3 {
            let n = self.d.dice.below(self.windows.len());
            self.windows.remove(n);
        }
    }

    async fn save(&mut self) {
        if self.windows.is_empty() {
            return;
        }
        let n = self.d.dice.below(self.windows.len());
        let old = self.windows.remove(n);
        let (id, force) = (old.id, self.often(20));
        let is_current = |p: &Paper| p.draft.rev == old.rev;
        let current = self.papers.get(&id).is_some_and(is_current);
        // Every version has a subject of its own, so that it can be found.
        let same = self.often(10) && (current || !force);
        let subject = self.name("V");
        let new = match same {
            true => old.clone(),
            false => Draft {
                html: format!("<p>About {subject}</p>"),
                subject,
                ..old.clone()
            },
        };
        self.say(format!(
            "saves {} as {} of draft {id}, force {force}, current {current}",
            old.subject, new.subject
        ));
        let result = self.d.store.save_draft(new.clone(), force).await;
        let saved = match result {
            Ok((saved, _)) => saved,
            Err(e) => {
                assert_eq!(e.kind, ErrorKind::Conflict);
                assert!(!current && !force, "nobody else has saved it");
                return;
            }
        };
        assert!(current || force, "somebody else's version was overwritten");
        assert_eq!(saved.draft_id, id);
        let (mut files, mut withdrawn) = (Vec::new(), false);
        if current {
            let p = self.papers.remove(&id).unwrap();
            assert!(saved.rev > old.rev || same);
            // It is uploaded again when there is something new.
            withdrawn = p.withdrawn && saved.rev == old.rev;
            files = p.files;
        } else {
            assert!(saved.rev > old.rev);
            // The other version goes on under an id of its own, with the same files.
            if let Some(mut p) = self.papers.remove(&id) {
                assert!(saved.rev > p.draft.rev);
                files = p.files.clone();
                let mut ids = live_drafts(&self.d.store).await;
                ids.retain(|i| *i != id && !self.papers.contains_key(i));
                assert_eq!(ids.len(), 1, "the other version is a draft as well");
                p.draft.id = ids.pop_first().unwrap();
                self.say(format!("{} is draft {} now", p.draft.subject, p.draft.id));
                self.papers.insert(p.draft.id, p);
            }
            let away = self.discarded.iter_mut().map(|(_, p)| p);
            let sent = self.letters.values_mut().map(|l| &mut l.paper);
            for p in away.chain(sent).filter(|p| p.draft.id == id) {
                files = p.files.clone();
                p.draft.id = UNKNOWN;
            }
        }
        let draft = self.d.store.draft(id).await.unwrap();
        assert_eq!((draft.rev, &draft.subject), (saved.rev, &new.subject));
        if self.often(70) {
            self.windows.push(draft.clone());
        }
        self.papers.insert(
            id,
            Paper {
                draft,
                files,
                withdrawn,
            },
        );
    }

    async fn change_files(&mut self) {
        let Some(id) = self.any_paper() else { return };
        if self.often(60) {
            let f = self.new_file(id).await;
            let p = self.papers.get_mut(&id).unwrap();
            p.files.push(f);
            p.withdrawn = false;
        } else {
            let p = self.papers.get_mut(&id).unwrap();
            if p.files.is_empty() {
                return;
            }
            let (file, _) = p.files.remove(self.d.dice.below(p.files.len()));
            p.withdrawn = false;
            self.d.store.detach(id, &file).await.unwrap();
        }
        self.say(format!("changes the files of draft {id}"));
    }

    async fn discard(&mut self) {
        let Some(id) = self.any_paper() else { return };
        self.say(format!("discards draft {id}"));
        let (done, _) = self.d.store.discard_draft(id).await.unwrap();
        assert_eq!(done.count, 1);
        let p = self.papers.remove(&id).unwrap();
        self.discarded.push((done.undo.unwrap(), p));
    }

    /// A whole conversation, with whatever is in it. What is in the outbox is sent all the same.
    async fn throw_away(&mut self) {
        let places = [MailboxRole::Inbox, MailboxRole::Drafts, MailboxRole::Sent];
        let place = self.d.dice.pick(&places).unwrap();
        let all = self.d.list(place).await;
        let Some(row) = self.d.dice.pick(&all) else {
            return;
        };
        let t = self.d.thread(row.id).await;
        let messages = t.messages.iter().filter(|m| m.outbox.is_none());
        let mut names: Vec<String> = messages.map(|m| m.subject.clone()).collect();
        names.extend(t.drafts.iter().map(|d| d.subject.clone()));
        self.say(format!("throws away {names:?}"));
        self.d.act(row.id, Action::Trash).await;
        for name in names {
            self.questions.remove(&name);
            self.strays.insert(name);
        }
    }

    async fn undo(&mut self) {
        if self.discarded.is_empty() {
            return;
        }
        let n = self.d.dice.below(self.discarded.len());
        let (action, p) = self.discarded.remove(n);
        self.say(format!("wants {} back", p.draft.subject));
        self.d.store.undo(action).await.unwrap();
        let mut ids = live_drafts(&self.d.store).await;
        ids.retain(|i| !self.papers.contains_key(i));
        assert_eq!(ids.len(), 1, "it is back");
        self.is_back(p, ids.pop_first().unwrap()).await;
    }

    async fn is_back(&mut self, mut p: Paper, id: DraftId) {
        assert!(p.draft.id == UNKNOWN || p.draft.id == id);
        p.draft.id = id;
        p.withdrawn = false;
        let d = self.d.store.draft(id).await.unwrap();
        assert_eq!(text(&d), text(&p.draft));
        for (file, content) in &p.files {
            assert_eq!(&self.d.attached(id, file).await, content);
        }
        assert!(self.papers.insert(id, p).is_none());
    }

    /// The draft is going to be encrypted.
    async fn withdraw(&mut self) {
        let Some(id) = self.any_paper() else { return };
        self.say(format!("withdraws draft {id}"));
        self.d.store.withdraw_draft(id).await.unwrap();
        self.papers.get_mut(&id).unwrap().withdrawn = true;
    }

    async fn send(&mut self) {
        let Some(id) = self.any_paper() else { return };
        let mut m = self.d.outgoing(id).await;
        let p = self.papers.get_mut(&id).unwrap();
        if self.d.dice.often(10) {
            // While the message was being made.
            let content = b"late".to_vec();
            let file = self.d.attach(id, "late.txt", &content).await;
            p.files.push((file, content));
            p.withdrawn = false;
            let e = self.d.store.enqueue(m).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Conflict);
            return self.say(format!("cannot send draft {id}, which has another file"));
        }
        let mut contents = vec![p.draft.html.clone().into_bytes()];
        while m.copies.last().unwrap().envelope.rcpt_to.len() > 1 && self.often(40) {
            let first = &mut m.copies.last_mut().unwrap().envelope;
            let rcpt_to = first.rcpt_to.split_off(1);
            let envelope = Envelope {
                rcpt_to,
                ..first.clone()
            };
            let content = format!("copy {}", contents.len()).into_bytes();
            let file = self.d.file(&content).await;
            m.copies.push(OutgoingCopy { envelope, file });
            contents.push(content);
        }
        if self.often(30) {
            m.sent_copy = Some(self.d.file(b"for Sent").await);
        }
        m.keep = self.often(80);
        m.scheduled = self.often(20);
        m.archive = self.often(40);
        let delay = if m.scheduled { 5000 } else { 10 };
        m.send_at = self.d.store.now() + self.d.dice.below(delay) as i64;

        let message_id = m.headers.message_id.clone().unwrap();
        let slips: Vec<Slip> = m
            .copies
            .iter()
            .zip(contents)
            .map(|(c, content)| Slip {
                content,
                state: OutboxState::Scheduled,
                due: m.send_at,
                rest: c.envelope.rcpt_to.clone(),
                rejected: false,
                accepted: false,
                doubt: false,
                asked: false,
            })
            .collect();
        for who in slips.iter().flat_map(|s| &s.rest) {
            self.allowed.insert((message_id.clone(), who.clone()), 1);
        }
        let (keep, scheduled, archive) = (m.keep, m.scheduled, m.archive);
        let res = self.d.store.enqueue(m).await.unwrap().0;
        if !keep {
            self.own.push((message_id.clone(), res.clone()));
        }
        let paper = self.papers.remove(&id).unwrap();
        self.say(format!(
            "sends draft {id}, {}, as {}, in {} copies, scheduled {scheduled}, archive {archive}, keep {keep}",
            paper.draft.subject,
            res.outbox_id,
            slips.len()
        ));
        let mut archived = None;
        for (name, q) in &mut self.questions {
            if archive && q.in_inbox && paper.draft.related == Some(q.id) {
                q.in_inbox = false;
                archived = Some(name.clone());
            }
        }
        self.letters.insert(
            res.outbox_id,
            Letter {
                paper,
                message_id,
                keep,
                trouble: false,
                scheduled,
                slips,
                archived,
            },
        );
    }

    /// The program does not know that it has written this letter already, and writes it again.
    async fn repeat(&mut self) {
        let Some((message_id, before)) = self.d.dice.pick(&self.own) else {
            return;
        };
        self.say(format!("writes {} again", before.outbox_id));
        let again = self.d.own_letter(&message_id).await;
        let (answer, changes) = self.d.store.enqueue(again).await.unwrap();
        assert_eq!(
            (answer.outbox_id, answer.undo_until),
            (before.outbox_id, before.undo_until)
        );
        assert!(changes.is_empty(), "{changes:?}");
    }

    async fn take_back(&mut self, id: OutboxId) {
        let l = &self.letters[&id];
        let too_late = |s: &Slip| s.accepted || s.doubt || s.state == OutboxState::Sending;
        let too_late = l.slips.iter().any(too_late);
        self.say(format!("takes {id} back, too late {too_late}"));
        match self.d.store.cancel_sending(id).await {
            Err(e) => {
                assert_eq!(e.kind, ErrorKind::Conflict);
                assert!(too_late, "nobody has got it");
            }
            Ok((draft, _)) => {
                assert!(!too_late, "somebody may have got it");
                let l = self.letters.remove(&id).unwrap();
                let got = |(m, _): &&(String, String)| *m == l.message_id;
                assert_eq!(self.delivered.keys().filter(got).count(), 0);
                if let Some(q) = l.archived.as_ref().and_then(|q| self.questions.get_mut(q)) {
                    q.in_inbox = true;
                }
                self.is_back(l.paper, draft.id).await;
            }
        }
    }

    async fn send_now(&mut self, id: OutboxId) {
        self.say(format!("wants {id} to be sent now"));
        let now = self.d.store.now();
        self.d.store.send_now(id, now).await.unwrap();
        let l = self.letters.get_mut(&id).unwrap();
        l.scheduled = false;
        for s in &mut l.slips {
            s.state = match s.state {
                OutboxState::Sending => continue,
                OutboxState::Sent if s.rest.is_empty() => continue,
                OutboxState::Scheduled => OutboxState::Scheduled,
                _ => OutboxState::Waiting,
            };
            (s.due, s.rejected, s.asked) = (now, false, true);
        }
    }

    async fn settle(&mut self, id: OutboxId) {
        self.say(format!("has dealt with {id}"));
        self.d.store.settle_sending(id).await.unwrap();
        let l = self.letters.get_mut(&id).unwrap();
        for s in &mut l.slips {
            if s.doubt && s.state != OutboxState::Sending {
                (s.state, s.accepted, s.doubt) = (OutboxState::Sent, true, false);
            }
        }
        if l.slips.iter().any(|s| s.accepted) {
            l.slips
                .retain(|s| s.accepted || s.state != OutboxState::Failed);
        }
        for s in &mut l.slips {
            if s.state == OutboxState::Failed && s.accepted {
                s.state = OutboxState::Sent;
            }
            if s.state == OutboxState::Sent {
                s.rejected = false;
                s.rest.clear();
            }
        }
    }

    async fn decide(&mut self) {
        let ids: Vec<OutboxId> = self.letters.keys().copied().collect();
        let Some(id) = self.d.dice.pick(&ids) else {
            return;
        };
        match self.d.dice.below(4) {
            0 | 1 => self.take_back(id).await,
            2 => self.send_now(id).await,
            _ => self.settle(id).await,
        }
    }

    // ── What the engine does ──

    async fn hand_out(&mut self) {
        let now = self.d.store.now();
        let waits = |s: &&Slip| matches!(s.state, OutboxState::Scheduled | OutboxState::Waiting);
        let slips = self.letters.values().flat_map(|l| &l.slips);
        let due = slips.filter(waits).map(|s| s.due).min();
        let next = self.d.store.next_sending(now, Vec::new()).await.unwrap();
        let s = match next {
            NextSending::Nothing => return assert_eq!(due, None),
            NextSending::At(t) => return assert_eq!(due.filter(|d| *d > now), Some(t)),
            NextSending::Now(s) => *s,
        };
        assert!(due.is_some_and(|d| d <= now));
        let l = self.letters.get_mut(&s.outbox_id);
        let l = l.expect("this one was taken back, or everybody has it");
        l.scheduled = false;
        let slip = l.slips.iter_mut().find(|x| x.rest == s.envelope.rcpt_to);
        let slip = slip.expect("somebody else is to get it");
        assert!(waits(&&*slip) && Some(slip.due) == due);
        assert!(
            !slip.doubt || slip.asked,
            "nobody wants it to be sent again"
        );
        assert_eq!(s.message.read_all(1000).await.unwrap(), slip.content);
        if slip.doubt {
            for who in &slip.rest {
                let who = (l.message_id.clone(), who.clone());
                *self.allowed.get_mut(&who).unwrap() += 1;
            }
        }
        (slip.state, slip.asked) = (OutboxState::Sending, false);
        self.say(format!("sends copy {} of {}", s.copy, s.outbox_id));
        self.on_the_way.push(s);
    }

    /// `fine`: the server is there and takes it.
    async fn hear(&mut self, fine: bool) {
        if self.on_the_way.is_empty() {
            return;
        }
        let n = self.d.dice.below(self.on_the_way.len());
        let s = self.on_the_way.remove(n);
        let (arrives, heard) = (fine || self.often(65), fine || self.often(75));
        let l = self.letters.get_mut(&s.outbox_id).unwrap();
        let slip = l.slips.iter_mut().find(|x| x.rest == s.envelope.rcpt_to);
        let slip = slip.unwrap();
        let mut gets = slip.rest.clone();
        let mut rejected = Vec::new();
        if gets.len() > 1 && !fine && self.d.dice.often(30) {
            rejected.push(gets.remove(self.d.dice.below(gets.len())));
        }
        if arrives {
            for who in gets {
                let who = (l.message_id.clone(), who);
                let times = self.delivered.entry(who.clone()).or_default();
                *times += 1;
                assert!(
                    *times <= self.allowed[&who],
                    "somebody got it once too often"
                );
            }
            if self.saves {
                self.d.save_copy(&l.message_id, MailboxRole::Sent);
            }
        }
        let (id, store) = (s.outbox_id, &self.d.store);
        if !heard {
            store
                .sending_uncertain(&s, &error(ErrorKind::Uncertain))
                .await
                .unwrap();
            (slip.state, slip.doubt) = (OutboxState::Uncertain, true);
        } else if arrives {
            let receipt = SubmitReceipt {
                rejected: rejected
                    .iter()
                    .map(|email| RejectedRecipient {
                        email: email.clone(),
                        code: None,
                        message: "no".into(),
                    })
                    .collect(),
                saved_to_sent: self.saves && self.d.dice.often(50),
                server_id: None,
            };
            store.sent(&s, receipt).await.unwrap();
            (slip.state, slip.accepted, slip.doubt) = (OutboxState::Sent, true, false);
            slip.rejected = !rejected.is_empty();
            slip.rest = rejected;
        } else {
            let retry = self.d.dice.often(50);
            let at = store.now() + self.d.dice.below(100) as i64;
            store
                .sending_failed(&s, &error(ErrorKind::Network), retry.then_some(at))
                .await
                .unwrap();
            slip.state = match retry {
                true => OutboxState::Waiting,
                false => OutboxState::Failed,
            };
            slip.due = at;
        }
        let now = slip.state;
        l.trouble |= slip.rejected || is_trouble(now);
        self.say(format!(
            "copy {} of {id}: arrives {arrives}, heard {heard}, {now:?}",
            s.copy
        ));
    }

    async fn upload(&mut self) {
        for u in self.d.store.draft_uploads().await.unwrap() {
            let p = self.papers.get(&u.id).expect("a draft that is there");
            assert_eq!(u.rev, p.draft.rev);
            assert!(!p.withdrawn, "it may not be on the server");
            self.say(format!("uploads {} of draft {}", p.draft.subject, u.id));
            self.d.upload(u.id).await;
        }
    }

    async fn file(&mut self, at_once: bool) {
        for u in self.d.store.unfiled().await.unwrap() {
            if at_once || !u.expected {
                self.say(format!("files {}", u.outbox_id));
                self.d.store.file_in_sent(u.outbox_id).await.unwrap();
            }
        }
    }

    async fn serve(&mut self) {
        let Some(op) = self.d.next().await else {
            return;
        };
        let how = self.d.dice.below(10);
        self.say(format!(
            "operation {:?} on {:?}, {how}",
            op.kind(),
            op.message_ids()
        ));
        match how {
            0 => {
                let e = error(ErrorKind::Network);
                self.d.store.fail(op, &e).await.unwrap();
            }
            1 | 2 => {
                self.d.carry_out_unheard(op).await;
            }
            _ => {
                self.d.carry_out(op).await;
            }
        }
    }

    async fn kill(&mut self) {
        self.say("is killed".into());
        self.d.kill().await;
        for s in std::mem::take(&mut self.on_the_way) {
            let l = self.letters.get_mut(&s.outbox_id).unwrap();
            let slip = l.slips.iter_mut().find(|x| x.rest == s.envelope.rcpt_to);
            let slip = slip.unwrap();
            (slip.state, slip.doubt) = (OutboxState::Uncertain, true);
            l.trouble = true;
        }
    }

    // ── What others do ──

    async fn others(&mut self) {
        if self.often(25) {
            let name = self.name("Q");
            self.d.deliver(&name, MailboxRole::Inbox, Flags::empty());
            self.d.sync().await;
            let id = self.d.message(MailboxRole::Inbox, &name).await;
            let question = Question {
                id,
                answered: false,
                in_inbox: true,
            };
            self.say(format!("{name} arrives, message {id}"));
            self.questions.insert(name, question);
            return;
        }
        if self.often(10) && matches!(self.d.server.style.kind, Kind::Folders | Kind::Google) {
            let folders = self.d.server.choices(MailboxKind::Folder);
            let folder = self.d.dice.pick(&folders).unwrap();
            self.say(format!("folder {folder} is numbered anew"));
            return self.d.server.renumber(folder);
        }
        let role = match self.often(75) {
            true => MailboxRole::Drafts,
            false => MailboxRole::Sent,
        };
        let subject = |d: &Desk, letter: usize| d.server.letters[letter].headers.subject.clone();
        let mut mails: Vec<(u32, String)> = Vec::new();
        for (key, m) in self.d.mails_in(role) {
            mails.push((key, subject(&self.d, m.letter)));
        }
        let Some((key, name)) = self.d.dice.pick(&mails) else {
            return;
        };
        let what = self.d.dice.below(7);
        self.say(format!(
            "another device does {what} with {name} in {role:?}"
        ));
        let server = &mut self.d.server;
        match what {
            0 => server.set_flags(key, Flags::FLAGGED, Flags::empty()),
            1 => {
                let to = server.with_role(MailboxRole::Trash).unwrap();
                match server.style.kind {
                    Kind::Sets => {
                        let from: Vec<usize> = server.mails[&key].labels.iter().copied().collect();
                        server.relabel(key, &[to], &from);
                    }
                    _ => server.move_to(key, to),
                }
                self.strays.insert(name);
                self.theirs.remove(&key);
            }
            2 => {
                server.delete(key);
                self.theirs.remove(&key);
                self.strays.insert(name);
            }
            3 if role == MailboxRole::Drafts => {
                server.delete(key);
                self.strays.insert(name);
                let name = self.name("X");
                let new = self.d.deliver(&name, role, Flags::DRAFT);
                self.theirs.remove(&key);
                self.theirs.insert(new);
            }
            4 | 5 if role == MailboxRole::Drafts => self.rewrite(key, name).await,
            6 if role == MailboxRole::Drafts => {
                // Google stores what it sends anew, and the others move the draft. Some programs only change its labels.
                let key = match server.style.kind {
                    Kind::Google if self.d.dice.often(50) => {
                        let (letter, to) = (
                            server.mails[&key].letter,
                            server.with_role(MailboxRole::Sent).unwrap(),
                        );
                        server.delete(key);
                        self.theirs.remove(&key);
                        server.deliver(letter, to, Flags::SEEN)
                    }
                    _ => {
                        self.d
                            .move_on_server(key, MailboxRole::Drafts, MailboxRole::Sent);
                        let sent = Flags::DRAFT;
                        self.d.server.set_flags(key, Flags::SEEN, sent);
                        key
                    }
                };
                self.strays.insert(name);
                self.theirs.insert(key);
            }
            _ => {}
        }
    }

    /// Another program takes the draft, changes its text, and stores the result under the name it had.
    async fn rewrite(&mut self, key: u32, name: String) {
        // Nearly every program writes a new date. What leaves it as it was can only be told from ours if the server has
        // described ours before.
        let dated = self.often(70);
        if !dated {
            self.d.sync().await;
        }
        let Some(old) = self.d.server.mails.get(&key) else {
            return;
        };
        let mut letter = self.d.server.letters[old.letter].clone();
        // The server may have added something.
        letter.size = old.size;
        let subject = self.name("Y");
        letter.headers.subject.clone_from(&subject);
        let longer = self.often(50);
        letter.size += 7 * u64::from(longer);
        if dated {
            let later = 1 + self.d.dice.below(100) as i64;
            letter.headers.date = letter.headers.date.map(|d| d + later);
        }
        letter.received_at += i64::from(!dated && !longer || self.often(50));
        self.say(format!(
            "it becomes {subject}, dated {dated}, longer {longer}"
        ));
        let server = &mut self.d.server;
        server.letters.push(letter);
        let place = server.with_role(MailboxRole::Drafts).unwrap();
        let new = server.deliver(server.letters.len() - 1, place, Flags::DRAFT);
        server.delete(key);
        self.strays.insert(name);
        self.theirs.remove(&key);
        self.theirs.insert(new);
    }

    /// All messages as they are stored, and what is queued.
    async fn dump(&self) -> String {
        let all = |c: &rusqlite::Connection| -> crate::fault::Res<Vec<String>> {
            let mut s = c.prepare(
                "SELECT format('message %d in %d, %s, traits %d, %s, gone %s, at %s, operations %s', m.id, m.thread_id,
                   m.subject, m.traits, ifnull(m.remote_id, m.box_id || ':' || m.uid), ifnull(m.gone_at, '-'),
                   (SELECT group_concat(mailbox_id || '/' || state) FROM message_mailbox WHERE message_id = m.id),
                   (SELECT group_concat(kind || ' to ' || ifnull(to_box, '-')) FROM op WHERE message_id = m.id))
                 FROM message m ORDER BY id",
            )?;
            Ok(s.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let all = self.d.store.read(crate::db::Lane::Normal, all).await;
        all.unwrap().join("\n")
    }

    // ── What has to be true ──

    /// The message with this subject, unless it was thrown away. It is never seen twice.
    ///
    /// In which conversation it is can change: a server that has conversations of its own decides.
    async fn message(&self, subject: &str) -> Option<Message> {
        let name = subject.to_owned();
        let threads = move |c: &rusqlite::Connection| -> crate::fault::Res<Vec<ThreadId>> {
            let mut s = c.prepare_cached(
                "/* test */ SELECT DISTINCT thread_id FROM message WHERE subject = ?1",
            )?;
            Ok(s.query_map([name], |r| Ok(ThreadId(r.get(0)?)))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let threads = self.d.store.read(crate::db::Lane::Normal, threads).await;
        let bin = self.d.mailbox(MailboxRole::Trash).await;
        let mut found = Vec::new();
        for t in threads.unwrap() {
            if let Ok(t) = self.d.store.thread(t).await {
                let all = t.detail.messages.into_iter();
                found.extend(all.filter(|m| m.subject == subject && !m.mailbox_ids.contains(&bin)));
            }
        }
        // Another device may have sent it as well.
        if found.len() > 1 && !self.strays.contains(subject) {
            panic!("{subject} is seen twice\n{}", self.dump().await);
        }
        found.pop()
    }

    async fn look(&mut self) {
        let store = &self.d.store;
        let ids = live_drafts(store).await;
        assert!(ids.iter().eq(self.papers.keys()), "drafts {ids:?}");
        for (id, p) in &self.papers {
            let d = store.draft(*id).await.unwrap();
            assert_eq!(text(&d), text(&p.draft));
            let files: Vec<&String> = d.attachments.iter().map(|a| &a.id).collect();
            assert!(files.into_iter().eq(p.files.iter().map(|(id, _)| id)));
            if !self.strays.contains(&d.subject) {
                let thread = d.thread_id.expect("a conversation");
                let thread = store.thread(thread).await.unwrap().detail;
                let seen = thread.drafts.iter().filter(|x| x.id == *id).count();
                assert_eq!(seen, 1, "draft {id} in its conversation");
            }
        }

        let items = store.outbox().await.unwrap();
        for (id, l) in &mut self.letters {
            let item: Option<&OutboxItem> = items.iter().find(|i| i.id == *id);
            if let [s] = &mut l.slips[..]
                && item.is_none()
                && s.doubt
                && !s.accepted
                && s.state != OutboxState::Sending
            {
                let copies = self.d.server.mails.values();
                let is_it = |n: usize| {
                    let h: &Mail = &self.d.server.letters[n];
                    h.headers.message_id.as_ref() == Some(&l.message_id)
                };
                let proven = copies.into_iter().any(|m| is_it(m.letter));
                assert!(proven || self.strays.contains(&l.paper.draft.subject));
                (s.state, s.accepted, s.doubt) = (OutboxState::Sent, true, false);
                s.rest.clear();
            }
            let expected = (!is_over(l)).then(|| state(l));
            assert_eq!(item.map(|i| i.state), expected, "{id}");
            if let Some(q) = l.paper.draft.related
                && l.slips.iter().any(|s| s.accepted)
            {
                let q = self.questions.values_mut().find(|x| x.id == q);
                q.into_iter().for_each(|q| q.answered = true);
            }
        }
        let known = |i: &OutboxItem| self.letters.contains_key(&i.id);
        assert!(items.iter().all(known), "{items:?}");
        let over = self.letters.extract_if(.., |_, l| is_over(l));
        self.sent.extend(over.map(|(_, l)| l));

        for l in self.letters.values().chain(&self.sent) {
            let subject = &l.paper.draft.subject;
            let seen = self.message(subject).await;
            // What the program has written by itself is seen only if something is wrong with it. If some
            // copies fare worse than others, what is said about all of them counts.
            if l.keep || !is_over(l) && l.trouble && is_trouble(state(l)) {
                assert!(
                    seen.is_some() || self.strays.contains(subject),
                    "{subject} is missing\n{}",
                    self.dump().await
                );
            } else if !self.saves && (is_over(l) || !l.trouble) {
                // Another device may have sent it as well, and that copy is there.
                let is_ours = !self.strays.contains(subject);
                assert!(seen.is_none() || !is_ours, "{subject} can be seen");
            }
            if let Some(m) = seen.filter(|_| l.keep && !self.strays.contains(subject)) {
                assert_eq!(m.bcc, l.paper.draft.bcc, "{subject}: who got it in secret");
            }
        }
        for (name, q) in &self.questions {
            let m = self.message(name).await.unwrap();
            assert_eq!(m.answered, q.answered, "{name} was answered");
        }
    }

    /// Everything goes well from here on.
    async fn rest(&mut self) {
        self.say("everything comes to rest".into());
        for _ in 0..100 {
            while !self.on_the_way.is_empty() {
                self.hear(true).await;
            }
            self.look().await;
            let Some((id, l)) = self.letters.first_key_value() else {
                break;
            };
            let (id, hopeless) = (*id, state(l) == OutboxState::Failed);
            match self.d.dice.below(3) {
                0 => self.settle(id).await,
                1 if hopeless => self.take_back(id).await,
                _ => self.send_now(id).await,
            }
            self.look().await;
            self.hand_out().await;
        }
        assert!(self.letters.is_empty(), "nothing goes on");
        self.upload().await;
        self.d.settle().await;
        self.file(true).await;
        self.d.settle().await;
        self.look().await;
        self.compare().await;
    }

    async fn compare(&self) {
        let drafts = self.d.on_server(MailboxRole::Drafts);
        let sent = self.d.on_server(MailboxRole::Sent);
        let times = |list: &[String], name: &str| list.iter().filter(|s| *s == name).count();
        for key in &self.theirs {
            assert!(
                self.d.server.mails.contains_key(key),
                "mail {key}, which is not ours, was deleted\n{}",
                self.dump().await
            );
        }
        for p in self.papers.values() {
            let name = &p.draft.subject;
            if !self.strays.contains(name) {
                let expected = if p.withdrawn { 0 } else { 1 };
                assert_eq!(times(&drafts, name), expected, "{name} in Drafts");
                let d = self.d.store.draft(p.draft.id).await.unwrap();
                assert_eq!(d.on_server, !p.withdrawn);
            }
        }
        let current: BTreeSet<&String> = self.papers.values().map(|p| &p.draft.subject).collect();
        for name in drafts.iter().filter(|s| s.starts_with('V')) {
            assert!(
                current.contains(name),
                "{name} is left in Drafts\n{}",
                self.dump().await
            );
        }
        for l in &self.sent {
            let (name, moved) = (&l.paper.draft.subject, MailboxRole::Sent);
            if self.strays.contains(name) {
                continue;
            }
            let n = times(&sent, name);
            match (self.saves, l.keep) {
                (true, _) => assert!(n > 0 || !l.keep, "{name} in Sent"),
                (false, keep) => assert_eq!(n, usize::from(keep), "{name} in Sent"),
            }
            if l.keep {
                let m = self.message(name).await.unwrap();
                assert!(m.outbox.is_none(), "{name} is still in the outbox");
                assert!(m.mailbox_ids.contains(&self.d.mailbox(moved).await));
            }
        }
        let (inbox, place) = (
            self.d.on_server(MailboxRole::Inbox),
            self.d.mailbox(MailboxRole::Inbox).await,
        );
        for (name, q) in &self.questions {
            assert_eq!(times(&inbox, name) == 1, q.in_inbox, "{name} in the inbox");
            let m = self.message(name).await.unwrap();
            assert_eq!(m.mailbox_ids.contains(&place), q.in_inbox);
        }
    }

    /// A month later nothing can be undone or repeated any more, and nothing is left of it.
    async fn end(&mut self) {
        self.d.pass_time(8 * 86_400);
        self.d.check().await;
        self.repeat().await;
        self.d.pass_time(23 * 86_400);
        self.d.check().await;
        let counts = |c: &rusqlite::Connection| -> crate::fault::Res<(u32, u32, u32)> {
            let count = |sql: &str| c.query_row(sql, [], |r| r.get(0));
            Ok((
                count("SELECT count(*) FROM draft")?,
                count("SELECT count(*) FROM file_ref WHERE owner = 2")?,
                count(
                    "SELECT (SELECT count(*) FROM outbox) + (SELECT count(*) FROM outbox_copy)
                         + (SELECT count(*) FROM outbox_known) + (SELECT count(*) FROM file_ref WHERE owner = 3)",
                )?,
            ))
        };
        let left = self.d.store.read(crate::db::Lane::Normal, counts).await;
        let files: usize = self.papers.values().map(|p| p.files.len()).sum();
        assert_eq!(left.unwrap(), (self.papers.len() as u32, files as u32, 0));
    }

    async fn step(&mut self) {
        match self.d.dice.below(100) {
            0..=11 => self.write().await,
            12..=25 => self.save().await,
            26..=28 => self.open(),
            29 => self.repeat().await,
            30..=34 => self.change_files().await,
            35..=38 => self.discard().await,
            39..=41 => self.undo().await,
            42..=43 => self.withdraw().await,
            44..=52 => self.send().await,
            53..=59 => self.decide().await,
            60..=66 => self.hand_out().await,
            67..=73 => self.hear(false).await,
            74..=77 => self.upload().await,
            78..=79 => self.file(false).await,
            80..=86 => self.serve().await,
            87..=88 => drop(self.d.sync().await),
            89..=92 => self.others().await,
            93 => self.throw_away().await,
            94..=96 => {
                let seconds = 1 + self.d.dice.below(20) as i64;
                self.say(format!("{seconds} seconds pass"));
                self.d.pass_time(seconds);
            }
            _ if self.often(10) => {
                self.say("begins anew with the server".into());
                self.d.store.reset_account(self.d.account).await.unwrap();
                self.d.sync().await;
            }
            _ => self.kill().await,
        }
        self.look().await;
        if self.often(5) {
            assert_eq!(self.d.store.verify().await.unwrap(), Vec::<String>::new());
        }
    }
}

async fn history(seed: u64, log: Arc<Mutex<Vec<String>>>) {
    let mut w = Writer::new(seed, log).await;
    for _ in 0..ROUNDS {
        for _ in 0..STEPS {
            w.step().await;
        }
        w.rest().await;
    }
    w.end().await;
}

#[test]
fn nothing_that_was_written_is_lost_and_nothing_is_sent_twice() {
    let seeds = super::seeds(60);
    let next = AtomicU64::new(seeds.start);
    let failures = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if !seeds.contains(&seed) || failures.lock().unwrap().len() > 10 {
                        return;
                    }
                    let log = Arc::new(Mutex::new(Vec::new()));
                    let run = AssertUnwindSafe(|| block_on(history(seed, log.clone())));
                    if let Err(e) = catch_unwind(run) {
                        let text = e.downcast_ref::<String>().cloned();
                        let text = text.or(e.downcast_ref::<&str>().map(|s| s.to_string()));
                        let log = log.lock().unwrap().join("\n");
                        failures
                            .lock()
                            .unwrap()
                            .push((seed, log, text.unwrap_or_default()));
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    failures.sort_by_key(|(_, log, _)| log.len());
    if let Some((seed, log, _)) = failures.first() {
        let all: Vec<String> = failures
            .iter()
            .map(|(s, _, e)| format!("{s}: {e}"))
            .collect();
        panic!(
            "{log}\n\nPR_STORE_SEED={seed} repeats this. All that failed:\n{}",
            all.join("\n")
        );
    }
}
