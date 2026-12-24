//! A mailbox, everybody who changes it, and what must have become of it in the end.

mod writing;

use crate::dice::Dice;
use crate::program::{Program, Refusal, signal};
use crate::sides::{self, Copy, Look, key, mailbox_key, own_token};
use pr_testbed::lag::{Fault, Lag, Side};
use pr_testbed::{Imap, Server, Testbed, User};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use writing::Written;

/// How long both sides have to agree after everything has calmed down.
const CALM: Duration = Duration::from_secs(150);

/// Who changes a conversation. What only one of them changes has to look as it was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Whose {
    User,
    Device,
    Both,
}

#[derive(Debug)]
struct Letter {
    conversation: usize,
    whose: Whose,
    /// How it has to look in the end. `None` if nobody can say.
    wanted: Option<Look>,
    /// Snoozed until then, and muted: what the user has decided, which no server knows.
    decided: Option<(Option<i64>, bool)>,
    /// Somebody has deleted it, or the folder with it.
    may_be_gone: bool,
    must_be_gone: bool,
    /// The device has made a copy, which is a message of its own on a server with folders.
    copied: bool,
    /// The user has moved it, and the device has, since both sides agreed last.
    moved: (bool, bool),
    /// The number that the program gave it first.
    id: Option<i64>,
}

impl Letter {
    /// The program shows it under this number, and takes it for another one than it was. A copy can stand for the
    /// others, and somebody may have thrown away the one that did. What the user has just moved, on a server that
    /// does not tell where it is now, and what the device moves on before we have looked, can only be new.
    fn is_another_now(&self, id: i64) -> bool {
        self.id.is_some_and(|first| first != id) && !self.copied && self.whose != Whose::Both
    }

    /// Where moving means to copy and to delete, two who do it at the same time have two copies in the end.
    fn may_be_twice(&mut self, server: Server) {
        self.copied |= server == Server::Minimal && self.moved == (true, true);
    }
}

struct Conversation {
    whose: Whose,
    letters: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Network {
    Good,
    Slow,
    Stalled,
    Gone,
}

pub struct World<'a> {
    tb: &'a Testbed,
    pub user: User,
    /// Gets what the user writes.
    pub reader: User,
    /// Between the program and the servers. The first one is for reading.
    lines: Vec<Lag>,
    pub program: Program,
    dice: Dice,
    begun: Instant,
    pub story: Vec<String>,
    /// Whatever must not happen, happened.
    pub problems: Vec<String>,
    account: i64,
    network: Network,
    letters: BTreeMap<String, Letter>,
    /// Those of the user, which are in `letters` as well.
    written: BTreeMap<String, Written>,
    conversations: Vec<Conversation>,
    /// Conversations of the program, and the letters it has shown in them.
    threads: BTreeMap<i64, BTreeSet<String>>,
    /// Folders and labels besides the usual ones. Those that may exist, or may not, are not in here.
    folders: BTreeSet<String>,
    names: usize,
    undo: Option<(i64, Vec<i64>)>,
    /// By mailbox: conversations, and unread ones, as told since the last start.
    counts: BTreeMap<i64, (u64, u64)>,
}

/// A mailbox as the program lists it.
#[derive(Debug, Clone)]
struct Mailbox {
    id: i64,
    key: String,
    parent: Option<i64>,
    is_label: bool,
    usual: bool,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

impl<'a> World<'a> {
    pub fn new(tb: &'a Testbed, server: Server, seed: u64) -> Self {
        let user = tb.user_on(server, "history");
        let ports = match server {
            // This one does everything on the same line.
            Server::Stalwart => vec![tb.jmap().https_any_port],
            _ => vec![tb.ports(server).imaps, tb.postfix().submissions],
        };
        let mut world = Self {
            tb,
            reader: tb.user("history-reader"),
            lines: ports
                .into_iter()
                .map(|port| Lag::to((tb.host(), port)))
                .collect(),
            program: Program::new(tb.ca_file()),
            dice: Dice::new(seed),
            begun: Instant::now(),
            story: Vec::new(),
            problems: Vec::new(),
            account: 0,
            network: Network::Good,
            letters: BTreeMap::new(),
            written: BTreeMap::new(),
            conversations: Vec::new(),
            threads: BTreeMap::new(),
            folders: BTreeSet::new(),
            names: 0,
            undo: None,
            counts: BTreeMap::new(),
            user,
        };
        for _ in 0..world.dice.below(4) {
            world.mail_arrives();
        }
        world.program.start();
        let account = json!({
            "email": world.user.name, "name": "", "display_name": "History", "color": null,
            "config": world.config(), "password": world.user.password, "smtp_password": null, "oauth_flow": null,
        });
        world.account = world.program.ask("accounts.add", account)["id"]
            .as_i64()
            .unwrap();
        let mut settings = world.program.ask("app.bootstrap", json!({}))["settings"].clone();
        settings["undo_send_secs"] = (*world.dice.pick(&[0, 5]).unwrap()).into();
        world.program.ask("settings.set", settings);
        world.note(format!(
            "{} is set up, data in {}",
            world.user.name,
            world.program.dir.display()
        ));
        world
    }

    fn config(&self) -> Value {
        let (name, host) = (&self.user.name, self.tb.host());
        let sign_in = json!({ "type": "password" });
        if self.user.server == Server::Stalwart {
            let url = format!("https://localhost:{}/jmap/session", self.lines[0].port());
            return json!({
                "incoming": { "protocol": "jmap", "session_url": url, "username": name },
                "outgoing": { "protocol": "same_as_incoming" }, "sieve": null, "sign_in": sign_in,
            });
        }
        let server = |port, name: &str| json!({ "host": host, "port": port, "tls": "implicit", "username": name, "auth": "auto" });
        // Postfix knows the users of one of the servers only.
        let sender = name.replace("@minimal.test", "@full.test");
        json!({
            "incoming": { "protocol": "imap", "server": server(self.lines[0].port(), name) },
            "outgoing": { "protocol": "smtp", "server": server(self.lines[1].port(), &sender) },
            "sieve": null, "sign_in": sign_in,
        })
    }

    fn note(&mut self, text: impl Into<String>) {
        self.story.push(format!(
            "{:8.3} {}",
            self.begun.elapsed().as_secs_f64(),
            text.into()
        ));
    }

    fn problem(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.note(format!("PROBLEM {text}"));
        self.problems.push(text);
    }

    pub fn step(&mut self) {
        if self.network != Network::Good && self.dice.percent(20) {
            self.network_recovers();
        }
        match self.dice.below(100) {
            0..20 => self.user_files(),
            20..32 => self.user_writes(),
            32..36 => self.user_undoes(),
            36..41 => self.user_changes_folders(),
            41 => self.user_empties_the_trash(),
            42 => self.user_marks_a_whole_list(),
            43..47 => self.user_reads(),
            47 => {
                self.note("user: sync now");
                let _ = self
                    .program
                    .call("accounts.sync_now", json!({ "account_id": null }));
            }
            48..60 => {
                for _ in 0..1 + self.dice.below(3) {
                    self.mail_arrives();
                }
            }
            60..68 => self.device_marks(),
            68..74 => self.device_moves(),
            74 => self.device_copies(),
            75..78 => self.device_deletes(),
            78..80 => self.device_stores(),
            80..86 => self.device_changes_folders(),
            86..94 => self.network_changes(),
            94..97 => self.program_dies(),
            97 => {
                self.note("program: quits and starts");
                self.program.stop();
                self.program.start();
            }
            _ => {
                self.note("computer: wakes up");
                let _ = self.program.post("/test/wake", &Value::Null);
            }
        }
        self.hear();
        match self.dice.below(10) {
            0..6 => {}
            6..9 => std::thread::sleep(Duration::from_millis(self.dice.between(5, 150))),
            _ => std::thread::sleep(Duration::from_millis(self.dice.between(300, 2000))),
        }
    }

