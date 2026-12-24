//! The format of the files: mbox in the form that can be undone, which is called "mboxrd".
//!
//! Every message begins with a line "From", sender, date, and ends with an empty line. A line in a message
//! that could be taken for such a beginning gets a ">" in front, also if it has some already, so that a
//! reader can take exactly one away again.
//!
//! The message itself stays as the server has it, byte for byte, with its own line endings, because signatures
//! would not survive anything else. The lines in front of it say whether it was read, answered or has a star, as
//! programs have always done it in such files. Nobody signs them, and whoever takes the message out of the file
//! takes them away again.

use pr_types::{Flags, Timestamp};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::fs::File;
use tokio::io::{AsyncSeekExt, AsyncWrite, AsyncWriteExt};

const FROM: &[u8] = b"From ";
/// Transformed at a time.
const CHUNK: usize = 64 * 1024;

/// A file that messages are appended to: call `begin`, write the message, and call `end`. A message that does
/// not come to its end leaves nothing behind.
pub(super) struct Mbox {
    file: File,
    quoting: Quoting,
    /// Transformed, but not in the file yet, from `sent` on.
    out: Vec<u8>,
    sent: usize,
    /// Bytes in the file.
    len: u64,
    /// Where the current message begins.
    open: Option<u64>,
    last: Option<u8>,
    trouble: Option<io::ErrorKind>,
}

impl Mbox {
    pub fn new(file: File) -> Self {
        Self {
            file,
            quoting: Quoting::default(),
            out: Vec::new(),
            sent: 0,
            len: 0,
            open: None,
            last: None,
            trouble: None,
        }
    }

    pub async fn begin(
        &mut self,
        sender: &str,
        received_at: Timestamp,
        flags: Flags,
    ) -> io::Result<()> {
        self.forget().await?;
        self.open = Some(self.len);
        self.out
            .extend_from_slice(beginning(sender, received_at).as_bytes());
        self.out.extend_from_slice(notes(flags).as_bytes());
        self.drained().await
    }

    pub async fn end(&mut self) -> io::Result<()> {
        self.quoting.finish(&mut self.out);
        if self.last.is_some_and(|b| b != b'\n') {
            self.out.extend_from_slice(b"\r\n");
        }
        self.out.push(b'\n');
        self.drained().await?;
        self.open = None;
        Ok(())
    }

    /// Take back a message that has only come in part.
    pub async fn forget(&mut self) -> io::Result<()> {
        self.quoting = Quoting::default();
        self.last = None;
        self.out.clear();
        self.sent = 0;
        if let Some(start) = self.open {
            // Also waits for what the operating system is still busy with.
            self.file.set_len(start).await?;
            self.file.seek(io::SeekFrom::Start(start)).await?;
            (self.len, self.open) = (start, None);
        }
        Ok(())
    }

    /// Nothing more comes. Everything is on the disk afterwards.
    pub async fn finish(mut self) -> io::Result<()> {
        self.forget().await?;
        self.file.flush().await?;
        self.file.sync_all().await
    }

    /// Whether writing has failed. Whoever writes to this may blame somebody else for it.
    pub fn trouble(&self) -> Option<io::Error> {
        self.trouble.map(Into::into)
    }

    async fn drained(&mut self) -> io::Result<()> {
        std::future::poll_fn(|cx| self.drain(cx)).await
    }

    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(rest) = self.out.get(self.sent..).filter(|r| !r.is_empty()) {
            let n = match ready!(Pin::new(&mut self.file).poll_write(cx, rest)) {
                Ok(0) => Err(io::ErrorKind::WriteZero.into()),
                n => n,
            };
            let n = n.inspect_err(|e| self.trouble = Some(e.kind()))?;
            self.sent += n;
            self.len += n as u64;
        }
        self.out.clear();
        self.sent = 0;
        Poll::Ready(Ok(()))
    }
}

