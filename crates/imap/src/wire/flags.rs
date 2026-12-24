//! Flags and keywords.

use super::cursor::{Cursor, lossy};
use pr_types::Flags;

/// More keywords than this on one message, or longer ones, are not somebody's labels.
const MAX_KEYWORDS: usize = 100;
const MAX_KEYWORD: usize = 200;

/// The flags of a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FlagSet {
    pub flags: Flags,
    /// Keywords without a meaning of their own, as the server writes them.
    pub keywords: Vec<String>,
}

impl FlagSet {
    /// Reads `(\Seen $Forwarded work)`.
    pub fn parse(c: &mut Cursor<'_>) -> Self {
        let mut out = Self::default();
        each_flag(c, |flag| match system_flag(flag) {
            Some(f) => out.flags |= f,
            None if flag.starts_with(b"\\") => {}
            None => {
                let word = lossy(flag);
                match Flags::from_keyword(&word) {
                    Some(f) => out.flags |= f,
                    None if out.keywords.len() < MAX_KEYWORDS && word.len() <= MAX_KEYWORD => {
                        out.keywords.push(word)
                    }
                    None => {}
                }
            }
        });
        out
    }

    pub fn is_deleted(&self) -> bool {
        self.flags.contains(Flags::DELETED)
    }
}

/// What `FLAGS` and `PERMANENTFLAGS` say about a mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FlagList {
    /// Those that have a meaning for us, in whatever spelling.
    pub flags: Flags,
    /// All keywords, as the server writes them.
    pub keywords: Vec<String>,
    /// `\*`: new keywords can be made.
    pub any: bool,
}

impl FlagList {
    pub fn parse(c: &mut Cursor<'_>) -> Self {
        let mut out = Self::default();
        each_flag(c, |flag| match system_flag(flag) {
            Some(f) => out.flags |= f,
            None if flag == b"\\*" => out.any = true,
            None if flag.starts_with(b"\\") => {}
            None => {
                let word = lossy(flag);
                out.flags |= Flags::from_keyword(&word).unwrap_or_default();
                // A folder can have more keywords than one message. This is only a limit to
                // what a hostile server can make us remember.
                if out.keywords.len() < MAX_KEYWORDS.saturating_mul(10) && word.len() <= MAX_KEYWORD
                {
                    out.keywords.push(word);
                }
            }
        });
        out
    }

    /// The server's spelling of a keyword.
    pub fn spelling(&self, keyword: &str) -> Option<&str> {
        self.keywords
            .iter()
            .find(|k| k.eq_ignore_ascii_case(keyword))
            .map(String::as_str)
    }
}

fn each_flag(c: &mut Cursor<'_>, mut f: impl FnMut(&[u8])) {
    if !c.eat(b'(') {
        // `NIL`, or a single flag without a list.
        if let Some(flag) = c.nstring() {
            f(&flag);
        }
        return;
    }
    while c.more() {
        if let Some(flag) = c.string() {
            f(&flag);
        }
    }
}

fn system_flag(flag: &[u8]) -> Option<Flags> {
    const NAMES: [(&[u8], Flags); 5] = [
        (b"\\Seen", Flags::SEEN),
        (b"\\Answered", Flags::ANSWERED),
        (b"\\Flagged", Flags::FLAGGED),
        (b"\\Draft", Flags::DRAFT),
        (b"\\Deleted", Flags::DELETED),
    ];
    NAMES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(flag))
        .map(|(_, f)| *f)
}

/// The system flags in `flags`, as a STORE command takes them.
pub(crate) fn system_flags(flags: Flags) -> impl Iterator<Item = &'static str> {
    const NAMES: [(&str, Flags); 5] = [
        ("\\Seen", Flags::SEEN),
        ("\\Answered", Flags::ANSWERED),
        ("\\Flagged", Flags::FLAGGED),
        ("\\Draft", Flags::DRAFT),
        ("\\Deleted", Flags::DELETED),
    ];
    NAMES
        .into_iter()
        .filter(move |(_, f)| flags.contains(*f))
        .map(|(n, _)| n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &str) -> FlagSet {
        FlagSet::parse(&mut Cursor::new(s.as_bytes()))
    }

    #[test]
    fn flags_of_a_message() {
        let f = read("(\\SEEN \\recent \\Flagged $forwarded NonJunk Work \\Unknown $label1)");
        assert_eq!(
            f.flags,
            Flags::SEEN | Flags::FLAGGED | Flags::FORWARDED | Flags::NOT_JUNK
        );
        assert_eq!(f.keywords, ["Work", "$label1"]);
        assert!(!f.is_deleted());
        assert!(read("( \\Deleted  )").is_deleted());
        assert_eq!(read("()"), FlagSet::default());
        assert_eq!(read("NIL"), FlagSet::default());
        assert_eq!(read("\\Seen").flags, Flags::SEEN);
        assert_eq!(read("(\"\\\\Seen\" (nested) a").keywords, ["a"]);
    }

    #[test]
    fn flags_of_a_mailbox() {
        let f = FlagList::parse(&mut Cursor::new(
            b"(\\Answered \\Seen Junk $MDNSent Work \\*)",
        ));
        assert!(f.any);
        assert_eq!(
            f.flags,
            Flags::ANSWERED | Flags::SEEN | Flags::JUNK | Flags::MDN_SENT
        );
        assert_eq!(f.spelling("work"), Some("Work"));
        assert_eq!(f.spelling("junk"), Some("Junk"));
        assert_eq!(f.spelling("$Junk"), None);
    }

    #[test]
    fn a_flood_of_keywords_is_not_kept() {
        let many: String = (0..5000).map(|n| format!("k{n} ")).collect();
        assert_eq!(read(&format!("({many})")).keywords.len(), MAX_KEYWORDS);
        assert_eq!(read(&format!("({})", "x".repeat(5000))).keywords.len(), 0);
    }
}
