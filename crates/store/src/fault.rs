//! Errors inside the crate, and what they become at its edge.

use pr_types::{Error, ErrorKind};
use rusqlite::ErrorCode;

/// Either a database error or one that is already in its final form.
///
/// `pr_types::Error` cannot implement `From<rusqlite::Error>` here, and the `?` operator is worth
/// having in code that is mostly SQL.
#[derive(Debug)]
pub(crate) enum Fault {
    Db(rusqlite::Error),
    App(Error),
}

pub(crate) type Res<T> = std::result::Result<T, Fault>;

impl From<rusqlite::Error> for Fault {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e)
    }
}

impl From<Error> for Fault {
    fn from(e: Error) -> Self {
        Self::App(e)
    }
}

impl From<serde_json::Error> for Fault {
    /// JSON is only ever read back from our own rows, so this means damage, not bad input.
    fn from(_: serde_json::Error) -> Self {
        Self::App(damaged())
    }
}

impl From<Fault> for Error {
    fn from(f: Fault) -> Self {
        match f {
            Fault::App(e) => e,
            Fault::Db(e) => from_db(&e),
        }
    }
}

const DAMAGED: &str = "The local database is damaged";

/// What the user sees when a page fails its checksum or a row makes no sense.
pub(crate) fn damaged() -> Error {
    Error::storage(DAMAGED)
}

/// Whether an error of kind `Storage` means that the data itself cannot be read. Otherwise the disk is
/// full, or the files may not be used, and nothing is lost: starting over would be the wrong advice.
pub fn is_damage(e: &Error) -> bool {
    e.kind == ErrorKind::Storage && e.message == DAMAGED
}

/// Database messages are replaced by our own: they can quote names and values, and nobody outside
/// this crate can act on them.
fn from_db(e: &rusqlite::Error) -> Error {
    use rusqlite::Error as E;
    match e {
        E::SqliteFailure(f, _) => match f.code {
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => damaged(),
            ErrorCode::DiskFull => Error::storage("The disk is full"),
            ErrorCode::ReadOnly => Error::storage("The local database is read-only"),
            ErrorCode::SystemIoFailure => {
                Error::storage("The local database could not be read or written")
            }
            ErrorCode::CannotOpen | ErrorCode::PermissionDenied => {
                Error::storage("The local database could not be opened")
            }
            ErrorCode::OutOfMemory => Error::storage("Out of memory"),
            ErrorCode::OperationInterrupted => Error::cancelled("Interrupted"),
            code => Error::internal(format!("database error {code:?} ({})", f.extended_code)),
        },
        E::FromSqlConversionFailure(..)
        | E::IntegralValueOutOfRange(..)
        | E::Utf8Error(..)
        | E::InvalidColumnType(..) => damaged(),
        E::QueryReturnedNoRows => Error::new(ErrorKind::NotFound, "No such entry"),
        // Everything else is a mistake in this crate. The variant name is enough to find it.
        other => {
            let name = format!("{other:?}");
            let name = name.split(['(', ' ', '{']).next().unwrap_or_default();
            Error::internal(format!("database error {name}"))
        }
    }
}
