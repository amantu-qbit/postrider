//! Through GIO, which knows the programs, starts them without a shell, and passes on the permission
//! to come to the front.

use super::{failed, no_program};
use crate::main_thread::on_main_later;
use crate::webview::environment;
use gio::prelude::*;
use pr_types::{Error, Result};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use tauri::AppHandle;
use tokio::sync::oneshot::Sender;
use url::Url;

pub async fn url(app: &AppHandle, url: Url) -> Result<()> {
    on_main_later(
        app,
        move |done| match gio::AppInfo::default_for_uri_scheme(url.scheme()) {
            Some(program) => launch(&program, url.as_str(), done),
            None => drop(done.send(Err(no_program()))),
        },
    )
    .await?
}

pub async fn file(app: &AppHandle, path: PathBuf) -> Result<()> {
    on_main_later(app, move |done| {
        let file = gio::File::for_path(&path);
        let info = file.query_info(
            gio::FILE_ATTRIBUTE_STANDARD_CONTENT_TYPE,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        );
        let kind = info.ok().and_then(|i| i.content_type());
        match kind.and_then(|kind| gio::AppInfo::default_for_type(&kind, false)) {
            Some(program) => launch(&program, &file.uri(), done),
            None => drop(done.send(Err(no_program()))),
        }
    })
    .await?
}

fn launch(program: &gio::AppInfo, uri: &str, done: Sender<Result<()>>) {
    let context = gtk::gdk::Display::default().and_then(|d| d.app_launch_context());
    if let Some(context) = &context {
        for (name, _) in environment::ours() {
            context.unsetenv(name);
        }
        for (name, value) in outside(std::env::vars_os(), std::env::var_os("APPDIR").as_deref()) {
            match value {
                Some(value) => context.setenv(name, value),
                None => context.unsetenv(name),
            }
        }
    }
    program.launch_uris_async(
        &[uri],
        context.as_ref(),
        gio::Cancellable::NONE,
        move |started| {
            let _ = done.send(started.map_err(|e| failed_because(&e)));
        },
    );
}

fn failed_because(e: &glib::Error) -> Error {
    failed().with_detail(e.message())
}

/// What has to change in the environment for other programs. An AppImage brings libraries of its own
/// and points everything to them, with which a browser of the system would crash.
fn outside(
    env: impl Iterator<Item = (OsString, OsString)>,
    image: Option<&OsStr>,
) -> Vec<(OsString, Option<OsString>)> {
    let Some(image) = image.map(Path::new).filter(|p| p.is_absolute()) else {
        return Vec::new();
    };
    let mut changes = Vec::new();
    for (name, value) in env {
        if ["APPDIR", "APPIMAGE", "ARGV0", "OWD"]
            .iter()
            .any(|n| name == *n)
        {
            changes.push((name, None));
            continue;
        }
        let kept: Vec<_> = std::env::split_paths(&value)
            .filter(|p| !p.starts_with(image))
            .collect();
        if kept.len() == std::env::split_paths(&value).count() {
            continue;
        }
        let rest = std::env::join_paths(kept.iter().filter(|p| !p.as_os_str().is_empty())).ok();
        changes.push((name, rest.filter(|r| !r.is_empty())));
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(env: &[(&str, &str)], image: Option<&str>) -> Vec<(String, Option<String>)> {
        let env = env
            .iter()
            .map(|(n, v)| (OsString::from(n), OsString::from(v)));
        let text = |s: OsString| s.into_string().unwrap();
        outside(env, image.map(OsStr::new))
            .into_iter()
            .map(|(n, v)| (text(n), v.map(text)))
            .collect()
    }

    #[test]
    fn other_programs_do_not_get_the_libraries_of_an_image() {
        let env = [
            ("PATH", "/tmp/.mount_p/usr/bin:/usr/bin:/bin"),
            ("LD_LIBRARY_PATH", "/tmp/.mount_p/usr/lib/:"),
            ("GDK_PIXBUF_MODULE_FILE", "/tmp/.mount_p/loaders.cache"),
            ("APPIMAGE", "/home/u/Postrider.AppImage"),
            ("HOME", "/home/u"),
            ("HTTP_PROXY", "http://proxy.example:80"),
            ("OTHER", "/tmp/.mount_pq/usr"),
        ];
        let expected = [
            ("PATH", Some("/usr/bin:/bin")),
            ("LD_LIBRARY_PATH", None),
            ("GDK_PIXBUF_MODULE_FILE", None),
            ("APPIMAGE", None),
        ];
        let expected: Vec<_> = expected
            .iter()
            .map(|(n, v)| (n.to_string(), v.map(str::to_owned)))
            .collect();
        assert_eq!(changes(&env, Some("/tmp/.mount_p")), expected);
        assert_eq!(changes(&env, None), [], "installed programs change nothing");
    }
}
