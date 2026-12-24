//! Two clients change the same mailbox, one of them over a line that breaks again and again. In the
//! end both, and a third one that has never seen the mailbox before, have to agree with a model.
//!
//! `EWS_SEED` and `EWS_STEPS` make it another run or a longer one.

use super::client::Client;
use super::model::{self, Mail, Mails};
use super::relay::{Fault, Relay};
use super::store::Row;
use super::*;
use pr_types::*;
use rand::rngs::SmallRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use std::collections::BTreeSet;
use std::time::Duration;

const LABELS: [&str; 3] = ["Blue", "Follow up", "A & B"];

struct Actor {
    name: &'static str,
    client: Client,
    /// The line, if it is a bad one.
    relay: Option<Relay>,
}

struct World {
    random: SmallRng,
    /// What should be there, by [`key`].
    mails: Mails,
    folders: Vec<String>,
    drafts: String,
    /// What somebody has flagged or labelled since the last time that everybody was up to date.
    touched: BTreeSet<String>,
    log: Vec<String>,
}

/// No two messages have the same subject, except copies in different folders.
fn key(subject: &str, folder: &str) -> String {
    format!("{subject} in {folder}")
}

fn folder_of(row: &Row) -> &str {
    let folder = row.mailboxes.iter().find(|m| !m.starts_with("kw:"));
    folder.expect("a folder")
}

pub async fn two_clients_and_a_bad_line(user: &User) {
    let number = |name: &str| std::env::var(name).ok().and_then(|n| n.parse::<u64>().ok());
    let steps = number("EWS_STEPS").unwrap_or(40);
    let setup = user.provider();
    for name in ["Projects", "Invoices"] {
        create_folder(&setup, name, None).await.unwrap();
    }
    let relay = Relay::new(user).await;
    let mut ours = Actor {
        name: "ours",
        client: Client::with(user.provider_at(&relay.url)).await,
        relay: Some(relay),
    };
    let mut theirs = Actor {
        name: "theirs",
        client: Client::new(user).await,
        relay: None,
    };
    let own = theirs.client.mailboxes.iter();
    let own = own.filter(|m| m.path == ["Projects"] || m.path == ["Invoices"]);
    let mut folders: Vec<String> = own.map(|m| m.remote_id.clone()).collect();
    folders.extend([MailboxRole::Inbox, MailboxRole::Trash].map(|r| theirs.client.folder(r)));
    let mut world = World {
        random: SmallRng::seed_from_u64(number("EWS_SEED").unwrap_or(7)),
        mails: Mails::new(),
        folders,
        drafts: theirs.client.folder(MailboxRole::Drafts),
        touched: BTreeSet::new(),
        log: Vec::new(),
    };
    let mut hits = 0;
    for step in 0..steps {
        for actor in [&mut theirs, &mut ours] {
            for change in 0..world.random.random_range(1..4) {
                let name = format!("{} {step}.{change}", actor.name);
                actor.change(&mut world, &name).await;
                hits += actor.repair();
            }
        }
        for actor in [&mut ours, &mut theirs] {
            actor.sync(&mut world).await;
            hits += actor.repair();
            world.check(&actor.client, actor.name);
        }
        world.touched.clear();
    }
    println!("{hits} broken connections, {} messages", world.mails.len());
    assert!(hits > steps as usize / 4, "{hits}");

    let fresh = Client::new(user).await;
    world.check(&fresh, "a new client");
    for actor in [&ours, &theirs] {
        for (row, new) in actor.client.store.rows().iter().zip(fresh.store.rows()) {
            assert_eq!(row.id, new.id);
            assert_eq!(
                (&row.global_id, &row.thread, &row.revision),
                (&new.global_id, &new.thread, &new.revision),
                "{}",
                row.headers.subject
            );
            assert_eq!((&row.parts, row.size), (&new.parts, new.size));
            assert_eq!(row.preview, new.preview);
        }
    }
}

impl World {
    fn note(&mut self, actor: &Actor, what: impl Into<String>) {
        self.log.push(format!("{}: {}", actor.name, what.into()));
    }

