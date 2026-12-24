//! A server for filters in memory. It behaves as `pr-sieve` describes its servers, and what it keeps is applied
//! to the mail that comes to a [`FakeServer`].

use super::super::server::FilterServer;
use super::model::{Fate, Mail, caps, deliver};
use crate::testing::server::{FakeServer, Fault};
use async_trait::async_trait;
use pr_sieve::{AutoReply, Capabilities, Filters, Installed, Outcome, Rule, assess};
use pr_types::{Error, ErrorKind, Result, Timestamp, Vacation};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

/// The same server for everybody who has a copy of it.
#[derive(Clone)]
pub struct FakeFilters(Arc<Mutex<World>>);

pub struct World {
    pub caps: Capabilities,
    /// What Postrider has put there, if anything.
    pub script: Option<Vec<Rule>>,
    version: u64,
    /// Somebody has switched our script off.
    pub is_off: bool,
    /// Nothing can be changed there.
    pub problem: Option<String>,
    pub other: Option<String>,
    /// Rules that it does not accept, although it should.
    pub refuses: Option<fn(&Rule) -> bool>,
    pub offline: Option<ErrorKind>,
    looking: VecDeque<Fault>,
    writing: VecDeque<Fault>,
    pub looks: usize,
    pub writes: usize,
    pub vacation: Vacation,
    pub addresses: Vec<String>,
    /// Subjects of messages that it has forwarded, and where to.
    pub sent: Vec<(String, String)>,
}

impl World {
    fn outcomes(&self, rules: &[Rule]) -> Vec<Outcome> {
        let mut all = assess(rules, &self.caps);
        for (rule, outcome) in rules.iter().zip(&mut all) {
            if outcome.on_server && self.refuses.is_some_and(|refuses| refuses(rule)) {
                *outcome = Outcome {
                    on_server: false,
                    note: Some("The server does not accept this filter".into()),
                };
            }
        }
        all
    }

    /// The script, and what becomes of its rules.
    fn applied(&self) -> Option<(&[Rule], Vec<Outcome>)> {
        let script = self.script.as_deref().filter(|_| !self.is_off)?;
        let outcomes = self.outcomes(script);
        let does_something = outcomes.iter().any(|o| o.on_server) || self.vacation.enabled;
        does_something.then_some((script, outcomes))
    }

    pub fn filters(&self) -> Filters {
        let rules = self.script.clone().unwrap_or_default();
        Filters {
            outcomes: self.outcomes(&rules),
            rules,
            version: self.script.is_some().then(|| self.version.to_string()),
            applied: self.applied().is_some(),
            outdated: false,
            other: self.other.clone(),
            problem: self.problem.clone(),
            capabilities: self.caps.clone(),
        }
    }

    pub fn set_rules(&mut self, rules: &[Rule], version: Option<&str>) -> Result<Installed> {
        if let Some(problem) = &self.problem {
            return Ok(Installed {
                problem: Some(problem.clone()),
                ..Installed::default()
            });
        }
        let is_expected = version == self.filters().version.as_deref();
        if !is_expected && self.script.as_deref() != Some(rules) {
            return Err(Error::conflict("somebody else was faster"));
        }
        self.put(Some(rules.to_vec()));
        Ok(Installed {
            outcomes: self.outcomes(rules),
            version: Some(self.version.to_string()),
            problem: None,
        })
    }

    /// Whoever it is does not ask what was there before.
    pub fn put(&mut self, script: Option<Vec<Rule>>) {
        self.script = script;
        self.version += 1;
        self.is_off = false;
    }

    /// What it does with a new message.
    pub fn apply(&mut self, mail: &Mail) -> Fate {
        let Some((rules, outcomes)) = self.applied() else {
            return Fate::default();
        };
        let fate = deliver(rules, &outcomes, mail);
        let sent = fate
            .sent
            .iter()
            .map(|to| (mail.subject.clone(), to.clone()));
        self.sent.extend(sent);
        fate
    }
}

