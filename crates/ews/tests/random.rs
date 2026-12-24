//! Our client, another client of the same user and an unreliable network do what they like. After
//! every step the server has to be what a simple model says, and whenever it is quiet, the store has
//! to be what the server is.
//!
//! `EWS_SEED` repeats one run, `EWS_RUNS` and `EWS_STEPS` make it more or longer ones.

mod support;

use bytes::Bytes;
use pr_ews::EwsProvider;
use pr_ews::mock::{EwsServer, Mailbox, Offer, Quirks, SyncOrder};
use pr_types::*;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;
use support::model::{self, Mail, Mails};
use support::store::Store;
use support::*;

const LABELS: [&str; 4] = ["Blue", "Follow up", "A & B <c>", "Größe, süß"];
const START: Timestamp = 1_790_000_000;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        // SplitMix64: seeds that are close to each other give runs that have nothing in common.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn percent(&mut self, n: usize) -> bool {
        self.below(100) < n
    }
    fn pick<'a, T>(&mut self, all: &'a [T]) -> Option<&'a T> {
        all.get(self.below(all.len()))
    }
    fn some<T: Clone>(&mut self, all: &[T], at_most: usize) -> Vec<T> {
        let n = self.below(at_most) + 1;
        let mut some: Vec<T> = all.to_vec();
        while some.len() > n {
            some.swap_remove(self.below(some.len()));
        }
        some
    }
    fn flags(&mut self) -> Flags {
        let all = [
            Flags::SEEN,
            Flags::FLAGGED,
            Flags::ANSWERED,
            Flags::FORWARDED,
        ];
        all.into_iter().filter(|_| self.percent(30)).collect()
    }
    fn labels(&mut self) -> Vec<&'static str> {
        LABELS.into_iter().filter(|_| self.percent(30)).collect()
    }
}

/// A folder for the model: its name and the one it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Folder {
    name: String,
    parent: Option<String>,
    own: bool,
}

struct Run {
    random: Random,
    server: EwsServer,
    mailbox: Mailbox,
    provider: EwsProvider,
    store: Store,
    scopes: Vec<SyncScope>,
    mails: Mails,
    folders: BTreeMap<String, Folder>,
    chaos: u32,
    count: usize,
    /// How often a folder was said not to have changed.
    unchanged: usize,
    log: Vec<String>,
}

type Outcome = Result<(), String>;

impl Run {
    async fn new(seed: u64) -> Self {
        let mut random = Random(seed);
        let server = EwsServer::start().await;
        server.quirks(|q| disturb(q, &mut random));
        let mailbox = server.user("anna@example.org");
        let provider = mock::user(&server, "anna").provider();
        let listed = provider.list_mailboxes().await.unwrap();
        let folders = listed
            .iter()
            .map(|m| {
                let folder = Folder {
                    name: m.path.last().unwrap().clone(),
                    parent: m.parent.clone(),
                    own: false,
                };
                (m.remote_id.clone(), folder)
            })
            .collect();
        Self {
            chaos: [0, 30, 100, 250][random.below(4)],
            random,
            server,
            mailbox,
            provider,
            store: Store::default(),
            scopes: Vec::new(),
            mails: Mails::new(),
            folders,
            count: 0,
            unchanged: 0,
            log: Vec::new(),
        }
    }

    fn note(&mut self, what: impl Into<String>) {
        self.log.push(what.into());
    }

    fn folder_ids(&self) -> Vec<String> {
        self.folders.keys().cloned().collect()
    }

    fn any_folder(&mut self) -> String {
        let all = self.folder_ids();
        self.random.pick(&all).unwrap().clone()
    }

    fn message(&mut self) -> (String, String) {
        self.count += 1;
        let subject = format!("message {}", self.count);
        let mut raw = simple(&subject);
        if self.random.percent(20) {
            raw.insert_str(0, "Disposition-Notification-To: someone@example.org\r\n");
        }
        if self.random.percent(10) {
            // Mail without a Message-ID exists.
            let start = raw.find("Message-ID:").unwrap();
            let end = start + raw[start..].find("\r\n").unwrap() + 2;
            raw.replace_range(start..end, "");
        }
        (subject, raw)
    }

