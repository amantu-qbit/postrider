//! A stream of only those tokens that can become part of a displayed message.

use super::token::{Attr, Name, Token, Tokenizer};
use std::borrow::Cow;

/// What happens to an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Stays.
    Keep,
    /// The tags go, the content stays. For forms, for media players, whose content is a fallback
    /// meant for clients like us, and for everything unknown.
    Unwrap,
    /// The content is raw text and goes, too.
    Raw,
    /// Goes with everything inside.
    Skip,
}

fn kind(name: &str) -> Kind {
    match name {
        "a" | "abbr" | "acronym" | "address" | "area" | "article" | "aside" | "b" | "bdi"
        | "bdo" | "big" | "blockquote" | "body" | "br" | "caption" | "center" | "cite" | "code"
        | "col" | "colgroup" | "dd" | "del" | "details" | "dfn" | "dir" | "div" | "dl" | "dt"
        | "em" | "figcaption" | "figure" | "font" | "footer" | "h1" | "h2" | "h3" | "h4" | "h5"
        | "h6" | "header" | "hgroup" | "hr" | "html" | "i" | "image" | "img" | "ins" | "kbd"
        | "li" | "main" | "map" | "mark" | "menu" | "nav" | "nobr" | "ol" | "p" | "pre" | "q"
        | "rp" | "rt" | "ruby" | "s" | "samp" | "section" | "small" | "span" | "strike"
        | "strong" | "sub" | "summary" | "sup" | "table" | "tbody" | "td" | "tfoot" | "th"
        | "thead" | "time" | "tr" | "tt" | "u" | "ul" | "var" | "wbr" => Kind::Keep,
        "iframe" | "noembed" | "noframes" | "script" | "style" | "textarea" | "title" | "xmp" => {
            Kind::Raw
        }
        "datalist" | "math" | "select" | "svg" | "template" | "xml" => Kind::Skip,
        _ => Kind::Unwrap,
    }
}

/// Elements that never have content.
pub(crate) fn is_void(name: &str) -> bool {
    matches!(name, "area" | "br" | "col" | "hr" | "img" | "image" | "wbr")
}

/// Elements that are part of a line of text.
pub(crate) fn is_inline(name: &str) -> bool {
    matches!(
        name,
        "a" | "abbr"
            | "acronym"
            | "b"
            | "bdi"
            | "bdo"
            | "big"
            | "cite"
            | "code"
            | "del"
            | "dfn"
            | "em"
            | "font"
            | "i"
            | "img"
            | "ins"
            | "kbd"
            | "mark"
            | "nobr"
            | "q"
            | "s"
            | "samp"
            | "small"
            | "span"
            | "strike"
            | "strong"
            | "sub"
            | "sup"
            | "time"
            | "tt"
            | "u"
            | "var"
            | "wbr"
    )
}

/// Start tags that end a forgotten `<svg>`, `<math>` or `<select>` in a browser.
fn breaks_out(name: &str) -> bool {
    matches!(
        name,
        "blockquote"
            | "body"
            | "br"
            | "center"
            | "div"
            | "dl"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "hr"
            | "img"
            | "li"
            | "ol"
            | "p"
            | "pre"
            | "table"
            | "td"
            | "tr"
            | "ul"
    )
}

/// A `<style>` element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sheet<'a> {
    pub css: &'a str,
    pub media: Option<String>,
}

