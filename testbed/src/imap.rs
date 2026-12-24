//! A small, blocking IMAP client that shares no code with `pr-imap`.
//!
//! It asks the server the same question every time and caches nothing, so what it returns is what
//! the server has now. It is also the "other device" in tests that change a mailbox behind the
//! back of the code under test.

use crate::testbed::PATIENCE;
use crate::time;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// A folder as `LIST` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Exactly what the server sent, i.e. in modified UTF-7. See [`decode_name`].
    pub name: String,
    /// What separates the levels of a name. `None` if the server has no levels.
    pub separator: Option<char>,
    /// With the backslash, e.g. `\HasNoChildren`, `\Sent`.
    pub attributes: Vec<String>,
    /// Whether `LSUB` lists it.
    pub subscribed: bool,
}

impl Folder {
    /// Case-insensitive, as attributes are. Give the name with its backslash.
    pub fn has_attribute(&self, name: &str) -> bool {
        self.attributes.iter().any(|a| a.eq_ignore_ascii_case(name))
    }
}

/// The answer to `STATUS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// How many messages there are.
    pub messages: u32,
    /// How many of them have no `\Seen` flag.
    pub unseen: u32,
    /// Higher than every UID that was ever used in the folder.
    pub uidnext: u32,
    /// Another value means that all UIDs a client knows are void.
    pub uidvalidity: u32,
}

/// What the server says about a message, except its text. See [`Imap::raw`] for that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The UID in the folder that was looked at.
    pub uid: u32,
    /// As sent by the server, without `\Recent`.
    pub flags: BTreeSet<String>,
    /// `RFC822.SIZE`, in bytes.
    pub size: u64,
    /// Internal date, Unix seconds.
    pub received_at: i64,
    /// Without angle brackets.
    pub message_id: Option<String>,
}

impl Message {
    /// Case-insensitive, as flags are.
    pub fn has_flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f.eq_ignore_ascii_case(name))
    }
}

/// One element of a server response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// `NIL`: no string, which is not the same as an empty one.
    Nil,
    /// An atom, number, quoted string or literal.
    Text(Vec<u8>),
    /// Everything between a pair of parentheses.
    List(Vec<Value>),
}

impl Value {
    /// The text, with a replacement character for everything that is not UTF-8. Panics if this is
    /// something else.
    pub fn text(&self) -> String {
        match self {
            Self::Text(b) => String::from_utf8_lossy(b).into_owned(),
            other => panic!("expected text, the server sent {other:?}"),
        }
    }

    /// The bytes of a string, none for `NIL`. Panics if this is a list.
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(b) => b,
            Self::Nil => b"",
            Self::List(_) => panic!("expected a string, the server sent {self:?}"),
        }
    }

    /// The elements of a list. Panics if this is something else.
    pub fn list(&self) -> &[Value] {
        match self {
            Self::List(l) => l,
            other => panic!("expected a list, the server sent {other:?}"),
        }
    }
    fn number(&self) -> u64 {
        self.text()
            .parse()
            .unwrap_or_else(|_| panic!("expected a number, the server sent {self:?}"))
    }
    fn is(&self, word: &str) -> bool {
        matches!(self, Self::Text(b) if b.eq_ignore_ascii_case(word.as_bytes()))
    }
}

/// An authenticated connection. Folder names are given and returned as the server spells them;
/// use [`encode_name`] for names that are not ASCII.
pub struct Imap {
    stream: BufReader<TcpStream>,
    tag: u32,
}

impl Imap {
    /// Sign in without TLS. The port has to accept that.
    pub fn login(host: &str, port: u16, user: &str, password: &str) -> Self {
        let stream =
            TcpStream::connect((host, port)).unwrap_or_else(|e| panic!("IMAP port {port}: {e}"));
        stream
            .set_read_timeout(Some(PATIENCE))
            .expect("a timeout can be set");
        stream.set_nodelay(true).expect("Nagle can be switched off");
        let mut imap = Self {
            stream: BufReader::with_capacity(64 * 1024, stream),
            tag: 0,
        };
        let greeting = imap.read_line();
        assert!(
            greeting.starts_with(b"* OK"),
            "greeting: {}",
            String::from_utf8_lossy(&greeting)
        );
        imap.command(&format!("LOGIN {} {}", quote(user), quote(password)));
        imap
    }

