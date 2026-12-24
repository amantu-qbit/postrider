//! An Exchange server in memory, for tests of this crate and of the engine.
//!
//! It speaks the part of Exchange Web Services that a mail client needs, as the documentation
//! describes it, over plain HTTP on this machine. It is stricter than most servers one can meet:
//! elements have to be in the order of the schema, only one operation reads the body of a message,
//! an item in another folder is another item, and with NTLM the user is signed in on a connection
//! and not for good. Whatever Exchange would refuse is refused, and is noted as a
//! [violation](EwsServer::violations) as well if no client should send it in the first place.
//!
//! Where the documents leave the server a choice, or where servers differ, [`Quirks`] makes it, so
//! that a test can show that the client copes with either. [`EwsServer::fail`] and
//! [`EwsServer::chaos`] break things.
//!
//! What other clients of the same user do goes through [`Mailbox`], past all faults.

mod filter;
mod folders;
mod http;
mod ids;
mod items;
mod message;
mod ntlm;
mod render;
mod reply;
mod schema;
mod settings;
mod soap;
mod state;
mod submit;
mod sync;
mod time;
mod xml;

pub use ntlm::Protection;
pub use state::Away;

use bytes::Bytes;
use http::{Shared, serve};
use ids::Id;
use pr_types::Timestamp;
use state::{FolderId, ItemId, New, TOP, UserId};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// The domain of all users, for `CORP\name`.
pub const DOMAIN: &str = "CORP";
/// What every new user has.
pub const PASSWORD: &str = "correct horse 7";

/// Ways to sign in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// Kerberos, or NTLM in another wrapping. It is offered but does not work.
    Negotiate,
    Ntlm,
    Basic,
    /// With [`Mailbox::token`].
    Bearer,
}

/// The order in which `SyncFolderItems` gives out changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncOrder {
    /// As since Exchange 2010.
    #[default]
    NewestFirst,
    OldestFirst,
    Shuffled,
}

/// Choices that the documentation leaves to the server, and what an administrator or something on the
/// way can do.
#[derive(Debug, Clone)]
pub struct Quirks {
    /// The version in the header of every answer. Before 15.0.847, `Exchange2013_SP1` is not known.
    pub version: [u32; 4],
    pub offers: Vec<Offer>,
    pub protection: Protection,
    /// After so many wrong passwords in a row the right one does not help any more either.
    pub lockout: u32,
    /// Every request has to sign in, not only the first on a connection.
    pub forgets_sign_in: bool,
    /// The server closes a connection after so many requests.
    pub requests_per_connection: Option<usize>,
    pub no_gzip: bool,
    /// Every answer says how long it is.
    pub no_chunks: bool,
    /// Requests of one user at the same time.
    pub max_requests: usize,
    /// Streams of one user at the same time.
    pub max_streams: usize,
    /// The longest request in bytes. Longer ones get an answer that is not from Exchange.
    pub max_request_size: usize,
    pub max_message_size: usize,
    /// Only the server that a subscription was made on knows it, and a cookie leads there.
    pub several_servers: bool,

    /// Items in an answer to `FindItem`.
    pub list_page: usize,
    /// Folders in an answer to `FindFolder`.
    pub folder_page: usize,
    pub sync_order: SyncOrder,
    /// Changes in an answer to `SyncFolderItems`, however many were asked for.
    pub sync_page: usize,
    /// Every other answer to `SyncFolderItems` has no changes, though there are some.
    pub empty_sync_pages: bool,
    /// The last change of a page comes again on the next.
    pub repeating_sync_pages: bool,
    /// Reading a message is a change like any other.
    pub reading_is_a_change: bool,
    /// A change needs the version that it is made to, even if it is meant to win.
    pub needs_change_key: bool,

