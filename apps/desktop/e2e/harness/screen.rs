//! The program as the user sees it: windows, mouse, keyboard.

use super::{Desk, until};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

impl Desk {
    /// The visible windows of the program, as X11 ids.
    pub fn windows(&self) -> Vec<String> {
        self.tool(
            "xdotool",
            &["search", "--onlyvisible", "--class", "postrider"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    /// Wait for the one with this title.
    #[track_caller]
    pub fn window(&self, title: &str) -> String {
        let pattern = format!("^{title}$");
        until(&format!("a window called {title}"), || {
            self.tool("xdotool", &["search", "--onlyvisible", "--name", &pattern])
                .lines()
                .last()
                .map(str::to_owned)
        })
    }

    /// The same for one that is going to be typed into. It has to have the keyboard, and its fields.
    #[track_caller]
    pub fn dialog(&self, title: &str) -> String {
        let window = self.window(title);
        until("the dialog to have the keyboard", || {
            (self.active_window() == window).then_some(())
        });
        self.settled();
        window
    }

    /// The whole screen as a number, to see whether anything has changed.
    fn sight(&self) -> String {
        self.tool("import", &["-window", "root", "-format", "%#", "info:"])
    }

    /// Wait until nothing moves any more. On a busy machine that can take seconds.
    #[track_caller]
    pub fn settled(&self) {
        let pause = std::time::Duration::from_millis(700);
        let mut before = String::new();
        until("the screen to come to rest", || {
            std::thread::sleep(pause);
            let now = self.sight();
            let rest = now == before;
            before = now;
            rest.then_some(())
        });
    }

    /// Until there is something in the window. The ground alone is one colour, and letters have edges
    /// in all shades.
    #[track_caller]
    pub fn painted(&self, window: &str) {
        until("the interface to be painted", || {
            let colours = self.tool("import", &["-window", window, "-format", "%k", "info:"]);
            (colours.trim().parse().unwrap_or(0) > 100).then_some(())
        });
    }

    /// Press keys that make something appear, and wait for it.
    #[track_caller]
    pub fn keys_that_show(&self, keys: &[&str]) {
        let before = self.sight();
        self.keys(keys);
        until("the keys to have an effect", || {
            (self.sight() != before).then_some(())
        });
        self.settled();
    }

    #[track_caller]
    pub fn no_window(&self) {
        until("the window to go", || {
            self.windows().is_empty().then_some(())
        });
    }

    /// As with the button in the title bar.
    pub fn close(&self, window: &str) {
        self.tool("wmctrl", &["-i", "-c", window]);
    }

    pub fn active_window(&self) -> String {
        self.tool("xdotool", &["getactivewindow"]).trim().to_owned()
    }

    /// Outer place and inner size: x, y, width, height.
    pub fn geometry(&self, window: &str) -> [i32; 4] {
        let text = self.tool("xdotool", &["getwindowgeometry", "--shell", window]);
        ["X=", "Y=", "WIDTH=", "HEIGHT="].map(|k| {
            text.lines()
                .find_map(|l| l.strip_prefix(k)?.parse().ok())
                .unwrap_or(-1)
        })
    }

    /// With keys as xdotool calls them, for example `ctrl+a`.
    pub fn keys(&self, keys: &[&str]) {
        self.tool("xdotool", &[&["key", "--clearmodifiers"], keys].concat());
    }

    /// Only what is on an American keyboard. For other letters xdotool has to change the keyboard
    /// first, and on a busy computer some of them get lost. See [`Self::paste`].
    #[track_caller]
    pub fn type_text(&self, text: &str) {
        assert!(text.is_ascii(), "{text} has to be pasted");
        self.tool("xdotool", &["type", "--delay", "20", text]);
    }

    /// Put any text where the keyboard is, from the clipboard.
    pub fn paste(&self, text: &str) {
        // It stays in the background to serve the text, so it must not hold on to our output.
        let mut clip = self
            .command("xclip")
            .args(["-selection", "clipboard"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut into = clip.stdin.take().unwrap();
        into.write_all(text.as_bytes()).unwrap();
        drop(into);
        assert!(clip.wait().unwrap().success());
        self.keys(&["ctrl+v"]);
    }

    /// 1 is the left button, 3 the right one.
    pub fn click_at(&self, window: &str, x: i32, y: i32, button: u8) {
        let (x, y, button) = (x.to_string(), y.to_string(), button.to_string());
        self.tool(
            "xdotool",
            &["mousemove", "--window", window, &x, &y, "click", &button],
        );
    }

    /// Press the left button at one place of the screen and let go at another. In steps, because
    /// programs decide by the movement what it means.
    pub fn drag(&self, from: (i32, i32), to: (i32, i32)) {
        let at = |step: i32| {
            let part = |a: i32, b: i32| (a + (b - a) * step / 12).to_string();
            (part(from.0, to.0), part(from.1, to.1))
        };
        let pause = std::time::Duration::from_millis(60);
        for step in 0..=12 {
            let (x, y) = at(step);
            self.tool("xdotool", &["mousemove", &x, &y]);
            std::thread::sleep(pause);
            if step == 0 {
                self.tool("xdotool", &["mousedown", "1"]);
                std::thread::sleep(pause);
            }
        }
        std::thread::sleep(pause * 5);
        self.tool("xdotool", &["mouseup", "1"]);
    }

    /// The whole screen.
    pub fn screenshot(&self, name: &str) -> PathBuf {
        let file = self.dir.join("shots").join(format!("{name}.png"));
        self.tool("import", &["-window", "root", file.to_str().unwrap()]);
        collect(&file);
        file
    }

    /// The colour in the middle of a picture's upper left area, as `#rrggbb`.
    pub fn colour_at(&self, picture: &Path, x: i32, y: i32) -> String {
        let at = format!("%[hex:p{{{x},{y}}}]");
        let hex = self.tool(
            "convert",
            &[picture.to_str().unwrap(), "-format", &at, "info:"],
        );
        format!(
            "#{}",
            hex.trim().get(..6).unwrap_or_default().to_ascii_lowercase()
        )
    }
}

pub fn collect(file: &Path) {
    if let Some(folder) = std::env::var_os("E2E_SHOTS") {
        let _ = std::fs::create_dir_all(&folder);
        let _ = std::fs::copy(file, Path::new(&folder).join(file.file_name().unwrap()));
    }
}

pub fn from_base64(text: &str) -> Vec<u8> {
    let digit = |b: u8| match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let (mut out, mut bits, mut n) = (Vec::new(), 0u32, 0);
    for d in text.bytes().filter_map(digit) {
        bits = bits << 6 | u32::from(d);
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    out
}
