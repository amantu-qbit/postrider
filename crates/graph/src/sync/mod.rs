//! Keeping a folder up to date.
//!
//! The service has a feed of the changes in a folder, but before it hands out the link for them it
//! names every message that is there, which takes minutes in a large one, and the link can expire at
//! any time. Neither may be noticed by somebody who waits for mail. So the feed and the content are
//! separate things here:
//!
//! 1. **The feed** ([`feed`]) is opened first. Until the link is there, new mail is found by looking
//!    at the top of the folder.
//! 2. **The pass** ([`listing`]) reads the folder by date, newest first. Each window is compared with
//!    what the store has in the same range of dates.
//! 3. **The review** compares, once the link is there, what the pass had read before, with short
//!    descriptions only.
//! 4. From then on, every message that the feed names is looked up ([`resolve`]).
//!
//! **Why nothing is lost.** Let T be the moment at which the link was issued. A window shows what is
//! in its range at some moment, and `RetainIds` removes what is not. The windows adjoin and end only
//! at the end of the folder. Those from before T are gone through once more after T, in the review.
//! So for every message the store has a state from after T, and every later change is in the feed. If
//! the link expires, there is a new T and a new pass, and all that is lost is time.
//!
//! **Why nothing is wrongly removed.** A message leaves the store only if a window that covers its
//! date completely does not show it, or if the service answers that it does not exist or is
//! elsewhere. Errors, pages that are cut off or cannot be read, and lists that do not fit the number
//! of messages in the folder remove nothing.
//!
//! Two things can go wrong all the same, and both are the service's: a change that is missing in the
//! feed (`concepts/outlook-immutable-id.md` admits to some), and a feed that is refused, as it is
//! when the mailbox is full. Therefore the newest messages are compared from time to time in any
//! case, and folders without a feed are read by date alone until there is one.

mod feed;
mod listing;
mod resolve;
mod state;

pub(crate) use listing::FIRST_SIZE as FIRST_PAGE;
pub(crate) use state::Seen;

use crate::api::{Answer, Failure, Item, Lane, Path, Refusal};
use crate::model::{Folder, Message, Page};
use crate::{GraphProvider, message, time};
use feed::News;
use listing::{LIMIT, Window, counting, cut, plausible};
use pr_types::{
    BackfillReport, Error, ErrorKind, MailboxRole, RemoteChange, RemoteRef, Result, SyncBatch,
    SyncContext, SyncReport, SyncScope, SyncState, Timestamp,
};
use resolve::Truth;
use state::{Cursor, Feed, Pass, Progress, Stretch};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

/// The first screen and a little more.
const SCREEN: usize = 50;
/// The first page of a new feed. Most folders have fewer messages, and are done with it.
const FIRST_FEED: usize = 100;
/// While the service names what is there. More is not better if it does not come in time.
const LARGE_FEED: usize = 1000;
const SMALL_FEED: usize = 200;
/// How long one call works before others get a turn.
const TURN: Duration = Duration::from_secs(1);
/// Before the feed is open, the pass gets so far. We remember their versions, so the review is short.
const AHEAD: u64 = 20_000;
/// Short descriptions at a time.
const REVIEW: usize = 400;
/// Messages for the store at a time.
const BATCH: usize = 200;
/// Of so few changes, each message is read, even if it looks the same as before.
const FEW: usize = 20;
/// So often a list is asked for again that ends before the folder can. After that the pass is over,
/// but nothing is removed because of such a list.
const MAX_DOUBTS: u8 = 3;
/// Mail does not always arrive in the order of its dates.
const LATE: Timestamp = 10 * 60;
/// After so many failures the feed is left alone for a while.
const MAX_FAILURES: u8 = 3;
const RETRY: Timestamp = 3600;
/// How often the newest messages are compared in any case: in the inbox, and elsewhere.
const CHECK: [Timestamp; 2] = [30 * 60, 6 * 3600];
/// A link that is not used for long may expire. A new one is stored at least this often.
const RENEW: Timestamp = 6 * 3600;
/// Folders that [`GraphProvider::changed`] keeps the news of.
const MAX_KEPT: usize = 30;

/// `throttling-limits.md`: 10 000 requests in ten minutes. A mailbox with a hundred folders asks
/// some four hundred times.
const POLL_INBOX: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_secs(150);

/// What `changed` has learnt since the state was stored.
struct Later {
    /// Which link it began with.
    stored: u64,
    link: String,
    since: Timestamp,
    /// The answer to that link, if there was something in it.
    news: Option<News>,
}

/// By scope.
#[derive(Default)]
pub(crate) struct Kept(HashMap<String, Later>);

fn fingerprint(link: &str) -> u64 {
    let mut h = DefaultHasher::new();
    link.hash(&mut h);
    h.finish()
}

/// The service says no to the feed as such, not to this moment.
fn is_refusal(e: &Error) -> bool {
    use ErrorKind as K;
    matches!(
        e.kind,
        K::Quota | K::Permission | K::Unsupported | K::Protocol | K::Invalid | K::Conflict
    )
}

