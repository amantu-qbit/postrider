//! A Graph server in memory, for tests of this crate and of the engine.
//!
//! It serves mailboxes the way the documentation of Microsoft Graph describes it: immutable ids,
//! delta queries with pages and links that expire, batches, the limit of four requests at a time,
//! MIME in and out, upload sessions, automatic replies. What the documents forbid fails here, and is
//! noted as a [violation](GraphServer::violations), where the real service might answer something
//! subtly wrong instead.
//!
//! Where the documents leave the service a choice, [`Quirks`] makes it, so that a test can show that
//! the client copes with either. [`GraphServer::fail`] and [`GraphServer::chaos`] break things.
//!
//! What other clients of the same user do goes through [`Mailbox`], past all faults.

mod delta;
mod http;
mod mime;
mod query;
mod render;
mod reply;
mod routes;
mod search;
mod state;
mod submit;

use bytes::Bytes;
use http::{Control, Shared, serve};
use pr_types::Timestamp;
use state::{FolderId, NewMessage, UserId, World};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// What a folder says about a message that left it and came back, when a client asks for immutable
/// ids. "You might miss some change notifications", `concepts/outlook-immutable-id.md` warns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Returns {
    /// That it is here.
    #[default]
    Shown,
    /// That it is gone, and then that it is here.
    Both,
    /// Nothing.
    Silent,
    /// Only that it is gone.
    OnlyRemoval,
}

/// What `$search` makes of `received>=12/23/2026`. The document about it shows single days only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchDates {
    #[default]
    Understood,
    /// It is an error.
    Refused,
    /// It is a word like any other.
    Nothing,
}

/// Choices that the documentation leaves to the service, and things it does not have to be able to
/// do.
#[derive(Debug, Clone)]
pub struct Quirks {
    /// The largest page of a delta query, whatever was asked for.
    pub delta_page: usize,
    /// The largest page of a list.
    pub list_page: usize,
    /// Lists of the messages in a folder are empty, while the folder still says how many it has.
    pub empty_lists: bool,
    /// Every other page of a delta query has no messages.
    pub empty_pages: bool,
    /// Pages of delta queries name a message twice.
    pub duplicates: bool,
    /// Pages of delta queries are in no particular order.
    pub shuffled: bool,
    /// Changed messages come with the changed property only.
    pub partial_updates: bool,
    /// What the first round of a delta query has shown in its new state is reported again.
    pub replays: bool,
    /// What a folder says about a message that left it and came back.
    pub returns: Returns,
    /// `$select` inside of `$expand` is ignored, so attachments come with their content.
    pub whole_files: bool,
    /// The Content-ID of an attachment cannot be selected.
    pub no_content_id: bool,
    /// Attachments cannot be expanded.
    pub no_attachments_in_lists: bool,
    /// Extended properties cannot be expanded.
    pub no_extended_properties: bool,
    /// The class of a folder cannot be asked for in a list of folders.
    pub no_folder_class: bool,
    /// `If-Match` is ignored.
    pub no_if_match: bool,
    /// The last verb cannot be written.
    pub no_verb: bool,
    /// `permanentDelete` does not exist.
    pub no_permanent_delete: bool,
    /// No permission for the list of categories.
    pub no_categories: bool,
    /// No permission for the other addresses of the user.
    pub no_proxy_addresses: bool,
    /// `DELETE` moves a message to the deleted ones first, as many have seen and no document says.
    pub delete_moves: bool,
    /// A Bcc line in MIME is ignored, as some report.
    pub mime_without_bcc: bool,
    /// A name in To or Cc that looks like an address is taken for the address.
    pub names_as_addresses: bool,
    /// Recipients in the user's own organisation are shown with their main address.
    pub main_addresses: bool,
    /// The Message-ID of a new message is ignored, and the service makes one of its own.
    pub own_message_ids: bool,
    /// Whatever is created is a draft.
    pub always_drafts: bool,
    /// What dates in `$search` mean.
    pub search_dates: SearchDates,
}

impl Default for Quirks {
    fn default() -> Self {
        Self {
            delta_page: 1000,
            list_page: 1000,
            empty_lists: false,
            empty_pages: false,
            duplicates: false,
            shuffled: false,
            partial_updates: false,
            replays: false,
            returns: Returns::Shown,
            whole_files: false,
            no_content_id: false,
            no_attachments_in_lists: false,
            no_extended_properties: false,
            no_folder_class: false,
            no_if_match: false,
            no_verb: false,
            no_permanent_delete: false,
            no_categories: false,
            no_proxy_addresses: false,
            delete_moves: true,
            mime_without_bcc: false,
            names_as_addresses: false,
            main_addresses: false,
            own_message_ids: false,
            always_drafts: false,
            search_dates: SearchDates::Understood,
        }
    }
}

