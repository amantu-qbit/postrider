//! Cleaning attributes.

use super::color::{self, Look};
use super::css::{self, Css};
use super::style::{Sight, Space, Style, pixels};
use super::token::{Attr, Name};
use super::urls::{self, Links, Picture};
use crate::charset::truncate_str;
use crate::headers::field::is_reordering;
use crate::text::escape_into;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use url::Url;

/// What the cleaned HTML is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// Shown in a frame of its own, together with its style sheets. Links are numbered.
    Display,
    /// Shown in the composer, which is part of the app's own page.
    Editor,
    /// Sent.
    Wire,
}

/// Decides what a picture is replaced with.
pub(crate) trait Resolve {
    /// `invisible`: it takes no space, which only makes sense if loading it is the purpose.
    fn resolve(&mut self, src: &str, base: Option<&Url>, invisible: bool) -> Picture;
}

impl Resolve for urls::Pictures<'_> {
    fn resolve(&mut self, src: &str, base: Option<&Url>, invisible: bool) -> Picture {
        self.resolve(src, base, invisible)
    }
}

/// What the attributes say about the role of an element in a reply.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Marks {
    /// Contains an earlier message.
    pub quote: bool,
    /// Introduces one: "On ... wrote:".
    pub attribution: bool,
    /// An earlier message starts here, and nothing says where it ends.
    pub separator: bool,
    /// Has a line above it. Outlook puts the header of the original below such a line.
    pub ruled: bool,
    pub sight: Sight,
    /// What becomes of the white space inside, if the style says something about it.
    pub space: Option<Space>,
}

/// Classes around an earlier message.
const QUOTES: &[&str] = &[
    "gmail_quote",
    "gmail_quote_container",
    "yahoo_quoted",
    "protonmail_quote",
    "tutanota_quote",
    "zmail_extra",
    "front-blockquote",
    "clean_bq",
    "bloop_original_html",
];
/// Classes of the line that introduces it.
const ATTRIBUTIONS: &[&str] = &[
    "gmail_attr",
    "moz-cite-prefix",
    "airmail_on",
    "OutlookMessageHeader",
];
/// Ids of the element behind which it starts.
const SEPARATORS: &[&str] = &[
    "divRplyFwdMsg",
    "appendonsend",
    "mail-editor-reference-message-container",
];

/// Whether a class or an id is this one. When a message passes through the web pages of some
/// providers, all its names get something in front, once each time: `x_` from Outlook, and from
/// Yahoo something like `ydp1a2b3c4d`.
fn is_named(name: &str, known: &str) -> bool {
    let Some(prefix) = name.strip_suffix(known) else {
        return false;
    };
    let prefix = prefix.trim_start_matches("x_");
    let is_hash = |hash: &str| hash.len() <= 16 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    prefix.is_empty() || prefix.strip_prefix("ydp").is_some_and(is_hash)
}

fn is_one_of(name: &str, known: &[&str]) -> bool {
    known.iter().any(|known| is_named(name, known))
}

/// Cleaned attributes, shared by all elements that had the same ones.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct AttrSet {
    /// Written after the tag name as it is.
    pub html: String,
    /// The same without neutral colours, if there are any.
    pub themed: Option<String>,
    /// Where a link leads.
    pub link: Option<String>,
    /// `title` and `aria-label`, written like `html`. They are left out in links, where people
    /// read them to find out where the link leads.
    pub labels: String,
    pub alt: Option<String>,
    pub marks: Marks,
}

