//! One call of `sync`: open the mailbox, find out what has changed, and tell the store.

use super::{
    Halt, Job, Seen, State, Step,
    batch::Batch,
    cannot_open,
    digest::{Blocks, digest},
};
use crate::{
    google::INBOX,
    message::{Detail, Folder, Previews, is_full},
    refs::Place,
    session::{Event, LONG, Outcome, Refused},
    wire::{
        command::Command,
        fetch::Fetch,
        set::{from_unsorted, pieces, write_range},
    },
};
use pr_types::{Error, ErrorKind, Result, SyncReport, UidRange, UidSet};
use tokio::time::Instant;

/// The first look at a mailbox: one or two screens.
pub(super) const PAGE: u32 = 50;
/// UIDs asked for together with opening the mailbox, in the hope that there are not many more.
const ARRIVALS: u32 = 500;
/// Changes that are kept until it is clear which mailbox they are about.
const EARLY: usize = 5000;

pub(super) struct Run<'j, 'a> {
    pub job: &'j mut Job<'a>,
    pub report: SyncReport,
    pub deadline: Instant,
    pub folder: Folder,
    pub batch: Batch,
    /// Messages of which the store needs more than it is told in passing.
    pub refetch: UidSet,
    /// What the store has, if somebody had to ask.
    stored: Option<UidSet>,
    /// Messages whose flags we have changed ourselves since they were compared.
    pub own: UidSet,
    /// Google: only messages with one of these labels are kept on this device. `None` if all are.
    pub only: Option<Vec<String>>,
    /// The highest UID that is being fetched, in case the connection is lost on the way.
    pub place: Option<u32>,
}

/// The mailbox at the moment it was opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Snapshot {
    uidvalidity: u32,
    next: Option<u32>,
    modseq: Option<u64>,
    exists: u32,
}

/// Commands on their way, and what they are for.
#[derive(Debug, Default)]
struct Sent {
    open: u32,
    arrivals: Option<(u32, UidRange)>,
    changes: Vec<u32>,
}

impl<'j, 'a> Run<'j, 'a> {
    pub fn new(job: &'j mut Job<'a>, deadline: Instant) -> Self {
        let only =
            (job.labels && !job.scope.mailboxes.iter().any(|m| m == job.mailbox)).then(|| {
                let mut labels = job.scope.mailboxes.clone();
                labels.sort();
                labels
            });
        Self {
            only,
            job,
            report: SyncReport::default(),
            deadline,
            folder: Folder::default(),
            batch: Batch::default(),
            refetch: UidSet::new(),
            stored: None,
            own: UidSet::new(),
            place: None,
        }
    }

    /// Time is up, or there is something more important.
    pub fn is_late(&self) -> bool {
        Instant::now() >= self.deadline || (self.job.hurry)()
    }

    /// Remembers where the connection was lost, if it was.
    pub fn failed(&self, e: Error) -> Error {
        let lost = matches!(
            e.kind,
            ErrorKind::Network | ErrorKind::Timeout | ErrorKind::Protocol
        );
        if let Some(uid) = self.place.filter(|_| lost && self.job.s.has_been_heard()) {
            self.job.facts.note_trouble(self.job.mailbox, uid);
        }
        e
    }

    pub fn check_cancelled(&self) -> Result<()> {
        if self.job.ctx.is_cancelled() {
            Err(Error::cancelled("The synchronisation was cancelled"))
        } else {
            Ok(())
        }
    }

    /// Whether a message with these labels is to be kept on this device.
    pub fn is_wanted(&mut self, labels: &[String]) -> bool {
        let Some(only) = &self.only else {
            return true;
        };
        // Perhaps it is one of them under another name.
        self.batch.ask_about(&self.folder, labels);
        only.iter().any(|l| labels.contains(l))
    }

    /// What `STATUS` said last.
    fn status(&self) -> Option<Seen> {
        self.job
            .facts
            .status(self.job.mailbox)
            .as_ref()
            .map(Seen::from)
    }

