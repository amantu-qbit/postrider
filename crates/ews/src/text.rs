//! Plain text to HTML and back, for the automatic reply. Outlook keeps it in HTML, here it is
//! written in a small window.

/// Texts are cut off here. No reply is that long.
const MAX: usize = 256 * 1024;

/// Text that looks the same in a browser.
pub(crate) fn to_html(text: &str) -> String {
    let text = text
        .get(..text.floor_char_boundary(MAX))
        .unwrap_or_default();
    let mut out = String::with_capacity(text.len() + 64);
    out.push_str("<html><body><div>");
    // Where a browser would leave a space out.
    let mut is_blank = true;
    for c in text.chars() {
        match c {
            '\r' => continue,
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' => out.push_str("<br>\n"),
            ' ' | '\t' if is_blank => out.push_str("&nbsp;"),
            '\t' => out.push(' '),
            c => out.push(c),
        }
        is_blank = matches!(c, ' ' | '\t' | '\n');
    }
    out.push_str("</div></body></html>");
    out
}

/// The text that a reader of the HTML sees, without formatting.
pub(crate) fn from_html(html: &str) -> String {
    let mut rest = html
        .get(..html.floor_char_boundary(MAX))
        .unwrap_or_default();
    let mut out = Out::default();
    while let Some(at) = rest.find(['<', '&']) {
        let (text, special) = rest.split_at(at);
        out.text(text);
        rest = if let Some(after) = special.strip_prefix('&') {
            let (c, after) = entity(after);
            out.character(c);
            after
        } else if let Some(comment) = special.strip_prefix("<!--") {
            comment.split_once("-->").map_or("", |(_, after)| after)
        } else {
            tag(special, &mut out)
        };
    }
    out.text(rest);
    let lines: Vec<&str> = out.0.split('\n').map(str::trim_end).collect();
    lines.join("\n").trim_matches('\n').to_owned()
}

/// Goes over a tag and returns what follows it.
fn tag<'a>(html: &'a str, out: &mut Out) -> &'a str {
    let Some((tag, after)) = html.split_once('>') else {
        return "";
    };
    let closes = tag.starts_with("</");
    let name = tag.trim_start_matches(['<', '/']);
    let end = name
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(name.len());
    let name = name.get(..end).unwrap_or_default().to_ascii_lowercase();
    match name.as_str() {
        "br" => out.0.push('\n'),
        // A block begins and ends a line.
        "p" | "div" | "li" | "ul" | "ol" | "tr" | "table" | "blockquote" | "h1" | "h2" | "h3"
        | "h4" => {
            out.new_line();
        }
        // For programs, not for readers.
        "style" | "script" | "title" if !closes => {
            let end = format!("</{name}");
            let mut windows = after.as_bytes().windows(end.len());
            let at = windows.position(|w| w.eq_ignore_ascii_case(end.as_bytes()));
            return at.and_then(|at| after.get(at..)).unwrap_or_default();
        }
        _ => {}
    }
    after
}

#[derive(Default)]
struct Out(String);

impl Out {
    fn text(&mut self, text: &str) {
        for c in text.chars() {
            // A line break in the source is a space, and several spaces are one.
            if !matches!(c, ' ' | '\t' | '\r' | '\n') {
                self.0.push(c);
            } else if !self.0.is_empty() && !self.0.ends_with([' ', '\n']) {
                self.0.push(' ');
            }
        }
    }

    fn character(&mut self, c: char) {
        self.0.push(if c == '\u{a0}' { ' ' } else { c });
    }

    /// A paragraph with nothing but a hard space in it is an empty line.
    fn new_line(&mut self) {
        if !self.0.is_empty() && !self.0.ends_with('\n') {
            self.0.push('\n');
        }
    }
}

