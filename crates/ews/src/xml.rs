//! Reading and writing XML the way Exchange means it.
//!
//! *Reading* has three layers. [`Scanner`] splits bytes into tags and pieces of text as they arrive,
//! so an attachment of any size passes through in constant memory. [`Tree`] holds one small element
//! completely, for everything that is looked up by name. [`crate::soap::Answer`] joins the two with
//! the network.
//!
//! *Names are compared without their namespace.* Exchange, its proxies and other implementations
//! use different prefixes for the same namespaces, and in the answers we read no two elements in
//! the same place share a local name.
//!
//! *Nothing is expanded.* A document type declaration is an error, so there are no entities but the
//! five that XML defines and numeric references. Exchange stores control characters from old mail
//! and sends them as `&#x1;`, which XML 1.0 forbids: they are left out, in both directions, instead
//! of making a message unreadable.

mod scan;
mod tree;
mod write;

pub(crate) use scan::{Scanner, Token};
pub(crate) use tree::{Element, Tree};
pub(crate) use write::escape;

/// The part of a qualified name after the prefix.
pub(crate) fn local(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

/// The characters that may appear in an XML 1.0 document.
pub(crate) fn is_allowed(c: char) -> bool {
    !matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}')
}
