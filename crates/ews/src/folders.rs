//! The tree of folders.
//!
//! One request lists all of them with their numbers. The names under which Exchange knows its
//! own folders tell which one is the inbox, whatever the language of the mailbox.

use crate::http::Lane;
use crate::soap::{Answer, Call, Soap};
use crate::xml::{Element, escape};
use pr_types::{Error, ErrorKind, MailboxKind, MailboxRole, OpOutcome, RemoteMailbox, Result};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

mod print;
pub(crate) use print::Print;

/// Folders per request. Exchange gives out 1000 at most.
const PAGE: usize = 500;
/// Exchange itself advises against more than 10 000.
const MAX_FOLDERS: usize = 20_000;
const MAX_DEPTH: usize = 100;

/// The folders with a name of their own in the protocol that matter here. What is on its way out,
/// transcripts of chats and protocols of synchronisation errors are not mail.
const NAMED: [(&str, Meaning); 14] = [
    ("inbox", Meaning::Role(MailboxRole::Inbox)),
    ("drafts", Meaning::Role(MailboxRole::Drafts)),
    ("sentitems", Meaning::Role(MailboxRole::Sent)),
    ("deleteditems", Meaning::Role(MailboxRole::Trash)),
    ("junkemail", Meaning::Role(MailboxRole::Junk)),
    ("archive", Meaning::Role(MailboxRole::Archive)),
    ("outbox", Meaning::NoMail),
    ("conversationhistory", Meaning::NoMail),
    ("syncissues", Meaning::NoMail),
    ("conflicts", Meaning::NoMail),
    ("localfailures", Meaning::NoMail),
    ("serverfailures", Meaning::NoMail),
    ("clutter", Meaning::Fixed),
    ("scheduled", Meaning::Fixed),
];
/// Those of [`NAMED`] that a request may ask for by name on every version.
const ALWAYS_NAMED: usize = 9;

const SHAPE: &str = "<m:FolderShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
    <t:FieldURI FieldURI=\"folder:ParentFolderId\"/>\
    <t:FieldURI FieldURI=\"folder:FolderClass\"/>\
    <t:FieldURI FieldURI=\"folder:DisplayName\"/>\
    <t:FieldURI FieldURI=\"folder:TotalCount\"/>\
    <t:FieldURI FieldURI=\"folder:ChildFolderCount\"/>\
    <t:FieldURI FieldURI=\"folder:UnreadCount\"/>\
    <t:FieldURI FieldURI=\"folder:DistinguishedFolderId\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x10F4\" PropertyType=\"Boolean\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x670A\" PropertyType=\"SystemTime\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x670B\" PropertyType=\"Integer\"/>\
    </t:AdditionalProperties></m:FolderShape>";

/// PidTagAttributeHidden.
const HIDDEN: u16 = 0x10f4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meaning {
    Role(MailboxRole),
    /// A folder like any other that cannot be renamed or deleted.
    Fixed,
    /// Left out, with everything in it.
    NoMail,
}

/// What we remember about the folders while the account is connected.
#[derive(Debug, Default)]
pub(crate) struct Folders(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// The last complete list.
    list: Option<Arc<[RemoteMailbox]>>,
    /// Our own folders of the server by id. Ids of folders never change.
    meanings: HashMap<String, Meaning>,
    /// How the folders looked when they were last asked, for the next `sync` to remember.
    prints: HashMap<String, Print>,
}

/// A folder as the server describes it.
#[derive(Debug, Clone)]
struct Folder {
    id: String,
    parent: Option<String>,
    class: String,
    name: String,
    total: Option<u32>,
    children: Option<u32>,
    unread: Option<u32>,
    named: Option<String>,
    hidden: bool,
    is_search: bool,
    print: Option<Print>,
}

