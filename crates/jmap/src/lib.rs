//! Mail over JMAP (RFC 8620 and 8621), for reading, sending and everything in between.
//!
//! [`JmapProvider`] is both a [`MailProvider`](pr_types::MailProvider) and a
//! [`MailSubmitter`](pr_types::MailSubmitter). JMAP is the protocol this client would have asked for:
//! one state for the whole account, changes since any state, several questions in one request, and
//! announcements. So there is one scope, and most of the work here goes into what can happen in
//! between.
//!
//! # Following an account
//!
//! * **First** come the newest messages of the inbox, in one request together with the list of
//!   mailboxes and the state from which everything else follows (`sync`).
//! * **Then** `backfill` reads the rest from new to old, in pages that begin behind the last message
//!   seen and not at a number, and says for each stretch of time which messages there are.
//! * **From then on** `Email/changes` leads from state to state, and each step is committed
//!   together with its state.
//!
//! What is known besides the state of the server is in `state`: which mailboxes are kept, how far
//! back mail has been read, and whether there may be mail the store has never heard of. Two holes
//! in this picture are closed elsewhere: a message that comes and goes between two syncs is never
//! mentioned by the server (`fleeting`), and one that moves out of a mailbox nobody reads was never
//! reported (`State::may_surprise`).
//!
//! # Changing it
//!
//! Every change is a patch of one mailbox or keyword, so nothing that others do is undone, and all
//! of them can be repeated. Sending is one request that stores, submits and files the message
//! (`submit`). There is exactly one answer whose loss leaves it open whether a message was sent.
//!
//! # Being a guest
//!
//! The limits a server announces are kept, across everything that is under way at once (`lanes`),
//! and what the user waits for does not queue behind bulk work. The credential goes to the server
//! the user has named and to hosts that belong to it, and nowhere else (`hosts`). Whatever a server
//! sends is bounded in size, number and depth before it is used (`wire`, `structure`).

mod append;
mod backfill;
mod blob;
mod calendar;
mod client;
mod content;
mod dates;
mod email;
mod errors;
mod events;
mod fetch;
mod fleeting;
mod folders;
mod hosts;
mod keywords;
mod lanes;
mod lists;
mod mailboxes;
mod ops;
mod provider;
mod search;
mod sender;
mod session;
mod set;
mod settings;
mod stamina;
mod state;
mod structure;
mod submit;
mod sync;
mod watch;
mod websocket;
mod wire;

pub use calendar::JmapCalendars;
pub use provider::JmapProvider;