    /// Folders do not tell when their content last changed.
    pub no_folder_times: bool,
    /// Folders do not tell what they are for.
    pub no_folder_names: bool,
    /// Folders can only be moved to the deleted items.
    pub no_folder_removal: bool,
    pub no_preview: bool,
    /// The header lines of a message are not kept.
    pub no_header_lines: bool,
    /// Messages have no PidTagSearchKey. Exchange always has it, others may not.
    pub no_search_key: bool,
    /// Pictures in a text do not say that they are.
    pub nothing_is_inline: bool,
    /// The MIME form of a message names its hidden recipients. That of Exchange does not, not even
    /// for drafts.
    pub bcc_in_mime: bool,
    /// The mailbox has no index, so there are no query strings.
    pub no_index: bool,
    /// Where the server is, in hours ahead of UTC. The index counts days as people there do.
    pub hours_ahead: i64,

    /// Time between signs of life on a stream.
    pub heartbeat: Duration,
    /// Streams end after this time if the client has not asked for less.
    pub stream_length: Option<Duration>,
    /// Something on the way collects the whole stream before it passes it on.
    pub streams_held_back: bool,
}

impl Default for Quirks {
    fn default() -> Self {
        Self {
            version: [15, 2, 1544, 4],
            offers: vec![Offer::Negotiate, Offer::Ntlm],
            protection: Protection::Off,
            lockout: 5,
            forgets_sign_in: false,
            requests_per_connection: None,
            no_gzip: false,
            no_chunks: false,
            max_requests: 27,
            max_streams: 3,
            max_request_size: 64 << 20,
            max_message_size: 35 << 20,
            several_servers: true,
            list_page: 1000,
            folder_page: 1000,
            sync_order: SyncOrder::NewestFirst,
            sync_page: 512,
            empty_sync_pages: false,
            repeating_sync_pages: false,
            reading_is_a_change: false,
            needs_change_key: false,
            no_folder_times: false,
            no_folder_names: false,
            no_folder_removal: false,
            no_preview: false,
            no_header_lines: false,
            no_search_key: false,
            nothing_is_inline: false,
            bcc_in_mime: false,
            no_index: false,
            hours_ahead: 0,
            heartbeat: Duration::from_secs(30),
            stream_length: None,
            streams_held_back: false,
        }
    }
}

/// What happens to a request.
#[derive(Debug, Clone)]
pub enum Trouble {
    /// It is not carried out and gets this answer: a fault with this code, or if there is none, a
    /// page as from a proxy. `back_off` is in milliseconds.
    Refuse {
        status: u16,
        code: String,
        back_off: Option<u64>,
    },
    /// It is carried out and gets this answer all the same, as with a proxy that lost patience.
    RefuseAfter {
        status: u16,
        code: String,
        back_off: Option<u64>,
    },
    /// It is carried out for the first `from` items, and refused with this code for the others.
    RefuseItems { code: String, from: usize },
    /// The connection breaks before it is carried out.
    BreakBefore,
    /// It is carried out, and the connection breaks before the answer.
    BreakAfter,
    /// It is carried out, and the connection breaks after so many bytes of the answer.
    BreakWithin(usize),
    /// It waits for the test.
    Hold(Arc<Notify>),
}

/// Trouble for the next requests of a kind.
#[derive(Debug, Clone)]
pub struct Fault {
    trouble: Trouble,
    operation: String,
    skip: usize,
    times: usize,
}

