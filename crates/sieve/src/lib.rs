//! Filters and automatic replies that work while this computer is off.
//!
//! Many IMAP servers apply a script to new mail, written in Sieve (RFC 5228), and let the user
//! change it over ManageSieve (RFC 5804). [`SieveClient`] keeps the filters and the automatic reply
//! of an account there, and speaks the protocol. What a filter means is a [`Rule`]: a [`Condition`]
//! and some [`Action`]s, in terms that both sides have in common.
//!
//! # Which filters run where
//!
//! Servers know different parts of the language, and some things only this computer knows. So for
//! each rule there is an [`Outcome`]: whether the server applies it, and in words for the user why
//! not, or what is different there. [`assess`] tells the same without a connection, from
//! [`Capabilities`] that were seen before.
//!
//! - Whatever is not `on_server` has to be done by the caller, and nothing else. In particular a
//!   message has been forwarded already if the server does that.
//! - The server is always first. A rule that runs here cannot come before one that runs there, and
//!   [`Rule::stop`] only counts among the rules that run in the same place.
//! - Folders are named by their `remote_id`. When one gets another name, the rules have to be set
//!   again. Until then, messages for it stay in the inbox.
//!
//! # The same meaning
//!
//! The search of this program ignores case and accents and knows words. The script does the same
//! with regular expressions, or the rule stays here: a filter that sometimes does something else
//! than the search has shown is worse than one that needs this computer. This is what remains:
//!
//! - Texts and messages that are attached count as text of the message, and only such parts count
//!   as attachments that are marked so or are documents. The outcome says so.
//! - Long texts do not have all variants of all letters. The outcome says so.
//! - A word is not found if it touches an emoji or another sign that is rare in mail.
//! - Nobody can look into encrypted messages on a server.
//! - The size of a message can differ by the header fields that a server adds.
//! - Stalwart gives up a script that has worked too much, which takes several hundred kilobytes of
//!   text and some filters that look into it. The message stays in the inbox.
//!
//! # Among the scripts of others
//!
//! Only one script is applied, and the user may have one from a webmail or written by hand. It is
//! never changed and never switched off. If the server can combine scripts, ours becomes the active
//! one and hands over to the other, which goes on with everything that is still in the inbox. If
//! not, nothing is changed, and [`Installed::problem`] says why. Ours is called `postrider`. It has
//! a checksum, so that it is not overwritten either if somebody else has changed it, and it contains
//! the rules as data, so that Postrider on another computer can read them ([`Filters::rules`]).
//! They come from the server then: whoever can write there could have added one that forwards
//! everything. Show such a rule to the user before it is taken over.
//!
//! If one of our rules copies a message into a folder and the other script moves it into the same
//! one, Dovecot leaves it in the inbox as well.
//!
//! # Connections
//!
//! Every call signs in, does its work and signs out: servers end sessions that are idle, and
//! filters do not change often. Calls of one client wait for each other. The new script takes the
//! place of the old one in one step, and only if the server accepts it, so a connection that breaks
//! leaves either the old or the new filters. If a call fails with a network error, the change may
//! have been made. Repeating it is safe.
//!
//! ManageSieve has no way to say "only if nobody else has changed it". The version is compared at
//! the beginning of a session, so two computers that write in the same second are not protected
//! from each other.

mod capabilities;
mod client;
mod condition;
mod dates;
mod folder;
mod foreign;
mod generate;
mod install;
mod ours;
mod parse;
mod reply;
mod rule;
mod session;
mod text;

pub use capabilities::Capabilities;
pub use client::{Script, SieveClient};
pub use generate::assess;
pub use install::{AutoReply, Filters, Installed};
pub use rule::{Action, AddressPart, Condition, Outcome, Rule, Text};
