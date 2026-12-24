//! What single properties in a `style` attribute say, for decisions about the element.
//!
//! Nothing from here is written into a result. Where it reads unusual CSS differently than a
//! browser, a decision is worse, but nothing gets through.

/// Lengths above this can be seen, in CSS pixels. A point is a little more than one of them.
const VISIBLE: f32 = 1.5;

/// CSS pixels of a length in an absolute unit. `None` for those that depend on something else,
/// above all on the size of the type, which can be anything.
pub(crate) fn to_px(value: f32, unit: &str) -> Option<f32> {
    const INCH: f32 = 96.0;
    let is = |name: &str| unit.eq_ignore_ascii_case(name);
    let factor = if is("px") {
        1.0
    } else if is("pt") {
        INCH / 72.0
    } else if is("pc") {
        INCH / 6.0
    } else if is("in") {
        INCH
    } else if is("cm") {
        INCH / 2.54
    } else if is("mm") {
        INCH / 25.4
    } else if is("q") {
        INCH / 101.6
    } else {
        return None;
    };
    Some(value * factor)
}

/// Takes `12.5px` apart. The unit is empty if there is none.
fn number(value: &str) -> Option<(f32, &str)> {
    let value = value.trim();
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let sign = value.len() - digits.len();
    let end = digits
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(value.len(), |end| sign + end);
    let (number, unit) = value.split_at_checked(end)?;
    Some((number.parse().ok()?, unit.trim_start()))
}

/// The size of a picture in CSS pixels, from an attribute or a property. `None` if it depends on
/// the window or on the picture.
pub(crate) fn pixels(value: &str) -> Option<f32> {
    let (n, unit) = number(value)?;
    if n == 0.0 || unit.is_empty() {
        return Some(n);
    }
    // The type around it can have another size, but hardly one that makes a picture out of a dot.
    let is_relative = ["em", "rem", "ex", "ch"]
        .iter()
        .any(|u| unit.eq_ignore_ascii_case(u));
    if is_relative {
        return Some(n * 16.0);
    }
    to_px(n, unit)
}

/// What a style says about whether text can be seen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Sight {
    /// `display:none`. Nothing in the element is shown, whatever it says itself.
    pub gone: bool,
    /// From `visibility`, if it is there. An element inside can say something else.
    pub visible: Option<bool>,
    /// Whether the type is large enough, if the style decides that. This, too, can be different
    /// inside: many newsletters start with a size of 0 and set the real one where the text is.
    pub legible: Option<bool>,
}

/// What can be seen at some place in a document, as far as the elements around it decide that.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seen {
    gone: bool,
    visible: bool,
    legible: bool,
}

impl Default for Seen {
    fn default() -> Self {
        Self {
            gone: false,
            visible: true,
            legible: true,
        }
    }
}

impl Seen {
    /// The same inside of an element that says something about it.
    pub(crate) fn and(self, says: Sight) -> Self {
        Self {
            gone: self.gone || says.gone,
            visible: says.visible.unwrap_or(self.visible),
            legible: says.legible.unwrap_or(self.legible),
        }
    }

    /// There is not even a place where it would be.
    pub(crate) fn is_gone(self) -> bool {
        self.gone
    }

    pub(crate) fn pictures(self) -> bool {
        self.visible && !self.gone
    }

    pub(crate) fn text(self) -> bool {
        self.pictures() && self.legible
    }
}

/// What becomes of the white space in a text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Space {
    /// Any amount of it is one space.
    #[default]
    Joined,
    /// Only the line breaks stay.
    Lines,
    /// All of it stays.
    Kept,
}

/// The declarations that decide something here. As in a browser, the last one counts, unless
/// another one is `!important`.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Style<'a> {
    display: Option<&'a str>,
    visibility: Option<&'a str>,
    /// From `font-size` or `font`.
    size: Option<&'a str>,
    pub width: Option<&'a str>,
    pub height: Option<&'a str>,
    border_top: Option<&'a str>,
    border_bottom: Option<&'a str>,
    /// From `white-space` or `white-space-collapse`.
    space: Option<&'a str>,
}

impl<'a> Style<'a> {
    pub(crate) fn read(css: &'a str) -> Self {
        let mut style = Self::default();
        let mut important = 0u8;
        for declaration in declarations(css) {
            let Some((name, value)) = declaration.split_once(':') else {
                continue;
            };
            let name = name.trim();
            let is = |other: &str| name.eq_ignore_ascii_case(other);
            let (bit, place) = if is("display") {
                (1, &mut style.display)
            } else if is("visibility") {
                (2, &mut style.visibility)
            } else if is("font-size") || is("font") {
                (4, &mut style.size)
            } else if is("width") {
                (8, &mut style.width)
            } else if is("height") {
                (16, &mut style.height)
            } else if is("border-top") {
                (32, &mut style.border_top)
            } else if is("border-bottom") {
                (64, &mut style.border_bottom)
            } else if is("white-space") || is("white-space-collapse") {
                (128, &mut style.space)
            } else {
                continue;
            };
            let value = value.trim();
            let value = match value.rsplit_once('!') {
                Some((value, word)) if word.trim().eq_ignore_ascii_case("important") => {
                    important |= bit;
                    value.trim_end()
                }
                _ if important & bit != 0 => continue,
                _ => value,
            };
            *place = Some(if is("font") { size_in(value) } else { value });
        }
        style
    }