impl Folder {
    fn read(folder: Element<'_>, now: pr_types::Timestamp) -> Option<Self> {
        let id = |name: &str| {
            folder
                .child(name)
                .and_then(|id| id.attribute("Id"))
                .map(str::to_owned)
        };
        let number = |name: &str| folder.child_text(name).and_then(|n| n.trim().parse().ok());
        let hidden = crate::items::extended(folder, HIDDEN).map(str::trim);
        Some(Self {
            id: id("FolderId").filter(|id| !id.is_empty())?,
            parent: id("ParentFolderId"),
            class: folder
                .child_text("FolderClass")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase(),
            name: folder
                .child_text("DisplayName")
                .unwrap_or_default()
                .to_owned(),
            total: number("TotalCount"),
            children: number("ChildFolderCount"),
            unread: number("UnreadCount"),
            named: folder
                .child_text("DistinguishedFolderId")
                .map(|n| n.trim().to_ascii_lowercase()),
            hidden: matches!(hidden, Some("true" | "1")),
            is_search: folder.name() == "SearchFolder",
            print: Print::read(folder, now),
        })
    }

    fn holds_mail(&self) -> bool {
        let mail = matches!(self.class.as_str(), "" | "ipf" | "ipf.note")
            || self.class.starts_with("ipf.note.");
        mail && !self.hidden && !self.is_search
    }
}

impl Folders {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn meaning(&self, id: &str) -> Option<Meaning> {
        self.state().meanings.get(id).copied()
    }

    /// The last list, or a new one if there is none yet.
    pub async fn current(&self, soap: &Soap, lane: Lane) -> Result<Arc<[RemoteMailbox]>> {
        let list = self.state().list.clone();
        match list {
            Some(list) => Ok(list),
            None => self.list(soap, lane).await,
        }
    }

    /// All folders for mail, parents before their children.
    pub async fn list(&self, soap: &Soap, lane: Lane) -> Result<Arc<[RemoteMailbox]>> {
        let folders = find_all(soap, lane).await?;
        let mut meanings: HashMap<String, Meaning> = HashMap::new();
        for folder in &folders {
            let named = folder.named.as_deref();
            if let Some((_, meaning)) = NAMED.iter().find(|(name, _)| Some(*name) == named) {
                meanings.insert(folder.id.clone(), *meaning);
            }
        }
        if !meanings
            .values()
            .any(|m| *m == Meaning::Role(MailboxRole::Inbox))
        {
            meanings.extend(ask_by_name(soap, lane).await?);
        }
        let list: Arc<[RemoteMailbox]> = arrange(&folders, &meanings).into();
        let mut state = self.state();
        state.meanings = meanings;
        state.list = Some(list.clone());
        state.prints = folders
            .into_iter()
            .filter_map(|f| Some((f.id, f.print?)))
            .collect();
        Ok(list)
    }

    /// Asks how these folders look now and remembers it. The answers are in the same order, `None`
    /// for those that the server says nothing about.
    pub async fn look(&self, soap: &Soap, lane: Lane, ids: &[&str]) -> Result<Vec<Option<Print>>> {
        let mut prints = Vec::with_capacity(ids.len());
        for some in ids.chunks(PAGE) {
            let mut answer = get(soap, lane, some.iter().map(|id| by_id(id))).await?;
            let now = answer.server_time();
            while let Some(reply) = answer.next().await? {
                prints.push(match reply.check() {
                    Ok(message) => message
                        .child("Folders")
                        .and_then(|list| list.children().next())
                        .and_then(|folder| Print::read(folder, now)),
                    // It no longer exists, which the list of folders will show.
                    Err(refusal) if refusal.is_missing() => None,
                    Err(refusal) => return Err(refusal.error()),
                });
            }
        }
        prints.resize(ids.len(), None);
        let mut state = self.state();
        for (id, print) in ids.iter().zip(&prints) {
            match print {
                Some(print) => state.prints.insert((*id).to_owned(), print.clone()),
                None => state.prints.remove(*id),
            };
        }
        Ok(prints)
    }