/// What happens to a request.
#[derive(Debug, Clone)]
pub enum Trouble {
    /// It is not carried out and gets this answer.
    Refuse {
        status: u16,
        code: String,
        retry_after: Option<u64>,
    },
    /// It is carried out and gets this answer all the same, as with a gateway that lost patience.
    RefuseAfter {
        status: u16,
        code: String,
        retry_after: Option<u64>,
    },
    /// The connection breaks before it is carried out.
    BreakBefore,
    /// It is carried out, and the connection breaks before the answer.
    BreakAfter,
    /// It waits for the test.
    Hold(Arc<Notify>),
}

impl Trouble {
    /// These concern a whole connection, so a request inside of a batch cannot have them.
    fn breaks(&self) -> bool {
        matches!(self, Self::BreakBefore | Self::BreakAfter | Self::Hold(_))
    }
}

/// Trouble for the next requests of a kind.
#[derive(Debug, Clone)]
pub struct Fault {
    trouble: Trouble,
    method: String,
    path: String,
    skip: usize,
    times: usize,
}

impl Fault {
    /// For requests with this method whose address contains `path`, inside of batches as well. Ids and
    /// other values can be given as they are or percent-encoded. An empty `path` fits everything;
    /// uploads have the path `/upload`.
    pub fn new(method: &str, path: &str, trouble: Trouble) -> Self {
        Self {
            trouble,
            method: method.to_owned(),
            path: path.to_owned(),
            skip: 0,
            times: 1,
        }
    }
    /// So many requests have it, one after the other.
    pub fn times(self, times: usize) -> Self {
        Self {
            times: times.max(1),
            ..self
        }
    }
    /// So many that fit are left alone first.
    pub fn after(self, skip: usize) -> Self {
        Self { skip, ..self }
    }
    /// A refusal with this status.
    pub fn status(method: &str, path: &str, status: u16, code: &str) -> Self {
        Self::new(
            method,
            path,
            Trouble::Refuse {
                status,
                code: code.to_owned(),
                retry_after: None,
            },
        )
    }
    /// "Too many requests", with the time to wait in seconds.
    pub fn throttled(method: &str, path: &str, seconds: u64) -> Self {
        let code = "TooManyRequests".to_owned();
        Self::new(
            method,
            path,
            Trouble::Refuse {
                status: 429,
                code,
                retry_after: Some(seconds),
            },
        )
    }
    /// `address` is the path with the query, as it was sent.
    fn fits(&self, method: &str, address: &str) -> bool {
        let readable = || query::decode_segment(address).unwrap_or_default();
        method == self.method && (address.contains(&self.path) || readable().contains(&self.path))
    }
}

/// Trouble by chance, the same for the same seed.
#[derive(Debug, Clone)]
struct Chaos {
    state: u64,
    per_mille: u64,
}

impl Chaos {
    fn random(&mut self) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        self.state
    }

    fn next(&mut self, in_batch: bool) -> Option<Trouble> {
        if self.random() % 1000 >= self.per_mille {
            return None;
        }
        let refuse = |status, code: &str| Trouble::Refuse {
            status,
            code: code.into(),
            retry_after: None,
        };
        let throttled = Trouble::Refuse {
            status: 429,
            code: "TooManyRequests".into(),
            retry_after: Some(0),
        };
        Some(match self.random() % if in_batch { 4 } else { 6 } {
            0 => throttled,
            1 => refuse(503, "serviceNotAvailable"),
            2 => refuse(500, "ErrorInternalServerError"),
            3 => Trouble::RefuseAfter {
                status: 504,
                code: "UnknownError".into(),
                retry_after: None,
            },
            4 => Trouble::BreakBefore,
            _ => Trouble::BreakAfter,
        })
    }
}

/// What the service cannot read any more of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Damage {
    /// Its original headers, its attachments and MAPI properties.
    Headers,
    /// Everything but what the feed of changes says about it.
    Everything,
}

/// A message that was handed over to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    /// The user whose mailbox it was sent from.
    pub from: String,
    /// Everybody who gets it, in To, Cc and Bcc.
    pub to: Vec<String>,
    /// What they get.
    pub raw: Bytes,
}