impl FakeFilters {
    pub fn new(extensions: &str) -> Self {
        Self(Arc::new(Mutex::new(World {
            caps: caps(extensions),
            script: None,
            version: 0,
            is_off: false,
            problem: None,
            other: None,
            refuses: None,
            offline: None,
            looking: VecDeque::new(),
            writing: VecDeque::new(),
            looks: 0,
            writes: 0,
            vacation: Vacation::default(),
            addresses: Vec::new(),
            sent: Vec::new(),
        })))
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }

    /// The next time that somebody looks.
    pub fn fault_look(&self, fault: Fault) {
        self.world().looking.push_back(fault);
    }
    /// The next time that somebody writes.
    pub fn fault_write(&self, fault: Fault) {
        self.world().writing.push_back(fault);
    }

    /// How often somebody has looked, and has written.
    pub fn visits(&self) -> (usize, usize) {
        let world = self.world();
        (world.looks, world.writes)
    }

    /// The filters there by name, with `-` before those that are switched off.
    pub fn names(&self) -> Vec<String> {
        let world = self.world();
        let rules = world.script.as_deref().unwrap_or_default();
        let shared = rules.iter().filter(|r| r.id.len() == 16);
        let one = |r: &Rule| {
            let is_off = r.source.contains("\"on\":false");
            format!("{}{}", if is_off { "-" } else { "" }, r.name)
        };
        shared.map(one).collect()
    }

    /// A message comes, and the server does with it what the filters say.
    pub fn deliver(&self, server: &FakeServer, mail: &Mail, at: Timestamp) -> Fate {
        let fate = self.world().apply(mail);
        let place = fate.place.as_deref().unwrap_or("INBOX");
        let words: Vec<String> = fate.flags.iter().cloned().collect();
        server.deliver_filtered(place, mail.raw(), &words, at);
        fate
    }

    async fn call<T>(
        &self,
        fault: impl FnOnce(&mut World) -> Option<Fault>,
        f: impl FnOnce(&mut World) -> Result<T>,
    ) -> Result<T> {
        tokio::task::yield_now().await;
        let broken = |kind| Error::new(kind, "The fake server was told to fail");
        let fault = {
            let mut world = self.world();
            let fault = fault(&mut world);
            if let Some(kind) = world.offline {
                return Err(broken(kind));
            }
            fault
        };
        match fault {
            Some(Fault::Before(kind)) => return Err(broken(kind)),
            Some(Fault::After(kind)) => {
                f(&mut self.world())?;
                return Err(broken(kind));
            }
            Some(Fault::Hold(gate)) => gate.notified().await,
            Some(Fault::Later(pause)) => {
                return Err(broken(ErrorKind::RateLimited).with_retry_after(pause));
            }
            Some(Fault::Panic) => panic!("on purpose"),
            None => {}
        }
        f(&mut self.world())
    }
}

#[async_trait]
impl FilterServer for FakeFilters {
    async fn filters(&self) -> Result<Filters> {
        let fault = |w: &mut World| {
            w.looks += 1;
            w.looking.pop_front()
        };
        self.call(fault, |w| Ok(w.filters())).await
    }

    async fn set_rules(&self, rules: &[Rule], version: Option<&str>) -> Result<Installed> {
        let fault = |w: &mut World| {
            w.writes += 1;
            w.writing.pop_front()
        };
        self.call(fault, |w| w.set_rules(rules, version)).await
    }

    async fn vacation(&self) -> Result<AutoReply> {
        let get = |w: &mut World| {
            if !w.caps.has("vacation") {
                return Err(Error::unsupported("This server has no automatic replies"));
            }
            Ok(AutoReply {
                vacation: w.vacation.clone(),
                set_with: None,
            })
        };
        self.call(|_| None, get).await
    }

    async fn set_vacation(&self, vacation: &Vacation, addresses: &[String]) -> Result<()> {
        let set = |w: &mut World| {
            if !w.caps.has("vacation") {
                return Err(Error::unsupported("This server has no automatic replies"));
            }
            (w.vacation, w.addresses) = (vacation.clone(), addresses.to_vec());
            Ok(())
        };
        self.call(|_| None, set).await
    }
}