/// Cleans attributes, each different set of them once: real mail repeats itself a lot.
pub(crate) struct Attributes<'a, 'p> {
    pub purpose: Purpose,
    pub pictures: &'p mut dyn Resolve,
    /// From `<base>`.
    pub base: Option<Url>,
    /// Put in front of ids, so that they do not collide with those of the app or another message.
    pub id_prefix: String,
    /// Set 0 is empty.
    pub sets: Vec<AttrSet>,
    document_dir: Option<String>,
    known: HashMap<(Name, &'a str, bool), Option<u32>>,
    /// The element is a link or in one.
    pub in_link: bool,
    pub classes: HashSet<String>,
    /// There are colours that need the background the sender had in mind.
    pub designed: bool,
    /// Bytes in `sets`.
    total: usize,
}

/// Attributes kept of one document, in bytes. A long `<base>` in front of thousands of short links
/// would otherwise grow without limit.
const MAX_TOTAL: usize = 24 << 20;
/// What people write can contain whole pictures.
const MAX_WRITTEN: usize = 64 << 20;

/// The tag so far, with and without neutral colours.
#[derive(Default)]
struct Pair {
    full: String,
    themed: String,
    /// There is no theme for what is being written.
    single: bool,
}

pub(crate) fn write_attr(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    escape_into(out, value);
    out.push('"');
}

impl Pair {
    fn put(&mut self, name: &str, value: &str) {
        write_attr(&mut self.full, name, value);
        if !self.single {
            write_attr(&mut self.themed, name, value);
        }
    }
}

impl<'a, 'p> Attributes<'a, 'p> {
    pub(crate) fn new(purpose: Purpose, pictures: &'p mut dyn Resolve, id_prefix: String) -> Self {
        Self {
            purpose,
            pictures,
            base: None,
            id_prefix,
            sets: vec![AttrSet::default()],
            document_dir: None,
            known: HashMap::new(),
            in_link: false,
            classes: HashSet::new(),
            designed: false,
            total: 0,
        }
    }

    /// Whether some elements had to do without attributes.
    pub(crate) fn is_full(&self) -> bool {
        let max = if self.purpose == Purpose::Display {
            MAX_TOTAL
        } else {
            MAX_WRITTEN
        };
        self.total > max
    }

    /// Takes over the direction of the text from `<html>`.
    pub(crate) fn direction(&mut self, dir: Option<&str>) {
        if let Some(d) = dir.and_then(|d| simple("html", "dir", d.trim())) {
            self.document_dir = Some(d.into_owned());
        }
    }

    /// Returns the number of the cleaned set. `None` if the element has to go.
    pub(crate) fn number(&mut self, tag: Name, raw: &'a str, attrs: &[Attr<'a>]) -> Option<u32> {
        if attrs.is_empty() || self.is_full() {
            return Some(0);
        }
        let key = (tag, raw, self.in_link);
        if let Some(known) = self.known.get(&key) {
            return *known;
        }
        let number = self.clean(tag.as_str(), attrs).map(|set| {
            if set == AttrSet::default() {
                return 0;
            }
            let link = set.link.as_ref().map_or(0, String::len);
            let themed = set.themed.as_ref().map_or(0, String::len);
            self.total += size_of::<AttrSet>() + set.html.len() + set.labels.len() + themed + link;
            self.sets.push(set);
            u32::try_from(self.sets.len() - 1).unwrap_or(0)
        });
        self.known.insert(key, number);
        number
    }