    /// How a folder looked when it was last asked. A sync that begins after that covers it.
    pub fn print(&self, id: &str) -> Option<Print> {
        self.state().prints.get(id).cloned()
    }

    /// How many items a folder had in the last list.
    pub fn total(&self, id: &str) -> Option<u32> {
        let state = self.state();
        state
            .list
            .iter()
            .flat_map(|list| list.iter())
            .find(|m| m.remote_id == id)?
            .total
    }

    fn forget(&self) {
        self.state().list = None;
    }

    /// Makes a folder. One of this name in this place is what was wanted.
    pub async fn create(&self, soap: &Soap, name: &str, parent: Option<&str>) -> Result<OpOutcome> {
        let name = checked(name)?;
        let body = format!(
            "<m:CreateFolder><m:ParentFolderId>{}</m:ParentFolderId><m:Folders><t:Folder>\
             <t:FolderClass>IPF.Note</t:FolderClass><t:DisplayName>{}</t:DisplayName>\
             </t:Folder></m:Folders></m:CreateFolder>",
            place(parent),
            escape(name),
        );
        let mut answer = soap
            .call(Lane::Background, |_| {
                Call::new("CreateFolder", body.clone())
            })
            .await?;
        let made = match answer.next().await?.ok_or_else(nothing)?.check() {
            Ok(message) => message
                .child("Folders")
                .and_then(|l| l.children().next())
                .and_then(id_of),
            Err(refusal) if refusal.error().kind == ErrorKind::Conflict => None,
            Err(refusal) => return Err(refusal.error()),
        };
        drop(answer);
        let list = self.list(soap, Lane::Background).await?;
        let found = list.iter().find(|m| match &made {
            Some(id) => m.remote_id == *id,
            None => {
                m.parent.as_deref() == parent
                    && m.path
                        .last()
                        .is_some_and(|n| n.to_lowercase() == name.to_lowercase())
            }
        });
        match found {
            Some(mailbox) => Ok(OpOutcome {
                mailbox: Some(mailbox.clone()),
                ..OpOutcome::default()
            }),
            // There is one, but it is for something else.
            None => Err(Error::conflict("A folder with this name already exists")),
        }
    }

    /// Gives a folder another name or place. Either may be done already by an earlier attempt.
    pub async fn rename(
        &self,
        soap: &Soap,
        mailbox: &str,
        name: &str,
        parent: Option<Option<&str>>,
    ) -> Result<OpOutcome> {
        let name = checked(name)?;
        let list = self.list(soap, Lane::Background).await?;
        let before = list
            .iter()
            .find(|m| m.remote_id == mailbox)
            .ok_or_else(|| Error::not_found("This folder does not exist any more"))?;
        if self.meaning(mailbox).is_some() {
            return Err(Error::invalid(
                "This folder belongs to the mailbox and cannot be renamed",
            ));
        }
        let moves = parent.is_some_and(|parent| before.parent.as_deref() != parent);
        let renames = before.path.last().is_none_or(|old| old != name);
        let to = parent.flatten();
        if moves && moves_into_itself(&list, mailbox, to) {
            return Err(Error::invalid("A folder cannot be moved into itself"));
        }
        let mut renamed = false;
        if moves {
            match self.move_to(soap, mailbox, to).await {
                // The new place has a folder with the old name. The other order works then.
                Err(e) if e.kind == ErrorKind::Conflict && renames => {
                    self.set_name(soap, mailbox, name).await?;
                    renamed = true;
                    self.move_to(soap, mailbox, to).await?;
                }
                other => other?,
            }
        }
        if renames && !renamed {
            self.set_name(soap, mailbox, name).await?;
        }
        let list = self.list(soap, Lane::Background).await?;
        let after = list.iter().find(|m| m.remote_id == mailbox).cloned();
        // There is a server that keeps the old name without a word if the new one is taken.
        if after
            .as_ref()
            .is_some_and(|m| m.path.last().is_some_and(|now| now != name))
        {
            return Err(Error::conflict("A folder with this name already exists"));
        }
        Ok(OpOutcome {
            mailbox: after,
            ..OpOutcome::default()
        })
    }

