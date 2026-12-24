//! Trying alternatives at the same time without losing sight of which is better.

use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{collections::BTreeSet, future::Future, time::Duration};
use tokio::time::{Instant, sleep_until};

/// Runs `options`, the best first, until one succeeds. The next one starts as soon as one has failed
/// or none has finished for `head_start`. After a success the better ones that are still running get
/// `patience` to succeed as well.
///
/// Servers that do not answer at all are what makes this necessary: waiting for one after the other
/// would take a minute.
pub(crate) async fn best_of<T, F>(
    options: Vec<F>,
    head_start: Duration,
    patience: Duration,
) -> Option<T>
where
    F: Future<Output = Option<T>>,
{
    let mut waiting = options.into_iter().enumerate();
    let mut running = FuturesUnordered::new();
    let mut better = BTreeSet::new();
    let mut best: Option<(usize, T)> = None;
    let mut exhausted = false;
    let mut next = Instant::now();
    let mut end = next;
    loop {
        if let Some((found, _)) = &best
            && better.first().is_none_or(|i| i > found)
        {
            break;
        }
        tokio::select! {
            biased;
            Some((i, result)) = running.next() => {
                better.remove(&i);
                match result {
                    None => next = Instant::now(),
                    Some(t) => {
                        if best.is_none() {
                            end = Instant::now() + patience;
                        }
                        if best.as_ref().is_none_or(|(b, _)| i < *b) {
                            best = Some((i, t));
                        }
                    }
                }
            }
            () = sleep_until(next), if best.is_none() && !exhausted => match waiting.next() {
                None => exhausted = true,
                Some((i, option)) => {
                    better.insert(i);
                    running.push(async move { (i, option.await) });
                    next = Instant::now() + head_start;
                }
            },
            () = sleep_until(end), if best.is_some() => break,
            else => break,
        }
    }
    best.map(|(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        pin::Pin,
        sync::{Arc, Mutex},
    };
    use tokio::time::sleep;

    const MS: Duration = Duration::from_millis(1);

    type Option_ = Pin<Box<dyn Future<Output = Option<usize>>>>;

    /// Each option ends after so many milliseconds, with success or not. Returns the winner, how
    /// long it took, and which were started.
    async fn race(options: &[(u32, bool)]) -> (Option<usize>, Duration, Vec<usize>) {
        let started = Arc::new(Mutex::new(Vec::new()));
        let options = options.iter().enumerate().map(|(i, &(ms, good))| {
            let started = started.clone();
            Box::pin(async move {
                started.lock().unwrap().push(i);
                sleep(MS * ms).await;
                good.then_some(i)
            }) as Option_
        });
        let begin = Instant::now();
        let winner = best_of(options.collect(), MS * 100, MS * 50).await;
        let started = started.lock().unwrap().clone();
        (winner, begin.elapsed(), started)
    }

    #[tokio::test(start_paused = true)]
    async fn the_best_one_wins_without_starting_the_others() {
        assert_eq!(
            race(&[(80, true), (1, true)]).await,
            (Some(0), MS * 80, vec![0])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn failures_lead_to_the_next_at_once() {
        assert_eq!(
            race(&[(5, false), (5, false), (5, true)]).await,
            (Some(2), MS * 15, vec![0, 1, 2])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_hangs_costs_its_head_start_and_some_patience() {
        assert_eq!(
            race(&[(60_000, true), (10, true)]).await,
            (Some(1), MS * 160, vec![0, 1])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_better_one_that_is_a_little_late_still_wins() {
        assert_eq!(
            race(&[(140, true), (10, true)]).await,
            (Some(0), MS * 140, vec![0, 1])
        );
        // It may also fail, and then nothing is left to wait for.
        assert_eq!(
            race(&[(140, false), (10, true)]).await,
            (Some(1), MS * 140, vec![0, 1])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_works() {
        assert_eq!(race(&[]).await, (None, Duration::ZERO, vec![]));
        assert_eq!(
            race(&[(1, false), (300, false)]).await,
            (None, MS * 301, vec![0, 1])
        );
    }
}
