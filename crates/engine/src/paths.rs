//! Which files the interface may name.
//!
//! The interface shows mail from strangers. Should one of them ever manage to run code in it, the
//! methods that take a path must not turn into a way to read or overwrite the user's files. So a path
//! counts only if the program itself has seen the user choose it.

use pr_types::{Error, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Enough for a folder full of messages that are imported together; the oldest are forgotten first.
const MOST: usize = 20_000;

#[derive(Default)]
pub(crate) struct AllowedPaths(Mutex<Chosen>);

#[derive(Default)]
struct Chosen {
    /// When each was chosen, as a number that only grows.
    when: HashMap<PathBuf, u64>,
    order: BTreeMap<u64, PathBuf>,
}

impl AllowedPaths {
    pub fn allow(&self, path: PathBuf) {
        let mut chosen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Chosen { when, order } = &mut *chosen;
        let n = order.last_key_value().map_or(0, |(n, _)| n + 1);
        if let Some(before) = when.insert(path.clone(), n) {
            order.remove(&before);
        }
        order.insert(n, path);
        if order.len() > MOST
            && let Some((_, oldest)) = order.pop_first()
        {
            when.remove(&oldest);
        }
    }

    /// The path itself was chosen, or it lies directly or deeper in a chosen folder.
    pub fn check(&self, path: &str) -> Result<PathBuf> {
        let path = Path::new(path);
        let plain = path.is_absolute()
            && path
                .components()
                .all(|c| !matches!(c, Component::ParentDir | Component::CurDir));
        let chosen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if plain
            && path
                .ancestors()
                .any(|p| chosen.when.contains_key(p) && (p == path || p.is_dir()))
        {
            return Ok(path.to_owned());
        }
        Err(Error::permission("This file was not chosen in a dialog"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a drive it is no whole path on Windows.
    fn whole(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{path}")
        } else {
            path.to_owned()
        }
    }

    #[test]
    fn only_what_the_user_chose() {
        let dir = std::env::temp_dir();
        let (chosen, other) = (whole("/etc/hostname"), whole("/etc/passwd"));
        let (inside, top) = (format!("{chosen}/x"), whole("/"));
        let a = AllowedPaths::default();
        a.allow(dir.clone());
        a.allow(PathBuf::from(&chosen));
        for good in [dir.join("x.pdf"), dir.clone(), PathBuf::from(&chosen)] {
            assert_eq!(a.check(good.to_str().unwrap()).unwrap(), good);
        }
        let up = format!("{}/../etc/passwd", dir.display());
        // A chosen file is no folder, however the path is continued.
        for bad in [up.as_str(), &other, &inside, "x.pdf", "", &top] {
            assert!(a.check(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn forgets_the_oldest() {
        let a = AllowedPaths::default();
        let nowhere = |i: usize| whole(&format!("/nowhere/{i}"));
        for i in 0..=MOST {
            a.allow(PathBuf::from(nowhere(i)));
        }
        assert!(a.check(&nowhere(0)).is_err());
        assert!(a.check(&nowhere(MOST)).is_ok());
    }
}