pub(crate) fn scope(folder: &str, role: Option<MailboxRole>) -> SyncScope {
    let rank = match role {
        Some(MailboxRole::Inbox) => 0,
        Some(MailboxRole::Drafts | MailboxRole::Sent) => 1,
        Some(MailboxRole::Trash | MailboxRole::Junk) => 3,
        _ => 2,
    };
    SyncScope {
        id: folder.to_owned(),
        mailboxes: vec![folder.to_owned()],
        rank,
        poll: Some(if rank == 0 { POLL_INBOX } else { POLL }),
    }
}

impl GraphProvider {
    pub(crate) fn with_seen<T>(&self, f: impl FnOnce(&mut Seen) -> T) -> T {
        f(&mut self.seen.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn forget_kept(&self) {
        *self.kept() = Kept::default();
    }

    // ---- What has changed? ---------------------------------------------------------------------

    pub(crate) async fn changed_scopes(
        &self,
        scopes: &[(SyncScope, Option<SyncState>)],
    ) -> Result<Vec<String>> {
        let now = time::now();
        let mut changed = Vec::new();
        let mut asked: Vec<(&SyncScope, u64, String, Timestamp)> = Vec::new();
        let mut checks = 0;
        for (scope, state) in scopes {
            let progress = state.as_ref().and_then(|s| s.decode::<Progress>().ok());
            let due = |p: &Progress| now - p.checked >= CHECK[usize::from(scope.rank.min(1))];
            match progress {
                Some(Progress { feed: Feed::Open { ref link, since, mid: false }, gap: None, .. })
                    // Comparing takes longer, so not all of them at once after a pause.
                    if !progress.as_ref().is_some_and(due) || checks >= 2 =>
                {
                    let stored = fingerprint(link);
                    let kept = self.kept();
                    let (link, since) = match kept.0.get(&scope.id).filter(|k| k.stored == stored) {
                        Some(k) => (k.link.clone(), k.since.min(since)),
                        None => (link.clone(), since),
                    };
                    asked.push((scope, stored, link, since));
                }
                progress => {
                    checks += usize::from(progress.as_ref().is_some_and(due));
                    changed.push(scope.id.clone());
                }
            }
        }
        let mut answers: Vec<Result<News, Failure>> = Vec::with_capacity(asked.len());
        let alone = asked.len() == 1;
        if let [(_, _, link, _)] = asked.as_slice() {
            answers.push(self.follow(Lane::Background, link, SMALL_FEED).await);
        } else {
            let item = |link: &str| Item::get(Path::link(link)).prefer(feed::page_size(SMALL_FEED));
            let items: Vec<Item> = asked.iter().map(|(_, _, link, _)| item(link)).collect();
            for answer in self.api.batch(Lane::Background, &items, 20, LIMIT).await {
                let news = |a: Answer| self.news(a.json::<Page<Message>>()?).map_err(Refusal::from);
                answers.push(answer.and_then(news).map_err(Failure::from));
            }
        }
        let (mut failure, mut answered, mut failed) = (None, false, Vec::new());
        for ((scope, stored, link, since), answer) in asked.into_iter().zip(answers) {
            let later = match answer {
                Ok(news) if news.is_empty() && !news.more => {
                    // Even if there is nothing new, the link is, and it lives longer.
                    if now - since >= RENEW {
                        changed.push(scope.id.clone());
                    }
                    Later {
                        stored,
                        link: news.link,
                        since,
                        news: None,
                    }
                }
                Ok(news) => {
                    changed.push(scope.id.clone());
                    Later {
                        stored,
                        link,
                        since,
                        news: Some(news),
                    }
                }
                Err(f) => {
                    let fails = matches!(&f, Failure::Refused(p) if p.is_failure());
                    let e = Error::from(f);
                    // `sync` will find out what that means.
                    let known = matches!(e.kind, ErrorKind::StateExpired | ErrorKind::NotFound)
                        || is_refusal(&e);
                    if known || fails && alone {
                        changed.push(scope.id.clone());
                        answered = true;
                    } else {
                        failed.push(scope.id.clone());
                        failure.get_or_insert(e);
                    }
                    continue;
                }
            };
            answered = true;
            let mut kept = self.kept();
            if kept.0.values().filter(|k| k.news.is_some()).count() >= MAX_KEPT {
                kept.0.values_mut().for_each(|k| k.news = None);
            }
            kept.0.insert(scope.id.clone(), later);
        }
        match failure {
            // Nothing is known about any of them.
            Some(e) if !answered && changed.is_empty() => Err(e),
            _ => {
                // If the service fails for a few of them only, `sync` has other ways to find out.
                if answered {
                    changed.append(&mut failed);
                }
                Ok(changed)
            }
        }
    }

    // ---- The part that is covered ----------------------------------------------------------------

    pub(crate) async fn sync_folder(
        &self,
        scope: &SyncScope,
        ctx: &dyn SyncContext,
    ) -> Result<SyncReport> {
        let Some(folder) = scope.mailboxes.first() else {
            return Ok(SyncReport::default());
        };
        let result = self.follow_folder(scope, folder, ctx).await;
        self.watch_expiry(folder, &result);
        result
    }

    fn watch_expiry<T>(&self, folder: &str, result: &Result<T>) {
        if result
            .as_ref()
            .is_err_and(|e| e.kind == ErrorKind::StateExpired)
        {
            self.trouble().expired(folder, time::now());
        }
    }

    /// What the feed says, or why not. If it fails again and again for this folder, that is made a
    /// refusal, so that the folder goes on without it.
    fn weighed(&self, folder: &str, news: Result<News, Failure>) -> Result<News> {
        let failure = match news {
            Ok(news) => {
                self.trouble().worked(folder);
                return Ok(news);
            }
            Err(failure) => failure,
        };
        let is_weak = match &failure {
            Failure::Refused(p) => p.is_failure(),
            Failure::Lost(e) => matches!(e.kind, ErrorKind::Network | ErrorKind::Timeout),
            Failure::NotSent(_) => false,
        };
        let e = Error::from(failure);
        if is_weak && self.trouble().failed(folder) {
            tracing::warn!(kind = ?e.kind, "the feed of changes of a folder fails again and again, doing without it");
            let e = e.detail.unwrap_or_default();
            return Err(Error::unsupported(
                "Microsoft does not say what has changed in this folder",
            )
            .with_detail(e));
        }
        Err(e)
    }

    async fn follow_folder(
        &self,
        scope: &SyncScope,
        folder: &str,
        ctx: &dyn SyncContext,
    ) -> Result<SyncReport> {
        let Some(state) = ctx.state() else {
            return self.first_look(folder, ctx).await;
        };
        let progress: Progress = state.decode()?;
        let mut turn = Turn::new(self, folder, ctx);
        match &progress.feed {
            Feed::Open { .. } => {
                let kept = self.kept().0.remove(&scope.id);
                turn.changes(progress, kept, scope.rank).await?;
            }
            Feed::Opening { .. } | Feed::Closed { .. } => turn.without_feed(progress).await?,
        }
        Ok(turn.report)
    }

    /// Opens the feed and shows the newest messages, in one round trip.
    async fn first_look(&self, folder: &str, ctx: &dyn SyncContext) -> Result<SyncReport> {
        // The store may have been emptied.
        self.with_seen(|seen| seen.forget_folder(folder));
        self.labels.forget_told();
        let (lane, now) = (Lane::Background, time::now());
        let without_feed = self.trouble().too_often(folder, now);
        let mut items = vec![
            Item::get(self.first_window(folder, SCREEN)),
            Item::get(counting(folder)),
        ];
        if without_feed.is_none() {
            items.insert(
                0,
                Item::get(feed::beginning(folder)).prefer(feed::page_size(FIRST_FEED)),
            );
        }
        let mut answers = self
            .api
            .batch(lane, &items, items.len(), LIMIT)
            .await
            .into_iter();
        let feed = if without_feed.is_none() {
            answers.next()
        } else {
            None
        };
        let news = |a: Answer| self.news(a.json::<Page<Message>>()?).map_err(Refusal::from);
        let feed = feed.map(|answer| answer.and_then(news).map_err(Failure::from));
        let (list, count) = (answers.next(), answers.next());
        let mut window = match list {
            Some(Ok(answer)) => {
                let page = answer.json::<Page<Message>>()?;
                let mut window = cut(page, &Cursor::default())?;
                self.complete(lane, &mut window.messages).await?;
                window
            }
            // One message that cannot be read is enough for this. There are other ways.
            Some(Err(refusal))
                if refusal
                    .problem()
                    .is_some_and(|p| self.shape.simplify(p) || p.is_failure()) =>
            {
                self.window(lane, folder, &Cursor::default(), Some(SCREEN))
                    .await?
            }
            Some(Err(refusal)) => return Err(refusal.into()),
            None => return Err(Error::internal("An answer is missing")),
        };
        let count = match count {
            Some(Ok(answer)) => u64::from(
                answer
                    .json::<Folder>()?
                    .total_item_count
                    .unwrap_or_default(),
            ),
            Some(Err(e)) => return Err(e.into()),
            None => 0,
        };
        let listed = window.messages.len() as u64;
        let mut pass = window.next.clone().map_or(Pass::Done, Pass::At);
        if window.next.is_none() && !plausible(listed, count) {
            window.covers = None;
            pass = Pass::At(Cursor::default());
        }
        let (mut disputed, mut all_named) = (News::default(), None);
        let feed = match feed.map(|news| self.weighed(folder, news)) {
            Some(Ok(news)) => {
                disputed = self.disputed(folder, &news, &window);
                let named = news.named.len() as u64;
                if news.more {
                    Feed::Opening {
                        link: news.link,
                        named,
                        failures: 0,
                    }
                } else {
                    all_named = Some(named);
                    Feed::Open {
                        link: news.link,
                        since: now,
                        mid: false,
                    }
                }
            }
            Some(Err(e)) if is_refusal(&e) => {
                tracing::info!(kind = ?e.kind, "the service has no feed of changes for this folder at the moment");
                Feed::Closed {
                    retry: now + RETRY,
                    link: None,
                }
            }
            Some(Err(e)) => return Err(e),
            None => {
                tracing::warn!(
                    "the links for changes of this folder do not last, doing without them for a while"
                );
                Feed::Closed {
                    retry: without_feed.unwrap_or(now + RETRY),
                    link: None,
                }
            }
        };
        let progress = Progress {
            feed,
            pass,
            top: 0,
            gap: None,
            review: None,
            total: count,
            named: all_named,
            listed,
            doubts: 0,
            checked: now,
        };
        let progress = progress.after(&window.messages);
        let truth = self.resolve(lane, folder, &disputed, false).await?;
        let mut turn = Turn::new(self, folder, ctx);
        turn.commit(&progress, Finding::of(window).corrected(truth))
            .await?;
        ctx.progress(listed, Some(count.max(listed)));
        Ok(turn.report)
    }

    /// If the folder is small enough, the feed has named all that is in it, at about the same moment
    /// as the list. What the two do not agree on is looked up. Otherwise the pass will see to it,
    /// except for messages without a date.
    fn disputed(&self, folder: &str, news: &News, window: &Window) -> News {
        self.with_seen(|seen| {
            let listed: HashMap<&str, Option<u64>> = window
                .messages
                .iter()
                .map(|m| (m.id.as_str(), seen.version(m, folder)))
                .collect();
            let named: HashSet<&str> = news.named.iter().map(|m| m.id.as_str()).collect();
            let from = window
                .next
                .as_ref()
                .and_then(|c| c.before)
                .unwrap_or(Timestamp::MIN);
            let differs = |m: &&Message| match m.received() {
                None => !listed.contains_key(m.id.as_str()),
                Some(t) => {
                    !news.more
                        && t >= from
                        && listed.get(m.id.as_str()) != Some(&seen.version(m, folder))
                }
            };
            let gone = |id: &&str| !news.more && !named.contains(id);
            News {
                removed: listed
                    .keys()
                    .copied()
                    .filter(gone)
                    .map(str::to_owned)
                    .collect(),
                named: news.named.iter().filter(differs).cloned().collect(),
                ..News::default()
            }
        })
    }

    // ---- The rest --------------------------------------------------------------------------------

    pub(crate) async fn backfill_folder(
        &self,
        scope: &SyncScope,
        ctx: &dyn SyncContext,
    ) -> Result<BackfillReport> {
        let Some(folder) = scope.mailboxes.first() else {
            return Ok(BackfillReport {
                added: 0,
                done: true,
            });
        };
        let result = self.fill_folder(folder, ctx).await;
        self.watch_expiry(folder, &result);
        result
    }

    async fn fill_folder(&self, folder: &str, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        let Some(state) = ctx.state() else {
            let report = self.first_look(folder, ctx).await?;
            return Ok(BackfillReport {
                added: report.added,
                done: false,
            });
        };
        let progress: Progress = state.decode()?;
        let mut turn = Turn::new(self, folder, ctx);
        let done = match progress.feed {
            Feed::Opening { .. } => turn.open_feed(progress).await?,
            Feed::Open { .. } | Feed::Closed { .. } => turn.pass(progress).await?,
        };
        Ok(BackfillReport {
            added: turn.report.added,
            done,
        })
    }
}

impl Progress {
    /// With the date of the newest message. Nobody's clock is right, so a date in the future must
    /// not make everything that comes until then look old.
    fn after(mut self, messages: &[Message]) -> Self {
        let newest = messages
            .iter()
            .filter_map(Message::received)
            .max()
            .unwrap_or(0);
        self.top = self.top.max(newest.min(time::now()));
        self
    }
}

/// Something for the store.
#[derive(Default)]
struct Finding {
    /// In this range of dates, the folder has these messages and no others.
    range: Option<(Timestamp, Timestamp, Vec<String>)>,
    truth: Truth,
}

impl Finding {
    fn of(window: Window) -> Self {
        let present = window
            .messages
            .iter()
            .map(|m| m.id.clone())
            .chain(window.also)
            .collect();
        Self {
            range: window.covers.map(|(from, until)| (from, until, present)),
            truth: Truth {
                present: window.messages,
                ..Truth::default()
            },
        }
    }

    /// With what was found out later about some of them.
    fn corrected(mut self, later: Truth) -> Self {
        let known: HashSet<&str> = later
            .present
            .iter()
            .chain(&later.elsewhere)
            .map(|m| m.id.as_str())
            .collect();
        let known: HashSet<&str> = known
            .into_iter()
            .chain(later.gone.iter().map(String::as_str))
            .collect();
        self.truth
            .present
            .retain(|m| !known.contains(m.id.as_str()));
        if let Some((_, _, present)) = &mut self.range {
            present.extend(later.present.iter().map(|m| m.id.clone()));
        }
        self.truth.present.extend(later.present);
        self.truth.elsewhere.extend(later.elsewhere);
        self.truth.gone.extend(later.gone);
        self
    }
}

/// One call from the engine.
struct Turn<'a> {
    provider: &'a GraphProvider,
    folder: &'a str,
    ctx: &'a dyn SyncContext,
    report: SyncReport,
    /// Labels on their way to the store.
    labels: Vec<String>,
    begun: Instant,
}

impl<'a> Turn<'a> {
    fn new(provider: &'a GraphProvider, folder: &'a str, ctx: &'a dyn SyncContext) -> Self {
        Self {
            provider,
            folder,
            ctx,
            report: SyncReport::default(),
            labels: Vec::new(),
            begun: Instant::now(),
        }
    }

