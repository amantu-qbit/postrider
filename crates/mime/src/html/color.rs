//! What the colours of a message say about the background it needs.

/// How a colour gets along with the theme of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    /// The default on white paper. Can be left out, and has to be on dark paper.
    Neutral,
    /// Readable on light and on dark paper.
    Safe,
    /// Chosen for a certain background.
    Designed,
}

type Rgba = (u8, u8, u8, f32);

/// The text and background of the dark theme are close to these.
const DARK: f32 = 0.013;

/// What clients write next to every link, without anybody having chosen it.
const LINKS: [(u8, u8, u8); 6] = [
    (0x00, 0x00, 0xff),
    (0x00, 0x00, 0xee),
    (0x11, 0x55, 0xcc),
    (0x05, 0x63, 0xc1),
    (0x95, 0x4f, 0x72),
    (0x80, 0x00, 0x80),
];

fn luminance((r, g, b, _): Rgba) -> f32 {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// The colour of text. The usual ones of links are up to the app, but the same blue anywhere else
/// means something: "my answers in blue".
pub(crate) fn of_text(c: Rgba, in_link: bool) -> Look {
    let (r, g, b, alpha) = c;
    if alpha < 0.1 {
        return Look::Safe;
    }
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if (max <= 0x44 && max - min <= 0x10) || (in_link && LINKS.contains(&(r, g, b))) {
        return Look::Neutral;
    }
    let l = luminance(c);
    let on_white = 1.05 / (l + 0.05);
    let on_dark = (l + 0.05) / (DARK + 0.05);
    if on_white >= 2.6 && on_dark >= 2.6 {
        Look::Safe
    } else if in_link {
        Look::Neutral
    } else {
        Look::Designed
    }
}

pub(crate) fn of_background((r, g, b, alpha): Rgba) -> Look {
    if alpha <= 0.0 {
        Look::Safe
    } else if r.min(g).min(b) >= 0xfa {
        Look::Neutral
    } else {
        Look::Designed
    }
}

/// From the arguments of `rgb()`; the flag marks percentages.
pub(crate) fn from_rgb(args: &[(f32, bool)]) -> Option<Rgba> {
    let channel = |&(v, percent): &(f32, bool)| {
        let v = if percent { v * 255.0 } else { v };
        v.round().clamp(0.0, 255.0) as u8
    };
    let [r, g, b, alpha @ ..] = args else {
        return None;
    };
    Some((
        channel(r),
        channel(g),
        channel(b),
        alpha.first().map_or(1.0, |a| a.0),
    ))
}

/// From the arguments of `hsl()`.
pub(crate) fn from_hsl(args: &[(f32, bool)]) -> Option<Rgba> {
    let [(h, false), (s, true), (l, true), alpha @ ..] = args else {
        return None;
    };
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let a = s * l.min(1.0 - l);
    let channel = |n: f32| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        let v = l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        (v * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Some((
        channel(0.0),
        channel(8.0),
        channel(4.0),
        alpha.first().map_or(1.0, |a| a.0),
    ))
}

/// Parses the value of a `color` or `bgcolor` attribute into something that is also valid there.
/// Old mail often leaves out the `#`.
pub(crate) fn attribute(value: &str) -> Option<(String, Rgba)> {
    let value = value.trim();
    if let Ok((r, g, b)) = cssparser::color::parse_named_color(value) {
        return Some((value.to_ascii_lowercase(), (r, g, b, 1.0)));
    }
    let hex = value.strip_prefix('#').unwrap_or(value);
    if !matches!(hex.len(), 3 | 6) {
        return None;
    }
    let rgba = cssparser::color::parse_hash_color(hex.as_bytes()).ok()?;
    Some((format!("#{hex}"), rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_colours() {
        for (c, look) in [
            ((0, 0, 0), Look::Neutral),
            ((0x33, 0x33, 0x33), Look::Neutral),
            ((0x77, 0x77, 0x77), Look::Safe),
            ((0xff, 0, 0), Look::Safe),
            ((0, 0x80, 0), Look::Safe),
            ((0x1f, 0x49, 0x7d), Look::Designed),
            ((0xff, 0xff, 0xff), Look::Designed),
            ((0xff, 0xff, 0), Look::Designed),
        ] {
            assert_eq!(of_text((c.0, c.1, c.2, 1.0), false), look, "{c:?}");
        }
        assert_eq!(of_text((255, 255, 255, 0.0), false), Look::Safe);
        for blue in [
            (0, 0, 0xff, 1.0),
            (0x11, 0x55, 0xcc, 1.0),
            (0x05, 0x63, 0xc1, 1.0),
        ] {
            assert_eq!(of_text(blue, true), Look::Neutral);
            assert_ne!(of_text(blue, false), Look::Neutral);
        }
        assert_eq!(of_text((0xff, 0, 0, 1.0), true), Look::Safe);
    }

    #[test]
    fn functions_and_attributes() {
        assert_eq!(
            from_rgb(&[(255.0, false), (0.5, true), (300.0, false)]),
            Some((255, 128, 255, 1.0))
        );
        assert_eq!(from_rgb(&[(1.0, false)]), None);
        assert_eq!(
            from_hsl(&[(120.0, false), (1.0, true), (0.5, true)]),
            Some((0, 255, 0, 1.0))
        );
        assert_eq!(
            from_hsl(&[(210.0, false), (0.5, true), (0.25, true), (0.5, false)]),
            Some((32, 64, 96, 0.5))
        );
        assert_eq!(
            attribute(" FFFFFF ").map(|a| a.0).as_deref(),
            Some("#FFFFFF")
        );
        assert_eq!(attribute("Red").map(|a| a.0).as_deref(), Some("red"));
        assert!(
            attribute("url(x)").is_none()
                && attribute("#ffff").is_none()
                && attribute("").is_none()
        );
    }
}
