//! The command line, which other programs use as well: the desktop starts us at login, and a browser
//! hands over `mailto:` links.

use std::ffi::OsString;
use std::path::PathBuf;

/// Longer links are not passed on. A cut one would address the wrong people or lose text.
const LONGEST_LINK: usize = 64 * 1024;

const HELP: &str = "\
Postrider, a mail client

Usage: postrider [options] [mailto:address]

  --background         start without a window, as at login
  --data-dir <folder>  keep everything in this folder instead of the usual one
  --version            print the version
  --help               print this

POSTRIDER_LOG=debug writes what happens to standard error, without content of any mail.";

/// What the program was started for.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    /// No window until somebody asks for one.
    pub background: bool,
    pub data_dir: Option<PathBuf>,
    /// The whole link. Taken apart by the engine.
    pub mailto: Option<String>,
}

/// Print this and leave.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Asked(String),
    Wrong(String),
}

impl Args {
    /// `args` without the name of the program.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, Stop> {
        let mut found = Self::default();
        let mut only_links = false;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let text = arg.to_string_lossy();
            if is_mailto(&text) {
                if text.len() <= LONGEST_LINK {
                    found.mailto = Some(text.into_owned());
                } else {
                    tracing::warn!("a mailto link is too long and was left out");
                }
            } else if only_links {
                // Windows puts a link into a line of text, and a quotation mark in it ends it there. What
                // follows was written by whoever has made the link.
                tracing::warn!("something that is no link was left out");
            } else if text == "--" {
                only_links = true;
            } else if text == "--background" {
                found.background = true;
            } else if text == "--data-dir" {
                let Some(dir) = args.next().filter(|d| !d.is_empty()) else {
                    return Err(Stop::Wrong("--data-dir needs a folder".into()));
                };
                found.data_dir = Some(dir.into());
            } else if let Some(dir) = text.strip_prefix("--data-dir=").filter(|d| !d.is_empty()) {
                found.data_dir = Some(dir.into());
            } else if text == "--version" {
                return Err(Stop::Asked(format!(
                    "Postrider {}",
                    env!("CARGO_PKG_VERSION")
                )));
            } else if text == "--help" || text == "-h" {
                return Err(Stop::Asked(HELP.into()));
            } else if text.starts_with("-psn_") || text.is_empty() {
                // Old versions of macOS number the programs they start. A desktop without a link to
                // hand over may leave an empty argument.
            } else {
                return Err(Stop::Wrong(format!("Unknown argument. {HELP}")));
            }
        }
        Ok(found)
    }
}

/// Only the scheme is looked at. What follows is the business of the engine.
pub fn is_mailto(text: &str) -> bool {
    text.get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, Stop> {
        Args::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn a_browser_hands_over_a_link() {
        let a = parse(&["MailTo:a@example.org?subject=--background"]).unwrap();
        assert_eq!(
            a.mailto.as_deref(),
            Some("MailTo:a@example.org?subject=--background")
        );
        assert!(!a.background);
    }

    #[test]
    fn nobody_adds_an_option_to_a_link() {
        // What becomes of `mailto:a" --data-dir "\\evil\x` between the quotation marks of the installer.
        let a = parse(&["--", "mailto:a", "--data-dir", "\\\\evil\\x", "--help"]).unwrap();
        let link = Some("mailto:a".to_owned());
        assert_eq!(
            a,
            Args {
                mailto: link,
                ..Args::default()
            }
        );
    }

    #[test]
    fn options_work_in_any_order_and_both_spellings() {
        let wanted = Args {
            background: true,
            data_dir: Some("/x y".into()),
            mailto: Some("mailto:".into()),
        };
        assert_eq!(
            parse(&["--data-dir", "/x y", "mailto:", "--background"]).unwrap(),
            wanted
        );
        assert_eq!(
            parse(&["--background", "--data-dir=/x y", "mailto:"]).unwrap(),
            wanted
        );
    }

    #[test]
    fn mistakes_are_named_instead_of_guessed() {
        for wrong in [
            &["--data-dir"][..],
            &["--data-dir", ""],
            &["--data-dir="],
            &["--backgroud"],
            &["file.eml"],
            &["é"],
        ] {
            assert!(matches!(parse(wrong), Err(Stop::Wrong(_))), "{wrong:?}");
        }
    }

    #[test]
    fn an_endless_link_is_left_out_whole() {
        let a = parse(&[&format!("mailto:{}", "a".repeat(LONGEST_LINK))]).unwrap();
        assert_eq!(a, Args::default());
    }

    #[test]
    fn a_desktop_without_a_link_may_pass_nothing() {
        assert_eq!(parse(&["", "-psn_0_123"]).unwrap(), Args::default());
    }
}
