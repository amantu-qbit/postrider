//! Taking a message apart, so that its files can go another way than the rest.
//!
//! The message is read three times: to see what is in it, to write it down without the files, and to
//! read the files one after the other. None of that keeps more of it in memory than what is written
//! down.

use super::head::Head;
use super::split::{Event, Splitter};
use pr_types::transfer::TransferDecoder;
use pr_types::{Error, MessageSource, Result};
use std::collections::{HashMap, HashSet, VecDeque};
use tokio::io::{AsyncRead, AsyncReadExt};

const CHUNK: usize = 64 << 10;
/// Something has to be where a multipart had nothing but files.
const PLACEHOLDER: &[u8] = b"Content-Type: text/plain; charset=utf-8\r\n\r\n";
/// Types that stop being what they are when something inside of them changes.
const SEALED: &[&str] = &[
    "multipart/signed",
    "multipart/encrypted",
    "multipart/report",
    "application/pkcs7-mime",
    "application/x-pkcs7-mime",
];

/// A part that can travel as a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct File {
    pub section: String,
    pub name: String,
    pub mime: String,
    pub content_id: Option<String>,
    pub is_inline: bool,
    /// Decoded.
    pub size: u64,
}

/// What is in a message.
#[derive(Debug, Default)]
pub(crate) struct Survey {
    leaves: Vec<Leaf>,
    /// Signed or encrypted as a whole, so nothing in it may change.
    pub is_sealed: bool,
    pub has_html: bool,
    size: u64,
}

#[derive(Debug)]
struct Leaf {
    section: String,
    /// `None` for what has to stay.
    file: Option<File>,
    /// With its header and the line before it.
    raw: u64,
}

/// The parts to leave out when a message is written down.
#[derive(Debug, Default)]
pub(crate) struct Cut {
    sections: HashSet<String>,
    /// Those that leave something in their place.
    placeholders: HashSet<String>,
}

fn unreadable(e: std::io::Error) -> Error {
    Error::storage(format!("The message could not be read: {}", e.kind()))
}

