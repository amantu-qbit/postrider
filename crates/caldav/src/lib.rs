//! Calendars on CalDAV servers (RFC 4791).
//!
//! [`CalDav`] needs an address, a user name and a password, or a token. From the address it finds the
//! user's calendars by itself: the server names the user (RFC 5397), the user the place of the
//! calendars, and that place the calendars.
//!
//! * **What is new** is asked with `sync-collection` (RFC 6578). A server that does not have it, or has
//!   forgotten where we were, lists everything with versions, and only what is different is fetched.
//! * **Writing** always names the version that was changed (`If-Match`), so nobody's change is lost.
//! * **The sign-in goes to the server that was asked for**, and to others of the same owner if that one
//!   says so: `caldav.icloud.com` sends everybody to `p42-caldav.icloud.com`. It goes nowhere else, and
//!   never unencrypted.
//! * An event is one file on the server. Its text is handed over as it is, and written as it is.

mod client;
mod provider;
mod xml;

pub use client::belongs_to;
pub use provider::CalDav;
