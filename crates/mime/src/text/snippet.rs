//! Short forms of a message: the line shown in lists, and the words that are indexed.

use super::extract::{Options, extract};
use super::flowed::split_quote;
use super::quote::{
    attribution_lines, attribution_start, find_history, header_block, is_attribution,
    is_forward_marker, is_original_marker,
};
use crate::charset::truncate_str;
use std::borrow::Cow;

/// Characters in a snippet.
const SNIPPET: usize = 200;
/// Text that is looked at to find them. Enough to get past any header a client puts on top.
const SNIPPET_SOURCE: usize = 16 * 1024;
const SEARCH_LIMIT: usize = 256 * 1024;

/// Lines at the top of newsletters that say nothing about them.
const BOILERPLATE: &[&str] = &[
    "in your browser",
    "in browser",
    "view online",
    "view this email",
    "view as a web page",
    "web version",
    "webversion",
    "im browser",
    "online ansehen",
    "online-version",
    "onlineversion",
    "dans votre navigateur",
    "version en ligne",
    "en tu navegador",
    "en su navegador",
    "versión online",
    "nel browser",
    "nel tuo browser",
    "no navegador",
    "in uw browser",
    "in je browser",
    "w przeglądarce",
    "i webbläsaren",
    "trouble viewing",
    "problems viewing",
    "unable to view",
    "can't see this",
    "can’t see this",
];

/// The start of a message as a single line of about 200 characters, for lists and notifications.
/// Quotes, attributions and the headers of forwarded messages are skipped, as are the invisible
/// characters newsletters use as padding. If the sender wrote nothing at all, it shows the start
/// of what was quoted.
pub fn snippet(text: Option<&str>, html: Option<&str>) -> String {
    let from_html = html.map(|h| {
        // What is invisible in the message is often meant to be seen here.
        from_lines(&extract(
            h,
            &Options {
                links: false,
                hidden: true,
                limit: SNIPPET_SOURCE,
            },
        ))
    });
    match (from_html, text) {
        (Some(s), _) if !s.is_empty() => s,
        (_, Some(t)) => from_lines(&without_pictures(truncate_str(t, SNIPPET_SOURCE))),
        (s, None) => s.unwrap_or_default(),
    }
}

/// The start of a message in the words of its server (RFC 8970). Servers leave out what is quoted,
/// but not the line above it: "I will bring it. On 1 Jul 2003, Ann wrote:".
pub fn without_attribution(preview: &str) -> &str {
    let text = preview.trim_end();
    attribution_start(text)
        .and_then(|start| text.split_at_checked(start))
        .filter(|(_, last)| is_attribution(last))
        .map_or(text, |(own, _)| own.trim_end())
}

/// All words of a message for the search index, without markup and on a single line.
pub fn search_text(text: Option<&str>, html: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(html) = html {
        let words = extract(
            html,
            &Options {
                links: false,
                hidden: true,
                limit: SEARCH_LIMIT,
            },
        );
        collapse(&mut out, &words, SEARCH_LIMIT);
    }
    // The HTML of some messages is one large picture and only the text part says something.
    if let Some(text) = text
        && out.len() < 200
        && out.len() < text.len()
    {
        if !out.is_empty() {
            out.push(' ');
        }
        let text = truncate_str(text, 4 * SEARCH_LIMIT);
        collapse(&mut out, &without_pictures(text), SEARCH_LIMIT);
    }
    out
}

/// Removes what Outlook and Google write in place of pictures: `[cid:image001.png@01D5]` and
/// `[image: image.png]`.
fn without_pictures(text: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((start, end)) = picture(rest) {
        out.push_str(rest.get(..start).unwrap_or_default());
        rest = rest.get(end..).unwrap_or_default();
    }
    if out.is_empty() && rest.len() == text.len() {
        return Cow::Borrowed(text);
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Where the first of them is.
fn picture(text: &str) -> Option<(usize, usize)> {
    memchr::memchr_iter(b'[', text.as_bytes()).find_map(|start| {
        let rest = truncate_str(text.get(start..)?, 300);
        if !rest.starts_with("[cid:") && !rest.starts_with("[image: ") {
            return None;
        }
        let end = rest.find([']', '\n'])?;
        let closed = rest.get(end..)?.starts_with(']');
        closed.then_some((start, start + end + 1))
    })
}

fn from_lines(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let end = lines
        .iter()
        .position(|l| *l == "-- ")
        .unwrap_or(lines.len());
    let own = lines.get(..end).unwrap_or(&lines);

    let history = find_history(own).map_or(own.len(), |(start, _)| start);
    let mut kept = own_lines(own.get(..history).unwrap_or(own));
    let mut out = join(&mut kept);
    if out.is_empty() {
        out = join(&mut original_lines(&lines));
    }
    out
}

fn is_blank(line: &str) -> bool {
    line.chars().all(|c| c.is_whitespace() || is_padding(c))
}

/// Drops quoted lines and their attribution.
fn own_lines<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut kept: Vec<&str> = Vec::new();
    let mut quoted = false;
    for line in lines {
        let is_quote = split_quote(line).0 > 0;
        if is_quote && !quoted {
            let n = attribution_lines(&kept);
            kept.truncate(kept.len() - n);
        }
        quoted = is_quote;
        if !is_quote {
            kept.push(line);
        }
    }
    // An attribution whose quote was cut off, or came as something other than a quote.
    let n = attribution_lines(&kept);
    kept.truncate(kept.len() - n);
    without_headers(&kept)
}

/// Drops the copied header of a forwarded message, after the usual marker or at the top.
fn without_headers<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut kept = Vec::with_capacity(lines.len());
    let mut rest = lines;
    let mut at_top = true;
    while let Some((line, more)) = rest.split_first() {
        let marker = is_forward_marker(line);
        if marker || (at_top && !is_blank(line)) {
            let copied = if marker { more } else { rest };
            let blank = copied.iter().take_while(|l| is_blank(l)).count();
            let header = header_block(copied.iter().skip(blank).copied());
            if let Some(n) = header {
                rest = copied.get(blank + n..).unwrap_or_default();
                at_top = false;
                continue;
            }
            at_top = false;
        }
        if !marker {
            kept.push(*line);
        }
        rest = more;
    }
    kept
}

