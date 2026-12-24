//! The mailboxes and everything that can happen in them.

use super::ids::{Guid, Id, change_key};
use super::message::Message;
use super::time::{self, Millis};
use super::xml::escape;
use super::{Quirks, Sent};
use bytes::Bytes;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

pub(super) type UserId = usize;
pub(super) type FolderId = usize;
pub(super) type ItemId = u64;

/// The folder that contains all others, and the one that users see as the top.
pub(super) const ROOT: FolderId = 0;
pub(super) const TOP: FolderId = 1;

/// Names of folders in the protocol, what users see, and the class.
const FOLDERS: [(&str, &str, &str); 18] = [
    ("inbox", "Inbox", "IPF.Note"),
    ("drafts", "Drafts", "IPF.Note"),
    ("sentitems", "Sent Items", "IPF.Note"),
    ("deleteditems", "Deleted Items", "IPF.Note"),
    ("junkemail", "Junk Email", "IPF.Note"),
    ("outbox", "Outbox", "IPF.Note"),
    ("calendar", "Calendar", "IPF.Appointment"),
    ("contacts", "Contacts", "IPF.Contact"),
    ("journal", "Journal", "IPF.Journal"),
    ("notes", "Notes", "IPF.StickyNote"),
    ("tasks", "Tasks", "IPF.Task"),
    ("conversationhistory", "Conversation History", "IPF.Note"),
    ("syncissues", "Sync Issues", "IPF.Note"),
    ("", "Quick Step Settings", "IPF.Configuration"),
    ("", "Working Set", "IPF.Note"),
    ("conflicts", "Conflicts", "IPF.Note"),
    ("localfailures", "Local Failures", "IPF.Note"),
    ("serverfailures", "Server Failures", "IPF.Note"),
];

#[derive(Default)]
pub(super) struct World {
    pub quirks: Quirks,
    pub users: Vec<User>,
    pub sent: Vec<Sent>,
    pub receipts: Vec<String>,
    /// How far the clock is ahead.
    pub offset: Millis,
    last: u64,
}

pub(super) struct User {
    pub address: String,
    pub aliases: Vec<String>,
    /// As others see it.
    pub name: String,
    /// In the domain.
    pub login: String,
    pub password: String,
    pub token: String,
    /// Wrong passwords since the last right one.
    pub wrong: u32,
    pub guid: Guid,
    pub folders: Vec<Folder>,
    pub items: HashMap<ItemId, Item>,
    pub subscriptions: Vec<Subscription>,
    pub away: Away,
    /// The colours of the categories, as Outlook writes them.
    pub category_list: Option<String>,
    pub full: bool,
    /// Sync states from before this was counted up are not accepted any more.
    pub epoch: u64,
}

pub(super) struct Folder {
    pub number: u64,
    pub parent: FolderId,
    pub name: String,
    pub class: String,
    pub named: &'static str,
    pub hidden: bool,
    pub search: bool,
    pub gone: bool,
    /// By time of arrival.
    pub index: BTreeSet<(Millis, ItemId)>,
    pub unread: usize,
    /// When something in it last changed.
    pub changed: Millis,
    /// How many items have ever left it.
    pub removed: u64,
}

#[derive(Clone)]
pub(super) struct Item {
    pub number: ItemId,
    pub folder: FolderId,
    pub raw: Bytes,
    pub message: Arc<Message>,
    pub received: Millis,
    pub created: Millis,
    pub class: String,
    pub read: bool,
    pub draft: bool,
    /// It has not come through a mail server, so it has no header lines.
    pub own: bool,
    pub flag: String,
    pub categories: Vec<String>,
    /// Properties that clients have written, by number.
    pub properties: BTreeMap<u16, String>,
    pub search_key: Guid,
    /// The sender wants to know when it is read.
    pub curious: bool,
    /// The code of the error that the server has with it.
    pub damage: Option<String>,
    /// The number of the last change of anything but the next one.
    pub version: u64,
    pub read_version: u64,
}

