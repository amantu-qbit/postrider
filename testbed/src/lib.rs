//! Real mail servers for tests.
//!
//! `testbed/up` starts Dovecot, Postfix and Stalwart on loopback. This crate finds them, hands out
//! users, delivers mail and looks at the result from the outside:
//!
//! ```no_run
//! use pr_testbed::Testbed;
//!
//! // Skips the test, with a note, on machines where the testbed is not running.
//! let Some(tb) = Testbed::get() else { return };
//! let user = tb.user("flags");
//! tb.deliver(&user, b"From: a@example.org\r\nSubject: Hi\r\n\r\nHello\r\n");
//!
//! // … let the code under test connect to `tb.full().imaps` and mark the message as read …
//!
//! let mut server = tb.imap(&user);
//! assert!(server.messages("INBOX")[0].has_flag("\\Seen"));
//! ```
//!
//! [`generate`] makes mailboxes of any size that look like real ones, and [`Testbed::fill`] puts them
//! onto a server. [`lag`] puts a slow or broken network between the code under test and a server.
//!
//! This crate shares no code with the protocol crates, so a misunderstanding of a protocol cannot hide by
//! being on both sides of a test. Everything blocks and nothing depends on an async runtime; calls
//! take a few milliseconds and can be made from async tests.
//!
//! All functions panic with an explanation when a server does something unexpected, because that is
//! what a test needs.

#![warn(missing_docs)]

mod base64;
mod fill;
pub mod generate;
pub mod imap;
pub mod lag;
mod owner;
mod servers;
mod testbed;
mod time;

pub use fill::{Filled, Stored};
pub use imap::{Folder, Imap, Message, Status};
pub use servers::{BadTls, Jmap, OAuth, Ports, Server, Submission};
pub use testbed::{Recording, Testbed, User, wait_until};