    /// Cleans the attributes of one element. Those of `body` and `html` are made to work on the
    /// `<div>` that takes their place.
    pub(crate) fn clean(&mut self, tag: &str, attrs: &[Attr<'a>]) -> Option<AttrSet> {
        let display = self.purpose == Purpose::Display;
        let mut out = Pair {
            single: !display,
            ..Pair::default()
        };
        let mut set = AttrSet::default();
        let mut style = Css::default();
        // From attributes that only exist as CSS properties here.
        let mut extra = Pair::default();
        // Our own have to come first, or the sender's would replace them.
        let mut classes = String::from(if display && tag == "body" {
            "pr-body"
        } else {
            ""
        });
        let get = |name: &str| {
            attrs
                .iter()
                .find(|a| a.name.as_str() == name)
                .map(Attr::value)
        };

        if matches!(tag, "img" | "image") {
            match self.picture(&get) {
                Picture::Tracker => return None,
                Picture::Show(url) => out.put("src", &url),
                Picture::Proxied { shown, original } => {
                    out.put("src", &shown);
                    if !display {
                        out.put("data-src", &original);
                    }
                }
                Picture::Blocked(url) => {
                    append_word(&mut classes, "pr-blocked");
                    if !display {
                        out.put("data-src", &url);
                    }
                }
                Picture::Missing => {}
            }
        }

        for a in attrs {
            let name = a.name.as_str();
            if name.starts_with("on") {
                continue;
            }
            let value = a.value();
            let v = value.trim();
            match name {
                "style" => style = self.style(&value),
                "class" => self.class(&value, &mut classes, &mut set.marks),
                "id" => self.id("id", v, &mut out, &mut set.marks),
                "name" if tag == "a" => self.id("name", v, &mut out, &mut set.marks),
                "name" if tag == "map" => {
                    if let Some(name) = self.map_name(v) {
                        out.put("name", &name);
                    }
                }
                "usemap" if matches!(tag, "img" | "image") => {
                    if let Some(name) = v.strip_prefix('#').and_then(|n| self.map_name(n)) {
                        out.put("usemap", &format!("#{name}"));
                    }
                }
                "name" => set.marks.quote |= v == "quote" || v == "messageReplySection",
                "href" if matches!(tag, "a" | "area") => {
                    set.link = self.link(v, get("title"));
                }
                "background" => {
                    let picture = self.pictures.resolve(v, self.base.as_ref(), false);
                    if let Some(url) = picture.shown() {
                        let css = format!("background-image:url(\"{url}\")");
                        // Through the cleaner once more, which knows how to quote. The address is
                        // ours already.
                        let same = &mut |u: &str| Some(u.to_owned());
                        extra.full = join(&extra.full, &css::declarations(&css, false, same).text);
                        extra.themed.clone_from(&extra.full);
                        self.designed = true;
                    }
                }
                "bgcolor" | "color" | "text" => self.color(tag, name, v, &mut out, &mut extra),
                "title" | "aria-label" => {
                    let label = plain(&value, 1000);
                    if !label.is_empty() && !matches!(tag, "a" | "area") {
                        write_attr(&mut set.labels, name, &label);
                    }
                }
                "alt" if matches!(tag, "img" | "image" | "area") => {
                    let alt = plain(&value, 1000);
                    out.put("alt", &alt);
                    set.alt = Some(alt.into_owned()).filter(|a| !a.trim().is_empty());
                }
                "type" if tag == "blockquote" => {
                    if v.eq_ignore_ascii_case("cite") {
                        set.marks.quote = true;
                        out.put("type", "cite");
                    }
                }
                _ => {
                    if let Some(v) = simple(tag, name, v) {
                        out.put(name, &v);
                    }
                }
            }
        }

        if !classes.is_empty() {
            out.put("class", &classes);
        }
        if let Some(dir) = self
            .document_dir
            .as_deref()
            .filter(|_| tag == "body" && get("dir").is_none())
        {
            out.put("dir", dir);
        }
        self.designed |= style.designed;
        let decides = Style::read(&style.text);
        set.marks.ruled = tag == "div" && decides.has_line_above();
        set.marks.sight = decides.sight();
        set.marks.space = decides.space();
        if tag == "font" && get("size").is_some() {
            set.marks.sight.legible.get_or_insert(true);
        }
        let themed = join(&extra.themed, &style.themed());
        let full = join(&extra.full, &style.text);
        if !themed.is_empty() {
            write_attr(&mut out.themed, "style", themed.trim_end_matches(';'));
        }
        if !full.is_empty() {
            write_attr(&mut out.full, "style", full.trim_end_matches(';'));
        }
        set.themed = (display && out.themed != out.full).then_some(out.themed);
        set.html = out.full;
        Some(set)
    }

    fn style(&mut self, value: &str) -> Css {
        let Self {
            pictures,
            base,
            in_link,
            ..
        } = self;
        css::declarations(value, *in_link, &mut |url| {
            pictures.resolve(url, base.as_ref(), false).shown()
        })
    }

    fn class(&mut self, value: &str, kept: &mut String, marks: &mut Marks) {
        for class in value.split_ascii_whitespace().take(50) {
            marks.quote |= is_one_of(class, QUOTES);
            marks.attribution |= is_one_of(class, ATTRIBUTIONS);
            marks.separator |= is_named(class, "ms-outlook-mobile-reference-message");
            let class = match self.purpose {
                Purpose::Display if class.starts_with("pr-") || class.len() > 100 => continue,
                // As it is, because the style sheet has the same name.
                Purpose::Display => {
                    if !self.classes.contains(class) {
                        self.classes.insert(class.to_owned());
                    }
                    class
                }
                // Other clients know this name, and ours is nobody's business.
                Purpose::Wire if class == "pr-signature" => "gmail_signature",
                Purpose::Editor if class == "pr-signature" => class,
                // Without style sheets, classes are only good for recognising quotes. In the
                // composer others could pick up styles of the app.
                _ => {
                    let known = ["gmail_quote", "gmail_attr", "gmail_signature"];
                    match known.into_iter().find(|known| is_named(class, known)) {
                        Some(known) => known,
                        None => continue,
                    }
                }
            };
            append_word(kept, class);
        }
    }

    fn id(&mut self, attr: &str, value: &str, out: &mut Pair, marks: &mut Marks) {
        marks.separator |= is_one_of(value, SEPARATORS);
        if self.purpose == Purpose::Display && !value.is_empty() && value.len() <= 100 {
            out.put(attr, &format!("{}{value}", self.id_prefix));
        }
    }

    /// Unlike ids, names of maps do not become variables of the page, so they can stay in the
    /// composer.
    fn map_name(&self, name: &str) -> Option<String> {
        let prefix = if self.purpose == Purpose::Display {
            &self.id_prefix
        } else {
            ""
        };
        (matches!(name.len(), 1..=100) && !name.contains(char::is_whitespace))
            .then(|| format!("{prefix}{name}"))
    }

    fn link(&self, href: &str, title: Option<Cow<'_, str>>) -> Option<String> {
        if self.purpose == Purpose::Display {
            return urls::link(href, self.base.as_ref(), Links::Received);
        }
        // Copied from a message on the screen, where only the title has the real address.
        let title = title.filter(|_| href.starts_with("pr-link:"));
        let href = title.as_deref().unwrap_or(href);
        urls::link(href, self.base.as_ref(), Links::Written)
    }

    fn picture<'v>(&mut self, get: &impl Fn(&str) -> Option<Cow<'v, str>>) -> Picture {
        // While a message is being written, `data-src` holds the address of a picture that is not
        // shown, or only through the app.
        let hidden = get("data-src").filter(|_| self.purpose != Purpose::Display);
        let src = hidden
            .into_iter()
            .chain(get("src"))
            .find(|s| !s.trim().is_empty());
        let invisible = is_invisible(get);
        match src {
            Some(src) => self.pictures.resolve(&src, self.base.as_ref(), invisible),
            None => {
                let set = get("srcset").unwrap_or_default();
                match urls::srcset(&set).first() {
                    Some((src, _)) => self.pictures.resolve(src, self.base.as_ref(), invisible),
                    None => Picture::Missing,
                }
            }
        }
    }