/// What it takes to make an item.
pub(super) struct New {
    pub raw: Bytes,
    pub received: Millis,
    pub read: bool,
    pub draft: bool,
    pub own: bool,
}

pub(super) struct Subscription {
    pub id: String,
    /// Ready to be sent.
    pub events: Vec<String>,
}

/// Automatic replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Away {
    /// `Disabled`, `Enabled` or `Scheduled`
    pub state: String,
    /// `None`, `Known` or `All`
    pub audience: String,
    /// In milliseconds since 1970.
    pub duration: Option<(i64, i64)>,
    /// What colleagues get, in HTML.
    pub inside: String,
    /// What everybody else gets.
    pub outside: String,
}

impl Default for Away {
    fn default() -> Self {
        Self {
            state: "Disabled".into(),
            audience: "All".into(),
            duration: None,
            inside: String::new(),
            outside: String::new(),
        }
    }
}

impl User {
    pub fn folder(&self, named: &str) -> Option<FolderId> {
        self.folders
            .iter()
            .position(|f| !f.gone && !named.is_empty() && f.named == named)
    }

    pub fn children(&self, parent: FolderId) -> impl Iterator<Item = FolderId> {
        let all = self.folders.iter().enumerate();
        all.filter(move |(at, f)| f.parent == parent && *at != parent && !f.gone)
            .map(|(at, _)| at)
    }

    /// Whether a folder is another one or somewhere below it.
    pub fn is_within(&self, mut folder: FolderId, other: FolderId) -> bool {
        while folder != other && folder != ROOT {
            folder = self.folders[folder].parent;
        }
        folder == other
    }

    pub fn folder_id(&self, folder: FolderId) -> String {
        Id::Folder {
            mailbox: self.guid,
            folder: self.folders[folder].number,
        }
        .write()
    }

    pub fn item_id(&self, folder: FolderId, item: ItemId) -> String {
        Id::Item {
            mailbox: self.guid,
            folder: self.folders[folder].number,
            item,
        }
        .write()
    }

    /// `<t:ItemId …/>` with the present version.
    pub fn item_ref(&self, item: &Item) -> String {
        let version = item.version.max(item.read_version);
        format!(
            "<t:ItemId Id=\"{}\" ChangeKey=\"{}\"/>",
            self.item_id(item.folder, item.number),
            change_key(version)
        )
    }

    pub fn owns(&self, address: &str) -> bool {
        [&self.address]
            .into_iter()
            .chain(&self.aliases)
            .any(|own| own.eq_ignore_ascii_case(address))
    }

    /// Counts wrong passwords. Returns whether the user is let in.
    pub fn count(&mut self, right: bool, lockout: u32) -> bool {
        if self.wrong >= lockout {
            return false;
        }
        self.wrong = if right { 0 } else { self.wrong + 1 };
        right
    }

    /// Hands over what has happened since the last time, or the id of a subscription that does not
    /// exist.
    pub fn take_events(&mut self, subscriptions: &[String]) -> Result<String, String> {
        let mut all = String::new();
        for id in subscriptions {
            let subscription = self
                .subscriptions
                .iter_mut()
                .find(|s| s.id == *id)
                .ok_or_else(|| id.clone())?;
            if !subscription.events.is_empty() {
                let events = std::mem::take(&mut subscription.events).concat();
                all += &format!(
                    "<m:Notification><t:SubscriptionId>{id}</t:SubscriptionId>{events}</m:Notification>"
                );
            }
        }
        Ok(all)
    }

    fn tell(&mut self, event: &str) {
        for subscription in &mut self.subscriptions {
            subscription.events.push(event.to_owned());
        }
    }
}

impl World {
    pub fn now(&self) -> Millis {
        time::now() + self.offset
    }

    pub fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// The number of the last change.
    pub fn last(&self) -> u64 {
        self.last
    }

    pub fn user_by_address(&self, address: &str) -> Option<UserId> {
        self.users.iter().position(|user| user.owns(address))
    }