    fn is_over(&self) -> bool {
        self.begun.elapsed() >= TURN
    }

    /// Hands over what was found, together with the state in which it is true.
    async fn commit(&mut self, progress: &Progress, finding: Finding) -> Result<()> {
        let provider = self.provider;
        let Finding {
            range,
            truth:
                Truth {
                    mut present,
                    elsewhere,
                    gone,
                },
        } = finding;
        // What is noted has to be in the store, so not while it is on its way there.
        provider.with_seen(|seen| {
            if let Some((from, until, present)) = &range {
                seen.retain(self.folder, *from, *until, present);
            }
            seen.forget(
                gone.iter()
                    .map(String::as_str)
                    .chain(elsewhere.iter().map(|m| m.id.as_str())),
            );
        });
        let mut changes = Vec::new();
        if let Some((from, until, present)) = range {
            changes.push(RemoteChange::RetainIds {
                from,
                until,
                present,
            });
        }
        self.report.removed = self.report.removed.saturating_add(count(gone.len()));
        changes.extend(
            gone.into_iter()
                .map(|id| RemoteChange::Remove(RemoteRef::Id(id))),
        );
        if !elsewhere.is_empty() {
            let places: Vec<&str> = elsewhere
                .iter()
                .filter_map(|m| m.parent_folder_id.as_deref())
                .collect();
            let folders = provider
                .folders
                .including(&provider.api, Lane::Background, &places)
                .await?;
            let is_visible = |m: &Message| {
                let folder = m.parent_folder_id.as_deref();
                folders.iter().any(|f| Some(f.remote_id.as_str()) == folder)
            };
            let (mut moved, lost): (Vec<Message>, Vec<Message>) =
                elsewhere.into_iter().partition(is_visible);
            changes.extend(
                lost.into_iter()
                    .map(|m| RemoteChange::Remove(RemoteRef::Id(m.id))),
            );
            // They go to the store from here and not only when the other folder names them, and
            // before the rest, so that they are never without a place. And as a whole, because
            // nobody has to know them: a message can come and go on between two looks.
            //
            // A folder that is new to the engine is named in them and not announced. What a scope
            // announces belongs to it, so whatever is not in this folder would be removed from that
            // one as well.
            moved.append(&mut present);
            present = moved;
        }
        // Before the last batch the state is still the old one, so that nothing is skipped if this
        // is where it ends.
        while present.len() > BATCH {
            let some = present.drain(..BATCH).collect();
            self.hand_over(std::mem::take(&mut changes), some, None)
                .await?;
        }
        self.hand_over(changes, present, Some(progress)).await
    }

