//! From what the server lists to what the rest of the program works with.

use super::Entry;
use crate::{
    facts::{Layout, Namespace, strip_prefix},
    wire::{names::display, response::MailboxStatus},
};
use pr_types::{MailboxKind, MailboxRole, RemoteMailbox};
use std::collections::{HashMap, HashSet};

/// Mailboxes further down are left out. Nobody makes them, except to do harm.
const DEEPEST: usize = 50;

/// Roles come from SPECIAL-USE (RFC 6154, 8457) and from names that servers used before.
pub(crate) fn role_of(entry: &Entry) -> Option<MailboxRole> {
    const ROLES: [(&str, MailboxRole); 11] = [
        ("archive", MailboxRole::Archive),
        ("drafts", MailboxRole::Drafts),
        ("sent", MailboxRole::Sent),
        ("trash", MailboxRole::Trash),
        ("junk", MailboxRole::Junk),
        ("spam", MailboxRole::Junk),
        ("all", MailboxRole::All),
        ("allmail", MailboxRole::All),
        ("flagged", MailboxRole::Flagged),
        ("starred", MailboxRole::Flagged),
        ("important", MailboxRole::Important),
    ];
    if entry.id == "INBOX" {
        return Some(MailboxRole::Inbox);
    }
    ROLES
        .iter()
        .find(|(name, _)| entry.has(name))
        .map(|(_, r)| *r)
}

/// The levels of a name, without the prefix of the user's own namespace, as the server writes them.
fn levels<'a>(id: &'a str, namespace: Option<&Namespace>, delimiter: Option<char>) -> Vec<&'a str> {
    let own = namespace
        .filter(|n| n.personal)
        .and_then(|n| strip_prefix(id, &n.prefix))
        .filter(|r| !r.is_empty());
    let name = own.unwrap_or(id);
    match delimiter {
        // Some servers write a delimiter in front, and some at the end.
        Some(d) => {
            let mut out: Vec<&str> = name.split(d).filter(|l| !l.is_empty()).collect();
            if out.is_empty() {
                out.push(name);
            }
            out
        }
        None => vec![name],
    }
}

/// What the user sees of a name, from the root down.
fn path_of(id: &str, layout: &Layout, delimiter: Option<char>) -> Vec<String> {
    levels(id, layout.namespace_of(id), delimiter)
        .into_iter()
        .map(display)
        .collect()
}

/// The mailbox above this one. `None` at the top.
pub(crate) fn parent_of(id: &str, layout: &Layout, delimiter: Option<char>) -> Option<String> {
    let d = delimiter?;
    if levels(id, layout.namespace_of(id), delimiter).len() < 2 {
        return None;
    }
    let above = id.trim_end_matches(d).rsplit_once(d)?.0.trim_end_matches(d);
    Some(if above.eq_ignore_ascii_case("INBOX") {
        "INBOX".into()
    } else {
        above.to_owned()
    })
}

/// One mailbox on its own.
pub(crate) fn describe(
    entry: &Entry,
    layout: &Layout,
    status: Option<&MailboxStatus>,
) -> RemoteMailbox {
    let role = role_of(entry);
    let own = can_change(entry, role);
    RemoteMailbox {
        path: path_of(&entry.id, layout, entry.delimiter),
        parent: parent_of(&entry.id, layout, entry.delimiter),
        stable_id: stable_id(entry, status),
        role,
        kind: MailboxKind::Folder,
        selectable: entry.is_selectable(),
        subscribed: entry.has("subscribed") || role == Some(MailboxRole::Inbox),
        can_rename: own,
        can_delete: own,
        total: status.and_then(|s| s.messages),
        unread: status.and_then(|s| s.unseen),
        color: None,
        remote_id: entry.id.clone(),
    }
}

/// Moving a mailbox that programs look for by its use would only confuse them.
fn can_change(entry: &Entry, role: Option<MailboxRole>) -> bool {
    role.is_none() && !entry.has("nonexistent")
}

