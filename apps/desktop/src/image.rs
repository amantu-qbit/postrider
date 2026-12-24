//! An AppImage: the program with all its libraries in one file, which is mounted at a new place each
//! time it starts.
//!
//! What starts it says so in variables. They alone prove nothing: a program started from another image,
//! a terminal for instance, inherits them. So our own file has to be inside.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// What to start in order to get here again.
    pub file: PathBuf,
    /// The folder the user was in. Ours is another one, in which WebKit looks for its programs.
    pub came_from: Option<PathBuf>,
}

/// `None` for an installed program.
pub fn ours() -> Option<&'static Image> {
    static IMAGE: OnceLock<Option<Image>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            let program = std::env::current_exe().ok()?;
            find(&program, |name| std::env::var_os(name).map(PathBuf::from))
        })
        .as_ref()
}

fn find(program: &Path, variable: impl Fn(&str) -> Option<PathBuf>) -> Option<Image> {
    let variable = |name| variable(name).filter(|p| p.is_absolute());
    let place = variable("APPDIR")?;
    // The kernel names the program without links on the way.
    let is_inside = |place: &Path| program.starts_with(place);
    if !is_inside(&place) && !is_inside(&place.canonicalize().ok()?) {
        return None;
    }
    Some(Image {
        // One that was unpacked by hand has no file any more.
        file: variable("APPIMAGE").unwrap_or_else(|| place.join("AppRun")),
        came_from: variable("OWD"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_with(program: &str, env: &[(&str, &str)]) -> Option<Image> {
        find(Path::new(program), |name| {
            env.iter().find(|(n, _)| *n == name).map(|(_, v)| v.into())
        })
    }

    #[test]
    fn only_what_is_inside_is_ours() {
        let env = [
            ("APPDIR", "/tmp/.mount_p"),
            ("APPIMAGE", "/home/u/Postrider.AppImage"),
            ("OWD", "/home/u"),
        ];
        let image = find_with("/tmp/.mount_p/usr/bin/postrider", &env).unwrap();
        assert_eq!(image.file, Path::new("/home/u/Postrider.AppImage"));
        assert_eq!(image.came_from.as_deref(), Some(Path::new("/home/u")));
        assert_eq!(
            find_with("/usr/bin/postrider", &env),
            None,
            "installed, and started from a terminal that is an image"
        );
        assert_eq!(find_with("/tmp/.mount_pq/usr/bin/postrider", &env), None);
        assert_eq!(find_with("/usr/bin/postrider", &[]), None);
        assert_eq!(find_with("/usr/bin/postrider", &[("APPDIR", "")]), None);
    }

    #[test]
    fn an_unpacked_image_starts_with_its_own_script() {
        let image = find_with("/opt/p/usr/bin/postrider", &[("APPDIR", "/opt/p")]).unwrap();
        assert_eq!(image.file, Path::new("/opt/p/AppRun"));
        assert_eq!(image.came_from, None);
    }
}