/// What was quoted or forwarded, for messages that consist of nothing else.
fn original_lines<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let unquoted: Vec<&str> = lines
        .iter()
        .map(|l| split_quote(l).1.trim_start())
        .skip_while(|l| is_blank(l) || is_original_marker(l) || is_rule(l))
        .collect();
    let mut kept = without_headers(&unquoted);
    if let Some(at) = kept.iter().take(3).position(|l| is_attribution(l)) {
        kept.drain(..=at);
    }
    kept
}

fn is_rule(line: &str) -> bool {
    line.len() >= 5 && line.bytes().all(|b| matches!(b, b'-' | b'_' | b'=' | b'*'))
}

fn join(lines: &mut Vec<&str>) -> String {
    let mut seen = 0;
    lines.retain(|line| {
        if is_blank(line) || is_rule(line) {
            return false;
        }
        seen += 1;
        seen > 6 || !is_boilerplate(line)
    });
    let mut out = String::new();
    for line in lines {
        collapse(&mut out, line, SNIPPET * 4);
        out.push(' ');
        if out.chars().nth(SNIPPET).is_some() {
            break;
        }
    }
    if let Some((end, _)) = out.char_indices().nth(SNIPPET) {
        out.truncate(end);
    }
    out.truncate(out.trim_end().len());
    out
}

fn is_boilerplate(line: &str) -> bool {
    line.len() <= 160 && {
        let lower = line.to_lowercase();
        BOILERPLATE.iter().any(|b| lower.contains(b))
    }
}

/// Characters that take no space or show nothing. Newsletters add hundreds of them behind the
/// preview text to keep the rest of the message out of it.
pub(crate) fn is_padding(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffc}'
    )
}

