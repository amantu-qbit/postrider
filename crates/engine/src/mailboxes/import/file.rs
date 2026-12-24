//! The files that mail comes in: mbox in any of its forms, and single messages (`.eml`).
//!
//! In an mbox, a line "From", sender, date stands before every message. Programs disagree about the rest: what
//! stands in the place of the sender, whether the date has a zone, how a line in the text is kept from being taken
//! for such a beginning, how lines end. This reads what all of them write.
//!
//! A file can be larger than the memory of the computer, so it is only ever read from front to back.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

const BUFFER: usize = 256 << 10;
/// So far one can look ahead: at the line before a message, and at the beginning of the next one.
const AHEAD: usize = 4 << 10;
const FROM: &[u8] = b"From ";
/// Fields that a message has. A text with a colon in its first line is none.
const FIELDS: [&str; 7] = [
    "From",
    "To",
    "Date",
    "Subject",
    "Received",
    "Message-ID",
    "Return-Path",
];

/// A file with mail in it.
pub(super) struct MailFile {
    path: PathBuf,
    file: File,
    buffer: Vec<u8>,
    /// So much of `buffer` has been dealt with …
    used: usize,
    /// … and that is so far into the file.
    at: u64,
    is_end: bool,
    /// The whole file is one message, or what comes after this line is one.
    next: Next,
    /// The first of these lines has a date. Then all of them have.
    is_dated: bool,
    stop: CancellationToken,
}

enum Next {
    All,
    After(Vec<u8>),
    Nothing,
}

/// Where a message is in its file.
#[derive(Debug)]
pub(super) struct Piece {
    pub start: u64,
    pub end: u64,
    /// The line before it, if there is one. Then the text may have marks that keep its lines from looking like it.
    pub line: Option<Vec<u8>>,
}

impl MailFile {
    /// `None` if there is no mail in it. Everything ends with an error once `stop` is cancelled.
    pub fn open(path: &Path, stop: CancellationToken) -> io::Result<Option<Self>> {
        // Apple Mail makes a folder of this name for each mailbox, and the file is in there.
        let path = if path.is_dir() {
            path.join("mbox")
        } else {
            path.to_owned()
        };
        let mut f = Self {
            file: File::open(&path)?,
            path,
            buffer: Vec::with_capacity(BUFFER),
            used: 0,
            at: 0,
            is_end: false,
            next: Next::Nothing,
            is_dated: false,
            stop,
        };
        if f.ahead()?.starts_with(b"\xef\xbb\xbf") {
            f.skip(3);
        }
        while f
            .ahead()?
            .first()
            .is_some_and(|b| matches!(b, b'\r' | b'\n'))
        {
            f.skip(1);
        }
        let ahead = f.ahead()?;
        if ahead.starts_with(FROM) {
            let line = line_of(ahead).filter(|line| ahead.get(line.len()..).is_some_and(is_header));
            let Some(line) = line.map(<[u8]>::to_vec) else {
                return Ok(None);
            };
            f.is_dated = is_dated(&line);
            f.skip(line.len());
            f.next = Next::After(line);
        } else if is_message(ahead) {
            f.next = Next::All;
        } else {
            return Ok(None);
        }
        Ok(Some(f))
    }

    /// Where it is, which is not always what the user has chosen.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The next message.
    pub fn next(&mut self) -> io::Result<Option<Piece>> {
        let start = self.at;
        let line = match std::mem::replace(&mut self.next, Next::Nothing) {
            Next::Nothing => return Ok(None),
            Next::All => {
                let end = start.max(self.file.metadata()?.len());
                return Ok(Some(Piece {
                    start,
                    end,
                    line: None,
                }));
            }
            Next::After(line) => line,
        };
        // The length of the line before this one, if there was nothing in it.
        let mut empty = 0;
        loop {
            let is_dated = self.is_dated;
            let ahead = self.ahead()?;
            if ahead.is_empty() {
                break;
            }
            if let Some(line) = beginning(ahead, empty > 0, is_dated) {
                self.next = Next::After(line.to_vec());
                break;
            }
            empty = match ahead {
                [b'\n', ..] => 1,
                [b'\r', b'\n', ..] => 2,
                _ => 0,
            };
            self.skip_line()?;
        }
        // An empty line after each message belongs to the file and not to the message.
        let end = self.at - empty;
        if let Next::After(line) = &self.next {
            let n = line.len();
            self.skip(n);
        }
        Ok(Some(Piece {
            start,
            end,
            line: Some(line),
        }))
    }

    /// What comes next: as much as one can want to know, or everything up to the end of the file.
    fn ahead(&mut self) -> io::Result<&[u8]> {
        if self.buffer.len() - self.used < AHEAD && !self.is_end {
            if self.stop.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.buffer.drain(..self.used);
            self.used = 0;
            let wanted = (BUFFER - self.buffer.len()) as u64;
            // Ends before that only at the end of the file.
            let n = self
                .file
                .by_ref()
                .take(wanted)
                .read_to_end(&mut self.buffer)?;
            self.is_end = (n as u64) < wanted;
        }
        Ok(self.buffer.get(self.used..).unwrap_or_default())
    }