    /// One thing that the other client does, or the world. It goes past the network, so the model
    /// knows for certain.
    fn other_client(&mut self) {
        let ids: Vec<String> = self.mails.keys().cloned().collect();
        let some = self.random.pick(&ids).cloned();
        match (self.random.below(20), some) {
            (0..=6, _) | (_, None) => {
                let (subject, raw) = self.message();
                let (id, received_at) = if self.random.percent(50) {
                    let id = self.mailbox.deliver(raw);
                    let at = self.mailbox.message(&id).unwrap().received_at;
                    (id, at)
                } else {
                    let folder = self.any_folder();
                    let at = START + self.random.below(100_000) as i64;
                    (self.mailbox.store(&folder, raw, at), at)
                };
                let folder = self.mailbox.message(&id).unwrap().folder;
                self.note(format!("other: new {subject:?}"));
                let mail = Mail {
                    folder,
                    subject,
                    received_at,
                    read: false,
                    flagged: false,
                    draft: false,
                    verb: None,
                    labels: Default::default(),
                };
                self.mails.insert(id, mail);
            }
            (7, _) => {
                let (subject, raw) = self.message();
                let id = self.mailbox.store_draft(raw);
                let item = self.mailbox.message(&id).unwrap();
                self.note(format!("other: draft {subject:?}"));
                let mail = Mail {
                    folder: item.folder,
                    subject,
                    received_at: item.received_at,
                    read: true,
                    flagged: false,
                    draft: true,
                    verb: None,
                    labels: Default::default(),
                };
                self.mails.insert(id, mail);
            }
            (8, _) => {
                let drafts: Vec<String> = self
                    .mails
                    .iter()
                    .filter(|(_, m)| m.draft)
                    .map(|(id, _)| id.clone())
                    .collect();
                if let Some(id) = self.random.pick(&drafts).cloned() {
                    let (subject, raw) = self.message();
                    self.mailbox.rewrite(&id, raw);
                    let mail = self.mails.get_mut(&id).unwrap();
                    let note = format!("other: rewrite {:?} to {subject:?}", mail.subject);
                    mail.subject = subject;
                    self.note(note);
                }
            }
            (9 | 10, Some(id)) => {
                let read = self.random.percent(60);
                self.mailbox.set_read(&id, read);
                self.server.receipts();
                self.change(&id, "read", |mail| mail.read = read);
            }
            (11 | 12, Some(id)) => {
                let flagged = self.random.percent(60);
                self.mailbox.set_flagged(&id, flagged);
                self.change(&id, "flag", |mail| mail.flagged = flagged);
            }
            (13, Some(id)) => {
                let (number, verb) = [
                    (None, None),
                    (Some(102), Some(model::Verb::Answered)),
                    (Some(103), Some(model::Verb::Answered)),
                    (Some(104), Some(model::Verb::Forwarded)),
                ][self.random.below(4)];
                self.mailbox.set_last_verb(&id, number);
                self.change(&id, "verb", |mail| mail.verb = verb);
            }
            (14 | 15, Some(id)) => {
                let labels = self.random.labels();
                self.mailbox.set_categories(&id, &labels);
                self.change(&id, "labels", |mail| {
                    mail.labels = labels.iter().map(|&l| l.to_owned()).collect();
                });
            }
            (16 | 17, Some(id)) => {
                let folder = self.any_folder();
                let mut mail = self.mails.remove(&id).unwrap();
                self.note(format!("other: move {:?}", mail.subject));
                if mail.folder != folder {
                    let new = self.mailbox.move_to(&id, &folder);
                    mail.folder = folder;
                    self.mails.insert(new, mail);
                } else {
                    self.mails.insert(id, mail);
                }
            }
            (_, Some(id)) => {
                self.mailbox.delete(&id);
                self.server.receipts();
                let mail = self.mails.remove(&id).unwrap();
                self.note(format!("other: delete {:?}", mail.subject));
            }
        }
    }

    fn change(&mut self, id: &str, what: &str, change: impl FnOnce(&mut Mail)) {
        let mail = self.mails.get_mut(id).unwrap();
        change(mail);
        let note = format!("other: {what} {:?}: {mail:?}", mail.subject);
        self.note(note);
    }