    /// Who signs in with this name: `CORP\anna`, `anna@example.org` or `anna`.
    pub fn user_by_name(&self, domain: &str, user: &str) -> Option<UserId> {
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        self.users.iter().position(|u| match domain {
            "" => same(user, &u.login) || same(user, &u.address),
            _ => same(domain, super::DOMAIN) && same(user, &u.login),
        })
    }

    pub fn add_user(&mut self, address: &str) -> UserId {
        let login = address.split('@').next().unwrap_or(address).to_owned();
        let mut name = login.clone();
        name[..1].make_ascii_uppercase();

        self.users.push(User {
            address: address.to_owned(),
            aliases: Vec::new(),
            name,
            login,
            password: super::PASSWORD.to_owned(),
            token: format!("token-{}", self.last),
            wrong: 0,
            guid: rand::random(),
            folders: Vec::new(),
            items: HashMap::new(),
            subscriptions: Vec::new(),
            away: Away::default(),
            category_list: None,
            full: false,
            epoch: 0,
        });
        let user = self.users.len() - 1;
        self.add_folder(user, ROOT, "Root", "");
        self.users[user].folders[ROOT].named = "root";
        self.add_folder(user, ROOT, "Top of Information Store", "");
        self.users[user].folders[TOP].named = "msgfolderroot";
        for (named, name, class) in FOLDERS {
            let parent = match named {
                "conflicts" | "localfailures" | "serverfailures" => {
                    self.users[user].folder("syncissues")
                }
                _ => None,
            };
            let folder = self.add_folder(user, parent.unwrap_or(TOP), name, class);
            let folder = &mut self.users[user].folders[folder];
            (folder.named, folder.hidden) = (named, named.is_empty());
        }
        user
    }

    pub fn add_folder(
        &mut self,
        user: UserId,
        parent: FolderId,
        name: &str,
        class: &str,
    ) -> FolderId {
        let (number, now) = (self.next(), self.now());
        let u = &mut self.users[user];
        u.folders.push(Folder {
            number,
            parent,
            name: name.to_owned(),
            class: class.to_owned(),
            named: "",
            hidden: false,
            search: false,
            gone: false,
            index: BTreeSet::new(),
            unread: 0,
            changed: now,
            removed: 0,
        });
        let folder = u.folders.len() - 1;
        self.folder_event(user, "CreatedEvent", folder, None);
        folder
    }

    /// Something has happened to the folder itself, or it had another parent before.
    pub fn folder_event(
        &mut self,
        user: UserId,
        kind: &str,
        folder: FolderId,
        old: Option<FolderId>,
    ) {
        let time = time::format(self.now());
        let u = &mut self.users[user];
        let (id, parent) = (u.folder_id(folder), u.folder_id(u.folders[folder].parent));
        let old = old.map(|old| {
            format!(
                "<t:OldFolderId Id=\"{id}\"/><t:OldParentFolderId Id=\"{}\"/>",
                u.folder_id(old)
            )
        });
        u.tell(&format!(
            "<t:{kind}><t:TimeStamp>{time}</t:TimeStamp><t:FolderId Id=\"{id}\" ChangeKey=\"AQAAAA==\"/>\
             <t:ParentFolderId Id=\"{parent}\" ChangeKey=\"AQAAAA==\"/>{}</t:{kind}>",
            old.unwrap_or_default()
        ));
    }

    /// Something has happened to an item in a folder.
    fn item_event(
        &mut self,
        user: UserId,
        kind: &str,
        item: &Item,
        old: Option<(FolderId, ItemId)>,
    ) {
        let time = time::format(self.now());
        let u = &mut self.users[user];
        let old = old.map(|(folder, item)| {
            format!(
                "<t:OldItemId Id=\"{}\"/><t:OldParentFolderId Id=\"{}\"/>",
                u.item_id(folder, item),
                u.folder_id(folder)
            )
        });
        u.tell(&format!(
            "<t:{kind}><t:TimeStamp>{time}</t:TimeStamp>{}<t:ParentFolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/>{}</t:{kind}>",
            u.item_ref(item),
            u.folder_id(item.folder),
            old.unwrap_or_default()
        ));
    }

