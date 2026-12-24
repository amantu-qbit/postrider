//! Mail on Exchange servers on premises, from 2013 to Subscription Edition, through Exchange Web
//! Services: SOAP over HTTPS. Exchange Online is switching them off and has a crate of its own.
//!
//! [`EwsProvider`] is both a [`MailProvider`](pr_types::MailProvider) and a
//! [`MailSubmitter`](pr_types::MailSubmitter).
//!
//! # Following a mailbox
//!
//! Exchange has a list of changes per folder (`SyncFolderItems`), so there is one scope per folder.
//! That list ends with the state that later calls go on from, but in a folder with 100 000
//! messages the end is hundreds of requests away, and some versions go through it from the oldest
//! message to the newest. So:
//!
//! * **First** come the newest messages from a list sorted by date (`FindItem`), at once.
//! * **Then** `backfill` walks through the list of changes without looking at the messages, only
//!   to get to its end. Meanwhile `sync` looks at the newest messages each time, so nothing new
//!   waits for this.
//! * **Then** `backfill` reads the older mail from new to old, and says for each stretch of time
//!   which messages there are. Whatever happens in the meantime is in the list of changes, which
//!   `sync` follows from now on.
//!
//! Small folders skip the first two steps: there the list of changes ends with the first answer.
//! Nothing in this depends on the order in which a server lists changes. `sync` has the details.
//!
//! One connection listens to all folders (`watch`). After a break, one request compares
//! fingerprints of all folders (`folders::print`) and tells which of them need a `sync`.
//!
//! # Changing it
//!
//! Everything is done for many messages at a time and can be repeated. The new ids of moved messages
//! are returned. Categories are Exchange's labels, `kw:<name>` for the engine; they can only be
//! written as a whole, so that is done with a check that nobody else has changed them. Marking a
//! message as read, or deleting it, never sends a receipt.
//!
//! # Sending
//!
//! There is no envelope. `submit::header` works the recipients into the header so that nobody else
//! can get a copy, and `submit` makes sure that a message is sent once or not at all, or says that
//! it does not know.
//!
//! # Signing in
//!
//! NTLM (version 2 of the response, with an integrity code), Basic, or a token. NTLM signs in a
//! connection and not a request, so this crate has an HTTP client of its own (`http`, `client`). A
//! password that the server has refused is not sent again until it is another one, because
//! accounts are locked after a few attempts (`auth`).
//!
//! # Servers that misbehave
//!
//! Answers are read as they arrive, with limits for depth, size and time (`xml`, `soap`); contents
//! of any size pass through in constant memory. One message that the server cannot describe does not
//! keep the others away (`fetch`).
//!
//! # Testing
//!
//! The feature `mock` adds the module `mock`, a strict Exchange server in memory. The scenarios in
//! `tests/` run against it, and against grommunio and Stalwart if these are running: see
//! `tests/support/gromox.rs` and `tests/support/stalwart.rs`.

mod apply;
mod auth;
mod client;
mod content;
mod error;
mod fetch;
mod find;
mod folders;
mod http;
mod items;
mod labels;
#[cfg(feature = "mock")]
pub mod mock;
mod provider;
mod search;
mod settings;
mod soap;
mod submit;
mod sync;
mod text;
mod time;
mod watch;
mod xml;

pub use provider::EwsProvider;