/// Appends `text` with white space collapsed and padding removed, up to a total of `max` bytes.
pub(crate) fn collapse(out: &mut String, text: &str, max: usize) {
    let mut chars = text.chars().peekable();
    let mut gap = false;
    while let Some(c) = chars.next() {
        if out.len() >= max {
            return;
        }
        if c.is_whitespace() || c == '\u{2800}' {
            gap = true;
            continue;
        }
        if c.is_control() {
            continue;
        }
        if is_padding(c) {
            // Joiners inside a word are part of it: in Persian, and in emoji of several parts.
            let joins = matches!(c, '\u{200c}' | '\u{200d}')
                && !gap
                && !out.is_empty()
                && chars
                    .peek()
                    .is_some_and(|n| !n.is_whitespace() && !is_padding(*n));
            if joins {
                out.push(c);
            }
            continue;
        }
        if gap && !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        gap = false;
        out.push(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> String {
        snippet(Some(t), None)
    }
    fn html(h: &str) -> String {
        snippet(None, Some(h))
    }

    #[test]
    fn pictures_are_not_words() {
        let text =
            "[cid:image001.png@01D5A3]\r\nSee [image: image.png] the [draft] and [cid:x\n] now";
        assert_eq!(
            snippet(Some(text), None),
            "See the [draft] and [cid:x ] now"
        );
        assert_eq!(
            search_text(Some(text), None),
            "See the [draft] and [cid:x ] now"
        );
        let html = "<img src='cid:1' alt='blueball.png'>Die Hasen <img src='cid:2' alt='A frog'>";
        assert_eq!(snippet(None, Some(html)), "Die Hasen A frog");
        // Outlook sends both, and there is nothing to say about this one.
        assert_eq!(
            snippet(
                Some("[cid:1]\n\n[cid:2]"),
                Some("<img src='cid:1'><img src='cid:2'>")
            ),
            ""
        );
        let many = "[cid:".repeat(100_000);
        let took = crate::busy::busy(|| drop(search_text(Some(&many), None)));
        assert!(took.as_secs() < 10, "{took:?}");
    }

    #[test]
    fn plain_messages() {
        assert_eq!(
            text("Hi Bob,\r\n\r\nhow   are\tyou?\r\n-- \r\nAnn"),
            "Hi Bob, how are you?"
        );
        assert_eq!(
            html("<div>Hi Bob,</div><div>how are <b>you</b>?</div>"),
            "Hi Bob, how are you?"
        );
        assert_eq!(snippet(None, None), "");
        assert_eq!(text(&"wort ".repeat(500)).chars().count(), 199);
        assert_eq!(text(&"日本".repeat(500)).chars().count(), 200);
    }

    #[test]
    fn quotes_and_attributions_are_skipped() {
        assert_eq!(
            text("Yes.\n\nOn Tue, 1 Jul 2003, Ann wrote:\n> Really?\n> Sure?"),
            "Yes."
        );
        assert_eq!(text("> Really?\n\nYes."), "Yes.");
        assert_eq!(
            html(
                "<div>Yes.</div><div class=gmail_quote><div class=gmail_attr>On Tue, 1 Jul 2003 at 10:52, Ann wrote:<br></div><blockquote class=gmail_quote>Really?</blockquote></div>"
            ),
            "Yes."
        );
        assert_eq!(
            text("Ok.\n\n-----Original Message-----\nFrom: Ann\nSent: Tuesday\nTo: Bob\n\nHello"),
            "Ok."
        );
    }

    #[test]
    fn a_server_that_shows_the_line_above_a_quote() {
        for (preview, own) in [
            (
                "I will bring it. On Wed Dec 23 2026, Yuki wrote:",
                "I will bring it.",
            ),
            (
                "Ja. Am 1. Juli 2003 um 10:52 schrieb Ann <a@x.org>: ",
                "Ja.",
            ),
            // That is all there is.
            (
                "On Wed Dec 23 2026, Yuki wrote:",
                "On Wed Dec 23 2026, Yuki wrote:",
            ),
            // And these are the words of the sender.
            (
                "See you On 24 Dec, as Ann wrote",
                "See you On 24 Dec, as Ann wrote",
            ),
            ("", ""),
        ] {
            assert_eq!(without_attribution(preview), own, "{preview}");
        }
    }

    #[test]
    fn messages_without_own_text_show_the_original() {
        assert_eq!(text("On Tue, 1 Jul 2003, Ann wrote:\n> Really?"), "Really?");
        let forward = "---------- Forwarded message ---------\nFrom: Ann <a@x.org>\nDate: Tue, 1 Jul 2003\nSubject: Hi\nTo: Bob\n\nHello Bob";
        assert_eq!(text(forward), "Hello Bob");
        assert_eq!(text(&format!("FYI\n\n{forward}")), "FYI Hello Bob");
        assert_eq!(
            text("I forwarded message 3 to you."),
            "I forwarded message 3 to you."
        );
        assert_eq!(
            html(
                "<div>From: Ann<br>Sent: Tuesday<br>To: Bob<br>Subject: Hi<br><br></div><p>Hello</p>"
            ),
            "Hello"
        );
    }

    #[test]
    fn preview_text_of_newsletters() {
        let padding = "&#847; &zwnj; &nbsp; &#8199; &shy; &#65279; ".repeat(100);
        assert_eq!(
            html(&format!(
                "<style>.a{{}}</style><div style='display:none'>50% off today{padding}</div><a href=x>View in browser</a><h1>Summer sale</h1>"
            )),
            "50% off today Summer sale"
        );
    }

    #[test]
    fn joiners_inside_words_survive() {
        assert_eq!(
            text("👩\u{200d}💻 می\u{200c}خواهم \u{200d} x"),
            "👩\u{200d}💻 می\u{200c}خواهم x"
        );
    }

    #[test]
    fn search_text_has_everything_that_can_be_read() {
        let html = "<p>One</p><blockquote>two</blockquote><td>three<td>four";
        assert_eq!(search_text(None, Some(html)), "One > two three four");
        assert_eq!(search_text(Some("a\n\n b"), None), "a b");
        // The text part repeats the HTML, unless that is little more than a picture.
        assert_eq!(
            search_text(Some("one two three"), Some(html)),
            "One > two three four"
        );
        assert_eq!(
            search_text(
                Some("Summer sale, everything must go"),
                Some("<img src=x alt='Sale'>")
            ),
            "Sale Summer sale, everything must go"
        );
        let long = "word ".repeat(200_000);
        assert!(search_text(Some(&long), None).len() <= SEARCH_LIMIT);
    }
}