    fn color(&mut self, tag: &str, name: &str, value: &str, out: &mut Pair, extra: &mut Pair) {
        let fits = match name {
            "bgcolor" => matches!(
                tag,
                "body" | "table" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr"
            ),
            "color" => matches!(tag, "font" | "hr"),
            _ => tag == "body",
        };
        let Some((value, rgba)) = color::attribute(value).filter(|_| fits) else {
            return;
        };
        let look = if name == "bgcolor" {
            color::of_background(rgba)
        } else {
            color::of_text(rgba, self.in_link)
        };
        self.designed |= look == Look::Designed;
        let neutral = look == Look::Neutral;
        if tag == "body" {
            let property = if name == "bgcolor" {
                "background-color"
            } else {
                "color"
            };
            let css = format!("{property}:{value}");
            extra.full = join(&extra.full, &css);
            if !neutral {
                extra.themed = join(&extra.themed, &css);
            }
        } else {
            write_attr(&mut out.full, name, &value);
            if !neutral {
                write_attr(&mut out.themed, name, &value);
            }
        }
    }
}

fn append_word(words: &mut String, word: &str) {
    if !words.is_empty() {
        words.push(' ');
    }
    words.push_str(word);
}

fn join(a: &str, b: &str) -> String {
    let separator = if a.is_empty() || b.is_empty() || a.ends_with(';') {
        ""
    } else {
        ";"
    };
    format!("{a}{separator}{b}")
}