/// The character with this name, and what follows it. An `&` that begins no name is just that.
fn entity(text: &str) -> (char, &str) {
    let end = text.bytes().take(10).position(|b| b == b';');
    let Some((name, after)) = end.and_then(|end| text.split_at_checked(end)) else {
        return ('&', text);
    };
    let c = match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        "auml" => Some('ä'),
        "ouml" => Some('ö'),
        "uuml" => Some('ü'),
        "Auml" => Some('Ä'),
        "Ouml" => Some('Ö'),
        "Uuml" => Some('Ü'),
        "szlig" => Some('ß'),
        "eacute" => Some('é'),
        "egrave" => Some('è'),
        "agrave" => Some('à'),
        "ccedil" => Some('ç'),
        "ntilde" => Some('ñ'),
        "euro" => Some('€'),
        "ndash" => Some('–'),
        "mdash" => Some('—'),
        "lsquo" => Some('‘'),
        "rsquo" => Some('’'),
        "ldquo" => Some('“'),
        "rdquo" => Some('”'),
        "hellip" => Some('…'),
        _ => {
            let number = name
                .strip_prefix('#')
                .and_then(|n| match n.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => n.parse().ok(),
                });
            number.and_then(char::from_u32).filter(|c| !c.is_control())
        }
    };
    match c {
        Some(c) => (c, after.strip_prefix(';').unwrap_or(after)),
        None => ('&', text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::seq::IndexedRandom;
    use rand::{RngExt, SeedableRng};

    #[test]
    fn reads_what_others_write() {
        for (html, text) in [
            ("I am away.", "I am away."),
            ("", ""),
            ("a < b & c", "a"),
            (
                "<html>\r\n<head><style>p { color: red }</style><title>x</title></head><body>\r\n\
                 <p class=\"MsoNormal\">Sch&#246;ne <b>Gr&uuml;&szlig;e</b>,<br>\r\nAnna</p>\r\n<p>&nbsp;</p>\
                 <div>Bye &amp;&nbsp;&lt;3</div><!-- <p>no</p> --></body></html>",
                "Schöne Grüße,\nAnna\n\nBye & <3",
            ),
            ("<div>one</div><div>two</div>", "one\ntwo"),
            ("<ul><li>one<li>two</ul>three", "one\ntwo\nthree"),
            (
                "a&unknown;b &#0; &#x110000; &",
                "a&unknown;b &#0; &#x110000; &",
            ),
            ("<script>if (a < b) { }</script>x<style>", "x"),
            ("cut <a href=", "cut"),
        ] {
            assert_eq!(from_html(html), text, "{html}");
        }
    }

    #[test]
    fn nothing_is_lost_on_the_way() {
        let mut rng = rand::rngs::SmallRng::seed_from_u64(3);
        let pieces = [
            "a",
            "Grüße",
            " ",
            "  ",
            "\n",
            "&",
            "&amp;",
            "<b>",
            "<",
            ">",
            "\"",
            ";",
            "\u{1f600}",
            "-->",
        ];
        for _ in 0..2000 {
            let n = rng.random_range(0..12);
            let text: String = (0..n).map(|_| *pieces.choose(&mut rng).unwrap()).collect();
            let expected: Vec<&str> = text.split('\n').map(str::trim_end).collect();
            assert_eq!(
                from_html(&to_html(&text)),
                expected.join("\n").trim_matches('\n'),
                "{text:?}"
            );
        }
    }

    #[test]
    fn endures_anything() {
        let mut rng = rand::rngs::SmallRng::seed_from_u64(4);
        let pieces = [
            "<", ">", "&", ";", "#", "x", "<!--", "-->", "</", "<style", "ß", "\0", "\n", "p",
            "&#x", "&nbsp;",
        ];
        for _ in 0..5000 {
            let n = rng.random_range(0..20);
            let html: String = (0..n).map(|_| *pieces.choose(&mut rng).unwrap()).collect();
            from_html(&html);
        }
        assert!(from_html(&"ß".repeat(MAX)).len() <= MAX);
        assert!(to_html(&"&".repeat(MAX * 2)).len() < 6 * MAX);
    }
}
