//! Mail that has been put somewhere before anybody here has seen it.
//!
//! New mail is what appears in the inbox, and only then do the filters decide about it. What a server puts
//! somewhere else never gets there. In two cases there is something left to do with it:
//!
//! * Our own filters on the server have put it into a folder. Then filters that only run here have not seen
//!   it yet, and whatever the server cannot do is not done.
//! * It is in Junk, and a filter says that it never belongs there. No server knows about that.
//!
//! So after each sync a task looks at what is new in these mailboxes. It remembers the last message it has
//! seen. Each message is looked at once: what somebody puts back afterwards stays there. The archive of an
//! account that is new here is not new mail, although it comes little by little: neither what the first sync of
//! a mailbox brings, nor what was received before there were filters here.

mod tray;

pub(super) use tray::Tray;
pub(crate) use tray::{synced, syncs};

use super::already::{Came, There, left_there};
use super::mailbox_of;
use crate::account::Account;
use crate::arrivals::{self, forward};
use crate::notify::{self, Headline};
use crate::rules::{self, Boxes, Case, Filter};
use crate::session::Session;
use pr_store::{Query, StoredMessage};
use pr_types::api::{Action, Mailbox, RuleAction};
use pr_types::{
    AccountId, Category, Error, ErrorKind, Flags, MailboxId, MailboxRole, MessageId, Priority,
    Result, Timestamp,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tray::Synced;

/// Name of the note in the store.
const NOTE: &str = "filters.sorted";
/// Messages that are looked for together, in the order in which they came.
const PAGE: u32 = 1000;
/// And messages that the filters decide about together.
const PORTION: usize = 100;
const HOUR: i64 = 3600;
/// So much older than the last sync a message can be and still count as new. As in the store.
const MARGIN: i64 = 24 * HOUR;
/// The clock of a server can be slow, but not by more than this.
const SLACK: i64 = HOUR;
/// Before the next attempt, if there was no text or the store did not answer.
const PAUSE: Duration = Duration::from_secs(30);
const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 60);

/// Up to where the task has looked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    message: MessageId,
    /// Since then there are filters here. What was received before is old, whenever it gets here.
    begun: Timestamp,
    /// Mailboxes in which it looks, and until when nothing in them can have been missed.
    mailboxes: Vec<(MailboxId, Timestamp)>,
}

impl Seen {
    /// From now on. What is here has been dealt with by somebody.
    async fn begin(s: &Session, account: AccountId, hidden: &[MailboxId]) -> Result<Self> {
        Ok(Self {
            message: last_message(s, account, hidden).await?,
            begun: s.now(),
            mailboxes: Vec::new(),
        })
    }

    /// Messages in a mailbox are new if they were received at this time or later.
    fn since(&self, complete_at: Timestamp) -> Timestamp {
        let missed = complete_at.saturating_sub(MARGIN);
        missed.max(self.begun.saturating_sub(SLACK))
    }
}

/// Mailboxes that are known by what they are for.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Roles {
    pub archive: Option<MailboxId>,
    pub trash: Option<MailboxId>,
    junk: Option<MailboxId>,
}

impl Roles {
    fn new(all: &[Mailbox], account: &Account) -> Self {
        let with = |role| rules::with_role(all, account.id, role);
        let everything = with(MailboxRole::All).filter(|_| account.caps().multi_mailbox);
        Self {
            archive: everything.or(with(MailboxRole::Archive)),
            trash: with(MailboxRole::Trash),
            junk: with(MailboxRole::Junk),
        }
    }
}

/// Remember where to begin, if there are filters now and nobody has done so.
pub(super) async fn watch(s: &Session, account: AccountId) -> Result<()> {
    let has_begun = s.store.note(Some(account), NOTE).await?.is_some();
    if has_begun || rules::filters(&s.store, account).await?.is_empty() {
        return Ok(());
    }
    let hidden = hidden(&s.store.mailboxes().await?, account);
    write(s, account, &Seen::begin(s, account, &hidden).await?).await
}

/// The store leaves these out, unless they are asked for by name.
fn hidden(all: &[Mailbox], account: AccountId) -> Vec<MailboxId> {
    let roles = [MailboxRole::Trash, MailboxRole::Junk].into_iter();
    roles
        .filter_map(|role| rules::with_role(all, account, role))
        .collect()
}