    /// The content of a folder has changed.
    fn touch(&mut self, user: UserId, folder: FolderId) {
        let now = self.now();
        let u = &mut self.users[user];
        u.folders[folder].changed = now;
        let event = format!(
            "<t:ModifiedEvent><t:TimeStamp>{}</t:TimeStamp><t:FolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/>\
             <t:ParentFolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/><t:UnreadCount>{}</t:UnreadCount></t:ModifiedEvent>",
            time::format(now),
            u.folder_id(folder),
            u.folder_id(u.folders[folder].parent),
            u.folders[folder].unread
        );
        u.tell(&event);
    }

    /// Makes an item and returns its number.
    pub fn add_item(&mut self, user: UserId, folder: FolderId, new: New) -> ItemId {
        let number = self.next();

        let message = Message::read(&new.raw);
        let item = Item {
            number,
            folder,
            received: new.received,
            created: self.now(),
            class: message.class.to_owned(),
            read: new.read,
            draft: new.draft,
            own: new.own,
            flag: "NotFlagged".into(),
            categories: Vec::new(),
            properties: BTreeMap::new(),
            search_key: rand::random(),
            curious: !message.headers.disposition_notification_to.is_empty() && !new.own,
            damage: None,
            version: number,
            read_version: number,
            message: Arc::new(message),
            raw: new.raw,
        };
        self.put(user, item.clone());
        self.item_event(user, "CreatedEvent", &item, None);
        self.touch(user, folder);
        number
    }

    /// New mail.
    pub fn deliver(&mut self, user: UserId, raw: Bytes) -> ItemId {
        let folder = self.users[user].folder("inbox").unwrap_or(TOP);
        let new = New {
            raw,
            received: self.now(),
            read: false,
            draft: false,
            own: false,
        };
        let number = self.add_item(user, folder, new);
        let item = self.users[user].items[&number].clone();
        self.item_event(user, "NewMailEvent", &item, None);
        number
    }

    fn put(&mut self, user: UserId, item: Item) {
        let u = &mut self.users[user];
        let folder = &mut u.folders[item.folder];
        folder.index.insert((item.received, item.number));
        folder.unread += usize::from(!item.read);
        u.items.insert(item.number, item);
    }

    fn take(&mut self, user: UserId, number: ItemId) -> Option<Item> {
        let u = &mut self.users[user];
        let item = u.items.remove(&number)?;
        let folder = &mut u.folders[item.folder];
        folder.index.remove(&(item.received, number));
        folder.unread -= usize::from(!item.read);
        folder.removed += 1;
        Some(item)
    }

    /// Changes anything about an item but whether it is read.
    pub fn change(&mut self, user: UserId, number: ItemId, change: impl FnOnce(&mut Item)) {
        let version = self.next();
        let u = &mut self.users[user];
        let Some(item) = u.items.get_mut(&number) else {
            return;
        };
        let received = item.received;
        change(item);
        item.version = version;
        let item = item.clone();
        let index = &mut u.folders[item.folder].index;
        index.remove(&(received, number));
        index.insert((item.received, number));
        self.item_event(user, "ModifiedEvent", &item, None);
        self.touch(user, item.folder);
    }

    /// Somebody has read an item, or wants it to look as if nobody had. `quietly` keeps its sender
    /// from hearing about it.
    pub fn set_read(&mut self, user: UserId, number: ItemId, read: bool, quietly: bool) {
        let version = self.next();
        let as_content = self.quirks.reading_is_a_change;
        let u = &mut self.users[user];
        let Some(item) = u.items.get_mut(&number).filter(|item| item.read != read) else {
            return;
        };
        item.read = read;
        if as_content {
            item.version = version;
        }
        item.read_version = version;
        let folder = &mut u.folders[item.folder];
        folder.unread = if read {
            folder.unread - 1
        } else {
            folder.unread + 1
        };
        if read && item.curious {
            item.curious = false;
            if !quietly {
                self.receipts.push(item.message.headers.subject.clone());
            }
        }
        let item = item.clone();
        self.item_event(user, "ModifiedEvent", &item, None);
        self.touch(user, item.folder);
    }