/// A running server. Stops when dropped.
pub struct GraphServer {
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for GraphServer {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

impl GraphServer {
    /// Starts a server without users on a free port of this machine.
    ///
    /// # Panics
    /// If the machine has no free port.
    pub async fn start() -> Self {
        let bind = || TcpListener::bind(("127.0.0.1", 0));
        let (api, uploads) = (
            bind().await.expect("a free port"),
            bind().await.expect("a free port"),
        );
        let address = |l: &TcpListener| l.local_addr().expect("an address");
        let shared = Arc::new(Shared {
            world: Mutex::new(World::new()),
            control: Mutex::new(Control::default()),
            base: format!("http://{}/v1.0", address(&api)),
            upload_base: format!("http://{}", address(&uploads)),
        });
        let tasks = vec![
            tokio::spawn(serve(shared.clone(), api, false)),
            tokio::spawn(serve(shared.clone(), uploads, true)),
        ];
        Self { shared, tasks }
    }

    /// The address for [`GraphProvider::with_base`](crate::GraphProvider::with_base).
    pub fn url(&self) -> String {
        self.shared.base.clone()
    }

    /// The mailbox of a user, with the usual folders and a valid token if it is a new one.
    pub fn user(&self, address: &str) -> Mailbox {
        let user = {
            let mut world = self.shared.world();
            match world.user_by_address(address) {
                Some(user) => user,
                None => world.add_user(address),
            }
        };
        let mailbox = Mailbox {
            shared: self.shared.clone(),
            user,
        };
        mailbox.token();
        mailbox
    }

    /// Changes how the service behaves where the documentation leaves it a choice.
    pub fn quirks(&self, change: impl FnOnce(&mut Quirks)) {
        change(&mut self.shared.world().quirks);
    }

    /// Trouble for requests to come. The oldest fault that fits is used first.
    pub fn fail(&self, fault: Fault) {
        self.shared.control().faults.push(fault);
    }

    /// Takes back all faults that are still to come.
    pub fn calm(&self) {
        self.shared.control().faults.clear();
    }

    /// From now on this many requests of a thousand go wrong in one way or another. Zero ends it.
    pub fn chaos(&self, seed: u64, per_mille: u32) {
        let chaos = Chaos {
            state: seed | 1,
            per_mille: u64::from(per_mille),
        };
        self.shared.control().chaos = (per_mille > 0).then_some(chaos);
    }

    /// Time that every request takes.
    pub fn latency(&self, latency: Duration) {
        self.shared.control().latency = latency;
    }

    /// Let time pass on the server.
    pub fn advance(&self, seconds: i64) {
        self.shared.world().offset += seconds;
    }

    /// The requests since the last call, such as `GET /me/messages?$top=1`. Those inside of a batch
    /// follow it and are indented.
    pub fn requests(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.control().requests)
    }

    /// Everything that was sent.
    pub fn sent(&self) -> Vec<Sent> {
        self.shared.world().sent.clone()
    }

    /// The messages whose senders were told that they were read, because nobody prevented it.
    pub fn receipts(&self) -> Vec<String> {
        self.shared.world().receipts.clone()
    }

    /// What no client may do. Stays empty in a good test.
    pub fn violations(&self) -> Vec<String> {
        self.shared.control().violations.clone()
    }
}

/// One user's mailbox, as other clients see and change it.
#[derive(Clone)]
pub struct Mailbox {
    shared: Arc<Shared>,
    user: UserId,
}

/// A message on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The immutable id.
    pub id: String,
    /// The id of its folder.
    pub folder: String,
    /// `receivedDateTime`, in whole seconds as the service has it.
    pub received_at: Timestamp,
    /// `isRead`
    pub read: bool,
    /// Whether `flag` says `flagged`.
    pub flagged: bool,
    /// `isDraft`
    pub draft: bool,
    /// 102 and 103 for answered, 104 for forwarded.
    pub last_verb: Option<u32>,
    /// The names of its categories.
    pub categories: Vec<String>,
    /// The `changeKey`.
    pub version: String,
    /// Hidden recipients of something written here.
    pub bcc: Vec<String>,
    /// With a Bcc line, if it was written here.
    pub raw: Bytes,
}

impl Mailbox {
    fn world<T>(&self, f: impl FnOnce(&mut World, UserId) -> T) -> T {
        f(&mut self.shared.world(), self.user)
    }

