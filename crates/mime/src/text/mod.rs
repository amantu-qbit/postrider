//! Plain text: from HTML, to HTML, and the short forms used in lists and for searching.

mod extract;
mod flowed;
mod linkify;
mod quote;
mod snippet;

pub use extract::html_to_text;
pub(crate) use extract::html_to_text_within;
pub(crate) use flowed::{flow, looks_flowed, unflow};
pub use quote::text_to_html;
pub(crate) use quote::{
    QUOTE_STYLE, attribution_lines, attribution_start, header_block, is_attribution,
    is_forward_marker, is_forward_subject, is_original_marker,
};
pub(crate) use snippet::is_padding;
pub use snippet::{search_text, snippet, without_attribution};

/// Escapes text for use in HTML content and in quoted attribute values.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    escape_into(&mut out, text);
    out
}

pub(crate) fn escape_into(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(i) = rest.find(['&', '<', '>', '"', '\u{a0}']) {
        let (before, tail) = rest.split_at_checked(i).unwrap_or((rest, ""));
        out.push_str(before);
        let c = tail.chars().next().unwrap_or_default();
        out.push_str(match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            _ => "&nbsp;",
        });
        rest = tail.get(c.len_utf8()..).unwrap_or_default();
    }
    out.push_str(rest);
}
