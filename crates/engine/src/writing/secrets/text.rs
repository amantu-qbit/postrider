//! The text in HTML that `clean_html` has written, for comparing it. Nothing is left out, not even what cannot be
//! seen, because the recipient could find it.

/// Words that stand next to each other. Lines end with `\n`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stream {
    pub text: String,
    /// It is in the quote of a message.
    pub in_quote: bool,
    /// Otherwise it is the address of a link or something like that.
    pub is_text: bool,
}

/// These can be in the middle of a word.
const INLINE: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "big", "cite", "code", "del", "dfn", "em", "font", "i", "ins",
    "kbd", "mark", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup", "tt", "u",
    "var", "wbr",
];
/// They have no end.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
/// Attributes that say something. `data-src` is a picture that was not loaded.
const TELLING: &[&str] = &["href", "alt", "title", "data-src", "src"];

pub(super) fn streams(html: &str) -> Vec<Stream> {
    let mut out = Vec::new();
    let mut now = Stream {
        text: String::new(),
        in_quote: false,
        is_text: true,
    };
    // How many elements are open, and how many were where the quote began.
    let (mut depth, mut quote) = (0u32, None);
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        let (text, tag) = rest.split_at(at);
        decode(text, &mut now.text);
        let end = end_of_tag(tag);
        let (tag, after) = tag.split_at(end);
        rest = after;
        let inner = tag.trim_start_matches('<').trim_end_matches('>');
        let (is_end, inner) = match inner.strip_prefix('/') {
            Some(inner) => (true, inner),
            None => (false, inner),
        };
        let length = inner
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(inner.len());
        let (name, attributes) = inner.split_at(length);
        let name = name.to_ascii_lowercase();
        if !INLINE.contains(&name.as_str()) {
            now.text.push('\n');
        }
        if is_end {
            depth = depth.saturating_sub(1);
            if quote.is_some_and(|q| depth <= q) {
                quote = None;
                let next = Stream {
                    text: String::new(),
                    in_quote: false,
                    is_text: true,
                };
                out.push(std::mem::replace(&mut now, next));
            }
            continue;
        }
        let mut is_quote = false;
        for_each_attribute(attributes, |name, value| {
            if name == "class" {
                is_quote = value.split_ascii_whitespace().any(|c| c == "gmail_quote");
            } else if TELLING.contains(&name) && !value.starts_with("data:") {
                out.push(Stream {
                    text: value.to_owned(),
                    in_quote: quote.is_some(),
                    is_text: false,
                });
            }
        });
        if VOID.contains(&name.as_str()) {
            continue;
        }
        if is_quote && quote.is_none() {
            quote = Some(depth);
            let next = Stream {
                text: String::new(),
                in_quote: true,
                is_text: true,
            };
            out.push(std::mem::replace(&mut now, next));
        }
        depth += 1;
    }
    decode(rest, &mut now.text);
    out.push(now);
    out.retain(|s| s.text.contains(char::is_alphanumeric));
    out
}

/// Behind the `>`, which can also be part of a value.
fn end_of_tag(tag: &str) -> usize {
    let mut open = None;
    for (at, b) in tag.bytes().enumerate() {
        match (open, b) {
            (None, b'>') => return at + 1,
            (None, b'"' | b'\'') => open = Some(b),
            (Some(quote), _) if quote == b => open = None,
            _ => {}
        }
    }
    tag.len()
}

fn for_each_attribute(mut rest: &str, mut found: impl FnMut(&str, &str)) {
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let Some(end) = rest.find(|c: char| c.is_whitespace() || c == '=') else {
            return;
        };
        let (name, after) = rest.split_at(end);
        let Some(value) = after.trim_start().strip_prefix('=').map(str::trim_start) else {
            rest = after;
            continue;
        };
        let (value, after) = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let value = value.get(1..).unwrap_or_default();
                value.split_once(quote).unwrap_or((value, ""))
            }
            _ => value.split_at(value.find(char::is_whitespace).unwrap_or(value.len())),
        };
        let mut plain = String::new();
        decode(value, &mut plain);
        found(&name.to_ascii_lowercase(), &plain);
        rest = after;
    }
}

/// Text with its entities replaced.
fn decode(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        let (before, entity) = rest.split_at(at);
        out.push_str(before);
        let end = entity.bytes().take(12).position(|b| b == b';');
        let known = end.and_then(|end| Some((character(entity.get(1..end)?)?, end + 1)));
        let (c, length) = known.unwrap_or(('&', 1));
        out.push(c);
        rest = entity.get(length..).unwrap_or_default();
    }
    out.push_str(rest);
}

fn character(entity: &str) -> Option<char> {
    let number = |digits: &str, radix| {
        u32::from_str_radix(digits, radix)
            .ok()
            .and_then(char::from_u32)
    };
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        "shy" => Some('\u{ad}'),
        _ => match entity.strip_prefix('#')? {
            hex if hex.starts_with(['x', 'X']) => number(hex.get(1..)?, 16),
            decimal => number(decimal, 10),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(html: &str) -> Vec<(String, bool, bool)> {
        streams(html)
            .into_iter()
            .map(|s| (s.text.trim().to_owned(), s.in_quote, s.is_text))
            .collect()
    }

    #[test]
    fn formatting_does_not_cut_words_and_blocks_do() {
        assert_eq!(
            texts("<div>se<b>cr</b>et<br>plan</div>"),
            [("secret\nplan".into(), false, true)]
        );
        assert_eq!(
            texts("a&amp;b &#60;c&#x3e; &unknown; &"),
            [("a&b <c> &unknown; &".into(), false, true)]
        );
        assert_eq!(
            texts("<p title='a > b'>c"),
            [("a > b".into(), false, false), ("c".into(), false, true)]
        );
        assert_eq!(texts("<div><br></div> <hr>"), []);
    }

    #[test]
    fn a_quote_ends_where_it_ends() {
        let html = "mine<div class=\"x gmail_quote\">On Monday<blockquote class=\"gmail_quote\">theirs<br><img alt=\"chart\">\
                    <div>more</div></blockquote></div><div>mine again</div>";
        assert_eq!(
            texts(html),
            [
                ("mine".into(), false, true),
                ("chart".into(), true, false),
                ("On Monday\ntheirs\n\n\nmore".into(), true, true),
                ("mine again".into(), false, true),
            ]
        );
    }

    #[test]
    fn broken_html_is_still_text() {
        for (html, want) in [
            ("a <b", "a"),
            ("<a href=\"x", "x"),
            ("</div></div>text", "text"),
            ("<div class=gmail_quote>x</div></div>y", "x"),
            ("<<div>>z", ">z"),
        ] {
            assert_eq!(
                texts(html).first().map(|t| t.0.as_str()),
                Some(want),
                "{html}"
            );
        }
        let deep = "<div>".repeat(100_000) + "end";
        assert_eq!(texts(&deep), [("end".into(), false, true)]);
    }
}