    fn other_client_with_folders(&mut self) {
        let own: Vec<String> = self
            .folders
            .iter()
            .filter(|(_, folder)| folder.own)
            .map(|(id, _)| id.clone())
            .collect();
        match (self.random.below(6), self.random.pick(&own).cloned()) {
            (0 | 1, _) | (_, None) => {
                self.count += 1;
                let name = format!("folder {}", self.count);
                let parent = self
                    .random
                    .pick(&own)
                    .cloned()
                    .filter(|_| self.random.percent(50));
                let id = self
                    .mailbox
                    .add_folder(parent.as_deref().unwrap_or("msgfolderroot"), &name);
                self.note(format!("other: new {name:?}"));
                self.folders.insert(
                    id,
                    Folder {
                        name,
                        parent,
                        own: true,
                    },
                );
            }
            (2 | 3, Some(id)) => {
                self.count += 1;
                let name = format!("folder {}", self.count);
                self.mailbox.rename_folder(&id, &name);
                self.note(format!("other: rename a folder to {name:?}"));
                self.folders.get_mut(&id).unwrap().name = name;
            }
            (4, Some(id)) => {
                let below = self.below(&id);
                let to: Vec<String> = own
                    .iter()
                    .filter(|o| !below.contains(*o))
                    .cloned()
                    .collect();
                let to = self.random.pick(&to).cloned();
                self.mailbox
                    .move_folder(&id, to.as_deref().unwrap_or("msgfolderroot"));
                self.note("other: move a folder");
                self.folders.get_mut(&id).unwrap().parent = to;
            }
            (_, Some(id)) => {
                self.mailbox.delete_folder(&id);
                self.server.receipts();
                let gone = self.below(&id);
                self.note(format!("other: delete {} folders", gone.len()));
                self.folders.retain(|id, _| !gone.contains(id));
                self.mails.retain(|_, mail| !gone.contains(&mail.folder));
            }
        }
    }

    /// A folder and all folders in it.
    fn below(&self, id: &str) -> HashSet<String> {
        let mut all = HashSet::from([id.to_owned()]);
        loop {
            let more: Vec<String> = self
                .folders
                .iter()
                .filter(|(id, f)| {
                    !all.contains(*id) && f.parent.as_ref().is_some_and(|p| all.contains(p))
                })
                .map(|(id, _)| id.clone())
                .collect();
            if more.is_empty() {
                return all;
            }
            all.extend(more);
        }
    }