/// Free text without control characters and marks that reorder what is around them.
fn plain(value: &str, max: usize) -> Cow<'_, str> {
    let value = truncate_str(value, max);
    let bad = |c: char| (c.is_control() && c != '\n') || is_reordering(c);
    if value.contains(bad) {
        Cow::Owned(value.chars().filter(|c| !bad(*c)).collect())
    } else {
        Cow::Borrowed(value)
    }
}

/// Whether a picture has no visible size of its own.
fn is_invisible<'v>(get: &impl Fn(&str) -> Option<Cow<'v, str>>) -> bool {
    let css = get("style").unwrap_or_default();
    let style = Style::read(&css);
    // A property overrules the attribute, also if it says `auto`.
    let size = |property: Option<&str>, attribute: &str| match property {
        Some(value) => pixels(value),
        None => pixels(&get(attribute)?),
    };
    let tiny = |s: Option<f32>| s.is_some_and(|s| (0.0..=2.0).contains(&s));
    let (width, height) = (size(style.width, "width"), size(style.height, "height"));
    style.is_hidden()
        || (tiny(width) && (tiny(height) || height.is_none()))
        || (tiny(height) && width.is_none())
}

/// Attributes whose value is a number or one word.
fn simple<'v>(tag: &str, name: &str, value: &'v str) -> Option<Cow<'v, str>> {
    let table = matches!(
        tag,
        "table" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" | "col" | "colgroup"
    );
    let cell = matches!(tag, "td" | "th");
    match name {
        "align" | "clear" | "frame" | "rules" | "scope" | "shape" | "valign" => word(value),
        "dir" => {
            let v = word(value)?;
            matches!(&*v, "ltr" | "rtl" | "auto").then_some(v)
        }
        "lang" => {
            let ok = value.len() <= 35
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-');
            (ok && !value.is_empty()).then_some(Cow::Borrowed(value))
        }
        "width" | "height" if table || matches!(tag, "img" | "image" | "hr") => length(value),
        "border" | "cellpadding" | "cellspacing" if tag == "table" => length(value),
        "coords" if tag == "area" => {
            let known = |b: u8| b.is_ascii_digit() || matches!(b, b',' | b' ' | b'.' | b'-' | b'%');
            (matches!(value.len(), 1..=2000) && value.bytes().all(known))
                .then_some(Cow::Borrowed(value))
        }
        "border" | "hspace" | "vspace" if matches!(tag, "img" | "image" | "table") => length(value),
        "size" if matches!(tag, "font" | "hr") => {
            let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
            let ok = matches!(digits.len(), 1..=3) && digits.bytes().all(|b| b.is_ascii_digit());
            ok.then_some(Cow::Borrowed(value))
        }
        "face" if tag == "font" => Some(plain(value, 200)).filter(|v| !v.is_empty()),
        "colspan" | "rowspan" if cell => integer(value, 1, 200),
        "span" if matches!(tag, "col" | "colgroup") => integer(value, 1, 200),
        "start" if tag == "ol" => integer(value, -100_000, 100_000),
        "value" if tag == "li" => integer(value, -100_000, 100_000),
        "type" if matches!(tag, "ol" | "ul" | "li") => {
            let known = ["1", "a", "A", "i", "I", "disc", "circle", "square"].contains(&value);
            known.then_some(Cow::Borrowed(value))
        }
        "nowrap" if cell => Some(Cow::Borrowed("")),
        "noshade" if tag == "hr" => Some(Cow::Borrowed("")),
        "reversed" if tag == "ol" => Some(Cow::Borrowed("")),
        "open" if tag == "details" => Some(Cow::Borrowed("")),
        "role" => word(value),
        "aria-hidden" => (value == "true").then_some(Cow::Borrowed("true")),
        _ => None,
    }
}

