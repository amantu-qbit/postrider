//! The words a message is found by.
//!
//! Each column of the index has words with spaces between them, as [`crate::words`] cuts them. To
//! them come others that nobody can type, made with characters that no text keeps when it is cut:
//!
//! * Behind the name of a person stand the whole address as one word, its words, and the domain as
//!   one word. So `from:anna@example.com` is that address and not a part of a longer one. They also
//!   keep people apart: no phrase goes from one to the next.
//! * A mark behind each name of a file does the same.
//! * What only `deliveredto:` and `list:` ask for is marked word by word. A search for a word
//!   without an operator looks into all columns, which is faster than a selection of them, and must
//!   not find these.

use super::html;
use crate::content::{BodyText, read_body, read_detail, state};
use crate::fault::{Fault, Res};
use crate::message::{Detail, traits};
use crate::text::clip;
use crate::words::cut_into;
use pr_types::{Address, PartRole};
use rusqlite::{Connection, OptionalExtension};

/// Columns of the index, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Column {
    Subject,
    Sender,
    Recipient,
    Cc,
    Bcc,
    Text,
    File,
    Other,
}

pub(super) const COLUMNS: usize = 8;

impl Column {
    pub const ALL: [Self; COLUMNS] = [
        Self::Subject,
        Self::Sender,
        Self::Recipient,
        Self::Cc,
        Self::Bcc,
        Self::Text,
        Self::File,
        Self::Other,
    ];

    /// As in the table.
    pub fn name(self) -> &'static str {
        match self {
            Self::Subject => "subject",
            Self::Sender => "sender",
            Self::Recipient => "recipient",
            Self::Cc => "cc",
            Self::Bcc => "bcc",
            Self::Text => "text",
            Self::File => "file",
            Self::Other => "other",
        }
    }
}

/// In front of a whole address.
const ADDRESS: char = '\u{e001}';
/// In front of a domain.
const DOMAIN: char = '\u{e002}';
/// Behind the name of a file.
const END: char = '\u{e003}';
/// In front of each word of an address the message was delivered to.
pub(super) const DELIVERED: char = '\u{e004}';
/// In front of each word of a List-Id.
pub(super) const LIST: char = '\u{e005}';
/// Added to a character that would end a word, so that it does not.
const SHIFT: u32 = 0xe000;

/// Bytes of a column with people or files. That is a mail to about a thousand people.
const MAX_HEADERS: usize = 64 * 1024;
/// Bytes of a text. Nobody reads the rest either.
const MAX_TEXT: usize = 256 * 1024;
/// If an HTML mail says less than this, its plain text may say more: "Your program cannot show this".
const FEW: usize = 200;
/// Longer addresses are not used by people.
const MAX_ADDRESS: usize = 320;

/// The words of a message, and how much of it was there.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Reading {
    pub columns: [String; COLUMNS],
    /// Its text is in there, or it is encrypted.
    pub has_text: bool,
    /// Its attachments are known.
    pub has_parts: bool,
}