    async fn set_name(&self, soap: &Soap, id: &str, name: &str) -> Result<()> {
        let body = format!(
            "<m:UpdateFolder><m:FolderChanges><t:FolderChange>{}<t:Updates><t:SetFolderField>\
             <t:FieldURI FieldURI=\"folder:DisplayName\"/><t:Folder><t:DisplayName>{}</t:DisplayName>\
             </t:Folder></t:SetFolderField></t:Updates></t:FolderChange></m:FolderChanges></m:UpdateFolder>",
            by_id(id),
            escape(name),
        );
        self.change(soap, "UpdateFolder", body).await
    }

    async fn move_to(&self, soap: &Soap, id: &str, parent: Option<&str>) -> Result<()> {
        let body = format!(
            "<m:MoveFolder><m:ToFolderId>{}</m:ToFolderId><m:FolderIds>{}</m:FolderIds></m:MoveFolder>",
            place(parent),
            by_id(id),
        );
        self.change(soap, "MoveFolder", body).await
    }

    async fn change(&self, soap: &Soap, operation: &'static str, body: String) -> Result<()> {
        self.forget();
        soap.call(Lane::Background, |_| Call::new(operation, body.clone()))
            .await?
            .only()
            .await?;
        Ok(())
    }

    /// Deletes a folder that is empty.
    pub async fn delete(&self, soap: &Soap, mailbox: &str) -> Result<OpOutcome> {
        // The list knows which folders belong to the mailbox.
        self.current(soap, Lane::Background).await?;
        if self.meaning(mailbox).is_some() {
            return Err(Error::invalid(
                "This folder belongs to the mailbox and cannot be deleted",
            ));
        }
        let mut answer = get(soap, Lane::Background, [by_id(mailbox)].into_iter()).await?;
        let now = answer.server_time();
        let folder = match answer.next().await?.ok_or_else(nothing)?.check() {
            Ok(message) => message
                .child("Folders")
                .and_then(|l| l.children().next())
                .and_then(|folder| Folder::read(folder, now))
                .ok_or_else(nothing)?,
            Err(refusal) if refusal.is_missing() => return Ok(OpOutcome::default()),
            Err(refusal) => return Err(refusal.error()),
        };
        drop(answer);
        if folder.children != Some(0) {
            return Err(Error::invalid("The folder contains other folders"));
        }
        // Without a number it is not known to be empty, so nothing is deleted.
        if folder.total != Some(0) {
            return Err(Error::invalid("The folder is not empty"));
        }
        self.forget();
        // Neither is forever, should something arrive at this moment. But in the folder for deleted
        // items it would still be there for everybody to see.
        let mut refused = nothing();
        for kind in ["SoftDelete", "MoveToDeletedItems"] {
            let body = format!(
                "<m:DeleteFolder DeleteType=\"{kind}\"><m:FolderIds>{}</m:FolderIds></m:DeleteFolder>",
                by_id(mailbox)
            );
            let mut answer = soap
                .call(Lane::Background, |_| {
                    Call::new("DeleteFolder", body.clone())
                })
                .await?;
            refused = match answer.next().await?.ok_or_else(nothing)?.check() {
                Err(refusal) if !refusal.is_missing() => refusal.error(),
                _ => return Ok(OpOutcome::default()),
            };
            if refused.is_transient() {
                break;
            }
        }
        Err(refused)
    }
}

/// `<t:FolderId>` for an id.
pub(crate) fn by_id(id: &str) -> String {
    format!("<t:FolderId Id=\"{}\"/>", escape(id))
}

/// `<t:DistinguishedFolderId>` for one of the names that Exchange has for its own folders.
pub(crate) fn named(name: &str) -> String {
    format!("<t:DistinguishedFolderId Id=\"{name}\"/>")
}