    // --- Opening ---

    /// `SELECT`, and the extension it uses.
    fn open_command(&self, state: Option<&State>) -> (Command, Option<&'static str>) {
        let s = &self.job.s;
        let (parameters, extension) = match state.and_then(|st| Some((st, st.modseq?))) {
            Some((state, modseq)) if s.qresync() => {
                let known = match state.covered.to_imap() {
                    Some(set) if set.len() <= 800 => format!(" {set}"),
                    // Too long for a command. A larger set only makes the answer longer.
                    Some(_) => format!(" 1:{}", state.next.saturating_sub(1).max(1)),
                    None => String::new(),
                };
                (
                    format!(" (QRESYNC ({} {modseq}{known}))", state.uidvalidity),
                    Some("QRESYNC"),
                )
            }
            _ if s.caps.condstore() && !s.qresync() => (" (CONDSTORE)".into(), Some("CONDSTORE")),
            _ => (String::new(), None),
        };
        (
            Command::open(self.job.mailbox, false, s.utf8, &parameters),
            extension,
        )
    }

    /// The mailbox is open, or it is not.
    async fn opened(
        &mut self,
        outcome: Outcome,
        extension: Option<&'static str>,
    ) -> Step<Snapshot> {
        if let Err(refused) = outcome {
            // What was sent along with it fails, too.
            self.job.s.settle().await?;
            if let Some(extension) = extension.filter(|_| refused.bad) {
                self.job.s.give_up(extension);
                return Err(Halt::Again);
            }
            return Err(cannot_open(self.job.s, self.job.mailbox, refused)
                .await
                .into());
        }
        self.folder = Folder::open(self.job.s, self.job.facts, self.job.labels).ok_or_else(|| {
            Error::unsupported("The server does not give messages numbers that last, so they cannot be synchronised")
        })?;
        let selected = self
            .job
            .s
            .selected
            .as_ref()
            .ok_or_else(|| Error::internal("No mailbox is open"))?;
        Ok(Snapshot {
            uidvalidity: self.folder.uidvalidity,
            next: selected.uidnext,
            modseq: selected.modseq,
            exists: selected.exists,
        })
    }

    /// Opens the mailbox and nothing else.
    async fn open(&mut self) -> Step<Snapshot> {
        let (command, extension) = self.open_command(None);
        let outcome = self.job.s.ask(command, LONG).await?;
        self.opened(outcome, extension).await
    }

    /// UIDNEXT, for servers that do not say it.
    async fn next_uid(&mut self) -> Result<u32> {
        let mut last = 0;
        self.job.s.send(&Command::new("UID FETCH * (UID)")).await?;
        while self.job.s.is_busy() {
            if let Event::Message(f) = self.job.s.event(LONG).await? {
                last = last.max(f.uid.unwrap_or(0));
            }
        }
        Ok(last.saturating_add(1))
    }

    // --- With a state ---