    async fn hand_over(
        &mut self,
        mut changes: Vec<RemoteChange>,
        messages: Vec<Message>,
        progress: Option<&Progress>,
    ) -> Result<()> {
        if self.ctx.is_cancelled() {
            return Err(Error::cancelled("The synchronisation was stopped"));
        }
        let provider = self.provider;
        changes.extend(self.labels(&messages).await);
        let notes = provider.with_seen(|seen| {
            let notes = seen.describe(&messages, self.folder);
            seen.forget_noted(&notes);
            notes
        });
        let oldest = self.ctx.oldest_wanted().unwrap_or(Timestamp::MIN);
        for m in messages {
            let (flags, mailboxes, received) = (
                message::flags(&m),
                message::mailboxes(&m, Some(self.folder)),
                m.received(),
            );
            let Some(new) = message::convert(m, Some(self.folder)) else {
                continue;
            };
            let is_here = mailboxes.iter().any(|m| m == self.folder);
            changes.push(if received.is_some_and(|t| t < oldest) {
                // Only of interest if it is known already.
                RemoteChange::Update {
                    r#ref: new.r#ref,
                    flags: Some(flags),
                    mailboxes: Some(mailboxes),
                }
            } else {
                let number = if is_here {
                    &mut self.report.added
                } else {
                    &mut self.report.updated
                };
                *number = number.saturating_add(1);
                RemoteChange::Upsert(Box::new(new))
            });
        }
        let state = progress.map(SyncState::encode).transpose()?;
        self.ctx.commit(SyncBatch { changes, state }).await?;
        provider.with_seen(|seen| seen.note(notes));
        provider.labels.told(std::mem::take(&mut self.labels));
        Ok(())
    }