    /// `n` is no more than what is ahead.
    fn skip(&mut self, n: usize) {
        self.used += n;
        self.at += n as u64;
    }

    fn skip_line(&mut self) -> io::Result<()> {
        loop {
            let ahead = self.ahead()?;
            let (n, is_over) = match ahead.iter().position(|b| *b == b'\n') {
                Some(i) => (i + 1, true),
                None => (ahead.len(), ahead.is_empty()),
            };
            self.skip(n);
            if is_over {
                return Ok(());
            }
        }
    }
}

/// The line that a message follows, if it is what comes next.
fn beginning(ahead: &[u8], after_empty_line: bool, all_dated: bool) -> Option<&[u8]> {
    if !ahead.starts_with(FROM) {
        return None;
    }
    let line = line_of(ahead)?;
    let next = ahead.get(line.len()..)?;
    let is_one = match (is_dated(line), after_empty_line) {
        (true, true) => true,
        // The message before it does not end with a line break, and nobody has added one.
        (true, false) => is_header(next),
        // Some programs leave out the date, but then everywhere.
        (false, true) => !all_dated && is_header(next),
        (false, false) => false,
    };
    is_one.then_some(line)
}

/// With its end. `None` if it is too long to be looked at.
fn line_of(ahead: &[u8]) -> Option<&[u8]> {
    ahead.get(..ahead.iter().position(|b| *b == b'\n')? + 1)
}

/// The words after the sender, who may be anything but a word of the date.
fn date_words(line: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(line.strip_prefix(FROM)?).ok()?;
    let day = [
        "Mon ", "Tue ", "Wed ", "Thu ", "Fri ", "Sat ", "Sun ", "Mon,", "Tue,", "Wed,", "Thu,",
        "Fri,", "Sat,", "Sun,",
    ];
    let named = day
        .iter()
        .filter_map(|d| text.rfind(d))
        .filter(|i| *i > 0)
        .min();
    match named {
        Some(i) => text.get(i..),
        None => text.split_once(' ').map(|(_, rest)| rest),
    }
}

/// When the program that made the file has got the message, in its own zone unless it says another one.
pub(super) fn date_of(line: &[u8]) -> Option<i64> {
    date_words(line)
        .filter(|words| words.contains(':'))
        .and_then(pr_mime::parse_date)
}

fn is_dated(line: &[u8]) -> bool {
    date_of(line).is_some()
}

/// Whether this can be the first line of a message.
fn is_header(text: &[u8]) -> bool {
    name_of(text).is_some()
}

/// The name of the field that begins here.
fn name_of(text: &[u8]) -> Option<&str> {
    let colon = text.iter().take(100).position(|b| *b == b':')?;
    let name = std::str::from_utf8(text.get(..colon)?).ok()?.trim_end();
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic())).then_some(name)
}