    /// Send any command and return its untagged responses, each without the leading `*`.
    /// Panics if the server does not answer OK.
    pub fn command(&mut self, command: &str) -> Vec<Vec<Value>> {
        self.try_command(command).unwrap_or_else(|e| {
            let word = command.split(' ').take(2).collect::<Vec<_>>().join(" ");
            panic!("the server refused {word}: {e}")
        })
    }

    /// Like [`Imap::command`], but returns the server's NO or BAD line as an error.
    pub fn try_command(&mut self, command: &str) -> Result<Vec<Vec<Value>>, String> {
        let tag = self.next_tag();
        self.write(format!("{tag} {command}\r\n").as_bytes());
        self.finish(&tag).map(|(untagged, _)| untagged)
    }

    fn next_tag(&mut self) -> String {
        self.tag += 1;
        format!("t{}", self.tag)
    }

    fn write(&mut self, bytes: &[u8]) {
        self.stream
            .get_mut()
            .write_all(bytes)
            .expect("the IMAP connection broke while sending");
    }

    /// Read up to the tagged line. Returns the untagged responses and the text after `OK`.
    fn finish(&mut self, tag: &str) -> Result<(Vec<Vec<Value>>, String), String> {
        let mut untagged = Vec::new();
        loop {
            let line = self.read_line();
            if let Some(rest) = line.strip_prefix(b"* ") {
                untagged.push(parse(rest));
                continue;
            }
            let line = String::from_utf8_lossy(&line).into_owned();
            let Some(result) = line.strip_prefix(tag).and_then(|r| r.strip_prefix(' ')) else {
                panic!("unexpected line from the server: {line:?}");
            };
            return match result.strip_prefix("OK ") {
                Some(text) => Ok((untagged, text.to_owned())),
                None => Err(result.to_owned()),
            };
        }
    }

