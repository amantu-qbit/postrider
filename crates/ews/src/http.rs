//! HTTP/1.1 as far as Exchange Web Services need it.
//!
//! # Why not an HTTP library
//!
//! NTLM signs in a *connection*. Three messages have to pass over the same one, and whoever sends
//! the next request over it is signed in. Libraries with a pool hide which connection a request
//! takes. Sending mail needs a second thing that they do not tell: whether the last byte of a
//! request had left when something went wrong, which decides between "not sent" and "nobody knows".
//! What is left without a pool is little: one request at a time, a head, and a body that is
//! either counted, chunked or ends with the connection.
//!
//! # Rules
//!
//! * A connection whose response was not read to the end is closed, never reused.
//! * Everything a server sends has a limit: the head in bytes, the body in time and by whoever
//!   parses it.
//! * Nothing is sent to another server than the configured one, whatever a redirect says.
//! * A connection that has not been used for a while may be dead without anybody noticing. After a
//!   minute, sleep of the computer included, it is not used any more, and never for sending mail
//!   before it has answered something harmless.

mod body;
mod cookies;
mod endpoint;
mod head;
mod moment;
mod pool;
mod request;
mod wire;

pub(crate) use body::Response;
pub(crate) use endpoint::Endpoint;
pub(crate) use head::Head;
pub(crate) use moment::sleep_of_the_computer;
pub(crate) use pool::{Lane, Lease, Pool};
pub(crate) use request::{Body, Request};
pub(crate) use wire::{Failed, Rest};
