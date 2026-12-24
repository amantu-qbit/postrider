//! Whose file it is. The servers run only where files have an owner; elsewhere this only has to compile, so that the
//! tests that need no server can run.

#[cfg(unix)]
pub use std::os::unix::fs::{MetadataExt, chown, fchown};

#[cfg(not(unix))]
pub use nobody::{MetadataExt, chown, fchown};

#[cfg(not(unix))]
mod nobody {
    use std::fs::{File, Metadata};
    use std::io;
    use std::path::Path;

    pub trait MetadataExt {
        fn uid(&self) -> u32 {
            0
        }
        fn gid(&self) -> u32 {
            0
        }
    }
    impl MetadataExt for Metadata {}

    pub fn chown(_: impl AsRef<Path>, _: Option<u32>, _: Option<u32>) -> io::Result<()> {
        Ok(())
    }
    pub fn fchown(_: &File, _: Option<u32>, _: Option<u32>) -> io::Result<()> {
        Ok(())
    }
}
