//! What the webview may do beyond what its builder can be told. The builder is in `window`.

#[cfg(target_os = "linux")]
mod contexts;
#[cfg(target_os = "linux")]
mod drags;
#[cfg(target_os = "linux")]
pub mod environment;
#[cfg(target_os = "linux")]
mod features;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod menu;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use contexts::ForgetContexts;
#[cfg(target_os = "linux")]
pub use drags::is_own_drag;
#[cfg(target_os = "linux")]
pub use linux::{prepare, renew};
#[cfg(target_os = "macos")]
pub use macos::{prepare, take_copy};
#[cfg(windows)]
pub use windows::prepare;

use url::Url;

/// Whether the link that was just followed was meant to be copied. Only macOS needs this detour.
#[cfg(not(target_os = "macos"))]
pub const fn take_copy() -> bool {
    false
}

/// Elsewhere there is no public way to end the process of the page.
#[cfg(not(target_os = "linux"))]
pub fn renew(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    window.reload()
}

/// Whether something from our own page is being dropped. Elsewhere there is no way to know.
#[cfg(not(target_os = "linux"))]
pub const fn is_own_drag() -> bool {
    false
}

/// What the webview reports. On macOS all of it takes other ways, see `macos`.
#[cfg_attr(target_os = "macos", expect(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// A link in a message was chosen from the context menu or tried to open a window.
    Follow(String),
    CopyLink(String),
    /// The process that shows the page has crashed.
    Crashed,
}

/// Links in messages have addresses that lead nowhere. The interface knows what is behind them.
pub fn is_mail_link(href: &str) -> bool {
    href.strip_prefix("pr-link:").is_some_and(|rest| {
        rest.len() <= 40 && rest.bytes().all(|b| b.is_ascii_digit() || b == b'/')
    })
}

/// Our own page, and the frames in it that have no address of their own. Nothing else is ever loaded.
pub fn is_ours(url: &Url) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => {
            cfg!(windows) && url.host_str() == Some("tauri.localhost") && url.port().is_none()
        }
        "about" => matches!(url.path(), "blank" | "srcdoc"),
        _ => false,
    }
}

/// What stays of a menu from which entries are taken: `None` is a line between groups, `Some(true)` an
/// entry that stays. A line stays only between two of those, and only one.
fn thin_out(menu: &[Option<bool>]) -> Vec<bool> {
    let mut stays: Vec<bool> = menu.iter().map(|entry| *entry == Some(true)).collect();
    let mut above = false;
    let mut line = None;
    for (i, entry) in menu.iter().enumerate() {
        match entry {
            None if above && line.is_none() => line = Some(i),
            Some(true) => {
                above = true;
                if let Some(line) = line.take() {
                    stays[line] = true;
                }
            }
            _ => {}
        }
    }
    stays
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_stay_only_between_entries() {
        // A capital letter stays, a small one goes, a dash is a line.
        let left = |menu: &str| -> String {
            let entries: Vec<_> = menu
                .chars()
                .map(|c| (c != '-').then_some(c.is_uppercase()))
                .collect();
            let stays = thin_out(&entries);
            assert_eq!(stays.len(), entries.len());
            menu.chars()
                .zip(stays)
                .filter_map(|(c, stays)| stays.then_some(c))
                .collect()
        };
        for (before, after) in [
            ("", ""),
            ("-", ""),
            ("a-b", ""),
            ("A-B", "A-B"),
            ("-A-", "A"),
            ("A--B", "A-B"),
            ("A-b-C", "A-C"),
            ("a-B-c-D-e", "B-D"),
            ("Ab-c-dE-f-", "A-E"),
        ] {
            assert_eq!(left(before), after, "{before}");
        }
    }

    #[test]
    fn only_our_own_page_is_loaded() {
        let ours = |s: &str| is_ours(&Url::parse(s).unwrap());
        assert!(ours("about:srcdoc") && ours("about:blank"));
        assert!(ours("tauri://localhost/index.html"));
        for bad in [
            "tauri://localhost.evil.example/",
            "tauri://other/",
            "https://localhost/",
            "http://ipc.localhost/",
            "mail://localhost/part/1/1",
            "file:///etc/passwd",
            "data:text/html,x",
            "blob:tauri://localhost/1",
            "javascript:1",
            "about:memory",
            "ftp://a/",
        ] {
            assert!(!ours(bad), "{bad}");
        }
        assert_eq!(ours("http://tauri.localhost/"), cfg!(windows));
        assert!(!ours("http://tauri.localhost:8080/"));
    }

    #[test]
    fn links_of_messages_are_numbers() {
        assert!(is_mail_link("pr-link:12/0"));
        for bad in [
            "pr-link:12/0?x",
            "http://pr-link:1/2",
            "pr-link:javascript",
            "PR-LINK:1/2",
            "",
        ] {
            assert!(!is_mail_link(bad), "{bad}");
        }
        assert!(!is_mail_link(&format!("pr-link:{}", "1".repeat(100))));
    }
}
