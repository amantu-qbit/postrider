//! Small helpers for text: compression, subjects, snippets.

use crate::fault::{Res, damaged};
use pr_types::{Error, Result};
use std::cell::RefCell;

/// Decompressed values larger than this do not come from us.
const MAX_PLAIN: usize = 256 * 1024 * 1024;
const LEVEL: i32 = 3;

/// Compresses values for the database. Keeps its working memory between uses.
pub(crate) struct Zip(zstd::bulk::Compressor<'static>);

impl Zip {
    pub fn new() -> Result<Self> {
        zstd::bulk::Compressor::new(LEVEL)
            .map(Self)
            .map_err(|_| Error::internal("compression is not available"))
    }

    pub fn pack(&mut self, data: &[u8]) -> Res<Vec<u8>> {
        Ok(self
            .0
            .compress(data)
            .map_err(|_| Error::internal("a value could not be compressed"))?)
    }
}

thread_local! {
    static UNZIP: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
}

/// Inverse of [`Zip::pack`].
pub(crate) fn unpack(data: &[u8]) -> Res<Vec<u8>> {
    let size = zstd::bulk::Decompressor::upper_bound(data)
        .filter(|n| *n <= MAX_PLAIN)
        .ok_or_else(damaged)?;
    UNZIP.with(|cell| {
        let mut slot = cell.borrow_mut();
        let d = match &mut *slot {
            Some(d) => d,
            None => slot.insert(zstd::bulk::Decompressor::new().map_err(|_| damaged())?),
        };
        Ok(d.decompress(data, size).map_err(|_| damaged())?)
    })
}

/// Cut at a character boundary.
pub(crate) fn clip(s: &str, max_bytes: usize) -> &str {
    &s[..s.floor_char_boundary(max_bytes)]
}

/// As `clip`, after replacing line breaks, tabs and runs of blanks by single spaces.
pub(crate) fn one_line(s: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_bytes));
    for word in s
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
    {
        if out.len() >= max_bytes {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(clip(word, max_bytes - out.len().min(max_bytes)));
    }
    out
}

/// Prefixes that mail programs put in front of the subject of an answer.
const REPLY: &[&str] = &[
    "re", "aw", "antw", "sv", "vs", "ref", "rif", "r", "odp", "ynt", "res", "atb", "vá", "απ",
    "σχετ", "отв", "回复", "回覆", "答复", "답장", "返信",
];
/// …and of a forwarded message.
const FORWARD: &[&str] = &[
    "fw",
    "fwd",
    "wg",
    "tr",
    "rv",
    "enc",
    "i",
    "fs",
    "vl",
    "vb",
    "doorst",
    "pd",
    "ilt",
    "továbbítás",
    "пересл",
    "转发",
    "轉寄",
    "전달",
    "転送",
];

/// The subject without reply and forward prefixes and list tags, in lower case, and whether the
/// outermost prefix marks an answer.
///
/// `Re: [list] AW[2]: Lunch  tomorrow?` becomes `lunch tomorrow?`.
pub(crate) fn base_subject(subject: &str) -> (String, bool) {
    let folded = one_line(clip(subject, 1000), 1000).to_lowercase();
    let mut rest = folded.as_str();
    let mut reply = None;
    loop {
        rest = rest.trim_start();
        if let Some(after) = strip_prefix_word(rest, REPLY) {
            reply.get_or_insert(true);
            rest = after;
        } else if let Some(after) = strip_prefix_word(rest, FORWARD) {
            reply.get_or_insert(false);
            rest = after;
        } else if let Some(after) = strip_tag(rest) {
            rest = after;
        } else {
            break;
        }
    }
    (rest.trim_end().to_owned(), reply.unwrap_or(false))
}

/// `word:`, `word[3]:` or `word(3):`, also with a full-width colon.
fn strip_prefix_word<'a>(s: &'a str, words: &[&str]) -> Option<&'a str> {
    words.iter().find_map(|w| {
        let mut rest = s.strip_prefix(w)?;
        for (open, close) in [('[', ']'), ('(', ')')] {
            if let Some((n, after)) = rest.strip_prefix(open).and_then(|r| r.split_once(close))
                && !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit())
            {
                rest = after;
            }
        }
        rest.trim_start().strip_prefix([':', '：'])
    })
}

/// A `[tag]` in front of something else.
fn strip_tag(s: &str) -> Option<&str> {
    let (_, after) = s.strip_prefix('[')?.split_once(']')?;
    (!after.trim().is_empty()).then_some(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_of_a_conversation_compare_equal() {
        let base = |s| base_subject(s);
        assert_eq!(base("Lunch tomorrow?"), ("lunch tomorrow?".into(), false));
        for s in [
            "Re: Lunch tomorrow?",
            "RE: Lunch  tomorrow? ",
            "AW: Re: Lunch tomorrow?",
            "Re[2]: lunch tomorrow?",
            "RE(3): Lunch tomorrow?",
            "re : Lunch\r\n tomorrow?",
            "Re: [team] Lunch tomorrow?",
            "[team] Re: Lunch tomorrow?",
            "回复：Lunch tomorrow?",
            "Отв: Fwd: Lunch tomorrow?",
        ] {
            assert_eq!(base(s), ("lunch tomorrow?".into(), true), "{s}");
        }
        assert_eq!(
            base("Fwd: Re: Lunch tomorrow?"),
            ("lunch tomorrow?".into(), false)
        );
    }

    #[test]
    fn words_that_only_look_like_prefixes_stay() {
        for s in [
            "real: estate",
            "reminder: pay",
            "regarding: x",
            "[urgent]",
            "r2d2: beep",
            "re",
        ] {
            assert_eq!(base_subject(s), (s.to_owned(), false), "{s}");
        }
        assert_eq!(base_subject("Re:"), (String::new(), true));
        assert_eq!(base_subject("Re: [x]"), ("[x]".into(), true));
    }

    #[test]
    fn hostile_subjects_are_handled_quickly() {
        let (b, reply) = base_subject(&"Re: ".repeat(100_000));
        assert!(b.len() < 1000 && reply);
        base_subject(&"[".repeat(100_000));
        base_subject(&"[a]".repeat(100_000));
        base_subject(&"é[ß".repeat(100_000));
    }

    #[test]
    fn one_line_collapses_and_clips_at_characters() {
        assert_eq!(one_line("  a\r\n\tb\u{0}c  ", 100), "a b c");
        assert_eq!(one_line("ééé", 3), "é");
        for max in 0..12 {
            assert!(one_line("añ bö 漢字", max).len() <= max.max(1) + 1);
        }
    }

    #[test]
    fn packed_values_come_back() {
        let mut z = Zip::new().unwrap();
        for n in [0, 1, 100, 100_000] {
            let data: Vec<u8> = (0..n).map(|i| (i % 7) as u8).collect();
            let packed = z.pack(&data).unwrap();
            assert!(unpack(&packed).unwrap() == data);
        }
        assert!(unpack(b"not zstd").is_err());
    }
}