/// The text of a message.
impl AsyncWrite for Mbox {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let me = self.get_mut();
        ready!(me.drain(cx))?;
        let some = &buf[..buf.len().min(CHUNK)];
        me.quoting.push(some, &mut me.out);
        me.last = some.last().copied().or(me.last);
        Poll::Ready(Ok(some.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let me = self.get_mut();
        ready!(me.drain(cx))?;
        Pin::new(&mut me.file).poll_flush(cx)
    }
    /// Others may come after this message.
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}

/// Finds lines that begin with "From ", or with that after some ">", wherever the pieces are cut.
#[derive(Default)]
struct Quoting {
    /// In the middle of a line that is none of them.
    inside: bool,
    /// At the beginning of a line, so much of "From " has come. It is held back.
    letters: usize,
}

impl Quoting {
    fn push(&mut self, mut data: &[u8], out: &mut Vec<u8>) {
        while let Some(&b) = data.first() {
            if self.inside {
                let end = data
                    .iter()
                    .position(|b| *b == b'\n')
                    .map_or(data.len(), |i| i + 1);
                let (line, rest) = data.split_at(end);
                out.extend_from_slice(line);
                self.inside = !line.ends_with(b"\n");
                data = rest;
                continue;
            }
            if self.letters == 0 && b == b'>' {
                // One more of them can be put anywhere among them.
                out.push(b);
            } else if FROM.get(self.letters) == Some(&b) {
                self.letters += 1;
                if self.letters == FROM.len() {
                    out.push(b'>');
                    self.release(out);
                }
            } else {
                // This one is looked at again.
                self.release(out);
                continue;
            }
            data = &data[1..];
        }
    }

    fn release(&mut self, out: &mut Vec<u8>) {
        out.extend_from_slice(&FROM[..self.letters]);
        *self = Self {
            inside: true,
            letters: 0,
        };
    }

    fn finish(&mut self, out: &mut Vec<u8>) {
        self.release(out);
        *self = Self::default();
    }
}

/// The line before a message. Its date is in UTC, in the form of the C function `asctime`, which every program
/// expects there.
fn beginning(sender: &str, at: Timestamp) -> String {
    let is_plain =
        !sender.is_empty() && sender.len() <= 320 && sender.bytes().all(|b| b.is_ascii_graphic());
    let sender = if is_plain { sender } else { "MAILER-DAEMON" };
    // Years with four digits.
    let at = at.clamp(0, 253_402_300_799);
    let (days, seconds) = (at / 86_400, at % 86_400);
    let (year, month, day) = civil(days);
    // The first of January 1970 was a Thursday.
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days % 7) as usize];
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(month - 1) as usize];
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!("From {sender} {weekday} {month} {day:>2} {hour:02}:{minute:02}:{second:02} {year}\n")
}

/// What the user has done with a message. Most programs understand the first two lines, Thunderbird the last one.
fn notes(flags: Flags) -> String {
    let when = |flag, letter| if flags.contains(flag) { letter } else { "" };
    let bits = [Flags::SEEN, Flags::ANSWERED, Flags::FLAGGED];
    let bits = bits
        .iter()
        .rev()
        .fold(0, |all, flag| all << 1 | u8::from(flags.contains(*flag)));
    let mut out = format!("Status: {}O\r\n", when(Flags::SEEN, "R"));
    if bits > 1 {
        out += &format!(
            "X-Status: {}{}\r\n",
            when(Flags::ANSWERED, "A"),
            when(Flags::FLAGGED, "F")
        );
    }
    out + &format!("X-Mozilla-Status: {bits:04x}\r\n")
}

