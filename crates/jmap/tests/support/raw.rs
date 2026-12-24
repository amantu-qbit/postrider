//! A second client, and one that has nothing in common with the first: it says what the server has
//! and does what another device of the user would do.

use super::store::Store;
use base64::Engine as _;
use pr_net::NetContext;
use pr_testbed::{Testbed, User};
use pr_types::{Flags, Timestamp};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub struct Raw {
    net: NetContext,
    origin: String,
    authorization: String,
    pub account: String,
}

/// A message as the server has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Truth {
    pub thread: String,
    pub mailboxes: BTreeSet<String>,
    pub flags: Flags,
    pub received_at: Timestamp,
    pub size: u64,
    /// Marked as deleted through IMAP. For the user it is gone.
    pub deleted: bool,
}

const USING: [&str; 7] = [
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:mail",
    "urn:ietf:params:jmap:submission",
    "urn:ietf:params:jmap:vacationresponse",
    "urn:ietf:params:jmap:quota",
    "urn:ietf:params:jmap:blob",
    "urn:ietf:params:jmap:principals",
];

impl Raw {
    pub async fn new(tb: &Testbed, user: &User) -> Self {
        let login = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", user.name, user.password));
        let mut raw = Self {
            net: super::net(tb),
            origin: format!("https://{}:{}", tb.host(), tb.jmap().https),
            authorization: format!("Basic {login}"),
            account: String::new(),
        };
        let session = raw.get("/jmap/session").await;
        let session: Value = serde_json::from_slice(&session).unwrap();
        raw.account = session["primaryAccounts"]["urn:ietf:params:jmap:mail"]
            .as_str()
            .unwrap()
            .to_owned();
        raw
    }

    async fn get(&self, path: &str) -> Vec<u8> {
        let get = self
            .net
            .http_account()
            .get(format!("{}{path}", self.origin));
        let response = get
            .header("Authorization", &self.authorization)
            .send()
            .await
            .unwrap();
        assert!(
            response.status().is_success(),
            "{path}: {}",
            response.status()
        );
        response.bytes().await.unwrap().to_vec()
    }

    /// Makes one call and returns its arguments, whether it succeeded or not.
    pub async fn call(&self, method: &str, mut arguments: Value) -> Value {
        arguments["accountId"] = self.account.clone().into();
        let body = json!({ "using": USING, "methodCalls": [[method, arguments, "0"]] });
        let post = self
            .net
            .http_account()
            .post(format!("{}/jmap/", self.origin));
        let response = post
            .header("Authorization", &self.authorization)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert!(status.is_success(), "{status} {text}");
        let mut answer: Value = serde_json::from_str(&text).unwrap();
        answer["methodResponses"][0][1].take()
    }

    /// Email/set, of which everything has to succeed.
    pub async fn set(&self, arguments: Value) -> Value {
        let done = self.call("Email/set", arguments).await;
        for refused in ["notCreated", "notUpdated", "notDestroyed"] {
            assert!(
                done[refused].as_object().is_none_or(|o| o.is_empty()),
                "{done}"
            );
        }
        assert!(done["newState"].is_string(), "{done}");
        done
    }

    pub async fn update(&self, id: &str, patch: Value) {
        self.set(json!({ "update": { id: patch } })).await;
    }

    /// Changes that may meet a message that is not there any more.
    pub async fn try_update(&self, id: &str, patch: Value) {
        self.call("Email/set", json!({ "update": { id: patch } }))
            .await;
    }

    pub async fn destroy(&self, ids: &[String]) {
        self.set(json!({ "destroy": ids })).await;
    }

    pub async fn upload(&self, raw: &[u8]) -> String {
        let post = self
            .net
            .http_account()
            .post(format!("{}/jmap/upload/{}/", self.origin, self.account));
        let response = post
            .header("Authorization", &self.authorization)
            .header("Content-Type", "message/rfc822")
            .body(raw.to_vec())
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        let answer: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        answer["blobId"].as_str().unwrap().to_owned()
    }

