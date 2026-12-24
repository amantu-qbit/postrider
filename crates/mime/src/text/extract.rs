//! Readable text from HTML.

use crate::html::reader::{Reader, is_void};
use crate::html::style::{Space, Style};
use crate::html::token::{Name, Token};

/// Lists in each other, or elements that say something about white space.
const MAX_NESTING: usize = 64;
/// Marks in front of a quoted line. Every line gets them, so a few deep quotes would make a large
/// text out of a small message.
const MAX_MARKS: usize = 25;
/// Line breaks in a row, which leave one empty line less.
const MAX_BREAKS: usize = 4;
const LINK_LIMIT: usize = 2000;

/// How an element separates its content from what surrounds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Inline,
    /// On a line of its own.
    Block,
    /// With an empty line around it.
    Paragraph,
    /// A table cell.
    Cell,
}

fn flow_of(name: &str) -> Flow {
    match name {
        "address" | "article" | "aside" | "body" | "caption" | "center" | "dd" | "details"
        | "dir" | "div" | "dt" | "figcaption" | "figure" | "footer" | "header" | "hgroup"
        | "li" | "main" | "menu" | "nav" | "section" | "summary" | "tbody" | "tfoot" | "thead"
        | "tr" => Flow::Block,
        "blockquote" | "dl" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" | "ol" | "p"
        | "pre" | "table" | "ul" => Flow::Paragraph,
        "td" | "th" => Flow::Cell,
        _ => Flow::Inline,
    }
}

/// Converts HTML to plain text that reads well: paragraphs, lists, quotes with `>` and the
/// targets of links. Invisible elements are left out. This is the text alternative of the
/// messages we send.
///
/// The text is at most about four times as long as the HTML. Only something that was made to grow
/// comes near that.
pub fn html_to_text(html: &str) -> String {
    html_to_text_within(html, usize::MAX)
}

/// The same, but stops soon after `limit` bytes.
pub(crate) fn html_to_text_within(html: &str, limit: usize) -> String {
    let proportion = html.len().saturating_mul(4).saturating_add(1000);
    extract(
        html,
        &Options {
            links: true,
            hidden: false,
            limit: proportion.min(limit),
        },
    )
}

pub(super) struct Options {
    /// Write the target after the text of a link, and mark what stands for a picture.
    pub links: bool,
    /// Include what is invisible. Newsletters hide the text that they want to appear in the list
    /// of messages.
    pub hidden: bool,
    /// Stop after about this many bytes of text.
    pub limit: usize,
}

pub(super) fn extract(html: &str, options: &Options) -> String {
    let mut w = Writer::new(options.links, options.limit, html.len());
    let mut reader = Reader::new(html);
    let mut hidden: Option<(Name, u32)> = None;
    while let Some(token) = reader.next() {
        if w.is_full() {
            break;
        }
        if let Some((name, depth)) = &mut hidden {
            match token {
                Token::Start(n) if n == *name => *depth += 1,
                Token::End(n) if n == *name => {
                    *depth -= 1;
                    if *depth == 0 {
                        hidden = None;
                    }
                }
                _ => {}
            }
            continue;
        }
        match token {
            Token::Text(t) => w.text(&t),
            Token::Start(n) => {
                // Whoever wants the hidden words as well only wants the words.
                let css = if options.hidden {
                    None
                } else {
                    reader.attr("style")
                };
                let style = css.as_deref().map(Style::read).unwrap_or_default();
                let invisible = style.is_hidden();
                if invisible && !is_void(n.as_str()) {
                    hidden = Some((n, 1));
                } else if !invisible {
                    w.start(n.as_str(), &reader);
                    w.enter(n, style.space());
                }
            }
            Token::End(n) => {
                w.leave(n);
                w.end(n.as_str());
            }
        }
    }
    w.finish()
}

/// An element that has said what becomes of the white space in it.
struct Scope {
    name: Name,
    /// How many of this name are open since then, itself included.
    open: u32,
    /// What applies again behind it.
    outside: Space,
}

#[derive(Default)]
struct Writer {
    out: String,
    limit: usize,
    links: bool,
    /// Line breaks owed before the next text; 2 means an empty line.
    breaks: usize,
    space: bool,
    /// What becomes of white space at this place.
    white: Space,
    scopes: Vec<Scope>,
    quotes: usize,
    /// Number of the next item for ordered lists, `None` for others.
    lists: Vec<Option<u32>>,
    /// Text that starts the next line, such as `- `.
    marker: Option<String>,
    /// The target of the link that is open, and where its text begins.
    link: Option<(String, Option<usize>)>,
    /// Nothing has been written on this line yet.
    line_empty: bool,
}

