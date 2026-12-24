//! A message in a file, on its way to a server.
//!
//! Servers want every line to end with CR LF, and a reader has to take away the marks that keep a line of the text
//! from looking like the beginning of the next message, and the notes that a program has put in front of it.
//! Nothing else is changed. Only a message without a name gets one, made from what is in it: without it, nobody
//! could tell whether it has arrived.

use super::file::{MailFile, Piece, date_of};
use async_trait::async_trait;
use bytes::Bytes;
use pr_types::{Error, Flags, MessageHeaders, MessageSource, Result, Timestamp};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, ReadBuf, Take};

const CHUNK: usize = 64 << 10;
/// More of its header is not looked at.
const HEAD: usize = 256 << 10;
const FROM: &[u8] = b"From ";
/// A line with more of them was not marked by anybody.
const MARKS: usize = 1000;
/// Where programs note in front of a message what the user has done with it. Thunderbird leaves room for more in
/// the last one.
const NOTES: [&str; 5] = [
    "Status",
    "X-Status",
    "X-Mozilla-Status",
    "X-Mozilla-Status2",
    "X-Mozilla-Keys",
];
/// They are not longer than this in all.
const NOTES_LEN: u64 = 4 << 10;
const DAY: Timestamp = 86_400;

/// Dropping it forgets the message. It is read from the file whenever somebody wants it.
pub(super) struct Message {
    path: PathBuf,
    piece: Piece,
    /// Goes in front of it.
    name: Vec<u8>,
    len: u64,
    pub message_id: String,
    pub received_at: Timestamp,
    pub flags: Flags,
}

/// What can be there instead of a message.
#[derive(Debug, PartialEq)]
pub(super) enum Nothing {
    /// The program that made the file has only marked it as deleted.
    Deleted,
    Unreadable,
}

impl Message {
    /// Reads it once, from the first byte to the last.
    pub fn new(
        file: &MailFile,
        mut piece: Piece,
        now: Timestamp,
    ) -> io::Result<std::result::Result<Self, Nothing>> {
        let mut input = std::fs::File::open(file.path())?;
        let mut notes = Vec::new();
        if piece.line.is_some() {
            input.seek(SeekFrom::Start(piece.start))?;
            input
                .by_ref()
                .take(NOTES_LEN.min(piece.end - piece.start))
                .read_to_end(&mut notes)?;
            notes.truncate(notes_in_front(&notes));
            piece.start += notes.len() as u64;
        }
        input.seek(SeekFrom::Start(piece.start))?;
        let mut input = input.take(piece.end - piece.start);
        let mut plain = Plain::new(piece.line.is_some());
        let (mut chunk, mut out) = (vec![0; CHUNK], Vec::new());
        let (mut len, mut head) = (0, Vec::new());
        let mut content = blake3::Hasher::new();
        loop {
            let n = input.read(&mut chunk)?;
            match chunk.get(..n) {
                Some(some) if n > 0 => plain.push(some, &mut out),
                _ => plain.finish(&mut out),
            }
            len += out.len() as u64;
            content.update(&out);
            let room = HEAD.saturating_sub(head.len()).min(out.len());
            head.extend_from_slice(out.get(..room).unwrap_or_default());
            out.clear();
            if n == 0 {
                break;
            }
        }
        let head = head_of(&head);
        let marks = Marks::of(&[&notes, head].concat());
        if marks.is_deleted {
            return Ok(Err(Nothing::Deleted));
        }
        let headers = pr_mime::parse_headers(head);
        if headers == MessageHeaders::default() {
            return Ok(Err(Nothing::Unreadable));
        }
        let received_at = received(head, &headers, piece.line.as_deref())
            .unwrap_or(now)
            .min(now + DAY);
        let (name, message_id) = match headers.message_id {
            Some(id) => (Vec::new(), id),
            None => {
                let id = format!("{}@import.invalid", &content.finalize().to_hex()[..32]);
                (format!("Message-ID: <{id}>\r\n").into_bytes(), id)
            }
        };
        let len = len + name.len() as u64;
        Ok(Ok(Self {
            path: file.path().to_owned(),
            piece,
            name,
            len,
            message_id,
            received_at,
            flags: marks.flags,
        }))
    }

    /// All of it.
    pub async fn whole(&self) -> Result<Bytes> {
        let mut out = Vec::new();
        self.open()
            .await?
            .read_to_end(&mut out)
            .await
            .map_err(unreadable)?;
        Ok(out.into())
    }
}