    // What the user does

    fn mailboxes(&mut self) -> Vec<Mailbox> {
        let list = self.program.ask("mailboxes.list", json!({}));
        list.as_array()
            .unwrap()
            .iter()
            .filter(|m| m["selectable"] == true)
            .map(|m| Mailbox {
                id: m["id"].as_i64().unwrap(),
                key: mailbox_key(m),
                parent: m["parent_id"].as_i64(),
                is_label: m["kind"] == "label",
                usual: m["role"].is_string(),
            })
            .collect()
    }

    /// Conversations in a mailbox and the letters in them, as far as the list tells.
    fn rows(&mut self, mailbox: i64) -> Vec<(i64, Vec<String>)> {
        self.list(&json!({ "type": "mailbox", "mailbox_id": mailbox }))
    }
    fn list(&mut self, view: &Value) -> Vec<(i64, Vec<String>)> {
        let rows = self.program.rows(view);
        let read = |row: &Value| {
            let people = row["people"].as_array().unwrap().iter();
            let tokens = people.filter_map(|p| {
                p["email"]
                    .as_str()?
                    .strip_suffix("@example.org")
                    .map(str::to_owned)
            });
            (row["id"].as_i64().unwrap(), tokens.collect::<Vec<_>>())
        };
        let rows: Vec<_> = rows.iter().map(read).collect();
        for (id, tokens) in &rows {
            self.threads
                .entry(*id)
                .or_default()
                .extend(tokens.iter().cloned());
        }
        rows
    }

    /// Only what the user may touch, so that the rest has to look as the device has left it.
    fn rows_for_the_user(&mut self, mailbox: i64) -> Vec<(i64, Vec<String>)> {
        let mut rows = self.rows(mailbox);
        rows.retain(|(_, tokens)| {
            tokens.iter().all(|t| {
                self.letters
                    .get(t)
                    .is_some_and(|l| l.whose != Whose::Device)
            })
        });
        rows
    }

    fn user_files(&mut self) {
        let boxes = self.mailboxes();
        let Some(inbox) = boxes.iter().find(|m| m.key == "inbox").cloned() else {
            return self.note("user: there is no inbox yet");
        };
        let place = if self.dice.percent(50) {
            inbox
        } else {
            self.dice.pick(&boxes).unwrap().clone()
        };
        if place.key == "drafts" {
            return;
        }
        let mut rows = self.rows_for_the_user(place.id);
        if rows.is_empty() {
            return;
        }
        let mut chosen = Vec::new();
        for _ in 0..1 + self.dice.below(3) {
            if !rows.is_empty() {
                let at = self.dice.below(rows.len());
                chosen.push(rows.swap_remove(at));
            }
        }
        let action = self.action(&place, &boxes);
        let ids: Vec<i64> = chosen.iter().map(|(id, _)| *id).collect();
        let view = json!({ "type": "mailbox", "mailbox_id": place.id });
        let request =
            json!({ "target": { "type": "threads", "ids": ids, "view": view }, "action": action });
        let tokens: Vec<String> = chosen.into_iter().flat_map(|(_, t)| t).collect();
        self.note(format!(
            "user: {action} from {} to {} (conversations {ids:?})",
            place.key,
            tokens.join(" ")
        ));
        let before = (action["type"] == "delete_forever").then(|| self.shown_in(&ids, &place));
        self.files_own(&ids);

        let answer = self.call_or_die("actions.apply", request);
        match answer {
            Ok(done) => self.undo = done["undo"].as_i64().map(|a| (a, ids.clone())),
            Err(Refusal::Gone) => {}
            Err(Refusal::No(status, error)) => self.refused("actions.apply", status, &error),
        }
        self.look_at(&ids);
        let stays = [
            "mark_read",
            "mark_unread",
            "star",
            "unstar",
            "snooze",
            "mute",
            "add_label",
            "remove_label",
        ];
        if !stays.contains(&action["type"].as_str().unwrap()) {
            for token in &tokens {
                if let Some(letter) = self.letters.get_mut(token) {
                    letter.moved.0 = true;
                    letter.may_be_twice(self.user.server);
                }
            }
        }
        if matches!(action["type"].as_str(), Some("snooze" | "mute")) {
            // What becomes of a letter about the same matter that is still on its way is for the program to decide.
            let matters: BTreeSet<usize> = tokens
                .iter()
                .filter_map(|t| self.letters.get(t))
                .map(|l| l.conversation)
                .collect();
            for letter in self
                .letters
                .values_mut()
                .filter(|l| l.id.is_none() && matters.contains(&l.conversation))
            {
                (letter.whose, letter.wanted) = (Whose::Both, None);
            }
        }
        for token in before.into_iter().flatten() {
            if !self.is_shown(&token, &ids) {
                self.deleted(&token);
            }
        }
    }