impl Writer {
    fn new(links: bool, limit: usize, html: usize) -> Self {
        Self {
            out: String::with_capacity(html.min(limit) / 4),
            limit,
            links,
            line_empty: true,
            ..Self::default()
        }
    }

    fn is_full(&self) -> bool {
        self.out.len() > self.limit
    }

    fn write_marks(&mut self) {
        let marks = std::iter::repeat_n('>', self.quotes.min(MAX_MARKS));
        self.out.extend(marks);
    }

    fn break_line(&mut self, n: usize) {
        // A quote has begun its line already. Blocks that start with it need no other one.
        if !self.line_empty || self.breaks > 0 {
            self.breaks = self.breaks.max(n);
        }
        self.space = false;
    }

    /// Goes into an element whose style says this about white space.
    fn enter(&mut self, name: Name, says: Option<Space>) {
        if is_void(name.as_str()) {
            return;
        }
        // The end tag of a paragraph may be missing, but there is never one in another.
        if name.as_str() == "p" {
            self.leave(name);
        }
        let says = says.or_else(|| (name.as_str() == "pre").then_some(Space::Kept));
        if let Some(space) = says.filter(|_| self.scopes.len() < MAX_NESTING) {
            let outside = std::mem::replace(&mut self.white, space);
            self.scopes.push(Scope {
                name,
                open: 1,
                outside,
            });
        } else if let Some(scope) = self.scopes.iter_mut().rfind(|s| s.name == name) {
            scope.open = scope.open.saturating_add(1);
        }
    }

    /// Comes to an end tag. What is still open inside of the element ends with it.
    fn leave(&mut self, name: Name) {
        let is_same = |scope: &(usize, &mut Scope)| scope.1.name == name;
        if let Some((at, scope)) = self.scopes.iter_mut().enumerate().rfind(is_same) {
            scope.open = scope.open.saturating_sub(1);
            if scope.open == 0 {
                self.white = scope.outside;
                self.scopes.truncate(at);
            }
        }
    }

    /// Writes the owed line breaks. Empty lines inside a quote carry its marks.
    fn write_breaks(&mut self) {
        let breaks = std::mem::take(&mut self.breaks).min(MAX_BREAKS);
        if breaks == 0 || self.out.is_empty() {
            return;
        }
        self.out.truncate(self.out.trim_end_matches(' ').len());
        for i in 0..breaks {
            if i > 0 {
                self.write_marks();
            }
            self.out.push('\n');
        }
        self.line_empty = true;
        self.space = false;
    }

    /// Gets ready for text: line breaks, then whatever has to be at the start of the line.
    fn begin(&mut self) {
        self.write_breaks();
        if self.line_empty {
            if self.quotes > 0 {
                self.write_marks();
                self.out.push(' ');
            }
            let indent = self.lists.len().saturating_sub(1).min(8) * 2;
            self.out.extend(std::iter::repeat_n(' ', indent));
            match self.marker.take() {
                Some(m) => self.out.push_str(&m),
                None if !self.lists.is_empty() => self.out.push_str("  "),
                None => {}
            }
            self.line_empty = false;
            self.space = false;
        }
        if self.space {
            self.out.push(' ');
            self.space = false;
        }
        // Not before, or the marks of a quote would be a part of it.
        if let Some((_, start)) = &mut self.link {
            start.get_or_insert(self.out.len());
        }
    }

    fn text(&mut self, text: &str) {
        if self.white == Space::Joined {
            return self.words(text);
        }
        let mut lines = text.split('\n').peekable();
        let mut is_first = true;
        while let Some(line) = lines.next() {
            if self.is_full() {
                return;
            }
            if !std::mem::take(&mut is_first) {
                self.breaks += 1;
                self.space = false;
            }
            // Spaces make no line, but at the end of the text they are what the next element is
            // indented with.
            let is_complete = lines.peek().is_some() && (self.line_empty || self.breaks > 0);
            if line.is_empty() || is_complete && line.trim().is_empty() {
                continue;
            }
            if self.white == Space::Lines {
                self.words(line);
            } else {
                self.begin();
                self.out.push_str(&line.replace('\u{a0}', " "));
            }
        }
    }