    pub async fn delta(&mut self, old: State) -> Step<()> {
        let seen = self.status();
        let status = self
            .job
            .facts
            .status(self.job.mailbox)
            .filter(|s| s.uidvalidity == Some(old.uidvalidity));
        let expected = status
            .as_ref()
            .and_then(|s| s.uidnext)
            .map(|n| n.saturating_sub(old.expects()));
        let (open, extension) = self.open_command(Some(&old));
        let mut sent = Sent {
            open: self.job.s.send(&open).await?,
            ..Sent::default()
        };
        // `fill` knows what to do when there was trouble before.
        if expected.is_none_or(|n| n <= ARRIVALS)
            && self.job.facts.trouble(self.job.mailbox, None) == 0
        {
            let range = UidRange {
                first: old.next,
                last: old.expects().saturating_add(ARRIVALS - 1),
            };
            sent.arrivals = Some((
                self.request(&write_range(&range), Detail::Full(Previews::All))
                    .await?,
                range,
            ));
            self.place = Some(range.last);
        }
        if let Some(modseq) = old
            .modseq
            .filter(|_| !self.job.s.qresync() && self.job.s.caps.condstore())
        {
            let items = self.items(Detail::Flags);
            for some in pieces(&old.covered) {
                let command =
                    Command::new(format!("UID FETCH {some} {items} (CHANGEDSINCE {modseq})"));
                sent.changes.push(self.job.s.send(&command).await?);
            }
        }

        let mut state = old.clone();
        state.restrict_to(self.only.as_deref());
        let mut snapshot = None;
        let mut early = Vec::new();
        let mut arrivals = Arrivals::default();
        let mut changes_failed = None;
        while self.job.s.is_busy() {
            let event = self.job.s.event(LONG).await?;
            match event {
                Event::Done(tag, outcome) if tag == sent.open => {
                    let s = self.opened(outcome, extension).await?;
                    if !continues(&old, &s) {
                        tracing::info!("the mailbox was renumbered, starting over");
                        self.job.s.settle().await?;
                        return self.begin(s, Vec::new()).await;
                    }
                    snapshot = Some(s);
                    for e in early.drain(..) {
                        self.take(&mut state, &mut arrivals, e).await?;
                    }
                }
                Event::Done(tag, outcome) if sent.arrivals.is_some_and(|a| a.0 == tag) => {
                    arrivals.refused = outcome.err();
                }
                Event::Done(_, outcome) => changes_failed = changes_failed.or(outcome.err()),
                Event::Message(_) | Event::Vanished(_)
                    if snapshot.is_none() && early.len() < EARLY =>
                {
                    early.push(event)
                }
                Event::Message(_) | Event::Vanished(_) => {
                    if snapshot.is_none() {
                        self.assume_same(&old)?;
                        for e in early.drain(..) {
                            self.take(&mut state, &mut arrivals, e).await?;
                        }
                    }
                    self.take(&mut state, &mut arrivals, event).await?;
                }
                Event::Found(..) | Event::Other => {}
            }
        }
        self.place = None;
        let snapshot = snapshot.ok_or_else(|| Error::internal("The mailbox was not opened"))?;
        if let Some(refused) = changes_failed.filter(|_| snapshot.modseq.is_some()) {
            if refused.bad {
                self.job.s.give_up("CONDSTORE");
                return Err(Halt::Again);
            }
            return Err(refused.into());
        }
        self.settle_delta(
            &old,
            state,
            snapshot,
            sent.arrivals.map(|a| a.1),
            arrivals,
            seen,
        )
        .await
    }

    /// So many changes come before the end of the command that they cannot be kept until then.
    fn assume_same(&mut self, old: &State) -> Result<()> {
        if self.folder.uidvalidity == 0 {
            self.folder = Folder::open(self.job.s, self.job.facts, self.job.labels)
                .filter(|f| f.uidvalidity == old.uidvalidity)
                .ok_or_else(|| {
                    Error::protocol("The server reports changes before it says about what")
                })?;
        }
        Ok(())
    }

