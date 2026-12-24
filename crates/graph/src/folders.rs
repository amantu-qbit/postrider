//! The tree of folders.
//!
//! `api-reference/v1.0/api/user-list-mailfolders.md` returns one level at a time, so the tree takes
//! as many round trips as it has levels. The well-known names of
//! `api-reference/v1.0/resources/mailfolder.md` tell which folder is which, whatever the language of
//! the mailbox.

use crate::api::{Body, Call, Client, Item, Lane, Path, Refusal};
use crate::model::{Folder, Page, extended};
use pr_types::{Error, ErrorKind, MailboxKind, MailboxRole, OpOutcome, RemoteMailbox, Result};
use reqwest::Method;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Exchange itself allows 10 000 folders below one.
const MAX_FOLDERS: usize = 20_000;
const MAX_DEPTH: usize = 100;
/// Each round trip goes one level down or one page on.
const MAX_ROUNDS: usize = 500;
const PAGE: &str = "250";
const LIMIT: usize = 16 << 20;
/// The class of what a folder contains.
const CLASS: &str = "String 0x3613";
const SELECT: &str =
    "id,displayName,parentFolderId,childFolderCount,totalItemCount,unreadItemCount,isHidden";

/// The names we ask for, those that every mailbox has first. What is on its way out, transcripts of
/// chats and protocols of synchronisation errors are not mail.
const WELL_KNOWN: &[(&str, Meaning)] = &[
    ("msgfolderroot", Meaning::Root),
    ("inbox", Meaning::Role(MailboxRole::Inbox)),
    ("drafts", Meaning::Role(MailboxRole::Drafts)),
    ("sentitems", Meaning::Role(MailboxRole::Sent)),
    ("deleteditems", Meaning::Role(MailboxRole::Trash)),
    ("junkemail", Meaning::Role(MailboxRole::Junk)),
    ("archive", Meaning::Role(MailboxRole::Archive)),
    ("outbox", Meaning::NoMail),
    ("conversationhistory", Meaning::NoMail),
    ("syncissues", Meaning::NoMail),
    ("clutter", Meaning::Fixed),
    ("scheduled", Meaning::Fixed),
];
/// Without these there is no mailbox.
const NEEDED: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meaning {
    Root,
    Role(MailboxRole),
    /// A folder like any other that cannot be renamed or deleted.
    Fixed,
    /// Left out, with everything in it.
    NoMail,
}

/// What we remember about the folders while the account is connected.
#[derive(Debug, Default)]
pub(crate) struct Folders {
    /// Ids do not change: `concepts/outlook-immutable-id.md` says so about folders.
    meanings: Mutex<HashMap<&'static str, (String, Meaning)>>,
    /// The last complete list.
    list: Mutex<Option<Arc<[RemoteMailbox]>>>,
    /// Folders that messages have gone to and that no list contains, because they are hidden or not
    /// for mail.
    unseen: Mutex<HashSet<String>>,
    /// The service does not tell the class of a folder in a list.
    classless: AtomicBool,
}

impl Folders {
    fn unseen(&self) -> MutexGuard<'_, HashSet<String>> {
        self.unseen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The list for the engine. What was not in it before may be there now.
    pub async fn list_anew(&self, api: &Client, lane: Lane) -> Result<Vec<RemoteMailbox>> {
        let list = self.list(api, lane).await?;
        self.unseen().clear();
        Ok(list.to_vec())
    }

    /// All folders, with those that messages have gone to, unless nobody is to see them.
    pub async fn including(
        &self,
        api: &Client,
        lane: Lane,
        ids: &[&str],
    ) -> Result<Arc<[RemoteMailbox]>> {
        let list = self.current(api, lane).await?;
        let unknown = |list: &[RemoteMailbox]| -> Vec<String> {
            let is_new = |id: &&&str| {
                self.meaning(id).is_none() && !list.iter().any(|m| m.remote_id == ***id)
            };
            ids.iter()
                .filter(is_new)
                .map(|id| (*id).to_owned())
                .collect()
        };
        let missing = unknown(&list);
        if missing.iter().all(|id| self.unseen().contains(id)) {
            return Ok(list);
        }
        // Somebody has made a folder and put them there.
        let list = self.list(api, lane).await?;
        self.unseen().extend(unknown(&list));
        Ok(list)
    }

    fn meaning(&self, id: &str) -> Option<Meaning> {
        let meanings = self.meanings.lock().unwrap_or_else(PoisonError::into_inner);
        meanings
            .values()
            .find(|(known, _)| known == id)
            .map(|(_, m)| *m)
    }