    /// The main address of the user.
    pub fn address(&self) -> String {
        self.world(|w, u| w.users[u].address.clone())
    }

    /// The token that is valid now.
    pub fn token(&self) -> String {
        self.world(|w, u| match w.tokens.iter().find(|(_, user)| **user == u) {
            Some((token, _)) => token.clone(),
            None => {
                let token = format!("token-{}-{}", w.next(), w.users[u].address);
                w.tokens.insert(token.clone(), u);
                token
            }
        })
    }

    /// The token expires. Returns the next one.
    pub fn renew_token(&self) -> String {
        self.world(|w, u| w.tokens.retain(|_, user| *user != u));
        self.token()
    }

    /// Another address of the user.
    pub fn add_alias(&self, address: &str) {
        self.world(|w, u| w.users[u].aliases.push(address.to_owned()));
    }

    fn find(w: &World, user: UserId, folder: &str) -> FolderId {
        let u = &w.users[user];
        u.folder(folder).unwrap_or_else(|| {
            let mut at = 0;
            for name in folder.split('/') {
                let next = u.children(at).find(|f| u.folders[*f].name == name);
                at = next.unwrap_or_else(|| panic!("there is no folder {folder}"));
            }
            at
        })
    }

    /// The id of a folder, by its well-known name, its path such as `Projects/2026`, or its id.
    pub fn folder(&self, folder: &str) -> String {
        self.world(|w, u| {
            let f = Self::find(w, u, folder);
            w.users[u].folders[f].id.clone()
        })
    }

    /// Creates a folder below another one. Returns its id.
    pub fn add_folder(&self, parent: &str, name: &str) -> String {
        self.world(|w, u| {
            let parent = Self::find(w, u, parent);
            let f = w.add_folder(u, Some(parent), name);
            w.users[u].folders[f].id.clone()
        })
    }

    /// Turns a folder into one that is hidden, or a search folder, or one for other things than mail
    /// such as `IPF.Contact`.
    pub fn disguise_folder(&self, folder: &str, hidden: bool, search: bool, class: &'static str) {
        self.world(|w, u| {
            let f = Self::find(w, u, folder);
            let f = &mut w.users[u].folders[f];
            (f.hidden, f.search, f.class) = (hidden, search, class);
        });
    }

    /// Puts so many things into a folder that count but are no messages, such as appointments.
    pub fn add_other_things(&self, folder: &str, n: usize) {
        self.world(|w, u| {
            let f = Self::find(w, u, folder);
            w.users[u].folders[f].others += n;
        });
    }

    /// Another client gives a folder a new name.
    pub fn rename_folder(&self, folder: &str, name: &str) {
        self.world(|w, u| {
            let f = Self::find(w, u, folder);
            w.users[u].folders[f].name = name.to_owned();
        });
    }

    /// Another client deletes a folder with everything in it.
    pub fn delete_folder(&self, folder: &str) {
        self.world(|w, u| {
            let f = Self::find(w, u, folder);
            w.delete_folder(u, f);
        });
    }

    /// The names of the folders below another one.
    pub fn folders(&self, parent: &str) -> Vec<String> {
        self.world(|w, u| {
            let parent = Self::find(w, u, parent);
            let u = &w.users[u];
            u.children(parent)
                .map(|f| u.folders[f].name.clone())
                .collect()
        })
    }

    /// New mail in the inbox. Returns its id.
    pub fn deliver(&self, raw: impl Into<Bytes>) -> String {
        self.world(|w, u| {
            let inbox = Self::find(w, u, "inbox");
            let new = NewMessage::received(raw.into(), w.now());
            w.add_message(u, inbox, new)
        })
    }

    /// Received mail in any folder with any date.
    pub fn store(&self, folder: &str, raw: impl Into<Bytes>, received_at: Timestamp) -> String {
        self.world(|w, u| {
            let f = Self::find(w, u, folder);
            w.add_message(u, f, NewMessage::received(raw.into(), received_at))
        })
    }

    /// A draft written on another device.
    pub fn store_draft(&self, raw: impl Into<Bytes>) -> String {
        self.world(|w, u| {
            let drafts = Self::find(w, u, "drafts");
            let raw = raw.into();
            let bcc = pr_mime::parse_headers(&raw).bcc;
            let new = NewMessage {
                draft: true,
                own: true,
                read: true,
                bcc,
                ..NewMessage::received(raw, w.now())
            };
            w.add_message(u, drafts, new)
        })
    }

