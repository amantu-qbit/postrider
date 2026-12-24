//! Random histories, checked against a model of the server and of what the user wants.
//!
//! `PR_STORE_SEEDS` is the number of histories, or a range such as `500..900`; `PR_STORE_SEED` is a
//! single one to repeat.

pub(crate) mod desk;
mod server;
mod world;
mod writer;

use crate::testing::block_on;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use world::World;

/// Steps between two moments at which everything comes to rest, and how often that happens.
const STEPS: usize = 40;
const ROUNDS: usize = 3;

/// Between a history and what was wrong in the end.
const CAUSE: &str = "\n=> ";

fn seeds(usual: u64) -> std::ops::Range<u64> {
    let var = |name| std::env::var(name).ok();
    let number = |s: &str| s.parse::<u64>().expect("a number");
    if let Some(one) = var("PR_STORE_SEED") {
        return number(&one)..number(&one) + 1;
    }
    match var("PR_STORE_SEEDS") {
        Some(s) => s
            .split_once("..")
            .map_or_else(|| 0..number(&s), |(a, b)| number(a)..number(b)),
        None => 0..usual,
    }
}

/// What was wrong, without how it came to that.
fn brief(e: &str) -> &str {
    e.split_once(CAUSE)
        .map_or(e, |(_, e)| e)
        .lines()
        .next()
        .unwrap_or("")
}

/// Returns what went wrong, and how it came to that.
async fn history(seed: u64, choosy: bool) -> Result<(), String> {
    let mut w = World::new(seed, choosy).await?;
    let result: Result<(), String> = async {
        for _ in 0..ROUNDS {
            for _ in 0..STEPS {
                w.step().await?;
            }
            w.rest().await?;
        }
        Ok(())
    }
    .await;
    if let Err(e) = result {
        let dump = w.dump(&e).await;
        return Err(format!("{}{CAUSE}{e}\n{dump}", w.log.join("\n")));
    }
    w.end().await;
    Ok(())
}

#[test]
fn the_store_agrees_with_the_server_and_the_user() {
    try_all(seeds(150), false);
}

#[test]
fn what_is_not_kept_does_not_get_in_the_way_of_the_rest() {
    try_all(seeds(100), true);
}

fn try_all(seeds: std::ops::Range<u64>, choosy: bool) {
    let (next, failures) = (AtomicU64::new(seeds.start), Mutex::new(Vec::new()));
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if !seeds.contains(&seed) || failures.lock().unwrap().len() > 20 {
                        return;
                    }
                    let result = catch_unwind(AssertUnwindSafe(|| block_on(history(seed, choosy))));
                    if let Err(e) = result.unwrap_or_else(|_| Err("panic, see above".into())) {
                        eprintln!("seed {seed}: {}", brief(&e));
                        failures.lock().unwrap().push((seed, e));
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    failures.sort_by_key(|(_, e)| e.len());
    if let Some((seed, e)) = failures.first() {
        let all: Vec<String> = failures
            .iter()
            .map(|(s, e)| format!("{s}: {}", brief(e)))
            .collect();
        panic!(
            "{e}\n\nPR_STORE_SEED={seed} repeats this. All that failed:\n{}",
            all.join("\n")
        );
    }
}
