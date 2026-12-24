//! What may be under way at once.
//!
//! The server names a limit for requests (RFC 8620, 2). Stalwart applies it to uploads and
//! downloads as well, so all of them count. Within the limit, what the user waits for does not wait
//! for what happens in the background, and questions that are answered in a moment do not wait for
//! transfers that can take minutes.

use pr_types::{Error, Priority, Result};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// From this limit on there is room for a transfer of each kind next to the requests. With less,
/// transfers are not counted, as the RFC has it.
const ROOM_FOR_ALL: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Traffic {
    /// To the API.
    Request(Priority),
    Download(Priority),
    Upload,
}

type Lane = Arc<Semaphore>;

/// Those who wait in a lane are served in the order in which they came.
pub(crate) struct Lanes {
    /// Everything that counts.
    all: Lane,
    /// The transfers among it. One place is never theirs.
    transfers: Lane,
    interactive: [Lane; 2],
    background: [Lane; 2],
    uploads: Lane,
    allowed: (usize, usize),
}

/// The right to go on, until it is dropped.
pub(crate) struct Pass(
    #[expect(dead_code, reason = "its end matters")] [Option<OwnedSemaphorePermit>; 3],
);

impl Lanes {
    /// `requests` and `uploads` are the limits of the server.
    pub fn new(requests: usize, uploads: usize) -> Self {
        let lane = |permits: usize| Arc::new(Semaphore::new(permits.max(1)));
        let half = requests / 2;
        let others = requests.saturating_sub(1);
        let interactive = lane(requests.saturating_sub(half));
        let background = match half {
            // One for everybody.
            0 => interactive.clone(),
            _ => lane(half),
        };
        let some = if requests > ROOM_FOR_ALL { 2 } else { 1 };
        Self {
            all: lane(requests),
            transfers: lane(others),
            interactive: [interactive, lane(others.min(4))],
            background: [background, lane(some)],
            uploads: lane(uploads.min(some)),
            allowed: (requests, uploads),
        }
    }

    /// Whether these are the lanes for these limits.
    pub fn suit(&self, requests: usize, uploads: usize) -> bool {
        self.allowed == (requests, uploads)
    }

    /// Waits for its turn. All enter the lanes in the same order, so nobody waits for somebody who
    /// waits for them.
    pub async fn enter(&self, traffic: Traffic) -> Result<Pass> {
        let of = |priority: Priority| match priority {
            Priority::Interactive => &self.interactive,
            Priority::Background => &self.background,
        };
        let (own, is_transfer) = match traffic {
            Traffic::Request(priority) => (&of(priority)[0], false),
            Traffic::Download(priority) => (&of(priority)[1], true),
            Traffic::Upload => (&self.uploads, true),
        };
        let counts = !is_transfer || self.allowed.0 >= ROOM_FOR_ALL;
        let own = Some(wait_in(own).await?);
        let transfer = if is_transfer && counts {
            Some(wait_in(&self.transfers).await?)
        } else {
            None
        };
        let any = if counts {
            Some(wait_in(&self.all).await?)
        } else {
            None
        };
        Ok(Pass([own, transfer, any]))
    }
}

async fn wait_in(lane: &Lane) -> Result<OwnedSemaphorePermit> {
    lane.clone()
        .acquire_owned()
        .await
        .map_err(|_| Error::internal("The client was closed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Priority::{Background, Interactive};
    use Traffic::{Download, Request, Upload};
    use futures_util::FutureExt;

    const ALL: [Traffic; 5] = [
        Upload,
        Download(Background),
        Request(Background),
        Download(Interactive),
        Request(Interactive),
    ];

    /// Lets as many in as there is room for.
    fn fill(lanes: &Lanes, traffic: Traffic) -> Vec<Pass> {
        std::iter::from_fn(|| lanes.enter(traffic).now_or_never())
            .map(Result::unwrap)
            .take(100)
            .collect()
    }

    #[test]
    fn the_limit_holds_whoever_comes_first() {
        for requests in ROOM_FOR_ALL..=8 {
            for first in ALL {
                let lanes = Lanes::new(requests, 4);
                let mut inside = fill(&lanes, first);
                assert!(!inside.is_empty());
                ALL.iter().for_each(|t| inside.extend(fill(&lanes, *t)));
                assert_eq!(inside.len(), requests, "{first:?}");
            }
        }
        // With less, transfers are left out of the account.
        for requests in 1..ROOM_FOR_ALL {
            let lanes = Lanes::new(requests, 4);
            let _transfers =
                [Upload, Download(Background), Download(Interactive)].map(|t| fill(&lanes, t));
            let inside = [Request(Background), Request(Interactive)].map(|t| fill(&lanes, t));
            assert_eq!(inside.iter().map(Vec::len).sum::<usize>(), requests);
        }
    }

    #[test]
    fn what_the_user_waits_for_comes_first() {
        for requests in 2..=8 {
            for wanted in [Request(Interactive), Download(Interactive)] {
                let lanes = Lanes::new(requests, 4);
                let _bulk = [Request(Background), Download(Background)].map(|t| fill(&lanes, t));
                assert!(!fill(&lanes, wanted).is_empty(), "{wanted:?} of {requests}");
            }
        }
    }

    #[test]
    fn transfers_never_take_the_last_place() {
        for requests in 1..=8 {
            for wanted in [Request(Interactive), Request(Background)] {
                let lanes = Lanes::new(requests, 4);
                let _transfers =
                    [Download(Interactive), Upload, Download(Background)].map(|t| fill(&lanes, t));
                assert!(!fill(&lanes, wanted).is_empty(), "{wanted:?} of {requests}");
            }
        }
    }

    #[test]
    fn places_are_given_back() {
        let lanes = Lanes::new(4, 4);
        for _ in 0..3 {
            for traffic in ALL {
                assert!(!fill(&lanes, traffic).is_empty());
            }
            // Whoever stops waiting takes nothing along.
            let _inside = ALL.map(|t| fill(&lanes, t));
            assert!(ALL.iter().all(|t| fill(&lanes, *t).is_empty()));
        }
        assert!(lanes.suit(4, 4) && !lanes.suit(4, 3));
    }
}
