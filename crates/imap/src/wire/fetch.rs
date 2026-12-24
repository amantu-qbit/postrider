//! What a FETCH response says about a message.

use super::{
    bodystructure,
    cursor::{Cursor, Value, lossy},
    date,
    flags::FlagSet,
};
use bytes::Bytes;
use pr_types::{Timestamp, structure::PartNode};

/// Longest identifier we keep (RFC 8474 allows 255 characters).
const MAX_ID: usize = 255;
/// Previews have 256 characters (RFC 8970), up to four bytes each.
const MAX_PREVIEW: usize = 1024;

/// Everything is optional: servers also send what nobody asked for, and leave out what they cannot
/// read.
#[derive(Debug, Default)]
pub(crate) struct Fetch {
    pub seq: u32,
    pub uid: Option<u32>,
    pub flags: Option<FlagSet>,
    pub modseq: Option<u64>,
    pub date: Option<Timestamp>,
    pub size: Option<u64>,
    /// EMAILID or X-GM-MSGID.
    pub global_id: Option<String>,
    /// THREADID or X-GM-THRID.
    pub thread_id: Option<String>,
    /// `X-GM-LABELS`, as sent.
    pub labels: Option<Vec<Vec<u8>>>,
    pub preview: Option<String>,
    /// `BODY[HEADER…]`
    pub header: Option<Bytes>,
    pub structure: Option<PartNode>,
    /// Other sections by number, the whole message under an empty one. `None` for `NIL`.
    pub sections: Vec<(String, Option<Bytes>)>,
}

impl Fetch {
    /// Reads the part after `* 5 FETCH`.
    pub fn parse(seq: u32, mut c: Cursor<'_>) -> Self {
        let mut out = Self {
            seq,
            ..Self::default()
        };
        c.eat(b'(');
        while c.more() {
            let (name, section) = c.attribute();
            out.item(&name.to_ascii_uppercase(), section, &mut c);
        }
        out
    }

    /// Roughly how much memory it takes.
    pub fn weight(&self) -> usize {
        fn parts(node: &PartNode) -> usize {
            node.children
                .iter()
                .fold(400, |n: usize, c| n.saturating_add(parts(c)))
        }
        let sections = self
            .sections
            .iter()
            .filter_map(|(_, s)| s.as_ref())
            .map(Bytes::len);
        let texts = self
            .header
            .as_ref()
            .map(Bytes::len)
            .into_iter()
            .chain(sections);
        texts.fold(
            self.structure.as_ref().map_or(400, parts),
            usize::saturating_add,
        )
    }