/// Where a folder goes. The topmost folders are in one that has only a name.
fn place(parent: Option<&str>) -> String {
    parent.map_or_else(|| named("msgfolderroot"), by_id)
}

fn id_of(folder: Element<'_>) -> Option<String> {
    folder.child("FolderId")?.attribute("Id").map(str::to_owned)
}

fn checked(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 255 || name.contains(char::is_control) {
        return Err(Error::invalid("This is not a name for a folder"));
    }
    Ok(name)
}

fn nothing() -> Error {
    Error::protocol("The server did not say what became of the request")
}

fn moves_into_itself(list: &[RemoteMailbox], id: &str, to: Option<&str>) -> bool {
    let mut at = to;
    for _ in 0..=MAX_DEPTH {
        match at {
            None => return false,
            Some(here) if here == id => return true,
            Some(here) => {
                at = list
                    .iter()
                    .find(|m| m.remote_id == here)
                    .and_then(|m| m.parent.as_deref())
            }
        }
    }
    true
}

async fn get(soap: &Soap, lane: Lane, ids: impl Iterator<Item = String>) -> Result<Answer> {
    let ids: String = ids.collect();
    let body = format!("<m:GetFolder>{SHAPE}<m:FolderIds>{ids}</m:FolderIds></m:GetFolder>");
    Ok(soap
        .call(lane, |_| Call::new("GetFolder", body.clone()))
        .await?)
}

/// Every folder below the top, in pages.
async fn find_all(soap: &Soap, lane: Lane) -> Result<Vec<Folder>> {
    let mut folders: Vec<Folder> = Vec::new();
    let mut seen = HashSet::new();
    let mut offset = 0;
    loop {
        let body = format!(
            "<m:FindFolder Traversal=\"Deep\">{SHAPE}\
             <m:IndexedPageFolderView MaxEntriesReturned=\"{PAGE}\" Offset=\"{offset}\" BasePoint=\"Beginning\"/>\
             <m:ParentFolderIds><t:DistinguishedFolderId Id=\"msgfolderroot\"/></m:ParentFolderIds>\
             </m:FindFolder>"
        );
        let mut answer = soap
            .call(lane, |_| Call::new("FindFolder", body.clone()))
            .await?;
        let now = answer.server_time();
        let message = answer.only().await?;
        let root = message.child("RootFolder").ok_or_else(nothing)?;
        let is_last = root.attribute("IncludesLastItemInRange") != Some("false");
        let page = root
            .child("Folders")
            .into_iter()
            .flat_map(|list| list.children());
        let before = offset;
        for folder in page {
            offset += 1;
            if let Some(folder) = Folder::read(folder, now)
                && seen.insert(folder.id.clone())
            {
                folders.push(folder);
            }
        }
        if is_last || offset == before {
            return Ok(folders);
        }
        if folders.len() > MAX_FOLDERS {
            return Err(Error::protocol(
                "The mailbox has more folders than can be real",
            ));
        }
    }
}

/// For servers that do not mention the names in the list.
async fn ask_by_name(soap: &Soap, lane: Lane) -> Result<HashMap<String, Meaning>> {
    let names = NAMED
        .iter()
        .filter(|(name, _)| *name != "archive")
        .take(ALWAYS_NAMED);
    let ids = names.clone().map(|(name, _)| named(name));
    let mut answer = get(soap, lane, ids).await?;
    let mut meanings = HashMap::new();
    for (_, meaning) in names {
        let Some(reply) = answer.next().await? else {
            break;
        };
        // Not every mailbox has every folder.
        if let Ok(message) = reply.check()
            && let Some(id) = message
                .child("Folders")
                .and_then(|l| l.children().next())
                .and_then(id_of)
        {
            meanings.insert(id, *meaning);
        }
    }
    Ok(meanings)
}