impl Fault {
    /// For requests with this operation, such as `GetItem`. An empty name fits all of them.
    pub fn new(operation: &str, trouble: Trouble) -> Self {
        Self {
            trouble,
            operation: operation.to_owned(),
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
    /// A refusal by Exchange with this code.
    pub fn code(operation: &str, code: &str) -> Self {
        Self::new(
            operation,
            Trouble::Refuse {
                status: 500,
                code: code.to_owned(),
                back_off: None,
            },
        )
    }
    /// An answer with this status that is not from Exchange.
    pub fn status(operation: &str, status: u16) -> Self {
        Self::new(
            operation,
            Trouble::Refuse {
                status,
                code: String::new(),
                back_off: None,
            },
        )
    }
    /// The server is busy and wants to be left alone for so many milliseconds.
    pub fn throttled(operation: &str, back_off: u64) -> Self {
        let code = "ErrorServerBusy".to_owned();
        Self::new(
            operation,
            Trouble::Refuse {
                status: 500,
                code,
                back_off: Some(back_off),
            },
        )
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

    fn next(&mut self) -> Option<Trouble> {
        if self.random() % 1000 >= self.per_mille {
            return None;
        }
        let refuse = |status, code: &str| Trouble::Refuse {
            status,
            code: code.into(),
            back_off: None,
        };
        let busy = "ErrorServerBusy".to_owned();
        Some(match self.random() % 9 {
            0 => Trouble::Refuse {
                status: 500,
                code: busy,
                back_off: Some(1),
            },
            1 => refuse(503, ""),
            2 => refuse(500, "ErrorInternalServerTransientError"),
            3 => refuse(500, "ErrorMailboxStoreUnavailable"),
            4 => Trouble::RefuseAfter {
                status: 504,
                code: String::new(),
                back_off: None,
            },
            5 => Trouble::RefuseItems {
                code: busy,
                from: (self.random() % 3) as usize,
            },
            6 => Trouble::BreakBefore,
            7 => Trouble::BreakAfter,
            _ => Trouble::BreakWithin((self.random() % 3000) as usize),
        })
    }
}

/// A message that was handed over to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub from: String,
    /// Everybody who gets it, in To, Cc and Bcc.
    pub to: Vec<String>,
    /// What they get.
    pub raw: Bytes,
}

/// A running server. Stops when dropped.
pub struct EwsServer {
    shared: Arc<Shared>,
    address: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for EwsServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl EwsServer {
    /// Starts a server without users on a free port of this machine.
    ///
    /// # Panics
    /// If the machine has no free port.
    pub async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("a free port");
        let address = listener.local_addr().expect("an address");
        let shared = Arc::new(Shared::default());
        let task = tokio::spawn(serve(shared.clone(), listener));
        Self {
            shared,
            address,
            task,
        }
    }

    /// The address for [`EwsProvider::new`](crate::EwsProvider::new).
    pub fn url(&self) -> String {
        format!("http://{}/EWS/Exchange.asmx", self.address)
    }

    /// The mailbox of a user, with the usual folders if it is a new one.
    pub fn user(&self, address: &str) -> Mailbox {
        let user = self
            .shared
            .change(|world| match world.user_by_address(address) {
                Some(user) => user,
                None => world.add_user(address),
            });
        Mailbox {
            shared: self.shared.clone(),
            user,
        }
    }

    pub fn quirks(&self, change: impl FnOnce(&mut Quirks)) {
        self.shared.change(|world| change(&mut world.quirks));
    }

    /// Trouble for requests to come. The oldest fault that fits is used first.
    pub fn fail(&self, fault: Fault) {
        self.shared.control().faults.push(fault);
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

    /// Lets time pass on the server.
    pub fn advance(&self, seconds: i64) {
        self.shared.change(|world| world.offset += seconds * 1000);
    }

    /// Breaks all streams of notifications.
    pub fn cut_streams(&self) {
        self.shared.control().generation += 1;
        self.shared.wake();
    }

    /// While this is on, connections with notifications are dead without anybody noticing: what
    /// happens is written to them and never arrives.
    pub fn swallow_events(&self, on: bool) {
        self.shared.control().deaf_streams = on;
    }

    /// The operations asked for since the last call, such as `GetItem`.
    pub fn requests(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.control().requests)
    }

    /// How many connections there have been since the last call.
    pub fn connections(&self) -> usize {
        std::mem::take(&mut self.shared.control().connections)
    }

    /// Waits until everything is done that clients have sent and did not wait for. They must have
    /// closed all of their connections.
    ///
    /// # Panics
    /// If they have not, after ten seconds.
    pub async fn settled(&self) {
        // Connections are accepted in their order: once this one is, so are all that were made
        // before it.
        let own = TcpStream::connect(self.address).await;
        let own = own.and_then(|own| Ok((own.local_addr()?, own)));
        let (address, _own) = own.expect("the server is there");
        let alone = async {
            loop {
                let is_alone = {
                    let open = &self.shared.control().open;
                    open.len() == 1 && open.contains(&address)
                };
                if is_alone {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let done = tokio::time::timeout(Duration::from_secs(10), alone).await;
        done.expect("the clients have closed their connections");
    }

    /// How many requests since the last call had something with them to sign in.
    pub fn sign_ins(&self) -> usize {
        std::mem::take(&mut self.shared.control().sign_ins)
    }

    /// From now on requests are kept. Returns those that were kept so far, as they came.
    pub fn record(&self) -> Vec<String> {
        self.shared
            .control()
            .recorded
            .replace(Vec::new())
            .unwrap_or_default()
    }

    /// Everything that was sent since the last call.
    pub fn sent(&self) -> Vec<Sent> {
        std::mem::take(&mut self.shared.world().sent)
    }

    /// The subjects of messages whose senders have been told that they were read, or deleted
    /// without being read.
    pub fn receipts(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.world().receipts)
    }

    /// Requests that no client should send, in words. Tests want this to be empty at the end.
    pub fn violations(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.control().violations)
    }
}

/// The mailbox of a user, as other clients see and change it. Folders are named as in the protocol,
/// such as `inbox`, by the path of their names, such as `Projects/2026`, or by their id. What does
/// not exist is a mistake in the test and panics.
#[derive(Clone)]
pub struct Mailbox {
    shared: Arc<Shared>,
    user: UserId,
}

/// A message as it is on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    /// Id of the folder.
    pub folder: String,
    pub received_at: Timestamp,
    pub read: bool,
    pub flagged: bool,
    pub draft: bool,
    /// 102 and 103 for an answer to one or all, 104 if it was forwarded.
    pub last_verb: Option<u32>,
    pub categories: Vec<String>,
    /// Another one after every change.
    pub version: String,
    pub raw: Bytes,
}

impl Mailbox {
    pub fn address(&self) -> String {
        self.shared.world().users[self.user].address.clone()
    }

    /// The name with the domain, as people type it in an office.
    pub fn login(&self) -> String {
        format!("{DOMAIN}\\{}", self.shared.world().users[self.user].login)
    }

    /// A valid access token.
    pub fn token(&self) -> String {
        self.shared.world().users[self.user].token.clone()
    }

    /// Makes the old access token invalid and returns a new one.
    pub fn renew_token(&self) -> String {
        self.shared.change(|world| {
            let token = format!("token-{}", world.next());
            world.users[self.user].token.clone_from(&token);
            token
        })
    }

    pub fn set_password(&self, password: &str) {
        self.shared.world().users[self.user].password = password.to_owned();
    }

    /// How many wrong passwords were tried since the last right one.
    pub fn wrong_passwords(&self) -> u32 {
        self.shared.world().users[self.user].wrong
    }

    /// Another address of the same user. The first one stays the main one.
    pub fn add_alias(&self, address: &str) {
        self.shared.world().users[self.user]
            .aliases
            .push(address.to_owned());
    }

    fn resolve(&self, world: &state::World, folder: &str) -> FolderId {
        let user = &world.users[self.user];
        let by_id = || {
            user.folders
                .iter()
                .enumerate()
                .position(|(at, f)| !f.gone && user.folder_id(at) == folder)
        };
        let by_path = || {
            folder.split('/').try_fold(TOP, |parent, name| {
                user.children(parent)
                    .find(|child| user.folders[*child].name == name)
            })
        };
        let found = user.folder(folder).or_else(by_path).or_else(by_id);
        found.unwrap_or_else(|| panic!("there is no folder {folder:?}"))
    }

    /// The id of a folder.
    pub fn folder(&self, folder: &str) -> String {
        let world = self.shared.world();
        world.users[self.user].folder_id(self.resolve(&world, folder))
    }

    /// Makes a folder for mail in another one, `msgfolderroot` being the top, and returns its id.
    pub fn add_folder(&self, parent: &str, name: &str) -> String {
        self.shared.change(|world| {
            let parent = self.resolve(world, parent);
            let folder = world.add_folder(self.user, parent, name, "IPF.Note");
            world.users[self.user].folder_id(folder)
        })
    }

    /// Makes a folder one that a mail client should not show in one way or another.
    pub fn disguise_folder(&self, folder: &str, hidden: bool, search: bool, class: &str) {
        self.shared.change(|world| {
            let folder = self.resolve(world, folder);
            let folder = &mut world.users[self.user].folders[folder];
            (folder.hidden, folder.search, folder.class) = (hidden, search, class.to_owned());
        });
    }

    pub fn rename_folder(&self, folder: &str, name: &str) {
        self.shared.change(|world| {
            let folder = self.resolve(world, folder);
            world.rename_folder(self.user, folder, name);
        });
    }

    pub fn move_folder(&self, folder: &str, to: &str) {
        self.shared.change(|world| {
            let (folder, to) = (self.resolve(world, folder), self.resolve(world, to));
            world.move_folder(self.user, folder, to);
        });
    }

    /// Deletes a folder with everything in it.
    pub fn delete_folder(&self, folder: &str) {
        self.shared.change(|world| {
            let folder = self.resolve(world, folder);
            world.delete_folder(self.user, folder);
        });
    }

    /// The names of the folders in a folder.
    pub fn folders(&self, parent: &str) -> Vec<String> {
        let world = self.shared.world();
        let parent = self.resolve(&world, parent);
        let user = &world.users[self.user];
        user.children(parent)
            .map(|folder| user.folders[folder].name.clone())
            .collect()
    }

    /// New mail. Returns its id, like the following ones.
    pub fn deliver(&self, raw: impl Into<Bytes>) -> String {
        self.shared.change(|world| {
            let item = world.deliver(self.user, raw.into());
            self.id_of(world, item)
        })
    }

    /// Another client stores a message, or somebody imports it. Nobody has read it.
    pub fn store(&self, folder: &str, raw: impl Into<Bytes>, received_at: Timestamp) -> String {
        self.shared.change(|world| {
            let folder = self.resolve(world, folder);
            let received = received_at * 1000 + 500;
            let new = New {
                raw: raw.into(),
                received,
                read: false,
                draft: false,
                own: false,
            };
            let item = world.add_item(self.user, folder, new);
            self.id_of(world, item)
        })
    }

    /// Another client saves a draft.
    pub fn store_draft(&self, raw: impl Into<Bytes>) -> String {
        self.shared.change(|world| {
            let (folder, received) = (self.resolve(world, "drafts"), world.now());
            let new = New {
                raw: raw.into(),
                received,
                read: true,
                draft: true,
                own: true,
            };
            let item = world.add_item(self.user, folder, new);
            self.id_of(world, item)
        })
    }

    fn id_of(&self, world: &state::World, item: ItemId) -> String {
        let user = &world.users[self.user];
        user.item_id(user.items[&item].folder, item)
    }

    fn item(&self, world: &state::World, id: &str) -> Option<ItemId> {
        let user = &world.users[self.user];
        match Id::read(id) {
            Some(Id::Item { item, .. }) => user.items.contains_key(&item).then_some(item),
            _ => None,
        }
    }

    fn change<R>(&self, id: &str, change: impl FnOnce(&mut state::World, ItemId) -> R) -> R {
        self.shared.change(|world| {
            let item = self.item(world, id).expect("the message is there");
            change(world, item)
        })
    }

    /// Writes other content into a message, as an editor does with a draft.
    pub fn rewrite(&self, id: &str, raw: impl Into<Bytes>) {
        self.change(id, |world, item| {
            let raw = raw.into();
            world.change(self.user, item, |item| {
                item.message = Arc::new(message::Message::read(&raw));
                item.raw = raw;
            });
        });
    }

    pub fn set_read(&self, id: &str, read: bool) {
        self.change(id, |world, item| {
            world.set_read(self.user, item, read, true)
        });
    }

    pub fn set_flagged(&self, id: &str, flagged: bool) {
        let flag = if flagged { "Flagged" } else { "NotFlagged" };
        self.change(id, |world, item| {
            world.change(self.user, item, |item| item.flag = flag.into())
        });
    }

    pub fn set_categories(&self, id: &str, categories: &[&str]) {
        let names = categories.iter().map(|&name| name.to_owned()).collect();
        self.change(id, |world, item| {
            world.change(self.user, item, |item| item.categories = names)
        });
    }

    pub fn set_last_verb(&self, id: &str, verb: Option<u32>) {
        self.change(id, |world, item| {
            world.change(self.user, item, |item| match verb {
                Some(verb) => {
                    item.properties.insert(0x1081, verb.to_string());
                }
                None => {
                    item.properties.remove(&0x1081);
                }
            });
        });
    }

    /// Something in the message makes the server fail with this code whenever it is asked for it.
    pub fn damage(&self, id: &str, code: &str) {
        self.change(id, |world, item| {
            world.change(self.user, item, |item| item.damage = Some(code.to_owned()));
        });
    }

    /// Whatever was wrong with the message is not any more, and nobody is told.
    pub fn repair(&self, id: &str) {
        self.change(id, |world, item| {
            if let Some(item) = world.users[self.user].items.get_mut(&item) {
                item.damage = None;
            }
        });
    }

    /// Moves a message and returns its new id.
    pub fn move_to(&self, id: &str, folder: &str) -> String {
        self.change(id, |world, item| {
            let to = self.resolve(world, folder);
            let new = world
                .move_item(self.user, item, to)
                .expect("the message is there");
            self.id_of(world, new)
        })
    }

    /// Deletes a message for good.
    pub fn delete(&self, id: &str) {
        self.change(id, |world, item| world.delete_item(self.user, item, true));
    }

    pub fn message(&self, id: &str) -> Option<Item> {
        let world = self.shared.world();
        self.item(&world, id).map(|item| self.show(&world, item))
    }

    /// The messages in a folder, newest first.
    pub fn messages(&self, folder: &str) -> Vec<Item> {
        let world = self.shared.world();
        let folder = self.resolve(&world, folder);
        let index = &world.users[self.user].folders[folder].index;
        index
            .iter()
            .rev()
            .map(|(_, item)| self.show(&world, *item))
            .collect()
    }

    fn show(&self, world: &state::World, item: ItemId) -> Item {
        let user = &world.users[self.user];
        let i = &user.items[&item];
        Item {
            id: user.item_id(i.folder, item),
            folder: user.folder_id(i.folder),
            received_at: i.received.div_euclid(1000),
            read: i.read,
            flagged: i.flag == "Flagged",
            draft: i.draft,
            last_verb: i.properties.get(&0x1081).and_then(|verb| verb.parse().ok()),
            categories: i.categories.clone(),
            version: ids::change_key(i.version.max(i.read_version)),
            raw: i.raw.clone(),
        }
    }

    /// Makes all sync states that were given out so far useless.
    pub fn expire_sync_states(&self) {
        self.shared
            .change(|world| world.users[self.user].epoch += 1);
    }

    /// Forgets all subscriptions, as a server does that is started again.
    pub fn lose_subscriptions(&self) {
        self.shared
            .change(|world| world.users[self.user].subscriptions.clear());
    }

    /// Nothing can be stored any more.
    pub fn set_full(&self, full: bool) {
        self.shared.world().users[self.user].full = full;
    }

    pub fn automatic_replies(&self) -> Away {
        self.shared.world().users[self.user].away.clone()
    }

    pub fn set_automatic_replies(&self, away: Away) {
        self.shared.world().users[self.user].away = away;
    }

    /// Names of categories with the numbers of their colours, as Outlook keeps them.
    pub fn set_category_list(&self, categories: &[(&str, i32)]) {
        let list: String = categories
            .iter()
            .map(|(name, colour)| {
                format!(
                    "<category name=\"{}\" color=\"{colour}\" keyboardShortcut=\"0\"/>",
                    xml::escape(name)
                )
            })
            .collect();
        let list = format!(
            "<?xml version=\"1.0\"?><categories default=\"\" lastSavedSession=\"0\" xmlns=\"CategoryList.xsd\">{list}</categories>"
        );
        self.shared.world().users[self.user].category_list = Some(list);
    }
}