    /// One response including its literals, without the final line break.
    fn read_line(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let start = out.len();
            let n = self
                .stream
                .read_until(b'\n', &mut out)
                .expect("no answer from the IMAP server");
            assert!(n > 0, "the IMAP server closed the connection");
            assert!(out.ends_with(b"\r\n"), "a line without CRLF");
            match literal_length(&out[start..out.len() - 2]) {
                Some(len) => {
                    let at = out.len();
                    out.resize(at + len, 0);
                    self.stream
                        .read_exact(&mut out[at..])
                        .expect("the connection broke inside a literal");
                }
                None => {
                    out.truncate(out.len() - 2);
                    return out;
                }
            }
        }
    }

    // Looking

    /// All folders, in the server's order.
    pub fn folders(&mut self) -> Vec<Folder> {
        let subscribed: BTreeSet<String> = self
            .command("LSUB \"\" \"*\"")
            .iter()
            .filter(|r| r[0].is("LSUB"))
            .map(|r| r[3].text())
            .collect();
        self.command("LIST \"\" \"*\"")
            .iter()
            .filter(|r| r[0].is("LIST"))
            .map(|r| {
                let name = r[3].text();
                Folder {
                    separator: r[2].bytes().first().map(|&b| char::from(b)),
                    attributes: r[1].list().iter().map(Value::text).collect(),
                    subscribed: subscribed.contains(&name),
                    name,
                }
            })
            .collect()
    }

    /// Counters of a folder that need not be selected.
    pub fn status(&mut self, folder: &str) -> Status {
        let responses = self.command(&format!(
            "STATUS {} (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)",
            quote(folder)
        ));
        let r = responses
            .iter()
            .find(|r| r[0].is("STATUS"))
            .expect("a STATUS response");
        let get = |name: &str| -> u32 {
            let items = r[2].list();
            let at = items
                .iter()
                .position(|v| v.is(name))
                .unwrap_or_else(|| panic!("no {name} in STATUS"));
            items[at + 1].number() as u32
        };
        Status {
            messages: get("MESSAGES"),
            unseen: get("UNSEEN"),
            uidnext: get("UIDNEXT"),
            uidvalidity: get("UIDVALIDITY"),
        }
    }

    /// Everything in a folder, by ascending UID. Does not change `\Recent` or `\Seen`.
    pub fn messages(&mut self, folder: &str) -> Vec<Message> {
        self.command(&format!("EXAMINE {}", quote(folder)));
        let responses = self.command(
            "UID FETCH 1:* (UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])",
        );
        let mut out: Vec<Message> = fetches(&responses, "INTERNALDATE")
            .map(|item| {
                let date = item.get("INTERNALDATE").text();
                let header = item.get("BODY[HEADER.FIELDS (MESSAGE-ID)]").text();
                Message {
                    uid: item.uid(),
                    flags: flags(item.get("FLAGS")),
                    size: item.get("RFC822.SIZE").number(),
                    received_at: time::parse_imap(&date)
                        .unwrap_or_else(|| panic!("bad date {date:?}")),
                    message_id: header
                        .split_once(':')
                        .map(|(_, id)| id.trim().trim_matches(['<', '>']).to_owned())
                        .filter(|id| !id.is_empty()),
                }
            })
            .collect();
        out.sort_by_key(|m| m.uid);
        out
    }

    /// UIDs in ascending order.
    pub fn uids(&mut self, folder: &str) -> Vec<u32> {
        self.command(&format!("EXAMINE {}", quote(folder)));
        let responses = self.command("UID SEARCH ALL");
        let mut out: Vec<u32> = responses
            .iter()
            .filter(|r| r[0].is("SEARCH"))
            .flat_map(|r| r[1..].iter().map(|v| v.number() as u32))
            .collect();
        out.sort_unstable();
        out
    }

    /// Flags by UID, without `\Recent`. Much faster than [`Imap::messages`] for large folders.
    pub fn flags(&mut self, folder: &str) -> BTreeMap<u32, BTreeSet<String>> {
        self.command(&format!("EXAMINE {}", quote(folder)));
        let responses = self.command("UID FETCH 1:* (UID FLAGS)");
        fetches(&responses, "UID")
            .map(|item| (item.uid(), flags(item.get("FLAGS"))))
            .collect()
    }

    /// The complete message, byte for byte.
    pub fn raw(&mut self, folder: &str, uid: u32) -> Vec<u8> {
        self.command(&format!("EXAMINE {}", quote(folder)));
        let responses = self.command(&format!("UID FETCH {uid} (UID BODY.PEEK[])"));
        let raw = fetches(&responses, "BODY[]")
            .map(|item| item.get("BODY[]").bytes().to_vec())
            .next();
        raw.unwrap_or_else(|| panic!("there is no message with UID {uid} in {folder}"))
    }

    // Changing

    /// Store a message exactly as given and return its UID.
    pub fn append(
        &mut self,
        folder: &str,
        raw: &[u8],
        flags: &[&str],
        received_at: Option<i64>,
    ) -> u32 {
        let date = received_at
            .map(|t| format!(" \"{}\"", time::imap(t)))
            .unwrap_or_default();
        let tag = self.next_tag();
        let head = format!(
            "{tag} APPEND {} ({}){date} {{{}}}\r\n",
            quote(folder),
            flags.join(" "),
            raw.len()
        );
        self.write(head.as_bytes());
        let go = self.read_line();
        assert!(
            go.starts_with(b"+"),
            "APPEND was refused: {}",
            String::from_utf8_lossy(&go)
        );
        self.write(raw);
        self.write(b"\r\n");
        let (_, text) = self
            .finish(&tag)
            .unwrap_or_else(|e| panic!("APPEND failed: {e}"));
        appended_uids(&text)[0]
    }

    /// Store many messages at once, each with its flags and internal date. Returns their UIDs.
    pub fn append_all(&mut self, folder: &str, messages: &[(&[u8], &[&str], i64)]) -> Vec<u32> {
        if messages.is_empty() {
            return Vec::new();
        }
        let tag = self.next_tag();
        let mut out = format!("{tag} APPEND {}", quote(folder)).into_bytes();
        for (raw, flags, received_at) in messages {
            let (flags, date) = (flags.join(" "), time::imap(*received_at));
            out.extend_from_slice(
                format!(" ({flags}) \"{date}\" {{{}+}}\r\n", raw.len()).as_bytes(),
            );
            out.extend_from_slice(raw);
        }
        out.extend_from_slice(b"\r\n");
        self.write(&out);
        let (_, text) = self
            .finish(&tag)
            .unwrap_or_else(|e| panic!("APPEND failed: {e}"));
        let uids = appended_uids(&text);
        assert_eq!(
            uids.len(),
            messages.len(),
            "the server tells the UIDs of some messages only: {text}"
        );
        uids
    }

    /// `change` is `+FLAGS`, `-FLAGS` or `FLAGS`.
    pub fn store(&mut self, folder: &str, uids: &[u32], change: &str, flags: &[&str]) {
        self.command(&format!("SELECT {}", quote(folder)));
        self.command(&format!(
            "UID STORE {} {change}.SILENT ({})",
            set(uids),
            flags.join(" ")
        ));
    }

    /// Delete these messages for good, and only these.
    pub fn expunge(&mut self, folder: &str, uids: &[u32]) {
        self.store(folder, uids, "+FLAGS", &["\\Deleted"]);
        self.command(&format!("UID EXPUNGE {}", set(uids)));
    }

    /// Move these messages to an existing folder, with `MOVE`.
    pub fn move_to(&mut self, folder: &str, uids: &[u32], to: &str) {
        self.command(&format!("SELECT {}", quote(folder)));
        self.command(&format!("UID MOVE {} {}", set(uids), quote(to)));
    }

    /// Copy these messages to an existing folder.
    pub fn copy_to(&mut self, folder: &str, uids: &[u32], to: &str) {
        self.command(&format!("SELECT {}", quote(folder)));
        self.command(&format!("UID COPY {} {}", set(uids), quote(to)));
    }

    /// Create and subscribe.
    pub fn create(&mut self, folder: &str) {
        self.command(&format!("CREATE {}", quote(folder)));
        self.command(&format!("SUBSCRIBE {}", quote(folder)));
    }

    /// Rename a folder together with everything below it.
    pub fn rename(&mut self, folder: &str, to: &str) {
        self.leave();
        self.command(&format!("RENAME {} {}", quote(folder), quote(to)));
    }

    /// Delete a folder with its messages.
    pub fn delete(&mut self, folder: &str) {
        self.leave();
        self.command(&format!("DELETE {}", quote(folder)));
    }

    /// Dovecot closes the connection when the selected folder disappears.
    fn leave(&mut self) {
        self.command("EXAMINE INBOX");
    }
}

