//! Our script among others.
//!
//! A server applies one script, and there may be one already, from the webmail or written by hand.
//! It is not ours to change or to switch off. If the server knows `include`, our script becomes
//! the active one and hands over to it, so that it does for everything that is still in the inbox
//! what it did before. If not, everything stays as it is, and the filters stay on this computer.
//!
//! What our script was made from is stored in it. A change is a session in which everything is
//! read, the script is composed again for what is there, and put in place of the old one. A server
//! does that in one step, or not at all if it does not like the script.

use crate::{
    Capabilities, Outcome, Rule, Script, SieveClient,
    condition::Reason,
    foreign::Foreign,
    generate::{Generated, Place, Then, Wishes, generate},
    ours::{self, Content, File, NAME, Ours},
    session::Session,
};
use pr_types::{Error, ErrorKind, Result, Timestamp, Vacation};
use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

/// How many rules a server may refuse, one after the other, before we give up.
const ATTEMPTS: usize = 20;
/// How many scripts are read to find out what the active one does.
const MAX_INCLUDED: usize = 10;

/// What is on a server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    /// The rules that Postrider has put there, on this or another computer. They come from the
    /// server, so whoever can write there has a say in them.
    pub rules: Vec<Rule>,
    /// What the server does with them, in the same order.
    pub outcomes: Vec<Outcome>,
    /// Changes with every change. `None` if Postrider has nothing there.
    pub version: Option<String>,
    /// Our script is applied to new mail. If there are rules and it is not, something else has
    /// switched it off.
    pub applied: bool,
    /// The script does not fit any more, because the server or the other filters have changed.
    /// Putting the same rules there again helps.
    pub outdated: bool,
    /// Whose filters are applied as well, for the user: `Roundcube`.
    pub other: Option<String>,
    /// Why nothing can be changed there, for the user.
    pub problem: Option<String>,
    /// What the server can do.
    pub capabilities: Capabilities,
}

/// What has become of the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    /// For each rule, in the same order.
    pub outcomes: Vec<Outcome>,
    /// As in [`Filters::version`].
    pub version: Option<String>,
    /// Nothing was changed, and this is why. For the user.
    pub problem: Option<String>,
}

/// The automatic reply of an account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoReply {
    /// What it says and when.
    pub vacation: Vacation,
    /// Whose it is, for the user, if it is not ours. Then it can only be changed there.
    pub set_with: Option<String>,
}

impl SieveClient {
    /// What is there. Changes nothing.
    pub async fn filters(&self) -> Result<Filters> {
        let (_turn, mut session) = self.open().await?;
        let found = Situation::look(&mut session).await;
        let capabilities = session.caps.clone();
        session.log_out().await;
        let found = found?;
        let mut filters = Filters {
            applied: found.is_applied(),
            other: found.other.as_ref().map(Foreign::title),
            problem: found.problem(&capabilities),
            ..Filters::default()
        };
        if let Ours::Valid(content, version) = &found.ours {
            let mut content = Content::clone(content);
            match found.compose(&mut content, &capabilities) {
                Ok((file, script)) => {
                    filters.outdated = file.checksum != *version;
                    filters.outcomes = script.outcomes;
                }
                Err(_) => filters.outdated = true,
            }
            filters.rules = content.rules;
            filters.version = Some(version.clone());
        }
        filters.capabilities = capabilities;
        Ok(filters)
    }

    /// Puts these rules on the server, in place of those that Postrider has put there before, and
    /// has them applied. All that belong to the account go in one call, in their order. The ones
    /// that the server cannot apply are only stored there, for other computers.
    ///
    /// `version` is what [`filters`](Self::filters) or the last change has returned. If something
    /// else is there now, another computer has changed the rules in the meantime. That is an error
    /// of the kind `Conflict`, unless they are the same as these.
    ///
    /// Filters of other programs are never changed or switched off. If that is not possible, or if
    /// something else has changed our script, [`Installed::problem`] says so, and nothing has been
    /// changed.
    pub async fn set_rules(&self, rules: &[Rule], version: Option<&str>) -> Result<Installed> {
        let (_turn, mut session) = self.open().await?;
        let work = async {
            let found = Situation::look(&mut session).await?;
            let mut content = match &found.ours {
                Ours::Valid(content, own) => {
                    if version != Some(own) && content.rules != rules {
                        return Err(changed());
                    }
                    Content::clone(content)
                }
                Ours::Nothing if version.is_some() => return Err(changed()),
                _ => Content::default(),
            };
            content.rules = rules.to_vec();
            found.write(&mut session, content).await
        };
        let outcome = work.await;
        session.log_out().await;
        outcome
    }