    pub(crate) fn sight(&self) -> Sight {
        let is = |value: Option<&str>, word: &str| {
            value.is_some_and(|value| value.eq_ignore_ascii_case(word))
        };
        let hidden = is(self.visibility, "hidden") || is(self.visibility, "collapse");
        Sight {
            gone: is(self.display, "none"),
            visible: match self.visibility {
                Some(_) if hidden => Some(false),
                Some(_) if is(self.visibility, "visible") => Some(true),
                _ => None,
            },
            legible: self.size.and_then(legible),
        }
    }

    /// Whether nothing of an element is shown, as long as those inside say nothing else.
    pub(crate) fn is_hidden(&self) -> bool {
        let sight = self.sight();
        sight.gone || sight.visible == Some(false)
    }

    /// What becomes of the white space inside, if the style decides that.
    pub(crate) fn space(&self) -> Option<Space> {
        let value = self.space?;
        let is = |words: &[&str]| words.iter().any(|w| value.eq_ignore_ascii_case(w));
        if is(&[
            "pre",
            "pre-wrap",
            "-moz-pre-wrap",
            "break-spaces",
            "preserve",
        ]) {
            Some(Space::Kept)
        } else if is(&["pre-line", "preserve-breaks"]) {
            Some(Space::Lines)
        } else if is(&["normal", "nowrap", "collapse", "initial"]) {
            Some(Space::Joined)
        } else {
            None
        }
    }

    /// Whether there is a line above the element, but not below it.
    pub(crate) fn has_line_above(&self) -> bool {
        let is_line = |border: Option<&str>| {
            border.is_some_and(|border| {
                !border.split_ascii_whitespace().any(|word| {
                    ["none", "hidden"]
                        .iter()
                        .any(|w| word.eq_ignore_ascii_case(w))
                        || number(word).is_some_and(|(n, _)| n == 0.0)
                })
            })
        };
        is_line(self.border_top) && !is_line(self.border_bottom)
    }
}

/// Splits a style at every semicolon that is not in quotes or brackets.
fn declarations(css: &str) -> impl Iterator<Item = &str> {
    let mut quote = None;
    let mut escaped = false;
    let mut depth = 0u32;
    css.split(move |c: char| {
        if std::mem::take(&mut escaped) {
            return false;
        }
        match (quote, c) {
            (None, ';') if depth == 0 => return true,
            (_, '\\') => escaped = true,
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth = depth.saturating_sub(1),
            (Some(q), _) if q == c => quote = None,
            _ => {}
        }
        false
    })
}

/// The size in the value of `font`, such as `bold 12px/1.5 Arial`. Numbers without a unit are a
/// weight, except 0.
fn size_in(font: &str) -> &str {
    font.split_ascii_whitespace()
        .map(|word| word.split('/').next().unwrap_or(word))
        .find(|word| {
            is_size_name(word) || number(word).is_some_and(|(n, unit)| n == 0.0 || !unit.is_empty())
        })
        .unwrap_or_default()
}

fn is_size_name(word: &str) -> bool {
    [
        "xx-small",
        "x-small",
        "small",
        "medium",
        "large",
        "x-large",
        "xx-large",
        "xxx-large",
    ]
    .iter()
    .any(|name| word.eq_ignore_ascii_case(name))
}