    /// Every now and then the program dies while it is at it.
    fn call_or_die(&mut self, method: &str, params: Value) -> Result<Value, Refusal> {
        let killer = self.dice.percent(8).then(|| {
            let (pid, after) = (self.program.pid(), self.dice.between(0, 40));
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(after));
                signal(pid, "KILL");
            })
        });
        let answer = self.program.call(method, params);
        if let Some(killer) = killer {
            killer.join().unwrap();
            self.program.kill();
            self.note(format!(
                "program: was killed meanwhile, {}",
                if answer.is_ok() {
                    "after its answer"
                } else {
                    "without an answer"
                }
            ));
            self.program.start();
        }
        answer
    }

    fn action(&mut self, place: &Mailbox, boxes: &[Mailbox]) -> Value {
        let multi = self.user.server == Server::Stalwart;
        let is_folder = |m: &&Mailbox| !m.is_label && !m.usual;
        let folders: Vec<_> = boxes
            .iter()
            .filter(|m| m.id != place.id && (if multi { !m.usual } else { is_folder(m) }))
            .collect();
        let labels: Vec<_> = boxes.iter().filter(|m| m.is_label && !m.usual).collect();
        let mut all = vec!["mark_read", "mark_unread", "star", "unstar"];
        all.extend(match place.key.as_str() {
            "trash" => ["move_to_inbox", "delete_forever", "delete_forever"],
            "junk" => ["not_junk", "delete_forever", "trash"],
            "inbox" => ["archive", "archive", "trash"],
            _ => ["move_to_inbox", "archive", "trash"],
        });
        if place.key == "inbox" {
            all.extend(["snooze", "mute", "junk"]);
        }
        if !folders.is_empty() {
            all.extend(["move", "move", "move"]);
        }
        if !labels.is_empty() {
            all.extend(["add_label", "add_label", "remove_label"]);
        }
        let kind = *self.dice.pick(&all).unwrap();
        match kind {
            "move" => json!({ "type": kind, "mailbox_id": self.dice.pick(&folders).unwrap().id }),
            "add_label" | "remove_label" => {
                json!({ "type": kind, "mailbox_id": self.dice.pick(&labels).unwrap().id })
            }
            "snooze" => {
                json!({ "type": kind, "until": now() + 24 * 3600 + self.dice.between(0, 3600) as i64 })
            }
            _ => json!({ "type": kind }),
        }
    }

    /// Letters of these conversations that the program shows in this mailbox.
    fn shown_in(&mut self, threads: &[i64], place: &Mailbox) -> Vec<String> {
        let mut out = Vec::new();
        for id in threads {
            let Ok(thread) = self.program.call("threads.get", json!({ "thread_id": id })) else {
                continue;
            };
            for m in thread["messages"].as_array().unwrap() {
                if m["mailbox_ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|b| b.as_i64() == Some(place.id))
                {
                    out.extend(token_of(m));
                }
            }
        }
        out
    }

    fn is_shown(&mut self, token: &str, threads: &[i64]) -> bool {
        threads.iter().any(|id| {
            match self.program.call("threads.get", json!({ "thread_id": id })) {
                Ok(thread) => thread["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| token_of(m).as_deref() == Some(token)),
                Err(_) => false,
            }
        })
    }

    fn deleted(&mut self, token: &str) {
        let letter = self.letters.get_mut(token).unwrap();
        letter.may_be_gone = true;
        letter.must_be_gone = letter.whose != Whose::Both && !letter.copied;
        letter.wanted = None;
        letter.decided = None;
    }

    /// The user looks at what they have done. From now on it has to stay like that.
    fn look_at(&mut self, threads: &[i64]) {
        let boxes: BTreeMap<i64, String> = self
            .mailboxes()
            .into_iter()
            .map(|m| (m.id, m.key))
            .collect();
        for id in threads {
            let thread = match self.program.call("threads.get", json!({ "thread_id": id })) {
                Ok(thread) => thread,
                Err(Refusal::No(404, _)) => continue,
                Err(e) => {
                    self.problem(format!("conversation {id} cannot be shown: {e:?}"));
                    continue;
                }
            };
            let decided = (thread["snoozed_until"].as_i64(), thread["muted"] == true);
            let shown: BTreeSet<String> = thread["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(token_of)
                .collect();
            for m in thread["messages"].as_array().unwrap() {
                let Some(token) = token_of(m) else { continue };
                let id = m["id"].as_i64().unwrap();
                let look = look_of(m, &boxes);
                self.threads
                    .entry(thread["id"].as_i64().unwrap())
                    .or_default()
                    .insert(token.clone());
                let Some(letter) = self.letters.get(&token) else {
                    continue;
                };
                // An answer the program has not heard of yet brings the conversation back.
                let complete = self.conversations.get(letter.conversation).is_none_or(|c| {
                    c.letters
                        .iter()
                        .all(|t| shown.contains(t) || self.letters[t].may_be_gone)
                });
                let letter = self.letters.get_mut(&token).unwrap();
                match letter.whose {
                    Whose::User => {
                        (letter.wanted, letter.decided) = (Some(look), complete.then_some(decided))
                    }
                    // It has come into the conversation while the user was choosing.
                    Whose::Device => (letter.whose, letter.wanted) = (Whose::Both, None),
                    Whose::Both => {}
                }
                let first = *letter.id.get_or_insert(id);
                if letter.is_another_now(id) {
                    self.problem(format!("{token} was message {first} and is {id} now"));
                }
            }
        }
    }

    fn user_undoes(&mut self) {
        let Some((action, threads)) = self.undo.take() else {
            return;
        };
        self.note(format!("user: undo {action} (conversations {threads:?})"));
        match self
            .program
            .call("actions.undo", json!({ "action_id": action }))
        {
            Ok(_) => {}
            Err(Refusal::No(status, error)) => self.refused("actions.undo", status, &error),
            Err(Refusal::Gone) => self.problem("the program ended by itself"),
        }
        self.look_at(&threads);
    }

    fn new_name(&mut self, kind: char) -> String {
        self.names += 1;
        let suffix = self.suffix();
        format!("{kind}{}-{suffix}", self.names)
    }

    /// Names have to survive every encoding.
    fn suffix(&mut self) -> String {
        let words = [
            "plain",
            "Übung",
            "R&D",
            "two words",
            "請求書",
            "отпуск",
            "a+b",
            "100%",
        ];
        format!(
            "{} {}",
            self.dice.pick(&words).unwrap(),
            self.dice.below(1000)
        )
    }

    fn user_changes_folders(&mut self) {
        let boxes = self.mailboxes();
        let own: Vec<Mailbox> = boxes.iter().filter(|m| !m.usual).cloned().collect();
        let folders: Vec<Mailbox> = own
            .iter()
            .filter(|m| !m.is_label || self.user.server == Server::Stalwart)
            .cloned()
            .collect();
        match (self.dice.below(10), self.dice.pick(&folders).cloned()) {
            (0..3, Some(m)) => {
                let name = format!("{}-{}", m.key, self.suffix());
                self.note(format!("user: renames {} to {name}", m.key));
                let change = json!({ "mailbox_id": m.id, "name": name, "color": null, "hidden": null, "synced": null, "role": null, "parent_id": null });
                if let Err(Refusal::No(status, error)) =
                    self.program.call("mailboxes.update", change)
                {
                    self.refused("mailboxes.update", status, &error);
                }
            }
            (3..6, Some(m)) if boxes.iter().all(|b| b.parent != Some(m.id)) => {
                self.note(format!("user: deletes {}", m.key));
                // Mail that the program has not seen yet may be in there as well.
                let inside: Vec<i64> = self.rows(m.id).into_iter().map(|(id, _)| id).collect();
                // It goes with everything in it, also with the folders that another device has made there just now.
                let names = self
                    .tb
                    .imap(&self.user)
                    .folders()
                    .into_iter()
                    .map(|f| f.name);
                let of_it = |name: &String| name.split(['/', '.']).any(|part| key(part) == m.key);
                let gone: BTreeSet<String> = names
                    .filter(of_it)
                    .map(|name| key(&name))
                    .chain([m.key.clone()])
                    .collect();
                let answer = self
                    .program
                    .call("mailboxes.delete", json!({ "mailbox_id": m.id }));
                self.folders.retain(|folder| !gone.contains(folder));
                for letter in self.letters.values_mut() {
                    if letter
                        .wanted
                        .as_ref()
                        .is_some_and(|w| !w.places.is_disjoint(&gone))
                    {
                        letter.wanted = None;
                    }
                }
                match answer {
                    // Everything is in the trash now, where the user can see it.
                    Ok(_) => self.look_at(&inside),
                    Err(Refusal::No(status, error)) => {
                        self.refused("mailboxes.delete", status, &error)
                    }
                    Err(Refusal::Gone) => self.problem("the program ended by itself"),
                }
            }
            (6, _) => {
                let name = self.new_name('l').split('-').next().unwrap().to_owned();
                self.user_creates(name, "label", None);
            }
            (n, parent) => {
                let name = self.new_name('f');
                self.user_creates(name, "folder", parent.filter(|_| n == 9));
            }
        }
    }

    fn user_creates(&mut self, name: String, kind: &str, parent: Option<Mailbox>) {
        self.note(format!(
            "user: creates the {kind} {name} in {:?}",
            parent.as_ref().map(|p| &p.key)
        ));
        let request = json!({ "account_id": self.account, "name": name, "parent_id": parent.map(|p| p.id), "kind": kind, "color": null });
        match self.program.call("mailboxes.create", request) {
            Ok(_) => _ = self.folders.insert(key(&name)),
            Err(Refusal::No(status, error)) => self.refused("mailboxes.create", status, &error),
            Err(Refusal::Gone) => self.problem("the program ended by itself"),
        }
    }

    fn user_empties_the_trash(&mut self) {
        let Some(trash) = self.mailboxes().into_iter().find(|m| m.key == "trash") else {
            return;
        };
        self.note("user: empties the trash");
        let rows = self.rows(trash.id);
        let ids: Vec<i64> = rows.iter().map(|(id, _)| *id).collect();
        let shown = self.shown_in(&ids, &trash);
        let on_server = sides::on_server(self.tb, &self.user);
        let there = on_server
            .iter()
            .filter(|c| c.look.places.contains("trash"))
            .map(|c| c.token.clone());
        for token in shown.into_iter().chain(there) {
            let letter = self.letters.get_mut(&token).unwrap();
            letter.may_be_gone = true;
            letter.wanted = None;
        }
        if let Err(Refusal::No(status, error)) = self
            .program
            .call("mailboxes.empty", json!({ "mailbox_id": trash.id }))
        {
            self.refused("mailboxes.empty", status, &error);
        }
    }

    fn user_marks_a_whole_list(&mut self) {
        let boxes = self.mailboxes();
        let Some(place) = self
            .dice
            .pick(&boxes)
            .filter(|m| m.key != "drafts")
            .cloned()
        else {
            return;
        };
        let view = json!({ "type": "mailbox", "mailbox_id": place.id });
        let page = self.program.ask(
            "threads.list",
            json!({ "view": view, "offset": 0, "limit": 1 }),
        );
        let action = *self
            .dice
            .pick(&["mark_read", "mark_unread", "star", "unstar"])
            .unwrap();
        let rows = self.rows(place.id);
        self.note(format!(
            "user: {action} everything in {} ({} conversations)",
            place.key,
            rows.len()
        ));
        for token in rows.iter().flat_map(|(_, tokens)| tokens) {
            if let Some(letter) = self
                .letters
                .get_mut(token)
                .filter(|l| l.whose == Whose::Device)
            {
                letter.whose = Whose::Both;
                letter.wanted = None;
            }
        }
        let target = json!({ "type": "everything", "view": view, "up_to": page["up_to"] });
        match self.program.call(
            "actions.apply",
            json!({ "target": target, "action": { "type": action } }),
        ) {
            Ok(_) => {}
            Err(Refusal::No(status, error)) => self.refused("actions.apply", status, &error),
            Err(Refusal::Gone) => self.problem("the program ended by itself"),
        }
        let ids: Vec<i64> = rows.into_iter().map(|(id, _)| id).collect();
        self.look_at(&ids);
    }

    fn user_reads(&mut self) {
        let boxes = self.mailboxes();
        let Some(place) = self.dice.pick(&boxes).cloned() else {
            return;
        };
        let rows = self.rows(place.id);
        let Some((id, _)) = self.dice.pick(&rows).cloned() else {
            return;
        };
        let Ok(thread) = self.program.call("threads.get", json!({ "thread_id": id })) else {
            return;
        };
        let messages = thread["messages"].as_array().unwrap().clone();
        let Some(m) = self.dice.pick(&messages) else {
            return;
        };
        self.reads(m);
    }

    /// The text has to be that of this letter, whatever has happened to its address.
    fn reads(&mut self, message: &Value) {
        let Some(token) = token_of(message) else {
            return;
        };
        self.note(format!("user: reads {token}"));
        match self.program.call(
            "messages.body",
            json!({ "message_id": message["id"], "load_images": false }),
        ) {
            Ok(body)
                if body["html"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("This is letter {token}.")) => {}
            Ok(body) => self.problem(format!("{token} has the text {}", body["html"])),
            Err(Refusal::No(status, error)) => self.refused("messages.body", status, &error),
            Err(Refusal::Gone) => self.problem("the program ended by itself"),
        }
    }

    /// Some things cannot work while the network is away, or when somebody else was quicker.
    fn refused(&mut self, method: &str, status: u16, error: &Value) {
        let kind = error["kind"].as_str().unwrap_or_default().to_owned();
        self.note(format!(
            "program: {method} is refused with {status}: {error}"
        ));
        let harmless = [
            "network",
            "timeout",
            "offline",
            "not_found",
            "conflict",
            "invalid",
            "unsupported",
        ];
        if !harmless.contains(&kind.as_str()) {
            self.problem(format!("{method} was refused: {error}"));
        }
    }

    // What arrives, and what another device does

    fn raw(&mut self, token: &str, conversation: usize) -> Vec<u8> {
        let before = &self.conversations[conversation].letters;
        let id = |t: &str| format!("<{t}.{}@example.org>", self.user.local());
        let subject = if before.is_empty() {
            format!("Matter {conversation}")
        } else {
            format!("Re: Matter {conversation}")
        };
        let mut raw = format!(
            "From: Writer of {token} <{token}@example.org>\r\nTo: <{}>\r\nSubject: {subject}\r\nMessage-ID: {}\r\n\
             Date: Wed, 23 Dec 2026 {:02}:{:02}:{:02} +0000\r\nMIME-Version: 1.0\r\n",
            self.user.name,
            id(token),
            self.letters.len() / 3600 % 24,
            self.letters.len() / 60 % 60,
            self.letters.len() % 60,
        );
        if let Some(last) = before.last() {
            let all: Vec<String> = before.iter().map(|t| id(t)).collect();
            raw.push_str(&format!(
                "In-Reply-To: {}\r\nReferences: {}\r\n",
                id(last),
                all.join("\r\n ")
            ));
        }
        let text = format!("This is letter {token}. Viele Grüße, 請求書\r\n");
        let filler = "All work and no play makes a dull day.\r\n";
        match self.dice.below(10) {
            0..6 => raw.push_str(&format!("Content-Type: text/plain; charset=utf-8\r\n\r\n{text}")),
            6..9 => raw.push_str(&format!(
                "Content-Type: multipart/alternative; boundary=b1\r\n\r\n--b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\
                 --b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>{text}</p>{}\r\n--b1--\r\n",
                filler.repeat(self.dice.below(200))
            )),
            // Large enough that the network can fail in the middle of it.
            _ => raw.push_str(&format!(
                "Content-Type: multipart/mixed; boundary=b1\r\n\r\n--b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\
                 --b1\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename={token}.bin\r\n\r\n{}--b1--\r\n",
                filler.repeat(self.dice.between(1000, 12_000) as usize)
            )),
        }
        raw.into_bytes()
    }

    /// A new letter, in a new conversation or an old one.
    fn letter(&mut self) -> (String, Vec<u8>) {
        let conversation = if self.conversations.is_empty() || self.dice.percent(70) {
            let whose = match self.dice.below(100) {
                0..45 => Whose::User,
                45..75 => Whose::Device,
                _ => Whose::Both,
            };
            self.conversations.push(Conversation {
                whose,
                letters: Vec::new(),
            });
            self.conversations.len() - 1
        } else {
            self.dice.below(self.conversations.len())
        };
        let token = format!("n{}", self.letters.len() - self.written.len() + 1);
        let raw = self.raw(&token, conversation);
        let mut whose = self.conversations[conversation].whose;
        for t in self.conversations[conversation].letters.clone() {
            let earlier = self.letters.get_mut(&t).unwrap();
            if earlier
                .decided
                .is_some_and(|(snoozed, muted)| snoozed.is_some() || muted)
            {
                // What becomes of every new letter in such a conversation is for the program to decide.
                whose = Whose::Both;
                self.conversations[conversation].whose = whose;
            }
            earlier.decided = None;
        }
        self.conversations[conversation].letters.push(token.clone());
        let letter = Letter {
            conversation,
            whose,
            wanted: None,
            decided: None,
            may_be_gone: false,
            must_be_gone: false,
            copied: false,
            moved: (false, false),
            id: None,
        };
        self.letters.insert(token.clone(), letter);
        (token, raw)
    }

    fn mail_arrives(&mut self) {
        let (token, raw) = self.letter();
        let letter = self.letters.get_mut(&token).unwrap();
        if letter.whose != Whose::Both {
            letter.wanted = Some(Look {
                places: BTreeSet::from(["inbox".into()]),
                ..Look::default()
            });
        }
        let (whose, conversation) = (letter.whose, letter.conversation);
        self.note(format!(
            "server: {token} arrives ({whose:?}, matter {conversation}, {} bytes)",
            raw.len()
        ));
        self.tb.deliver(&self.user, &raw);
    }

    /// Folders that a message can be moved to by another device.
    fn device_folders(&self, imap: &mut Imap) -> Vec<String> {
        let folders = imap
            .folders()
            .into_iter()
            .filter(|f| !f.has_attribute("\\Noselect") && !f.has_attribute("\\NonExistent"));
        folders
            .map(|f| f.name)
            .filter(|n| !["drafts", "sent"].contains(&key(n).as_str()))
            .collect()
    }

    /// A letter that the device may touch, with all places where it is now.
    fn device_picks(&mut self, imap: &mut Imap) -> Option<(String, Vec<(String, u32)>)> {
        let is_free = |t: &String, l: &Letter| {
            l.whose != Whose::User && !l.must_be_gone && !self.written.contains_key(t)
        };
        let free: Vec<String> = self
            .letters
            .iter()
            .filter(|(t, l)| is_free(t, l))
            .map(|(t, _)| t.clone())
            .collect();
        let token = self.dice.pick(&free)?.clone();
        let mut at = Vec::new();
        for folder in self.device_folders(imap) {
            // The program may be deleting it at this moment.
            if imap.try_command(&format!("EXAMINE \"{folder}\"")).is_err() {
                return None;
            }
            for m in imap.messages(&folder) {
                if m.message_id
                    .is_some_and(|id| id.starts_with(&format!("{token}.")))
                {
                    at.push((folder.clone(), m.uid));
                }
            }
        }
        (!at.is_empty()).then_some((token, at))
    }

    /// The program can be quicker with what both of them may touch.
    fn device_says(&mut self, imap: &mut Imap, folder: &str, command: &str) -> bool {
        let done = imap
            .try_command(&format!("SELECT \"{folder}\""))
            .and_then(|_| imap.try_command(command));
        if let Err(e) = &done {
            self.note(format!("device: {command} was refused: {e}"));
        }
        done.is_ok()
    }

    fn device_marks(&mut self) {
        let mut imap = self.tb.imap(&self.user);
        let Some((token, at)) = self.device_picks(&mut imap) else {
            return;
        };
        let (add, flag) = (
            self.dice.percent(50),
            *self.dice.pick(&["\\Seen", "\\Flagged"]).unwrap(),
        );
        self.note(format!(
            "device: {}{flag} {token} in {at:?}",
            if add { '+' } else { '-' }
        ));
        for (folder, uid) in &at {
            let command = format!(
                "UID STORE {uid} {}FLAGS.SILENT ({flag})",
                if add { '+' } else { '-' }
            );
            self.device_says(&mut imap, folder, &command);
        }
        if let Some(look) = self.letters.get_mut(&token).unwrap().wanted.as_mut() {
            *(if flag == "\\Seen" {
                &mut look.read
            } else {
                &mut look.starred
            }) = add;
        }
    }

    fn device_moves(&mut self) {
        let mut imap = self.tb.imap(&self.user);
        let Some((token, at)) = self.device_picks(&mut imap) else {
            return;
        };
        let (from, uid) = self.dice.pick(&at).unwrap().clone();
        let folders: Vec<String> = self
            .device_folders(&mut imap)
            .into_iter()
            .filter(|f| at.iter().all(|(a, _)| a != f))
            .collect();
        let Some(to) = self.dice.pick(&folders).cloned() else {
            return;
        };
        self.note(format!("device: moves {token} from {from} to {to}"));
        let done = self.device_says(&mut imap, &from, &format!("UID MOVE {uid} \"{to}\""));
        let letter = self.letters.get_mut(&token).unwrap();
        letter.moved.1 |= done;
        letter.may_be_twice(self.user.server);
        if let Some(look) = letter.wanted.as_mut().filter(|_| done) {
            look.places.remove(&key(&from));
            look.places.insert(key(&to));
        }
    }

    fn device_copies(&mut self) {
        let mut imap = self.tb.imap(&self.user);
        let Some((token, at)) = self.device_picks(&mut imap) else {
            return;
        };
        let (from, uid) = self.dice.pick(&at).unwrap().clone();
        let folders: Vec<String> = self
            .device_folders(&mut imap)
            .into_iter()
            .filter(|f| at.iter().all(|(a, _)| a != f))
            .collect();
        let Some(to) = self.dice.pick(&folders).cloned() else {
            return;
        };
        self.note(format!("device: copies {token} from {from} to {to}"));
        self.device_says(&mut imap, &from, &format!("UID COPY {uid} \"{to}\""));
        let letter = self.letters.get_mut(&token).unwrap();
        letter.copied = true;
        letter.wanted = None;
    }

    fn device_deletes(&mut self) {
        let mut imap = self.tb.imap(&self.user);
        let Some((token, at)) = self.device_picks(&mut imap) else {
            return;
        };
        self.note(format!("device: deletes {token} in {at:?}"));
        for (folder, uid) in &at {
            self.device_says(
                &mut imap,
                folder,
                &format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"),
            );
            self.device_says(&mut imap, folder, &format!("UID EXPUNGE {uid}"));
        }
        self.deleted(&token);
    }

    fn device_stores(&mut self) {
        let mut imap = self.tb.imap(&self.user);
        let folders = self.device_folders(&mut imap);
        let folder = self.dice.pick(&folders).unwrap().clone();
        let (token, raw) = self.letter();
        let (read, starred) = (self.dice.percent(50), self.dice.percent(20));
        let flags: Vec<&str> = [(read, "\\Seen"), (starred, "\\Flagged")]
            .into_iter()
            .filter(|f| f.0)
            .map(|f| f.1)
            .collect();
        let at = now() - self.dice.between(0, 40 * 24 * 3600) as i64;
        self.note(format!(
            "device: stores {token} in {folder} with {flags:?}, {} bytes",
            raw.len()
        ));
        imap.append(&folder, &raw, &flags, Some(at));
        let letter = self.letters.get_mut(&token).unwrap();
        if letter.whose != Whose::Both {
            letter.wanted = Some(Look {
                places: BTreeSet::from([key(&folder)]),
                read,
                starred,
                answered: false,
            });
        }
    }

    fn device_changes_folders(&mut self) {
        let mut imap = self.tb.imap(&self.user);
        let separator = if self.user.server == Server::Minimal {
            '.'
        } else {
            '/'
        };
        let all = self.device_folders(&mut imap);
        let own: Vec<String> = all
            .iter()
            .filter(|f| self.folders.contains(&key(f)))
            .cloned()
            .collect();
        let encoded = |name: &str| pr_testbed::imap::encode_name(name);
        let Some(folder) = self
            .dice
            .pick(&own)
            .cloned()
            .filter(|_| self.dice.percent(75))
        else {
            let name = encoded(&self.new_name('f'));
            let parent = self.dice.pick(&own).filter(|_| self.dice.percent(30));
            let name = match parent {
                Some(p) => format!("{p}{separator}{name}"),
                None if self.user.server == Server::Minimal => format!("INBOX.{name}"),
                None => name,
            };
            self.note(format!("device: creates {name}"));
            match imap.try_command(&format!("CREATE \"{name}\"")) {
                Ok(_) => _ = self.folders.insert(key(&name)),
                Err(e) => self.note(format!("device: that was refused: {e}")),
            }
            let _ = imap.try_command(&format!("SUBSCRIBE \"{name}\""));
            return;
        };
        let above = folder
            .rsplit_once(separator)
            .map(|(p, _)| format!("{p}{separator}"))
            .unwrap_or_default();
        let is_parent = all
            .iter()
            .any(|f| f.starts_with(&format!("{folder}{separator}")));
        match self.dice.below(10) {
            0..4 => {
                let name = format!(
                    "{above}{}",
                    encoded(&format!("{}-{}", key(&folder), self.suffix()))
                );
                self.note(format!("device: renames {folder} to {name}"));
                if let Err(e) = imap.try_command(&format!("RENAME \"{folder}\" \"{name}\"")) {
                    self.note(format!("device: that was refused: {e}"));
                }
                let _ = imap.try_command(&format!("UNSUBSCRIBE \"{folder}\""));
                let _ = imap.try_command(&format!("SUBSCRIBE \"{name}\""));
            }
            4..6 if !is_parent => {
                let gone = key(&folder);
                let inside: Vec<Copy> = sides::on_server(self.tb, &self.user)
                    .into_iter()
                    .filter(|c| c.look.places.contains(&gone))
                    .collect();
                self.note(format!(
                    "device: deletes the folder {folder} with {:?}",
                    inside.iter().map(|c| &c.token).collect::<Vec<_>>()
                ));
                // Whatever is on its way into this folder can be lost with it.
                for letter in self.letters.values_mut().filter(|l| l.whose == Whose::Both) {
                    letter.may_be_gone = true;
                }
                for letter in self.letters.values_mut() {
                    if letter
                        .wanted
                        .as_ref()
                        .is_some_and(|w| w.places.contains(&gone))
                    {
                        letter.may_be_gone = true;
                        letter.wanted = None;
                    }
                }
                for copy in inside {
                    let letter = self.letters.get_mut(&copy.token).unwrap();
                    letter.may_be_gone = true;
                    letter.wanted = None;
                }
                if let Err(e) = imap.try_command(&format!("DELETE \"{folder}\"")) {
                    self.note(format!("device: that was refused: {e}"));
                } else {
                    self.folders.remove(&gone);
                }
                let _ = imap.try_command(&format!("UNSUBSCRIBE \"{folder}\""));
            }
            6..10 if !is_parent => {
                // The way to give all messages new numbers: a new folder with the old name.
                let aside = format!("{above}{}", encoded(&format!("{}-aside", key(&folder))));
                self.note(format!("device: renumbers {folder}"));
                let steps = [
                    format!("RENAME \"{folder}\" \"{aside}\""),
                    format!("CREATE \"{folder}\""),
                    format!("SELECT \"{aside}\""),
                    format!("UID MOVE 1:* \"{folder}\""),
                    "CLOSE".into(),
                    format!("DELETE \"{aside}\""),
                ];
                for step in steps {
                    if let Err(e) = imap.try_command(&step) {
                        self.note(format!("device: {step} was refused: {e}"));
                    }
                }
            }
            _ => {}
        }
    }

    // What happens in between

    fn network_changes(&mut self) {
        if self.network != Network::Good {
            return self.network_recovers();
        }
        match self.dice.below(8) {
            0 => {
                self.note("network: all connections break");
                self.lines.iter().for_each(Lag::cut);
            }
            1 => {
                self.note("network: is gone");
                self.lines.iter().for_each(|l| l.set_online(false));
                self.network = Network::Gone;
            }
            2 => {
                self.note("network: nothing gets through");
                self.lines.iter().for_each(Lag::stall);
                self.network = Network::Stalled;
            }
            3 => {
                let (rtt, rate) = (
                    self.dice.between(20, 400),
                    self.dice.between(20_000, 400_000),
                );
                self.note(format!("network: {rtt} ms and {rate} bytes per second"));
                for line in &self.lines {
                    line.set_rtt(Duration::from_millis(rtt));
                    line.set_bandwidth(Some(rate), Some(rate));
                }
                self.network = Network::Slow;
            }
            _ => {
                let side = if self.dice.percent(50) {
                    Side::Client
                } else {
                    Side::Server
                };
                let bytes = 1 << self.dice.between(0, 17);
                let bytes = self.dice.between(bytes / 2, bytes);
                let fault = Fault::after_bytes(side, bytes);
                let (fault, how) = match self.dice.below(4) {
                    0 => (fault.reset(), "resets"),
                    1 => {
                        self.network = Network::Stalled;
                        (fault.stall(), "falls silent")
                    }
                    _ => (fault, "ends"),
                };
                let line = self.dice.below(self.lines.len());
                let what = if line == 0 {
                    "a connection"
                } else {
                    "one for sending"
                };
                self.note(format!(
                    "network: {what} {how} after {bytes} bytes of the {side:?}"
                ));
                self.lines[line].inject(fault);
            }
        }
    }

    fn network_recovers(&mut self) {
        self.note(format!(
            "network: is good again after having been {:?}",
            self.network
        ));
        // Those who wait for an answer never get one.
        let forgets = self.network == Network::Stalled && self.dice.percent(50);
        for line in &self.lines {
            if forgets {
                line.cut();
            }
            line.clear_faults();
            line.resume();
            line.set_online(true);
            line.set_rtt(Duration::ZERO);
            line.set_bandwidth(None, None);
        }
        self.network = Network::Good;
    }

    fn program_dies(&mut self) {
        self.note("program: is killed and starts again");
        self.program.kill();
        self.program.start();
    }

    /// What the program has told meanwhile.
    fn hear(&mut self) {
        for event in self.program.events() {
            match event["type"].as_str().unwrap_or_default() {
                "action_failed" => {
                    let threads: Vec<i64> = event["thread_ids"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(Value::as_i64)
                        .collect();
                    let tokens: BTreeSet<String> = threads
                        .iter()
                        .filter_map(|t| self.threads.get(t))
                        .flatten()
                        .cloned()
                        .collect();
                    self.note(format!(
                        "program: {} failed for {tokens:?}: {}",
                        event["action"], event["error"]
                    ));
                    for token in tokens {
                        if let Some(letter) = self.letters.get_mut(&token) {
                            letter.wanted = None;
                            letter.decided = None;
                        }
                    }
                }
                "started" => self.counts.clear(),
                "counts" => {
                    for c in event["counts"].as_array().unwrap() {
                        self.counts
                            .insert(c["mailbox_id"].as_i64().unwrap(), numbers(c));
                    }
                }
                "outbox" => {
                    let item = &event["item"];
                    let error = if item["error"].is_null() {
                        String::new()
                    } else {
                        format!(": {}", item["error"])
                    };
                    self.note(format!(
                        "program: {} is {}{error}",
                        item["subject"], item["state"]
                    ));
                }
                "sync" => {
                    let error = &event["status"]["error"];
                    let kind = error["kind"].as_str().unwrap_or_default();
                    if !["", "network", "timeout", "offline"].contains(&kind) {
                        self.problem(format!("the account is in trouble: {error}"));
                    }
                }
                _ => {}
            }
        }
    }

    // The end

    /// Everything calms down, and the user presses the button for asking the servers.
    pub fn calm(&mut self) {
        self.network_recovers();
        // This one does not tell that a flag has changed. Whoever wants to know has to open the folder and ask there, one
        // folder after the other: only the one on the screen is looked at.
        let silent = self.user.server == Server::Minimal;
        let start = Instant::now();
        let (mut asked, mut turn): (Option<Instant>, usize) = (None, 0);
        let mut last = Vec::new();
        while start.elapsed() < CALM {
            let rested = last.len() > 1;
            if asked.is_none_or(|t| t.elapsed() > Duration::from_secs(15) || silent && rested) {
                let boxes = if silent { self.mailboxes() } else { Vec::new() };
                if boxes.is_empty() {
                    self.note("user: sync now");
                } else {
                    self.rows(boxes[turn % boxes.len()].id);
                    // The engine is told of it a moment after the list has been read.
                    std::thread::sleep(Duration::from_millis(100));
                    turn += 1;
                }
                self.program
                    .ask("accounts.sync_now", json!({ "account_id": null }));
                asked = Some(Instant::now());
            }
            std::thread::sleep(Duration::from_millis(300));
            self.hear();
            let state = self.program.ask("app.bootstrap", json!({}));
            let queued = self.program.ask("app.diagnostics", json!({}))["queued_operations"]
                .as_u64()
                .unwrap();
            let phase = state["sync"][0]["state"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let sent = self.all_sent();
            last = vec![format!(
                "{phase}, {queued} changes are waiting, {}, {sent:?}",
                state["sync"][0]["error"]
            )];
            if queued == 0 && phase == "idle" && sent.is_ok() {
                last.extend(self.disagreement());
                if last.len() == 1 {
                    let help = if !silent
                        && asked.is_some_and(|a| a.duration_since(start) > Duration::from_secs(1))
                    {
                        ", after being asked again"
                    } else {
                        ""
                    };
                    self.note(format!(
                        "both sides agree after {:.1} s{help}",
                        start.elapsed().as_secs_f64()
                    ));
                    self.letters
                        .values_mut()
                        .for_each(|l| l.moved = (false, false));
                    // What the server has refused is told once nothing more is refused for a second.
                    std::thread::sleep(Duration::from_millis(1500));
                    return self.hear();
                }
            }
        }
        self.problem(format!(
            "after {CALM:?} the two sides do not agree:\n  {}",
            last.join("\n  ")
        ));
    }

    /// What the lists show, and what the server has. The program may show several copies of a letter as one.
    fn disagreement(&mut self) -> Vec<String> {
        let server = by_letter(
            sides::on_server(self.tb, &self.user)
                .into_iter()
                .map(|c| (c.token, c.look)),
        );
        let threads = self.listed();
        let drafts = self.drafts(&threads);
        let program = by_letter(
            self.shown(&threads)
                .into_iter()
                .map(|(token, _, look)| (token, look))
                .chain(drafts),
        );
        let mut unfiled = self.unfiled(|token| server.contains_key(token));
        unfiled.extend(self.not_uploaded());
        let tokens: BTreeSet<&String> = server.keys().chain(program.keys()).collect();
        let differ = tokens
            .into_iter()
            .filter(|t| match (server.get(*t), program.get(*t)) {
                (Some(a), Some(b)) if a.len() == b.len() => a != b,
                (Some(a), Some(b)) => places(a) != places(b),
                _ => true,
            });
        let differ = differ.map(|t| {
            format!(
                "{t}: the server has {:?}, the program shows {:?}",
                server.get(t),
                program.get(t)
            )
        });
        differ.chain(unfiled).collect()
    }

    /// Every conversation that is in some list.
    fn listed(&mut self) -> BTreeSet<i64> {
        // What is snoozed is in the inbox, but not in its list.
        let mut rows = self.list(&json!({ "type": "snoozed", "account_id": null }));
        rows.extend(self.mailboxes().iter().flat_map(|m| self.rows(m.id)));
        rows.into_iter().map(|(id, _)| id).collect()
    }

    /// Every letter in these conversations, as the program shows it. What is in the outbox is nowhere yet.
    fn shown(&mut self, threads: &BTreeSet<i64>) -> Vec<(String, Value, Look)> {
        let names: BTreeMap<i64, String> = self
            .mailboxes()
            .into_iter()
            .map(|m| (m.id, m.key))
            .collect();
        let mut out = Vec::new();
        for id in threads {
            let Ok(thread) = self.program.call("threads.get", json!({ "thread_id": id })) else {
                continue;
            };
            for m in thread["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["outbox"].is_null())
            {
                out.push((
                    token_of(m).unwrap_or_else(|| m.to_string()),
                    m.clone(),
                    look_of(m, &names),
                ));
            }
        }
        out
    }

    /// Everything that has to be true once both sides agree.
    pub fn check(&mut self) {
        let threads = self.listed();
        for (token, message, _) in self.shown(&threads) {
            self.reads(&message);
            let id = message["id"].as_i64().unwrap();
            let letter = &self.letters[&token];
            if letter.is_another_now(id) {
                self.problem(format!(
                    "{token} was message {:?} and is {id} now",
                    self.letters[&token].id
                ));
            }
        }
        self.check_folders();
        self.check_counts();
        self.check_decisions();
        self.check_drafts();
        self.program.stop();
        let kept = sides::in_store(&self.program.data());
        let server = sides::on_server(self.tb, &self.user);
        let difference = sides::difference(&server, &kept.copies);
        if !difference.is_empty() {
            self.problem(format!(
                "the store is not what the server has:\n  {}",
                difference.join("\n  ")
            ));
        }
        if !kept.wrong.is_empty() || kept.queued > 0 {
            self.problem(format!(
                "the store is wrong: {:?}, {} changes are waiting",
                kept.wrong, kept.queued
            ));
        }
        let left = sides::left_behind(self.tb, &self.user);
        if !left.is_empty() {
            self.problem(format!("marked as deleted, and never removed: {left:?}"));
        }
        self.check_written(&server);
        for (token, letter) in self
            .letters
            .iter()
            .filter(|(t, _)| !self.written.contains_key(*t))
        {
            let copies: Vec<&Look> = server
                .iter()
                .filter(|c| c.token == *token)
                .map(|c| &c.look)
                .collect();
            let wrong = match (&letter.wanted, copies.as_slice()) {
                _ if letter.must_be_gone => !copies.is_empty(),
                (_, []) => !letter.may_be_gone,
                // Answers are checked with the letters of the user.
                (Some(wanted), [one]) => {
                    (&wanted.places, wanted.read, wanted.starred)
                        != (&one.places, one.read, one.starred)
                }
                (None, [_]) => false,
                (_, _) => !letter.copied,
            };
            if wrong {
                self.problems.push(format!(
                    "{token} should be {letter:?}, and the server has {copies:?}"
                ));
            }
        }
        for copy in &server {
            if !self.letters.contains_key(&copy.token) {
                self.problems.push(format!("nobody has written {copy:?}"));
            }
        }
    }

    fn check_folders(&mut self) {
        let mut imap = self.tb.imap(&self.user);
        let server: BTreeSet<String> = imap
            .folders()
            .iter()
            .filter(|f| !f.has_attribute("\\Noselect") && !f.has_attribute("\\NonExistent"))
            .map(|f| key(&f.name))
            .collect();
        let boxes = self.mailboxes();
        let program: BTreeSet<String> = boxes
            .iter()
            .filter(|m| {
                !(m.is_label && m.key.starts_with('l') && self.user.server != Server::Stalwart)
            })
            .map(|m| m.key.clone())
            .collect();
        // One that nobody has needed yet exists only here.
        let missing: Vec<_> = server
            .symmetric_difference(&program)
            .filter(|k| *k != "archive")
            .collect();
        if !missing.is_empty() {
            self.problem(format!(
                "only one side has {missing:?}: the server {server:?}, the program {program:?}"
            ));
        }
        let gone: Vec<_> = self
            .folders
            .iter()
            .filter(|k| !k.starts_with('l') && !server.contains(*k))
            .cloned()
            .collect();
        if !gone.is_empty() {
            self.problem(format!("nobody has deleted the folders {gone:?}"));
        }
    }

    /// The numbers beside the mailboxes: when asked, as told, and what is in the lists. What is not kept here has none.
    /// A conversation is unread for a mailbox if something in this mailbox is. Its row is bold for less than that.
    fn check_counts(&mut self) {
        // The numbers are told a moment after the change, and reading the letters has taken a while.
        std::thread::sleep(Duration::from_millis(1500));
        self.hear();
        let all = self.program.ask("mailboxes.list", json!({}));
        for m in all
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["selectable"] == true && m["synced"] == true)
        {
            let id = m["id"].as_i64().unwrap();
            let rows = self
                .program
                .rows(&json!({ "type": "mailbox", "mailbox_id": id }));
            // Copies of a message are shown as one. Then nobody can see which of them is not read.
            let (mut surely, mut perhaps) = (0, 0);
            for row in &rows {
                let thread = self
                    .program
                    .ask("threads.get", json!({ "thread_id": row["id"] }));
                let unread = thread["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|m| m["unread"] == true);
                let places: Vec<_> = unread
                    .map(|m| m["mailbox_ids"].as_array().unwrap().clone())
                    .filter(|p| p.contains(&json!(id)))
                    .collect();
                surely += u64::from(places.iter().any(|p| p.len() == 1));
                perhaps += u64::from(!places.is_empty());
            }
            let asked = numbers(m);
            let told = self.counts.get(&id).copied().unwrap_or(asked);
            if asked.0 != rows.len() as u64
                || !(surely..=perhaps).contains(&asked.1)
                || told != asked
            {
                self.problem(format!(
                    "{} has {} conversations, {surely} to {perhaps} of them unread, the count is {asked:?}, and the interface was told {told:?}",
                    m["name"],
                    rows.len()
                ));
            }
        }
    }

    fn check_decisions(&mut self) {
        let threads: Vec<i64> = self.threads.keys().copied().collect();
        for id in threads {
            let Ok(thread) = self.program.call("threads.get", json!({ "thread_id": id })) else {
                continue;
            };
            let is = (thread["snoozed_until"].as_i64(), thread["muted"] == true);
            for m in thread["messages"].as_array().unwrap().clone() {
                let Some(token) = token_of(&m) else { continue };
                let decided = self.letters[&token].decided;
                if decided.is_some_and(|d| d != is) {
                    self.problem(format!(
                        "the user had decided {decided:?} about {token}, and now it is {is:?}"
                    ));
                }
            }
        }
    }
}

/// Of a mailbox, or in the news about it.
fn numbers(of: &Value) -> (u64, u64) {
    (
        of["total"].as_u64().unwrap(),
        of["unread"].as_u64().unwrap(),
    )
}

/// What this test calls a message of the program.
fn token_of(message: &Value) -> Option<String> {
    let writer = message["from"]["email"]
        .as_str()?
        .strip_suffix("@example.org");
    writer
        .map(str::to_owned)
        .or_else(|| own_token(message["subject"].as_str()?))
}

fn look_of(message: &Value, boxes: &BTreeMap<i64, String>) -> Look {
    let places = message["mailbox_ids"].as_array().unwrap().iter().map(|id| {
        let id = id.as_i64().unwrap();
        boxes
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("mailbox {id}"))
    });
    Look {
        places: places.collect(),
        read: message["unread"] == false,
        starred: message["starred"] == true,
        answered: message["answered"] == true,
    }
}

/// The copies of every letter.
fn by_letter(copies: impl Iterator<Item = (String, Look)>) -> BTreeMap<String, Vec<Look>> {
    let mut out: BTreeMap<String, Vec<Look>> = BTreeMap::new();
    for (token, look) in copies {
        out.entry(token).or_default().push(look);
    }
    out.values_mut().for_each(|looks| looks.sort());
    out
}

fn places(copies: &[Look]) -> BTreeSet<&String> {
    copies.iter().flat_map(|c| &c.places).collect()
}