    /// Change what a draft says.
    pub fn rewrite(&self, id: &str, raw: impl Into<Bytes>) {
        self.world(|w, u| {
            let now = w.now();
            w.change(u, id, |m| (m.raw, m.received) = (raw.into(), now));
        });
    }

    /// Another client marks a message as read or unread.
    pub fn set_read(&self, id: &str, read: bool) {
        self.world(|w, u| w.change(u, id, |m| m.read = read));
    }

    /// Another client puts a flag on a message or takes it off.
    pub fn set_flagged(&self, id: &str, flagged: bool) {
        self.world(|w, u| {
            w.change(u, id, |m| {
                m.flag = if flagged { "flagged" } else { "notFlagged" }
            })
        });
    }

    /// Another client changes the categories of a message.
    pub fn set_categories(&self, id: &str, categories: &[&str]) {
        self.world(|w, u| {
            w.change(u, id, |m| {
                m.categories = categories.iter().map(|c| (*c).to_owned()).collect()
            })
        });
    }

    /// Answered or forwarded: 102, 103 or 104.
    pub fn set_last_verb(&self, id: &str, verb: Option<u32>) {
        self.world(|w, u| w.change(u, id, |m| m.verb = verb));
    }

    /// From now on the service fails whenever it has to read this part of the message, with 500, and
    /// so does every list that would contain it. `None` repairs it.
    pub fn damage(&self, id: &str, damage: Option<Damage>) {
        self.world(|w, u| {
            w.users[u]
                .messages
                .get_mut(id)
                .into_iter()
                .for_each(|m| m.damage = damage)
        });
    }

    /// Another client moves a message. Its id stays the same.
    pub fn move_to(&self, id: &str, folder: &str) {
        self.world(|w, u| {
            let f = Self::find(w, u, folder);
            w.move_message(u, id, f);
        });
    }

    /// Another client deletes a message for good.
    pub fn delete(&self, id: &str) {
        self.world(|w, u| w.delete_message(u, id));
    }

    /// A message by its id, if it still exists.
    pub fn message(&self, id: &str) -> Option<Item> {
        self.world(|w, u| w.users[u].messages.get(id).map(|m| Self::item(w, u, m)))
    }

    /// The messages in a folder, newest first.
    pub fn messages(&self, folder: &str) -> Vec<Item> {
        self.world(|w, u| {
            let f = Self::find(w, u, folder);
            let user = &w.users[u];
            let ids = user.folders[f].index.iter().rev();
            ids.filter_map(|(_, id)| user.messages.get(id))
                .map(|m| Self::item(w, u, m))
                .collect()
        })
    }

    fn item(w: &World, user: UserId, m: &state::Message) -> Item {
        Item {
            id: m.id.clone(),
            folder: w.users[user].folders[m.folder].id.clone(),
            received_at: m.received,
            read: m.read,
            flagged: m.flag == "flagged",
            draft: m.draft,
            last_verb: m.verb,
            categories: m.categories.clone(),
            version: render::version(m.version),
            bcc: m.bcc.iter().map(|a| a.email.clone()).collect(),
            raw: if m.files.is_empty() {
                m.raw.clone()
            } else {
                mime::outgoing(&m.raw, &m.files)
            },
        }
    }

    /// All links of delta queries that were given out so far expire.
    pub fn expire_links(&self) {
        self.world(|w, u| {
            let now = w.next();
            w.users[u]
                .folders
                .iter_mut()
                .for_each(|f| f.oldest_link = now);
        });
    }

    /// Whether the mailbox is full. It then accepts nothing new, and no delta queries, for which the
    /// service would have to write something down.
    pub fn set_full(&self, full: bool) {
        self.world(|w, u| w.users[u].full = full);
    }

    /// `automaticRepliesSetting`, as the service has it.
    pub fn automatic_replies(&self) -> serde_json::Value {
        self.world(|w, u| w.users[u].replies.clone())
    }

    /// As another client sets it.
    pub fn set_automatic_replies(&self, replies: serde_json::Value) {
        self.world(|w, u| {
            for (name, value) in replies.as_object().into_iter().flatten() {
                w.users[u].replies[name.as_str()] = value.clone();
            }
        });
    }

    /// Names and colours of the categories.
    pub fn categories(&self) -> Vec<(String, String)> {
        self.world(|w, u| {
            w.users[u]
                .categories
                .iter()
                .map(|c| (c.name.clone(), c.color.clone()))
                .collect()
        })
    }
}