/// The task, one for each account.
pub(crate) async fn sort(s: Arc<Session>, account: Arc<Account>) {
    let desk = s.filters.desk(account.id);
    let mut pause = PAUSE;
    let mut online = account.online();
    loop {
        // What was left when the program ended, too.
        let synced = desk.tray.take();
        let result = pass(&s, &account, &synced).await;
        if !matches!(result, Ok(false)) {
            desk.tray.put_back(synced);
        }
        let has_worked = match result {
            // Filters can have changed meanwhile.
            Ok(true) => continue,
            Ok(false) => true,
            Err(e) => {
                tracing::info!(kind = ?e.kind, "mail in folders could not be looked at yet");
                false
            }
        };
        let is_online = *online.borrow_and_update();
        pause = if has_worked {
            PAUSE
        } else {
            (pause * 2).min(LONGEST_PAUSE)
        };
        let wait = s.pace(pause);
        let later = async {
            if has_worked {
                return std::future::pending().await;
            }
            if is_online {
                return tokio::time::sleep(wait).await;
            }
            let _ = online.wait_for(|on| *on).await;
        };
        tokio::select! {
            () = desk.tray.bell.notified() => {}
            () = later => {}
        }
    }
}

/// Everything that is needed to decide about a portion.
struct Pass<'a> {
    s: &'a Arc<Session>,
    account: &'a Arc<Account>,
    there: There,
    filters: Vec<Filter>,
    boxes: Boxes,
    roles: Roles,
}

/// Look at what has come since the last time, but not at more than a page: many can have come at once, for
/// example with a new account. Returns whether there are more.
async fn pass(
    s: &Arc<Session>,
    account: &Arc<Account>,
    synced: &HashMap<String, Synced>,
) -> Result<bool> {
    let filters = rules::filters(&s.store, account.id).await?;
    let there = if filters.is_empty() || account.link.filters.is_none() {
        None
    } else {
        super::there(s, account.id).await?
    };
    let there = there.unwrap_or_default();
    let mailboxes = s.store.mailboxes().await?;
    let mut p = Pass {
        s,
        account,
        boxes: Boxes::new(&mailboxes, account.id, account.caps().multi_mailbox),
        roles: Roles::new(&mailboxes, account),
        there,
        filters,
    };
    let folders = p.folders();
    // What the server has filed there is still looked at, but nothing else goes in there.
    p.boxes.leave_out(&crate::mailboxes::doomed(s));
    let text = s.store.note(Some(account.id), NOTE).await?;
    if p.filters.is_empty() {
        if text.is_some() {
            forget(s, account.id).await?;
        }
        return Ok(false);
    }
    let now = s.now();
    let hidden = hidden(&mailboxes, account.id);
    let before: Option<Seen> = text.and_then(|t| serde_json::from_str(&t).ok());
    let mut seen = match &before {
        Some(seen) => seen.clone(),
        None => Seen::begin(s, account.id, &hidden).await?,
    };
    seen.mailboxes.retain(|(id, _)| folders.contains(id));
    for id in &folders {
        if !seen.mailboxes.iter().any(|(m, _)| m == id) {
            seen.mailboxes.push((*id, now));
        }
    }
    let stored = if folders.is_empty() {
        Vec::new()
    } else {
        s.store.stored_mailboxes(account.id).await?
    };
    let names = stored.into_iter().map(|m| (m.id, m.remote.remote_id));
    let names: HashMap<MailboxId, String> = names.collect();
    let how = |id: &MailboxId| names.get(id).and_then(|name| synced.get(name));
    let desk = s.filters.desk(account.id);
    let is_first = |id: &MailboxId| {
        let is_begun = |name: &String| desk.tray.is_first(name);
        how(id).is_some_and(|s| s.is_first) || names.get(id).is_some_and(is_begun)
    };

    let (up_to, has_more) = last_of_page(s, account.id, seen.message, &hidden).await?;
    for (folder, complete_at) in &seen.mailboxes {
        let found = rules::among(&s.store, account.id, *folder, seen.message, up_to).await?;
        // Asked afterwards, because a first sync can begin at any moment.
        if is_first(folder) {
            continue;
        }
        let mut found: Vec<MessageId> = found.into_iter().collect();
        found.sort_unstable();
        let new = recent(s, found, seen.since(*complete_at), now).await?;
        for some in new.chunks(PORTION) {
            p.portion(*folder, some.to_vec()).await?;
        }
    }
    seen.message = up_to;
    for (id, complete_at) in &mut seen.mailboxes {
        if !has_more && how(id).is_some_and(|s| s.is_over) {
            *complete_at = now;
        }
    }
    if before.as_ref() != Some(&seen) {
        write(s, account.id, &seen).await?;
    }
    Ok(has_more)
}

