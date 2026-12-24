//! What the server says about the mailbox that is open.

use crate::wire::{
    cursor::Cursor,
    flags::FlagList,
    response::{Answer, Response, Status},
    set::parse_set,
};
use pr_types::Flags;

#[derive(Debug, Clone, Default)]
pub(crate) struct Selected {
    /// `remote_id`
    pub id: String,
    pub read_only: bool,
    /// The command that opens it has succeeded.
    pub ready: bool,
    pub exists: u32,
    // The following describe the moment of opening and stay as they are.
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    /// `None` if this mailbox has no mod-sequences.
    pub modseq: Option<u64>,
    /// Flags in use.
    pub flags: FlagList,
    /// Flags that are kept. `None` if the server does not say.
    pub permanent: Option<FlagList>,
    /// How often messages have been reported as removed since it was opened.
    pub removals: u32,
}

impl Selected {
    pub fn new(id: String, read_only: bool) -> Self {
        Self {
            id,
            read_only,
            ..Self::default()
        }
    }

    pub fn note(&mut self, response: &Response<'_>) {
        match response {
            Response::Exists(n) => self.exists = *n,
            Response::Expunge => self.removed(1),
            Response::Vanished {
                earlier: false,
                uids,
            } => {
                self.removed(u32::try_from(parse_set(uids).len()).unwrap_or(u32::MAX));
            }
            Response::Flags(c) => self.flags = FlagList::parse(&mut c.clone()),
            Response::Status(a) if a.status == Status::Ok => self.code(a),
            _ => {}
        }
    }

    fn removed(&mut self, n: u32) {
        self.exists = self.exists.saturating_sub(n);
        self.removals = self.removals.saturating_add(1);
    }

    fn code(&mut self, a: &Answer<'_>) {
        if self.ready {
            return;
        }
        if a.code.is("CLOSED") {
            // What came before was about the mailbox that was open until now (RFC 7162, 3.2.11).
            *self = Self::new(std::mem::take(&mut self.id), self.read_only);
        } else if a.code.is("UIDVALIDITY") {
            self.uidvalidity = a.code.u32().filter(|n| *n > 0);
        } else if a.code.is("UIDNEXT") {
            self.uidnext = a.code.u32().filter(|n| *n > 0);
        } else if a.code.is("HIGHESTMODSEQ") {
            self.modseq = a.code.number().filter(|n| *n > 0);
        } else if a.code.is("PERMANENTFLAGS") {
            self.permanent = Some(FlagList::parse(&mut Cursor::new(a.code.args)));
        }
    }

    /// The flags for which the server's word counts.
    pub fn known(&self) -> Flags {
        const SYSTEM: Flags = Flags::SEEN
            .union(Flags::ANSWERED)
            .union(Flags::FLAGGED)
            .union(Flags::DRAFT);
        const KEYWORDS: Flags = Flags::FORWARDED
            .union(Flags::MDN_SENT)
            .union(Flags::JUNK)
            .union(Flags::NOT_JUNK)
            .union(Flags::PHISHING)
            .union(Flags::IMPORTANT);
        let known = match &self.permanent {
            Some(p) if p.any => p.flags | KEYWORDS,
            // Opened for reading only, a mailbox keeps nothing new. Most servers say that then, and
            // it is no statement about the flags that are there.
            Some(p) if !(self.read_only && p.flags.is_empty()) => p.flags,
            // All of them are kept then (RFC 3501, 7.1), which says nothing about new ones.
            _ => self.flags.flags | SYSTEM,
        };
        known.difference(Flags::DELETED)
    }

    /// Whether a keyword that is not in use yet can be stored.
    pub fn new_keywords(&self) -> bool {
        self.permanent.as_ref().is_some_and(|p| p.any)
    }

    /// Whether this keyword can be stored.
    pub fn takes(&self, keyword: &str) -> bool {
        match &self.permanent {
            Some(p) => p.any || p.spelling(keyword).is_some(),
            None => self.flags.spelling(keyword).is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selected(lines: &[&str]) -> Selected {
        let mut s = Selected::new("INBOX".into(), false);
        for l in lines {
            s.note(&Response::parse(l.as_bytes()));
        }
        s
    }

    #[test]
    fn a_mailbox_is_described() {
        let s = selected(&[
            "* 7 EXISTS",
            "* OK [CLOSED] Previous mailbox closed.",
            "* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft $Forwarded work)",
            "* OK [PERMANENTFLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft $Forwarded \\*)] Flags permitted.",
            "* 3 EXISTS",
            "* OK [UIDVALIDITY 1700000000] UIDs valid",
            "* OK [UIDNEXT 44292] Predicted next UID",
            "* OK [HIGHESTMODSEQ 90060115205545359] Highest",
        ]);
        assert_eq!(
            (s.exists, s.uidvalidity, s.uidnext),
            (3, Some(1_700_000_000), Some(44292))
        );
        assert_eq!(s.modseq, Some(90_060_115_205_545_359));
        assert!(s.new_keywords() && s.takes("anything"));
        assert!(
            s.known().contains(Flags::SEEN | Flags::JUNK) && !s.known().contains(Flags::DELETED)
        );
    }

    #[test]
    fn what_is_not_permanent_is_not_known() {
        let s = selected(&[
            "* FLAGS (\\Seen \\Flagged $Junk)",
            "* OK [PERMANENTFLAGS (\\Seen)] Limited",
        ]);
        assert_eq!(s.known(), Flags::SEEN);
        assert!(!s.takes("$Junk"));
        let s = selected(&["* FLAGS (\\Seen \\Flagged $Junk)"]);
        assert_eq!(
            s.known(),
            Flags::SEEN | Flags::ANSWERED | Flags::FLAGGED | Flags::DRAFT | Flags::JUNK
        );
        assert!(s.takes("$junk") && !s.takes("new"));
        let nothing = ["* FLAGS (\\Seen $Junk)", "* OK [PERMANENTFLAGS ()] None"];
        let mut s = selected(&nothing);
        assert_eq!(s.known(), Flags::empty());
        // With `EXAMINE` that is only natural.
        s.read_only = true;
        assert!(
            s.known()
                .contains(Flags::SEEN | Flags::FLAGGED | Flags::JUNK)
        );
        assert!(!s.known().contains(Flags::NOT_JUNK));
    }

    #[test]
    fn what_happens_later_changes_counts_only() {
        let mut s = selected(&[
            "* 10 EXISTS",
            "* OK [UIDNEXT 11] next",
            "* OK [HIGHESTMODSEQ 5] h",
            "* OK [NOMODSEQ] none",
        ]);
        s.ready = true;
        for l in [
            "* OK [HIGHESTMODSEQ 9] h",
            "* 4 EXPUNGE",
            "* VANISHED 1:3",
            "* 8 EXISTS",
            "* OK [UIDNEXT 15] x",
        ] {
            s.note(&Response::parse(l.as_bytes()));
        }
        assert_eq!(
            (s.exists, s.removals, s.uidnext, s.modseq),
            (8, 2, Some(11), Some(5))
        );
        s.note(&Response::parse(b"* VANISHED 1:4294967295"));
        assert_eq!(s.exists, 0);
    }
}