#[async_trait]
impl MessageSource for Message {
    fn len(&self) -> u64 {
        self.len
    }

    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        let mut file = tokio::fs::File::open(&self.path)
            .await
            .map_err(unreadable)?;
        file.seek(SeekFrom::Start(self.piece.start))
            .await
            .map_err(unreadable)?;
        Ok(Box::new(Reader {
            file: file.take(self.piece.end - self.piece.start),
            plain: Plain::new(self.piece.line.is_some()),
            chunk: vec![0; CHUNK],
            out: self.name.clone(),
            given: 0,
            is_over: false,
        }))
    }
}

/// What is wrong with the file. Its name stays out of it.
pub(super) fn unreadable(e: io::Error) -> Error {
    let message = match e.kind() {
        io::ErrorKind::NotFound => "The file does not exist any more. Choose it again.",
        io::ErrorKind::PermissionDenied => "Postrider may not read this file",
        _ => "The file could not be read",
    };
    Error::storage(message).with_detail(e.kind().to_string())
}

/// The message as it goes out.
struct Reader {
    file: Take<tokio::fs::File>,
    plain: Plain,
    chunk: Vec<u8>,
    out: Vec<u8>,
    given: usize,
    is_over: bool,
}

impl AsyncRead for Reader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let me = self.get_mut();
        loop {
            if let Some(rest) = me.out.get(me.given..).filter(|r| !r.is_empty()) {
                let some = rest
                    .get(..rest.len().min(buf.remaining()))
                    .unwrap_or_default();
                buf.put_slice(some);
                me.given += some.len();
                return Poll::Ready(Ok(()));
            }
            if me.is_over {
                return Poll::Ready(Ok(()));
            }
            me.out.clear();
            me.given = 0;
            let mut chunk = ReadBuf::new(&mut me.chunk);
            ready!(Pin::new(&mut me.file).poll_read(cx, &mut chunk))?;
            match chunk.filled() {
                [] => {
                    me.plain.finish(&mut me.out);
                    me.is_over = true;
                }
                some => me.plain.push(some, &mut me.out),
            }
        }
    }
}

/// Makes the message from the text in the file, wherever the pieces are cut.
struct Plain {
    /// Lines that begin with some ">" and "From " have one too many.
    is_marked: bool,
    /// So many ">" of this line have come. The first of them is held back …
    marks: usize,
    /// … and so are these letters of "From ".
    letters: usize,
    /// In the middle of a line that is none of them.
    inside: bool,
    last: u8,
}

impl Plain {
    fn new(is_marked: bool) -> Self {
        Self {
            is_marked,
            marks: 0,
            letters: 0,
            inside: !is_marked,
            last: 0,
        }
    }

    fn push(&mut self, mut data: &[u8], out: &mut Vec<u8>) {
        while let Some(&b) = data.first() {
            if self.inside {
                let end = data.iter().position(|b| *b == b'\n').unwrap_or(data.len());
                let (line, rest) = data.split_at(end);
                out.extend_from_slice(line);
                self.last = line.last().copied().unwrap_or(self.last);
                if let Some(rest) = rest.get(1..) {
                    out.extend_from_slice(if self.last == b'\r' { b"\n" } else { b"\r\n" });
                    self.last = b'\n';
                    self.inside = !self.is_marked;
                    data = rest;
                    continue;
                }
                return;
            }
            if b == b'>' && self.letters == 0 && self.marks < MARKS {
                if self.marks > 0 {
                    // Which of them stays does not matter.
                    out.push(b);
                }
                self.marks += 1;
            } else if self.marks > 0 && FROM.get(self.letters) == Some(&b) {
                self.letters += 1;
                if self.letters == FROM.len() {
                    self.marks = 0;
                    self.release(out);
                }
            } else {
                // This one is looked at again.
                self.release(out);
                continue;
            }
            data = data.get(1..).unwrap_or_default();
        }
    }

    /// The rest of the line is as it should be.
    fn release(&mut self, out: &mut Vec<u8>) {
        let held = out.len();
        if self.marks > 0 {
            out.push(b'>');
        }
        out.extend_from_slice(&FROM[..self.letters]);
        if out.len() > held {
            self.last = out.last().copied().unwrap_or_default();
        }
        (self.marks, self.letters, self.inside) = (0, 0, true);
    }

    fn finish(&mut self, out: &mut Vec<u8>) {
        if !self.inside {
            self.release(out);
        }
    }
}