    fn check(&self, client: &Client, name: &str) {
        let there = |row: &Row, folder: &str| key(&row.headers.subject, folder);
        let found = model::in_store_by(&client.store, &self.mails, there);
        if let Err(difference) = model::compare(name, &found, &self.mails) {
            panic!("{}\n{difference}", self.log.join("\n"));
        }
    }

    fn add(&mut self, subject: &str, folder: &str, received_at: i64, read: bool, draft: bool) {
        let mail = Mail {
            folder: folder.to_owned(),
            subject: subject.to_owned(),
            received_at,
            read,
            flagged: false,
            draft,
            verb: None,
            labels: BTreeSet::new(),
        };
        self.mails.insert(key(subject, folder), mail);
    }

    fn fault(&mut self) -> Fault {
        match self.random.random_range(0..3) {
            0 => Fault::CutRequest(self.random.random_range(0..4000)),
            1 => Fault::LoseAnswer(self.random.random_range(0..3000)),
            _ => Fault::CutAnswer(self.random.random_range(0..6000)),
        }
    }

    fn some<T: Copy>(&mut self, all: &[T]) -> Vec<T> {
        let some = all.iter().filter(|_| self.random.random_bool(0.3));
        some.copied().collect()
    }
}

impl Actor {
    /// The line breaks once somewhere in what comes next, or not at all.
    fn arm(&self, world: &mut World) {
        if let Some(relay) = self
            .relay
            .as_ref()
            .filter(|_| world.random.random_bool(0.6))
        {
            let fault = world.fault();
            world.note(self, format!("  {fault:?}"));
            relay.arm(fault);
        }
    }

    /// Says whether it was broken.
    fn repair(&self) -> usize {
        usize::from(self.relay.as_ref().is_some_and(Relay::disarm))
    }

    async fn sync(&mut self, world: &mut World) {
        for _ in 0..50 {
            self.arm(world);
            match self.client.store.sync_all(&self.client.provider).await {
                Ok(scopes) => {
                    self.client.scopes = scopes;
                    return;
                }
                Err(e) => assert!(e.is_transient(), "{e:?}"),
            }
        }
        panic!("it never works");
    }