    /// The automatic reply, ours or that of another program.
    pub async fn vacation(&self) -> Result<AutoReply> {
        let (_turn, mut session) = self.open().await?;
        let found = Situation::look(&mut session).await;
        let can_answer = session.caps.has("vacation");
        session.log_out().await;
        let found = found?;
        if !can_answer {
            return Err(Error::unsupported("This server has no automatic replies"));
        }
        let ours = found.changed.as_ref().map(|(script, _)| script);
        let strange = [found.other.as_ref(), ours.filter(|_| found.is_applied())];
        if let Some(other) = strange.into_iter().flatten().find(|o| o.answers(now())) {
            return Ok(AutoReply {
                vacation: other.vacation.clone().unwrap_or_default(),
                set_with: Some(other.title()),
            });
        }
        let mut vacation = found.content().vacation;
        vacation.enabled &= found.is_applied();
        Ok(AutoReply {
            vacation,
            set_with: None,
        })
    }

    /// Sets the automatic reply, or switches it off, and returns the new version of the filters.
    ///
    /// `addresses` are all that belong to the user: a message is answered only if one of them is
    /// among its recipients. Everybody gets one reply in four days. Mailing lists and other
    /// automatic mail get none, and neither does what a rule puts into the trash.
    ///
    /// If another program has set a reply that is not over, the error is `Conflict`: a server does
    /// not send two, and gives up everything else in the scripts if it is asked to. It is
    /// `Unsupported` if the server has no automatic replies, or none that begin and end by
    /// themselves, and always for `contacts_only`, which Sieve cannot do.
    pub async fn set_vacation(
        &self,
        vacation: &Vacation,
        addresses: &[String],
    ) -> Result<Option<String>> {
        let (_turn, mut session) = self.open().await?;
        let work = async {
            let found = Situation::look(&mut session).await?;
            if let Some(other) = found.other.as_ref().filter(|o| o.answers(now())) {
                return Err(Error::conflict(format!(
                    "The automatic reply was set with {}. It can only be changed there",
                    other.title()
                )));
            }
            if !vacation.enabled && !found.is_applied() && found.problem(&session.caps).is_some() {
                // There is none, and we cannot write.
                return Ok(None);
            }
            let mut content = found.content();
            content.vacation = vacation.clone();
            content.addresses = addresses.to_vec();
            let installed = found.write(&mut session, content).await?;
            match installed.problem {
                Some(problem) => Err(Error::conflict(problem)),
                None => Ok(installed.version),
            }
        };
        let outcome = work.await;
        session.log_out().await;
        outcome
    }

    /// Takes everything of Postrider off the server. What was active before is active again. If
    /// something else has changed our script, it is kept under another name.
    pub async fn remove(&self) -> Result<()> {
        let (_turn, mut session) = self.open().await?;
        let work = async {
            let found = Situation::look(&mut session).await?;
            if let Some((_, text)) = &found.changed {
                let is_free = |name: &String| found.scripts.iter().all(|s| s.name != *name);
                let mut names = (1..).map(|n: u32| format!("{NAME}-changed-{n}"));
                let name = names.find(is_free).unwrap_or_default();
                session.put(&name, text).await?;
            }
            found.withdraw(&mut session).await
        };
        let outcome = work.await;
        session.log_out().await;
        outcome
    }
}

fn changed() -> Error {
    Error::conflict("The filters on the server have changed in the meantime")
}

fn now() -> Timestamp {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX))
}

