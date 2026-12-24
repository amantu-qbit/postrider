//! What the user writes, what becomes of it, and what the reader gets.
//!
//! Whatever was given away with `compose.send` arrives once, and what was taken back, or never given away, does
//! not arrive at all. The user has it once, in Drafts or in Sent.

use super::*;

/// Where the program has a message of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The user can go on with it.
    Draft,
    /// It is in the outbox under this number, or has been.
    Given(i64),
    /// The user has thrown it away.
    Gone,
}

#[derive(Debug)]
pub struct Written {
    /// As the program has given it back last.
    draft: Value,
    /// Counts what the user has made of the text.
    version: usize,
    stage: Stage,
    /// Somebody has moved it, or thrown it away, after it was sent.
    filed: bool,
    /// The letter that it is an answer to.
    answers: Option<String>,
}

fn text(token: &str, version: usize) -> String {
    format!("This is letter {token}. Version {version}.")
}

impl World<'_> {
    pub(super) fn user_writes(&mut self) {
        let at = |stage: fn(Stage) -> bool| -> Vec<String> {
            self.written
                .iter()
                .filter(|(_, w)| stage(w.stage))
                .map(|(t, _)| t.clone())
                .collect()
        };
        let (drafts, given) = (
            at(|s| s == Stage::Draft),
            at(|s| matches!(s, Stage::Given(_))),
        );
        let (draft, given) = (
            self.dice.pick(&drafts).cloned(),
            self.dice.pick(&given).cloned(),
        );
        match (self.dice.below(12), draft, given) {
            (0..2, Some(token), _) => self.goes_on(&token),
            (2, Some(token), _) => self.throws_away(&token),
            (3..7, Some(token), _) => self.sends(&token),
            (7..9, _, Some(token)) => self.takes_back(&token),
            (9, _, Some(token)) => self.hurries(&token),
            _ => self.begins(),
        }
    }

    /// A message that the program shows, to be answered or forwarded.
    fn something_to_answer(&mut self) -> Option<(i64, String)> {
        let boxes = self.mailboxes();
        let place = self.dice.pick(&boxes)?.id;
        let rows = self.rows(place);
        let (id, _) = self.dice.pick(&rows)?;
        let thread = self
            .program
            .call("threads.get", json!({ "thread_id": id }))
            .ok()?;
        let messages: Vec<&Value> = thread["messages"]
            .as_array()?
            .iter()
            .filter(|m| m["outbox"].is_null())
            .collect();
        let m = self.dice.pick(&messages)?;
        Some((m["id"].as_i64()?, token_of(m)?))
    }

    fn begins(&mut self) {
        let token = format!("s{}", self.written.len() + 1);
        let kind = *self
            .dice
            .pick(&["blank", "blank", "reply", "reply", "forward"])
            .unwrap();
        let about = if kind == "blank" {
            None
        } else {
            self.something_to_answer()
        };
        let from = match &about {
            None => json!({ "type": "blank", "account_id": self.account }),
            Some((id, _)) if kind == "reply" => {
                json!({ "type": kind, "message_id": id, "all": false })
            }
            Some((id, _)) => json!({ "type": kind, "message_id": id, "as_attachment": false }),
        };
        self.note(format!(
            "user: begins {token}, {from} {}",
            about.as_ref().map_or("", |(_, t)| t)
        ));
        let mut draft = match self.program.call("compose.start", json!({ "from": from })) {
            Ok(draft) => draft,
            Err(Refusal::No(status, error)) => {
                return self.refused("compose.start", status, &error);
            }
            Err(Refusal::Gone) => return self.problem("the program ended by itself"),
        };
        draft["to"] = json!([{ "name": null, "email": self.reader.name }]);
        draft["subject"] = format!("{} [{token}]", draft["subject"].as_str().unwrap())
            .trim()
            .into();
        let about = about.map(|(_, t)| t);
        let conversation = about
            .as_ref()
            .and_then(|t| self.letters.get(t))
            .map_or(usize::MAX, |l| l.conversation);
        let answers = about.filter(|_| kind == "reply");
        let letter = Letter {
            conversation,
            whose: Whose::Both,
            wanted: None,
            decided: None,
            may_be_gone: false,
            must_be_gone: false,
            copied: false,
            moved: (false, false),
            id: None,
        };
        self.letters.insert(token.clone(), letter);
        self.written.insert(
            token.clone(),
            Written {
                draft,
                version: 0,
                stage: Stage::Draft,
                filed: false,
                answers,
            },
        );
        self.types(&token);
        if self.dice.percent(80) {
            self.saves(&token);
        } else {
            // As quick as only a keyboard can be: nothing was saved before.
            self.sends(&token);
        }
    }

    fn types(&mut self, token: &str) {
        let w = self.written.get_mut(token).unwrap();
        w.version += 1;
        w.draft["html"] = format!("<div>{}</div>", text(token, w.version)).into();
    }

    fn saves(&mut self, token: &str) {
        let w = &self.written[token];
        let (draft, version) = (w.draft.clone(), w.version);
        self.note(format!("user: saves {token}, version {version}"));
        match self.call_or_die("drafts.save", json!({ "draft": draft, "force": false })) {
            Ok(saved) => {
                let w = self.written.get_mut(token).unwrap();
                w.draft["rev"] = saved["rev"].clone();
                w.draft["thread_id"] = saved["thread_id"].clone();
            }
            Err(Refusal::Gone) => self.looks_after(token),
            Err(Refusal::No(_, error)) => self.problem(format!("{token} cannot be saved: {error}")),
        }
    }

    fn goes_on(&mut self, token: &str) {
        self.types(token);
        self.saves(token);
    }

    fn throws_away(&mut self, token: &str) {
        let id = self.written[token].draft["id"].clone();
        self.note(format!("user: throws {token} away"));
        match self
            .program
            .call("drafts.discard", json!({ "draft_id": id }))
        {
            Ok(done) if self.dice.percent(40) && done["undo"].is_i64() => {
                self.note(format!("user: wants {token} back"));
                match self
                    .program
                    .call("actions.undo", json!({ "action_id": done["undo"] }))
                {
                    Ok(_) => self.looks_after(token),
                    Err(e) => self.problem(format!("{token} does not come back: {e:?}")),
                }
            }
            Ok(_) => self.written.get_mut(token).unwrap().stage = Stage::Gone,
            Err(e) => self.problem(format!("{token} cannot be thrown away: {e:?}")),
        }
    }

    fn sends(&mut self, token: &str) {
        let later = self
            .dice
            .percent(30)
            .then(|| now() + self.dice.between(1, 15) as i64);
        let w = &self.written[token];
        let request =
            json!({ "draft": w.draft, "send_at": later, "archive": self.dice.percent(20) });
        let version = w.version;
        self.note(format!(
            "user: sends {token}, version {version}, {}",
            if later.is_some() { "later" } else { "now" }
        ));
        match self.call_or_die("compose.send", request) {
            Ok(sent) => {
                self.written.get_mut(token).unwrap().stage =
                    Stage::Given(sent["outbox_id"].as_i64().unwrap());
                self.look_at(&[sent["thread_id"].as_i64().unwrap()]);
            }
            Err(Refusal::Gone) => self.looks_after(token),
            Err(Refusal::No(_, error)) => self.problem(format!("{token} cannot be sent: {error}")),
        }
    }

    fn takes_back(&mut self, token: &str) {
        let Stage::Given(id) = self.written[token].stage else {
            return;
        };
        self.note(format!("user: takes {token} back"));
        match self.call_or_die("outbox.cancel", json!({ "outbox_id": id })) {
            Ok(draft) => {
                let thread = draft["thread_id"].as_i64();
                let w = self.written.get_mut(token).unwrap();
                (w.draft, w.stage) = (draft, Stage::Draft);
                self.look_at(&thread.into_iter().collect::<Vec<_>>());
            }
            Err(Refusal::Gone) => self.looks_after(token),
            Err(Refusal::No(status, error)) => self.refused("outbox.cancel", status, &error),
        }
    }

    fn hurries(&mut self, token: &str) {
        let Stage::Given(id) = self.written[token].stage else {
            return;
        };
        self.note(format!("user: sends {token} right away"));
        match self
            .program
            .call("outbox.send_now", json!({ "outbox_id": id }))
        {
            Ok(_) => {}
            Err(Refusal::Gone) => self.problem("the program ended by itself"),
            Err(Refusal::No(status, error)) => self.refused("outbox.send_now", status, &error),
        }
    }

    /// The program has been killed before it had answered. It has to have the message in one of two places.
    fn looks_after(&mut self, token: &str) {
        let waiting = self.program.ask("outbox.list", json!({}));
        let mut all = waiting.as_array().unwrap().iter();
        let found =
            all.find(|i| own_token(i["subject"].as_str().unwrap()).as_deref() == Some(token));
        let found = found.map(|i| i["id"].as_i64().unwrap());
        let w = &self.written[token];
        let kept = self
            .program
            .call("drafts.get", json!({ "draft_id": w.draft["id"] }))
            .ok();
        let (stage, draft) = match (found, kept) {
            (Some(_), Some(_)) => {
                return self.problem(format!(
                    "{token} is in the outbox, and a draft at the same time"
                ));
            }
            (Some(id), None) => (Stage::Given(id), None),
            (None, Some(draft)) => (Stage::Draft, Some(draft)),
            // The program had never said that it has it.
            (None, None) if w.draft["rev"] == 0 => (Stage::Gone, None),
            // It has been sent since then.
            (None, None) => (Stage::Given(-1), None),
        };
        self.note(format!("user: finds {token} again, {stage:?}"));
        let w = self.written.get_mut(token).unwrap();
        w.stage = stage;
        if let Some(draft) = draft {
            // What was typed last can be lost with the program. The one before cannot.
            let has = |v: usize| draft["html"].as_str().unwrap().contains(&text(token, v));
            let version = [w.version, w.version - 1].into_iter().find(|v| has(*v));
            (w.draft, w.version) = (draft, version.unwrap_or_default());
            if version.is_none() {
                self.problem(format!(
                    "the text of {token} is lost: {}",
                    self.written[token].draft["html"]
                ));
            }
        }
    }

    /// Drafts as the lists show them.
    pub(super) fn drafts(&mut self, threads: &BTreeSet<i64>) -> Vec<(String, Look)> {
        let mut out = Vec::new();
        for id in threads {
            let Ok(thread) = self.program.call("threads.get", json!({ "thread_id": id })) else {
                continue;
            };
            for d in thread["drafts"].as_array().unwrap() {
                let token =
                    own_token(d["subject"].as_str().unwrap()).unwrap_or_else(|| d.to_string());
                out.push((
                    token,
                    Look {
                        places: BTreeSet::from(["drafts".into()]),
                        read: true,
                        ..Look::default()
                    },
                ));
            }
        }
        out
    }

    /// Nothing is on its way any more. What is in doubt waits for the user.
    pub(super) fn all_sent(&mut self) -> Result<(), String> {
        let all = self.program.ask("outbox.list", json!({}));
        let on_its_way = |i: &&Value| i["state"] != "uncertain";
        match all.as_array().unwrap().iter().find(on_its_way) {
            Some(item) => Err(format!("the outbox has {item}")),
            None => Ok(()),
        }
    }

    /// What was given away and is nowhere on the server. Until it is clear that a server does not keep what it sends,
    /// the program waits with its own copy. What is in doubt is for the user to decide first.
    pub(super) fn unfiled(&mut self, is_there: impl Fn(&str) -> bool) -> Vec<String> {
        let all = self.program.ask("outbox.list", json!({}));
        let in_doubt: Vec<_> = all
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| own_token(i["subject"].as_str()?))
            .collect();
        let sent = self
            .written
            .iter()
            .filter(|(_, w)| matches!(w.stage, Stage::Given(_)) && !w.filed);
        let missing = sent.filter(|(t, _)| !is_there(t) && !in_doubt.contains(t));
        missing
            .map(|(t, _)| format!("{t} was sent, and is not in Sent"))
            .collect()
    }

    /// Drafts of which the server does not have the last version yet. It gets that a moment after the last change.
    pub(super) fn not_uploaded(&mut self) -> Vec<String> {
        let drafts = self.written.iter().filter(|(_, w)| w.stage == Stage::Draft);
        let drafts: Vec<(String, Value)> = drafts
            .map(|(t, w)| (t.clone(), w.draft["id"].clone()))
            .collect();
        let mut out = Vec::new();
        for (token, id) in drafts {
            // One that is not there at all is a matter for `check_drafts`.
            if self
                .program
                .call("drafts.get", json!({ "draft_id": id }))
                .is_ok_and(|d| d["on_server"] == false)
            {
                out.push(format!("the draft {token} is not on the server"));
            }
        }
        out
    }

    /// What the reader has: which letters, and which version of them.
    fn arrived(&self) -> Vec<(String, usize)> {
        let mut imap = self.tb.imap(&self.reader);
        let all = imap.messages("INBOX");
        let read = |uid| {
            let raw = String::from_utf8_lossy(&imap.raw("INBOX", uid)).into_owned();
            let token =
                own_token(&sides::subject(&raw)).unwrap_or_else(|| panic!("nobody has sent {raw}"));
            let version = (1..=self.written[&token].version)
                .rev()
                .find(|v| raw.contains(&text(&token, *v)));
            (token, version.unwrap_or_default())
        };
        all.iter().map(|m| m.uid).map(read).collect()
    }

    /// The program does not know whether some messages have arrived. The user asks the reader, and decides.
    /// Returns whether there were any.
    pub fn settle_doubts(&mut self) -> bool {
        let arrived: BTreeSet<String> = self.arrived().into_iter().map(|(t, _)| t).collect();
        let all = self.program.ask("outbox.list", json!({}));
        for item in all.as_array().unwrap() {
            let token = own_token(item["subject"].as_str().unwrap()).unwrap();
            let method = if arrived.contains(&token) {
                "outbox.settle"
            } else {
                "outbox.send_now"
            };
            self.note(format!("user: {method} for {token}, which is in doubt"));
            self.program.ask(method, json!({ "outbox_id": item["id"] }));
        }
        !all.as_array().unwrap().is_empty()
    }

    pub(super) fn check_drafts(&mut self) {
        let tokens: Vec<String> = self.written.keys().cloned().collect();
        for token in tokens {
            let w = &self.written[&token];
            let kept = self
                .program
                .call("drafts.get", json!({ "draft_id": w.draft["id"] }))
                .ok();
            let wanted = text(&token, w.version);
            match (w.stage, kept) {
                (Stage::Draft, Some(d))
                    if d["html"].as_str().unwrap().contains(&wanted) && d["on_server"] == true => {}
                (Stage::Gone | Stage::Given(_), None) => {}
                (stage, kept) => self.problem(format!(
                    "{token} should be {stage:?} with {wanted:?}, and the program has {kept:?}"
                )),
            }
        }
    }

    pub(super) fn check_written(&mut self, server: &[Copy]) {
        let arrived = self.arrived();
        for (token, w) in &self.written {
            let got: Vec<usize> = arrived
                .iter()
                .filter(|(t, _)| t == token)
                .map(|(_, v)| *v)
                .collect();
            let copies: Vec<&Look> = server
                .iter()
                .filter(|c| c.token == *token)
                .map(|c| &c.look)
                .collect();
            let is_in = |place: &str| copies.len() == 1 && copies[0].places.contains(place);
            let good = match w.stage {
                Stage::Draft => got.is_empty() && is_in("drafts"),
                Stage::Given(_) if w.filed => got == [w.version] && copies.len() < 2,
                Stage::Given(_) => got == [w.version] && is_in("sent"),
                Stage::Gone => got.is_empty() && copies.is_empty(),
            };
            if !good {
                let (stage, version, filed) = (
                    w.stage,
                    w.version,
                    if w.filed { ", filed by the user" } else { "" },
                );
                self.problems.push(format!("{token} should be {stage:?} in version {version}{filed}. The reader has the versions {got:?}, and the server {copies:?}"));
            }
        }
        let has_answer = |token: &str| {
            let mut sent = self
                .written
                .iter()
                .filter(|(_, w)| matches!(w.stage, Stage::Given(_)));
            sent.find(|(_, w)| w.answers.as_deref() == Some(token))
                .map(|(answer, _)| answer.clone())
        };
        for token in self.letters.keys() {
            let copies: Vec<&Copy> = server.iter().filter(|c| c.token == *token).collect();
            let answer = has_answer(token);
            // Which of several copies was answered is for the program to decide.
            if !copies.is_empty() && copies.iter().any(|c| c.look.answered) != answer.is_some() {
                self.problems.push(format!(
                    "the answer to {token} is {answer:?}, and the server has {copies:?}"
                ));
            }
        }
    }

    /// The user has done something to conversations. If something of their own was in there, it is not where it was.
    pub(super) fn files_own(&mut self, threads: &[i64]) {
        for id in threads {
            let Ok(thread) = self.program.call("threads.get", json!({ "thread_id": id })) else {
                continue;
            };
            for token in thread["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(token_of)
            {
                if let Some(w) = self.written.get_mut(&token) {
                    w.filed = true;
                }
            }
        }
    }
}