    fn words(&mut self, text: &str) {
        for (i, word) in text.split([' ', '\t', '\n']).enumerate() {
            // Text at the start of a line does not get the space in front of it.
            if i > 0 && !self.line_empty && self.breaks == 0 {
                self.space = true;
            }
            if !word.is_empty() {
                self.begin();
                self.out.push_str(&word.replace('\u{a0}', " "));
            }
        }
    }

    fn flow(&self, name: &str) -> Flow {
        match flow_of(name) {
            // Where line breaks count, the empty lines around a quote are in the text already.
            Flow::Paragraph if name == "blockquote" && self.white == Space::Kept => Flow::Block,
            flow => flow,
        }
    }

    fn start(&mut self, name: &str, reader: &Reader<'_>) {
        match self.flow(name) {
            Flow::Inline => {}
            Flow::Block => self.break_line(1),
            Flow::Paragraph if !self.lists.is_empty() => self.break_line(1),
            Flow::Paragraph => self.break_line(2),
            Flow::Cell => self.space = !self.line_empty && self.breaks == 0,
        }
        match name {
            "br" => {
                self.breaks += 1;
                self.space = false;
            }
            "hr" => {
                self.text("--------------------");
                self.break_line(2);
            }
            "blockquote" => {
                // The empty line in front does not belong to the quote.
                self.write_breaks();
                self.quotes += 1;
            }
            "ul" | "menu" | "dir" if self.lists.len() < MAX_NESTING => self.lists.push(None),
            "ol" if self.lists.len() < MAX_NESTING => {
                let start = reader
                    .attr("start")
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(1);
                self.lists.push(Some(start));
            }
            "li" => {
                self.marker = Some(match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}. ");
                        *n = n.saturating_add(1);
                        m
                    }
                    _ => "- ".into(),
                });
            }
            "a" if self.links => {
                let href = reader.attr("href").filter(|h| h.len() <= LINK_LIMIT);
                let href = href
                    .map(|h| h.trim().to_owned())
                    .filter(|h| is_worth_showing(h));
                self.link = href.map(|h| (h, None));
            }
            "img" | "image" => {
                // Many clients describe a picture with nothing but the name of its file.
                let alt = reader.attr("alt");
                if let Some(alt) = alt.filter(|a| !a.trim().is_empty() && !is_picture_name(a)) {
                    // Whoever reads this in the place of the message has to see that it is none of its words.
                    // Lists and the search only want to know what is on it.
                    if self.links {
                        self.text(&format!("[image: {}]", alt.trim()));
                    } else {
                        self.text(&alt);
                    }
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, name: &str) {
        match name {
            "a" => self.end_link(),
            "blockquote" => {
                self.quotes = self.quotes.saturating_sub(1);
            }
            "ul" | "ol" | "menu" | "dir" => {
                self.lists.pop();
                self.marker = None;
            }
            _ => {}
        }
        match self.flow(name) {
            Flow::Block => self.break_line(1),
            Flow::Paragraph if self.lists.is_empty() => self.break_line(2),
            Flow::Paragraph => self.break_line(1),
            Flow::Cell => self.space = !self.line_empty && self.breaks == 0,
            Flow::Inline => {}
        }
    }

    fn end_link(&mut self) {
        let Some((href, Some(start))) = self.link.take() else {
            return;
        };
        let shown = self.out.get(start..).unwrap_or_default().trim();
        let same = |a: &str, b: &str| {
            let strip = |s: &str| {
                let s = s
                    .trim_start_matches("mailto:")
                    .trim_start_matches("https://");
                s.trim_start_matches("http://")
                    .trim_end_matches('/')
                    .to_lowercase()
            };
            strip(a) == strip(b)
        };
        if !shown.is_empty() && !same(shown, &href) {
            self.space = true;
            self.begin();
            self.out.push('<');
            self.out.push_str(&href);
            self.out.push('>');
        }
    }

    fn finish(mut self) -> String {
        self.out.truncate(self.out.trim_end().len());
        if !self.out.is_empty() {
            self.out.push('\n');
        }
        self.out
    }
}