/// The length of the lines before the header of a message in which some program has noted something.
fn notes_in_front(text: &[u8]) -> usize {
    let is_note = |line: &[u8]| {
        let name = line
            .iter()
            .position(|b| *b == b':')
            .and_then(|i| line.get(..i));
        name.is_some_and(|name| {
            NOTES
                .iter()
                .any(|n| n.as_bytes().eq_ignore_ascii_case(name))
        })
    };
    let lines = text.split_inclusive(|b| *b == b'\n');
    lines
        .take_while(|line| line.ends_with(b"\n") && is_note(line))
        .map(<[u8]>::len)
        .sum()
}

/// Up to the empty line after it.
fn head_of(text: &[u8]) -> &[u8] {
    let end = text.windows(4).position(|w| w == b"\r\n\r\n");
    end.and_then(|i| text.get(..i + 2)).unwrap_or(text)
}

/// The value of the first field with this name, in one line.
fn field(head: &[u8], name: &str) -> Option<String> {
    let mut lines = head.split(|b| *b == b'\n');
    let first = lines.find_map(|line| {
        let (field, value) = line.split_at_checked(line.iter().position(|b| *b == b':')?)?;
        field
            .trim_ascii_end()
            .eq_ignore_ascii_case(name.as_bytes())
            .then(|| value.get(1..))
            .flatten()
    })?;
    let more = lines.take_while(|line| matches!(line.first(), Some(b' ' | b'\t')));
    let all = std::iter::once(first)
        .chain(more)
        .map(|line| String::from_utf8_lossy(line.trim_ascii()).into_owned());
    Some(all.collect::<Vec<_>>().join(" "))
}

/// When it has arrived, as well as this can be known. The last server that had it says so. Without that it was
/// written by the user, and its own date is the right one. The line before it is often a time without a zone, or
/// the one at which some program has put it into the file.
fn received(head: &[u8], headers: &MessageHeaders, line: Option<&[u8]>) -> Option<Timestamp> {
    let by_server =
        field(head, "Received").and_then(|v| pr_mime::parse_date(v.rsplit_once(';')?.1));
    by_server
        .or(headers.date)
        .or_else(|| line.and_then(date_of))
        .filter(|t| *t > 0)
}

/// What the program that made the file knew about the message.
#[derive(Debug, PartialEq)]
struct Marks {
    flags: Flags,
    is_deleted: bool,
}

