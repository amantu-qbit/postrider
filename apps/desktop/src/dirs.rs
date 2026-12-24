//! Where things are kept, by the conventions of each system.
//!
//! Two programs with different data folders have nothing in common: `--data-dir` changes everything
//! that is written, so that a test or a copy on a stick cannot touch the installation of the user.

use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Dirs {
    /// Mail and settings. Only this user can look inside.
    pub data: PathBuf,
    /// What belongs to the running program. Gone after a restart of the computer where possible.
    #[cfg_attr(windows, expect(dead_code, reason = "a pipe is not in a folder"))]
    pub runtime: PathBuf,
    /// Copies of attachments that are open in other programs. The engine empties it.
    pub opened: PathBuf,
    /// The webview's own storage: the ids and sizes the interface remembers.
    pub webview: PathBuf,
    pub downloads: PathBuf,
    /// A short name for the data folder, for places all programs share.
    pub tag: String,
    /// The user chose the folder on the command line.
    pub chosen: bool,
}

impl Dirs {
    /// Create what is missing. The error is a sentence for the user.
    pub fn prepare(chosen: Option<PathBuf>) -> Result<Self, String> {
        let is_chosen = chosen.is_some();
        let wanted = match chosen {
            Some(dir) => std::path::absolute(from_here(dir))
                .map_err(|e| format!("The data folder cannot be used: {}", e.kind()))?,
            None => {
                usual_data_dir().ok_or("There is no home folder to keep mail in. Use --data-dir")?
            }
        };
        private_dir(&wanted)
            .map_err(|e| format!("The data folder cannot be created: {}", e.kind()))?;
        // One folder may be reached by several names, and all of them mean the same program.
        let data = wanted.canonicalize().unwrap_or(wanted);
        let tag = blake3::hash(data.as_os_str().as_encoded_bytes()).to_hex()[..16].to_owned();
        let runtime = match session_dir() {
            Some(dir) => dir.join("postrider").join(&tag),
            None => data.join("run"),
        };
        private_dir(&runtime)
            .map_err(|e| format!("A private folder cannot be created: {}", e.kind()))?;
        Ok(Self {
            opened: runtime.join("opened"),
            webview: data.join("webview"),
            downloads: dirs::download_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| data.join("downloads")),
            data,
            runtime,
            tag,
            chosen: is_chosen,
        })
    }
}

/// An AppImage moves into its own folder before it starts the program.
#[cfg(target_os = "linux")]
fn from_here(dir: PathBuf) -> PathBuf {
    match crate::image::ours().and_then(|i| i.came_from.as_ref()) {
        Some(here) => here.join(dir),
        None => dir,
    }
}

#[cfg(not(target_os = "linux"))]
fn from_here(dir: PathBuf) -> PathBuf {
    dir
}

fn usual_data_dir() -> Option<PathBuf> {
    // Not the roaming profile on Windows: that is copied over the network at every logout.
    let base = dirs::data_local_dir()?;
    Some(base.join(if cfg!(target_os = "linux") {
        "postrider"
    } else {
        "Postrider"
    }))
}

/// `$XDG_RUNTIME_DIR`, if it is what the specification promises. It is in memory and emptied at logout.
#[cfg(target_os = "linux")]
fn session_dir() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let meta = std::fs::metadata(&dir).ok()?;
    let ours = meta.uid() == rustix::process::getuid().as_raw() && meta.mode() & 0o077 == 0;
    (dir.is_absolute() && meta.is_dir() && ours).then_some(dir)
}

#[cfg(not(target_os = "linux"))]
fn session_dir() -> Option<PathBuf> {
    None
}

/// Create the folder for this user alone, and take rights of others away if it is there already.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir)?.permissions().mode();
        if mode & 0o777 != 0o700
            && let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        {
            // Some file systems know no permissions. The content is encrypted anyway.
            tracing::warn!(kind = ?e.kind(), "a folder cannot be made private");
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn folders_are_private_also_when_they_were_not() {
        let tmp = crate::testing::TempDir::new("dirs");
        let open = tmp.path().join("a");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        let d = Dirs::prepare(Some(open.clone())).unwrap();
        assert_eq!((mode(&open), mode(&d.runtime)), (0o700, 0o700));
        let deep = tmp.path().join("b/c");
        Dirs::prepare(Some(deep.clone())).unwrap();
        assert_eq!((mode(&deep), mode(&tmp.path().join("b"))), (0o700, 0o700));
    }

    #[test]
    fn one_folder_has_one_tag_whatever_it_is_called() {
        let tmp = crate::testing::TempDir::new("tags");
        let real = tmp.path().join("real");
        let a = Dirs::prepare(Some(real.clone())).unwrap();
        std::os::unix::fs::symlink(&real, tmp.path().join("link")).unwrap();
        let b = Dirs::prepare(Some(tmp.path().join("link"))).unwrap();
        let c = Dirs::prepare(Some(tmp.path().join("real/../real"))).unwrap();
        let other = Dirs::prepare(Some(tmp.path().join("other"))).unwrap();
        assert_eq!((&a.tag, &a.runtime), (&b.tag, &b.runtime));
        assert_eq!(a.tag, c.tag);
        assert_ne!(a.tag, other.tag);
        assert_ne!(a.opened, other.opened);
    }

    #[test]
    fn a_file_in_the_way_is_an_error_not_a_panic() {
        let tmp = crate::testing::TempDir::new("file");
        let file = tmp.path().join("f");
        std::fs::write(&file, b"x").unwrap();
        let e = Dirs::prepare(Some(file.join("data"))).unwrap_err();
        assert!(!e.contains(tmp.path().to_str().unwrap()), "{e}");
    }
}