/// From `[APPENDUID <uidvalidity> <uids>]`.
fn appended_uids(text: &str) -> Vec<u32> {
    let set = text
        .split_once("APPENDUID ")
        .and_then(|(_, rest)| rest.split([' ', ']']).nth(1));
    let number = |n: &str| {
        n.parse::<u32>()
            .unwrap_or_else(|_| panic!("bad UIDs in {text:?}"))
    };
    set.unwrap_or_else(|| panic!("no UID in {text:?}"))
        .split(',')
        .flat_map(|range| match range.split_once(':') {
            Some((first, last)) => number(first)..=number(last),
            None => number(range)..=number(range),
        })
        .collect()
}

fn flags(v: &Value) -> BTreeSet<String> {
    v.list()
        .iter()
        .map(Value::text)
        .filter(|f| !f.eq_ignore_ascii_case("\\Recent"))
        .collect()
}

fn set(uids: &[u32]) -> String {
    assert!(
        !uids.is_empty(),
        "IMAP has no way to name an empty set of messages"
    );
    uids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// The data items of one `n FETCH (…)` response.
struct Items<'a>(&'a [Value]);

impl<'a> Items<'a> {
    fn find(&self, name: &str) -> Option<&'a Value> {
        let pair = self
            .0
            .as_chunks::<2>()
            .0
            .iter()
            .find(|[key, _]| key.is(name));
        pair.map(|[_, value]| value)
    }
    fn get(&self, name: &str) -> &'a Value {
        self.find(name)
            .unwrap_or_else(|| panic!("no {name} in a FETCH response"))
    }
    fn uid(&self) -> u32 {
        self.get("UID").number() as u32
    }
}

