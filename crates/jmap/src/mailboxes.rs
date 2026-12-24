//! The mailboxes of the account.
//!
//! In JMAP a message can be in several, so they are labels to us. Their ids never change.

use crate::errors::MethodError;
use crate::provider::JmapProvider;
use crate::session::{CYRUS_MAIL, Session};
use crate::wire::{Call, Few, Reply, Request, lenient, or_default, result};
use pr_types::{Error, MailboxKind, MailboxRole, Priority, RemoteMailbox, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// More are not read. Nobody has as many, and each costs memory in every part of the program.
const MAX_MAILBOXES: usize = 10_000;
/// Longer paths are cut off at the top. Also ends a circle of parents.
const MAX_DEPTH: usize = 50;
/// Requests for a list that the server does not give out at once.
const MAX_STEPS: usize = 200;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Mailbox {
    pub id: String,
    #[serde(deserialize_with = "or_default")]
    pub name: String,
    pub parent_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub role: Option<String>,
    #[serde(deserialize_with = "lenient")]
    sort_order: Option<u32>,
    #[serde(deserialize_with = "lenient")]
    total_emails: Option<u32>,
    #[serde(deserialize_with = "lenient")]
    unread_emails: Option<u32>,
    #[serde(deserialize_with = "lenient")]
    my_rights: Option<Rights>,
    #[serde(deserialize_with = "lenient")]
    is_subscribed: Option<bool>,
    #[serde(deserialize_with = "lenient")]
    color: Option<String>,
}

/// What a server does not mention is taken to be allowed: it will tell us if it is not.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Rights {
    may_read_items: bool,
    may_rename: bool,
    may_delete: bool,
}

impl Default for Rights {
    fn default() -> Self {
        Self {
            may_read_items: true,
            may_rename: true,
            may_delete: true,
        }
    }
}

impl Mailbox {
    pub fn role(&self) -> Option<MailboxRole> {
        MailboxRole::parse(&self.role.as_deref()?.to_ascii_lowercase())
    }
}

/// All mailboxes, as they were at one moment.
#[derive(Debug, Default)]
pub(crate) struct Mailboxes {
    pub state: String,
    pub all: Vec<Mailbox>,
}

impl Mailboxes {
    pub fn get(&self, id: &str) -> Option<&Mailbox> {
        self.all.iter().find(|m| m.id == id)
    }

    /// The mailbox for a purpose. There should be at most one (RFC 8621, 2).
    pub fn role(&self, role: MailboxRole) -> Option<&Mailbox> {
        self.all.iter().find(|m| m.role() == Some(role))
    }

    /// In the order the user has given them.
    pub fn describe_all(&self, read_only: bool) -> Vec<RemoteMailbox> {
        let mut sorted: Vec<&Mailbox> = self.all.iter().collect();
        sorted.sort_by_key(|m| (m.sort_order.unwrap_or(0), m.name.to_lowercase()));
        self.describe(sorted, read_only)
    }

    pub fn describe<'a>(
        &'a self,
        which: impl IntoIterator<Item = &'a Mailbox>,
        read_only: bool,
    ) -> Vec<RemoteMailbox> {
        let by_id: HashMap<&str, &Mailbox> = self.all.iter().map(|m| (m.id.as_str(), m)).collect();
        which
            .into_iter()
            .map(|m| describe(m, |id| by_id.get(id).copied(), read_only))
            .collect()
    }
}

fn describe<'a>(
    m: &'a Mailbox,
    get: impl Fn(&str) -> Option<&'a Mailbox>,
    read_only: bool,
) -> RemoteMailbox {
    let mut path = vec![m.name.clone()];
    let mut parent = m.parent_id.as_deref().and_then(&get);
    while let Some(p) = parent.filter(|_| path.len() < MAX_DEPTH) {
        path.push(p.name.clone());
        parent = p.parent_id.as_deref().and_then(&get);
    }
    path.reverse();
    let rights = m.my_rights.clone().unwrap_or_default();
    RemoteMailbox {
        remote_id: m.id.clone(),
        path,
        // One we cannot see is as good as none.
        parent: m.parent_id.clone().filter(|p| get(p).is_some()),
        stable_id: None,
        role: m.role(),
        kind: MailboxKind::Label,
        selectable: rights.may_read_items,
        subscribed: m.is_subscribed.unwrap_or(true),
        can_rename: rights.may_rename && !read_only,
        can_delete: rights.may_delete && !read_only,
        total: m.total_emails,
        unread: m.unread_emails,
        color: m.color.clone().filter(|c| !c.is_empty()),
    }
}

/// The answer to a `/get`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(bound = "T: DeserializeOwned")]
pub(crate) struct Got<T> {
    #[serde(default, deserialize_with = "or_default")]
    pub state: String,
    pub list: Few<T, MAX_MAILBOXES>,
    #[serde(default)]
    not_found: Few<String, MAX_MAILBOXES>,
}