/// What was there at the beginning.
struct Situation {
    scripts: Vec<Script>,
    active: Option<String>,
    ours: Ours,
    /// Ours, if it is not as we have written it: what it does, and its text.
    changed: Option<(Foreign, String)>,
    /// The one of somebody else that is active, or that ours hands over to.
    other: Option<Foreign>,
    /// The other one hands over to ours, because somebody wanted it so.
    includes_us: bool,
}

impl Situation {
    async fn look(session: &mut Session) -> Result<Self> {
        let scripts = session.list().await?;
        let active = scripts.iter().find(|s| s.active).map(|s| s.name.clone());
        let mut found = Self {
            scripts,
            active,
            ours: Ours::Nothing,
            changed: None,
            other: None,
            includes_us: false,
        };
        if found.has(NAME) {
            let text = session.get(NAME).await?;
            found.ours = ours::read(&text);
            if matches!(found.ours, Ours::Changed | Ours::Newer) {
                found.changed = Some((Foreign::read(NAME, &text), text));
            }
        }
        let other = match (found.active.as_deref(), &found.ours, &found.changed) {
            (Some(NAME), Ours::Valid(content, _), _) => content.then.clone(),
            (Some(NAME), _, Some((script, _))) => script.includes.first().cloned(),
            (other, ..) => other.map(str::to_owned),
        };
        if let Some(other) = other.filter(|name| found.has(name)) {
            found.read_other(session, other).await?;
        }
        Ok(found)
    }

    /// Reads a script and those that it hands over to.
    async fn read_other(&mut self, session: &mut Session, name: String) -> Result<()> {
        let mut other = Foreign::read(&name, &session.get(&name).await?);
        let mut waiting = other.includes.clone();
        let mut seen = BTreeSet::from([name]);
        while let Some(next) = waiting.pop() {
            if next == NAME {
                self.includes_us = true;
            } else if seen.len() > MAX_INCLUDED {
                other.only_answers = false;
                break;
            } else if self.has(&next) && seen.insert(next.clone()) {
                let inner = Foreign::read(&next, &session.get(&next).await?);
                waiting.extend(inner.includes.iter().cloned());
                other.add(inner);
            }
        }
        self.other = Some(other);
        Ok(())
    }

    fn has(&self, name: &str) -> bool {
        self.scripts.iter().any(|s| s.name == name)
    }

    fn is_applied(&self) -> bool {
        let wanted = match &self.other {
            Some(other) if self.includes_us => &other.name,
            _ => NAME,
        };
        self.active.as_deref() == Some(wanted) && self.has(NAME)
    }

    fn content(&self) -> Content {
        match &self.ours {
            Ours::Valid(content, _) => Content::clone(content),
            _ => Content::default(),
        }
    }

    /// Why our script cannot be written or cannot be applied.
    fn problem(&self, caps: &Capabilities) -> Option<Reason> {
        match (&self.ours, &self.other) {
            (Ours::Changed, _) => Some(
                "Something else has changed the filters of Postrider on the server, for example \
                 the webmail"
                    .into(),
            ),
            (Ours::Newer, _) => {
                Some("The filters on the server come from a newer version of Postrider".into())
            }
            (_, Some(other)) if !self.includes_us && !caps.has("include") => Some(format!(
                "Filters made with {} are active on the server, and it cannot apply both",
                other.title()
            )),
            _ => None,
        }
    }

    /// The script for this content and for what else is there.
    fn compose(&self, content: &mut Content, caps: &Capabilities) -> Result<(File, Generated)> {
        let then = self.other.as_ref().filter(|_| !self.includes_us);
        content.then = then.map(|o| o.name.clone());
        let mut vacation = content.vacation.clone();
        // Two replies to one message are an error, and then nothing else counts either.
        vacation.enabled &= !self.other.as_ref().is_some_and(|o| o.answers(now()));
        let wishes = Wishes {
            rules: &content.rules,
            vacation: &vacation,
            addresses: &content.addresses,
            then: then.map(|o| Then {
                name: &o.name,
                only_answers: o.only_answers,
            }),
        };
        let script = generate(&wishes, &content.refused, caps)?;
        let file = File::new(content, &script)?;
        Ok((file, script))
    }