/// Whether this is the beginning of a message, and not of any other text.
fn is_message(ahead: &[u8]) -> bool {
    if !is_header(ahead) {
        return false;
    }
    let lines = ahead
        .split(|b| *b == b'\n')
        .take_while(|line| !matches!(line, [] | [b'\r']));
    lines
        .filter_map(name_of)
        .any(|name| FIELDS.iter().any(|f| f.eq_ignore_ascii_case(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(content: &[u8]) -> (tempfile::TempDir, Option<MailFile>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail");
        std::fs::write(&path, content).unwrap();
        let file = MailFile::open(&path, CancellationToken::new()).unwrap();
        (dir, file)
    }
    /// The text of every message, as it is in the file.
    fn pieces(content: &[u8]) -> Vec<String> {
        let (_dir, file) = opened(content);
        let Some(mut file) = file else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while let Some(p) = file.next().unwrap() {
            out.push(
                String::from_utf8_lossy(&content[p.start as usize..p.end as usize]).into_owned(),
            );
        }
        out
    }

    #[test]
    fn messages_are_found_whatever_program_has_written_the_file() {
        for (writer, line) in [
            ("Postrider", "From ann@example.org Wed Dec 23 09:00:00 2026"),
            ("Thunderbird", "From - Tue Jan 02 12:34:56 2024"),
            (
                "Takeout",
                "From 1556193827370398613@xxx Sun Jan 24 07:16:13 +0000 2016",
            ),
            ("Eudora", "From ???@??? Mon Jan 01 00:00:00 2001"),
            (
                "without seconds",
                "From ann@example.org Wed Dec 23 09:00 2026",
            ),
            (
                "with a zone",
                "From ann@example.org Wed Dec 23 09:00:00 MET 2026",
            ),
            (
                "with a host",
                "From ann Wed Dec 23 09:00:00 2026 remote from uunet",
            ),
            (
                "in the other order",
                "From ann@example.org Wed, 23 Dec 2026 09:00:00 +0100",
            ),
            (
                "with a full name",
                "From Ann Example Wed Dec 23 09:00:00 2026",
            ),
        ] {
            for end in ["\n", "\r\n"] {
                let one = format!("Subject: one{end}{end}text{end}");
                let two = format!("Subject: two{end}{end}{end}From here on{end}{end}");
                let file = format!("{line}{end}{one}{end}{line}{end}{two}{end}{line}{end}{one}");
                assert_eq!(pieces(file.as_bytes()), [&*one, &two, &one], "{writer}");
            }
        }
        // Without any dates.
        assert_eq!(
            pieces(b"From ann\nSubject: 1\n\na\n\nFrom ben\nSubject: 2\n\nb\n\n"),
            ["Subject: 1\n\na\n", "Subject: 2\n\nb\n"]
        );
        // Without an empty line between them.
        let line = "From - Tue Jan 02 12:34:56 2024\n";
        let file = format!("{line}Subject: 1\n\na\n{line}Subject: 2\n\nb\n");
        assert_eq!(
            pieces(file.as_bytes()),
            ["Subject: 1\n\na\n", "Subject: 2\n\nb\n"]
        );
    }

    #[test]
    fn a_line_of_the_text_is_no_beginning() {
        let line = "From ann@example.org Wed Dec 23 09:00:00 2026\n";
        for text in [
            "From my point of view:\nit is fine\n",
            "From: me\n",
            "From Monday on\nSubject: open again\n",
            ">From ann@example.org Wed Dec 23 09:00:00 2026\nSubject: x\n",
            "He said\nFrom ann@example.org Wed Dec 23 09:00:00 2026\nand so on\n",
        ] {
            let one = format!("Subject: a\n\nHello\n\n{text}");
            assert_eq!(
                pieces(format!("{line}{one}\n{line}{one}\n").as_bytes()),
                [&*one, &one],
                "{text}"
            );
        }
    }

    #[test]
    fn a_single_message_is_the_whole_file() {
        let text = "Received: by here\r\nSubject: Hello\r\n\r\nText\r\n\r\nFrom - Tue Jan 02 12:34:56 2024\r\nmore\r\n\r\n";
        assert_eq!(pieces(text.as_bytes()), [text]);
        let (_dir, file) = opened(format!("\u{feff}\r\n{text}").as_bytes());
        let p = file.unwrap().next().unwrap().unwrap();
        assert_eq!((p.start, p.end, p.line), (5, 5 + text.len() as u64, None));
    }

    #[test]
    fn what_is_no_mail_is_not_taken_for_it() {
        for text in [
            &b""[..],
            b"\n\n\n",
            b"Shopping list: milk\nbread\n",
            b"https://example.org/\n",
            b"From here to there\nis a long way\n",
            b"\x89PNG\r\n\x1a\n",
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
            b"From ",
            b"Subject",
        ] {
            assert!(
                opened(text).1.is_none(),
                "{:?}",
                String::from_utf8_lossy(text)
            );
        }
    }

    #[test]
    fn nothing_depends_on_where_the_buffer_ends() {
        let line = "From - Tue Jan 02 12:34:56 2024\n";
        let mut content = String::new();
        let mut expected = Vec::new();
        for n in 0..400 {
            // Their lengths are such that every place in the buffer is met, also by lines longer than it.
            let long = if n % 100 == 7 {
                BUFFER * 2
            } else {
                700 + n * 13
            };
            let text = format!("Subject: {n}\n\n{}\n\nFrom me\n", "x".repeat(long));
            content += &format!("{line}{text}\n");
            expected.push(text);
        }
        assert!(pieces(content.as_bytes()) == expected);
    }

    #[test]
    fn a_folder_of_apple_mail_is_a_file_as_well() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Work.mbox");
        std::fs::create_dir(&path).unwrap();
        assert!(MailFile::open(&path, CancellationToken::new()).is_err());
        std::fs::write(
            path.join("mbox"),
            "From - Tue Jan 02 12:34:56 2024\nSubject: 1\n\n",
        )
        .unwrap();
        let mut file = MailFile::open(&path, CancellationToken::new())
            .unwrap()
            .unwrap();
        assert!(file.next().unwrap().is_some() && file.next().unwrap().is_none());
    }

    #[test]
    fn nobody_waits_for_the_end_of_a_file_that_is_not_wanted_any_more() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail");
        std::fs::write(
            &path,
            format!(
                "From - Tue Jan 02 12:34:56 2024\nSubject: 1\n\n{}",
                "x\n".repeat(BUFFER)
            ),
        )
        .unwrap();
        let stop = CancellationToken::new();
        let mut file = MailFile::open(&path, stop.clone()).unwrap().unwrap();
        stop.cancel();
        assert_eq!(file.next().unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}