/// The answers that have this item. The others are news: somebody has changed the flags of a message meanwhile.
fn fetches<'a>(responses: &'a [Vec<Value>], item: &str) -> impl Iterator<Item = Items<'a>> {
    responses
        .iter()
        .filter(|r| r.get(1).is_some_and(|v| v.is("FETCH")))
        .map(|r| Items(r[2].list()))
        .filter(move |i| i.find(item).is_some())
}

/// `{123}` or `{123+}` at the end of a line announces that many bytes.
fn literal_length(line: &[u8]) -> Option<usize> {
    let digits = line.strip_suffix(b"}")?;
    let digits = digits.strip_suffix(b"+").unwrap_or(digits);
    let start = digits.iter().rposition(|&b| b == b'{')? + 1;
    std::str::from_utf8(&digits[start..]).ok()?.parse().ok()
}

fn parse(mut rest: &[u8]) -> Vec<Value> {
    let mut out = Vec::new();
    loop {
        while let [b' ', tail @ ..] = rest {
            rest = tail;
        }
        if rest.is_empty() {
            return out;
        }
        out.push(parse_value(&mut rest));
    }
}

fn parse_value(rest: &mut &[u8]) -> Value {
    match rest.first() {
        Some(b'(') => {
            *rest = &rest[1..];
            let mut items = Vec::new();
            loop {
                match rest.first() {
                    Some(b' ') => *rest = &rest[1..],
                    Some(b')') => {
                        *rest = &rest[1..];
                        return Value::List(items);
                    }
                    Some(_) => items.push(parse_value(rest)),
                    None => panic!("a list without end"),
                }
            }
        }
        Some(b'"') => {
            let mut text = Vec::new();
            let mut i = 1;
            while rest[i] != b'"' {
                if rest[i] == b'\\' {
                    i += 1;
                }
                text.push(rest[i]);
                i += 1;
            }
            *rest = &rest[i + 1..];
            Value::Text(text)
        }
        Some(b'{') => {
            let end = rest
                .windows(2)
                .position(|w| w == b"\r\n")
                .expect("a line break after a literal length");
            let len = literal_length(&rest[..end]).expect("a literal length");
            let text = rest[end + 2..end + 2 + len].to_vec();
            *rest = &rest[end + 2 + len..];
            Value::Text(text)
        }
        _ => {
            // Atoms such as `BODY[HEADER.FIELDS (MESSAGE-ID)]` contain blanks between brackets.
            let mut depth = 0;
            let end = rest
                .iter()
                .position(|&b| {
                    match b {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        _ => {}
                    }
                    depth <= 0 && matches!(b, b' ' | b'(' | b')')
                })
                .unwrap_or(rest.len());
            // A closing bracket or parenthesis where a value should start would loop for ever.
            let end = end.max(1);
            let atom = &rest[..end];
            *rest = &rest[end..];
            if atom.eq_ignore_ascii_case(b"NIL") {
                Value::Nil
            } else {
                Value::Text(atom.to_vec())
            }
        }
    }
}

