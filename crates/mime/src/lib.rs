//! Parsing, building and safely rendering messages.
//!
//! Everything that comes in here was written by strangers. Parsing never fails and never panics;
//! it returns what could be understood. Rendering returns HTML that only contains elements,
//! attributes and styles from an allow-list, whatever the input was.
//!
//! `html5ever` writes the text it reads to the `log` crate at level `debug`. Whoever collects logs
//! has to leave that crate out.

#![warn(missing_docs)]

mod auth;
mod build;
#[cfg(test)]
#[path = "../tests/common/busy.rs"]
mod busy;
pub mod calendar;
mod category;
mod charset;
mod compose;
mod content_type;
mod headers;
mod html;
mod invite;
mod lines;
mod mailto;
mod names;
mod parse;
mod render;
mod text;
mod vcard;

pub use auth::{AuthServer, auth_server_id, auth_verdict, learn_auth_server};
pub use build::{
    Attachment, Automatic, Calendar, Content, Entity, Message, OutgoingHeaders, ReadReceipt,
    SmimeKind, forward_subject, new_message_id, read_receipt, reply_references, reply_subject,
    wire_address,
};
pub use category::classify;
pub use compose::{
    ComposeContext, InlinePicture, Original, OutgoingHtml, PictureSource, clean_html,
    outgoing_html, quote_forward, quote_reply, split_draft,
};
pub use headers::{date::parse_date, parse_headers};
pub use html::urls::{ImageKey, parse_part_path, part_url};
pub use invite::{InviteAnswer, InviteReply, parse_invite, reply_to_invite};
pub use mailto::{Mailto, parse_mailto};
pub use names::{image_type, is_dangerous, safe_file_name};
pub use parse::{
    Body, Parsed, Protection, assemble, canonical_line_endings, decode_text, parse_decrypted,
    parse_message, part_bytes, part_raw,
};
pub use render::{RenderInput, Rendered, render};
pub use text::{html_to_text, search_text, snippet, text_to_html, without_attribution};
pub use vcard::{VCard, parse_vcards, write_vcards};
