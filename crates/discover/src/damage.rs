//! For tests: what becomes of a text on a bad day, or in bad hands.
//!
//! `POSTRIDER_ROUNDS` sets how many damaged texts each test looks at.

use rand::{RngExt, SeedableRng, rngs::StdRng};

/// What is likely to be handled wrongly.
const NASTY: [&[u8]; 24] = [
    b"\0",
    b"\r\n",
    b"\"",
    b"'",
    b"<",
    b">",
    b"&",
    b"&#0;",
    b"%",
    b"%EMAILADDRESS%",
    b"{",
    b"}",
    b"[",
    b",",
    b"\\",
    b"=",
    b".",
    b"@",
    b"-1",
    b"99999999999999999999",
    b"NaN",
    b"null",
    b"\xef\xbb\xbf",
    b"\xff",
];

/// Copies of the samples, each damaged in a few places.
pub(crate) fn damaged(samples: &[&str]) -> impl Iterator<Item = Vec<u8>> {
    let seed: u64 = rand::rng().random();
    // Shown if the test fails.
    println!("seed {seed}");
    let mut rng = StdRng::seed_from_u64(seed);
    let rounds = std::env::var("POSTRIDER_ROUNDS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(2000);
    (0..rounds).map(move |_| {
        let mut text = samples[rng.random_range(0..samples.len())]
            .as_bytes()
            .to_vec();
        for _ in 0..rng.random_range(1..5) {
            hurt(&mut rng, &mut text);
        }
        text
    })
}

fn hurt(rng: &mut StdRng, text: &mut Vec<u8>) {
    let at = rng.random_range(0..=text.len());
    let end = (at + rng.random_range(0..20)).min(text.len());
    match rng.random_range(0..12) {
        0 => text.truncate(at),
        1 | 2 => drop(text.drain(at..end)),
        3 | 4 => {
            let piece = text[at..end].to_vec();
            let to = rng.random_range(0..=text.len());
            text.splice(to..to, piece);
        }
        5 | 6 => {
            if let Some(byte) = text.get_mut(at) {
                *byte = rng.random();
            }
        }
        7 => {
            let nasty = NASTY[rng.random_range(0..NASTY.len())];
            text.splice(at..end, nasty.iter().copied());
        }
        _ => {
            let nasty = NASTY[rng.random_range(0..NASTY.len())];
            text.splice(at..at, nasty.iter().copied());
        }
    }
}