async fn write(s: &Session, account: AccountId, seen: &Seen) -> Result<()> {
    let text =
        serde_json::to_string(seen).map_err(|_| Error::internal("A note could not be written"))?;
    s.store.set_note(Some(account), NOTE, Some(&text)).await
}

/// There are no filters any more. If there are new ones by now, they need the note.
async fn forget(s: &Session, account: AccountId) -> Result<()> {
    let _books = s.filters.books().await;
    if rules::filters(&s.store, account).await?.is_empty() {
        s.store.set_note(Some(account), NOTE, None).await?;
    }
    Ok(())
}

/// Up to which message to look now, and whether there are more behind it. What comes in the meantime has a
/// higher number, wherever it is, and rings the bell again.
async fn last_of_page(
    s: &Session,
    account: AccountId,
    after: MessageId,
    hidden: &[MailboxId],
) -> Result<(MessageId, bool)> {
    let page = s.store.messages_after(Some(account), None, after, PAGE);
    let page = page.await?;
    let mut last = page.last().copied().unwrap_or(after);
    if page.len() >= PAGE as usize {
        return Ok((last, true));
    }
    for mailbox in hidden {
        let end = MessageId(i64::MAX);
        let found = rules::among(&s.store, account, *mailbox, after, end).await?;
        last = last.max(found.into_iter().max().unwrap_or(last));
    }
    Ok((last, false))
}

/// No message where somebody will look has a higher number.
async fn last_message(s: &Session, account: AccountId, hidden: &[MailboxId]) -> Result<MessageId> {
    let has_more = async |after: i64| {
        let after = MessageId(after);
        let places = hidden.iter().map(|id| (Some(account), Some(*id)));
        for (account, mailbox) in std::iter::once((None, None)).chain(places) {
            let more = s.store.messages_after(account, mailbox, after, 1).await?;
            if !more.is_empty() {
                return Ok(true);
            }
        }
        Ok::<_, Error>(false)
    };
    if !has_more(0).await? {
        return Ok(MessageId(0));
    }
    // `low` has more behind it, and `high` has none.
    let (mut low, mut high) = (0, 1024);
    while has_more(high).await? {
        (low, high) = (high, high.saturating_mul(16));
    }
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if has_more(middle).await? {
            low = middle;
        } else {
            high = middle;
        }
    }
    Ok(MessageId(high))
}

/// Those that were received at this time or later. The others are old mail that is only being downloaded.
async fn recent(
    s: &Session,
    ids: Vec<MessageId>,
    since: Timestamp,
    now: Timestamp,
) -> Result<Vec<MessageId>> {
    if ids.is_empty() {
        return Ok(ids);
    }
    let hours = now.saturating_sub(since).max(0) / HOUR + 1;
    let (query, error) = Query::parse_at(&format!("newer_than:{hours}h"), false, now);
    if error.is_some() {
        return Err(Error::internal("A date could not be asked for"));
    }
    Ok(rules::matching(s, &query, ids).await?.matching)
}

