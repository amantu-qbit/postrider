//! Light or dark: what the user has chosen, or what the desktop says.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod native;

#[cfg(target_os = "linux")]
pub use linux::{apply, fill, is_dark, watch};
#[cfg(not(target_os = "linux"))]
pub use native::{apply, is_dark, watch};

use tauri::webview::Color;

/// The ground colour of the interface, shown until it has painted for the first time.
pub fn ground(dark: bool) -> Color {
    if dark {
        Color(0x0e, 0x13, 0x11, 0xff)
    } else {
        Color(0xee, 0xf2, 0xf0, 0xff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ground_is_that_of_the_interface() {
        let hex = |c: Color| format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2);
        let css =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ui/src/app.css"))
                .unwrap();
        for colour in [hex(ground(false)), hex(ground(true))] {
            assert!(
                css.contains(&colour),
                "{colour} is not in ui/src/app.css any more"
            );
        }
    }
}