impl Reading {
    /// `None` if there is no such message. What cannot be read counts as empty: the message has to be
    /// stored in any case, and is reported by others as damaged.
    pub fn of(c: &Connection, id: i64) -> Res<Option<Self>> {
        type Row = (i64, i64, String, Option<String>);
        let row: Option<Row> = c
            .prepare_cached(
                "SELECT traits, body, snippet, inner_subject FROM message WHERE id = ?1",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?;
        let Some((message_traits, body, snippet, inner_subject)) = row else {
            return Ok(None);
        };
        let detail = readable(read_detail(c, id))?.unwrap_or_default();
        let mut out = Self::default();
        out.headers(&detail);
        if let Some(subject) = inner_subject {
            cut_into(&subject, out.column(Column::Subject));
        }
        let encrypted = message_traits & traits::ENCRYPTED != 0;
        if !encrypted {
            let stored = matches!(body, state::STORED | state::KEPT);
            let body_text = if stored {
                readable(read_body(c, id))?
            } else {
                None
            };
            out.has_text = body_text.is_some();
            let text = out.column(Column::Text);
            match body_text {
                Some(b) => cut_into(&readable_text(b), text),
                None => cut_into(&snippet, text),
            }
        }
        out.has_text |= encrypted;
        out.has_parts = out.has_text || !detail.parts.is_empty();
        Ok(Some(out))
    }

    fn column(&mut self, c: Column) -> &mut String {
        &mut self.columns[c as usize]
    }

    fn headers(&mut self, Detail { headers: h, parts }: &Detail) {
        cut_into(&h.subject, self.column(Column::Subject));
        for (column, people) in [
            (Column::Sender, &h.from),
            (Column::Recipient, &h.to),
            (Column::Cc, &h.cc),
            (Column::Bcc, &h.bcc),
        ] {
            people.iter().for_each(|p| person(p, self.column(column)));
        }
        if h.from.is_empty() {
            h.sender
                .iter()
                .for_each(|p| person(p, self.column(Column::Sender)));
        }
        let files = parts.iter().filter(|p| p.role == PartRole::Attachment);
        for name in files.filter_map(|p| p.name.as_deref()) {
            let out = self.column(Column::File);
            if out.len() < MAX_HEADERS {
                cut_into(name, out);
                out.push(END);
                out.push(' ');
            }
        }
        for address in &h.delivered_to {
            let mut words = String::new();
            person(
                &Address {
                    name: None,
                    email: address.clone(),
                },
                &mut words,
            );
            self.marked(DELIVERED, &words);
        }
        if let Some(list) = &h.list_id {
            let mut words = String::new();
            cut_into(list, &mut words);
            self.marked(LIST, &words);
        }
    }

    fn marked(&mut self, mark: char, words: &str) {
        let out = self.column(Column::Other);
        // Nothing but these blanks ends a word.
        for word in words.split(' ').filter(|w| !w.is_empty()) {
            out.push(mark);
            out.push_str(word);
            out.push(' ');
        }
    }
}

/// `Ok(None)` for something that is damaged. Only the database itself may fail.
fn readable<T>(read: Res<Option<T>>) -> Res<Option<T>> {
    match read {
        Err(Fault::App(_)) => Ok(None),
        other => other,
    }
}

/// What one reads when the message is opened.
///
/// Programs write the same text twice, so one of the two is enough, and the HTML is what is shown.
/// The engine asks servers in the same way; see `search_text` in `pr-mime`, which this crate does not
/// depend on.
fn readable_text(body: BodyText) -> String {
    let plain = body
        .text
        .as_deref()
        .map(|t| clip(t, MAX_TEXT))
        .unwrap_or_default();
    let Some(html) = &body.html else {
        return plain.to_owned();
    };
    let mut out = html::text(html, MAX_TEXT);
    let said = out.trim().len();
    if said < FEW && said < plain.trim().len() {
        out.push('\n');
        out.push_str(plain);
    }
    out
}

fn person(p: &Address, out: &mut String) {
    if out.len() > MAX_HEADERS {
        return;
    }
    cut_into(p.name.as_deref().unwrap_or_default(), out);
    let email = clip(&p.email, MAX_ADDRESS);
    out.push_str(&address(email));
    out.push(' ');
    cut_into(email, out);
    out.push_str(&domain(email.rsplit_once('@').map_or("", |(_, d)| d)));
    out.push(' ');
}

/// A whole address as one word, or the beginning of one. Accents count here: another letter is
/// another address.
pub(super) fn address(email: &str) -> String {
    one_word(ADDRESS, email)
}

/// The same for what stands behind the `@`.
pub(super) fn domain(domain: &str) -> String {
    one_word(DOMAIN, domain)
}

fn one_word(mark: char, s: &str) -> String {
    let mut out = String::from(mark);
    for c in clip(s.trim(), MAX_ADDRESS)
        .chars()
        .flat_map(char::to_lowercase)
    {
        match c {
            c if c.is_ascii_alphanumeric() => out.push(c),
            c if c.is_ascii_graphic() => out.extend(char::from_u32(SHIFT + u32::from(c))),
            // Characters of ours, which somebody has put into an address.
            '\u{e000}'..='\u{e07f}' => out.push(char::REPLACEMENT_CHARACTER),
            c if c.is_ascii() => {}
            c => out.push(c),
        }
    }
    out
}