pub(crate) struct Reader<'a> {
    tokens: Tokenizer<'a>,
    src: &'a str,
    /// Style sheets seen so far.
    pub sheets: Vec<Sheet<'a>>,
    /// The first `<base href>`.
    pub base: Option<String>,
    /// Where the last end tag of an element is. Without this, a message full of `<svg>` would be
    /// searched to the end for each of them.
    last_end: Vec<(Name, Option<usize>)>,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(src: &'a str) -> Self {
        Self {
            tokens: Tokenizer::new(src),
            src,
            sheets: Vec::new(),
            base: None,
            last_end: Vec::new(),
        }
    }

    pub(crate) fn attrs(&self) -> &[Attr<'a>] {
        self.tokens.attrs()
    }

    pub(crate) fn raw_attrs(&self) -> &'a str {
        self.tokens.raw_attrs()
    }

    pub(crate) fn attr(&self, name: &str) -> Option<Cow<'a, str>> {
        self.tokens.attr(name)
    }

    pub(crate) fn next(&mut self) -> Option<Token<'a>> {
        loop {
            let token = self.tokens.next()?;
            let (name, start) = match &token {
                Token::Text(_) => return Some(token),
                Token::Start(n) => (*n, true),
                Token::End(n) => (*n, false),
            };
            match kind(name.as_str()) {
                Kind::Keep => return Some(token),
                Kind::Raw if start => self.raw(name),
                Kind::Skip if start && self.is_closed_later(name) => {
                    if let Some(token) = self.skip(name) {
                        return Some(token);
                    }
                }
                Kind::Unwrap if start && name.as_str() == "base" && self.base.is_none() => {
                    self.base = self.tokens.attr("href").map(Cow::into_owned);
                }
                _ => {}
            }
        }
    }

    fn raw(&mut self, name: Name) {
        let style = name.as_str() == "style";
        let is_css = self
            .tokens
            .attr("type")
            .is_none_or(|t| t.trim().is_empty() || t.trim().eq_ignore_ascii_case("text/css"));
        let media = self.tokens.attr("media").map(Cow::into_owned);
        let css = self.tokens.raw_text(name.as_str());
        if style && is_css {
            self.sheets.push(Sheet { css, media });
        }
    }

    fn is_closed_later(&mut self, name: Name) -> bool {
        let here = self.tokens.position();
        if let Some((_, last)) = self.last_end.iter().find(|(n, _)| *n == name) {
            return last.is_some_and(|at| at >= here);
        }
        let tag = name.as_str().as_bytes();
        let rest = self.src.as_bytes().get(here..).unwrap_or_default();
        let last = memchr::memmem::find_iter(rest, b"</")
            .filter(|i| {
                let found = rest.get(i + 2..i + 2 + tag.len());
                found.is_some_and(|t| t.eq_ignore_ascii_case(tag))
            })
            .last();
        self.last_end.push((name, last.map(|i| here + i)));
        last.is_some()
    }

    /// Drops everything up to the matching end tag. If an element turns up that cannot be inside,
    /// the author forgot the end tag, and the token is returned.
    fn skip(&mut self, name: Name) -> Option<Token<'a>> {
        let mut depth = 1usize;
        // Parts of SVG and MathML that contain ordinary HTML.
        let mut html_islands = 0usize;
        loop {
            let token = self.tokens.next()?;
            match &token {
                Token::Text(_) => {}
                Token::Start(n) => {
                    if *n == name {
                        depth += 1;
                    } else if matches!(n.as_str(), "foreignobject" | "annotation-xml" | "desc") {
                        html_islands += 1;
                    } else if html_islands == 0 && breaks_out(n.as_str()) {
                        return Some(token);
                    }
                }
                Token::End(n) => {
                    if *n == name {
                        depth -= 1;
                        if depth == 0 {
                            return None;
                        }
                    } else if matches!(n.as_str(), "foreignobject" | "annotation-xml" | "desc") {
                        html_islands = html_islands.saturating_sub(1);
                    }
                }
            }
        }
    }
}

