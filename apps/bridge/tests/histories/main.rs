//! Random histories with real servers.
//!
//! A user, another device, the network and a program that is killed again and again do something to the same
//! mailbox. When everything has calmed down, both sides have to have the same mail: every letter exactly
//! once, where its last owner has put it, with the flags that they have given it and with its own text. Whatever
//! the user has sent has arrived once, and nothing that was taken back.
//!
//! What happens depends on a seed, when it happens on the computer. So a seed that failed is likely to fail
//! again, but not certain to.
//!
//! * `HISTORIES=100 cargo test -p pr-bridge --test histories` runs more of them on each server,
//!   `HISTORIES=300..400` others, and `HISTORY=full:17` or `minimal:3` or `jmap:8` repeats one and tells its
//!   story.
//! * `HISTORY_SERVERS=full,jmap`, `HISTORY_STEPS=200`, `HISTORY_JOBS=3` (at the same time) and
//!   `HISTORY_KEEP=1` (the data and the log of the program are left) are for the rest.

mod dice;
mod program;
mod sides;
mod world;

use pr_testbed::{Server, Testbed};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::time::Instant;
use world::World;

const SERVERS: [(&str, Server); 3] = [
    ("full", Server::Full),
    ("minimal", Server::Minimal),
    ("jmap", Server::Stalwart),
];

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn number(name: &str, default: usize) -> usize {
    setting(name).map_or(default, |v| {
        v.parse().unwrap_or_else(|_| panic!("{name} is a number"))
    })
}

fn seeds() -> std::ops::Range<u64> {
    let Some(text) = setting("HISTORIES") else {
        return 0..1;
    };
    let read = |s: &str| s.parse().expect("HISTORIES is a number or a range");
    match text.split_once("..") {
        Some((from, to)) => read(from)..read(to),
        None => 0..read(&text),
    }
}

/// Returns what went wrong, with the story.
fn run(tb: &Testbed, server: Server, seed: u64, steps: usize) -> Result<String, String> {
    let mut world = World::new(tb, server, seed);
    let ended = catch_unwind(AssertUnwindSafe(|| {
        for _ in 0..steps {
            world.step();
        }
        world.calm();
        if world.settle_doubts() {
            world.calm();
        }
        world.check();
    }));
    if let Err(e) = ended {
        let text = e
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned()));
        world.problems.push(format!(
            "this stopped the test: {}",
            text.unwrap_or_default()
        ));
    }
    let story = world.story.join("\n");
    if world.problems.is_empty() {
        tb.remove(&world.user);
        tb.remove(&world.reader);
        return Ok(story);
    }
    let problems = world.problems.join("\n* ");
    // What is left of the program tells more than the story.
    let kept = std::env::temp_dir().join(format!("pr-history-failed-{}", world.user.local()));
    if world.program.is_running() {
        world.program.kill();
    }
    let _ = std::fs::rename(&world.program.dir, &kept);
    Err(format!(
        "{story}\n\nThis is wrong:\n* {problems}\n\nThe data is in {}",
        kept.display()
    ))
}

#[test]
fn both_sides_have_the_same_mail_in_the_end() {
    let Some(tb) = Testbed::get() else { return };
    let steps = number("HISTORY_STEPS", 40);
    if let Some(one) = setting("HISTORY") {
        let (name, seed) = one
            .split_once(':')
            .expect("HISTORY is a server and a seed, such as full:17");
        let server = SERVERS
            .iter()
            .find(|s| s.0 == name)
            .expect("full, minimal or jmap")
            .1;
        let story = run(&tb, server, seed.parse().unwrap(), steps);
        println!("{}", story.as_ref().unwrap_or_else(|e| e));
        assert!(story.is_ok());
        return;
    }
    let names = setting("HISTORY_SERVERS").unwrap_or_else(|| "full,minimal,jmap".into());
    let wanted: Vec<_> = SERVERS
        .iter()
        .filter(|s| names.split(',').any(|n| n == s.0))
        .collect();
    let all: VecDeque<_> = seeds()
        .flat_map(|seed| wanted.iter().map(move |s| (s.0, s.1, seed)))
        .collect();
    let (all, failed) = (Mutex::new(all), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..number("HISTORY_JOBS", 3) {
            s.spawn(|| {
                loop {
                    let Some((name, server, seed)) = all.lock().unwrap().pop_front() else {
                        return;
                    };
                    let start = Instant::now();
                    let ended = run(&tb, server, seed, steps);
                    let took = start.elapsed().as_secs_f64();
                    println!(
                        "{name}:{seed} {} after {took:.1} s",
                        if ended.is_ok() { "is good" } else { "FAILED" }
                    );
                    if let Err(story) = ended {
                        println!("{story}\n");
                        failed.lock().unwrap().push(format!("{name}:{seed}"));
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "these histories went wrong: {failed:?}");
}
