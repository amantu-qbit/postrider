//! What encrypted messages are about, for those who only see the list.
//!
//! The subject can be inside the encryption, and then a list would say no more than `...` about each of these
//! messages. Whenever one was opened, the store notes what it is about. Those on the screen that nobody has opened
//! yet are looked into in the background, one after the other, and each once as long as there is no other key.

use super::decoded::{self, Decoded};
use super::latest::Era;
use crate::session::Session;
use pr_store::{StoredMessage, says_nothing};
use pr_types::api::ThreadRow;
use pr_types::{MessageId, Result, ThreadId};
use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Larger ones take too much time and memory for something that nobody has asked for.
const LARGEST: u64 = 5 << 20;

#[derive(Default)]
pub(super) struct Sealed {
    state: Mutex<State>,
    /// Held while something is noted, and while all of it is forgotten.
    notes: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct State {
    waiting: BTreeSet<ThreadId>,
    /// These do not have to be opened again for this, whatever came of it.
    seen: HashSet<MessageId>,
    busy: bool,
}

impl Sealed {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// With other keys, others can be opened.
    pub fn start_again(&self) {
        self.lock().seen.clear();
    }

    #[cfg(test)]
    pub fn seen(&self) -> usize {
        self.lock().seen.len()
    }
}

/// These rows are on the screen. Messages whose text is still on its way are left out: when it arrives, the list is
/// read again.
pub(crate) fn look_into(s: &Arc<Session>, rows: &[ThreadRow]) {
    let closed = rows
        .iter()
        .filter(|r| r.encrypted && says_nothing(&r.subject));
    let closed: Vec<ThreadId> = closed.map(|r| r.id).collect();
    if closed.is_empty() {
        return;
    }
    let is_busy = {
        let mut state = s.reading.sealed.lock();
        state.waiting.extend(closed);
        std::mem::replace(&mut state.busy, true)
    };
    if !is_busy {
        let work = Work {
            session: s.clone(),
            on_duty: true,
        };
        s.tasks.spawn(async move { work.run().await });
    }
}

struct Work {
    session: Arc<Session>,
    on_duty: bool,
}

/// However it ends, the next list begins with it again.
impl Drop for Work {
    fn drop(&mut self) {
        if self.on_duty {
            self.session.reading.sealed.lock().busy = false;
        }
    }
}

impl Work {
    async fn run(mut self) {
        let s = self.session.clone();
        loop {
            let threads: Vec<ThreadId> = {
                let mut state = s.reading.sealed.lock();
                if state.waiting.is_empty() {
                    // Under the lock, or what comes right now would be left lying.
                    (state.busy, self.on_duty) = (false, false);
                    return;
                }
                std::mem::take(&mut state.waiting).into_iter().collect()
            };
            let closed = match s.store.sealed(threads).await {
                Ok(closed) => closed,
                Err(e) => {
                    tracing::warn!(kind = ?e.kind, "encrypted messages could not be found");
                    continue;
                }
            };
            for (_, messages) in closed {
                for id in messages {
                    let is_new = s.reading.sealed.lock().seen.insert(id);
                    if is_new && open(&s, id).await.is_ok_and(|subject| subject.is_some()) {
                        break;
                    }
                }
            }
        }
    }
}

async fn open(s: &Arc<Session>, id: MessageId) -> Result<Option<String>> {
    if s.store.message(id).await?.size > LARGEST {
        return Ok(None);
    }
    Ok(decoded::pass(s, id).await?.protected_subject.clone())
}

/// The message was opened, which began in this `era`. From now on lists and the search know what it is about.
pub(super) fn note(s: &Arc<Session>, m: &StoredMessage, d: &Decoded, era: Era) {
    let Some(subject) = d.protected_subject.clone().filter(|_| d.is_private()) else {
        return;
    };
    if m.inner_subject.as_ref() == Some(&subject) {
        return;
    }
    let (session, id) = (s.clone(), m.id);
    s.tasks.spawn(async move {
        let _turn = session.reading.sealed.notes.lock().await;
        if session.reading.recent.era() != era {
            // The key may be gone by now.
            return;
        }
        match session.store.set_inner_subject(id, &subject).await {
            Ok(changes) => session.tell(changes),
            Err(e) => tracing::warn!(kind = ?e.kind, "what a message is about could not be noted"),
        }
    });
}

/// A private key was deleted. What it has protected can only be read by whoever has another copy of it, and that
/// goes for the subjects, too. The others are found out once more.
pub(crate) async fn forget_subjects(s: &Arc<Session>) -> Result<()> {
    let _turn = s.reading.sealed.notes.lock().await;
    while let Some(changes) = s.store.forget_inner_subjects().await? {
        s.tell(changes);
    }
    s.reading.sealed.start_again();
    Ok(())
}