    /// Everything has arrived. What does it mean?
    async fn settle_delta(
        &mut self,
        old: &State,
        mut state: State,
        snapshot: Snapshot,
        asked: Option<UidRange>,
        arrivals: Arrivals,
        status: Option<Seen>,
    ) -> Step<()> {
        if let Some(refused) = arrivals.refused.as_ref().filter(|r| r.bad) {
            // Otherwise what is missing is looked at more closely below.
            self.simpler(refused)?;
        }
        let mut whole = asked.filter(|_| arrivals.refused.is_none() && !arrivals.overflow);
        // What has come since the mailbox was opened is for the next time.
        let last = arrivals
            .messages
            .iter()
            .filter_map(|m| m.uid)
            .filter(|uid| snapshot.next.is_none_or(|n| *uid < n))
            .max();
        let after = last.map_or(old.next, |uid| uid.saturating_add(1));
        let next = match snapshot.next {
            Some(n) if whole.is_some_and(|r| n <= r.last.saturating_add(1)) => after,
            Some(n) => n,
            None if whole.is_some_and(|r| last < Some(r.last)) => after,
            None => {
                whole = None;
                self.next_uid().await?.max(old.next)
            }
        };
        // Messages below the first new one have sequence numbers below it.
        let survivors = match arrivals.first() {
            Some(first) => first
                .filter(|_| whole.is_some())
                .map(|seq| seq.saturating_sub(1)),
            None if next == old.next => Some(snapshot.exists),
            None => whole
                .filter(|r| r.last.saturating_add(1) >= next)
                .map(|_| snapshot.exists),
        };
        state.next = next;
        state.announced = snapshot.next.filter(|n| *n > next);
        if let Some(limit) = self.job.ctx.oldest_wanted() {
            // More than before is a matter for `backfill`.
            state.since = state.since.map(|s| s.max(limit)).or(Some(limit));
        }
        // Without mod-sequences until now, the digests have to tell what has happened.
        let by_digest = snapshot.modseq.is_none() || old.modseq.is_none();
        if by_digest {
            state.modseq = None;
        }
        let new = arrivals.messages.len();
        if let Some(asked) = whole {
            if snapshot.next != Some(old.expects()) {
                // The store may know some that have gone already: those we have moved here
                // ourselves.
                self.batch
                    .retain(&self.folder, asked, live(&arrivals.messages));
            }
            if asked.first < next {
                state
                    .covered
                    .insert_range(asked.first, asked.last.min(next.saturating_sub(1)));
            }
        }
        for fetch in arrivals.messages {
            if fetch.uid.is_some_and(|uid| uid < next) {
                self.arrive(&mut state, fetch);
            }
        }

        if by_digest {
            if !self.batch.is_empty() {
                // The rest takes longer, and new mail should not wait for it.
                state.exists = old
                    .exists
                    .saturating_add(u32::try_from(new).unwrap_or(u32::MAX));
                self.commit(Some(&state)).await?;
            }
            self.own = self.job.facts.own(&self.place_of_flags());
            self.compare_flags(&mut state, old).await?;
        } else if !self.job.s.qresync() && survivors != Some(old.exists) {
            self.find_removed(old).await?;
        }
        state.exists = snapshot.exists;
        state.status = status.or(state.status.take());
        state.modseq = snapshot.modseq;
        if state.modseq.is_some() {
            state.blocks = Blocks::default();
            state.checked = 0;
        }
        self.fetch_again(&mut state).await?;
        if !self.batch.is_empty() || state != *old {
            self.commit(Some(&state)).await?;
        }
        self.job.facts.compared(&self.place_of_flags());
        // At least one step, however long the rest took.
        let mut any = false;
        while let Some(gap) = state.gap().filter(|_| !any || !self.is_late()) {
            self.fill(&mut state, gap, Previews::All, None).await?;
            any = true;
        }
        self.report.more = state.gap().is_some();
        Ok(())
    }

    /// Deals with one response.
    async fn take(&mut self, state: &mut State, arrivals: &mut Arrivals, event: Event) -> Step<()> {
        match event {
            Event::Message(fetch) => {
                let Some(uid) = fetch.uid else { return Ok(()) };
                if uid >= state.next {
                    if is_full(&fetch) {
                        let expunged = self.job.s.selected.as_ref().is_some_and(|s| s.removals > 0);
                        arrivals.push(*fetch, expunged);
                    }
                } else if state.covered.contains(uid) && !is_full(&fetch) {
                    self.changed(uid, &fetch).await?;
                }
            }
            Event::Vanished(uids) => self.vanished(state, &uids),
            _ => {}
        }
        if self.batch.is_full() {
            // The state still says that all of this is to come, so nothing is lost if it is.
            self.commit(None).await?;
        }
        Ok(())
    }

