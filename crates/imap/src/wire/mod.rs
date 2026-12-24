//! The language: what goes over the wire, without any I/O.
//!
//! Writing is strict. Reading is not: responses come from servers that have been wrong in the same
//! way for twenty years, so every parser here takes what it can understand and leaves out the rest.
//! An item that makes no sense costs that item, not the message, and never the connection.

pub(crate) mod bodystructure;
pub(crate) mod command;
pub(crate) mod cursor;
pub(crate) mod date;
pub(crate) mod fetch;
pub(crate) mod flags;
pub(crate) mod names;
pub(crate) mod params;
pub(crate) mod response;
pub(crate) mod set;