    fn item(&mut self, name: &[u8], section: Option<&[u8]>, c: &mut Cursor<'_>) {
        match (name, section) {
            (b"UID", _) => {
                self.uid = c
                    .number()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0);
            }
            (b"FLAGS", _) => self.flags = Some(FlagSet::parse(c)),
            (b"MODSEQ", _) => {
                self.modseq = in_list(c).and_then(|s| super::cursor::parse_number(&s))
            }
            (b"INTERNALDATE", _) => self.date = c.nstring().and_then(|s| date::parse(&s)),
            (b"RFC822.SIZE", _) => self.size = c.number(),
            (b"EMAILID" | b"X-GM-MSGID", _) => self.global_id = in_list(c).and_then(id),
            (b"THREADID" | b"X-GM-THRID", _) => self.thread_id = in_list(c).and_then(id),
            // Stalwart: `OBJECTID (EMAILID x THREADID y)`.
            (b"OBJECTID", _) if c.eat(b'(') => {
                while c.more() {
                    let (name, _) = c.attribute();
                    let value = in_list(c).and_then(id);
                    match name.to_ascii_uppercase().as_slice() {
                        b"EMAILID" => self.global_id = value,
                        b"THREADID" => self.thread_id = value,
                        _ => {}
                    }
                }
            }
            (b"X-GM-LABELS", _) => {
                let mut labels = Vec::new();
                if c.eat(b'(') {
                    while c.more() {
                        labels.extend(
                            c.string()
                                .filter(|_| labels.len() < 5000)
                                .map(|s| s.into_owned()),
                        );
                    }
                } else {
                    c.skip();
                }
                self.labels = Some(labels);
            }
            // `PREVIEW "text"`, and before it became a standard `SNIPPET (FUZZY "text")`.
            (b"PREVIEW" | b"SNIPPET", _) => {
                let text = match c.value() {
                    Some(Value::List) => {
                        let mut last = None;
                        while c.more() {
                            last = c.nstring();
                        }
                        last
                    }
                    Some(Value::Text(s)) => Some(s),
                    _ => None,
                };
                self.preview = text.map(|s| preview(&s)).filter(|s| !s.is_empty());
            }
            (b"BODYSTRUCTURE", _) | (b"BODY", None) => {
                // Without extensions `BODY` knows no dispositions, so the longer form wins.
                let structure = bodystructure::parse(c);
                if name == b"BODYSTRUCTURE" || self.structure.is_none() {
                    self.structure = structure;
                }
            }
            (b"BODY", Some(s))
                if s.get(..6)
                    .is_some_and(|s| s.eq_ignore_ascii_case(b"HEADER")) =>
            {
                self.header = c.nstring().map(|s| Bytes::copy_from_slice(&s));
            }
            (b"RFC822.HEADER", _) => self.header = c.nstring().map(|s| Bytes::copy_from_slice(&s)),
            (b"BODY" | b"BINARY", Some(s)) => {
                let data = c.nstring().map(|s| Bytes::copy_from_slice(&s));
                self.sections.push((lossy(s).to_ascii_uppercase(), data));
            }
            (b"RFC822", _) => {
                let data = c.nstring().map(|s| Bytes::copy_from_slice(&s));
                self.sections.push((String::new(), data));
            }
            _ => c.skip(),
        }
    }
}

/// The value `x`, whether it is written as `x` or as `(x)`.
fn in_list(c: &mut Cursor<'_>) -> Option<Vec<u8>> {
    match c.value()? {
        Value::Text(s) => Some(s.into_owned()),
        Value::Nil => None,
        Value::List => {
            let mut first = None;
            while c.more() {
                let value = c.nstring();
                first = first.or(value);
            }
            first.map(|s| s.into_owned())
        }
    }
}

fn id(s: Vec<u8>) -> Option<String> {
    String::from_utf8(s)
        .ok()
        .filter(|s| !s.is_empty() && s.len() <= MAX_ID)
}