    /// A label has to be known before a message that has it.
    async fn labels(&mut self, messages: &[Message]) -> Vec<RemoteChange> {
        let labels = self
            .provider
            .labels
            .unknown(&self.provider.api, Lane::Background, messages)
            .await;
        self.labels
            .extend(labels.iter().map(|l| l.remote_id.clone()));
        labels
            .into_iter()
            .map(|l| RemoteChange::Mailbox(Box::new(l)))
            .collect()
    }

    /// Reads what is news about the messages in a window of short descriptions.
    async fn compared(&self, window: Window) -> Result<Finding> {
        let mut finding = Finding::of(Window {
            messages: Vec::new(),
            ..window
        });
        if let Some((_, _, present)) = &mut finding.range {
            present.extend(window.messages.iter().map(|m| m.id.clone()));
        }
        let news = News {
            named: window.messages,
            ..News::default()
        };
        finding.truth = self
            .provider
            .resolve(Lane::Background, self.folder, &news, true)
            .await?;
        Ok(finding)
    }

    // ---- With the feed ---------------------------------------------------------------------------

    async fn changes(&mut self, mut p: Progress, mut kept: Option<Later>, rank: u8) -> Result<()> {
        let provider = self.provider;
        // Whoever lists new mail in several turns must not begin with that again after the last one.
        let is_listed = p.gap.is_some();
        self.fill_gap(&mut p).await?;
        if p.gap.is_some() {
            self.report.more = true;
            return Ok(());
        }
        loop {
            let Feed::Open { link, mid, .. } = p.feed.clone() else {
                return Ok(());
            };
            let later = kept.take().filter(|k| k.stored == fingerprint(&link));
            let news = match later {
                Some(Later {
                    news: Some(news), ..
                }) => Ok(news),
                Some(Later { link, .. }) => self.follow(&link).await,
                None => self.follow(&link).await,
            };
            let news = match news {
                Ok(news) => news,
                // api-reference/v1.0/api/message-delta.md does not say so, but the service writes
                // something down for every link, and cannot when the mailbox is full.
                Err(e)
                    if matches!(
                        e.kind,
                        ErrorKind::Quota | ErrorKind::Permission | ErrorKind::Unsupported
                    ) =>
                {
                    p.feed = Feed::Closed {
                        retry: time::now() + RETRY,
                        link: Some(link),
                    };
                    return self.without_feed(p).await;
                }
                Err(e) => return Err(e),
            };
            let unknown = provider.with_seen(|s| {
                news.named
                    .iter()
                    .filter(|m| !s.is_current(m, self.folder))
                    .count()
            });
            if !mid && !is_listed && (news.more || unknown > SCREEN) {
                // We have been away for long. The feed is in no particular order, so new mail is
                // listed first. What the feed says about it is then known already.
                p.gap = Some(Stretch::since(p.top - LATE));
                self.fill_gap(&mut p).await?;
                if p.gap.is_some() {
                    self.report.more = true;
                    return Ok(());
                }
            }
            let skip = news.named.len() > FEW;
            let truth = provider
                .resolve(Lane::Background, self.folder, &news, skip)
                .await?;
            let more = news.more;
            p.feed = Feed::Open {
                link: news.link,
                since: time::now(),
                mid: more,
            };
            p = p.after(&truth.present);
            self.commit(&p, Finding { range: None, truth }).await?;
            if !more {
                break;
            }
            if self.is_over() {
                self.report.more = true;
                return Ok(());
            }
        }
        if time::now() - p.checked >= CHECK[usize::from(rank.min(1))] {
            p.checked = time::now();
            self.compare_newest(&mut p, 2 * SCREEN).await?;
        }
        Ok(())
    }

