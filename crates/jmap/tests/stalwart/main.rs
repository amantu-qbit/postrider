//! Against a real server: Stalwart in the testbed. Every test has its own user there, and compares
//! what the provider has reported with what the server says to two other clients.

#[path = "../support/mod.rs"]
mod support;

mod calendars;
mod content;
mod disguised;
mod halves;
mod ops;
mod random;
mod settings;
mod submit;
mod sync;
mod watch;