    fn vanished(&mut self, state: &State, uids: &UidSet) {
        for covered in state.covered.ranges() {
            let gone = uids.clamp(*covered);
            self.report.removed = self
                .report
                .removed
                .saturating_add(u32::try_from(gone.len()).unwrap_or(u32::MAX));
            for r in gone.ranges() {
                self.batch.retain(&self.folder, *r, UidSet::new());
            }
        }
    }

    /// The flags of a message in the covered part are these now.
    pub async fn changed(&mut self, uid: u32, fetch: &Fetch) -> Result<()> {
        let Some(flags) = &fetch.flags else {
            return Ok(());
        };
        let wanted = !flags.is_deleted()
            && (self.only.is_none() || self.is_wanted(&self.folder.mailboxes(fetch)));
        let stored = match self.stored.take() {
            Some(s) => s,
            None => {
                self.job
                    .ctx
                    .known_uids(&self.folder.id, self.folder.uidvalidity)
                    .await?
            }
        };
        match (wanted, self.stored.insert(stored).contains(uid)) {
            (true, true) => {
                self.batch.update(&self.folder, self.job.facts, uid, fetch);
                self.report.updated = self.report.updated.saturating_add(1);
            }
            // It was marked as deleted and is not any more, or it did not have a label we want. Or
            // the server did not show it when we looked, which Stalwart does while others move
            // messages in.
            (true, false) => self.refetch.insert(uid),
            (false, true) => {
                self.batch.remove(&self.folder, uid);
                self.report.removed = self.report.removed.saturating_add(1);
            }
            (false, false) => {}
        }
        Ok(())
    }

    /// A message that is new to us.
    pub fn arrive(&mut self, state: &mut State, fetch: Fetch) {
        if let (Some(uid), None) = (fetch.uid, state.modseq) {
            let flags = fetch.flags.clone().unwrap_or_default();
            state
                .blocks
                .add(uid, digest(uid, flags.flags, &flags.keywords));
        }
        self.keep(state, fetch);
    }

    /// Hands a message to the store, unless it is not wanted there.
    pub fn keep(&mut self, state: &State, fetch: Fetch) {
        let flags = fetch.flags.clone().unwrap_or_default();
        if !flags.is_deleted()
            && let Some(message) = self.folder.message(fetch)
            // Without a date there is no reason to leave it out.
            && !(message.received_at > 0 && state.since.is_some_and(|s| message.received_at < s))
            && self.is_wanted(&message.mailboxes)
        {
            self.batch
                .upsert(&self.folder, self.job.facts, message, &flags.keywords);
            self.report.added = self.report.added.saturating_add(1);
        }
    }

    /// Messages have gone, and this server does not say which.
    async fn find_removed(&mut self, old: &State) -> Step<()> {
        let (Some(first), Some(last)) = (old.covered.first(), old.covered.last()) else {
            return Ok(());
        };
        let found = self.look_at(UidRange { first, last }, None).await?;
        for r in old.covered.ranges() {
            self.batch.retain(&self.folder, *r, found.live.clamp(*r));
        }
        Ok(())
    }

    // --- Without a state ---

    /// The newest messages, in as few round trips as possible.
    pub async fn first(&mut self) -> Step<()> {
        let status = self.job.facts.status(self.job.mailbox);
        let trouble = self.job.facts.trouble(self.job.mailbox, None) > 0;
        let expected = status
            .and_then(|s| s.messages)
            .filter(|n| *n > 0 && !self.job.labels && !trouble);
        let (open, extension) = self.open_command(None);
        let open = self.job.s.send(&open).await?;
        if let Some(n) = expected {
            self.place = Some(u32::MAX);
            // If it has shrunk since, the server refuses, and we ask again.
            let from = n.saturating_sub(PAGE - 1).max(1);
            let items = self.items(Detail::Full(Previews::All));
            self.job
                .s
                .send(&Command::new(format!("FETCH {from}:* {items}")))
                .await?;
        }
        let mut snapshot = None;
        let mut page = Vec::new();
        while self.job.s.is_busy() {
            match self.job.s.event(LONG).await? {
                Event::Done(tag, outcome) if tag == open => {
                    snapshot = Some(self.opened(outcome, extension).await?)
                }
                Event::Done(_, Err(refused)) if refused.bad => page.clear(),
                Event::Message(f) if is_full(&f) && page.len() < 500 => page.push(*f),
                _ => {}
            }
        }
        self.place = None;
        let snapshot = snapshot.ok_or_else(|| Error::internal("The mailbox was not opened"))?;
        self.begin(snapshot, page).await
    }