impl Pass<'_> {
    /// Where to look.
    fn folders(&self) -> Vec<MailboxId> {
        let mut out = Vec::new();
        if self.filters.iter().any(|f| !self.there.is_whole(&f.rule)) {
            let places = self.there.places(&self.boxes).into_iter();
            out.extend(places.filter_map(|p| mailbox_of(p, &self.roles)));
        }
        if self
            .filters
            .iter()
            .any(|f| f.rule.actions.contains(&RuleAction::NeverJunk))
        {
            out.extend(self.roles.junk);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Deal with messages that are new in this mailbox.
    async fn portion(&self, folder: MailboxId, ids: Vec<MessageId>) -> Result<()> {
        let mut left = Vec::new();
        for case in self.decide(ids, false).await? {
            if !self.finish(folder, &case).await? {
                left.push(case.id);
            }
        }
        // The spam filter of the server has put them there.
        let rescues = self.roles.junk == Some(folder) && !left.is_empty();
        if rescues {
            let mut headlines = Vec::new();
            for case in self.decide(left, true).await? {
                if !case.junk {
                    headlines.extend(self.rescue(case).await?);
                }
            }
            arrivals::tell_of(self.s, self.account.id, headlines);
        }
        Ok(())
    }

    /// Ask the filters, and get the texts that they need for that.
    async fn decide(&self, ids: Vec<MessageId>, junk: bool) -> Result<Vec<Case>> {
        let (mut asked, mut without_text) = (HashSet::new(), HashSet::new());
        loop {
            let case = |id: &MessageId| Case::new(*id, junk, without_text.contains(id));
            let mut cases: Vec<Case> = ids.iter().map(case).collect();
            rules::decide(self.s, &self.filters, &self.boxes, &mut cases).await?;
            let waiting = cases.iter().filter(|c| c.waits).map(|c| c.id);
            let (known, new): (Vec<MessageId>, _) = waiting.partition(|id| asked.contains(id));
            if known.is_empty() && new.is_empty() {
                return Ok(cases);
            }
            // What is here and still not enough will never be.
            without_text.extend(known);
            for (id, e) in self.account.texts(self.s, &new, Priority::Background).await {
                let is_ours = matches!(e.kind, ErrorKind::Storage | ErrorKind::Cancelled);
                if is_ours || e.is_transient() || e.kind.needs_user() {
                    return Err(e);
                }
                without_text.insert(id);
            }
            asked.extend(new);
        }
    }

    /// Our filters on the server may have put it here. Do what they could not. Returns whether it was them.
    async fn finish(&self, folder: MailboxId, case: &Case) -> Result<bool> {
        let possible = self.there.possible(&case.meant, &self.boxes);
        if possible.is_empty() {
            return Ok(false);
        }
        let Some(message) = self.message(case.id).await? else {
            return Ok(true);
        };
        let came = Came::new(message.received_at, &message.headers);
        let done = self.there.done(&case.meant, &self.boxes, came);
        let place = |p| mailbox_of(p, &self.roles);
        let Some(left) = left_there(&case.wish, &possible, &done, folder, place) else {
            return Ok(false);
        };
        forward::ask(self.s, self.account, &message, left.forward.clone()).await?;
        let mut actions = left.actions();
        if left.place == rules::Place::Inbox {
            actions.push(Action::MoveToInbox);
        }
        self.act(case.id, actions).await?;
        Ok(true)
    }

    /// A filter says that this is no junk. From here on it is mail like any other.
    async fn rescue(&self, case: Case) -> Result<Option<Headline>> {
        let Some(message) = self.message(case.id).await? else {
            return Ok(None);
        };
        forward::ask(self.s, self.account, &message, case.wish.forward.clone()).await?;
        let mut actions = vec![Action::NotJunk];
        actions.extend(case.wish.actions());
        self.act(case.id, actions).await?;
        let tab = case.wish.tab.unwrap_or(Category::Primary);
        let is_silent = case.wish.quiet || case.wish.read || message.flags.contains(Flags::SEEN);
        let is_news = case.wish.stays() && !is_silent && notify::wants(&self.s.settings(), tab);
        Ok(
            is_news
                .then(|| Headline::new(message.thread_id, message.received_at, &message.headers)),
        )
    }

    async fn act(&self, id: MessageId, actions: Vec<Action>) -> Result<()> {
        if actions.is_empty() {
            return Ok(());
        }
        let done = self.s.store.act_on_each(vec![(id, actions)]).await?;
        self.s.tell(done.changes);
        self.account.operations_queued();
        Ok(())
    }

    /// `None` if it is gone.
    async fn message(&self, id: MessageId) -> Result<Option<StoredMessage>> {
        match self.s.store.message(id).await {
            Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
            m => m.map(Some),
        }
    }
}
