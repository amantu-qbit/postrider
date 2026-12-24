//! From an email address to an account that works: which servers, which way to sign in, and signing in
//! with OAuth.
//!
//! ```text
//! address ──> discover ──> candidates ──┬─ password ──> try_settings ──> account
//!                                       └─ browser ──> start ──> Flow ──> SignedIn ──> OAuthCredentials
//! typed settings ──> try_settings ──> what works, or what exactly is wrong
//! ```
//!
//! **Finding settings.** [`discover`] knows about a hundred providers and answers for their domains at
//! once. For all others it asks everybody who may know something at the same time, and visits the
//! servers before it offers them. What it believes, and what the user has to confirm, is written down
//! in the module `search`.
//!
//! **Settings that somebody typed.** [`try_settings`] signs in, or only connects, and corrects the port,
//! the encryption and the form of the user name if others work at the same server. It never sends a
//! password to another server than the one that was entered.
//!
//! **Proton Mail Bridge.** [`find_bridge`] looks for it on this computer. See the module `bridge`.
//!
//! **Signing in through the browser.** [`start`] and everything after it, see the module `oauth`.
//! Tokens go to servers of the provider that issued them. [`Grant::check_hosts`] says which those are,
//! and nothing here hands out a token without asking it.
//!
//! **Running accounts.** [`known`] tells which provider an account is with: whose verdict about senders
//! counts, whether sent mail is saved by the server, whether a bad certificate may be accepted.
//!
//! # With a proxy
//!
//! Whoever has configured one does not want to be seen without it, so nothing goes around it. DNS
//! lookups would: they go to the name servers of the network. So with a proxy there are no MX and SRV
//! records, and the proxy resolves the names of servers. That leaves the table, files, the database,
//! Autodiscover and the usual names, which is enough for most domains. Only domains of one's own that
//! are hosted at a large provider are found less often, and then the settings have to be typed.
//!
//! # Errors
//!
//! Everything is a [`pr_types::Error`]. Its message contains neither addresses nor what a server said;
//! that is in `detail`, which is shown but not logged. All futures can be dropped at any moment.

mod address;
mod bridge;
mod calendars;
#[cfg(test)]
mod damage;
mod dns;
mod manual;
mod oauth;
mod providers;
mod search;
mod session;
mod web;

pub use bridge::{FoundBridge, find_bridge};
pub use calendars::{Calendars, calendar_config, find_calendars, known_calendars};
pub use dns::{Dns, Mx, Srv, SystemDns};
pub use manual::{Keys, try_settings};
pub use oauth::{
    Flow, Grant, OAuthCredentials, SignInRequest, SignedIn, TokenStore, oauth_providers, revoke,
    shipped_clients, start, start_for_calendars,
};
pub use providers::{Authserv, Provider, is_authserv, known, known_host, provider_names};
pub use search::{discover, hosts};
