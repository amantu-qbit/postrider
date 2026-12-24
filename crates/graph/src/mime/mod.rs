//! MIME, as much of it as this service makes necessary.
//!
//! Mail that Graph describes needs none. But invitations are only complete in their MIME form, and a
//! message that is too large to be sent in one piece has to be taken apart. Both work on a stream,
//! so that a large attachment never has to be in memory.

mod apart;
mod head;
mod split;

pub(crate) use apart::{Cut, File, Files, Step, Survey, without};
pub(crate) use head::{decode, encoded_words};
pub(crate) use split::{Event, Splitter};
