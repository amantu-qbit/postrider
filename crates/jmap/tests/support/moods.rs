//! A server with bad days: small limits, and calls that fail now and then in all the ways the
//! standards describe.

use super::dice::Dice;
use super::front::{Instead, Looks};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, MutexGuard};

/// Nobody may repeat this in an error message.
pub const WORDS: &str = "words of the server";

#[derive(Clone)]
pub struct Moods(Arc<Mutex<Mood>>);

struct Mood {
    dice: Dice,
    /// How likely a call fails.
    percent: usize,
    failures: Vec<String>,
}

impl Moods {
    pub fn new(seed: u64) -> Self {
        Self(Arc::new(Mutex::new(Mood {
            dice: Dice::new(seed ^ 0x5eed),
            percent: 0,
            failures: Vec::new(),
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Mood> {
        self.0.lock().unwrap()
    }

    pub fn set(&self, percent: usize) {
        self.lock().percent = percent;
    }

    /// What has gone wrong since the last time somebody asked.
    pub fn failures(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().failures)
    }

    /// The limits and the failures.
    pub fn looks(&self) -> Looks {
        let pick = |from: &[u64]| self.lock().dice.pick(from).unwrap();
        let limits = json!({
            "maxObjectsInGet": pick(&[6, 40, 500]),
            "maxObjectsInSet": pick(&[1, 5, 500]),
            "maxCallsInRequest": pick(&[1, 3, 4, 16]),
            "maxSizeRequest": pick(&[2500, 10_000, 10_000_000]),
            "maxConcurrentRequests": pick(&[1, 2, 4]),
            "maxConcurrentUpload": pick(&[1, 4]),
        });
        // The one that a server announces nowhere.
        let longest_list = pick(&[4, 60, 5000]);
        self.lock()
            .failures
            .push(format!("limits: {limits}, lists of {longest_list}"));
        let moods = self.clone();
        let rule = move |method: &str, arguments: &mut Value| {
            if method == "Email/query" {
                arguments["limit"] = arguments["limit"]
                    .as_u64()
                    .unwrap_or(u64::MAX)
                    .min(longest_list)
                    .into();
            }
            moods.lock().fail(method)
        };
        Looks {
            rule: Mutex::new(Box::new(rule)),
            ..Looks::limited(limits)
        }
    }
}

impl Mood {
    fn fail(&mut self, method: &str) -> Option<Instead> {
        if !self.dice.chance(self.percent) {
            return None;
        }
        let page = || json!(format!("<html>{WORDS}</html>"));
        let error =
            |kind: &str| Instead::Answer("error", json!({ "type": kind, "description": WORDS }));
        let limit = |name: &str| {
            let problem = json!({ "type": "urn:ietf:params:jmap:error:limit", "limit": name, "detail": WORDS });
            Instead::Http(400, "application/problem+json", problem)
        };
        let roll = self.dice.below(15);
        let instead = match roll {
            0 => Instead::Http(429, "text/html", page()),
            1 => Instead::Http(503, "text/html", page()),
            2 => Instead::Http(500, "application/json", json!({ "error": WORDS })),
            3 => Instead::Http(502, "text/html", page()),
            4 => limit("maxConcurrentRequests"),
            5 => limit("maxSizeRequest"),
            6 | 7 => Instead::Lost,
            8 => error("serverUnavailable"),
            9 => error("serverFail"),
            10 => error("rateLimit"),
            11 => error("notInAnyStandard"),
            12 if method.ends_with("/changes") => error("cannotCalculateChanges"),
            13 if method.ends_with("/get") => error("requestTooLarge"),
            14 if method == "Email/set" => Instead::Hidden(
                "error",
                json!({ "type": "serverPartialFail", "description": WORDS }),
            ),
            _ => return None,
        };
        self.failures.push(format!("{method} fails in way {roll}"));
        Some(instead)
    }
}
