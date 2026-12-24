//! Showing pages and files with the programs the user has chosen for them.
//!
//! No shell and no command line is involved, so nothing in an address or a file name can be taken
//! for an option.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

use pr_types::{Error, Result};
use std::path::Path;
use tauri::AppHandle;
use url::Url;

/// The engine has checked the address already. This is checked again because other schemes start
/// programs: `file:`, `smb:`, `ms-msdt:` and whatever else is installed.
pub async fn url(app: &AppHandle, url: &str) -> Result<()> {
    os::url(app, web_address(url)?).await
}

pub async fn file(app: &AppHandle, path: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(Error::invalid("Not a complete path"));
    }
    os::file(app, path.to_owned()).await
}

fn web_address(url: &str) -> Result<Url> {
    let refuse = || Error::invalid("Only web pages can be opened in the browser");
    let url = Url::parse(url).map_err(|_| refuse())?;
    (matches!(url.scheme(), "http" | "https") && url.has_host())
        .then_some(url)
        .ok_or_else(refuse)
}

fn no_program() -> Error {
    Error::not_found("No program is set up to open this")
}

fn failed() -> Error {
    Error::internal("The program for this could not be started")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_pages_go_to_the_browser() {
        for fine in [
            "https://example.org/a?b=c#d",
            "http://127.0.0.1:8080/",
            "HTTPS://EXAMPLE.ORG",
        ] {
            assert!(web_address(fine).is_ok(), "{fine}");
        }
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "smb://host/share",
            "--help",
            "",
            "ms-msdt:/id",
            "ftp://a/",
            "https:",
            "mailto:a@b.example",
            "/tmp/a",
            "data:text/html,a",
        ] {
            assert!(web_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_is_opened_begins_with_the_scheme() {
        assert!(
            web_address("  https://example.org/ -x")
                .unwrap()
                .as_str()
                .starts_with("https://")
        );
        assert_eq!(
            web_address("https:example.org/\"'`$(id)").unwrap().as_str(),
            "https://example.org/%22'%60$(id)"
        );
    }
}