    /// Does something as the engine would: again and again until it is known to be done. Also says
    /// whether it took more than one attempt, and what is not there.
    async fn insist<'a>(
        &mut self,
        mut refs: Vec<RemoteRef>,
        op: impl Fn(Vec<RemoteRef>) -> RemoteOp<'a>,
    ) -> Result<(OpOutcome, bool), String> {
        let mut total = OpOutcome::default();
        let mut retry = false;
        let is_draft = matches!(op(Vec::new()), RemoteOp::Append { .. });
        for _ in 0..300 {
            let patience = match self.random.percent(8 * usize::from(self.chaos > 0)) {
                true => Duration::from_micros(self.random.below(8000) as u64),
                false => Duration::from_secs(60),
            };
            let work = self.provider.apply(op(refs.clone()), retry);
            let outcome = match tokio::time::timeout(patience, work).await {
                Err(_) => {
                    self.log.push(format!("  dropped after {patience:?}"));
                    // The engine tries again after a while, when the server has either done it or
                    // never will.
                    self.provider.trim().await;
                    self.server.settled().await;
                    retry = true;
                    continue;
                }
                Ok(Err(e)) if e.is_transient() || e.kind == ErrorKind::Uncertain => {
                    self.log.push(format!("  {:?}: {}", e.kind, e.message));
                    retry = true;
                    continue;
                }
                Ok(Err(e)) => return Err(format!("not transient: {e:?}")),
                Ok(Ok(outcome)) => outcome,
            };
            total.moved.extend(outcome.moved);
            total.missing.extend(outcome.missing);
            total.created = outcome.created.or(total.created);
            total.mailbox = outcome.mailbox.or(total.mailbox);
            // That the old version of a draft stays, because somebody has changed it, is an answer.
            let (kept, failed): (Vec<_>, Vec<_>) = outcome
                .failed
                .into_iter()
                .partition(|(_, e)| is_draft && e.kind == ErrorKind::Conflict);
            total.failed.extend(kept);
            if let Some((_, e)) = failed.iter().find(|(_, e)| !e.is_transient()) {
                return Err(format!("not transient: {e:?}"));
            }
            refs = failed.into_iter().map(|(r, _)| r).collect();
            if refs.is_empty() {
                return Ok((total, retry));
            }
            retry = true;
        }
        Err("it never works".into())
    }

    /// Some messages of the store, which may be gone or somewhere else already.
    fn known(&mut self, folder: Option<&str>) -> Vec<String> {
        let known: Vec<String> = self
            .store
            .rows()
            .into_iter()
            .filter(|row| folder.is_none_or(|f| row.mailboxes.contains(f)))
            .map(|row| row.id)
            .collect();
        if known.is_empty() {
            return Vec::new();
        }
        let at_most = if self.random.percent(20) { 200 } else { 5 };
        self.random.some(&known, at_most)
    }

    /// One thing that the user of our client does.
    async fn ours(&mut self) -> Outcome {
        let refs = |ids: &[String]| ids.iter().cloned().map(RemoteRef::Id).collect::<Vec<_>>();
        match self.random.below(12) {
            0..=2 => {
                let ids = self.known(None);
                let (add, remove) = (self.random.flags(), self.random.flags());
                let remove = remove - add;
                self.note(format!("ours: {add:?} not {remove:?} for {}", ids.len()));
                let op = |refs| RemoteOp::SetFlags { refs, add, remove };
                let (outcome, _) = self.insist(refs(&ids), op).await?;
                if !(add | remove).is_empty() {
                    self.check_missing(&ids, &outcome)?;
                }
                for id in &ids {
                    if let Some(mail) = self.mails.get_mut(id) {
                        mail.set_flags(add, remove);
                    }
                }
            }
            3 | 4 => {
                let ids = self.known(None);
                let (add, mut remove) = (self.random.labels(), self.random.labels());
                remove.retain(|label| !add.contains(label));
                self.note(format!("ours: {add:?} not {remove:?} for {}", ids.len()));
                let names = |labels: &[&str]| labels.iter().map(|l| format!("kw:{l}")).collect();
                let op = |refs| RemoteOp::SetLabels {
                    refs,
                    add: names(&add),
                    remove: names(&remove),
                };
                let (outcome, _) = self.insist(refs(&ids), op).await?;
                self.check_missing(&ids, &outcome)?;
                for id in &ids {
                    if let Some(mail) = self.mails.get_mut(id) {
                        mail.labels
                            .retain(|label| !remove.contains(&label.as_str()));
                        mail.labels
                            .extend(add.iter().map(|&label| label.to_owned()));
                    }
                }
            }
            5 | 6 => {
                let (from, to) = (self.any_folder(), self.any_folder());
                let ids = self.known(Some(&from));
                self.note(format!("ours: move {}", ids.len()));
                let op = |refs| RemoteOp::Move {
                    refs,
                    from: from.clone(),
                    to: to.clone(),
                };
                let (outcome, repeated) = self.insist(refs(&ids), op).await?;
                if from != to {
                    let there = ids.iter().filter(|id| self.mails.contains_key(*id)).count();
                    // If an answer was lost, all that is known is that they are not there any more.
                    let certain = !repeated && self.chaos == 0;
                    if certain && outcome.moved.len() != there {
                        return Err(format!("{} instead of {there} moved", outcome.moved.len()));
                    }
                    for (_, new) in &outcome.moved {
                        let Some(RemoteRef::Id(new)) = new else {
                            return Err("the new id is not known".into());
                        };
                        if self
                            .mailbox
                            .message(new)
                            .is_none_or(|item| item.folder != to)
                        {
                            return Err("the new id is wrong".into());
                        }
                    }
                    for id in &ids {
                        if let Some(mail) = self.mails.get_mut(id) {
                            mail.folder.clone_from(&to);
                        }
                    }
                }
            }
            7 => return self.copy().await,
            8 => {
                let ids = self.known(None);
                self.note(format!("ours: delete {}", ids.len()));
                self.insist(refs(&ids), |refs| RemoteOp::Delete { refs })
                    .await?;
                self.mails.retain(|id, _| !ids.contains(id));
            }
            9 | 10 => return self.append().await,
            _ => {
                let folder = self.any_folder();
                let until = if self.random.percent(50) {
                    START + self.random.below(100_000) as i64
                } else {
                    i64::from(i32::MAX)
                };
                self.note("ours: empty a folder");
                let op = |_| RemoteOp::EmptyMailbox {
                    mailbox: folder.clone(),
                    received_until: until,
                    last_uid: None,
                };
                self.insist(Vec::new(), op).await?;
                self.mails
                    .retain(|_, mail| mail.folder != folder || mail.received_at > until);
            }
        }
        Ok(())
    }

    /// What the outcome calls missing is exactly what was not there.
    fn check_missing(&self, ids: &[String], outcome: &OpOutcome) -> Outcome {
        let missing: HashSet<&str> = outcome
            .missing
            .iter()
            .map(|r| match r {
                RemoteRef::Id(id) => id.as_str(),
                _ => "",
            })
            .collect();
        for id in ids {
            if missing.contains(id.as_str()) == self.mails.contains_key(id) {
                return Err("something is said to be missing, or not".into());
            }
        }
        Ok(())
    }

    async fn copy(&mut self) -> Outcome {
        let to = self.any_folder();
        let ids = self.known(None);
        self.note(format!("ours: copy {}", ids.len()));
        let refs = ids.iter().cloned().map(RemoteRef::Id).collect();
        let op = |refs| RemoteOp::Copy {
            refs,
            to: to.clone(),
        };
        let (_, repeated) = self.insist(refs, op).await?;
        let there = model::on_server(&self.mailbox, &self.folder_ids());
        let same = |a: &Mail, b: &Mail| a.folder == b.folder && a.subject == b.subject;
        let mut wanted: Vec<(Mail, usize)> = Vec::new();
        for id in &ids {
            if let Some(mail) = self.mails.get(id) {
                let copy = Mail {
                    folder: to.clone(),
                    ..mail.clone()
                };
                match wanted.iter_mut().find(|(known, _)| same(known, &copy)) {
                    Some((_, n)) => *n += 1,
                    None => wanted.push((copy, 1)),
                }
            }
        }
        for (copy, n) in wanted {
            let count = |mails: &Mails| mails.values().filter(|mail| same(mail, &copy)).count();
            let (before, after) = (count(&self.mails), count(&there));
            // After a failure, a copy from an earlier day is taken for the new one. And where two
            // of the messages are copies of each other, that of one for that of the other.
            let least = if repeated { before.max(1) } else { before + n };
            if !(least..=before + n).contains(&after) {
                return Err(format!(
                    "{before} and {n} are {after}, repeated: {repeated}: {copy:?}"
                ));
            }
        }
        // Which attributes the copies have is shown by the messages that are new there.
        for (id, mail) in &there {
            if self.mails.contains_key(id) {
                continue;
            }
            let original = ids
                .iter()
                .filter_map(|id| self.mails.get(id))
                .find(|original| {
                    Mail {
                        folder: to.clone(),
                        ..(*original).clone()
                    } == *mail
                });
            if original.is_none() {
                return Err(format!("not a copy: {mail:?}"));
            }
        }
        let new = there.iter().filter(|(id, _)| !self.mails.contains_key(*id));
        let new: Vec<_> = new.map(|(id, mail)| (id.clone(), mail.clone())).collect();
        self.mails.extend(new);
        Ok(())
    }

    async fn append(&mut self) -> Outcome {
        let (subject, raw) = self.message();
        let raw = match raw.contains("Message-ID") {
            true => raw,
            false => format!("Message-ID: {}\r\n{raw}", message_id(&subject)),
        };
        let raw = Bytes::from(raw);
        let draft = self.random.percent(50);
        let mut flags = self.random.flags() & (Flags::SEEN | Flags::FLAGGED);
        flags.set(Flags::DRAFT, draft);
        let folder = self.any_folder();
        let received_at =
            (!draft || self.random.percent(50)).then(|| START + self.random.below(100_000) as i64);
        let drafts: Vec<(String, Option<String>)> = self
            .store
            .rows()
            .into_iter()
            .filter(|row| row.flags.contains(Flags::DRAFT))
            .map(|row| (row.id, row.revision))
            .collect();
        let old = self
            .random
            .pick(&drafts)
            .cloned()
            .filter(|_| draft && self.random.percent(70));
        self.note(format!("ours: store {subject:?} for {:?}", old.is_some()));
        let current = old
            .as_ref()
            .and_then(|(id, _)| self.mailbox.message(id))
            .map(|m| m.version);
        let replace = old.map(|(id, revision)| (RemoteRef::Id(id), revision));
        let op = |_| RemoteOp::Append {
            mailbox: folder.clone(),
            message: &raw,
            flags,
            received_at,
            message_id: message_id(&subject),
            replace: replace.clone(),
        };
        let (outcome, _) = self.insist(Vec::new(), op).await?;
        let Some(RemoteRef::Id(id)) = outcome.created else {
            return Err("it is not known where the message is".into());
        };
        let there = self
            .mailbox
            .message(&id)
            .ok_or("the message is not there")?;
        if there.raw != raw {
            return Err("the message is another one".into());
        }
        let mail = Mail {
            folder,
            subject,
            received_at: received_at.unwrap_or(there.received_at),
            read: flags.contains(Flags::SEEN),
            flagged: flags.contains(Flags::FLAGGED),
            draft,
            verb: None,
            labels: Default::default(),
        };
        self.mails.insert(id, mail);
        if let Some((RemoteRef::Id(old), revision)) = replace {
            // Somebody else has worked on it if it is another version by now.
            let is_changed = current.is_some() && revision.is_some() && revision != current;
            if is_changed == outcome.failed.is_empty() {
                return Err(format!(
                    "the old version was changed: {is_changed}, and we hear {:?}",
                    outcome.failed
                ));
            }
            if !is_changed {
                self.mails.remove(&old);
            }
        }
        Ok(())
    }

    async fn our_folders(&mut self) -> Outcome {
        let own: Vec<String> = self
            .folders
            .iter()
            .filter(|(_, folder)| folder.own)
            .map(|(id, _)| id.clone())
            .collect();
        match (self.random.below(4), self.random.pick(&own).cloned()) {
            (0 | 1, _) | (_, None) => {
                self.count += 1;
                let name = format!("folder {}", self.count);
                let parent = self
                    .random
                    .pick(&own)
                    .cloned()
                    .filter(|_| self.random.percent(50));
                self.note(format!("ours: new {name:?}"));
                let op = |_| RemoteOp::CreateMailbox {
                    name: name.clone(),
                    parent: parent.clone(),
                    kind: MailboxKind::Folder,
                };
                let (outcome, _) = self.insist(Vec::new(), op).await?;
                let id = outcome.mailbox.ok_or("no new folder")?.remote_id;
                self.folders.insert(
                    id,
                    Folder {
                        name,
                        parent,
                        own: true,
                    },
                );
            }
            (2, Some(id)) => {
                self.count += 1;
                let name = format!("folder {}", self.count);
                let below = self.below(&id);
                let to: Vec<String> = own
                    .iter()
                    .filter(|o| !below.contains(*o))
                    .cloned()
                    .collect();
                let to = match self.random.below(3) {
                    0 => None,
                    1 => Some(None),
                    _ => Some(self.random.pick(&to).cloned()),
                };
                self.note(format!("ours: rename to {name:?} in {to:?}"));
                let op = |_| RemoteOp::RenameMailbox {
                    mailbox: id.clone(),
                    name: name.clone(),
                    parent: to.clone(),
                };
                self.insist(Vec::new(), op).await?;
                let folder = self.folders.get_mut(&id).unwrap();
                folder.name = name;
                if let Some(to) = to {
                    folder.parent = to;
                }
            }
            (_, Some(id)) => {
                let used = self.below(&id).len() > 1 || self.mails.values().any(|m| m.folder == id);
                self.note(format!("ours: delete a folder, used: {used}"));
                let op = |_| RemoteOp::DeleteMailbox {
                    mailbox: id.clone(),
                };
                match self.insist(Vec::new(), op).await {
                    Ok(_) if used => return Err("a folder with something in it is gone".into()),
                    Ok(_) => {
                        self.folders.remove(&id);
                    }
                    Err(e) if used && e.contains("Invalid") => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    /// Synchronises something while the other client goes on.
    async fn synchronise(&mut self) -> Outcome {
        if self.scopes.is_empty() || self.random.percent(10) {
            match self.provider.list_mailboxes().await {
                Ok(list) => {
                    self.store.learn(&list);
                    self.scopes = self.provider.scopes(&list);
                }
                Err(e) if e.is_transient() => return Ok(()),
                Err(e) => return Err(format!("{e:?}")),
            }
        }
        let Some(scope) = self.random.pick(&self.scopes).cloned() else {
            return Ok(());
        };
        let backfill = self.random.percent(50);
        let patience = match self.random.percent(10) {
            true => Duration::from_micros(self.random.below(10_000) as u64),
            false => Duration::from_secs(60),
        };
        self.note(format!(
            "sync, backfill: {backfill}, patience: {patience:?}"
        ));
        self.store.lock().fail_after = self.random.percent(10).then(|| self.random.below(3));
        // A provider of its own, so that the rest of `self` can change in the meantime.
        let provider = std::mem::replace(
            &mut self.provider,
            mock::user(&self.server, "anna").provider(),
        );
        let store = std::mem::take(&mut self.store);
        let work = async {
            let context = store.context(&scope);
            let work = async {
                match backfill {
                    true => provider.backfill(&scope, &context).await.map(|_| ()),
                    false => provider.sync(&scope, &context).await.map(|_| ()),
                }
            };
            tokio::time::timeout(patience, work).await
        };
        let others = async {
            for _ in 0..self.random.below(4) {
                tokio::time::sleep(Duration::from_micros(self.random.below(1500) as u64)).await;
                self.other_client();
            }
        };
        let (result, ()) = tokio::join!(work, others);
        store.lock().fail_after = None;
        (self.provider, self.store) = (provider, store);
        match result {
            Ok(Err(e)) if e.kind == ErrorKind::StateExpired => {
                self.store.lock().states.remove(&scope.id);
            }
            // The folder was deleted, which the next list of folders will show.
            Ok(Err(e))
                if e.kind == ErrorKind::NotFound && !self.folders.contains_key(&scope.id) => {}
            Ok(Err(e)) if !e.is_transient() && e.kind != ErrorKind::Storage => {
                return Err(format!("{e:?}"));
            }
            _ => {}
        }
        Ok(())
    }

    /// Nothing goes wrong any more and nobody does anything: then everything has to fit.
    async fn rest(&mut self) -> Outcome {
        self.server.chaos(0, 0);
        self.server.advance(5);
        self.note("rest");
        let listed = self
            .provider
            .list_mailboxes()
            .await
            .map_err(|e| format!("{e:?}"))?;
        self.store.learn(&listed);
        self.scopes = self.provider.scopes(&listed);
        self.compare_folders(&listed)?;

        // Folders that are said not to have changed must be right already.
        let states = self.store.lock().states.clone();
        let ask: Vec<_> = self
            .scopes
            .iter()
            .map(|s| (s.clone(), states.get(&s.id).cloned()))
            .collect();
        let changed = self
            .provider
            .changed(&ask)
            .await
            .map_err(|e| format!("{e:?}"))?;
        let same: HashSet<&str> = ask
            .iter()
            .filter(|(scope, state)| state.is_some() && !changed.contains(&scope.id))
            .map(|(scope, _)| scope.id.as_str())
            .collect();
        self.unchanged += same.len();
        for scope in self.scopes.clone() {
            if !same.contains(scope.id.as_str()) {
                self.sync_completely(&scope).await?;
            }
        }
        // The older mail that nobody has fetched yet is no change.
        for scope in self.scopes.clone() {
            if let Err(e) = self.store.backfill(&self.provider, &scope).await {
                if e.kind != ErrorKind::StateExpired {
                    return Err(format!("{e:?}"));
                }
                self.store.lock().states.remove(&scope.id);
                self.sync_completely(&scope).await?;
                let again = self.store.backfill(&self.provider, &scope).await;
                again.map_err(|e| format!("{e:?}"))?;
            }
        }
        model::compare(
            "the store",
            &model::in_store(&self.store, &self.mails),
            &self.mails,
        )?;
        // Whoever wants to replace a draft has to know its version.
        for row in self.store.rows() {
            let version = self.mailbox.message(&row.id).map(|m| m.version);
            if row.flags.contains(Flags::DRAFT) && row.revision != version {
                let subject = &row.headers.subject;
                return Err(format!("{subject:?} is an old version of a draft"));
            }
        }
        // It stays that way.
        let commits = self.store.lock().commits;
        for scope in self.scopes.clone() {
            self.sync_completely(&scope).await?;
        }
        model::compare(
            "the store, once more",
            &model::in_store(&self.store, &self.mails),
            &self.mails,
        )?;
        self.search().await?;
        if commits > self.store.lock().commits + self.scopes.len() {
            return Err("commits without a change".into());
        }
        let receipts = self.server.receipts();
        if !receipts.is_empty() {
            return Err(format!("somebody was told about {receipts:?}"));
        }
        let violations = self.server.violations();
        if !violations.is_empty() {
            return Err(format!("{violations:#?}"));
        }
        self.server.chaos(self.random.next(), self.chaos);
        Ok(())
    }

    async fn sync_completely(&mut self, scope: &SyncScope) -> Outcome {
        for _ in 0..2 {
            match self.store.sync(&self.provider, scope).await {
                Ok(()) => return Ok(()),
                Err(e) if e.kind == ErrorKind::StateExpired => {
                    self.store.lock().states.remove(&scope.id);
                }
                Err(e) => return Err(format!("{e:?}")),
            }
        }
        Err("the state expires again and again".into())
    }

    fn compare_folders(&self, listed: &[RemoteMailbox]) -> Outcome {
        for m in listed {
            let Some(folder) = self.folders.get(&m.remote_id) else {
                return Err(format!("too much: {:?}", m.path));
            };
            let mails = || {
                self.mails
                    .values()
                    .filter(|mail| mail.folder == m.remote_id)
            };
            let (total, unread) = (mails().count(), mails().filter(|mail| !mail.read).count());
            let counts = (m.total.map(|n| n as usize), m.unread.map(|n| n as usize));
            let fits = m.path.last() == Some(&folder.name)
                && (!folder.own || m.parent == folder.parent)
                && counts == (Some(total), Some(unread));
            if !fits {
                return Err(format!(
                    "{m:?} should be {folder:?} with {total} and {unread}"
                ));
            }
        }
        if listed.len() != self.folders.len() {
            return Err("there are folders missing".into());
        }
        Ok(())
    }

    async fn search(&mut self) -> Outcome {
        let choice = |random: &mut Random| random.percent(40).then(|| random.percent(50));
        let time = |random: &mut Random| {
            random
                .percent(30)
                .then(|| START + random.below(100_000) as i64)
        };
        let query = RemoteQuery {
            mailbox: self.random.percent(60).then(|| self.any_folder()),
            unread: choice(&mut self.random),
            flagged: choice(&mut self.random),
            since: time(&mut self.random),
            before: time(&mut self.random),
            ..RemoteQuery::default()
        };
        let limit = 1 + self.random.below(40);
        let found = self.provider.search(&query, limit as u32).await;
        let found = found.map_err(|e| format!("{query:?}: {e:?}"))?;
        let mut expected: Vec<(&String, &Mail)> = self
            .mails
            .iter()
            .filter(|(_, m)| {
                query.mailbox.as_ref().is_none_or(|f| *f == m.folder)
                    && query.unread.is_none_or(|unread| unread != m.read)
                    && query.flagged.is_none_or(|flagged| flagged == m.flagged)
                    && query.since.is_none_or(|t| m.received_at >= t)
                    && query.before.is_none_or(|t| m.received_at < t)
            })
            .collect();
        expected.sort_by_key(|(_, m)| std::cmp::Reverse(m.received_at));
        let times: Vec<Timestamp> = expected
            .iter()
            .take(limit)
            .map(|(_, m)| m.received_at)
            .collect();
        let mut found_times = Vec::new();
        for r in &found {
            let RemoteRef::Id(id) = r else {
                return Err("no id".into());
            };
            let Some((_, mail)) = expected.iter().find(|(known, _)| *known == id) else {
                return Err(format!("{query:?} found {:?}", self.mails.get(id)));
            };
            found_times.push(mail.received_at);
        }
        if found_times != times {
            return Err(format!(
                "{query:?}, {limit}: {found_times:?} instead of {times:?}"
            ));
        }
        Ok(())
    }

    async fn step(&mut self) -> Outcome {
        match self.random.below(100) {
            0..=29 => self.other_client(),
            30..=33 => self.other_client_with_folders(),
            34..=58 => self.ours().await?,
            59..=62 => self.our_folders().await?,
            63..=91 => self.synchronise().await?,
            92 => self.mailbox.expire_sync_states(),
            93..=95 => self.server.advance(3),
            _ => self.rest().await?,
        }
        let there = model::on_server(&self.mailbox, &self.folder_ids());
        model::compare_content("the server", &there, &self.mails)?;
        // What was moved or copied has a new id, which is the server's to choose.
        self.mails = there;
        Ok(())
    }

    async fn all(&mut self, steps: usize) -> Outcome {
        for _ in 0..self.random.below(60) {
            self.other_client();
        }
        self.server.chaos(self.random.next(), self.chaos);
        for _ in 0..steps {
            self.step().await?;
        }
        self.rest().await
    }
}

/// Everything about the server that a client has to live with.
fn disturb(q: &mut Quirks, random: &mut Random) {
    q.sync_order = [
        SyncOrder::NewestFirst,
        SyncOrder::OldestFirst,
        SyncOrder::Shuffled,
    ][random.below(3)];
    q.sync_page = [512, 25, 7][random.below(3)];
    q.empty_sync_pages = random.percent(30);
    q.repeating_sync_pages = random.percent(30);
    q.list_page = [1000, 30][random.below(2)];
    q.folder_page = [1000, 4][random.below(2)];
    q.reading_is_a_change = random.percent(30);
    q.needs_change_key = random.percent(30);
    q.no_folder_times = random.percent(20);
    q.no_header_lines = random.percent(20);
    q.no_index = random.percent(20);
    q.no_gzip = random.percent(30);
    q.no_chunks = random.percent(30);
    q.offers = vec![[Offer::Ntlm, Offer::Basic][random.below(2)]];
    q.forgets_sign_in = random.percent(20);
    q.requests_per_connection = random.percent(20).then_some(4);
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whatever_happens_all_agree() {
    let steps = number("EWS_STEPS").unwrap_or(80) as usize;
    let first = number("EWS_SEED").unwrap_or(1);
    let runs = number("EWS_RUNS").unwrap_or(if number("EWS_SEED").is_some() { 1 } else { 24 });
    let mut unchanged = 0;
    let seeds: Vec<u64> = (first..first + runs).collect();
    for some in seeds.chunks(8) {
        let tasks = some.iter().map(|&seed| {
            tokio::spawn(async move {
                let mut run = Run::new(seed).await;
                let outcome = run.all(steps).await;
                (seed, outcome, run.log, run.unchanged)
            })
        });
        for task in futures_util::future::join_all(tasks).await {
            let (seed, outcome, log, same) = task.unwrap();
            unchanged += same;
            if let Err(e) = outcome {
                let last = &log[log
                    .len()
                    .saturating_sub(number("EWS_LOG").unwrap_or(40) as usize)..];
                panic!(
                    "EWS_SEED={seed} EWS_STEPS={steps}, step {}:\n{}\n{e}",
                    log.len(),
                    last.join("\n")
                );
            }
        }
    }
    println!("{unchanged} times a folder was said not to have changed");
    assert!(unchanged > 0 || runs < 10);
}