/// Whether type of this size can be read. `None` if that depends on the size around it.
fn legible(size: &str) -> Option<bool> {
    if is_size_name(size) {
        return Some(true);
    }
    let (n, unit) = number(size)?;
    let is = |name: &str| unit.eq_ignore_ascii_case(name);
    if n == 0.0 {
        Some(false)
    } else if is("rem") {
        Some(n > 0.1)
    } else if is("em") || is("ex") || is("ch") || is("%") {
        let of_parent = if is("%") { n / 100.0 } else { n };
        (0.0..=0.1).contains(&of_parent).then_some(false)
    } else {
        to_px(n, unit).filter(|px| *px > 0.0).map(|px| px > VISIBLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_is_not_invisible() {
        let size = |css: &str| Style::read(css).sight().legible;
        for css in [
            "font-size:0",
            "font-size:0px",
            "FONT-SIZE : 0.0PT !important",
            "font-size:1px",
            "font-size:1pt",
            "font-size:.05em",
            "font-size:5%",
            "font-size:0.05rem",
            "font:0/0 a",
            "font:0px/1 Arial",
            "font:bold 0 Arial",
            "font:700 1px/1px sans-serif",
            "font-size:12px;font-size:0",
            "font-size:0!important;font-size:12px",
        ] {
            assert_eq!(size(css), Some(false), "{css}");
        }
        for css in [
            "font-size:9px",
            "font-size:0.7in",
            "font-size:0.75rem",
            "font-size:X-Small",
            "font:italic 700 12px/0 Arial",
            "font:small-caps small Arial",
            "font-size:0;font-size:12px",
            "font-size:0;font-size:9pt !important;font-size:0",
        ] {
            assert_eq!(size(css), Some(true), "{css}");
        }
        for css in [
            "font-size:0.9em",
            "font-size:.8em",
            "font-size:80%",
            "font-size:smaller",
            "font-size:inherit",
            "font:inherit",
            "font-weight:0",
            "line-height:0",
            "font-size:-1px",
            "font-size:-1em",
            "font-size:",
            "",
        ] {
            assert_eq!(size(css), None, "{css}");
        }
    }

    #[test]
    fn the_last_declaration_counts() {
        let hidden = |css: &str| Style::read(css).is_hidden();
        for css in [
            "display:none",
            " Display : NONE ! Important ; color:red",
            "display:inline;display:none",
            "display:none!important;display:inline",
            "visibility:hidden",
            "visibility:collapse",
            "font-family:\"a;b\\\"\";display:none",
            "background:url(\")\\\"\");width:calc((1px));display:none",
            "color:red);display:none",
        ] {
            assert!(hidden(css), "{css}");
        }
        for css in [
            "display:none;display:inline",
            "visibility:hidden;visibility:visible",
            "display:none;display:block!important;display:none",
            "display:block",
            "x-display:none",
            "font-family:\"a;display:none;b\"",
            "font-family:'a\\';display:none;b'",
            "background:url(a;display:none;b)",
            "color:rgb(1;display:none",
            // Hidden in Outlook alone. This is how newsletters mark the button for all others.
            "mso-hide:all",
        ] {
            assert!(!hidden(css), "{css}");
        }
        let sight = Style::read("visibility:visible").sight();
        assert_eq!(sight.visible, Some(true));
        assert_eq!(Style::read("color:red").sight(), Sight::default());
    }

    #[test]
    fn elements_in_each_other() {
        let seen = |styles: &[&str]| {
            let all = styles.iter().map(|css| Style::read(css).sight());
            let seen = all.fold(Seen::default(), Seen::and);
            (seen.pictures(), seen.text())
        };
        for (styles, want) in [
            (&["color:red"][..], (true, true)),
            (&["display:none", "display:block"], (false, false)),
            (&["display:none", "visibility:visible"], (false, false)),
            (&["visibility:hidden", "font-size:9px"], (false, false)),
            (
                &["visibility:hidden", "", "visibility:visible"],
                (true, true),
            ),
            (&["font-size:0"], (true, false)),
            (&["font-size:0", "font-size:2em"], (true, false)),
            (&["font:0/0 a", "font-size:12px"], (true, true)),
        ] {
            assert_eq!(seen(styles), want, "{styles:?}");
        }
    }

    #[test]
    fn lengths_in_all_units() {
        for (value, px) in [
            ("600", 600.0),
            ("1px", 1.0),
            (" 0 ", 0.0),
            ("0%", 0.0),
            ("0.75pt", 1.0),
            ("1in", 96.0),
            ("2.54cm", 96.0),
            ("0.01in", 0.96),
            ("40Q", 37.795),
            ("0.05em", 0.8),
            ("-3px", -3.0),
        ] {
            let got = pixels(value).unwrap();
            assert!((got - px).abs() < 0.01, "{value}: {got}");
        }
        for value in ["auto", "50%", "10vw", "", "px", "-", ".", "1.2.3px"] {
            assert_eq!(pixels(value), None, "{value}");
        }
    }

    #[test]
    fn white_space() {
        let space = |css: &str| Style::read(css).space();
        for css in [
            "white-space:pre",
            "white-space: Pre-Wrap",
            "white-space-collapse:preserve",
        ] {
            assert_eq!(space(css), Some(Space::Kept), "{css}");
        }
        assert_eq!(space("white-space:pre-line"), Some(Space::Lines));
        assert_eq!(
            space("white-space:pre;white-space:nowrap"),
            Some(Space::Joined)
        );
        assert_eq!(
            space("white-space:pre!important;white-space:nowrap"),
            Some(Space::Kept)
        );
        for css in ["", "white-space:", "white-space:inherit", "display:pre"] {
            assert_eq!(space(css), None, "{css}");
        }
    }

    #[test]
    fn lines() {
        let line = |css: &str| Style::read(css).has_line_above();
        for css in [
            "border:none;border-top:solid #E1E1E1 1.0pt;padding:3.0pt 0in 0in 0in",
            "border-top:1px solid;border-bottom:none",
        ] {
            assert!(line(css), "{css}");
        }
        for css in [
            "border-top:none",
            "border-top:0 solid red",
            "border-top:0px",
            "border-top:1px solid;border-bottom:1px solid",
            "border:1px solid",
        ] {
            assert!(!line(css), "{css}");
        }
    }
}