type Sink<'a> = &'a mut (dyn FnMut(Event<'_>) -> Result<()> + Send);

async fn read(message: &dyn MessageSource, out: Sink<'_>) -> Result<()> {
    let mut source = message.open().await?;
    let mut splitter = Splitter::new();
    let mut buffer = vec![0; CHUNK];
    loop {
        let n = source.read(&mut buffer).await.map_err(unreadable)?;
        if n == 0 {
            return splitter.finish(out);
        }
        splitter.push(buffer.get(..n).unwrap_or_default(), out)?;
    }
}

/// The multipart that a part is in. The outermost has an empty number.
fn parent(section: &str) -> &str {
    section.rsplit_once('.').map_or("", |(parent, _)| parent)
}

/// All multiparts around a part, from the inside.
fn above(section: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(parent(section)), |s| {
        (!s.is_empty()).then(|| parent(s))
    })
}

impl Survey {
    pub async fn of(message: &dyn MessageSource) -> Result<Self> {
        let mut survey = Self::default();
        // Multiparts whose parts have to stay together, and those whose parts are versions of one text.
        let (mut whole, mut versions) = (HashSet::new(), HashSet::new());
        let mut decoder: Option<TransferDecoder> = None;
        let (mut line, mut any, mut decoded) = (0u64, false, Vec::new());
        read(message, &mut |event| {
            let raw = match &event {
                Event::Multipart { raw, .. } | Event::Part { raw, .. } => raw,
                Event::Delimiter(d) | Event::Data(d) | Event::Other(d) => d,
            };
            let raw = raw.len() as u64;
            survey.size += raw;
            if !matches!(event, Event::Data(_)) {
                decoded.clear();
                if let Some(d) = decoder.take() {
                    d.finish(&mut decoded);
                    survey.count(decoded.len());
                }
            }
            match event {
                Event::Multipart { section, head, .. } => {
                    any = true;
                    let kind = head.content_type().value;
                    if SEALED.contains(&kind.as_str()) {
                        survey.is_sealed |= section.is_empty();
                        whole.insert(section);
                    } else if kind == "multipart/alternative" {
                        versions.insert(section);
                    }
                }
                Event::Part { section, head, .. } => {
                    let kind = head.content_type().value;
                    survey.has_html |= kind == "text/html";
                    survey.is_sealed |= !any && SEALED.contains(&kind.as_str());
                    let stays = above(&section).any(|m| whole.contains(m));
                    // Pictures of a version are files all the same.
                    let version = versions.contains(parent(&section));
                    let file = file(&section, head, version).filter(|_| !stays);
                    // The header of the message is not part of its only file.
                    let raw = if any {
                        raw + std::mem::take(&mut line)
                    } else {
                        0
                    };
                    survey.leaves.push(Leaf { section, file, raw });
                    decoder = Some(TransferDecoder::new(head.encoding()));
                }
                Event::Data(d) => {
                    decoded.clear();
                    if let Some(decoder) = &mut decoder {
                        decoder.push(d, &mut decoded);
                    }
                    survey.count(decoded.len());
                    if let Some(leaf) = survey.leaves.last_mut() {
                        leaf.raw += raw;
                    }
                }
                Event::Delimiter(_) => line = raw,
                Event::Other(_) => {}
            }
            Ok(())
        })
        .await?;
        if let Some(d) = decoder {
            decoded.clear();
            d.finish(&mut decoded);
            survey.count(decoded.len());
        }
        Ok(survey)
    }

    fn count(&mut self, decoded: usize) {
        if let Some(Leaf {
            file: Some(file), ..
        }) = self.leaves.last_mut()
        {
            file.size += decoded as u64;
        }
    }

    /// Everything that can travel as a file.
    pub fn files(&self) -> Vec<File> {
        self.leaves.iter().filter_map(|l| l.file.clone()).collect()
    }

    /// As few files as possible, so that the rest has at most `limit` bytes. `None` if it is longer
    /// even without all of them.
    pub fn files_beyond(&self, limit: u64) -> Option<Vec<File>> {
        let mut largest: Vec<(usize, &Leaf)> = self
            .leaves
            .iter()
            .enumerate()
            .filter(|(_, l)| l.file.is_some())
            .collect();
        largest.sort_by_key(|(_, l)| std::cmp::Reverse(l.raw));
        let mut rest = self.size;
        let mut taken = Vec::new();
        for (i, leaf) in largest {
            if rest <= limit {
                break;
            }
            // What stays in its place is not worth counting, but it must not be forgotten.
            rest = rest
                .saturating_sub(leaf.raw)
                .saturating_add(PLACEHOLDER.len() as u64);
            taken.push(i);
        }
        taken.sort_unstable();
        let files = taken
            .into_iter()
            .filter_map(|i| self.leaves.get(i)?.file.clone());
        (rest <= limit).then(|| files.collect())
    }

    pub fn cut(&self, files: &[File]) -> Cut {
        let sections: HashSet<String> = files.iter().map(|f| f.section.clone()).collect();
        // For each multipart, its first leaf and whether all of them are cut.
        let mut inside: HashMap<&str, (&str, bool)> = HashMap::new();
        for leaf in &self.leaves {
            let is_cut = sections.contains(&leaf.section);
            for multipart in above(&leaf.section) {
                inside.entry(multipart).or_insert((&leaf.section, true)).1 &= is_cut;
            }
        }
        let is_empty = |s: &&String| inside.get(parent(s)) == Some(&(s.as_str(), true));
        let placeholders = sections.iter().filter(is_empty).cloned().collect();
        Cut {
            sections,
            placeholders,
        }
    }
}

/// `is_version`: the part is another form of the text and not something that goes with it.
fn file(section: &str, head: &Head, is_version: bool) -> Option<File> {
    let (kind, disposition) = (head.content_type().value, head.disposition().value);
    let name = head.file_name();
    let attached = disposition == "attachment";
    let is_text =
        matches!(kind.as_str(), "text/plain" | "text/html" | "text/calendar") && name.is_none();
    if kind.starts_with("multipart/") || !attached && (is_text || is_version) {
        return None;
    }
    let content_id = head.content_id().map(str::to_owned);
    let mut name = name.unwrap_or_else(|| "attachment".to_owned());
    // Exchange would encode a message like any other file, which RFC 2046 forbids for this type.
    let mime = if kind.starts_with("message/") {
        if !name.to_ascii_lowercase().ends_with(".eml") {
            name.push_str(".eml");
        }
        "application/octet-stream".to_owned()
    } else {
        kind
    };
    let is_inline = !attached && content_id.is_some();
    Some(File {
        section: section.to_owned(),
        name,
        mime,
        content_id,
        is_inline,
        size: 0,
    })
}

/// Writes the message down with another header, which comes without the empty line at its end, and
/// without some of its parts. `None` if that is clearly longer than `limit`.
pub(crate) async fn without(
    message: &dyn MessageSource,
    header: &[u8],
    cut: &Cut,
    limit: u64,
) -> Result<Option<Vec<u8>>> {
    let mut out = Vec::with_capacity(
        usize::try_from(message.len().min(limit))
            .unwrap_or(0)
            .saturating_add(CHUNK),
    );
    let (mut line, mut first, mut skipping) = (Vec::new(), true, false);
    let max = usize::try_from(limit)
        .unwrap_or(usize::MAX)
        .saturating_add(CHUNK);
    let mut is_too_long = false;
    read(message, &mut |event| {
        // The rest is read without keeping it, which is no work worth saving.
        is_too_long |= out.len() > max;
        if is_too_long {
            return Ok(());
        }
        match event {
            Event::Delimiter(d) => {
                skipping = false;
                line = d.to_vec();
            }
            Event::Multipart { raw, .. } => {
                out.append(&mut line);
                if std::mem::take(&mut first) {
                    out.extend_from_slice(header);
                    out.extend_from_slice(b"\r\n");
                } else {
                    out.extend_from_slice(raw);
                }
            }
            Event::Part { section, raw, .. } => {
                let is_root = std::mem::take(&mut first);
                skipping = cut.sections.contains(&section);
                match (skipping, is_root) {
                    (true, true) => {
                        out.extend_from_slice(&without_content(header));
                        out.extend_from_slice(PLACEHOLDER);
                    }
                    (true, false) if cut.placeholders.contains(&section) => {
                        out.append(&mut line);
                        out.extend_from_slice(PLACEHOLDER);
                    }
                    (true, false) => line.clear(),
                    (false, true) => {
                        out.extend_from_slice(header);
                        out.extend_from_slice(b"\r\n");
                    }
                    (false, false) => {
                        out.append(&mut line);
                        out.extend_from_slice(raw);
                    }
                }
            }
            Event::Data(d) if !skipping => out.extend_from_slice(d),
            Event::Data(_) => {}
            Event::Other(d) => {
                skipping = false;
                out.append(&mut line);
                out.extend_from_slice(d);
            }
        }
        Ok(())
    })
    .await?;
    Ok((!is_too_long).then_some(out))
}

/// A header without the fields that describe the body.
fn without_content(header: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(header.len());
    let mut keep = true;
    for line in header.split_inclusive(|b| *b == b'\n') {
        if !line.starts_with(b" ") && !line.starts_with(b"\t") {
            let name = line.get(..8).unwrap_or_default();
            keep = !name.eq_ignore_ascii_case(b"content-");
        }
        if keep {
            out.extend_from_slice(line);
        }
    }
    out
}

/// A piece of what [`Files`] reads.
#[derive(Debug)]
pub(crate) enum Step {
    Begin(File),
    /// Decoded.
    Data(Vec<u8>),
    End,
}

/// Reads files out of a message, one after the other.
pub(crate) struct Files {
    source: Box<dyn AsyncRead + Send + Unpin>,
    buffer: Vec<u8>,
    splitter: Option<Splitter>,
    taking: Taking,
}

#[derive(Default)]
struct Taking {
    wanted: HashMap<String, File>,
    decoder: Option<TransferDecoder>,
    steps: VecDeque<Step>,
}

impl Files {
    pub async fn open(message: &dyn MessageSource, files: &[File]) -> Result<Self> {
        let wanted = files
            .iter()
            .map(|f| (f.section.clone(), f.clone()))
            .collect();
        Ok(Self {
            source: message.open().await?,
            buffer: vec![0; CHUNK],
            splitter: Some(Splitter::new()),
            taking: Taking {
                wanted,
                ..Taking::default()
            },
        })
    }

    pub async fn next(&mut self) -> Result<Option<Step>> {
        loop {
            if let Some(step) = self.taking.steps.pop_front() {
                return Ok(Some(step));
            }
            let Some(splitter) = &mut self.splitter else {
                return Ok(None);
            };
            let n = self
                .source
                .read(&mut self.buffer)
                .await
                .map_err(unreadable)?;
            let taking = &mut self.taking;
            if n > 0 {
                splitter.push(self.buffer.get(..n).unwrap_or_default(), &mut |e| {
                    taking.take(e)
                })?;
            } else if let Some(splitter) = self.splitter.take() {
                splitter.finish(&mut |e| taking.take(e))?;
                taking.end();
            }
        }
    }
}

impl Taking {
    fn take(&mut self, event: Event<'_>) -> Result<()> {
        match event {
            Event::Data(d) => {
                if let Some(decoder) = &mut self.decoder {
                    if !matches!(self.steps.back(), Some(Step::Data(_))) {
                        self.steps.push_back(Step::Data(Vec::new()));
                    }
                    if let Some(Step::Data(data)) = self.steps.back_mut() {
                        decoder.push(d, data);
                    }
                }
            }
            Event::Part { section, head, .. } => {
                self.end();
                if let Some(file) = self.wanted.remove(&section) {
                    self.steps.push_back(Step::Begin(file));
                    self.decoder = Some(TransferDecoder::new(head.encoding()));
                }
            }
            Event::Delimiter(_) | Event::Multipart { .. } | Event::Other(_) => self.end(),
        }
        Ok(())
    }

    fn end(&mut self) {
        if let Some(decoder) = self.decoder.take() {
            let mut data = Vec::new();
            decoder.finish(&mut data);
            self.steps.push_back(Step::Data(data));
            self.steps.push_back(Step::End);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    const MIXED: &str = "Subject: x\r\nContent-Type: multipart/mixed; boundary=a\r\n\r\n--a\r\n\
        Content-Type: multipart/related; boundary=b\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>Hi\r\n--b\r\n\
        Content-Type: image/png; name=p.png\r\nContent-ID: <p@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--b--\r\n\
        --a\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"a b.pdf\"\r\n\r\n0123456789\r\n--a\r\n\
        Content-Type: message/rfc822\r\n\r\nSubject: inner\r\n\r\ntext\r\n--a--\r\n";

    async fn survey(raw: &str) -> Survey {
        Survey::of(&Bytes::copy_from_slice(raw.as_bytes()))
            .await
            .unwrap()
    }

    /// It does not matter in which pieces the message comes.
    async fn split(raw: &str, limit: u64) -> Option<(String, Vec<(File, Vec<u8>)>)> {
        let result = in_pieces(raw, limit, usize::MAX).await;
        for size in [1, 7, 100] {
            assert_eq!(
                in_pieces(raw, limit, size).await,
                result,
                "pieces of {size}"
            );
        }
        result
    }

    async fn in_pieces(
        raw: &str,
        limit: u64,
        size: usize,
    ) -> Option<(String, Vec<(File, Vec<u8>)>)> {
        let message = crate::tests::Slow(Bytes::copy_from_slice(raw.as_bytes()), size);
        let survey = Survey::of(&message).await.unwrap();
        let files = survey.files_beyond(limit)?;
        let header = raw.split_once("\r\n\r\n").map_or("", |(h, _)| h).to_owned() + "\r\n";
        let rest = without(&message, header.as_bytes(), &survey.cut(&files), 1 << 20)
            .await
            .unwrap()
            .unwrap();
        let mut reader = Files::open(&message, &files).await.unwrap();
        let mut found: Vec<(File, Vec<u8>)> = Vec::new();
        let mut open = false;
        while let Some(step) = reader.next().await.unwrap() {
            match step {
                Step::Begin(file) => {
                    assert!(!std::mem::replace(&mut open, true));
                    found.push((file, Vec::new()));
                }
                Step::Data(d) => found.last_mut().unwrap().1.extend(d),
                Step::End => assert!(std::mem::take(&mut open)),
            }
        }
        assert!(!open);
        assert_eq!(found.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), files);
        assert!(
            found.iter().all(|(f, d)| f.size == d.len() as u64),
            "{found:?}"
        );
        Some((String::from_utf8(rest).unwrap(), found))
    }

    #[tokio::test]
    async fn what_travels_as_a_file() {
        let s = survey(MIXED).await;
        assert!(s.has_html && !s.is_sealed);
        let show: Vec<String> = s
            .files()
            .iter()
            .map(|f| {
                format!(
                    "{} {} {} {:?} {} {}",
                    f.section, f.name, f.mime, f.content_id, f.is_inline, f.size
                )
            })
            .collect();
        assert_eq!(
            show,
            [
                "1.2 p.png image/png Some(\"p@x\") true 3",
                "2 a b.pdf application/pdf None false 10",
                "3 attachment.eml application/octet-stream None false 22",
            ]
        );
    }

    #[tokio::test]
    async fn only_as_much_as_necessary_is_taken_out() {
        let len = MIXED.len() as u64;
        let (rest, files) = split(MIXED, len).await.unwrap();
        assert_eq!((rest.as_str(), files.len()), (MIXED, 0));
        let (rest, files) = split(MIXED, len - 1).await.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].1, [0, 1, 2], "the largest with its header");
        assert!(
            rest.contains("<p>Hi\r\n--b--") && rest.contains("0123456789"),
            "{rest}"
        );
        let (rest, files) = split(MIXED, 300).await.unwrap();
        assert_eq!(files.len(), 3);
        assert!(
            rest.ends_with("<p>Hi\r\n--b--\r\n\r\n--a--\r\n")
                || rest.ends_with("<p>Hi\r\n--b--\r\n--a--\r\n"),
            "{rest}"
        );
        assert!(split(MIXED, 100).await.is_none());
    }

    #[tokio::test]
    async fn a_message_that_is_only_a_file() {
        let raw = "Subject: x\r\nContent-Type: application/pdf;\r\n name=a.pdf\r\nMIME-Version: 1.0\r\n\r\n0123456789";
        let (rest, files) = split(raw, raw.len() as u64 - 9).await.unwrap_or_default();
        // The placeholder is longer than what it stands for.
        assert!(rest.is_empty() && files.is_empty());
        let raw = raw.to_owned() + &"x".repeat(1000);
        let (rest, files) = split(&raw, 200).await.unwrap();
        assert_eq!(
            rest,
            "Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n"
        );
        assert_eq!(
            (files[0].0.name.as_str(), files[0].1.len()),
            ("a.pdf", 1010)
        );
    }

    #[tokio::test]
    async fn no_multipart_is_left_empty() {
        let body = "x".repeat(500);
        let part = |b: &str| format!("--{b}\r\nContent-Type: image/png\r\n\r\n{body}\r\n");
        let raw = format!(
            "Content-Type: multipart/mixed; boundary=a\r\n\r\n--a\r\nContent-Type: multipart/related; boundary=b\r\n\r\n{}{}--b--\r\n{}--a--\r\n",
            part("b"),
            part("b"),
            part("a")
        );
        let (rest, files) = split(&raw, 400).await.unwrap();
        assert_eq!(files.len(), 3);
        let s = survey(&rest).await;
        assert!(!s.leaves.is_empty() && s.files().is_empty(), "{rest}");
        assert!(rest.contains("--b\r\nContent-Type: text/plain"));
    }

    #[tokio::test]
    async fn what_is_sealed_stays_whole() {
        let signed = "Content-Type: multipart/signed; boundary=s\r\n\r\n--s\r\nContent-Type: image/png\r\n\r\nx\r\n--s\r\n\
            Content-Type: application/pgp-signature; name=signature.asc\r\n\r\ny\r\n--s--\r\n";
        let s = survey(signed).await;
        assert!(s.is_sealed && s.files().is_empty());
        assert!(
            survey("Content-Type: application/pkcs7-mime; name=smime.p7m\r\n\r\nx")
                .await
                .is_sealed
        );
        // In another message, as mailing lists send it.
        let nested = format!(
            "Content-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\n{signed}--m\r\nContent-Type: image/gif\r\n\r\nz\r\n--m--\r\n"
        );
        let s = survey(&nested).await;
        assert!(!s.is_sealed);
        assert_eq!(
            s.files()
                .iter()
                .map(|f| f.section.as_str())
                .collect::<Vec<_>>(),
            ["2"]
        );
    }

    #[tokio::test]
    async fn versions_of_the_text_are_no_files() {
        let raw = "Content-Type: multipart/alternative; boundary=a\r\n\r\n--a\r\nContent-Type: text/plain\r\n\r\nx\r\n--a\r\n\
            Content-Type: text/x-amp-html\r\n\r\ny\r\n--a\r\nContent-Type: multipart/related; boundary=b\r\n\r\n--b\r\n\
            Content-Type: text/html\r\n\r\nz\r\n--b\r\nContent-Type: image/png\r\n\r\nw\r\n--b--\r\n--a--\r\n";
        let files = survey(raw).await.files();
        assert_eq!(
            files.iter().map(|f| f.section.as_str()).collect::<Vec<_>>(),
            ["3.2"]
        );
    }
}