fn stable_id(entry: &Entry, status: Option<&MailboxStatus>) -> Option<String> {
    let status = status?;
    // INBOX always has this name, even when its messages have moved with their UIDVALIDITY.
    if entry.id == "INBOX" {
        return None;
    }
    match &status.mailbox_id {
        Some(id) => Some(format!("id:{id}")),
        None => status.uidvalidity.map(|v| format!("uv:{v}")),
    }
}

/// The complete list for a server with folders.
pub(super) fn mailboxes(
    entries: &[Entry],
    subscribed: Option<&HashSet<String>>,
    layout: &Layout,
    status: impl Fn(&str) -> Option<MailboxStatus>,
) -> Vec<RemoteMailbox> {
    let mut out: Vec<RemoteMailbox> = Vec::with_capacity(entries.len());
    let mut roles = HashSet::new();
    for entry in entries {
        let mut m = describe(entry, layout, status(&entry.id).as_ref());
        if m.path.len() > DEEPEST {
            continue;
        }
        if let Some(set) = subscribed {
            m.subscribed |= set.contains(&entry.id);
        }
        // Another user's Drafts are not ours, and there is one of each.
        let personal = layout.namespace_of(&entry.id).is_none_or(|n| n.personal);
        if !personal || m.role.is_some_and(|r| !roles.insert(r)) {
            m.role = None;
            m.can_rename = can_change(entry, None);
            m.can_delete = m.can_rename;
        }
        out.push(m);
    }
    if !roles.contains(&MailboxRole::Inbox) {
        // It exists on every server, whatever the list says.
        let entry = Entry {
            id: "INBOX".into(),
            delimiter: None,
            attributes: Vec::new(),
        };
        out.push(describe(&entry, layout, status("INBOX").as_ref()));
    }
    unique_ids(&mut out);
    add_parents(&mut out, layout, entries);
    count_unused_subscriptions(&mut out, layout);
    // Many servers list in the order of their file system.
    out.sort_by_cached_key(|m| {
        let path: Vec<String> = m.path.iter().map(|p| p.to_lowercase()).collect();
        (
            m.role != Some(MailboxRole::Inbox),
            path,
            m.remote_id.clone(),
        )
    });
    out
}

/// A UIDVALIDITY that several have identifies none of them.
pub(crate) fn unique_ids(list: &mut [RemoteMailbox]) {
    let mut count: HashMap<String, u32> = HashMap::new();
    for id in list.iter().filter_map(|m| m.stable_id.clone()) {
        let n = count.entry(id).or_default();
        *n = n.saturating_add(1);
    }
    for m in list {
        m.stable_id
            .take_if(|id| count.get(id).is_some_and(|n| *n > 1));
    }
}

/// Levels that exist only as a part of names (RFC 3501, 6.3.8).
pub(crate) fn add_parents(list: &mut Vec<RemoteMailbox>, layout: &Layout, entries: &[Entry]) {
    let mut have: HashSet<String> = list.iter().map(|m| m.remote_id.clone()).collect();
    let delimiters: HashMap<&str, char> = entries
        .iter()
        .filter_map(|e| Some((e.id.as_str(), e.delimiter?)))
        .collect();
    let mut missing: Vec<(String, char)> = list
        .iter()
        .filter_map(|m| Some((m.parent.clone()?, *delimiters.get(m.remote_id.as_str())?)))
        .collect();
    while let Some((id, delimiter)) = missing.pop() {
        if !have.insert(id.clone()) {
            continue;
        }
        let entry = Entry {
            id,
            delimiter: Some(delimiter),
            attributes: vec!["nonexistent".into(), "subscribed".into()],
        };
        let m = describe(&entry, layout, None);
        missing.extend(m.parent.clone().map(|p| (p, delimiter)));
        list.push(m);
    }
}

/// Someone whose programs never subscribe to anything still wants to see the mailboxes.
fn count_unused_subscriptions(list: &mut [RemoteMailbox], layout: &Layout) {
    let own = |m: &RemoteMailbox| layout.namespace_of(&m.remote_id).is_none_or(|n| n.personal);
    if !list
        .iter()
        .any(|m| own(m) && m.subscribed && m.selectable && m.role.is_none())
    {
        for m in list.iter_mut().filter(|m| own(m)) {
            m.subscribed = true;
        }
    }
}
