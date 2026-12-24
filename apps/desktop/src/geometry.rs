//! Where the window was. This is the only thing the shell remembers by itself.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// The interface is made for 720 pixels and more.
pub const SMALLEST: (f64, f64) = (720.0, 480.0);
const USUAL: (f64, f64) = (1240.0, 820.0);
/// Sizes in which everything can be shown, in percent.
pub const ZOOM: std::ops::RangeInclusive<u32> = 50..=200;
const FULL_SIZE: u32 = 100;
/// So much of the title bar has to be on a screen that one can take hold of it.
const GRIP: (f64, f64) = (120.0, 24.0);

/// Of the window when it is not maximised, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub width: f64,
    pub height: f64,
    /// Unknown on Wayland, where a program does not learn where its windows are.
    #[serde(default)]
    pub position: Option<(f64, f64)>,
    #[serde(default)]
    pub maximized: bool,
    /// Size of what is in the window, in percent. Kept here and not with the settings, because the screen that
    /// asks for the passphrase has to be legible, too.
    #[serde(default = "full_size")]
    pub zoom: u32,
}

const fn full_size() -> u32 {
    FULL_SIZE
}

/// A screen, or the part of it that panels leave free. In logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            width: USUAL.0,
            height: USUAL.1,
            position: None,
            maximized: false,
            zoom: FULL_SIZE,
        }
    }
}

impl Geometry {
    /// What was stored, or the usual size if that is missing or damaged.
    pub fn load(file: &Path) -> Self {
        let stored = std::fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Self>(&b).ok());
        let mut known = stored.filter(Self::is_sane).unwrap_or_default();
        known.zoom = known.zoom.clamp(*ZOOM.start(), *ZOOM.end());
        known
    }

    /// Not worth an error: the worst case is a window in its usual place.
    pub fn save(&self, file: &Path) {
        let new = file.with_extension("new");
        let written = serde_json::to_vec(self)
            .map_err(std::io::Error::from)
            .and_then(|text| std::fs::write(&new, text))
            .and_then(|()| std::fs::rename(&new, file));
        if let Err(e) = written {
            tracing::warn!(kind = ?e.kind(), "the place of the window cannot be remembered");
        }
    }

    fn is_sane(&self) -> bool {
        let fine = |v: f64| v.is_finite() && v.abs() <= 65_536.0;
        fine(self.width)
            && fine(self.height)
            && self.position.is_none_or(|(x, y)| fine(x) && fine(y))
    }

    /// Make it fit the screens that are there now. The one it was on may be gone.
    pub fn fitted(mut self, screens: &[Area]) -> Self {
        let on = |a: &Area, (x, y): (f64, f64), width: f64| {
            let across = (x + width).min(a.x + a.width) - x.max(a.x);
            let down = (y + GRIP.1).min(a.y + a.height) - y.max(a.y);
            across >= GRIP.0 && down >= GRIP.1
        };
        let home = self
            .position
            .and_then(|p| screens.iter().find(|a| on(a, p, self.width)));
        if home.is_none() {
            self.position = None;
        }
        if let Some(screen) = home.or(screens.first()) {
            self.width = self.width.min(screen.width);
            self.height = self.height.min(screen.height);
        }
        self.width = self.width.max(SMALLEST.0);
        self.height = self.height.max(SMALLEST.1);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    const LEFT: Area = Area {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1080.0,
    };
    const RIGHT: Area = Area {
        x: 1920.0,
        y: 0.0,
        width: 1280.0,
        height: 720.0,
    };

    fn at(x: f64, y: f64) -> Geometry {
        Geometry {
            position: Some((x, y)),
            ..Geometry::default()
        }
    }

    #[test]
    fn remembers_what_it_was_told() {
        let tmp = TempDir::new("geometry");
        let file = tmp.path().join("window.json");
        let g = Geometry {
            width: 900.0,
            height: 700.5,
            position: Some((-10.0, 30.0)),
            maximized: true,
            zoom: 125,
        };
        g.save(&file);
        assert_eq!(Geometry::load(&file), g);
        g.save(&file);
        assert_eq!(
            std::fs::read_dir(tmp.path()).unwrap().count(),
            1,
            "no leftovers"
        );
    }

    #[test]
    fn a_damaged_file_means_the_usual_place() {
        let tmp = TempDir::new("damaged");
        let file = tmp.path().join("window.json");
        assert_eq!(Geometry::load(&file), Geometry::default());
        for text in [
            "",
            "{",
            "[]",
            r#"{"width":1e999,"height":1}"#,
            r#"{"width":1e300,"height":500}"#,
            r#"{"width":"9","height":9}"#,
        ] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(Geometry::load(&file), Geometry::default(), "{text}");
        }
    }

    #[test]
    fn a_window_on_a_screen_that_is_gone_comes_back() {
        assert_eq!(
            at(2000.0, 50.0).fitted(&[LEFT, RIGHT]).position,
            Some((2000.0, 50.0))
        );
        assert_eq!(at(2000.0, 50.0).fitted(&[LEFT]).position, None);
        assert_eq!(
            at(-1200.0, 10.0).fitted(&[LEFT]).position,
            None,
            "only 40 pixels are left to grab"
        );
        assert_eq!(
            at(-1000.0, 10.0).fitted(&[LEFT]).position,
            Some((-1000.0, 10.0)),
            "half outside is a choice"
        );
        assert_eq!(
            at(10.0, -200.0).fitted(&[LEFT]).position,
            None,
            "the title bar is out of reach"
        );
        assert_eq!(at(10.0, 1070.0).fitted(&[LEFT]).position, None);
    }

    #[test]
    fn the_size_fits_the_screen_and_the_interface() {
        let big = Geometry {
            width: 5000.0,
            height: 3000.0,
            ..at(1950.0, 0.0)
        };
        let g = big.fitted(&[LEFT, RIGHT]);
        assert_eq!(
            (g.width, g.height),
            (1280.0, 720.0),
            "the screen it is on, which is not the first one"
        );
        let g = Geometry {
            width: 0.0,
            height: -5.0,
            ..Geometry::default()
        }
        .fitted(&[]);
        assert_eq!((g.width, g.height), SMALLEST);
    }
}