    /// Stores the script for this content and has it applied, if it does anything.
    async fn write(&self, session: &mut Session, mut content: Content) -> Result<Installed> {
        let caps = session.caps.clone();
        if let Some(problem) = self.problem(&caps) {
            return Ok(leave(&content.rules, problem));
        }
        if content.rules.is_empty() && content.vacation == Vacation::default() {
            self.withdraw(session).await?;
            return Ok(Installed::default());
        }
        // The server may have learned something since.
        content.refused.clear();
        loop {
            let (file, script) = self.compose(&mut content, &caps)?;
            let error = match self.store(session, &file).await {
                Ok(()) => {
                    self.switch(session, script.is_needed()).await?;
                    return Ok(Installed {
                        outcomes: script.outcomes,
                        version: Some(file.checksum),
                        problem: None,
                    });
                }
                Err(e) if e.kind == ErrorKind::Invalid => e,
                Err(e) => return Err(e),
            };
            let words = error.detail.clone().unwrap_or_default();
            let line = line_of(&words).and_then(|line| file.line(line));
            match line.map_or(Place::Other, |line| script.place(line)) {
                Place::Rule(n) if content.refused.len() < ATTEMPTS => {
                    content.refused.insert(n);
                }
                Place::Vacation => {
                    let error = Error::invalid(
                        "The server does not accept this automatic reply. It may be too long",
                    );
                    return Err(error.with_detail(words));
                }
                Place::Then => {
                    let other = self.other.as_ref().map(Foreign::title).unwrap_or_default();
                    let problem =
                        format!("The server cannot combine our filters with those of {other}");
                    return Ok(leave(&content.rules, problem));
                }
                _ => return Err(error),
            }
        }
    }

    async fn store(&self, session: &mut Session, file: &File) -> Result<()> {
        if matches!(&self.ours, Ours::Valid(_, version) if *version == file.checksum) {
            return Ok(());
        }
        session.put(NAME, &file.text).await.map(drop)
    }

    /// Has the right script applied: ours if there is something to do for it, and else the one
    /// that was there before.
    async fn switch(&self, session: &mut Session, is_needed: bool) -> Result<()> {
        let other = self.other.as_ref().map(|o| o.name.as_str());
        let wanted = if is_needed && !self.includes_us {
            Some(NAME)
        } else {
            other
        };
        if wanted != self.active.as_deref() {
            session.activate(wanted).await?;
        }
        Ok(())
    }

    /// Takes our script away.
    async fn withdraw(&self, session: &mut Session) -> Result<()> {
        if self.ours == Ours::Nothing {
            return Ok(());
        }
        self.switch(session, false).await?;
        if !self.includes_us {
            return session.delete(NAME).await;
        }
        // Without it the other one would not work any more.
        let (file, _) = self.compose(&mut Content::default(), &session.caps)?;
        session.put(NAME, &file.text).await.map(drop)
    }
}

/// Nothing has changed, and this is why.
fn leave(rules: &[Rule], problem: Reason) -> Installed {
    let outcome = Outcome {
        on_server: false,
        note: Some(problem.clone()),
    };
    Installed {
        outcomes: vec![outcome; rules.len()],
        version: None,
        problem: Some(problem),
    }
}

/// The number of the first line that a server complains about. All of them write `line 12`.
fn line_of(words: &str) -> Option<usize> {
    let words = words.to_ascii_lowercase();
    words.split("line ").skip(1).find_map(|after| {
        let end = after
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after.len());
        after.get(..end)?.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::line_of;

    #[test]
    fn lines_with_mistakes() {
        for (words, line) in [
            (
                "bad: line 2: error: the header test requires 2 arguments\nbad: line 3: error",
                Some(2),
            ),
            (
                "Expected token \"string\" but found \"{\" at line 27, column 31.",
                Some(27),
            ),
            ("script errors:\r\nLine 4: syntax error", Some(4)),
            ("in line 1", Some(1)),
            ("online 24 hours, then line 5", Some(24)),
            ("a line of nonsense", None),
            ("line 99999999999999999999999", None),
            ("", None),
        ] {
            assert_eq!(line_of(words), line, "{words}");
        }
    }
}
