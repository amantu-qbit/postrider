//! The readable text of an HTML mail, for the index.
//!
//! This is no parser. Nobody sees the result, so all that matters is where words begin and end, and
//! that style sheets do not end up between them. It reads every byte once, whatever is written there.

/// Tags inside of words. All others separate them.
const INLINE: &[&str] = &[
    "a", "abbr", "acronym", "b", "bdi", "bdo", "big", "cite", "code", "del", "dfn", "em", "font",
    "i", "ins", "kbd", "mark", "nobr", "q", "s", "samp", "small", "span", "strike", "strong",
    "sub", "sup", "tt", "u", "var", "wbr",
];
/// What stands in these is no text.
const SILENT: &[&str] = &["script", "style", "title"];

/// Names of the letters from U+00C0 to U+00FF. Many programs still write them.
const LETTERS: [&str; 64] = [
    "Agrave", "Aacute", "Acirc", "Atilde", "Auml", "Aring", "AElig", "Ccedil", "Egrave", "Eacute",
    "Ecirc", "Euml", "Igrave", "Iacute", "Icirc", "Iuml", "ETH", "Ntilde", "Ograve", "Oacute",
    "Ocirc", "Otilde", "Ouml", "times", "Oslash", "Ugrave", "Uacute", "Ucirc", "Uuml", "Yacute",
    "THORN", "szlig", "agrave", "aacute", "acirc", "atilde", "auml", "aring", "aelig", "ccedil",
    "egrave", "eacute", "ecirc", "euml", "igrave", "iacute", "icirc", "iuml", "eth", "ntilde",
    "ograve", "oacute", "ocirc", "otilde", "ouml", "divide", "oslash", "ugrave", "uacute", "ucirc",
    "uuml", "yacute", "thorn", "yuml",
];
/// Others that can be part of a word, or join one.
const OTHERS: &[(&str, char)] = &[
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("shy", '\u{ad}'),
    ("zwj", '\u{200d}'),
    ("zwnj", '\u{200c}'),
    ("OElig", 'Œ'),
    ("oelig", 'œ'),
    ("Scaron", 'Š'),
    ("scaron", 'š'),
    ("Yuml", 'Ÿ'),
];
/// Longer than any name or number that means something.
const MAX_ENTITY: usize = 32;

/// What one reads in it, up to about `max` bytes.
pub(super) fn text(html: &str, max: usize) -> String {
    let mut out = String::with_capacity(max.min(html.len() / 2));
    let mut rest = html;
    while !rest.is_empty() && out.len() < max {
        let (plain, special) = rest.split_at(rest.find(['<', '&']).unwrap_or(rest.len()));
        out.push_str(plain);
        rest = match special.strip_prefix('<') {
            Some(after) => tag(after, &mut out),
            None => match special.strip_prefix('&') {
                Some(after) => entity(after, &mut out),
                None => break,
            },
        };
    }
    out
}

/// After a `<`. Returns what follows the tag.
fn tag<'a>(after: &'a str, out: &mut String) -> &'a str {
    if let Some(comment) = after.strip_prefix("!--") {
        return comment.split_once("-->").map_or("", |(_, rest)| rest);
    }
    let closing = after.strip_prefix('/');
    let named = closing.unwrap_or(after);
    let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | ':');
    let (name, rest) = named.split_at(named.find(|c| !is_name(c)).unwrap_or(named.len()));
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return match after.starts_with(['!', '?', '/']) {
            true => after.split_once('>').map_or("", |(_, rest)| rest),
            // `a < b`
            false => {
                out.push('<');
                after
            }
        };
    }
    let is = |list: &[&str]| list.iter().any(|n| n.eq_ignore_ascii_case(name));
    if !is(INLINE) {
        out.push(' ');
    }
    let rest = rest.get(attributes(rest)..).unwrap_or_default();
    if closing.is_none() && is(SILENT) {
        silence(rest, name)
    } else {
        rest
    }
}

/// Length of what stands between the name of a tag and its end, which is included.
fn attributes(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut at = 0;
    // Quotation marks only mean something behind an `=`.
    let mut value = false;
    while let Some(b) = bytes.get(at) {
        at += 1;
        match b {
            b'>' => return at,
            b'"' | b'\'' if value => {
                let rest = bytes.get(at..).unwrap_or_default();
                let Some(n) = rest.iter().position(|c| c == b) else {
                    return s.len();
                };
                at += n + 1;
                value = false;
            }
            b'=' => value = true,
            b if b.is_ascii_whitespace() => {}
            _ => value = false,
        }
    }
    s.len()
}

/// Skips everything up to the end tag of this name.
fn silence<'a>(mut s: &'a str, name: &str) -> &'a str {
    while let Some((_, after)) = s.split_once("</") {
        if after
            .get(..name.len())
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
        {
            return after.split_once('>').map_or("", |(_, rest)| rest);
        }
        s = after;
    }
    ""
}

/// After a `&`. Returns what follows the entity.
fn entity<'a>(after: &'a str, out: &mut String) -> &'a str {
    let head = crate::text::clip(after, MAX_ENTITY);
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '#';
    let end = head.find(|c| !is_part(c)).unwrap_or(head.len());
    let (name, rest) = after.split_at(end);
    let Some(rest) = rest.strip_prefix(';').filter(|_| !name.is_empty()) else {
        out.push('&');
        return after;
    };
    let number = name
        .strip_prefix('#')
        .map(|n| match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => n.parse(),
        });
    let letter = LETTERS
        .iter()
        .position(|n| *n == name)
        .and_then(|i| u32::try_from(i).ok());
    let c = match number {
        Some(code) => code.ok().and_then(char::from_u32),
        None => match OTHERS.iter().find(|(n, _)| *n == name) {
            Some((_, c)) => Some(*c),
            None => letter.and_then(|i| char::from_u32(0xc0 + i)),
        },
    };
    // Dashes, arrows, blanks: no word goes on over them.
    out.push(c.unwrap_or(' '));
    rest
}