/// Folders for mail as a tree, parents first. A folder below one that is left out moves up, unless
/// that one is left out with everything in it.
fn arrange(folders: &[Folder], meanings: &HashMap<String, Meaning>) -> Vec<RemoteMailbox> {
    let by_id: HashMap<&str, &Folder> = folders.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut placed: Vec<(usize, RemoteMailbox)> = Vec::new();
    for folder in folders.iter().filter(|f| f.holds_mail()) {
        // From this folder up to the top.
        let mut line = Vec::new();
        let mut at = Some(folder);
        while let Some(here) = at {
            if line.len() > MAX_DEPTH {
                break;
            }
            line.push(here);
            at = here
                .parent
                .as_deref()
                .and_then(|parent| by_id.get(parent))
                .copied();
        }
        let left_out = |f: &&Folder| f.hidden || meanings.get(&f.id) == Some(&Meaning::NoMail);
        // Deeper than allowed means in a circle.
        if line.len() > MAX_DEPTH || line.iter().any(left_out) {
            continue;
        }
        let meaning = meanings.get(&folder.id);
        placed.push((
            line.len(),
            RemoteMailbox {
                remote_id: folder.id.clone(),
                path: line.iter().rev().map(|f| f.name.clone()).collect(),
                parent: line
                    .iter()
                    .skip(1)
                    .find(|f| f.holds_mail())
                    .map(|f| f.id.clone()),
                stable_id: None,
                role: match meaning {
                    Some(Meaning::Role(role)) => Some(*role),
                    _ => None,
                },
                kind: MailboxKind::Folder,
                selectable: true,
                subscribed: true,
                can_rename: meaning.is_none(),
                can_delete: meaning.is_none(),
                total: folder.total,
                unread: folder.unread,
                color: None,
            },
        ));
    }
    placed.sort_by_key(|(depth, _)| *depth);
    placed.into_iter().map(|(_, mailbox)| mailbox).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: &str, parent: &str, class: &str) -> Folder {
        Folder {
            id: id.into(),
            parent: Some(parent.into()),
            class: class.into(),
            name: id.to_uppercase(),
            total: None,
            children: None,
            unread: None,
            named: None,
            hidden: false,
            is_search: false,
            print: None,
        }
    }

    #[test]
    fn makes_a_tree_of_the_folders_for_mail() {
        let mut hidden = folder("hidden", "root", "");
        hidden.hidden = true;
        let folders = [
            folder("deep", "contacts", "ipf.note"),
            folder("contacts", "a", "ipf.contact"),
            folder("a", "root", "ipf.note.outlookhomepage"),
            folder("inbox", "root", "ipf.note"),
            folder("sync", "root", "ipf.note"),
            folder("conflicts", "sync", "ipf.note"),
            hidden,
            folder("below", "hidden", "ipf.note"),
            folder("round1", "round2", "ipf.note"),
            folder("round2", "round1", "ipf.note"),
            folder("notebook", "root", "ipf.notebook"),
        ];
        let meanings = HashMap::from([
            ("inbox".to_owned(), Meaning::Role(MailboxRole::Inbox)),
            ("sync".to_owned(), Meaning::NoMail),
        ]);
        let list = arrange(&folders, &meanings);
        let ids: Vec<_> = list.iter().map(|m| m.remote_id.as_str()).collect();
        assert_eq!(ids, ["a", "inbox", "deep"]);
        assert_eq!(list[2].path, ["A", "CONTACTS", "DEEP"]);
        assert_eq!(list[2].parent.as_deref(), Some("a"));
        assert_eq!(
            (list[1].role, list[1].can_delete),
            (Some(MailboxRole::Inbox), false)
        );
        assert!(list[0].can_rename);
        assert!(moves_into_itself(&list, "a", Some("deep")));
        assert!(!moves_into_itself(&list, "deep", Some("inbox")));
        assert!(!moves_into_itself(&list, "deep", None));
    }
}