    async fn follow(&self, link: &str) -> Result<News> {
        match self
            .provider
            .follow(Lane::Background, link, SMALL_FEED)
            .await
        {
            // It will not get better by asking again.
            Err(Failure::Refused(p)) if p.is_not_understood() => Err(Error::state_expired(
                "Microsoft no longer accepts the link for changes",
            )),
            result => self.provider.weighed(self.folder, result),
        }
    }

    /// Lists new mail, newest first, until there is no gap or the time is over.
    async fn fill_gap(&mut self, p: &mut Progress) -> Result<()> {
        while let Some(gap) = p.gap.take() {
            let mut window = self
                .provider
                .window(Lane::Background, self.folder, &gap.at, None)
                .await?;
            p.gap = gap.after(window.next.as_ref(), window.messages.len());
            if window.next.is_none() {
                // Whether the end of the folder is to be believed is for others to judge.
                window.covers = None;
            }
            *p = p.clone().after(&window.messages);
            self.commit(p, Finding::of(window)).await?;
            if self.is_over() {
                break;
            }
        }
        Ok(())
    }

    /// Compares the newest messages with what the store has. Returns whether that reaches back to
    /// what was new the last time.
    async fn compare_newest(&mut self, p: &mut Progress, size: usize) -> Result<bool> {
        let lane = Lane::Background;
        let mut window = self
            .provider
            .glance(lane, self.folder, &Cursor::default(), size)
            .await?;
        let reaches = match (&window.next, window.covers) {
            (None, _) => true,
            (Some(_), Some((from, _))) => from <= p.top - LATE,
            (Some(_), None) => false,
        };
        if window.next.is_none() && window.covers.is_some() {
            let listed = window.messages.len() as u64;
            if !plausible(listed, self.provider.count(lane, self.folder).await?) {
                window.covers = None;
            }
        }
        if reaches {
            *p = p.clone().after(&window.messages);
        }
        let finding = self.compared(window).await?;
        self.commit(p, finding).await?;
        Ok(reaches)
    }

