//! Tells everyone who listens what has changed.

use pr_types::api::AppEvent;
use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// How much is kept for the first one who listens. The interface reads everything anew when it starts,
/// so what matters is what the user is to be notified of.
const KEPT: usize = 300;

/// Without a limit on purpose, once somebody listens: events are few and small, and losing one would
/// leave something wrong on the screen until the next click.
#[derive(Default)]
pub(crate) struct Bus(Mutex<Audience>, Mutex<Vec<UnboundedSender<AppEvent>>>);

enum Audience {
    /// Work begins before the program around the engine is ready to listen. This is what was said.
    NotThereYet(VecDeque<AppEvent>),
    Listening(Vec<UnboundedSender<AppEvent>>),
}

impl Default for Audience {
    fn default() -> Self {
        Self::NotThereYet(VecDeque::new())
    }
}

impl Bus {
    fn lock(&self) -> MutexGuard<'_, Audience> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Everything from now on. The first one also hears what was said before.
    pub fn subscribe(&self) -> Events {
        let (tx, rx) = unbounded_channel();
        let mut audience = self.lock();
        match &mut *audience {
            Audience::Listening(all) => all.push(tx),
            Audience::NotThereYet(said) => {
                for e in said.drain(..) {
                    // It cannot fail: the other end is still here.
                    let _ = tx.send(e);
                }
                *audience = Audience::Listening(vec![tx]);
            }
        }
        Events(rx)
    }

    /// Everything from now on, for a part of the engine itself. It listens from the first moment, and takes
    /// nothing away from the first one outside.
    pub fn overhear(&self) -> Events {
        let (tx, rx) = unbounded_channel();
        self.1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx);
        Events(rx)
    }

    pub fn send(&self, event: AppEvent) {
        self.1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|tx| tx.send(event.clone()).is_ok());
        match &mut *self.lock() {
            Audience::Listening(all) => all.retain(|tx| tx.send(event.clone()).is_ok()),
            Audience::NotThereYet(said) => {
                if said.len() >= KEPT {
                    let is_less_important = |e: &AppEvent| !matches!(e, AppEvent::Notify { .. });
                    said.remove(said.iter().position(is_less_important).unwrap_or(0));
                }
                said.push_back(event);
            }
        }
    }
}

/// From [`Engine::events`](crate::Engine::events).
pub struct Events(UnboundedReceiver<AppEvent>);

impl Events {
    /// The next event, or `None` when the engine is gone. Can be used in `select!`.
    pub async fn next(&mut self) -> Option<AppEvent> {
        self.0.recv().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::MessageId;
    use pr_types::api::NotifyKind;

    fn body_ready(n: i64) -> AppEvent {
        AppEvent::BodyReady {
            message_id: MessageId(n),
        }
    }
    fn notify(more: u32) -> AppEvent {
        AppEvent::Notify {
            kind: NotifyKind::SnoozeEnded,
            account_id: pr_types::AccountId(1),
            thread_id: pr_types::ThreadId(1),
            title: "Ann".into(),
            body: "Trip".into(),
            more,
            sound: false,
        }
    }
    fn heard(events: &mut Events) -> Vec<AppEvent> {
        std::iter::from_fn(|| events.0.try_recv().ok()).collect()
    }

    #[test]
    fn whoever_listens_first_hears_what_was_said_before() {
        let bus = Bus::default();
        bus.send(notify(0));
        bus.send(body_ready(1));
        let mut first = bus.subscribe();
        bus.send(body_ready(2));
        let mut second = bus.subscribe();
        bus.send(body_ready(3));
        assert_eq!(
            heard(&mut first),
            [notify(0), body_ready(1), body_ready(2), body_ready(3)]
        );
        assert_eq!(heard(&mut second), [body_ready(3)]);
        // The window was closed and is opened again. It reads everything anew.
        drop((first, second));
        bus.send(body_ready(4));
        assert_eq!(heard(&mut bus.subscribe()), []);
    }

    #[test]
    fn a_part_of_the_engine_takes_nothing_away_from_the_one_outside() {
        let bus = Bus::default();
        bus.send(notify(0));
        let mut part = bus.overhear();
        bus.send(notify(1));
        let mut first = bus.subscribe();
        bus.send(notify(2));
        assert_eq!(heard(&mut part), [notify(1), notify(2)]);
        assert_eq!(heard(&mut first), [notify(0), notify(1), notify(2)]);
    }

    #[test]
    fn as_long_as_nobody_listens_notifications_are_kept_before_anything_else() {
        let bus = Bus::default();
        for n in 0..5000 {
            match n {
                7 | 2000 => bus.send(notify(n)),
                _ => bus.send(body_ready(i64::from(n))),
            }
        }
        let all = heard(&mut bus.subscribe());
        assert_eq!(all.len(), KEPT);
        assert_eq!((&all[0], &all[1]), (&notify(7), &notify(2000)));
        let last = 5000 - (KEPT as i64 - 2);
        assert!(
            all[2..].iter().cloned().eq((last..5000).map(body_ready)),
            "the oldest are gone, the rest is in order"
        );

        // Too many of them are no reason to grow either.
        let bus = Bus::default();
        (0..1000).for_each(|n| bus.send(notify(n)));
        assert_eq!(heard(&mut bus.subscribe()).last(), Some(&notify(999)));
    }
}
