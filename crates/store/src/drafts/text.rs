//! The text of what somebody writes, for lists and for searching.

use crate::text::clip;

/// More than anybody writes. Pasted pages can be longer; the message itself keeps all of it.
const MAX: usize = 1024 * 1024;

/// The text in HTML from the composer. Not meant for showing a message: tables and lists lose their
/// form, and only the few entities are known that browsers use when they write HTML.
pub(super) fn of_html(html: &str) -> String {
    let mut out = Text(String::with_capacity(html.len().min(MAX)));
    let mut rest = html;
    while out.0.len() < MAX {
        let Some(at) = rest.find(['<', '&']) else {
            out.push(rest);
            break;
        };
        let (plain, special) = rest.split_at(at);
        out.push(plain);
        rest = if special.starts_with('&') {
            entity(special, &mut out)
        } else {
            tag(special, &mut out)
        };
    }
    out.0.truncate(out.0.trim_end().len());
    out.0
}

/// Plain text the way the composer would have written it.
pub(crate) fn to_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        out.push_str("<div>");
        for c in line.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                _ => out.push(c),
            }
        }
        out.push_str(if line.is_empty() {
            "<br></div>"
        } else {
            "</div>"
        });
    }
    out
}

/// Text in which every run of blanks counts as one.
struct Text(String);

impl Text {
    fn push(&mut self, s: &str) {
        for c in clip(s, MAX.saturating_sub(self.0.len())).chars() {
            if !c.is_whitespace() {
                self.0.push(c);
            } else if !self.0.is_empty() && !self.0.ends_with([' ', '\n']) {
                self.0.push(' ');
            }
        }
    }

    fn new_line(&mut self) {
        self.0.truncate(self.0.trim_end_matches(' ').len());
        if !self.0.is_empty() {
            self.0.push('\n');
        }
    }

    fn block(&mut self) {
        if !self.0.ends_with('\n') {
            self.new_line();
        }
    }
}

/// `s` starts with `&`. Returns what follows.
fn entity<'a>(s: &'a str, out: &mut Text) -> &'a str {
    // Looking further would take forever in a text full of ampersands.
    let end = clip(&s[1..], 9).find(';');
    let found = end.and_then(|end| {
        let (name, after) = (&s[1..=end], &s[end + 2..]);
        let c = match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => ' ',
            _ => {
                let number = name.strip_prefix('#')?;
                let n = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => number.parse(),
                };
                char::from_u32(n.ok()?).filter(|c| !c.is_control())?
            }
        };
        Some((c, after))
    });
    let Some((c, after)) = found else {
        out.0.push('&');
        return &s[1..];
    };
    out.push(c.encode_utf8(&mut [0; 4]));
    after
}

/// `s` starts with `<`. Returns what follows.
fn tag<'a>(s: &'a str, out: &mut Text) -> &'a str {
    if let Some(comment) = s.strip_prefix("<!--") {
        return comment.split_once("-->").map_or("", |(_, after)| after);
    }
    let inside = &s[1..];
    if !inside.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) {
        out.0.push('<');
        return inside;
    }
    let after = &inside[end_of_tag(inside)..];
    let name = inside.strip_prefix('/').unwrap_or(inside);
    let name = &name[..name
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(name.len())];
    let is = |names: &[&str]| names.iter().any(|n| name.eq_ignore_ascii_case(n));
    if is(&["style", "script", "title"]) && !inside.starts_with('/') {
        // Not text. The end tag is read as any other.
        return after
            .match_indices("</")
            .find(|(at, _)| starts_with(&after[at + 2..], name))
            .map_or("", |(at, _)| &after[at..]);
    }
    if is(&["br"]) {
        out.new_line();
    } else if is(&["td", "th"]) {
        out.push(" ");
    } else if is(&[
        "div",
        "p",
        "li",
        "ul",
        "ol",
        "tr",
        "table",
        "blockquote",
        "pre",
        "hr",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
    ]) {
        out.block();
    }
    after
}

fn starts_with(s: &str, name: &str) -> bool {
    s.get(..name.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(name))
}

/// The position after the `>` that closes a tag; one in quotes does not.
fn end_of_tag(s: &str) -> usize {
    let mut quote = None;
    for (at, b) in s.bytes().enumerate() {
        match (quote, b) {
            (None, b'>') => return at + 1,
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), _) if q == b => quote = None,
            _ => {}
        }
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_of_a_draft() {
        for (html, text) in [
            (
                "<div>Dear Ann,</div><div><br></div><div>see <b>you</b>&nbsp;at&nbsp; one.</div>",
                "Dear Ann,\n\nsee you at one.",
            ),
            (
                "a < b &amp;&amp; c &lt; d &#8211; &#x2013; &unknown; & e",
                "a < b && c < d – – &unknown; & e",
            ),
            ("<img alt=\"a > b\" src='x>y'>picture", "picture"),
            (
                "<style>p > a { color: red }</style><!-- <p>no</p> -->x<SCRIPT>if (a</b) {}</SCRIPT >y",
                "xy",
            ),
            (
                "one\r\n\t two<ul><li>three</li><li>four</li></ul>",
                "one two\nthree\nfour",
            ),
            ("<table><tr><td>1</td><td>2</td></tr></table>", "1 2"),
            ("&#0;&#x110000;&;", "&#0;&#x110000;&;"),
            ("  ", ""),
        ] {
            assert_eq!(of_html(html), text, "{html}");
        }
    }

    /// What a page can consist of that is broken, or was made to keep us busy.
    const PIECES: [&str; 12] = [
        "x",
        "<",
        "&",
        "<style>",
        "<!--",
        "</",
        "<a href=\"",
        "&#x",
        "<p",
        "&amp",
        "é<",
        "</style",
    ];

    #[test]
    fn the_text_of_a_huge_page_is_cut() {
        for piece in PIECES {
            let s = piece.repeat(2 * MAX / piece.len());
            assert!(of_html(&s).len() <= MAX + 4, "{piece}");
        }
        assert_eq!(
            of_html(&"<style></style>x".repeat(50_000)),
            "x".repeat(50_000)
        );
    }

    /// A long text may not take more work than sixteen short ones that are as long together. Only what
    /// this thread does counts, because the machine may have a lot to do besides.
    #[cfg(target_os = "linux")]
    #[test]
    fn broken_html_is_read_once() {
        /// In hundredths of a second.
        fn worked() -> u64 {
            let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap();
            // The name of the thread comes before that, and can contain anything.
            let fields = stat.rsplit_once(')').unwrap().1.split_whitespace();
            let user_and_system = fields.skip(11).take(2);
            user_and_system.map(|n| n.parse::<u64>().unwrap()).sum()
        }
        for piece in PIECES {
            let work = |len: usize, times: usize| {
                let s = piece.repeat(len / piece.len());
                let before = worked();
                for _ in 0..times {
                    std::hint::black_box(of_html(&s));
                }
                worked() - before
            };
            let (short, long) = (work(MAX / 16, 16), work(MAX, 1));
            assert!(long <= 4 * short + 20, "{piece}: {short}, then {long}");
        }
    }

    #[test]
    fn plain_text_stays_what_it_is() {
        assert_eq!(
            to_html("a < b & c\n\n<b>x</b>"),
            "<div>a &lt; b &amp; c</div><div><br></div><div>&lt;b&gt;x&lt;/b&gt;</div>"
        );
        assert_eq!(
            of_html(&to_html("Dear &amp; <all>\nyours")),
            "Dear &amp; <all>\nyours"
        );
        assert_eq!(to_html(""), "");
    }
}
