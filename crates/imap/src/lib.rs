//! Mail over IMAP (RFC 3501 and RFC 9051), including Google and its labels.
//!
//! [`ImapProvider`] implements [`MailProvider`](pr_types::MailProvider). What it is built on:
//!
//! * **Round trips are what users wait for.** Commands leave together wherever the answer to one is
//!   not needed for the next. What a server can do is remembered, and extensions are used where
//!   they save something. An extension that is announced but does not work is given up, and the
//!   same is done without it.
//! * **The state never claims more than the store has.** Changes and the state they lead to are
//!   handed over together. An interruption at any point costs time and nothing else.
//! * **Nothing grows with the mailbox.** Sets of UIDs are ranges, messages come in chunks, and
//!   contents are streamed.
//! * **A server is not trusted.** The parser takes what comes, bounds its size and its nesting, and
//!   leaves out what it cannot read. A connection on which something was abandoned in the middle is
//!   closed.
//! * **Nothing is done twice.** After a lost connection an operation finds out what of it has
//!   happened. Whether something worked is seen from the messages and not from an `OK`.
//!
//! From the bottom to the top:
//!
//! | Module | |
//! |---|---|
//! | `wire` | reading responses, writing commands |
//! | `session` | one connection: signing in, commands in flight, what a refusal means |
//! | `pool` | at most three connections, and who gets which |
//! | `quirks` | servers that need special treatment |
//! | `facts`, `moment` | what is remembered between calls, and how much time has passed |
//! | `mailboxes`, `google`, `keywords` | folders, Google's labels, and keywords as labels |
//! | `message`, `refs` | a message in the terms of the contract, and where it is |
//! | `scopes`, `sync`, `watch` | what has changed, what exactly, and when to look |
//! | `apply` | what the user does |
//! | `content`, `search`, `quota` | texts and files, searching, how full it is |

#![cfg_attr(
    not(test),
    warn(
        clippy::indexing_slicing,
        clippy::string_slice,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::arithmetic_side_effects
    )
)]
#![warn(missing_docs)]

mod apply;
mod content;
mod facts;
mod google;
mod keywords;
mod mailboxes;
mod message;
mod moment;
mod pool;
mod provider;
mod quirks;
mod quota;
mod refs;
mod scopes;
mod search;
mod session;
mod sync;
#[cfg(test)]
mod testing;
mod watch;
mod wire;

pub use provider::ImapProvider;