impl Marks {
    fn of(head: &[u8]) -> Self {
        let mut out = Self {
            flags: Flags::empty(),
            is_deleted: false,
        };
        let mut is_read = None;
        // Thunderbird, SeaMonkey.
        if let Some(bits) =
            field(head, "X-Mozilla-Status").and_then(|v| u32::from_str_radix(&v, 16).ok())
        {
            is_read = Some(bits & 1 != 0);
            out.flags.set(Flags::ANSWERED, bits & 2 != 0);
            out.flags.set(Flags::FLAGGED, bits & 4 != 0);
            // It disappears when the file is tidied up the next time.
            out.is_deleted = bits & 8 != 0;
        }
        // What comes from Google. These words are in the language of the account, and only the English ones are known.
        if let Some(labels) = field(head, "X-Gmail-Labels") {
            let has = |name: &str| {
                labels
                    .split(',')
                    .any(|l| l.trim().eq_ignore_ascii_case(name))
            };
            is_read = Some(!has("Unread"));
            out.flags.set(Flags::FLAGGED, has("Starred"));
        }
        // Mutt, Dovecot, Pine and most others.
        if let Some(status) = field(head, "Status") {
            is_read = Some(status.contains('R'));
        }
        if let Some(status) = field(head, "X-Status") {
            out.flags.set(Flags::ANSWERED, status.contains('A'));
            out.flags.set(Flags::FLAGGED, status.contains('F'));
        }
        // Somebody has kept it, so it is nothing that waits to be read.
        out.flags.set(Flags::SEEN, is_read.unwrap_or(true));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    const NOW: Timestamp = 1_798_016_400;

    fn plain(text: &[u8], is_marked: bool, size: usize) -> Vec<u8> {
        let (mut p, mut out) = (Plain::new(is_marked), Vec::new());
        text.chunks(size).for_each(|c| p.push(c, &mut out));
        p.finish(&mut out);
        out
    }

    #[test]
    fn marks_are_taken_away_and_lines_end_as_they_should_however_the_text_is_cut() {
        let text = b">From me\r\n>>From you\nFrom us\n>from all\n>>> From\r\n>Fro\n>\n\n>From \r\n>>>\n\r\r\n>From";
        let expected: &[u8] =
            b"From me\r\n>From you\r\nFrom us\r\n>from all\r\n>>> From\r\n>Fro\r\n>\r\n\r\nFrom \r\n>>>\r\n\r\r\n>From";
        let unmarked: &[u8] =
            b">From me\r\n>>From you\r\nFrom us\r\n>from all\r\n>>> From\r\n>Fro\r\n>\r\n\r\n>From \r\n>>>\r\n\r\r\n>From";
        for size in 1..=text.len() {
            assert_eq!(
                String::from_utf8_lossy(&plain(text, true, size)),
                String::from_utf8_lossy(expected),
                "in pieces of {size}"
            );
            assert_eq!(
                String::from_utf8_lossy(&plain(text, false, size)),
                String::from_utf8_lossy(unmarked),
                "in pieces of {size}"
            );
        }
        for (end, expected) in [
            ("a\r", "a\r"),
            ("\n", "\r\n"),
            (">Fr", ">Fr"),
            (">>", ">>"),
            ("", ""),
        ] {
            assert_eq!(plain(end.as_bytes(), true, 1), expected.as_bytes());
        }
    }

    #[test]
    fn a_line_of_marks_is_not_collected() {
        let mut p = Plain::new(true);
        let mut out = Vec::new();
        for _ in 0..100 {
            p.push(&[b'>'; 4096], &mut out);
        }
        p.push(b"From here\n", &mut out);
        assert_eq!(out.len(), 100 * 4096 + 11);
    }

    async fn read(content: &str) -> Vec<std::result::Result<(Message, String), Nothing>> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail");
        std::fs::write(&path, content).unwrap();
        let mut file = MailFile::open(&path, CancellationToken::new())
            .unwrap()
            .unwrap();
        let mut out = Vec::new();
        while let Some(piece) = file.next().unwrap() {
            match Message::new(&file, piece, NOW).unwrap() {
                Ok(m) => {
                    let text = m.whole().await.unwrap();
                    assert_eq!(text.len() as u64, m.len());
                    out.push(Ok((m, String::from_utf8(text.to_vec()).unwrap())));
                }
                Err(nothing) => out.push(Err(nothing)),
            }
        }
        out
    }
    async fn one(content: &str) -> (Message, String) {
        read(content).await.remove(0).unwrap()
    }