    fn id(&self, name: &str) -> Option<String> {
        self.meanings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .map(|(id, _)| id.clone())
    }

    /// The last list, or a new one if there is none yet.
    pub async fn current(&self, api: &Client, lane: Lane) -> Result<Arc<[RemoteMailbox]>> {
        let list = self
            .list
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match list {
            Some(list) => Ok(list),
            None => self.list(api, lane).await,
        }
    }

    /// The id of the folder for drafts.
    pub async fn drafts(&self, api: &Client, lane: Lane) -> Result<String> {
        self.learn(api, lane).await?;
        self.id("drafts")
            .ok_or_else(|| Error::not_found("The mailbox has no folder for drafts"))
    }

    pub async fn list(&self, api: &Client, lane: Lane) -> Result<Arc<[RemoteMailbox]>> {
        self.learn(api, lane).await?;
        let mut out: Vec<RemoteMailbox> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        // Position of the folder above in `out`, and what lists the ones below it.
        let mut open = vec![(None, self.listing(Path::new("/me/mailFolders")))];
        let mut depth = 0;
        while !open.is_empty() {
            let mut next = Vec::new();
            for (above, page) in self.pages(api, lane, &open).await? {
                // A folder that is missing here disappears with all of its messages.
                if !page.value.whole || page.value.items.iter().any(|f| f.id.is_empty()) {
                    return Err(Error::protocol(
                        "Microsoft sent a list of folders that we do not understand",
                    ));
                }
                for f in page.value.items {
                    if !seen.insert(f.id.clone()) || !self.is_mail(&f) {
                        continue;
                    }
                    if out.len() >= MAX_FOLDERS {
                        return Err(Error::protocol(
                            "The mailbox has more folders than can be real",
                        ));
                    }
                    let up = above.and_then(|i: usize| out.get(i));
                    let mailbox = self.describe(&f, up);
                    if f.child_folder_count > 0 && depth < MAX_DEPTH {
                        let path = Path::new("/me/mailFolders").id(&f.id).then("/childFolders");
                        next.push((Some(out.len()), self.listing(path)));
                    }
                    out.push(mailbox);
                }
                if let Some(link) = page.next {
                    next.push((above, Path::link(&api.base.own(&link)?)));
                }
            }
            open = next;
            depth += 1;
            if depth > MAX_ROUNDS {
                return Err(Error::protocol("The list of folders does not end"));
            }
        }
        if !out.iter().any(|m| m.role == Some(MailboxRole::Inbox)) {
            return Err(Error::protocol(
                "Microsoft sent a list of folders without the inbox",
            ));
        }
        let list: Arc<[RemoteMailbox]> = out.into();
        *self.list.lock().unwrap_or_else(PoisonError::into_inner) = Some(list.clone());
        Ok(list)
    }