    async fn insist<'a>(
        &self,
        world: &mut World,
        mut refs: Vec<RemoteRef>,
        op: impl Fn(Vec<RemoteRef>) -> RemoteOp<'a>,
    ) {
        for attempt in 0..50 {
            self.arm(world);
            let result = self
                .client
                .provider
                .apply(op(refs.clone()), attempt > 0)
                .await;
            world.note(self, format!("  {result:?}"));
            match result {
                Ok(outcome) if outcome.failed.is_empty() => return,
                Ok(outcome) => {
                    assert!(outcome.failed.iter().all(|(_, e)| e.is_transient()));
                    refs = outcome.failed.into_iter().map(|(r, _)| r).collect();
                }
                Err(e) => assert!(e.is_transient() || e.kind == ErrorKind::Uncertain, "{e:?}"),
            }
            // The server may still be at work for a connection that is gone.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("it never works");
    }

    /// One change to what this client knows about and the other one has not changed meanwhile.
    async fn change(&self, world: &mut World, name: &str) {
        let known: Vec<(Row, String)> = self
            .client
            .store
            .rows()
            .into_iter()
            .map(|row| {
                let key = key(&row.headers.subject, folder_of(&row));
                (row, key)
            })
            .filter(|(_, key)| world.mails.contains_key(key))
            .collect();
        let count = world.random.random_range(1..6);
        let some: Vec<_> = known.sample(&mut world.random, count).cloned().collect();
        let refs = || {
            some.iter()
                .map(|(row, _)| RemoteRef::Id(row.id.clone()))
                .collect()
        };
        let keys = || {
            some.iter()
                .map(|(_, key)| key.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let to = world.folders.choose(&mut world.random).unwrap().clone();
        let received_at = 1_790_000_000 + world.random.random_range(0..100_000);
        match world.random.random_range(0..10) {
            0..=2 => {
                let read = world.random.random_bool(0.5);
                world.note(self, format!("store {name:?} in {to}"));
                let raw = bytes::Bytes::from(simple(name));
                let op = |_| RemoteOp::Append {
                    mailbox: to.clone(),
                    message: &raw,
                    flags: if read { Flags::SEEN } else { Flags::empty() },
                    received_at: Some(received_at),
                    message_id: message_id(name),
                    replace: None,
                };
                self.insist(world, Vec::new(), op).await;
                world.add(name, &to, received_at, read, false);
            }
            3 => {
                // One that is not the version it was stays beside the new one, whatever has changed.
                let old = known
                    .iter()
                    .find(|(row, key)| row.revision.is_some() && !world.touched.contains(key));
                let old = old.filter(|_| world.random.random_bool(0.7));
                world.note(
                    self,
                    format!("draft {name:?} instead of {:?}", old.map(|o| &o.1)),
                );
                let raw = bytes::Bytes::from(simple(name));
                let drafts = world.drafts.clone();
                let op = |_| RemoteOp::Append {
                    mailbox: drafts.clone(),
                    message: &raw,
                    flags: Flags::SEEN | Flags::DRAFT,
                    received_at: Some(received_at),
                    message_id: message_id(name),
                    replace: old
                        .map(|(row, _)| (RemoteRef::Id(row.id.clone()), row.revision.clone())),
                };
                self.insist(world, Vec::new(), op).await;
                if let Some((_, key)) = old {
                    world.mails.remove(key);
                }
                world.add(name, &drafts, received_at, true, true);
            }
            4 | 5 => {
                let all = [
                    Flags::SEEN,
                    Flags::FLAGGED,
                    Flags::ANSWERED,
                    Flags::FORWARDED,
                ];
                let add: Flags = world.some(&all).into_iter().collect();
                let remove = world.some(&all).into_iter().collect::<Flags>() - add;
                world.note(self, format!("{add:?} not {remove:?}: {}", keys()));
                let op = |refs| RemoteOp::SetFlags { refs, add, remove };
                self.insist(world, refs(), op).await;
                for (_, key) in &some {
                    world.mails.get_mut(key).unwrap().set_flags(add, remove);
                    world.touched.insert(key.clone());
                }
            }
            6 | 7 => {
                let (add, mut remove) = (world.some(&LABELS), world.some(&LABELS));
                remove.retain(|label| !add.contains(label));
                world.note(self, format!("{add:?} not {remove:?}: {}", keys()));
                let ids = |labels: &[&str]| labels.iter().map(|l| format!("kw:{l}")).collect();
                let op = |refs| RemoteOp::SetLabels {
                    refs,
                    add: ids(&add),
                    remove: ids(&remove),
                };
                self.insist(world, refs(), op).await;
                for (_, key) in &some {
                    let labels = &mut world.mails.get_mut(key).unwrap().labels;
                    labels.retain(|label| !remove.contains(&label.as_str()));
                    labels.extend(add.iter().map(|&label| label.to_owned()));
                    world.touched.insert(key.clone());
                }
            }
            8 => {
                // From one folder at a time, and nothing that is there already.
                let Some(from) = some.first().map(|(row, _)| folder_of(row).to_owned()) else {
                    return;
                };
                let some = some.iter().filter(|(row, _)| {
                    folder_of(row) == from
                        && !world.mails.contains_key(&key(&row.headers.subject, &to))
                });
                let some: Vec<_> = some.collect();
                let refs = some
                    .iter()
                    .map(|(row, _)| RemoteRef::Id(row.id.clone()))
                    .collect();
                let copy = world.random.random_bool(0.4);
                let keys: Vec<_> = some.iter().map(|(_, key)| key).collect();
                world.note(self, format!("to {to}, copy: {copy}: {keys:?}"));
                let op = |refs| match copy {
                    true => RemoteOp::Copy {
                        refs,
                        to: to.clone(),
                    },
                    false => RemoteOp::Move {
                        refs,
                        from: from.clone(),
                        to: to.clone(),
                    },
                };
                self.insist(world, refs, op).await;
                for (row, old) in some {
                    let new = Mail {
                        folder: to.clone(),
                        ..world.mails[old].clone()
                    };
                    if !copy {
                        world.mails.remove(old);
                    }
                    world.mails.insert(key(&row.headers.subject, &to), new);
                }
            }
            _ => {
                world.note(self, format!("delete {}", keys()));
                self.insist(world, refs(), |refs| RemoteOp::Delete { refs })
                    .await;
                for (_, key) in &some {
                    world.mails.remove(key);
                }
            }
        }
    }
}