    /// Moves an item, which gets another number, unless it is there already.
    pub fn move_item(&mut self, user: UserId, number: ItemId, to: FolderId) -> Option<ItemId> {
        let from = self.users[user].items.get(&number)?.folder;
        if from == to {
            return Some(number);
        }
        let mut item = self.take(user, number)?;
        self.renumber(&mut item, to);
        let new = item.number;
        self.put(user, item.clone());
        self.item_event(user, "MovedEvent", &item, Some((from, number)));
        self.touch(user, from);
        self.touch(user, to);
        Some(new)
    }

    pub fn copy_item(&mut self, user: UserId, number: ItemId, to: FolderId) -> Option<ItemId> {
        let mut item = self.users[user].items.get(&number)?.clone();
        let from = item.folder;
        self.renumber(&mut item, to);
        let new = item.number;
        self.put(user, item.clone());
        self.item_event(user, "CopiedEvent", &item, Some((from, number)));
        self.touch(user, to);
        Some(new)
    }

    fn renumber(&mut self, item: &mut Item, to: FolderId) {
        item.number = self.next();
        item.folder = to;
        (item.version, item.read_version) = (item.number, item.number);
    }

    /// Deletes an item for good.
    pub fn delete_item(&mut self, user: UserId, number: ItemId, quietly: bool) -> bool {
        self.next();
        let Some(item) = self.take(user, number) else {
            return false;
        };
        if item.curious && !item.read && !quietly {
            self.receipts
                .push(format!("not read: {}", item.message.headers.subject));
        }
        self.item_event(user, "DeletedEvent", &item, None);
        self.touch(user, item.folder);
        true
    }

    pub fn delete_folder(&mut self, user: UserId, folder: FolderId) {
        self.next();
        let children: Vec<FolderId> = self.users[user].children(folder).collect();
        for child in children {
            self.delete_folder(user, child);
        }
        let u = &mut self.users[user];
        u.folders[folder].gone = true;
        let items: Vec<ItemId> = u.folders[folder]
            .index
            .iter()
            .map(|(_, number)| *number)
            .collect();
        for item in items {
            u.items.remove(&item);
        }
        u.folders[folder].index.clear();
        self.folder_event(user, "DeletedEvent", folder, None);
    }

    pub fn move_folder(&mut self, user: UserId, folder: FolderId, to: FolderId) {
        self.next();
        let old = std::mem::replace(&mut self.users[user].folders[folder].parent, to);
        self.folder_event(user, "MovedEvent", folder, Some(old));
    }

    pub fn rename_folder(&mut self, user: UserId, folder: FolderId, name: &str) {
        self.next();
        self.users[user].folders[folder].name = name.to_owned();
        self.folder_event(user, "ModifiedEvent", folder, None);
    }

    /// Whether another folder in the same place has this name.
    pub fn is_taken(
        &self,
        user: UserId,
        parent: FolderId,
        name: &str,
        except: Option<FolderId>,
    ) -> bool {
        let u = &self.users[user];
        u.children(parent)
            .any(|f| Some(f) != except && u.folders[f].name.to_lowercase() == name.to_lowercase())
    }
}

/// `<t:Name>…</t:Name><t:EmailAddress>…</t:EmailAddress>` and so on, for a user or anybody else.
pub(super) fn mailbox(name: Option<&str>, address: &str) -> String {
    format!(
        "<t:Mailbox><t:Name>{}</t:Name><t:EmailAddress>{}</t:EmailAddress><t:RoutingType>SMTP</t:RoutingType>\
         <t:MailboxType>Mailbox</t:MailboxType></t:Mailbox>",
        escape(name.unwrap_or(address)),
        escape(address)
    )
}