    async fn begin(&self) -> Result<News> {
        self.provider.weighed(
            self.folder,
            self.provider
                .begin(Lane::Background, self.folder, FIRST_FEED)
                .await,
        )
    }

    // ---- Without it ------------------------------------------------------------------------------

    async fn without_feed(&mut self, mut p: Progress) -> Result<()> {
        if let Feed::Closed { retry, link } = &mut p.feed
            && time::now() >= *retry
        {
            *retry = time::now() + RETRY;
            let again = match &link {
                Some(link) => self.follow(link).await,
                None => self.begin().await,
            };
            match (again, link.take()) {
                // The link has survived, and with it everything that was read since.
                (Ok(_), Some(link)) => {
                    p.feed = Feed::Open {
                        link,
                        since: time::now(),
                        mid: false,
                    };
                    self.report.more = true;
                    return self.commit(&p, Finding::default()).await;
                }
                // What we have was read without a link, so it has to be read again.
                (Ok(_), None) => {
                    return Err(Error::state_expired(
                        "Microsoft tells again what has changed",
                    ));
                }
                (Err(e), before) if is_refusal(&e) => *link = before,
                (Err(e), _) => return Err(e),
            }
        }
        // As in `changes`.
        let is_listed = p.gap.is_some();
        self.fill_gap(&mut p).await?;
        if p.gap.is_none() && !self.compare_newest(&mut p, SCREEN).await? && !is_listed {
            p.gap = Some(Stretch::since(p.top - LATE));
            self.fill_gap(&mut p).await?;
        }
        self.report.more = p.gap.is_some();
        Ok(())
    }

    /// Follows the feed through everything that is in the folder, to the link for changes, while the
    /// pass goes on. Never the end of the backfill.
    async fn open_feed(&mut self, mut p: Progress) -> Result<bool> {
        let provider = self.provider;
        loop {
            let Feed::Opening {
                link,
                named,
                failures,
            } = p.feed.clone()
            else {
                return Ok(false);
            };
            let ahead = async {
                match &p.pass {
                    Pass::At(cursor) if p.listed < AHEAD => provider
                        .window(Lane::Background, self.folder, cursor, None)
                        .await
                        .map(Some),
                    _ => Ok(None),
                }
            };
            let page = async {
                let size = (LARGE_FEED >> failures.min(4)).max(FIRST_FEED);
                provider.follow(Lane::Background, &link, size).await
            };
            let (page, ahead) = futures_util::future::join(page, ahead).await;
            let mut window = ahead?;
            if let Some(window) = &mut window {
                p.listed = p.listed.saturating_add(window.messages.len() as u64);
                if window.next.is_none() {
                    // The end of the folder is for the review to judge.
                    window.covers = None;
                }
                p.pass = window.next.clone().map_or(Pass::Done, Pass::At);
            }
            let (page, before, failures) = match provider.weighed(self.folder, page) {
                Ok(news) => (Some(news), named, failures),
                Err(e) => match self.reopen(e, failures).await {
                    Ok(news) => (news, 0, failures.saturating_add(1)),
                    Err(e) => {
                        // What was read meanwhile is worth keeping.
                        if let Some(window) = window {
                            self.commit(&p, Finding::of(window)).await?;
                        }
                        return Err(e);
                    }
                },
            };
            let mut undated = News::default();
            p.feed = match page {
                Some(mut news) => {
                    let named = before.saturating_add(news.named.len() as u64);
                    // No list by date will show these.
                    undated.named = std::mem::take(&mut news.named);
                    undated.named.retain(|m| m.received().is_none());
                    p.total = p.total.max(named);
                    if news.more {
                        Feed::Opening {
                            link: news.link,
                            named,
                            failures,
                        }
                    } else {
                        p.named = Some(named);
                        p.total = named;
                        p.review = p.read_so_far();
                        Feed::Open {
                            link: news.link,
                            since: time::now(),
                            mid: false,
                        }
                    }
                }
                None => Feed::Closed {
                    retry: time::now() + RETRY,
                    link: None,
                },
            };
            let truth = provider
                .resolve(Lane::Background, self.folder, &undated, true)
                .await?;
            let finding = window.map(Finding::of).unwrap_or_default().corrected(truth);
            self.commit(&p, finding).await?;
            self.ctx.progress(p.listed, Some(p.total.max(p.listed)));
            if self.is_over() || !matches!(p.feed, Feed::Opening { .. }) {
                return Ok(false);
            }
        }
    }