/// Year, month and day so many days after the first of January 1970.
fn civil(days: i64) -> (i64, i64, i64) {
    // In years that begin in March the leap day is the last one, so the months always begin on the same day.
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (date, month) = (
        day - (153 * month + 2) / 5 + 1,
        if month < 10 { month + 3 } else { month - 9 },
    );
    (year + era * 400 + i64::from(month <= 2), month, date)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a reader does with the lines of a message.
    fn unquoted(data: &[u8]) -> Vec<u8> {
        let one = |line: &[u8]| {
            let marks = line.iter().take_while(|b| **b == b'>').count();
            let skip = usize::from(marks > 0 && line[marks..].starts_with(FROM));
            line[skip..].to_vec()
        };
        data.split_inclusive(|b| *b == b'\n')
            .flat_map(one)
            .collect()
    }

    #[test]
    fn lines_that_look_like_a_beginning_are_marked_however_the_text_is_cut() {
        let text = b"From me\r\n>From you\nfrom us\r\n>>>From all\r\n> From\r\nFro\nFrom\n\r\n From \nFrom \n>>>\n\nend: From ";
        let expected: &[u8] =
            b">From me\r\n>>From you\nfrom us\r\n>>>>From all\r\n> From\r\nFro\nFrom\n\r\n From \n>From \n>>>\n\nend: From ";
        for size in 1..text.len() + 1 {
            let (mut q, mut out) = (Quoting::default(), Vec::new());
            text.chunks(size).for_each(|c| q.push(c, &mut out));
            q.finish(&mut out);
            assert_eq!(
                String::from_utf8_lossy(&out),
                String::from_utf8_lossy(expected),
                "in pieces of {size}"
            );
            assert_eq!(unquoted(&out), text);
        }
        for end in ["F", ">Fro", "From", ">>"] {
            let (mut q, mut out) = (Quoting::default(), Vec::new());
            q.push(end.as_bytes(), &mut out);
            q.finish(&mut out);
            assert_eq!(out, end.as_bytes());
        }
    }

    #[test]
    fn a_line_without_end_is_not_collected() {
        let (mut q, mut out) = (Quoting::default(), Vec::new());
        for _ in 0..1000 {
            q.push(&[b'>'; 4096], &mut out);
            assert_eq!(out.len(), 4096);
            out.clear();
        }
        q.push(b"From here", &mut out);
        assert_eq!(out, b">From here");
    }

    #[test]
    fn the_line_before_a_message_has_the_form_everybody_expects() {
        for (at, date) in [
            (0, "Thu Jan  1 00:00:00 1970"),
            (951_782_399, "Mon Feb 28 23:59:59 2000"),
            (951_782_400, "Tue Feb 29 00:00:00 2000"),
            (1_798_016_400, "Wed Dec 23 09:00:00 2026"),
            (4_107_542_400, "Mon Mar  1 00:00:00 2100"),
            (i64::MAX, "Fri Dec 31 23:59:59 9999"),
            (-5, "Thu Jan  1 00:00:00 1970"),
        ] {
            assert_eq!(
                beginning("ann@example.org", at),
                format!("From ann@example.org {date}\n")
            );
        }
        let long = format!("{}@example.org", "x".repeat(400));
        for odd in [
            "",
            "two words",
            "new\nline",
            "jörg@example.org",
            long.as_str(),
        ] {
            assert_eq!(
                beginning(odd, 0),
                "From MAILER-DAEMON Thu Jan  1 00:00:00 1970\n"
            );
        }
    }

    #[test]
    fn what_the_user_has_done_with_a_message_stands_before_it() {
        let (seen, answered, flagged) = (Flags::SEEN, Flags::ANSWERED, Flags::FLAGGED);
        for (flags, lines) in [
            (Flags::empty(), "Status: O\r\nX-Mozilla-Status: 0000\r\n"),
            (seen, "Status: RO\r\nX-Mozilla-Status: 0001\r\n"),
            (
                flagged,
                "Status: O\r\nX-Status: F\r\nX-Mozilla-Status: 0004\r\n",
            ),
            (
                seen | answered | flagged,
                "Status: RO\r\nX-Status: AF\r\nX-Mozilla-Status: 0007\r\n",
            ),
        ] {
            assert_eq!(notes(flags), lines);
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_full_disk_is_noticed_and_remembered() {
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let mut mbox = Mbox::new(File::from_std(full));
        let write = async {
            mbox.begin("a@example.org", 0, Flags::SEEN).await?;
            // The first write may only be on its way.
            mbox.write_all(b"text").await?;
            mbox.end().await?;
            mbox.begin("b@example.org", 0, Flags::SEEN).await
        };
        assert_eq!(write.await.unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert_eq!(mbox.trouble().unwrap().kind(), io::ErrorKind::StorageFull);
    }

    #[tokio::test]
    async fn a_message_that_breaks_off_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mbox");
        let mut mbox = Mbox::new(File::create(&path).await.unwrap());
        mbox.begin("a@example.org", 0, Flags::SEEN).await.unwrap();
        mbox.write_all(b"one\r\n").await.unwrap();
        mbox.end().await.unwrap();
        for _ in 0..2 {
            mbox.begin("b@example.org", 0, Flags::SEEN).await.unwrap();
            mbox.write_all(&vec![b'x'; 3 * CHUNK]).await.unwrap();
        }
        // Nobody has finished the second one.
        mbox.begin("c@example.org", 0, Flags::SEEN).await.unwrap();
        mbox.write_all(b"From three").await.unwrap();
        mbox.end().await.unwrap();
        mbox.begin("d@example.org", 0, Flags::SEEN).await.unwrap();
        mbox.write_all(b"four").await.unwrap();
        mbox.finish().await.unwrap();
        let there = std::fs::read(&path).unwrap();
        let begin = |who: &str| {
            format!(
                "From {who}@example.org Thu Jan  1 00:00:00 1970\n{}",
                notes(Flags::SEEN)
            )
        };
        assert_eq!(
            String::from_utf8_lossy(&there),
            format!("{}one\r\n\n{}>From three\r\n\n", begin("a"), begin("c"))
        );
    }
}