    /// Stores a message and returns its id.
    pub async fn import(
        &self,
        raw: &[u8],
        mailboxes: &[&str],
        keywords: &[&str],
        at: Option<Timestamp>,
    ) -> String {
        let mut ids = self
            .import_all(&[(raw.to_vec(), at)], mailboxes, keywords)
            .await;
        ids.remove(0)
    }

    pub async fn import_all(
        &self,
        messages: &[(Vec<u8>, Option<Timestamp>)],
        mailboxes: &[&str],
        keywords: &[&str],
    ) -> Vec<String> {
        let set = |names: &[&str]| -> Value {
            names
                .iter()
                .map(|n| ((*n).to_owned(), Value::Bool(true)))
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        let mut ids = Vec::new();
        for some in messages.chunks(200) {
            let mut emails = serde_json::Map::new();
            for (n, (raw, at)) in some.iter().enumerate() {
                let blob = self.upload(raw).await;
                let mut email = json!({ "blobId": blob, "mailboxIds": set(mailboxes), "keywords": set(keywords) });
                if let Some(t) = at {
                    email["receivedAt"] = date(*t).into();
                }
                emails.insert(format!("m{n}"), email);
            }
            let done = self.call("Email/import", json!({ "emails": emails })).await;
            for n in 0..some.len() {
                ids.push(
                    done["created"][format!("m{n}")]["id"]
                        .as_str()
                        .unwrap_or_else(|| panic!("{done}"))
                        .to_owned(),
                );
            }
        }
        ids
    }

    /// Mailbox ids by name.
    pub async fn mailboxes(&self) -> BTreeMap<String, String> {
        let got = self
            .call(
                "Mailbox/get",
                json!({ "ids": null, "properties": ["id", "name"] }),
            )
            .await;
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        got["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| (text(&m["name"]), text(&m["id"])))
            .collect()
    }

    pub async fn inbox(&self) -> String {
        self.mailboxes().await["Inbox"].clone()
    }

    pub async fn create_mailbox(&self, name: &str, parent: Option<&str>) -> String {
        let done = self
            .call(
                "Mailbox/set",
                json!({ "create": { "m": { "name": name, "parentId": parent } } }),
            )
            .await;
        done["created"]["m"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{done}"))
            .to_owned()
    }

    /// The state all messages together are in.
    pub async fn state(&self) -> String {
        let got = self.call("Email/get", json!({ "ids": [] })).await;
        got["state"].as_str().unwrap().to_owned()
    }

    /// All messages of the account, by id.
    pub async fn everything(&self) -> BTreeMap<String, Truth> {
        let mut all = BTreeMap::new();
        loop {
            let query = json!({ "position": all.len(), "limit": 500, "sort": [{ "property": "receivedAt" }] });
            let found = self.call("Email/query", query).await;
            let ids = found["ids"].clone();
            if ids.as_array().unwrap().is_empty() {
                return all;
            }
            let properties = json!([
                "id",
                "threadId",
                "mailboxIds",
                "keywords",
                "receivedAt",
                "size"
            ]);
            let got = self
                .call("Email/get", json!({ "ids": ids, "properties": properties }))
                .await;
            if !got["notFound"].as_array().unwrap().is_empty() {
                // Stalwart joins conversations a moment after it has answered, and then some
                // messages get another id. Between the two questions, for example.
                all.clear();
                continue;
            }
            for m in got["list"].as_array().unwrap() {
                let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
                let mut flags = Flags::empty();
                let deleted = !m["keywords"]["$deleted"].is_null();
                let mut mailboxes: BTreeSet<String> = keys(&m["mailboxIds"]).into_iter().collect();
                for k in keys(&m["keywords"]) {
                    match flag(&k) {
                        Some(f) => flags |= f,
                        None if is_label(&k) => drop(mailboxes.insert(format!("kw:{k}"))),
                        None => {}
                    }
                }
                all.insert(
                    m["id"].as_str().unwrap().to_owned(),
                    Truth {
                        thread: m["threadId"].as_str().unwrap().to_owned(),
                        mailboxes,
                        flags,
                        received_at: seconds(m["receivedAt"].as_str().unwrap()),
                        size: m["size"].as_u64().unwrap(),
                        deleted,
                    },
                );
            }
        }
    }
}

fn flag(keyword: &str) -> Option<Flags> {
    Some(match keyword {
        "$seen" => Flags::SEEN,
        "$answered" => Flags::ANSWERED,
        "$flagged" => Flags::FLAGGED,
        "$draft" => Flags::DRAFT,
        "$forwarded" => Flags::FORWARDED,
        "$mdnsent" => Flags::MDN_SENT,
        "$junk" => Flags::JUNK,
        "$notjunk" => Flags::NOT_JUNK,
        "$phishing" => Flags::PHISHING,
        "$important" => Flags::IMPORTANT,
        _ => return None,
    })
}

fn is_label(keyword: &str) -> bool {
    !keyword.starts_with('$')
        || matches!(
            keyword,
            "$label1" | "$label2" | "$label3" | "$label4" | "$label5"
        )
}

/// `YYYY-MM-DDTHH:MM:SSZ`, by counting days.
pub fn date(t: Timestamp) -> String {
    let (mut days, rest) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let mut year = 1970;
    let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    while days >= 365 + i64::from(leap(year)) {
        days -= 365 + i64::from(leap(year));
        year += 1;
    }
    let lengths = [
        31,
        28 + i64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 0;
    while days >= lengths[month] {
        days -= lengths[month];
        month += 1;
    }
    format!(
        "{year:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        month + 1,
        days + 1,
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

fn seconds(date: &str) -> Timestamp {
    let n = |range: std::ops::Range<usize>| date[range].parse::<i64>().unwrap();
    // Counted from a date before, until it is the same.
    let mut t = (n(0..4) - 1970) * 365 * 86_400;
    while super::raw::date(t)[..10] < date[..10] {
        t += 86_400;
    }
    t - t.rem_euclid(86_400) + n(11..13) * 3600 + n(14..16) * 60 + n(17..19)
}

/// Compares the store with what the server says through JMAP, message by message.
pub fn assert_same(store: &Store, truth: &BTreeMap<String, Truth>) {
    same(store, truth, |_| true);
}

/// The same for the messages that are in one of these mailboxes. Labels that are keywords do not
/// count: mail is not kept because of one when its mailbox is switched off.
pub fn assert_same_in(store: &Store, truth: &BTreeMap<String, Truth>, mailboxes: &[String]) {
    same(store, truth, |m| {
        m.iter()
            .any(|m| !m.starts_with("kw:") && mailboxes.contains(m))
    });
}

fn same(
    store: &Store,
    truth: &BTreeMap<String, Truth>,
    counts: impl Fn(&BTreeSet<String>) -> bool,
) {
    let truth: BTreeMap<&String, &Truth> = truth
        .iter()
        .filter(|(_, t)| counts(&t.mailboxes) && !t.deleted)
        .collect();
    let inner = store.lock();
    let ours: BTreeMap<String, Truth> = inner
        .rows
        .iter()
        .filter(|(_, r)| counts(&r.mailboxes))
        .map(|(id, r)| {
            let row = Truth {
                thread: r.thread.clone().unwrap_or_default(),
                mailboxes: r.mailboxes.clone(),
                flags: r.flags,
                received_at: r.received_at,
                size: r.size,
                deleted: false,
            };
            (id.clone(), row)
        })
        .collect();
    let missing: Vec<_> = truth
        .iter()
        .filter(|(id, _)| !ours.contains_key(**id))
        .collect();
    let extra: Vec<_> = ours
        .iter()
        .filter(|(id, _)| !truth.contains_key(id))
        .collect();
    let different: Vec<_> = truth
        .iter()
        .filter_map(|(id, t)| Some((id, *t, ours.get(*id)?)))
        .filter(|(_, t, o)| t != o)
        .collect();
    assert!(
        missing.is_empty() && extra.is_empty() && different.is_empty(),
        "of {} messages {} are missing, {} should not be there, {} differ\nmissing {:#?}\nextra {:#?}\ndifferent {:#?}",
        truth.len(),
        missing.len(),
        extra.len(),
        different.len(),
        &missing[..missing.len().min(3)],
        &extra[..extra.len().min(3)],
        &different[..different.len().min(3)],
    );
}

/// The same through IMAP, folder by folder.
pub fn assert_same_over_imap(tb: &Testbed, user: &User, store: &Store) {
    // Broken Message-IDs are read differently by different programs, so they come last.
    type Line = (i64, u64, u32, BTreeSet<String>, Option<String>);
    let mut imap = tb.imap(user);
    let mut theirs: BTreeMap<String, Vec<Line>> = BTreeMap::new();
    for folder in imap.folders() {
        if folder.has_attribute("\\Noselect") || folder.has_attribute("\\NonExistent") {
            continue;
        }
        let name = pr_testbed::imap::decode_name(&folder.name);
        let mut lines: Vec<Line> = Vec::new();
        for m in imap.messages(&folder.name) {
            if m.flags.iter().any(|f| f.eq_ignore_ascii_case("\\Deleted")) {
                continue;
            }
            let mut flags = Flags::empty();
            let mut labels = BTreeSet::new();
            for f in &m.flags {
                let f = f.to_lowercase();
                match f
                    .strip_prefix('\\')
                    .map_or(f.clone(), |system| format!("${system}"))
                    .as_str()
                {
                    k if flag(k).is_some() => flags |= flag(k).unwrap(),
                    k if is_label(k) => drop(labels.insert(format!("kw:{k}"))),
                    _ => {}
                }
            }
            lines.push((m.received_at, m.size, flags.bits(), labels, m.message_id));
        }
        lines.sort();
        theirs.insert(name, lines);
    }
    let inner = store.lock();
    let mut ours: BTreeMap<String, Vec<Line>> = theirs
        .keys()
        .map(|name| (name.clone(), Vec::new()))
        .collect();
    for r in inner.rows.values() {
        let (labels, folders): (BTreeSet<String>, BTreeSet<String>) = r
            .mailboxes
            .iter()
            .cloned()
            .partition(|m| m.starts_with("kw:"));
        for id in folders {
            let mailbox = inner
                .mailboxes
                .get(&id)
                .unwrap_or_else(|| panic!("{r:?} is in a mailbox that is gone"));
            let path = mailbox.path.join("/");
            let name = if path.eq_ignore_ascii_case("inbox") {
                "INBOX".to_owned()
            } else {
                path
            };
            let line = (
                r.received_at,
                r.size,
                r.flags.bits(),
                labels.clone(),
                r.headers.message_id.clone(),
            );
            ours.entry(name).or_default().push(line);
        }
    }
    ours.values_mut().for_each(|lines| lines.sort());
    for (name, lines) in &theirs {
        assert_eq!(
            &ours[name].len(),
            &lines.len(),
            "number of messages in {name}"
        );
        for (a, b) in ours[name].iter().zip(lines) {
            assert_eq!(
                (&a.0, &a.1, &a.2, &a.3),
                (&b.0, &b.1, &b.2, &b.3),
                "in {name}, {:?} {:?}",
                a.4,
                b.4
            );
            if a.4.is_some() && b.4.is_some() {
                assert_eq!(a.4, b.4, "in {name}");
            }
        }
    }
    assert_eq!(ours.len(), theirs.len());
}

/// Waits for something to become true on the server.
pub async fn eventually<F: Future<Output = bool>>(what: &str, mut check: impl FnMut() -> F) {
    for _ in 0..200 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("waited too long for {what}");
}