fn word(value: &str) -> Option<Cow<'_, str>> {
    let ok = matches!(value.len(), 1..=30)
        && value.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-');
    if !ok {
        None
    } else if value.bytes().any(|b| b.is_ascii_uppercase()) {
        Some(Cow::Owned(value.to_ascii_lowercase()))
    } else {
        Some(Cow::Borrowed(value))
    }
}

/// "600", "600px", "50%", as browsers understand it.
fn length(value: &str) -> Option<Cow<'_, str>> {
    let end = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(value.len());
    let (number, unit) = value.split_at_checked(end)?;
    let n: f32 = number.parse().ok().filter(|n| *n <= 20_000.0)?;
    if unit.is_empty() && !number.contains('.') {
        return Some(Cow::Borrowed(value));
    }
    let unit = if unit.trim_start().starts_with('%') {
        "%"
    } else {
        ""
    };
    Some(Cow::Owned(format!("{}{unit}", n.trunc())))
}

fn integer(value: &str, min: i32, max: i32) -> Option<Cow<'_, str>> {
    let n: i32 = value.parse().ok()?;
    Some(Cow::Owned(n.clamp(min, max).to_string()))
}

#[cfg(test)]
mod tests {
    use super::super::reader::Reader;
    use super::super::token::Token;
    use super::super::urls::Pictures;
    use super::*;
    use pr_types::MessageId;

    fn set(purpose: Purpose, html: &str) -> Option<AttrSet> {
        let mut pictures = Pictures::new(MessageId(7), "app://r", &[], None);
        let mut a = Attributes::new(purpose, &mut pictures, "m-".into());
        let mut r = Reader::new(html);
        let Some(Token::Start(name)) = r.next() else {
            panic!("no tag")
        };
        let number = a.number(name, r.raw_attrs(), r.attrs());
        assert_eq!(a.number(name, r.raw_attrs(), r.attrs()), number);
        number.and_then(|n| a.sets.get(n as usize).cloned())
    }
    fn show(html: &str) -> String {
        set(Purpose::Display, html)
            .unwrap()
            .html
            .trim_start()
            .to_owned()
    }

