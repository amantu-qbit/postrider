//! Tells the kinds of responses apart.

use super::{
    cursor::{Cursor, Value, lossy, parse_number, parse_u32},
    set::parse_set,
};
use pr_types::UidSet;

/// Every tag we send begins with this.
pub(crate) const TAG: char = 'p';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    No,
    Bad,
    Bye,
    PreAuth,
}

/// A status response: `OK [CODE …] text`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Answer<'a> {
    pub status: Status,
    pub code: Code<'a>,
    pub text: &'a [u8],
    /// Names we have sent. The server may repeat them in the text.
    pub sent: &'a [String],
}

/// A response code, empty if there is none.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Code<'a> {
    name: &'a [u8],
    pub args: &'a [u8],
}

impl Code<'_> {
    pub fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name.as_bytes())
    }
    pub fn name(&self) -> String {
        lossy(self.name).to_ascii_uppercase()
    }
    pub fn number(&self) -> Option<u64> {
        parse_number(self.args.trim_ascii())
    }
    pub fn u32(&self) -> Option<u32> {
        parse_u32(self.args.trim_ascii())
    }
}

/// One response. The contents of the larger ones are read by those who need them.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Response<'a> {
    /// `+`: the server waits for the rest of a command.
    Continue(&'a [u8]),
    /// The end of a command.
    Done(u32, Answer<'a>),
    Status(Answer<'a>),
    Capability(&'a [u8]),
    Exists(u32),
    Expunge,
    Fetch(u32, Cursor<'a>),
    /// `earlier`: from before the mailbox was selected.
    Vanished {
        earlier: bool,
        uids: &'a [u8],
    },
    Flags(Cursor<'a>),
    List(Cursor<'a>),
    Lsub(Cursor<'a>),
    /// `STATUS`
    Mailbox(Cursor<'a>),
    /// `SEARCH` and `SORT`
    Search(Cursor<'a>),
    ESearch(Cursor<'a>),
    Namespace(Cursor<'a>),
    Quota(Cursor<'a>),
    /// A mailbox and the names of the limits that apply to it.
    QuotaRoot(Cursor<'a>),
    /// Something we have no use for.
    Other,
}

impl<'a> Response<'a> {
    pub fn parse(line: &'a [u8]) -> Self {
        let mut c = Cursor::new(line);
        if c.eat(b'+') {
            return Self::Continue(c.rest().trim_ascii_start());
        }
        let first = c.word();
        if first != b"*" {
            let tag = first
                .strip_prefix(TAG.encode_utf8(&mut [0; 4]).as_bytes())
                .and_then(parse_u32);
            return match (tag, answer(&mut c)) {
                (Some(tag), Some(answer)) => Self::Done(tag, answer),
                _ => Self::Other,
            };
        }
        let mut word = c.word();
        // iCloud has been seen to number every message -1 in its answer to QRESYNC. The UID counts.
        let number =
            parse_u32(word).or_else(|| word.strip_prefix(b"-").and_then(parse_u32).map(|_| 0));
        if number.is_some() {
            word = c.word();
        }
        let is = |s: &str| word.eq_ignore_ascii_case(s.as_bytes());
        match number {
            Some(n) if is("EXISTS") => Self::Exists(n),
            Some(_) if is("EXPUNGE") => Self::Expunge,
            Some(n) if is("FETCH") => Self::Fetch(n, c),
            Some(_) => Self::Other,
            None if is("CAPABILITY") => Self::Capability(c.rest()),
            None if is("FLAGS") => Self::Flags(c),
            None if is("LIST") || is("XLIST") => Self::List(c),
            None if is("LSUB") => Self::Lsub(c),
            None if is("STATUS") => Self::Mailbox(c),
            None if is("SEARCH") || is("SORT") => Self::Search(c),
            None if is("ESEARCH") => Self::ESearch(c),
            None if is("NAMESPACE") => Self::Namespace(c),
            None if is("QUOTA") => Self::Quota(c),
            None if is("QUOTAROOT") => Self::QuotaRoot(c),
            None if is("VANISHED") => {
                let earlier = c.eat(b'(');
                if earlier {
                    c.skip_to_close();
                }
                Self::Vanished {
                    earlier,
                    uids: c.rest().trim_ascii(),
                }
            }
            None => {
                c = Cursor::new(line);
                c.word();
                answer(&mut c).map_or(Self::Other, Self::Status)
            }
        }
    }
}

/// Reads `OK [CODE] text`.
fn answer<'a>(c: &mut Cursor<'a>) -> Option<Answer<'a>> {
    let word = c.word();
    let is = |s: &str| word.eq_ignore_ascii_case(s.as_bytes());
    let status = match () {
        () if is("OK") => Status::Ok,
        () if is("NO") => Status::No,
        () if is("BAD") => Status::Bad,
        () if is("BYE") => Status::Bye,
        () if is("PREAUTH") => Status::PreAuth,
        () => return None,
    };
    c.skip_spaces();
    let (code, text) = code(c.rest()).unwrap_or((Code::default(), c.rest()));
    Some(Answer {
        status,
        code,
        text: text.trim_ascii(),
        sent: &[],
    })
}

fn code(s: &[u8]) -> Option<(Code<'_>, &[u8])> {
    let inner = s.strip_prefix(b"[")?;
    let mut depth = 0_u32;
    let mut quoted = false;
    let mut end = None;
    for (i, b) in inner.iter().enumerate() {
        match b {
            b'"' => quoted = !quoted,
            b'(' if !quoted => depth = depth.saturating_add(1),
            b')' if !quoted => depth = depth.saturating_sub(1),
            b']' if !quoted && depth == 0 => {
                end = Some(i);
                break;
            }
            _ => {}
        }
    }
    // Unbalanced: the first bracket has to do.
    let end = end.or_else(|| inner.iter().position(|b| *b == b']'))?;
    let (code, text) = inner.split_at_checked(end)?;
    let split = code.iter().position(|b| *b == b' ').unwrap_or(code.len());
    let (name, args) = code.split_at_checked(split)?;
    Some((
        Code {
            name,
            args: args.trim_ascii(),
        },
        text.get(1..)?,
    ))
}

/// A line of `LIST` or `LSUB`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListItem {
    /// Without the backslash, in lower case.
    pub attributes: Vec<String>,
    pub delimiter: Option<char>,
    /// As sent.
    pub name: Vec<u8>,
}

impl ListItem {
    pub fn parse(mut c: Cursor<'_>) -> Option<Self> {
        let mut attributes = Vec::new();
        if c.eat(b'(') {
            while c.more() {
                if let Some(a) = c.string()
                    && attributes.len() < 50
                {
                    attributes.push(lossy(&a).trim_start_matches('\\').to_ascii_lowercase());
                }
            }
        } else {
            c.skip();
        }
        let delimiter = c.nstring().and_then(|d| lossy(&d).chars().next());
        let name = c.string()?.into_owned();
        Some(Self {
            attributes,
            delimiter,
            name,
        })
    }

    pub fn has(&self, attribute: &str) -> bool {
        self.attributes.iter().any(|a| a == attribute)
    }
}

/// `STATUS`: what a mailbox contains.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MailboxStatus {
    /// As sent.
    pub name: Vec<u8>,
    pub messages: Option<u32>,
    pub unseen: Option<u32>,
    pub uidnext: Option<u32>,
    pub uidvalidity: Option<u32>,
    pub modseq: Option<u64>,
    pub mailbox_id: Option<String>,
}

impl MailboxStatus {
    pub fn parse(mut c: Cursor<'_>) -> Option<Self> {
        let mut out = Self {
            name: c.string()?.into_owned(),
            ..Self::default()
        };
        c.eat(b'(');
        while c.more() {
            let (name, _) = c.attribute();
            let number = |c: &mut Cursor<'_>| c.number().and_then(|n| u32::try_from(n).ok());
            match name.to_ascii_uppercase().as_slice() {
                b"MESSAGES" => out.messages = number(&mut c),
                b"UNSEEN" => out.unseen = number(&mut c),
                b"UIDNEXT" => out.uidnext = number(&mut c),
                b"UIDVALIDITY" => out.uidvalidity = number(&mut c),
                b"HIGHESTMODSEQ" => out.modseq = c.number(),
                // `(id)`, or from Stalwart `OBJECTID (ACCOUNTID a MAILBOXID b)`.
                b"MAILBOXID" | b"OBJECTID" => {
                    let mut ids = Vec::new();
                    match c.value() {
                        Some(Value::Text(s)) => ids.push(lossy(&s)),
                        Some(Value::List) => {
                            while c.more() {
                                ids.extend(c.nstring().map(|s| lossy(&s)));
                            }
                        }
                        _ => {}
                    }
                    let named = ids.iter().position(|i| i.eq_ignore_ascii_case("MAILBOXID"));
                    let at = named.map_or(0, |i| i.saturating_add(1));
                    out.mailbox_id = ids
                        .into_iter()
                        .nth(at)
                        .filter(|s| !s.is_empty() && s.len() <= 255);
                }
                _ => c.skip(),
            }
        }
        Some(out)
    }
}

impl MailboxStatus {
    /// Takes over what is new. Servers leave out what they were not asked for or what is as before,
    /// so that keeps its last value.
    pub fn update(&mut self, new: Self) {
        *self = Self {
            name: Vec::new(),
            messages: new.messages.or(self.messages),
            unseen: new.unseen.or(self.unseen),
            uidnext: new.uidnext.or(self.uidnext),
            uidvalidity: new.uidvalidity.or(self.uidvalidity),
            modseq: new.modseq.or(self.modseq),
            mailbox_id: new.mailbox_id.or(self.mailbox_id.take()),
        };
    }

    /// `new` says nothing that is not known.
    pub fn includes(&self, new: &Self) -> bool {
        let mut both = self.clone();
        both.update(new.clone());
        both.name.clone_from(&self.name);
        both == *self
    }
}

/// The numbers of a `SEARCH` or `SORT` response, in the order they came.
pub(crate) fn search_numbers(mut c: Cursor<'_>, out: &mut Vec<u32>) {
    while c.more() {
        match c.value() {
            Some(Value::Text(s)) => out.extend(parse_u32(&s).filter(|n| *n > 0)),
            // `(MODSEQ 5)`
            Some(Value::List) => c.skip_to_close(),
            _ => {}
        }
    }
}

/// `ESEARCH (TAG "p5") UID COUNT 3 ALL 2:10,15`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ESearch {
    pub tag: Option<u32>,
    pub all: Option<UidSet>,
}

impl ESearch {
    pub fn parse(mut c: Cursor<'_>) -> Self {
        let mut out = Self::default();
        if c.eat(b'(') {
            c.string();
            let tag = c.string();
            out.tag = tag
                .and_then(|t| parse_u32(t.strip_prefix(TAG.encode_utf8(&mut [0; 4]).as_bytes())?));
            c.skip_to_close();
        }
        while c.more() {
            let (name, _) = c.attribute();
            match name.to_ascii_uppercase().as_slice() {
                b"UID" => {}
                b"ALL" => {
                    if let Some(s) = c.nstring() {
                        out.all = Some(parse_set(&s));
                    }
                }
                _ => c.skip(),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(line: &str) -> (Status, String, String, String) {
        match Response::parse(line.as_bytes()) {
            Response::Status(a) | Response::Done(_, a) => {
                (a.status, a.code.name(), lossy(a.code.args), lossy(a.text))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn status_responses() {
        let s = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        for (line, kind, rest) in [
            ("* OK ready", Status::Ok, s("", "", "ready")),
            (
                "* ok [UIDVALIDITY 17] UIDs valid",
                Status::Ok,
                s("UIDVALIDITY", "17", "UIDs valid"),
            ),
            (
                "p3 NO [TRYCREATE] no such box",
                Status::No,
                s("TRYCREATE", "", "no such box"),
            ),
            ("p3 OK", Status::Ok, s("", "", "")),
            (
                "* OK [PERMANENTFLAGS (\\Seen a]b \\*)] Limited",
                Status::Ok,
                s("PERMANENTFLAGS", "(\\Seen a]b \\*)", "Limited"),
            ),
            ("* OK [broken (] text", Status::Ok, s("BROKEN", "(", "text")),
            ("* OK [never closed", Status::Ok, s("", "", "[never closed")),
            ("* BYE", Status::Bye, s("", "", "")),
            ("* PREAUTH hi", Status::PreAuth, s("", "", "hi")),
            (
                "* OK [HIGHESTMODSEQ 9223372036854775807]",
                Status::Ok,
                s("HIGHESTMODSEQ", "9223372036854775807", ""),
            ),
        ] {
            let got = status(line);
            assert_eq!(got.0, kind, "{line}");
            assert_eq!((got.1, got.2, got.3), rest, "{line}");
        }
    }

    #[test]
    fn kinds() {
        let kind = |s: &'static str| Response::parse(s.as_bytes());
        assert!(matches!(kind("+ idling"), Response::Continue(b"idling")));
        assert!(matches!(kind("+"), Response::Continue(b"")));
        assert!(matches!(kind("* 23 EXISTS"), Response::Exists(23)));
        assert!(matches!(kind("*  23   expunge "), Response::Expunge));
        assert!(matches!(
            kind("* 1 FETCH (FLAGS ())"),
            Response::Fetch(1, _)
        ));
        assert!(matches!(kind("* -1 FETCH (UID 5)"), Response::Fetch(0, _)));
        assert!(matches!(
            kind("* VANISHED (EARLIER) 1:5"),
            Response::Vanished {
                earlier: true,
                uids: b"1:5"
            }
        ));
        assert!(matches!(
            kind("* VANISHED 7"),
            Response::Vanished {
                earlier: false,
                uids: b"7"
            }
        ));
        assert!(matches!(kind("p12 OK done"), Response::Done(12, _)));
        // Not ours, not numbers, not anything.
        for s in [
            "a12 OK done",
            "p OK",
            "p1 MAYBE",
            "* 4294967296 EXISTS",
            "* 5 SOMETHING",
            "* WHAT",
            "*",
            "",
            " ",
            "\0\0",
        ] {
            assert!(matches!(kind(s), Response::Other), "{s}");
        }
    }

    #[test]
    fn lists() {
        let read = |s: &str| ListItem::parse(Cursor::new(s.as_bytes()));
        let i =
            read("(\\HasNoChildren \\Sent) \"/\" \"Sent Items\" (\"CHILDINFO\" (\"SUBSCRIBED\"))")
                .unwrap();
        assert!(i.has("sent") && !i.has("drafts"));
        assert_eq!(
            (i.delimiter, i.name.as_slice()),
            (Some('/'), &b"Sent Items"[..])
        );
        assert_eq!(read("() NIL INBOX").unwrap().delimiter, None);
        assert_eq!(
            read("() \"\\\\\" {5}\r\na\"b\\c").map(|i| (i.delimiter, i.name)),
            Some((Some('\\'), b"a\"b\\c".to_vec()))
        );
        assert_eq!(read("() \"/\" NIL").unwrap().name, b"NIL");
        assert_eq!(read("()"), None);
    }

    #[test]
    fn mailbox_status() {
        let read = |s: &str| MailboxStatus::parse(Cursor::new(s.as_bytes())).unwrap();
        let s = read(
            "\"a b\" (MESSAGES 231 UIDNEXT 44292 UNSEEN 0 UIDVALIDITY 5 HIGHESTMODSEQ 7011231777 MAILBOXID (F2) X (1 2))",
        );
        assert_eq!(s.name, b"a b");
        assert_eq!(
            (s.messages, s.uidnext, s.unseen, s.uidvalidity),
            (Some(231), Some(44292), Some(0), Some(5))
        );
        assert_eq!(
            (s.modseq, s.mailbox_id.as_deref()),
            (Some(7_011_231_777), Some("F2"))
        );
        assert_eq!(
            read("INBOX (OBJECTID (ACCOUNTID o MAILBOXID a) MESSAGES 1)")
                .mailbox_id
                .as_deref(),
            Some("a")
        );
        assert_eq!(read("INBOX (UIDNEXT 4294967296 MESSAGES 1)").uidnext, None);
        assert_eq!(
            read("INBOX ()"),
            MailboxStatus {
                name: b"INBOX".to_vec(),
                ..MailboxStatus::default()
            }
        );
    }

    #[test]
    fn search_results() {
        let numbers = |line: &str| {
            let Response::Search(c) = Response::parse(line.as_bytes()) else {
                panic!("{line}")
            };
            let mut out = Vec::new();
            search_numbers(c, &mut out);
            out
        };
        assert_eq!(numbers("* SEARCH 5 3 4 0 x (MODSEQ 9)"), [5, 3, 4]);
        assert_eq!(numbers("* SORT 5 3 4"), [5, 3, 4]);
        assert!(numbers("* SEARCH").is_empty());
        let sets = |line: &str| {
            let Response::ESearch(c) = Response::parse(line.as_bytes()) else {
                panic!("{line}")
            };
            let e = ESearch::parse(c);
            (e.tag, e.all.map(|a| a.to_imap().unwrap_or_default()))
        };
        let (tag, some) = (Some(282), |s: &str| Some(s.to_owned()));
        assert_eq!(
            sets("* ESEARCH (TAG \"p282\") UID MIN 2 COUNT 10 ALL 2:10,15 MODSEQ 12"),
            (tag, some("2:10,15"))
        );
        assert_eq!(sets("* ESEARCH (TAG \"p282\") UID"), (tag, None));
        assert_eq!(sets("* ESEARCH (TAG \"p282\") UID COUNT 5"), (tag, None));
        assert_eq!(sets("* ESEARCH UID ALL 7"), (None, some("7")));
    }
}