/// The answer to `Mailbox/changes`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MailboxChanges {
    pub new_state: String,
    #[serde(default)]
    pub has_more_changes: bool,
    pub created: Few<String, MAX_MAILBOXES>,
    pub updated: Few<String, MAX_MAILBOXES>,
    pub destroyed: Few<String, MAX_MAILBOXES>,
    #[serde(default)]
    updated_properties: Option<Vec<String>>,
}

impl<T> Default for Got<T> {
    fn default() -> Self {
        Self {
            state: String::new(),
            list: Few::default(),
            not_found: Few::default(),
        }
    }
}

impl MailboxChanges {
    /// Whether something other than the number of messages in it has changed about any mailbox.
    pub fn is_of_interest(&self) -> bool {
        const COUNTS: [&str; 4] = [
            "totalEmails",
            "unreadEmails",
            "totalThreads",
            "unreadThreads",
        ];
        let only_counts = self
            .updated_properties
            .as_ref()
            .is_some_and(|p| p.iter().all(|p| COUNTS.contains(&p.as_str())));
        self.has_more_changes
            || !self.created.0.is_empty()
            || !self.destroyed.0.is_empty()
            || !self.updated.0.is_empty() && !only_counts
    }
}

/// Adds the call that lists all mailboxes.
pub(crate) fn ask_for_all(request: &mut Request) -> Call {
    ask_for(request, "ids", Value::Null)
}

/// Adds the call that describes some. `name` is the argument that says which, and `ids` its value.
fn ask_for(request: &mut Request, name: &str, ids: Value) -> Call {
    let mut properties = vec![
        "id",
        "name",
        "parentId",
        "role",
        "sortOrder",
        "totalEmails",
        "unreadEmails",
        "myRights",
        "isSubscribed",
    ];
    if request.session.colors {
        request.uses(CYRUS_MAIL);
        properties.push("color");
    }
    request.call(
        "Mailbox/get",
        json!({ name: ids, "properties": properties }),
    )
}

impl JmapProvider {
    /// The mailboxes as they are now.
    pub(crate) async fn fetch_mailboxes(&self) -> Result<Arc<Mailboxes>> {
        let mut request = Request::new(self.client.session().await?);
        let get = ask_for_all(&mut request);
        let reply = self.client.send(&request, Priority::Interactive).await?;
        self.mailboxes_in(&reply, get, &request.session).await
    }

    /// The mailboxes as they were when last seen.
    pub(crate) async fn known_mailboxes(&self) -> Result<Arc<Mailboxes>> {
        match self.mailboxes.get() {
            Some(known) => Ok(known),
            None => self.fetch_mailboxes().await,
        }
    }

    /// Reads the answer to [`ask_for_all`] and remembers it.
    pub(crate) async fn mailboxes_in(
        &self,
        reply: &Reply,
        call: usize,
        session: &Arc<Session>,
    ) -> Result<Arc<Mailboxes>> {
        let got = match reply.get::<Got<Mailbox>>(call, "Mailbox/get") {
            Err(e) if e.is("requestTooLarge") => self.fetch_mailboxes_in_steps(session).await?,
            other => other.map_err(Error::from)?,
        };
        let mut seen = HashSet::new();
        let all: Vec<Mailbox> = got
            .list
            .0
            .into_iter()
            .filter(|m| !m.id.is_empty() && seen.insert(m.id.clone()))
            .collect();
        if all.is_empty() {
            // Taken at its word, this would remove everything.
            return Err(Error::protocol("The mail server lists no folders"));
        }
        let mailboxes = Arc::new(Mailboxes {
            state: got.state,
            all,
        });
        self.mailboxes.set(Some(mailboxes.clone()));
        Ok(mailboxes)
    }

    /// For somebody with more mailboxes than the server gives out at once. One that is missing in the
    /// result counts as deleted, and its mail goes with it, so this makes sure that none is.
    async fn fetch_mailboxes_in_steps(&self, session: &Arc<Session>) -> Result<Got<Mailbox>> {
        #[derive(Deserialize)]
        struct Found {
            ids: Few<String, MAX_MAILBOXES>,
        }
        let mut all = Got::default();
        let mut position = 0_usize;
        for _ in 0..MAX_STEPS {
            let mut request = Request::new(session.clone());
            // Sorted by something that does not change while we are at it.
            let query = json!({
                "sort": [{ "property": "name" }], "position": position, "limit": session.limits.objects_in_get,
            });
            let query = request.call("Mailbox/query", query);
            let together = request
                .has_room()
                .then(|| ask_for(&mut request, "#ids", result(query, "Mailbox/query", "/ids")));
            let mut reply = self.client.send(&request, Priority::Interactive).await?;
            let Found { ids: Few(ids) } = reply.get(query, "Mailbox/query").map_err(Error::from)?;
            let described = match together {
                Some(call) => call,
                None => {
                    let mut request = Request::new(session.clone());
                    let call = ask_for(&mut request, "ids", json!(ids));
                    reply = self.client.send(&request, Priority::Interactive).await?;
                    call
                }
            };
            let got: Got<Mailbox> = reply.get(described, "Mailbox/get").map_err(Error::from)?;
            if position > 0 && got.state != all.state {
                // The order may be another one now.
                (all, position) = (Got::default(), 0);
                continue;
            }
            all.state = got.state;
            if ids.is_empty() {
                return Ok(all);
            }
            let known: HashSet<&String> = got
                .list
                .0
                .iter()
                .map(|m| &m.id)
                .chain(&got.not_found.0)
                .collect();
            if !ids.iter().all(|id| known.contains(id)) {
                return Err(Error::protocol(
                    "The mail server says nothing about some of the folders",
                ));
            }
            position = position.saturating_add(ids.len());
            all.list.0.extend(got.list.0);
            if all.list.0.len() > MAX_MAILBOXES {
                break;
            }
        }
        Err(Error::protocol("The mail server lists too many folders"))
    }
}