/// A quoted string.
fn quote(s: &str) -> String {
    assert!(
        !s.contains(['\r', '\n', '\0']),
        "{s:?} cannot be sent as a quoted string"
    );
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

// Modified UTF-7

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

/// How IMAP4rev1 writes a folder name that is not plain ASCII (RFC 3501 section 5.1.3).
pub fn encode_name(name: &str) -> String {
    let mut out = String::new();
    let mut units: Vec<u16> = Vec::new();
    let flush = |units: &mut Vec<u16>, out: &mut String| {
        if units.is_empty() {
            return;
        }
        out.push('&');
        let bytes: Vec<u8> = units.drain(..).flat_map(u16::to_be_bytes).collect();
        for c in bytes.chunks(3) {
            let n = u32::from(c[0]) << 16
                | u32::from(c.get(1).copied().unwrap_or(0)) << 8
                | u32::from(c.get(2).copied().unwrap_or(0));
            for i in 0..=c.len() {
                out.push(char::from(B64[(n >> (18 - 6 * i) & 63) as usize]));
            }
        }
        out.push('-');
    };
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut units, &mut out);
            out.push(c);
            if c == '&' {
                out.push('-');
            }
        } else {
            units.extend(c.encode_utf16(&mut [0; 2]).iter());
        }
    }
    flush(&mut units, &mut out);
    out
}

/// The inverse of [`encode_name`].
pub fn decode_name(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some((plain, tail)) = rest.split_once('&') {
        out.push_str(plain);
        let (code, tail) = tail
            .split_once('-')
            .expect("a shifted sequence ends with a hyphen");
        rest = tail;
        if code.is_empty() {
            out.push('&');
            continue;
        }
        let (mut acc, mut bits, mut units) = (0u32, 0, Vec::new());
        for b in code.bytes() {
            let v = B64
                .iter()
                .position(|&c| c == b)
                .expect("a digit of modified base64");
            acc = acc << 6 | v as u32;
            bits += 6;
            if bits >= 16 {
                bits -= 16;
                units.push((acc >> bits) as u16);
                acc &= (1 << bits) - 1;
            }
        }
        out.push_str(&String::from_utf16_lossy(&units));
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn parses_nested_responses() {
        let r = parse(b"12 FETCH (UID 7 FLAGS (\\Seen $Forwarded) BODY[HEADER.FIELDS (MESSAGE-ID)] {4}\r\n(\"\\) X NIL)");
        assert_eq!(r[0], text("12"));
        assert_eq!(
            r[2],
            Value::List(vec![
                text("UID"),
                text("7"),
                text("FLAGS"),
                Value::List(vec![text("\\Seen"), text("$Forwarded")]),
                text("BODY[HEADER.FIELDS (MESSAGE-ID)]"),
                text("(\"\\)"),
                text("X"),
                Value::Nil,
            ])
        );
        assert_eq!(
            parse(b"LIST (\\Sent) \"/\" \"a \\\"b\\\" \\\\c\""),
            [
                text("LIST"),
                Value::List(vec![text("\\Sent")]),
                text("/"),
                text("a \"b\" \\c")
            ]
        );
        assert_eq!(
            parse(b"OK [UIDNEXT 5] Predicted"),
            [text("OK"), text("[UIDNEXT 5]"), text("Predicted")]
        );
    }

    #[test]
    fn reads_the_uids_of_new_messages() {
        assert_eq!(
            appended_uids("[APPENDUID 38505 3955] APPEND completed"),
            [3955]
        );
        assert_eq!(appended_uids("[APPENDUID 38505 1:3,9] ok"), [1, 2, 3, 9]);
    }

    /// Examples from RFC 3501 and names seen in the wild.
    #[test]
    fn folder_names_convert_both_ways() {
        for (plain, encoded) in [
            ("INBOX", "INBOX"),
            ("Entwürfe", "Entw&APw-rfe"),
            ("R&D", "R&-D"),
            ("~peter/mail/台北/日本語", "~peter/mail/&U,BTFw-/&ZeVnLIqe-"),
            ("Отправленные", "&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-"),
            ("🎉 party", "&2DzfiQ- party"),
        ] {
            assert_eq!(encode_name(plain), encoded);
            assert_eq!(decode_name(encoded), plain);
        }
    }
}
