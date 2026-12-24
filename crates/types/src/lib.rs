//! Vocabulary and contracts shared by every Postrider crate.
//!
//! * [`mail`], [`account`] – domain types
//! * [`provider`] – what a protocol crate implements and the engine consumes
//! * [`calendar`] – the same for calendars
//! * [`api`] – what the engine implements and the UI consumes
//! * [`secret`] – passwords on their way from the UI
//! * [`structure`], [`transfer`] – MIME logic needed by both parsers and protocol crates
//!
//! This crate does no I/O and has no opinions about runtimes.

pub mod account;
pub mod api;
pub mod calendar;
pub mod error;
pub mod mail;
pub mod provider;
pub mod secret;
pub mod structure;
pub mod transfer;

pub use account::*;
pub use calendar::*;
pub use error::*;
pub use mail::*;
pub use provider::*;
pub use secret::*;