/// Whether the changes since a state cannot be had and everything has to be read again.
pub(crate) fn start_over(e: &MethodError) -> bool {
    e.state_expired() || e.smaller_may_work()
}

impl Mailboxes {
    /// Those that can hold messages for us, other than `wanted`.
    pub fn others(&self, wanted: &[String]) -> Vec<String> {
        let wanted: HashSet<&str> = wanted.iter().map(String::as_str).collect();
        self.all
            .iter()
            .filter(|m| !wanted.contains(m.id.as_str()))
            .map(|m| m.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(json: &str) -> Mailboxes {
        Mailboxes {
            state: "s".into(),
            all: serde_json::from_str(json).unwrap(),
        }
    }

    #[test]
    fn as_the_engine_sees_them() {
        let boxes = list(
            r#"[{"id":"c","name":"Bills","parentId":"p","role":null,"sortOrder":2,"totalEmails":7,"unreadEmails":3,
                 "isSubscribed":false,"myRights":{"mayReadItems":true,"mayRename":true,"mayDelete":false},"color":"\u0023ff0000"},
                {"id":"i","name":"Inbox","role":"inbox","sortOrder":1,"myRights":{"mayRename":false,"mayDelete":false}},
                {"id":"p","name":"Home","sortOrder":3,"parentId":"gone"},
                {"id":"x","name":"No access","sortOrder":9,"myRights":{"mayReadItems":false}},
                {"id":"n","name":null,"role":"templates","sortOrder":"many","totalEmails":-1}]"#,
        );
        let all = boxes.describe_all(false);
        assert_eq!(
            all.iter().map(|m| m.remote_id.as_str()).collect::<Vec<_>>(),
            ["n", "i", "c", "p", "x"]
        );
        let bills = &all[2];
        assert_eq!(bills.path, ["Home", "Bills"]);
        assert_eq!(
            (bills.parent.as_deref(), bills.kind),
            (Some("p"), MailboxKind::Label)
        );
        assert_eq!(
            (bills.total, bills.unread, bills.color.as_deref()),
            (Some(7), Some(3), Some("#ff0000"))
        );
        assert!(
            bills.can_rename && !bills.can_delete && !bills.subscribed && bills.stable_id.is_none()
        );
        assert_eq!(
            (all[1].role, all[1].can_rename),
            (Some(MailboxRole::Inbox), false)
        );
        assert_eq!(
            (all[3].parent.as_ref(), all[3].path.len()),
            (None, 1),
            "its parent cannot be seen"
        );
        assert!(!all[4].selectable && all[0].role.is_none());
        assert!(
            boxes
                .describe_all(true)
                .iter()
                .all(|m| !m.can_rename && !m.can_delete)
        );
        assert_eq!(boxes.role(MailboxRole::Inbox).unwrap().id, "i");
        assert_eq!(
            boxes.others(&["i".into(), "gone".into()]),
            ["c", "p", "x", "n"]
        );
    }

    #[test]
    fn parents_in_a_circle() {
        let boxes =
            list(r#"[{"id":"a","name":"A","parentId":"b"},{"id":"b","name":"B","parentId":"a"}]"#);
        assert_eq!(
            boxes.describe(boxes.get("a"), false)[0].path.len(),
            MAX_DEPTH
        );
    }

    #[test]
    fn counts_alone_are_not_a_change() {
        let changes = |json: &str| {
            serde_json::from_str::<MailboxChanges>(json)
                .unwrap()
                .is_of_interest()
        };
        let with = |more: &str| {
            format!(
                r#"{{"oldState":"1","newState":"2","created":[],"updated":["a"],"destroyed":[]{more}}}"#
            )
        };
        assert!(!changes(&with(
            r#","updatedProperties":["totalEmails","unreadThreads"]"#
        )));
        assert!(changes(&with(
            r#","updatedProperties":["totalEmails","name"]"#
        )));
        assert!(changes(&with(r#","updatedProperties":null"#)));
        assert!(changes(&with("")));
        assert!(changes(&with(
            r#","updatedProperties":["totalEmails"],"hasMoreChanges":true"#
        )));
        assert!(!changes(
            r#"{"newState":"2","created":[],"updated":[],"destroyed":null}"#
        ));
        assert!(changes(
            r#"{"newState":"2","created":["x"],"updated":[],"destroyed":[]}"#
        ));
    }
}
