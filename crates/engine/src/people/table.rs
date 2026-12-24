//! Address books as tables: a line for each person, and names of the columns in the first one.
//!
//! Every program has its own names for them. Outlook also translates them and separates the columns with whatever
//! is usual in the country, and a spreadsheet saves with tabs and in UTF-16.

use super::{Found, address};
use pr_types::api::Contact;
use pr_types::{Error, PartRole, RemotePart, Result, TransferEncoding};
use std::borrow::Cow;

/// Outlook has about a hundred. Those after so many are not looked at.
const MOST_COLUMNS: usize = 1000;
/// For one person.
const MOST_ADDRESSES: usize = 100;

/// The text of a file: UTF-16 if it says so, UTF-8, or else what Windows uses in the west.
pub(super) fn decode(data: &[u8]) -> String {
    let part = RemotePart {
        id: String::new(),
        mime: "text/csv".into(),
        charset: None,
        encoding: TransferEncoding::Identity,
        name: None,
        size: 0,
        content_id: None,
        role: PartRole::Attachment,
        in_text: false,
        in_html: false,
    };
    pr_mime::decode_text(&part, data)
}

/// Everybody in a table.
pub(super) fn read(text: &str, found: &mut Found) -> Result<()> {
    let text = text.trim_start_matches('\n');
    let mut rows = Rows {
        rest: text,
        separator: separator(text),
    };
    let Some(head) = rows.next()? else {
        return Ok(());
    };
    let mut columns = Columns::of(&head);
    if columns.emails.is_empty() {
        if head.iter().any(|cell| emails(cell).next().is_some()) {
            return Err(Error::invalid(
                "The first line of this file does not say what is in the columns. Add one with names like Name and Email.",
            ));
        }
        columns.emails = full_of_addresses(rows.clone())?;
    }
    while let Some(row) = rows.next()? {
        if row.iter().any(|cell| !cell.trim().is_empty()) {
            found.add(&columns.name(&row), columns.emails(&row))?;
        }
    }
    Ok(())
}

/// Columns in which there are addresses, for the languages whose names of the columns we do not know. A few other
/// things in between are normal: Outlook has internal names for people in the same company.
fn full_of_addresses(mut rows: Rows<'_>) -> Result<Vec<usize>> {
    let mut columns: Vec<(u32, u32)> = Vec::new();
    while let Some(row) = rows.next()? {
        columns.resize(columns.len().max(row.len()), (0, 0));
        for (cell, (filled, good)) in row.iter().zip(&mut columns) {
            *filled += u32::from(!cell.trim().is_empty());
            *good += u32::from(cell.contains('@') && address(cell).is_some());
        }
    }
    let good = columns
        .into_iter()
        .enumerate()
        .filter(|(_, (filled, good))| *good > filled / 2);
    Ok(good.map(|(i, _)| i).collect())
}

/// The one that is in the first line most often, outside of quotes.
fn separator(text: &str) -> char {
    let first = text.lines().next().unwrap_or_default();
    let count = |c: &char| {
        first
            .split('"')
            .step_by(2)
            .map(|part| part.matches(*c).count())
            .sum::<usize>()
    };
    [';', '\t', ',']
        .into_iter()
        .max_by_key(count)
        .unwrap_or(',')
}

/// The lines of a table. Between quotes there can be line breaks and separators, too.
#[derive(Clone)]
struct Rows<'a> {
    rest: &'a str,
    separator: char,
}

impl<'a> Rows<'a> {
    fn next(&mut self) -> Result<Option<Vec<Cow<'a, str>>>> {
        if self.rest.is_empty() {
            return Ok(None);
        }
        let mut row = Vec::new();
        loop {
            let (cell, goes_on) = self.cell()?;
            if row.len() < MOST_COLUMNS {
                row.push(cell);
            }
            if !goes_on {
                return Ok(Some(row));
            }
        }
    }

    /// The next one, and whether another one follows in the same line.
    fn cell(&mut self) -> Result<(Cow<'a, str>, bool)> {
        let mut cell = Cow::Borrowed("");
        if let Some(mut rest) = self.rest.strip_prefix('"') {
            loop {
                let Some((part, after)) = rest.split_once('"') else {
                    // To go on would silently lose everybody who comes after this quote.
                    return Err(Error::invalid(
                        "This file is damaged or incomplete. Export the address book again.",
                    ));
                };
                cell += part;
                let Some(more) = after.strip_prefix('"') else {
                    self.rest = after;
                    break;
                };
                cell += "\"";
                rest = more;
            }
        }
        let end = self
            .rest
            .find(['\n', self.separator])
            .unwrap_or(self.rest.len());
        let (part, rest) = self.rest.split_at(end);
        cell += part;
        let mut rest = rest.chars();
        let goes_on = rest.next() == Some(self.separator);
        self.rest = rest.as_str();
        Ok((cell, goes_on))
    }
}