    /// The feed did not go on. Begins it again if that is the way. `None` if we do without.
    async fn reopen(&self, e: Error, failures: u8) -> Result<Option<News>> {
        let expired = e.kind == ErrorKind::StateExpired;
        // Too much at once, perhaps. The page gets smaller with every failure.
        let slow = e.kind == ErrorKind::Timeout;
        if !expired && !slow && !is_refusal(&e) {
            return Err(e);
        }
        // `weighed` has seen it fail often enough.
        if failures >= MAX_FAILURES || e.kind == ErrorKind::Unsupported {
            tracing::warn!(kind = ?e.kind, "giving up on the feed of changes of a folder for now");
            return Ok(None);
        }
        match self.begin().await {
            Ok(news) => Ok(Some(news)),
            Err(e) if is_refusal(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Reads the folder from where the last call stopped. Returns whether that was the end.
    async fn pass(&mut self, mut p: Progress) -> Result<bool> {
        while let Some(review) = p.review.take() {
            let lane = Lane::Background;
            let mut window = self
                .provider
                .glance(lane, self.folder, &review.at, REVIEW)
                .await?;
            let listed = review.listed.saturating_add(window.messages.len() as u64);
            if window.next.is_none() && !self.is_the_end(&mut p, listed).await? {
                window.covers = None;
                if p.doubts > 0 {
                    p.review = Some(review);
                    self.commit(&p, Finding::default()).await?;
                    return Ok(false);
                }
            }
            p.review = review.after(window.next.as_ref(), window.messages.len());
            let finding = self.compared(window).await?;
            self.commit(&p, finding).await?;
            if self.is_over() {
                return Ok(p.review.is_none() && p.pass == Pass::Done);
            }
        }
        self.go_on(p).await
    }

    async fn go_on(&mut self, mut p: Progress) -> Result<bool> {
        let provider = self.provider;
        let Pass::At(cursor) = p.pass.clone() else {
            return Ok(true);
        };
        let oldest = self.ctx.oldest_wanted();
        let mut window = provider
            .window(Lane::Background, self.folder, &cursor, None)
            .await?;
        loop {
            let listed = p.listed.saturating_add(window.messages.len() as u64);
            if window.next.is_none() && !self.is_the_end(&mut p, listed).await? {
                window.covers = None;
                if p.doubts > 0 {
                    self.commit(&p, Finding::of(window)).await?;
                    return Ok(false);
                }
            }
            p.listed = listed;
            let wanted = |c: &Cursor| oldest.is_none_or(|o| c.before.is_none_or(|b| b > o));
            let next = window.next.clone().filter(wanted);
            p.pass = next.clone().map_or(Pass::Done, Pass::At);
            let go_on = next.filter(|_| !self.is_over());
            // The next one is on its way while the store writes.
            let ahead = async {
                match &go_on {
                    Some(cursor) => provider
                        .window(Lane::Background, self.folder, cursor, None)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            };
            let store = self.commit(&p, Finding::of(std::mem::take(&mut window)));
            let (stored, ahead) = futures_util::future::join(store, ahead).await;
            stored?;
            self.ctx.progress(p.listed, Some(p.total.max(p.listed)));
            match ahead? {
                Some(next) => window = next,
                None => return Ok(p.pass == Pass::Done),
            }
        }
    }

    /// Whether a list that ends after so many messages has reached the end of the folder. If not,
    /// it is asked for again, and after some attempts we go on without having compared.
    async fn is_the_end(&self, p: &mut Progress, listed: u64) -> Result<bool> {
        let count = self.provider.count(Lane::Background, self.folder).await?;
        // The deleted ones can be appointments for the most part, which count but are never listed.
        // The feed does not know them either, and names every message.
        let confirmed = p
            .named
            .is_some_and(|named| listed > 0 && named <= listed + listed / 10 + 5);
        if plausible(listed, count) || confirmed {
            p.doubts = 0;
            return Ok(true);
        }
        tracing::warn!(
            listed,
            count,
            "the list of messages is shorter than it should be"
        );
        p.doubts = if p.doubts < MAX_DOUBTS {
            p.doubts + 1
        } else {
            0
        };
        Ok(false)
    }
}

impl Progress {
    /// What the pass has read until now, if anything.
    fn read_so_far(&mut self) -> Option<Stretch> {
        match &mut self.pass {
            Pass::At(cursor) => {
                // A second of which a part was read before is read again.
                cursor.within = None;
                cursor.before.map(Stretch::since)
            }
            Pass::Done => Some(Stretch::since(Timestamp::MIN)),
        }
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_in_the_future_does_not_hide_new_mail() {
        let p = Progress {
            feed: Feed::Closed {
                retry: 0,
                link: None,
            },
            pass: Pass::Done,
            top: 5,
            gap: None,
            review: None,
            total: 0,
            named: None,
            listed: 0,
            doubts: 0,
            checked: 0,
        };
        let m: Message =
            serde_json::from_str(r#"{"id":"a","receivedDateTime":"2999-01-01T00:00:00Z"}"#)
                .unwrap();
        let top = p.clone().after(&[m]).top;
        assert!(top <= time::now() && top > 5);
        assert_eq!(p.after(&[]).top, 5);
    }

    #[test]
    fn the_inbox_comes_first() {
        let (inbox, other) = (scope("A", Some(MailboxRole::Inbox)), scope("B", None));
        assert_eq!((inbox.rank, other.rank), (0, 2));
        assert!(inbox.poll < other.poll);
    }
}