    #[test]
    fn presentation_survives() {
        for (html, want) in [
            (
                "<td WIDTH=50% height=20px valign=TOP nowrap colspan=2>",
                r#"width="50%" height="20" valign="top" nowrap="" colspan="2""#,
            ),
            (
                "<font face='Arial, \"X\"' size=+1 color=FF0000>",
                r##"face="Arial, &quot;X&quot;" size="+1" color="#FF0000""##,
            ),
            (
                "<table border=0 cellpadding=5 bgcolor=#eee align=center>",
                r##"border="0" cellpadding="5" bgcolor="#eee" align="center""##,
            ),
            (
                "<p style='color:red;position:fixed' dir=rtl lang=ar>",
                r#"dir="rtl" lang="ar" style="color:red""#,
            ),
            ("<ol type=A start=3>", r#"type="A" start="3""#),
            ("<td colspan=99999>", r#"colspan="200""#),
        ] {
            assert_eq!(show(html), want, "{html}");
        }
    }

    #[test]
    fn everything_active_or_unknown_goes() {
        for html in [
            "<div onclick=x onmouseover='y'>",
            "<div data-x=1 is=x slot=y part=z>",
            "<a href=javascript:x>",
            "<img src=x onerror=y>",
            "<table width=abc height=-5>",
            "<div width=5 contenteditable tabindex=1>",
            "<a target=_top ping=https://x.org download>",
            "<p style='position:fixed'>",
            "<td background=x>",
            "<font color=url(x)>",
            "<div xmlns=x xlink:href=y>",
        ] {
            assert_eq!(show(html), "", "{html}");
        }
    }

    #[test]
    fn names_cannot_collide_with_those_of_the_app() {
        assert_eq!(
            show("<p id=x class='a pr-quote  b'>"),
            r#"id="m-x" class="a b""#
        );
        assert_eq!(show("<a name=top>"), r#"name="m-top""#);
        let set = set(
            Purpose::Editor,
            "<p id=x class='menu gmail_quote pr-signature'>",
        )
        .unwrap();
        assert_eq!(set.html, r#" class="gmail_quote pr-signature""#);
    }

    #[test]
    fn links_are_kept_apart_for_display() {
        let link = set(
            Purpose::Display,
            "<a href='https://x.org/?a&amp;b' title=lie>",
        )
        .unwrap();
        assert_eq!(
            (link.html.as_str(), link.link.as_deref()),
            ("", Some("https://x.org/?a&b"))
        );
        let link = |html| set(Purpose::Editor, html).unwrap().link;
        assert_eq!(
            link("<a href='https://x.org/?a&amp;b' title=lie>").as_deref(),
            Some("https://x.org/?a&b")
        );
        assert_eq!(
            link("<a href='pr-link:7/1' title='https://x.org/'>").as_deref(),
            Some("https://x.org/")
        );
        assert_eq!(link("<a href='pr-link:7/1'>"), None);
    }

    #[test]
    fn labels_are_apart_and_links_have_none() {
        for purpose in [Purpose::Display, Purpose::Editor, Purpose::Wire] {
            let labels = |html| set(purpose, html).unwrap_or_default().labels;
            assert_eq!(
                labels("<td title='a \"b\"\u{202e}' aria-label=c>"),
                r#" title="a &quot;b&quot;" aria-label="c""#
            );
            assert_eq!(labels("<b title=''>"), "");
            for html in [
                "<a href='https://x.org/' title=lie aria-label=lie>",
                "<a title=lie aria-label=lie href='https://x.org/'>",
                "<area aria-label=lie title=lie href='https://x.org/'>",
            ] {
                assert_eq!(labels(html), "", "{html}");
                assert!(!set(purpose, html).unwrap().html.contains("lie"), "{html}");
            }
        }
    }

    #[test]
    fn pictures_without_size_are_trackers() {
        for html in [
            "<img src=https://x.org/a width=1 height=1>",
            "<img src=https://x.org/a width=0>",
            "<img src=https://x.org/a style='display: none'>",
            "<img height=1 src=https://x.org/a>",
            "<img src=https://x.org/a width=600 style='width:1px;height:1px!important'>",
            "<img srcset='https://x.org/a 2x' width=1px height=1px>",
            "<img src=https://x.org/a style='width:0.5pt;height:.01in'>",
            "<img src=https://x.org/a style='width:0em;height:0'>",
            "<img src=https://x.org/a style='HEIGHT:0.1em' width=1>",
            "<img src=https://x.org/a style='width:600px;width:0%'>",
            "<img src=https://x.org/a style='display:block;display:none'>",
        ] {
            assert_eq!(set(Purpose::Display, html), None, "{html}");
        }
        for html in [
            "<img src=https://x.org/a>",
            "<img src=https://x.org/a width=600 height=1>",
            "<img src=https://x.org/a width=1%>",
            "<img src=https://x.org/a width=1 height=1 style='width:auto;height:auto'>",
            "<img src=https://x.org/a style='display:none;display:block'>",
            "<img src=https://x.org/a style='width:1in;height:0.5in'>",
        ] {
            assert!(show(html).contains(r#"class="pr-blocked""#), "{html}");
        }
        assert_eq!(
            show("<img class='x pr-y' src=https://x.org/a>"),
            r#"class="pr-blocked x""#
        );
        assert_eq!(
            show("<img alt='A &lt; B' src=cid:none>"),
            r#"alt="A &lt; B""#
        );
    }

    #[test]
    fn neutral_colours_are_left_out_of_the_themed_form() {
        let s = set(
            Purpose::Display,
            "<td bgcolor=white style='color:black;width:1px'>",
        )
        .unwrap();
        assert_eq!(s.html, r#" bgcolor="white" style="color:black;width:1px""#);
        assert_eq!(s.themed.as_deref(), Some(r#" style="width:1px""#));
        let s = set(Purpose::Display, "<td bgcolor=#ddd>").unwrap();
        assert_eq!(s.themed, None);
    }

    #[test]
    fn signs_of_quoted_history() {
        let marks = |html| set(Purpose::Display, html).unwrap_or_default().marks;
        for html in [
            "<div class='gmail_quote gmail_quote_container'>",
            "<blockquote type=CITE>",
            "<div name=quote>",
            "<div class=yahoo_quoted>",
            "<div class='a ydp1a2b3c4dyahoo_quoted'>",
            "<div class=x_x_x_gmail_quote>",
            "<div class=x_ydpb6f0c12clean_bq>",
        ] {
            assert!(marks(html).quote, "{html}");
        }
        for html in [
            "<div class=not_gmail_quote>",
            "<div class=ydpxyzyahoo_quoted>",
            "<div class=gmail_quotes>",
        ] {
            assert!(!marks(html).quote, "{html}");
        }
        for html in [
            "<div id=divRplyFwdMsg>",
            "<div id=x_divRplyFwdMsg>",
            "<div id=x_x_divRplyFwdMsg>",
            "<div id=appendonsend>",
        ] {
            assert!(marks(html).separator, "{html}");
        }
        assert!(
            marks(
                "<div style='border:none;border-top:solid #E1E1E1 1.0pt;padding:3.0pt 0in 0in 0in'>"
            )
            .ruled
        );
        assert!(marks("<div class=moz-cite-prefix>").attribution);
        for html in [
            "<div class=x id=y style='border:1px solid'>",
            "<div style='border-top:none;padding:1px'>",
        ] {
            assert_eq!(marks(html), Marks::default(), "{html}");
        }
    }

    #[test]
    fn classes_are_the_ones_the_sheet_knows() {
        assert_eq!(
            show("<p class='x_MsoNormal ydp1ab2yahoo_quoted'>"),
            r#"class="x_MsoNormal ydp1ab2yahoo_quoted""#
        );
        // Nobody else would recognise a quote by these names.
        let set = set(Purpose::Wire, "<div class='x_x_gmail_quote x_MsoNormal'>").unwrap();
        assert_eq!(set.html, r#" class="gmail_quote""#);
    }

    #[test]
    fn the_body_becomes_a_div() {
        let s = set(
            Purpose::Display,
            "<body bgcolor=#fff text=#000 class=x style='margin:0'>",
        )
        .unwrap();
        assert_eq!(
            s.html,
            r##" class="pr-body x" style="background-color:#fff;color:#000;margin:0""##
        );
        assert_eq!(
            s.themed.as_deref(),
            Some(r#" class="pr-body x" style="margin:0""#)
        );
    }
}
