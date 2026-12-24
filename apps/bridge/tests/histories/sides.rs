//! What each side has: the server, and the store of the program.

use pr_crypto::vault::{MasterKey, purpose};
use pr_store::{Store, StoreKeys};
use pr_testbed::{Server, Testbed, User};
use pr_types::{Flags, MessageId, RemoteRef};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One message as one side has it. On a server with folders, every copy counts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Copy {
    pub token: String,
    /// What the server calls it.
    pub address: String,
    pub look: Look,
}

/// What can be seen of a message from outside.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Look {
    pub places: BTreeSet<String>,
    pub read: bool,
    pub starred: bool,
    /// The user has sent an answer to it.
    pub answered: bool,
}

/// What this test calls a mailbox. Its name differs between servers and changes, the part in front of the
/// first hyphen never does.
pub fn key(name: &str) -> String {
    let last = name
        .rsplit(['/', '.'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    match last.as_str() {
        "sent items" => "sent",
        "deleted items" => "trash",
        "junk mail" | "spam" => "junk",
        other => other.split('-').next().unwrap_or_default(),
    }
    .to_owned()
}

/// Letters are recognised by their Message-ID, those of the user, who does not choose it, by the subject.
fn token(message_id: &str, subject: impl FnOnce() -> String) -> String {
    match message_id
        .strip_suffix("@example.org")
        .and_then(|id| id.split('.').next())
    {
        Some(token) => token.to_owned(),
        None => own_token(&subject()).unwrap_or_default(),
    }
}

/// `Re: Matter 3 [s7]` is letter s7.
pub fn own_token(subject: &str) -> Option<String> {
    let (_, token) = subject.trim().strip_suffix(']')?.rsplit_once('[')?;
    token.starts_with('s').then(|| token.to_owned())
}

/// Of a message that is not encoded there.
pub fn subject(raw: &str) -> String {
    let mut lines = raw
        .lines()
        .take_while(|l| !l.is_empty())
        .skip_while(|l| !l.starts_with("Subject:"));
    let first = lines
        .next()
        .unwrap_or_default()
        .trim_start_matches("Subject:");
    let rest = lines.take_while(|l| l.starts_with([' ', '\t']));
    [first].into_iter().chain(rest).collect()
}

/// Every message on the server. What is marked as deleted is gone, for every program.
pub fn on_server(tb: &Testbed, user: &User) -> Vec<Copy> {
    let mut all = if user.server == Server::Stalwart {
        with_jmap(tb, user)
    } else {
        with_imap(tb, user, false)
    };
    all.sort();
    all
}

/// Messages that were marked as deleted and are still there.
pub fn left_behind(tb: &Testbed, user: &User) -> Vec<Copy> {
    if user.server == Server::Stalwart {
        Vec::new()
    } else {
        with_imap(tb, user, true)
    }
}

fn with_imap(tb: &Testbed, user: &User, deleted: bool) -> Vec<Copy> {
    let mut imap = tb.imap(user);
    let mut all = Vec::new();
    for folder in imap.folders() {
        if folder.has_attribute("\\Noselect") || folder.has_attribute("\\NonExistent") {
            continue;
        }
        let validity = imap.status(&folder.name).uidvalidity;
        for m in imap
            .messages(&folder.name)
            .into_iter()
            .filter(|m| m.has_flag("\\Deleted") == deleted)
        {
            let labels = m
                .flags
                .iter()
                .filter(|f| is_label(f))
                .map(|f| f.to_lowercase());
            all.push(Copy {
                token: token(m.message_id.as_deref().unwrap_or_default(), || {
                    subject(&String::from_utf8_lossy(&imap.raw(&folder.name, m.uid)))
                }),
                address: format!("{};{validity};{}", folder.name, m.uid),
                look: Look {
                    places: labels.chain([key(&folder.name)]).collect(),
                    read: m.has_flag("\\Seen"),
                    starred: m.has_flag("\\Flagged"),
                    answered: m.has_flag("\\Answered"),
                },
            });
        }
    }
    all
}

/// Labels of this test are called l1, l2 and so on.
fn is_label(keyword: &str) -> bool {
    keyword
        .strip_prefix('l')
        .is_some_and(|n| n.parse::<u32>().is_ok())
}

fn with_jmap(tb: &Testbed, user: &User) -> Vec<Copy> {
    let ask = |calls: String| -> Value {
        let answer: Value = serde_json::from_str(&tb.stalwart_call(&calls)).unwrap();
        answer["methodResponses"].clone()
    };
    let local = user.local();
    let account = ask(format!(
        r#"[["x:Account/query",{{"filter":{{"name":"{local}"}}}},"0"]]"#
    ));
    let account = account[0][1]["ids"][0]
        .as_str()
        .expect("the user exists")
        .to_owned();
    let mut all = Vec::new();
    loop {
        let answer = ask(format!(
            r##"[["Mailbox/get",{{"accountId":"{account}"}},"0"],
                ["Email/query",{{"accountId":"{account}","position":{},"limit":500,"calculateTotal":true}},"1"],
                ["Email/get",{{"accountId":"{account}","#ids":{{"resultOf":"1","name":"Email/query","path":"/ids"}},
                  "properties":["id","mailboxIds","keywords","messageId","subject"]}},"2"]]"##,
            all.len()
        ));
        let names: BTreeMap<&str, String> = answer[0][1]["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| (m["id"].as_str().unwrap(), key(m["name"].as_str().unwrap())))
            .collect();
        let list = answer[2][1]["list"]
            .as_array()
            .unwrap_or_else(|| panic!("{answer}"));
        all.extend(list.iter().map(|m| {
            let keyword = |k: &str| m["keywords"][k] == true;
            Copy {
                token: token(m["messageId"][0].as_str().unwrap_or_default(), || {
                    m["subject"].as_str().unwrap_or_default().to_owned()
                }),
                address: m["id"].as_str().unwrap().to_owned(),
                look: Look {
                    places: m["mailboxIds"]
                        .as_object()
                        .unwrap()
                        .keys()
                        .map(|k| names[k.as_str()].clone())
                        .collect(),
                    read: keyword("$seen"),
                    starred: keyword("$flagged"),
                    answered: keyword("$answered"),
                },
            }
        }));
        if list.is_empty() || all.len() as u64 >= answer[1][1]["total"].as_u64().unwrap() {
            return all;
        }
    }
}

/// What the store has after the program has ended.
pub struct Kept {
    pub copies: Vec<Copy>,
    /// What the store itself finds wrong.
    pub wrong: Vec<String>,
    /// Changes the server has not been told.
    pub queued: u32,
}

/// Reads the store, which nobody else may have open.
pub fn in_store(data: &Path) -> Kept {
    // The check mends what it finds. This is how it was, for whoever wants to know why.
    let found = data.join("as-found");
    std::fs::create_dir_all(&found).unwrap();
    for name in ["mail.db", "mail.db-wal"] {
        _ = std::fs::copy(data.join("store").join(name), found.join(name));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let key = std::fs::read(data.join("INSECURE-TEST-KEY")).unwrap();
        let master = MasterKey::from_bytes(&key).unwrap();
        let keys = StoreKeys {
            db: *master.derive(purpose::DB).expose(),
            files: *master.derive(purpose::FILES).expose(),
            secrets: *master.derive(purpose::SECRETS).expose(),
        };
        let store = Store::open(data.join("store"), keys).await.unwrap();
        let mut places: BTreeMap<MessageId, BTreeSet<String>> = BTreeMap::new();
        for mailbox in store.mailboxes().await.unwrap() {
            let ids = store
                .messages_after(None, Some(mailbox.id), MessageId(0), u32::MAX)
                .await
                .unwrap();
            for id in ids {
                places
                    .entry(id)
                    .or_default()
                    .insert(mailbox_key(&serde_json::to_value(&mailbox).unwrap()));
            }
        }
        let mut copies = Vec::new();
        for (id, places) in places {
            let m = store.message(id).await.unwrap();
            copies.push(Copy {
                token: token(
                    m.headers
                        .message_id
                        .as_deref()
                        .unwrap_or_default()
                        .trim_matches(['<', '>']),
                    || m.headers.subject.clone(),
                ),
                address: match m.r#ref {
                    Some(RemoteRef::Uid {
                        mailbox,
                        uidvalidity,
                        uid,
                    }) => format!("{mailbox};{uidvalidity};{uid}"),
                    Some(RemoteRef::Id(id)) => id,
                    None => "nowhere".into(),
                },
                look: Look {
                    places,
                    read: m.flags.contains(Flags::SEEN),
                    starred: m.flags.contains(Flags::FLAGGED),
                    answered: m.flags.contains(Flags::ANSWERED),
                },
            });
        }
        copies.sort();
        let wrong = store.verify().await.unwrap();
        let queued = store.queued_operations(None).await.unwrap();
        store.close().await.unwrap();
        Kept {
            copies,
            wrong,
            queued,
        }
    })
}

/// What this test calls a mailbox of the program.
pub fn mailbox_key(mailbox: &Value) -> String {
    match mailbox["role"].as_str() {
        Some(role) => role.to_owned(),
        None => key(mailbox["name"].as_str().unwrap()),
    }
}

/// Lines that only one of two sorted lists has.
pub fn difference(server: &[Copy], program: &[Copy]) -> Vec<String> {
    let (a, b): (BTreeSet<_>, BTreeSet<_>) = (server.iter().collect(), program.iter().collect());
    let only = |who: &str, x: &BTreeSet<&Copy>, y: &BTreeSet<&Copy>| -> Vec<String> {
        x.difference(y)
            .map(|c| format!("only {who}: {c:?}"))
            .collect()
    };
    let mut out = only("the server", &a, &b);
    out.extend(only("the program", &b, &a));
    if out.is_empty() && server.len() != program.len() {
        out.push(format!(
            "the server has {} messages, the program {}",
            server.len(),
            program.len()
        ));
    }
    out.sort();
    out
}