/// Previews come with line ends and long runs of spaces on some servers.
fn preview(s: &[u8]) -> String {
    let s = String::from_utf8_lossy(s);
    let mut out = String::new();
    for word in s
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() >= MAX_PREVIEW {
            out.truncate(out.floor_char_boundary(MAX_PREVIEW));
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::Flags;

    fn read(s: &str) -> Fetch {
        Fetch::parse(7, Cursor::new(s.as_bytes()))
    }

    #[test]
    fn dovecot() {
        let f = read(
            "(UID 12 FLAGS (\\Seen work) INTERNALDATE \"17-Jul-1996 02:44:25 -0700\" RFC822.SIZE 4286 MODSEQ (65402) \
             PREVIEW \"Hello there\" BODY[HEADER.FIELDS (DATE FROM)] {16}\r\nFrom: a (b)\"\r\n\r\n BODYSTRUCTURE (\"text\" \
             \"plain\" (\"charset\" \"utf-8\") NIL NIL \"7bit\" 3028 92 NIL NIL NIL NIL))",
        );
        assert_eq!(
            (f.seq, f.uid, f.modseq, f.size),
            (7, Some(12), Some(65402), Some(4286))
        );
        assert_eq!(
            f.flags.map(|f| (f.flags, f.keywords)),
            Some((Flags::SEEN, vec!["work".to_owned()]))
        );
        assert_eq!(f.date, Some(837_596_665));
        assert_eq!(f.preview.as_deref(), Some("Hello there"));
        assert_eq!(f.header.as_deref(), Some(&b"From: a (b)\"\r\n\r\n"[..]));
        assert_eq!(f.structure.map(|s| s.size), Some(3028));
    }

    #[test]
    fn identifiers_of_every_server() {
        for s in [
            "(EMAILID (Mfe82) THREADID (T64))",
            "(OBJECTID (EMAILID Mfe82 THREADID T64) UID 3)",
            "(X-GM-MSGID Mfe82 X-GM-THRID T64)",
            "(EMAILID Mfe82 THREADID T64)",
        ] {
            let f = read(s);
            assert_eq!(
                (f.global_id.as_deref(), f.thread_id.as_deref()),
                (Some("Mfe82"), Some("T64")),
                "{s}"
            );
        }
        assert_eq!(read("(THREADID NIL UID 3)").uid, Some(3));
        assert_eq!(
            read(&format!("(EMAILID ({}))", "x".repeat(300))).global_id,
            None
        );
    }

    #[test]
    fn google() {
        let f = read(
            "(X-GM-THRID 1278455344230334865 X-GM-MSGID 1278455344230334866 X-GM-LABELS (\"\\\\Inbox\" \\Sent Important \
             \"Muy Importante\" {4}\r\na\"b) &ZeVnLIqe- NIL) UID 4 FLAGS ())",
        );
        assert_eq!(f.global_id.as_deref(), Some("1278455344230334866"));
        let labels: Vec<String> = f.labels.unwrap().iter().map(|l| lossy(l)).collect();
        assert_eq!(
            labels,
            [
                "\\Inbox",
                "\\Sent",
                "Important",
                "Muy Importante",
                "a\"b)",
                "&ZeVnLIqe-",
                "NIL"
            ]
        );
        assert_eq!(f.uid, Some(4));
    }

    #[test]
    fn sections() {
        let f = read(
            "(UID 3 BODY[1.2]<0> {3}\r\nabc BODY[] NIL BINARY[2.mime] ~{2}\r\n\0\0 BODY[TEXT] \"\")",
        );
        let got: Vec<(&str, Option<&[u8]>)> = f
            .sections
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("1.2", Some(&b"abc"[..])),
                ("", None),
                ("2.MIME", Some(b"\0\0")),
                ("TEXT", Some(b""))
            ]
        );
    }

    #[test]
    fn previews() {
        assert_eq!(
            read("(PREVIEW {9}\r\n a\r\n  b\t\0)").preview.as_deref(),
            Some("a b")
        );
        assert_eq!(
            read("(SNIPPET (FUZZY \"old style\"))").preview.as_deref(),
            Some("old style")
        );
        assert_eq!(read("(PREVIEW NIL)").preview, None);
        assert_eq!(read("(PREVIEW \"\")").preview, None);
        assert_eq!(
            read(&format!("(PREVIEW \"{}\")", "ä".repeat(3000)))
                .preview
                .map(|p| p.len()),
            Some(1024)
        );
    }

    #[test]
    fn one_bad_item_does_not_cost_the_others() {
        let f = read(
            "(UID x FLAGS NIL WHAT (is (this) \")\") INTERNALDATE \"soon\" RFC822.SIZE -5 BODYSTRUCTURE NIL MODSEQ () SIZE 1",
        );
        assert_eq!((f.uid, f.date, f.size, f.modseq), (None, None, None, None));
        assert!(f.flags.is_some() && f.structure.is_none());
        assert_eq!(read("(UID 0)").uid, None);
        assert_eq!(read("(UID 4294967296 RFC822.SIZE 5)").size, Some(5));
        assert_eq!(read("").uid, None);
        assert_eq!(read("UID 5)").uid, Some(5));
    }
}