    /// Goes on from an open mailbox. `page` are its newest messages, if they came along.
    async fn begin(&mut self, snapshot: Snapshot, mut page: Vec<Fetch>) -> Step<()> {
        let status = self.status();
        self.batch = Batch::default();
        self.report = SyncReport::default();
        self.batch.reset(&self.folder);
        let trouble = self.job.facts.trouble(self.job.mailbox, None) > 0;
        if page.is_empty() && snapshot.exists > 0 && !self.job.labels && !trouble {
            self.place = Some(u32::MAX);
            page = self.newest(snapshot.exists).await?;
            self.place = None;
        }
        page.sort_unstable_by_key(|f| f.uid);
        let next = match (snapshot.next, page.last()) {
            (Some(n), _) => n,
            (None, Some(f)) if f.seq >= snapshot.exists => f.uid.unwrap_or(0).saturating_add(1),
            _ => self.next_uid().await?,
        };
        let mut state = State::new(snapshot.uidvalidity, next, self.job.ctx.oldest_wanted());
        state.exists = snapshot.exists;
        state.modseq = snapshot.modseq;
        state.status = status;
        state.labels.clone_from(&self.only);
        if state.modseq.is_none() {
            state.checked = super::now();
        }
        // Newer than the snapshot. Next time.
        page.retain(|f| f.uid.is_some_and(|uid| uid < next));
        let top = UidRange {
            first: 1,
            last: u32::MAX,
        };
        if snapshot.exists == 0 {
            self.batch.retain(&self.folder, top, UidSet::new());
            state.ends_at(1);
        } else if let Some((first, last)) = whole_page(&page, snapshot.exists) {
            self.batch
                .retain(&self.folder, UidRange { first, ..top }, live(&page));
            state.ends_at(last.saturating_add(1));
            state.covered.insert_range(first, last);
            for f in page.into_iter().rev() {
                self.arrive(&mut state, f);
            }
        }
        if self.job.labels && self.is_wanted(&[INBOX.to_owned()]) {
            self.begin_with_inbox(&mut state).await?;
        }
        if snapshot.exists == 0 || !state.covered.is_empty() {
            self.commit(Some(&state)).await?;
        }
        // The page had a hole, or most of it is marked as deleted.
        while self.report.added < PAGE / 2
            && (state.covered.is_empty() || !self.is_late())
            && let Some(older) = state.older()
        {
            self.fill(&mut state, older, Previews::All, Some(PAGE))
                .await?;
        }
        Ok(())
    }

    /// The newest messages by number.
    async fn newest(&mut self, exists: u32) -> Step<Vec<Fetch>> {
        let from = exists.saturating_sub(PAGE - 1).max(1);
        let items = self.items(Detail::Full(Previews::All));
        self.job
            .s
            .send(&Command::new(format!("FETCH {from}:{exists} {items}")))
            .await?;
        let mut page = Vec::new();
        while self.job.s.is_busy() {
            match self.job.s.event(LONG).await? {
                Event::Message(f) if is_full(&f) && page.len() < 500 => page.push(*f),
                Event::Done(_, Err(refused)) if refused.bad => {
                    self.simpler(&refused)?;
                    return Ok(Vec::new());
                }
                _ => {}
            }
        }
        Ok(page)
    }

