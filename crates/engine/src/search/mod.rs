//! Searching on servers, and suggestions while typing.
//!
//! The list of what was found is put together in [`crate::lists`]: from the index, which answers at once, and
//! from what [`servers`] find in addition.

pub(crate) mod servers;
mod suggest;

pub(crate) use suggest::suggest;

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    servers: servers::Board,
}