    async fn pages(
        &self,
        api: &Client,
        lane: Lane,
        open: &[(Option<usize>, Path)],
    ) -> Result<Vec<(Option<usize>, Page<Folder>)>> {
        let mut out = Vec::with_capacity(open.len());
        let items: Vec<Item> = open
            .iter()
            .map(|(_, path)| Item::get(path.clone()))
            .collect();
        for ((above, _), answer) in open.iter().zip(api.batch(lane, &items, 20, LIMIT).await) {
            match answer {
                Ok(answer) => out.push((*above, answer.json()?)),
                // Deleted since its parent was listed.
                Err(Refusal::Problem(p)) if p.is_gone() && above.is_some() => {}
                Err(Refusal::Problem(p))
                    if p.is_not_understood() && !self.classless.swap(true, Ordering::Relaxed) =>
                {
                    // Expanding properties is documented for single folders only.
                    let items: Vec<Item> = open
                        .iter()
                        .map(|(_, p)| Item::get(without_class(p)))
                        .collect();
                    let mut out = Vec::with_capacity(open.len());
                    for ((above, _), answer) in
                        open.iter().zip(api.batch(lane, &items, 20, LIMIT).await)
                    {
                        out.push((*above, answer.map_err(Error::from)?.json()?));
                    }
                    return Ok(out);
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }

    fn listing(&self, path: Path) -> Path {
        let path = path.query("$select", SELECT).query("$top", PAGE);
        if self.classless.load(Ordering::Relaxed) {
            return path;
        }
        path.query(
            "$expand",
            &format!("singleValueExtendedProperties($filter=id eq '{CLASS}')"),
        )
    }

    /// Learn the ids of the well-known folders that are not known yet.
    async fn learn(&self, api: &Client, lane: Lane) -> Result<()> {
        let unknown: Vec<(usize, &'static str, Meaning)> = {
            let known = self.meanings.lock().unwrap_or_else(PoisonError::into_inner);
            let all = WELL_KNOWN
                .iter()
                .enumerate()
                .map(|(n, (name, meaning))| (n, *name, *meaning));
            all.filter(|(_, name, _)| !known.contains_key(name))
                .collect()
        };
        let path = |name| Path::new("/me/mailFolders").id(name).query("$select", "id");
        let items: Vec<Item> = unknown
            .iter()
            .map(|(_, name, _)| Item::get(path(name)))
            .collect();
        for ((n, name, meaning), answer) in unknown
            .into_iter()
            .zip(api.batch(lane, &items, 20, LIMIT).await)
        {
            let id = match answer {
                Ok(answer) => answer.json::<Folder>()?.id,
                // Not every mailbox has every folder, and not every service every name.
                Err(Refusal::Problem(p))
                    if n >= NEEDED && (p.is_gone() || p.is_not_understood()) =>
                {
                    String::new()
                }
                Err(e) => return Err(e.into()),
            };
            // The archive appears when it is used for the first time, so it is asked for again.
            if !id.is_empty() || name != "archive" {
                self.meanings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(name, (id, meaning));
            }
        }
        Ok(())
    }

    fn is_mail(&self, f: &Folder) -> bool {
        let search = f
            .kind
            .as_deref()
            .is_some_and(|k| k.ends_with("mailSearchFolder"));
        let class = extended(&f.single_value_extended_properties, CLASS)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mail = class.is_empty()
            || class == "ipf"
            || class == "ipf.note"
            || class.starts_with("ipf.note.");
        !search && mail && f.is_hidden != Some(true) && self.meaning(&f.id) != Some(Meaning::NoMail)
    }

    fn describe(&self, f: &Folder, above: Option<&RemoteMailbox>) -> RemoteMailbox {
        let meaning = self.meaning(&f.id);
        let mut path = above.map(|m| m.path.clone()).unwrap_or_default();
        path.push(f.display_name.clone());
        RemoteMailbox {
            remote_id: f.id.clone(),
            path,
            parent: above.map(|m| m.remote_id.clone()),
            stable_id: None,
            role: match meaning {
                Some(Meaning::Role(role)) => Some(role),
                _ => None,
            },
            kind: MailboxKind::Folder,
            selectable: true,
            subscribed: true,
            can_rename: meaning.is_none(),
            can_delete: meaning.is_none(),
            total: f.total_item_count,
            unread: f.unread_item_count,
            color: None,
        }
    }

    /// The mailbox after a change, with the names above it as they are now.
    async fn described(&self, api: &Client, f: &Folder) -> Result<RemoteMailbox> {
        let list = self.list(api, Lane::Background).await?;
        if let Some(m) = list.iter().find(|m| m.remote_id == f.id) {
            return Ok(m.clone());
        }
        let above = f
            .parent_folder_id
            .as_deref()
            .and_then(|id| list.iter().find(|m| m.remote_id == id));
        Ok(self.describe(f, above))
    }

    pub async fn create(
        &self,
        api: &Client,
        name: &str,
        parent: Option<&str>,
    ) -> Result<OpOutcome> {
        self.learn(api, Lane::Background).await?;
        let path = match parent {
            Some(parent) => Path::new("/me/mailFolders")
                .id(parent)
                .then("/childFolders"),
            None => Path::new("/me/mailFolders"),
        };
        let body = Body::json(&json!({ "displayName": name_of(name)? }))?;
        let made = api
            .json::<Folder>(&Call::post(path, body, Lane::Background), LIMIT)
            .await;
        let folder = match made {
            Ok(folder) => folder,
            Err(failure) => {
                // An earlier attempt may have made it, or this one if the answer was lost.
                let e = failure.error();
                if !matches!(
                    e.kind,
                    ErrorKind::Conflict | ErrorKind::Network | ErrorKind::Timeout
                ) {
                    return Err(e);
                }
                let list = self.list(api, Lane::Background).await?;
                let there = list
                    .iter()
                    .find(|m| m.parent.as_deref() == parent && last(m) == Some(name.trim()));
                return match there {
                    Some(m) => Ok(OpOutcome {
                        mailbox: Some(m.clone()),
                        ..OpOutcome::default()
                    }),
                    None => Err(e),
                };
            }
        };
        Ok(OpOutcome {
            mailbox: Some(self.described(api, &folder).await?),
            ..OpOutcome::default()
        })
    }

    pub async fn rename(
        &self,
        api: &Client,
        mailbox: &str,
        name: &str,
        parent: Option<Option<&str>>,
    ) -> Result<OpOutcome> {
        self.learn(api, Lane::Background).await?;
        if self.meaning(mailbox).is_some() {
            return Err(Error::invalid(
                "This folder belongs to the mailbox and cannot be renamed",
            ));
        }
        let name = name_of(name)?;
        let root = self.id("msgfolderroot").unwrap_or_default();
        let place = Path::new("/me/mailFolders").id(mailbox);
        let get = Call::get(place.clone().query("$select", SELECT), Lane::Background);
        // An earlier attempt may have done all or half of it.
        let before: Folder = api.json(&get, LIMIT).await?;
        let to = parent.map(|p| p.unwrap_or(&root).to_owned());
        let to = to.filter(|p| before.parent_folder_id.as_ref() != Some(p));
        let renames = before.display_name != name;
        let moved = match &to {
            Some(to) => {
                change(
                    api,
                    Method::POST,
                    place.clone().then("/move"),
                    json!({ "destinationId": to }),
                )
                .await
            }
            None => Ok(()),
        };
        match (moved, &to) {
            // The new place has a folder with the old name. The other order works then.
            (Err(e), Some(to)) if e.kind == ErrorKind::Conflict && renames => {
                change(
                    api,
                    Method::PATCH,
                    place.clone(),
                    json!({ "displayName": name }),
                )
                .await?;
                change(
                    api,
                    Method::POST,
                    place.clone().then("/move"),
                    json!({ "destinationId": to }),
                )
                .await?;
            }
            (moved, _) => {
                moved?;
                if renames {
                    change(
                        api,
                        Method::PATCH,
                        place.clone(),
                        json!({ "displayName": name }),
                    )
                    .await?;
                }
            }
        }
        let after: Folder = api.json(&get, LIMIT).await?;
        Ok(OpOutcome {
            mailbox: Some(self.described(api, &after).await?),
            ..OpOutcome::default()
        })
    }

    pub async fn delete(&self, api: &Client, mailbox: &str) -> Result<OpOutcome> {
        self.learn(api, Lane::Background).await?;
        if self.meaning(mailbox).is_some() {
            return Err(Error::invalid(
                "This folder belongs to the mailbox and cannot be deleted",
            ));
        }
        let path = Path::new("/me/mailFolders").id(mailbox);
        let get = Call::get(path.clone().query("$select", SELECT), Lane::Background);
        match api.json::<Folder>(&get, LIMIT).await {
            Ok(f) if f.child_folder_count > 0 => {
                return Err(Error::invalid("The folder contains other folders"));
            }
            // Without a number it is not known to be empty, so nothing is deleted.
            Ok(f) if f.total_item_count != Some(0) => {
                return Err(Error::invalid("The folder is not empty"));
            }
            Ok(_) => {}
            Err(e) if e.problem().is_some_and(|p| p.is_gone()) => return Ok(OpOutcome::default()),
            Err(e) => return Err(e.into()),
        }
        // Not `permanentDelete`: should something arrive in this moment, it can still be recovered.
        match api
            .call(&Call::new(Method::DELETE, path, Lane::Background).repeatable())
            .await
        {
            Err(e) if !e.problem().is_some_and(|p| p.is_gone()) => return Err(e.into()),
            _ => {}
        }
        self.list
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        Ok(OpOutcome::default())
    }
}

/// Something that leads to the same state when it is done twice.
async fn change(api: &Client, method: Method, path: Path, body: serde_json::Value) -> Result<()> {
    let call = Call {
        body: Body::json(&body)?,
        ..Call::new(method, path, Lane::Background)
    };
    api.call(&call.repeatable()).await?;
    Ok(())
}

fn last(m: &RemoteMailbox) -> Option<&str> {
    m.path.last().map(String::as_str)
}

fn name_of(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 255 || name.chars().any(char::is_control) {
        return Err(Error::invalid("This is not a name for a folder"));
    }
    Ok(name)
}

/// The same listing without the class.
fn without_class(path: &Path) -> Path {
    let kept = path
        .as_str()
        .split_once("&$expand=")
        .map_or(path.as_str(), |(kept, _)| kept);
    Path::link(kept)
}