    /// Google: what is in the inbox can be anywhere in `All Mail`, and it is what the user wants to
    /// see.
    async fn begin_with_inbox(&mut self, state: &mut State) -> Step<()> {
        let mut found = self.job.s.find_one("X-GM-RAW \"in:inbox\"".into()).await?;
        if found.is_err() {
            found = self
                .job
                .s
                .find_one("X-GM-LABELS \"\\\\Inbox\"".into())
                .await?;
        }
        let inbox = found.unwrap_or_default().clamp(UidRange {
            first: 1,
            last: state.next.saturating_sub(1),
        });
        let Some(newest) = inbox.chunks_desc(PAGE).next() else {
            return Ok(());
        };
        for piece in pieces(&newest) {
            self.request(&piece, Detail::Full(Previews::All)).await?;
        }
        while self.job.s.is_busy() {
            if let Event::Message(f) = self.job.s.event(LONG).await?
                && let Some(uid) = f.uid.filter(|uid| {
                    is_full(&f) && newest.contains(*uid) && !state.covered.contains(*uid)
                })
            {
                state.covered.insert(uid);
                self.arrive(state, *f);
            }
        }
        Ok(())
    }

    // --- Older messages ---

    /// Returns whether there is nothing left to do.
    pub async fn backfill(&mut self, mut state: State) -> Step<bool> {
        self.job.s.compress().await?;
        let is_open = self.job.s.selected.as_ref().is_some_and(|s| {
            s.ready && s.id == self.job.mailbox && s.uidvalidity == Some(state.uidvalidity)
        });
        if is_open {
            self.folder =
                Folder::open(self.job.s, self.job.facts, self.job.labels).unwrap_or_default();
        } else {
            let snapshot = self.open().await?;
            if !continues(&state, &snapshot) {
                self.begin(snapshot, Vec::new()).await?;
                return Ok(false);
            }
        }
        let limit = self.job.ctx.oldest_wanted();
        let more_labels = !state.restrict_to(self.only.as_deref());
        if state.since.is_some_and(|s| limit.is_none_or(|l| l < s)) || more_labels {
            // More is wanted than before. What the store has is only compared.
            state.start_over(limit);
            state.labels.clone_from(&self.only);
        }
        let mut any = false;
        while let Some(older) = state.older().filter(|_| !any || !self.is_late()) {
            self.fill(&mut state, older, Previews::Ready, None).await?;
            any = true;
        }
        Ok(state.older().is_none())
    }

    // --- Tools ---

    pub fn items(&self, detail: Detail) -> String {
        // Before the mailbox is open only this is known about it.
        Folder {
            labels: self.job.labels,
            ..Folder::default()
        }
        .items(self.job.s, detail)
    }

    fn place_of_flags(&self) -> Place {
        Place {
            mailbox: self.folder.id.clone(),
            uidvalidity: self.folder.uidvalidity,
        }
    }

    /// Asks about these messages.
    pub async fn request(&mut self, uids: &str, detail: Detail) -> Result<u32> {
        let items = self.items(detail);
        self.job
            .s
            .send(&Command::new(format!("UID FETCH {uids} {items}")))
            .await
    }

    /// The server did not understand a FETCH. If that may be due to an extension, does without it.
    pub fn simpler(&mut self, refused: &Refused) -> Step<()> {
        if refused.bad && self.job.s.give_up_detail() {
            Err(Halt::Again)
        } else {
            Ok(())
        }
    }

    pub async fn commit(&mut self, state: Option<&State>) -> Step<()> {
        self.check_cancelled()?;
        self.take_batch()?
            .commit(&self.folder, self.job.ctx, self.job.facts, state)
            .await?;
        Ok(())
    }

    /// What there is for the store so far.
    pub fn take_batch(&mut self) -> Step<Batch> {
        let batch = std::mem::take(&mut self.batch);
        if batch.unknown.is_empty() {
            Ok(batch)
        } else {
            Err(Halt::Unknown(batch.unknown))
        }
    }
}