/// The source without the elements of this kind and class. One that is never closed stays, because
/// the rest of the message would go with it.
pub(crate) fn without_class<'a>(html: &'a str, tag: &str, class: &str) -> Cow<'a, str> {
    let mut tokens = Tokenizer::new(html);
    let mut kept = String::new();
    let mut from = 0;
    // Where the element starts, and how many of its kind are open.
    let mut open: Option<(usize, usize)> = None;
    loop {
        let here = tokens.position();
        let Some(token) = tokens.next() else { break };
        match token {
            Token::Text(_) => {}
            Token::Start(n) if kind(n.as_str()) == Kind::Raw => {
                tokens.raw_text(n.as_str());
            }
            Token::Start(n) if n.as_str() == tag => match &mut open {
                Some((_, depth)) => *depth += 1,
                None => {
                    let classes = tokens.attr("class").unwrap_or_default();
                    if classes.split_ascii_whitespace().any(|c| c == class) {
                        open = Some((here, 1));
                    }
                }
            },
            Token::End(n) if n.as_str() == tag => {
                if let Some((start, depth)) = &mut open {
                    *depth -= 1;
                    if *depth == 0 {
                        kept.push_str(html.get(from..*start).unwrap_or_default());
                        from = tokens.position();
                        open = None;
                    }
                }
            }
            Token::Start(_) | Token::End(_) => {}
        }
    }
    if from == 0 {
        return Cow::Borrowed(html);
    }
    kept.push_str(html.get(from..).unwrap_or_default());
    Cow::Owned(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(html: &str) -> String {
        let mut r = Reader::new(html);
        let mut out = String::new();
        while let Some(t) = r.next() {
            match t {
                Token::Text(s) => out += &s,
                Token::Start(n) => out += &format!("[{}]", n.as_str()),
                Token::End(n) => out += &format!("[/{}]", n.as_str()),
            }
        }
        out
    }

    #[test]
    fn active_content_goes_and_fallbacks_stay() {
        assert_eq!(
            show("a<script>b</script>c<iframe src=x><p>d</iframe>e"),
            "ace"
        );
        assert_eq!(
            show("<video><source src=x><a>watch</a></video>"),
            "[a]watch[/a]"
        );
        assert_eq!(show("<form><button>Go</button><input></form>"), "Go");
        assert_eq!(show("<o:p>x</o:p><custom-tag>y</custom-tag>"), "xy");
        assert_eq!(show("<title>t</title><textarea><b></textarea>x"), "x");
    }

    #[test]
    fn foreign_content_goes_completely() {
        assert_eq!(show("a<svg><g><svg></svg><text>x</text></g></svg>b"), "ab");
        assert_eq!(show("a<math><mi><style>x</style></mi></math>b"), "ab");
        assert_eq!(
            show("a<svg><foreignObject><p>x</p></foreignObject></svg>b"),
            "ab"
        );
        assert_eq!(show("<select><option>1<option>2</select>x"), "x");
        assert_eq!(show("<xml><o:x>1</o:x></xml>x"), "x");
    }

    #[test]
    fn a_forgotten_end_tag_does_not_hide_the_message() {
        assert_eq!(show("<svg><path><p>text</p>"), "[p]text[/p]");
        assert_eq!(show("<svg><path><p>text</p><svg></svg>"), "[p]text[/p]");
        assert_eq!(show("<select><option>1<table>t</select>"), "[table]t");
        assert_eq!(show("<xml>text"), "text");
    }

    #[test]
    fn elements_of_a_class_can_be_cut_out() {
        let cut = |html| without_class(html, "div", "x");
        assert_eq!(cut("a<div class=x><pre>b</pre></div>c"), "ac");
        assert_eq!(
            cut("a<DIV id=1 CLASS=\"y x\">b<div>c</div>d<p></DIV >e"),
            "ae"
        );
        assert_eq!(cut("<div class=x>1</div>a<div class='x'>2</div>"), "a");
        for all in [
            "a<div class=xy>b</div>c",
            "a<p class=x>b</p>c",
            "a<div class=x>b<div>c</div>d",
            "<style>/* <div class=x> */</style>a</div>b",
            "<title><div class=x></title></div>",
            "a</div><!-- <div class=x> -->b</div>",
        ] {
            assert!(matches!(cut(all), Cow::Borrowed(s) if s == all), "{all}");
        }
    }

    #[test]
    fn style_sheets_and_base_are_collected() {
        let mut r = Reader::new(
            "<base href='https://x.org/'><base href=y><STYLE media=print>a</style><style type=text/less>b</style><style type='text/css'>c",
        );
        assert!(r.next().is_none());
        assert_eq!(r.base.as_deref(), Some("https://x.org/"));
        let sheets: Vec<_> = r
            .sheets
            .iter()
            .map(|s| (s.css, s.media.as_deref()))
            .collect();
        assert_eq!(sheets, [("a", Some("print")), ("c", None)]);
    }

    #[test]
    fn unclosed_elements_are_searched_for_only_once() {
        let html = "<svg><p>x".repeat(100_000);
        let took = crate::busy::busy(|| {
            assert!(show(&html).starts_with("[p]x[p]x"));
            assert!(show(&(html + "</svg>")).starts_with("[p]x[p]x"));
        });
        assert!(took.as_secs() < 3, "{took:?}");
    }
}