/// Only targets that mean something outside of the message.
fn is_worth_showing(href: &str) -> bool {
    let lower = href.get(..8).unwrap_or(href).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

fn is_picture_name(text: &str) -> bool {
    let extension = text.trim().rsplit_once('.').map(|(_, e)| e);
    extension.is_some_and(|e| {
        [
            "png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "heic", "tif", "tiff",
        ]
        .iter()
        .any(|known| e.eq_ignore_ascii_case(known))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_and_line_breaks() {
        assert_eq!(
            html_to_text("<p>One</p><p>Two<br>three</p>"),
            "One\n\nTwo\nthree\n"
        );
        assert_eq!(
            html_to_text("<div>a</div><div><br></div><div>b</div>"),
            "a\n\nb\n"
        );
        assert_eq!(html_to_text("a<br><br>b"), "a\n\nb\n");
        assert_eq!(
            html_to_text("  a \n b&nbsp;&nbsp;c <b>d</b>e"),
            "a b  c de\n"
        );
        assert_eq!(
            html_to_text("<h1>T</h1>x<hr>y"),
            "T\n\nx\n\n--------------------\n\ny\n"
        );
        assert_eq!(html_to_text(""), "");
    }

    #[test]
    fn lists() {
        assert_eq!(
            html_to_text(
                "<p>x</p><ul><li>a</li><li><p>b</p></li><li>c<ol start=3><li>d<li>e</ol></ul>y"
            ),
            "x\n\n- a\n- b\n- c\n  3. d\n  4. e\n\ny\n"
        );
    }

    #[test]
    fn quotes() {
        assert_eq!(
            html_to_text(
                "Hi<blockquote>one<blockquote>two</blockquote>three<br><br>four</blockquote>bye"
            ),
            "Hi\n\n> one\n>\n>> two\n>\n> three\n>\n> four\n\nbye\n"
        );
    }

    #[test]
    fn blocks_at_the_start_of_a_quote_leave_no_empty_line() {
        for html in [
            "Hi<blockquote><div>one</div></blockquote>bye",
            "Hi<blockquote><p>one</p></blockquote>bye",
            "Hi<blockquote>\n<div><div>\n<p>one</p></div></div>\n</blockquote>bye",
        ] {
            assert_eq!(html_to_text(html), "Hi\n\n> one\n\nbye\n", "{html}");
        }
        assert_eq!(
            html_to_text("Hi<blockquote><blockquote><div>two</div></blockquote>one</blockquote>"),
            "Hi\n\n>> two\n>\n> one\n"
        );
        assert_eq!(
            html_to_text("Hi<blockquote></blockquote>bye"),
            "Hi\n\nbye\n"
        );
    }

    #[test]
    fn links_show_their_target_once() {
        assert_eq!(
            html_to_text("<a href='https://x.org/'>x.org</a>"),
            "x.org\n"
        );
        assert_eq!(
            html_to_text("<a href='https://x.org/a'>here</a>, ok"),
            "here <https://x.org/a>, ok\n"
        );
        assert_eq!(
            html_to_text("<a href='mailto:a@x.org'>a@x.org</a>"),
            "a@x.org\n"
        );
        assert_eq!(
            html_to_text("<a href='https://x.org'><img src=y></a>z"),
            "z\n"
        );
        assert_eq!(html_to_text("<a href='javascript:x'>z</a>"), "z\n");
        assert_eq!(
            html_to_text(
                "a<blockquote><a href='https://x.org'>x.org</a> <a href='https://y.org'>\n<b> </b>y.org </a></blockquote>\
                 <ul><li><a href='https://x.org'><p>x.org</p></a></li></ul>"
            ),
            "a\n\n> x.org y.org\n\n- x.org\n"
        );
    }

    #[test]
    fn preformatted_text_is_kept() {
        assert_eq!(
            html_to_text("<pre>a  b\n\n  c</pre>d"),
            "a  b\n\n  c\n\nd\n"
        );
        for kept in [
            "white-space:pre-wrap",
            "color:red; White-Space : PRE !important",
            "white-space:normal;white-space:break-spaces",
            "white-space-collapse:preserve",
        ] {
            let html = format!("x  y<div style='{kept}'>a  b\r\n \r\n  <b>c</b>\r\nd</div>e\nf");
            assert_eq!(html_to_text(&html), "x y\na  b\n\n  c\nd\ne f\n", "{kept}");
        }
        assert_eq!(
            html_to_text("<div style='white-space:pre-line'>a  b\n  c\n\nd</div>"),
            "a b\nc\n\nd\n"
        );
        assert_eq!(
            html_to_text("<pre style='white-space:normal'>a\n  b</pre>"),
            "a b\n"
        );
        // Whatever says nothing about it leaves it as it is.
        assert_eq!(html_to_text("<p style='white-space:x'>a\n  b</p>"), "a b\n");
    }

    #[test]
    fn white_space_counts_where_the_style_says_so() {
        let keep = "style='white-space:pre-wrap'";
        for (html, text) in [
            // Elements of the same name inside, and what is behind.
            (
                format!("<div {keep}>a\nb<div>c\nd</div>e\nf</div>g\nh"),
                "a\nb\nc\nd\ne\nf\ng h\n",
            ),
            (
                format!("<span {keep}>a\n<i style='white-space:nowrap'>b\nc</i>\nd</span>\ne"),
                "a\nb c\nd e\n",
            ),
            // End tags that are missing, too many or in the wrong order.
            (format!("<p {keep}>a\nb<p>c\nd"), "a\nb\n\nc d\n"),
            (
                format!("<div {keep}>a\nb<b style='white-space:normal'>c\nd</div>e\nf</b>g\nh"),
                "a\nbc d\ne fg h\n",
            ),
            (format!("</div><div {keep}>a\nb</b>c\nd"), "a\nbc\nd\n"),
            (format!("a<br {keep}>b\nc"), "a\nb c\n"),
            (
                format!("<i {keep}>").repeat(100) + "a\nb" + &"</i>".repeat(100) + "c\nd",
                "a\nbc d\n",
            ),
        ] {
            assert_eq!(html_to_text(&html), text, "{html}");
        }
    }

    #[test]
    fn tables_images_and_invisible_parts() {
        assert_eq!(
            html_to_text("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>"),
            "a b\nc\n"
        );
        assert_eq!(
            html_to_text(
                "Our<img src=x alt=' A cat '>sleeps<img src=y><img src=z alt='IMG 1.JPG'>"
            ),
            "Our[image: A cat]sleeps\n"
        );
        assert_eq!(
            html_to_text("<div style='Display : NONE !important'>x<div>y</div></div>z"),
            "z\n"
        );
        assert_eq!(
            html_to_text("<style>x</style><script>y</script><title>t</title>z"),
            "z\n"
        );
        // Made for all programs but Outlook, which gets something else in a comment.
        assert_eq!(
            html_to_text("<a href='https://x.org/a' style='mso-hide:all'>Open</a>"),
            "Open <https://x.org/a>\n"
        );
        assert_eq!(
            html_to_text("<p style='display:none;display:block'>x</p>"),
            "x\n"
        );
    }

    #[test]
    fn text_stays_in_proportion() {
        let deep = "<blockquote>".repeat(64);
        for html in [
            format!("{deep}<pre>x{}y", "\n".repeat(40_000)),
            format!("{deep}<pre>{}", "x\n".repeat(40_000)),
            format!("{deep}x{}", "<br>".repeat(40_000)),
            format!("{deep}{}", "x<br>".repeat(40_000)),
            format!("{deep}{}", "x<p>".repeat(40_000)),
            format!("{deep}{}", "<hr>".repeat(40_000)),
            format!("{}{}", "<ul>".repeat(64), "<li>x".repeat(40_000)),
            "<pre>\n\nx".repeat(20_000),
            "<b style=white-space:pre>\n \n x".repeat(20_000),
        ] {
            let text = html_to_text(&html);
            let limit = 4 * html.len() + 1500;
            assert!(text.len() <= limit, "{} of {}", text.len(), html.len());
        }
        let deep = format!("{}x{}y", deep, "</blockquote>".repeat(63));
        assert_eq!(
            html_to_text(&deep),
            format!("{} x\n>\n> y\n", ">".repeat(MAX_MARKS))
        );
    }

    #[test]
    fn empty_lines_do_not_pile_up() {
        for html in [
            format!("a{}b", "<br>".repeat(9)),
            format!("<pre>a{}b", "\n".repeat(9)),
            format!("<p>a</p>{}<p>b</p>", "<br>".repeat(9)),
        ] {
            assert_eq!(html_to_text(&html), "a\n\n\n\nb\n", "{html}");
        }
        assert_eq!(
            html_to_text("<blockquote>a<br><br><br><br><br><br>b</blockquote>"),
            "> a\n>\n>\n>\n> b\n"
        );
    }
}
