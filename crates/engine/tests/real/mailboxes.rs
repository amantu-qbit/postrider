//! Lists, mailboxes and searches with real servers. What matters is what another mail program sees there.

use crate::desk::*;
use pr_testbed::imap::{decode_name, encode_name};
use pr_testbed::{Imap, Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

type Config = fn(&Testbed, &User) -> AccountConfig;

const ALL: [(Server, Config); 3] = [
    (Server::Full, imap),
    (Server::Minimal, imap),
    (Server::Stalwart, jmap),
];
/// The texts of letters that are this old are not kept here.
const LONG_AGO: i64 = 1_700_000_000;

/// One came every hour, as the server has noted in it.
fn letter(n: usize) -> Vec<u8> {
    let (day, hour) = (14 + (22 + n) / 24, (22 + n) % 24);
    format!(
        "Received: from mail.example.org by mx.example.com; {day} Nov 2023 {hour:02}:13:20 +0000\r\n\
         From: Ann <ann@example.org>\r\nTo: Me <me@example.com>\r\nSubject: Letter {n}\r\n\
         Message-ID: <{n}@letters.example>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\n\r\n\
         Hello,\r\n\r\nFrom here on it is word{n}x that counts.\r\n>From there, too.\r\nBye\r\n"
    )
    .into_bytes()
}

/// An account with letters in its inbox, on one of the servers.
struct Account {
    d: Desk,
    tb: Testbed,
    user: User,
    id: AccountId,
}

impl Account {
    async fn new(server: Server, config: Config, letters: usize) -> Option<Self> {
        let tb = testbed()?;
        let user = tb.user_on(server, "engine-mailboxes");
        tokio::task::block_in_place(|| {
            let all: Vec<_> = (0..letters).map(letter).collect();
            let at = |i: usize| LONG_AGO + i as i64 * 3600;
            let all: Vec<(&[u8], &[&str], i64)> = all
                .iter()
                .enumerate()
                .map(|(i, l)| (l.as_slice(), &[] as &[&str], at(i)))
                .collect();
            tb.imap(&user).append_all("INBOX", &all);
        });
        let d = Desk::new(&tb).await;
        let id = d.add(&user, config(&tb, &user)).await.unwrap().id;
        let account = Self { d, tb, user, id };
        account.d.until_inbox(id, letters as u32).await;
        account.d.until_idle(id).await;
        Some(account)
    }

    async fn end(self) {
        self.d.engine.stop().await;
        self.tb.remove(&self.user);
    }

    /// As another mail program.
    fn elsewhere<T>(&self, f: impl FnOnce(&mut Imap) -> T) -> T {
        tokio::task::block_in_place(|| f(&mut self.tb.imap(&self.user)))
    }

    /// The letters in every folder on the server. The parts of a name are separated by slashes, whatever the
    /// server puts between them, and what belongs to every name is left out.
    fn there(&self) -> BTreeMap<String, BTreeSet<usize>> {
        self.elsewhere(|imap| {
            let folders = imap.folders();
            let mut out = BTreeMap::new();
            for f in folders {
                let hidden = ["\\Noselect", "\\NonExistent"];
                let is_empty = hidden.iter().any(|a| f.has_attribute(a));
                let messages = if is_empty {
                    Vec::new()
                } else {
                    imap.messages(&f.name)
                };
                let number = |id: &str| id.strip_suffix("@letters.example")?.parse().ok();
                let ids = messages
                    .iter()
                    .filter_map(|m| number(m.message_id.as_deref()?));
                out.insert(self.plain(&f.name, f.separator), ids.collect());
            }
            out
        })
    }
    fn plain(&self, name: &str, separator: Option<char>) -> String {
        let name = decode_name(name);
        let name = match separator {
            Some(s) if s != '/' => name.replace(s, "/"),
            _ => name,
        };
        match self.user.server {
            Server::Minimal => name.strip_prefix("INBOX/").unwrap_or(&name).to_owned(),
            _ => name,
        }
    }

    async fn page(&self, view: View) -> ThreadPage {
        let req = ListReq {
            view,
            offset: 0,
            limit: 200,
            preview: false,
        };
        self.d.engine.threads_list(req).await.unwrap()
    }
    /// Once nothing more is on its way.
    async fn finished(&self, view: View) -> ThreadPage {
        let start = Instant::now();
        loop {
            let page = self.page(view.clone()).await;
            if page.coverage != Coverage::Loading {
                return page;
            }
            assert!(start.elapsed() < LIMIT, "{view:?} goes on loading");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    fn role(&self, role: MailboxRole) -> View {
        View::Role {
            role,
            account_id: Some(self.id),
            category: None,
        }
    }

    async fn all(&self) -> Vec<Mailbox> {
        self.d.engine.mailboxes_list(Empty {}).await.unwrap()
    }
    /// The mailbox with this path, as the interface shows it.
    async fn mailbox(&self, path: &str) -> Mailbox {
        let all = self.all().await;
        let found = all.iter().find(|m| path_of(&all, m) == path);
        found
            .unwrap_or_else(|| panic!("no {path} in {all:#?}"))
            .clone()
    }
    async fn create(
        &self,
        name: &str,
        parent: Option<MailboxId>,
        kind: MailboxKind,
    ) -> ApiResult<Mailbox> {
        let req = CreateMailboxReq {
            account_id: self.id,
            name: name.into(),
            parent_id: parent,
            kind,
            color: None,
        };
        self.d.engine.mailboxes_create(req).await
    }
    async fn update(&self, id: MailboxId, f: impl FnOnce(&mut UpdateMailboxReq)) -> Mailbox {
        let mut req = UpdateMailboxReq {
            mailbox_id: id,
            name: None,
            color: None,
            hidden: None,
            synced: None,
            role: None,
            parent_id: None,
        };
        f(&mut req);
        self.d.engine.mailboxes_update(req).await.unwrap()
    }
    /// The first conversations of the inbox go here.
    async fn file(&self, n: usize, mailbox_id: MailboxId) -> BTreeSet<usize> {
        let inbox = self.role(MailboxRole::Inbox);
        let rows = self.page(inbox.clone()).await.items;
        let ids = rows.iter().take(n).map(|r| r.id).collect();
        let target = Target::Threads {
            ids,
            view: Some(inbox),
        };
        let done = self.act(target, Action::Move { mailbox_id }).await;
        assert_eq!(done.count as usize, n);
        rows.iter()
            .take(n)
            .map(|r| r.subject.trim_start_matches("Letter ").parse().unwrap())
            .collect()
    }
    async fn act(&self, target: Target, action: Action) -> ActionRes {
        self.d
            .engine
            .actions_apply(ActionReq { target, action })
            .await
            .unwrap()
    }
    async fn until_there(
        &self,
        what: &str,
        is: impl Fn(&BTreeMap<String, BTreeSet<usize>>) -> bool,
    ) {
        let start = Instant::now();
        loop {
            let there = self.there();
            if is(&there) {
                return;
            }
            assert!(
                start.elapsed() < LIMIT,
                "{:?}: {what}: {there:?}",
                self.user.server
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

fn path_of(all: &[Mailbox], m: &Mailbox) -> String {
    match all.iter().find(|p| Some(p.id) == m.parent_id) {
        Some(parent) => format!("{}/{}", path_of(all, parent), m.name),
        None => m.name.clone(),
    }
}
fn subjects(page: &ThreadPage) -> BTreeSet<String> {
    page.items.iter().map(|t| t.subject.clone()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn mailboxes_are_made_renamed_and_moved_with_all_that_is_in_them() {
    for (server, config) in ALL {
        let Some(a) = Account::new(server, config, 12).await else {
            return;
        };
        let folder = MailboxKind::Folder;
        let projects = a.create("Projects", None, folder).await.unwrap();
        let old = a.create("Old", Some(projects.id), folder).await.unwrap();
        let older = a.create("Older", Some(old.id), folder).await.unwrap();
        let (one, two) = (a.file(3, old.id).await, a.file(2, older.id).await);
        a.until_there("the mail is filed", |t| {
            t.get("Projects/Old") == Some(&one) && t.get("Projects/Old/Older") == Some(&two)
        })
        .await;

        let name = "Büro & Co – 日本語 ’26";
        let renamed = a.update(projects.id, |r| r.name = Some(name.into())).await;
        assert_eq!((renamed.id, renamed.name.as_str()), (projects.id, name));
        let there = a.there();
        assert_eq!(
            there.get(&format!("{name}/Old")),
            Some(&one),
            "{server:?}: {there:?}"
        );
        assert_eq!(
            there.get(&format!("{name}/Old/Older")),
            Some(&two),
            "{server:?}: {there:?}"
        );

        // Into another one, and out of its own.
        let top = a.create("Top", None, folder).await.unwrap();
        a.update(old.id, |r| r.parent_id = Some(top.id)).await;
        let there = a.there();
        assert_eq!(
            there.get("Top/Old/Older"),
            Some(&two),
            "{server:?}: {there:?}"
        );
        assert!(
            !there.keys().any(|n| n.starts_with(&format!("{name}/"))),
            "{server:?}: {there:?}"
        );
        // Under their old ids, with their mail, and nothing is fetched a second time.
        a.d.until_idle(a.id).await;
        assert_eq!(a.mailbox("Top/Old/Older").await.id, older.id);
        for (id, n) in [(old.id, 3), (older.id, 2)] {
            assert_eq!(
                a.finished(View::Mailbox { mailbox_id: id }).await.total,
                n,
                "{server:?}"
            );
        }
        a.update(old.id, |r| r.parent_id = Some(MailboxId(0))).await;
        assert_eq!(a.there().get("Old/Older"), Some(&two), "{server:?}");
        a.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_is_the_same_everywhere_or_refused() {
    for (server, config) in ALL {
        let Some(a) = Account::new(server, config, 1).await else {
            return;
        };
        let names = [
            "Büro & Co",
            "日本語",
            "a.b",
            "a/b",
            "a\\b",
            "50%",
            "*x",
            "~tilde",
            "\"q\"",
            "é",
            "e\u{301}2",
            "👩‍💻",
            "(x) {y} [z]",
            "  spaces  ",
            "tab\tin",
            "-",
            "INBOX",
            "Trash",
            "Büro & Co",
        ];
        for name in names {
            let made = a.create(name, None, MailboxKind::Folder).await;
            let there = a.there();
            match &made {
                Ok(m) => {
                    // An accent is part of its letter, however it was typed.
                    let name = name.trim().replace("e\u{301}", "é");
                    assert_eq!(m.name, name, "{server:?}");
                    assert!(
                        there.contains_key(&name),
                        "{server:?}: {name:?} is not in {there:?}"
                    );
                }
                Err(e) => {
                    let known = [
                        ErrorKind::Invalid,
                        ErrorKind::Conflict,
                        ErrorKind::Permission,
                    ];
                    assert!(known.contains(&e.kind), "{server:?}: {name:?}: {e:?}");
                    assert!(!e.message.contains(name), "{e:?}");
                }
            }
            eprintln!(
                "{server:?} {name:?}: {:?}",
                made.map(|m| m.name).map_err(|e| (e.kind, e.message))
            );
        }
        a.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mailbox_that_is_not_kept_here_is_shown_as_it_is_on_the_server() {
    for (server, config) in ALL {
        let Some(a) = Account::new(server, config, 8).await else {
            return;
        };
        let far = a
            .create("Far away", None, MailboxKind::Folder)
            .await
            .unwrap();
        let view = View::Mailbox { mailbox_id: far.id };
        let filed = a.file(6, far.id).await;
        a.until_there("the mail is filed", |t| t.get("Far away") == Some(&filed))
            .await;
        a.update(far.id, |r| r.synced = Some(false)).await;
        a.d.until_idle(a.id).await;

        // Another program deletes one, stars one, and puts one there.
        let (gone, starred) = a.elsewhere(|imap| {
            let folders = imap.folders();
            let far = folders
                .iter()
                .find(|f| f.name.ends_with("Far away"))
                .unwrap();
            let all = imap.messages(&far.name);
            imap.expunge(&far.name, &[all[0].uid]);
            imap.store(&far.name, &[all[1].uid], "+FLAGS", &["\\Flagged", "\\Seen"]);
            imap.append(&far.name, &letter(900), &[], Some(LONG_AGO));
            let name = |i: usize| {
                let id = all[i].message_id.clone().unwrap();
                format!("Letter {}", id.trim_end_matches("@letters.example"))
            };
            (name(0), name(1))
        });
        let page = a.finished(view.clone()).await;
        let seen = subjects(&page);
        assert_eq!(
            (page.total, page.coverage),
            (6, Coverage::Complete),
            "{server:?}: {seen:?}"
        );
        assert!(
            seen.contains("Letter 900") && !seen.contains(&gone),
            "{server:?}: {seen:?}, without {gone}"
        );
        let row = page.items.iter().find(|r| r.subject == starred).unwrap();
        assert!(row.starred && row.unread_count == 0, "{server:?}: {row:?}");

        // Kept again, everything is as before.
        a.update(far.id, |r| r.synced = Some(true)).await;
        a.d.until("it is complete", async || {
            let page = a.page(view.clone()).await;
            (page.total, page.coverage) == (6, Coverage::Complete)
        })
        .await;
        a.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_finds_what_is_too_old_to_be_here() {
    for (server, config) in ALL {
        let Some(a) = Account::new(server, config, 30).await else {
            return;
        };
        // Some servers make their index after they have taken the mail.
        a.d.until("the server finds it", async || {
            a.elsewhere(|imap| {
                imap.command("EXAMINE INBOX");
                imap.command("UID SEARCH BODY \"word29x\"")
                    .iter()
                    .any(|r| r.len() > 1 && r[0].text() == "SEARCH")
            })
        })
        .await;
        let search = |query: &str| View::Search {
            query: query.into(),
            account_id: None,
        };
        for (query, expected) in [
            ("word17x", vec![17]),
            ("subject:letter word3x", vec![3]),
            ("\"word5x that counts\"", vec![5]),
            ("from:ann word9x", vec![9]),
            ("in:inbox word11x", vec![11]),
            ("word12x is:starred", vec![]),
            ("wordnothing", vec![]),
        ] {
            let page = a.finished(search(query)).await;
            let expected = expected.iter().map(|n| format!("Letter {n}")).collect();
            assert_eq!(
                (subjects(&page), page.coverage),
                (expected, Coverage::Complete),
                "{server:?}: {query}"
            );
        }
        assert_eq!(
            a.finished(search("subject:letter")).await.total,
            30,
            "{server:?}"
        );
        a.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_label_on_a_server_with_folders_is_a_keyword() {
    for server in [Server::Full, Server::Minimal] {
        let Some(a) = Account::new(server, imap, 4).await else {
            return;
        };
        let mark = a.create("To do é", None, MailboxKind::Label).await.unwrap();
        assert_eq!(
            (mark.kind, mark.name.as_str()),
            (MailboxKind::Label, "To do é")
        );
        let inbox = a.role(MailboxRole::Inbox);
        let row = a.page(inbox.clone()).await.items[0].clone();
        let target = Target::Threads {
            ids: vec![row.id],
            view: Some(inbox.clone()),
        };
        a.act(
            target,
            Action::AddLabel {
                mailbox_id: mark.id,
            },
        )
        .await;
        let marked = || {
            a.elsewhere(|imap| {
                let all = imap.messages("INBOX");
                all.iter()
                    .filter(|m| m.flags.iter().any(|f| !f.starts_with('\\')))
                    .count()
            })
        };
        a.d.until("the server has it", async || marked() == 1).await;
        let view = View::Mailbox {
            mailbox_id: mark.id,
        };
        assert_eq!(subjects(&a.finished(view).await), [row.subject].into());
        a.d.engine
            .mailboxes_delete(MailboxRef {
                mailbox_id: mark.id,
            })
            .await
            .unwrap();
        assert_eq!(marked(), 0, "{server:?}");
        assert_eq!(a.page(inbox).await.total, 4);
        assert!(!a.all().await.iter().any(|m| m.id == mark.id));
        a.end().await;
    }
}

/// The messages in a mbox file, as RFC 4155 and the description of "mboxrd" have it, without the notes in
/// front of each that say whether it was read.
fn read_mbox(file: &[u8]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut after_empty = true;
    let mut in_front = false;
    for line in file.split_inclusive(|b| *b == b'\n') {
        in_front &= [&b"Status: "[..], b"X-Status: ", b"X-Mozilla-Status: "]
            .iter()
            .any(|n| line.starts_with(n));
        if in_front {
            continue;
        }
        if after_empty && line.starts_with(b"From ") {
            out.push(Vec::new());
            in_front = true;
        } else {
            let quotes = line.iter().take_while(|b| **b == b'>').count();
            let line = if quotes > 0 && line[quotes..].starts_with(b"From ") {
                &line[1..]
            } else {
                line
            };
            out.last_mut().unwrap().extend_from_slice(line);
        }
        after_empty = line == b"\n" || line == b"\r\n";
    }
    for m in &mut out {
        assert_eq!(m.pop(), Some(b'\n'), "an empty line ends every message");
        if m.last() == Some(&b'\r') {
            m.pop();
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn an_export_has_every_byte_that_the_server_has() {
    for (server, config) in ALL {
        let Some(a) = Account::new(server, config, 25).await else {
            return;
        };
        let top = a
            .create("Büro & Co", None, MailboxKind::Folder)
            .await
            .unwrap();
        let inner = a
            .create("Ⅷ: a?", Some(top.id), MailboxKind::Folder)
            .await
            .unwrap();
        a.file(4, top.id).await;
        a.file(3, inner.id).await;
        a.until_there("the mail is filed", |t| {
            t.values().map(BTreeSet::len).sum::<usize>() == 25
                && t.get("INBOX")
                    .or(t.get("Inbox"))
                    .is_some_and(|i| i.len() == 18)
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        a.d.engine.allow_path(dir.path());
        let path = dir.path().to_str().unwrap().to_owned();
        let req = ExportMailboxReq {
            account_id: a.id,
            mailbox_id: None,
            path,
        };
        let saved = a.d.engine.mailboxes_export(req).await.unwrap();
        let mut read: Vec<Vec<u8>> = saved
            .paths
            .iter()
            .flat_map(|p| read_mbox(&std::fs::read(p).unwrap()))
            .collect();
        let mut there = a.elsewhere(|imap| {
            let mut all = Vec::new();
            for f in imap
                .folders()
                .into_iter()
                .filter(|f| !f.has_attribute("\\Noselect"))
            {
                all.extend(
                    imap.uids(&f.name)
                        .into_iter()
                        .map(|uid| (f.name.clone(), uid))
                        .collect::<Vec<_>>(),
                );
            }
            all.iter()
                .map(|(f, uid)| imap.raw(f, *uid))
                .collect::<Vec<_>>()
        });
        read.sort();
        there.sort();
        assert_eq!(read.len(), 25, "{server:?}: {:?}", saved.paths);
        for (a, b) in read.iter().zip(&there) {
            assert_eq!(
                String::from_utf8_lossy(a),
                String::from_utf8_lossy(b),
                "{server:?}"
            );
        }
        assert!(
            saved.paths.iter().any(|p| p.contains("Büro & Co")),
            "{:?}",
            saved.paths
        );
        a.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_exported_comes_back_as_it_was() {
    for (server, config) in ALL {
        let Some(a) = Account::new(server, config, 12).await else {
            return;
        };
        let inbox = a.role(MailboxRole::Inbox);
        let rows = a.page(inbox.clone()).await.items;
        for (row, action) in rows.iter().zip([Action::Star, Action::MarkRead]) {
            a.act(
                Target::Threads {
                    ids: vec![row.id],
                    view: Some(inbox.clone()),
                },
                action,
            )
            .await;
        }
        a.d.until_idle(a.id).await;
        // What another program can say about a letter: every byte, since when it is there, and its marks.
        let inside = |name: &str| {
            a.elsewhere(|imap| {
                let folder = imap
                    .folders()
                    .into_iter()
                    .find(|f| f.name.to_lowercase().ends_with(name))
                    .unwrap()
                    .name;
                let mut all: Vec<_> = imap
                    .messages(&folder)
                    .into_iter()
                    .map(|m| {
                        let marks = ["\\Seen", "\\Flagged"].map(|f| m.has_flag(f));
                        (
                            m.received_at,
                            marks,
                            String::from_utf8(imap.raw(&folder, m.uid)).unwrap(),
                        )
                    })
                    .collect();
                all.sort();
                all
            })
        };
        let start = Instant::now();
        let original = loop {
            let all = inside("inbox");
            if all
                .iter()
                .filter(|(_, marks, _)| *marks != [false; 2])
                .count()
                == 2
            {
                break all;
            }
            assert!(
                start.elapsed() < LIMIT,
                "{server:?} does not hear of the marks"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };

        let dir = tempfile::tempdir().unwrap();
        a.d.engine.allow_path(dir.path());
        let path = dir.path().to_str().unwrap().to_owned();
        let mailbox_id = a
            .all()
            .await
            .iter()
            .find(|m| m.role == Some(MailboxRole::Inbox))
            .unwrap()
            .id;
        let req = ExportMailboxReq {
            account_id: a.id,
            mailbox_id: Some(mailbox_id),
            path,
        };
        let paths = a.d.engine.mailboxes_export(req).await.unwrap().paths;

        let back = a
            .create("Back again", None, MailboxKind::Folder)
            .await
            .unwrap();
        for expected in [(12, 0, 0), (0, 12, 0)] {
            let req = ImportMailReq {
                mailbox_id: back.id,
                paths: paths.clone(),
            };
            let done = a.d.engine.mailboxes_import(req).await.unwrap();
            assert_eq!(
                (done.imported, done.present, done.refused),
                expected,
                "{server:?}: {:?}",
                done.reason
            );
            assert_eq!(inside("back again"), original, "{server:?}");
        }
        let view = View::Mailbox {
            mailbox_id: back.id,
        };
        a.d.until("it is shown", async || {
            a.page(view.clone()).await.total == 12
        })
        .await;
        assert_eq!(a.page(inbox).await.total, 12, "{server:?}");
        a.end().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_mailbox_leaves_its_mail_in_trash_until_that_is_emptied() {
    for (server, config) in ALL {
        let Some(a) = Account::new(server, config, 15).await else {
            return;
        };
        let top = a
            .create("Büro & Co", None, MailboxKind::Folder)
            .await
            .unwrap();
        let inner = a
            .create("Inner", Some(top.id), MailboxKind::Folder)
            .await
            .unwrap();
        let mut inside = a.file(5, top.id).await;
        inside.extend(a.file(4, inner.id).await);
        // Deleting does not wait until all of it is there.
        a.d.engine
            .mailboxes_delete(MailboxRef { mailbox_id: top.id })
            .await
            .unwrap();
        let there = a.there();
        assert!(
            !there.keys().any(|n| n.contains("Büro")),
            "{server:?}: {there:?}"
        );
        let bins: BTreeSet<usize> = there
            .iter()
            .filter(|(n, _)| n.contains("Trash") || n.contains("Deleted"))
            .flat_map(|(_, letters)| letters.clone())
            .collect();
        assert_eq!(bins, inside, "{server:?}: {there:?}");
        assert_eq!(
            there.values().map(BTreeSet::len).sum::<usize>(),
            15,
            "{server:?}: {there:?}"
        );

        let trash = a
            .all()
            .await
            .into_iter()
            .find(|m| m.role == Some(MailboxRole::Trash))
            .unwrap();
        a.d.until("they are in Trash here", async || {
            a.page(a.role(MailboxRole::Trash)).await.total == 9
        })
        .await;
        a.d.engine
            .mailboxes_empty(MailboxRef {
                mailbox_id: trash.id,
            })
            .await
            .unwrap();
        assert_eq!(a.page(a.role(MailboxRole::Trash)).await.total, 0);
        let there = a.there();
        assert_eq!(
            there.values().map(BTreeSet::len).sum::<usize>(),
            6,
            "{server:?}: {there:?}"
        );
        a.end().await;
    }
}

#[test]
fn names_for_the_other_program_are_encoded() {
    assert_eq!(decode_name(&encode_name("Büro & Co")), "Büro & Co");
}