    #[tokio::test]
    async fn a_message_comes_out_as_it_was() {
        let all = read(
            "From ann@example.org Wed Dec 23 09:00:00 2026\nMessage-ID: <1@x>\nSubject: a\n\n>From here\nto there\n\n\
             From - Tue Jan 02 12:34:56 2024\r\nMessage-ID: <2@x>\r\nSubject: b\r\n\r\ntext\r\n\r\n",
        )
        .await;
        let texts: Vec<_> = all.iter().map(|m| m.as_ref().unwrap().1.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Message-ID: <1@x>\r\nSubject: a\r\n\r\nFrom here\r\nto there\r\n",
                "Message-ID: <2@x>\r\nSubject: b\r\n\r\ntext\r\n"
            ]
        );
        // In a file of its own nothing is a mark.
        let (_, text) = one("Message-ID: <1@x>\nSubject: a\n\n>From here\n").await;
        assert!(text.ends_with("\r\n\r\n>From here\r\n"));
    }

    #[tokio::test]
    async fn a_message_larger_than_the_memory_for_it_comes_out_as_it_was() {
        let body = ">From the start\nit goes on\n".repeat(20_000);
        let (m, text) = one(&format!(
            "From - Tue Jan 02 12:34:56 2024\nMessage-ID: <1@x>\n\n{body}"
        ))
        .await;
        assert_eq!(m.message_id, "1@x");
        assert!(
            text == format!(
                "Message-ID: <1@x>\r\n\r\n{}",
                "From the start\r\nit goes on\r\n".repeat(20_000)
            )
        );
    }

    #[tokio::test]
    async fn a_message_without_a_name_gets_the_same_one_every_time() {
        let text = "From: ann@example.org\nSubject: a\n\ntext\n";
        let (first, with) = one(text).await;
        let (again, _) = one(text).await;
        let (other, _) = one("From: ann@example.org\nSubject: a\n\nother text\n").await;
        assert_eq!(first.message_id, again.message_id);
        assert_ne!(first.message_id, other.message_id);
        assert_eq!(
            with,
            format!(
                "Message-ID: <{}>\r\n{}",
                first.message_id,
                text.replace('\n', "\r\n")
            )
        );
        assert_eq!(
            pr_mime::parse_headers(with.as_bytes()).message_id,
            Some(first.message_id)
        );
    }

    #[tokio::test]
    async fn when_a_message_came_is_what_the_last_server_says() {
        let line = "From - Tue Jan 02 12:34:56 2024\n";
        let received = "Received: from a by b\n\twith SMTP id 7; Mon, 1 Jan 2024 10:00:00 +0100\nReceived: from c by a; Mon, 1 Jan 2024 08:00:00 +0000\n";
        let date = "Date: Sun, 31 Dec 2023 23:00:00 +0000\n";
        for (head, at) in [
            (format!("{received}{date}"), 1_704_099_600),
            (date.to_owned(), 1_704_063_600),
            ("Date: yesterday\n".to_owned(), 1_704_198_896),
            (String::new(), 1_704_198_896),
            (
                "Date: Sun, 31 Dec 2090 23:00:00 +0000\n".to_owned(),
                NOW + DAY,
            ),
        ] {
            assert_eq!(
                one(&format!("{line}Subject: a\n{head}\ntext\n"))
                    .await
                    .0
                    .received_at,
                at,
                "{head}"
            );
        }
        // Nobody knows.
        assert_eq!(one("Subject: a\n\ntext\n").await.0.received_at, NOW);
    }

    #[tokio::test]
    async fn what_other_programs_have_noted_is_kept() {
        let none = Flags::empty();
        for (head, flags) in [
            ("", Flags::SEEN),
            ("Status: O\n", none),
            (
                "Status: RO\nX-Status: AF\n",
                Flags::SEEN | Flags::ANSWERED | Flags::FLAGGED,
            ),
            (
                "X-Mozilla-Status: 0001\nX-Mozilla-Status2: 00000000\n",
                Flags::SEEN,
            ),
            ("X-Mozilla-Status: 0006\n", Flags::ANSWERED | Flags::FLAGGED),
            (
                "X-Gmail-Labels: Inbox,Important,Opened,\n Starred\n",
                Flags::SEEN | Flags::FLAGGED,
            ),
            ("X-Gmail-Labels: Inbox,Unread,Work\n", none),
        ] {
            assert_eq!(
                one(&format!("Subject: a\n{head}\nStatus: RO\n"))
                    .await
                    .0
                    .flags,
                flags,
                "{head}"
            );
        }
        let all = read(
            "From - Tue Jan 02 12:34:56 2024\nX-Mozilla-Status: 0009\nSubject: a\n\ntext\n\n\
             From - Tue Jan 02 12:34:56 2024\n\n\n\
             From - Tue Jan 02 12:34:56 2024\nSubject: c\n\n",
        )
        .await;
        let nothing: Vec<_> = all.iter().map(|m| m.as_ref().err()).collect();
        assert_eq!(
            nothing,
            [Some(&Nothing::Deleted), Some(&Nothing::Unreadable), None]
        );
    }

    #[tokio::test]
    async fn notes_in_front_of_a_message_are_not_part_of_it() {
        let keys = format!("X-Mozilla-Keys: {}", " ".repeat(80));
        let notes = format!("X-Mozilla-Status: 0004\r\nx-mozilla-status2: 00000000\r\n{keys}\r\n");
        let message = "Message-ID: <1@x>\r\nStatus: RO\r\n\r\nStatus: O\r\n";
        let (m, text) = one(&format!(
            "From - Tue Jan 02 12:34:56 2024\r\n{notes}{message}"
        ))
        .await;
        assert_eq!(text, message, "those of others stay");
        assert_eq!(m.flags, Flags::SEEN | Flags::FLAGGED);
        // Our own.
        let (m, text) = one("From a@b Tue Jan  2 12:34:56 2024\nStatus: O\r\nX-Status: F\r\nMessage-ID: <1@x>\r\nStatus: RO\r\n").await;
        assert_eq!(
            (m.flags, text.as_str()),
            (Flags::FLAGGED, "Message-ID: <1@x>\r\nStatus: RO\r\n")
        );
        // A message in a file of its own has none.
        let alone = "Status: RO\r\nMessage-ID: <1@x>\r\n\r\n";
        assert_eq!(one(alone).await.1, alone);
    }
}
