//! Starting with the desktop, without a window.
//!
//! The settings of the program decide, not what is found on the system: an entry the user has
//! removed there comes back only when the switch in the settings is turned again, or at the next
//! start if it is still on.

use crate::dirs::Dirs;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

/// Make the system do what the setting says. Reads before it writes, so it can be called at any time.
pub fn set(dirs: &Dirs, on: bool) {
    let command = Command::ours(dirs);
    let done = if on {
        os::add(&command)
    } else {
        os::remove(&command)
    };
    if let Err(e) = done {
        tracing::warn!(kind = ?e.kind(), on, "starting at login could not be set");
    }
}

struct Command {
    /// Installations with different data folders have entries of their own.
    name: String,
    program: PathBuf,
    arguments: Vec<OsString>,
}

impl Command {
    fn ours(dirs: &Dirs) -> Self {
        // The program inside an AppImage has another path at every start.
        #[cfg(target_os = "linux")]
        let image = crate::image::ours().map(|i| i.file.clone());
        #[cfg(not(target_os = "linux"))]
        let image = None;
        let mut arguments = vec![OsString::from("--background")];
        let mut name = crate::NAME.to_owned();
        if dirs.chosen {
            arguments.extend(["--data-dir".into(), dirs.data.clone().into()]);
            name = format!("{name}-{}", dirs.tag);
        }
        Self {
            name,
            program: image
                .or_else(|| std::env::current_exe().ok())
                .unwrap_or_default(),
            arguments,
        }
    }
}

/// Only if it is different, so that nothing that watches the file wakes up.
#[cfg(unix)]
fn write(file: &std::path::Path, text: &str) -> io::Result<()> {
    if std::fs::read(file).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(());
    }
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(file, text)
}

#[cfg(unix)]
fn remove(file: &std::path::Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(target_os = "linux")]
mod os {
    //! `~/.config/autostart`, by the specification of freedesktop.org.
    use super::{Command, io};
    use std::ffi::OsStr;
    use std::path::PathBuf;

    pub fn add(c: &Command) -> io::Result<()> {
        super::write(&file(c)?, &entry(c)?)
    }

    pub fn remove(c: &Command) -> io::Result<()> {
        super::remove(&file(c)?)
    }

    fn file(c: &Command) -> io::Result<PathBuf> {
        let config = ::dirs::config_dir().ok_or(io::ErrorKind::NotFound)?;
        // Not the name of the entry in the menu: that is what tools of the desktop call their copy of
        // it when the user adds the program there, and it is not ours to remove.
        Ok(config
            .join("autostart")
            .join(format!("{}-background.desktop", c.name)))
    }

    pub(super) fn entry(c: &Command) -> io::Result<String> {
        let words =
            std::iter::once(c.program.as_os_str()).chain(c.arguments.iter().map(|a| a.as_os_str()));
        let line = words
            .map(quote)
            .collect::<Option<Vec<_>>>()
            .ok_or(io::ErrorKind::InvalidFilename)?
            .join(" ");
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName={}\nComment=Receive mail in the background\nExec={line}\n\
             Icon=postrider\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            crate::NAME
        ))
    }

    /// First the rules for `Exec`, then those for any text in such a file.
    fn quote(word: &OsStr) -> Option<String> {
        let word = word
            .to_str()
            .filter(|w| !w.is_empty() && !w.contains(['\n', '\r']))?;
        let mut out = String::with_capacity(word.len() + 2);
        out.push('"');
        for c in word.chars() {
            match c {
                '"' | '`' | '$' => out.extend(['\\', '\\', c]),
                '\\' => out.push_str(r"\\\\"),
                '%' => out.push_str("%%"),
                c => out.push(c),
            }
        }
        out.push('"');
        Some(out)
    }
}

#[cfg(target_os = "macos")]
mod os {
    //! A LaunchAgent.
    use super::{Command, io};
    use std::path::PathBuf;

    pub fn add(c: &Command) -> io::Result<()> {
        let words =
            std::iter::once(c.program.as_os_str()).chain(c.arguments.iter().map(|a| a.as_os_str()));
        let words: String = words
            .map(|w| format!("<string>{}</string>", escape(&w.to_string_lossy())))
            .collect();
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\
             <key>Label</key><string>{}</string><key>ProgramArguments</key><array>{words}</array>\
             <key>RunAtLoad</key><true/><key>ProcessType</key><string>Interactive</string></dict></plist>\n",
            escape(&label(c))
        );
        super::write(&file(c)?, &text)
    }

    pub fn remove(c: &Command) -> io::Result<()> {
        super::remove(&file(c)?)
    }

    fn label(c: &Command) -> String {
        format!("org.postrider.{}", c.name)
    }

    fn file(c: &Command) -> io::Result<PathBuf> {
        let home = ::dirs::home_dir().ok_or(io::ErrorKind::NotFound)?;
        Ok(home
            .join("Library/LaunchAgents")
            .join(format!("{}.plist", label(c))))
    }

    fn escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
}

#[cfg(windows)]
mod os {
    //! The `Run` key of the user.
    use super::{Command, io};
    use windows_registry::CURRENT_USER;

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn add(c: &Command) -> io::Result<()> {
        // A Windows path cannot contain a quotation mark, and none of ours ends with a backslash.
        let words =
            std::iter::once(c.program.as_os_str()).chain(c.arguments.iter().map(|a| a.as_os_str()));
        let line = words
            .map(|w| format!("\"{}\"", w.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        let key = CURRENT_USER.create(KEY).map_err(io::Error::other)?;
        if key.get_string(&c.name).is_ok_and(|old| old == line) {
            return Ok(());
        }
        key.set_string(&c.name, &line).map_err(io::Error::other)
    }

    pub fn remove(c: &Command) -> io::Result<()> {
        let key = CURRENT_USER.create(KEY).map_err(io::Error::other)?;
        match key.get_string(&c.name) {
            Ok(_) => key.remove_value(&c.name).map_err(io::Error::other),
            Err(_) => Ok(()),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// What GLib makes of the line is what counts.
    fn read_back(program: &str, folder: &str) -> Vec<String> {
        let c = Command {
            name: "x".into(),
            program: program.into(),
            arguments: vec!["--data-dir".into(), folder.into()],
        };
        let file = glib::KeyFile::new();
        file.load_from_data(&os::entry(&c).unwrap(), glib::KeyFileFlags::NONE)
            .unwrap();
        let line = file.string("Desktop Entry", "Exec").unwrap();
        glib::shell_parse_argv(line.replace("%%", "%"))
            .unwrap()
            .into_iter()
            .map(|w| w.into_string().unwrap())
            .collect()
    }

    #[test]
    fn any_folder_name_survives_the_entry() {
        for folder in [
            "/home/ada/mail",
            "/with space/ä",
            r#"/a"b/c'd"#,
            r"/back\slash/",
            "/$HOME/`id`",
            "/100%u/%f",
            "/;&|<>*?#~",
        ] {
            assert_eq!(
                read_back("/opt/a b/postrider", folder),
                ["/opt/a b/postrider", "--data-dir", folder]
            );
        }
    }

    #[test]
    fn a_name_that_would_end_the_line_is_refused() {
        let c = Command {
            name: "x".into(),
            program: "/a\nTerminal=true".into(),
            arguments: Vec::new(),
        };
        assert!(os::entry(&c).is_err());
    }
}