/// New messages, before it is known what else has happened.
#[derive(Debug, Default)]
struct Arrivals {
    messages: Vec<Fetch>,
    /// The sequence number of the first one, if it can be trusted.
    seq: Option<(u32, Option<u32>)>,
    refused: Option<Refused>,
    /// There were more than we asked for.
    overflow: bool,
}

impl Arrivals {
    fn push(&mut self, fetch: Fetch, expunged: bool) {
        let uid = fetch.uid.unwrap_or(0);
        if self.seq.is_none_or(|(first, _)| uid < first) {
            self.seq = Some((uid, Some(fetch.seq).filter(|s| *s > 0 && !expunged)));
        }
        if self.messages.iter().any(|m| m.uid == Some(uid)) {
            return;
        }
        if self.messages.len() < ARRIVALS as usize {
            self.messages.push(fetch);
        } else {
            self.overflow = true;
        }
    }

    /// `None` if there are no new messages, `Some(None)` if the number is of no use.
    fn first(&self) -> Option<Option<u32>> {
        self.seq.map(|(_, seq)| seq)
    }
}

/// Those that are not marked as deleted.
fn live(messages: &[Fetch]) -> UidSet {
    let live = messages
        .iter()
        .filter(|f| !f.flags.as_ref().is_some_and(|f| f.is_deleted()));
    from_unsorted(live.filter_map(|f| f.uid).collect())
}

/// Whether this is still the mailbox the state is about. A server that was restored from a backup
/// may go back in time.
fn continues(old: &State, new: &Snapshot) -> bool {
    new.uidvalidity == old.uidvalidity
        && new.next.is_none_or(|n| n >= old.expects())
        && (new.modseq.is_none() || new.modseq >= old.modseq)
}

/// The lowest UID from which on all messages are in the page, and the highest one. The first is 1
/// if there are no others. `None` if the page has a hole.
fn whole_page(page: &[Fetch], exists: u32) -> Option<(u32, u32)> {
    let (first, last) = (page.first()?, page.last()?);
    let consecutive = page.iter().zip(first.seq..).all(|(f, seq)| f.seq == seq);
    if !consecutive || first.seq == 0 || last.seq < exists {
        return None;
    }
    Some((if first.seq == 1 { 1 } else { first.uid? }, last.uid?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(seqs: &[u32]) -> Vec<Fetch> {
        seqs.iter()
            .map(|s| Fetch {
                seq: *s,
                uid: Some(s * 10),
                ..Fetch::default()
            })
            .collect()
    }

    #[test]
    fn pages_with_and_without_holes() {
        assert_eq!(whole_page(&page(&[5, 6, 7]), 7), Some((50, 70)));
        assert_eq!(whole_page(&page(&[1, 2]), 2), Some((1, 20)));
        assert_eq!(whole_page(&page(&[5, 7]), 7), None);
        assert_eq!(whole_page(&page(&[5, 6]), 7), None);
        assert_eq!(whole_page(&page(&[0, 0]), 0), None);
        assert_eq!(whole_page(&[], 0), None);
        // More have come since.
        assert_eq!(whole_page(&page(&[5, 6, 7, 8]), 7), Some((50, 80)));
    }

    #[test]
    fn a_mailbox_that_went_back_in_time_is_another_one() {
        let mut old = State::new(7, 50, None);
        old.modseq = Some(100);
        let new = Snapshot {
            uidvalidity: 7,
            next: Some(50),
            modseq: Some(100),
            exists: 3,
        };
        assert!(continues(&old, &new));
        assert!(continues(
            &old,
            &Snapshot {
                next: None,
                modseq: None,
                ..new
            }
        ));
        assert!(!continues(
            &old,
            &Snapshot {
                uidvalidity: 8,
                ..new
            }
        ));
        assert!(!continues(
            &old,
            &Snapshot {
                next: Some(49),
                ..new
            }
        ));
        assert!(!continues(
            &old,
            &Snapshot {
                modseq: Some(99),
                ..new
            }
        ));
    }
}