/// Which columns are of interest.
#[derive(Default)]
struct Columns {
    full: Option<usize>,
    first: Option<usize>,
    middle: Option<usize>,
    last: Option<usize>,
    nick: Option<usize>,
    company: Option<usize>,
    emails: Vec<usize>,
}

impl Columns {
    fn of(head: &[Cow<'_, str>]) -> Self {
        let mut c = Self::default();
        for (i, name) in head.iter().enumerate() {
            // "E-mail 1 - Value", "E-Mail-Adresse", "Email_Address"
            let name: String = name
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            let column = match name.as_str() {
                "name" | "fullname" | "displayname" | "contactname" => &mut c.full,
                "firstname" | "givenname" | "first" | "vorname" | "prénom" | "nombre" | "nome"
                | "voornaam" => &mut c.first,
                "middlename" | "additionalname" | "middle" | "weiterevornamen" => &mut c.middle,
                "lastname" | "familyname" | "last" | "surname" | "nachname" | "nom"
                | "apellidos" | "cognome" | "sobrenome" | "achternaam" => &mut c.last,
                "nickname" | "spitzname" => &mut c.nick,
                "company" | "organizationname" | "organization1name" | "organization" | "firma" => {
                    &mut c.company
                }
                _ => {
                    if name.contains("email")
                        && !["type", "label", "name"]
                            .iter()
                            .any(|end| name.ends_with(end))
                    {
                        c.emails.push(i);
                    }
                    continue;
                }
            };
            column.get_or_insert(i);
        }
        // "Name" next to "Vorname" is only the family name.
        if c.first.is_some() && c.last.is_none() {
            c.last = c.full.take();
        }
        c
    }

    fn name(&self, row: &[Cow<'_, str>]) -> String {
        let cell = |column: Option<usize>| {
            column
                .and_then(|i| row.get(i))
                .map_or("", |cell| cell.trim())
        };
        let parts = [cell(self.first), cell(self.middle), cell(self.last)];
        let parts: Vec<&str> = parts.into_iter().filter(|p| !p.is_empty()).collect();
        let joined = parts.join(" ");
        let names = [
            cell(self.full),
            &joined,
            cell(self.nick),
            cell(self.company),
        ];
        names
            .into_iter()
            .find(|n| !n.is_empty())
            .unwrap_or_default()
            .to_owned()
    }

    fn emails(&self, row: &[Cow<'_, str>]) -> impl Iterator<Item = String> {
        self.emails
            .iter()
            .filter_map(|i| row.get(*i))
            .flat_map(|cell| emails(cell))
            .take(MOST_ADDRESSES)
    }
}

/// The addresses in a cell. Google writes "a@example.com ::: b@example.com", others "Ann <a@example.com>".
fn emails(cell: &str) -> impl Iterator<Item = String> {
    let words = cell.split(|c: char| c.is_whitespace() || ",;<>()\"".contains(c));
    words.filter_map(|w| address(w.strip_prefix("mailto:").unwrap_or(w)))
}

/// With the names of columns that Outlook uses and Google knows.
pub(super) fn write(people: &[Contact]) -> String {
    // Without a mark at the beginning Excel takes it for the charset of Windows.
    let mut out = String::from("\u{feff}First Name,Last Name,E-mail Address\r\n");
    for c in people {
        let (first, last) = c.name.rsplit_once(' ').unwrap_or((&c.name, ""));
        out += &format!(
            "{},{},{}\r\n",
            written(first),
            written(last),
            written(&c.email)
        );
    }
    out
}

fn written(cell: &str) -> Cow<'_, str> {
    // Strangers choose their names themselves, and a spreadsheet would run this as a formula.
    let is_formula = cell.starts_with(['=', '+', '-', '@']);
    let cell = if is_formula {
        Cow::Owned(format!("'{cell}"))
    } else {
        Cow::Borrowed(cell)
    };
    if cell.contains([',', ';', '"', '\t', '\r', '\n']) {
        return Cow::Owned(format!("\"{}\"", cell.replace('"', "\"\"")));
    }
    cell
}
