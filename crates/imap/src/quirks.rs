//! What has to be done differently for certain servers.
//!
//! The rest of this crate does not ask which server it talks to. It uses what is announced, gives
//! up an extension that is answered with `BAD`, and expects every kind of odd response. That covers
//! most of what other clients need special code for: `ENABLE` without `ENABLED` and sequence
//! numbers of -1 (iCloud), sections in quotes and keywords that cannot be made (Yahoo), sections
//! sent whole although a piece was asked for (Tencent Exmail), body structures without envelopes,
//! `Server Unavailable.` in place of a response and `IMAP4rev2` without its commands (Exchange),
//! names with `INBOX.` in front (Courier), servers without `UIDNEXT`, `PERMANENTFLAGS`, `UIDPLUS`
//! or `MOVE` (hMailServer, Yandex, Mail.ru, Zoho and many hosts with old software), and folders
//! that repeat all mail (Proton Mail Bridge, which marks them `\All` and `\Flagged`).
//!
//! What is left is in the table below. Except for Dovecot none of it could be tried here: it comes
//! from the documentation and the source code of other clients, as noted.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Quirks {
    /// No mailbox can be opened before we have said who we are with `ID` (RFC 2971).
    pub introduce: bool,
    /// The capabilities that come along with the end of the login are not to be relied on.
    pub ask_again: bool,
    /// `IDLE` works, but tells about changes minutes later or not at all, so the inbox is polled,
    /// too.
    pub late_push: bool,
    /// Reads on after the last message of a SCRAM login, so that commands can be sent along with
    /// it.
    pub reads_ahead: bool,
    /// What is sent with SMTP appears in the mailbox for sent mail by itself.
    pub keeps_sent: bool,
    /// Mailboxes can only be made inside of this one, not at the top.
    pub own_folders: Option<&'static str>,
}

struct Known {
    /// The host is this one or below it.
    hosts: &'static [&'static str],
    /// The greeting contains one of these.
    greetings: &'static [&'static str],
    quirks: Quirks,
}

const NONE: Quirks = Quirks {
    introduce: false,
    ask_again: false,
    late_push: false,
    reads_ahead: false,
    keeps_sent: false,
    own_folders: None,
};

const KNOWN: [Known; 6] = [
    // NetEase, and companies that run its software. SELECT fails with "Unsafe Login. Please contact
    // kefu@188.com for help" otherwise. Mozilla bug 1112549, isync bug 73.
    Known {
        hosts: &[
            "163.com",
            "126.com",
            "yeah.net",
            "188.com",
            "vip.163.com",
            "netease.com",
        ],
        greetings: &["Coremail"],
        quirks: Quirks {
            introduce: true,
            ..NONE
        },
    },
    // iCloud: a proxy in front of the real server answers for it until it is asked after the login.
    // isync mailing list, June 2022.
    Known {
        hosts: &["mail.me.com", "mail.icloud.com"],
        greetings: &[],
        quirks: Quirks {
            ask_again: true,
            ..NONE
        },
    },
    // Yahoo and AOL: changes are reported after around two minutes, and expunged messages only when
    // the mailbox is opened again. Documentation of ImapFlow.
    Known {
        hosts: &["mail.yahoo.com", "aol.com"],
        greetings: &[],
        quirks: Quirks {
            late_push: true,
            ..NONE
        },
    },
    // Exchange Online and Outlook.com. Documentation of Set-Mailbox,
    // `MessageCopyForSMTPClientSubmissionEnabled`, which is on by default.
    Known {
        hosts: &["office365.com", "outlook.com", "hotmail.com"],
        greetings: &[],
        quirks: Quirks {
            keeps_sent: true,
            ..NONE
        },
    },
    // Proton Mail Bridge, at whichever port. Folders of the user are in "Folders" and labels in "Labels", and
    // everything else is refused with "operation not allowed". `internal/services/imapservice/connector.go` in
    // github.com/ProtonMail/proton-bridge, and `internal/session` in github.com/ProtonMail/gluon for the greeting.
    Known {
        hosts: &[],
        greetings: &["Proton Mail Bridge", "gluon session ID"],
        quirks: Quirks {
            keeps_sent: true,
            own_folders: Some("Folders"),
            ..NONE
        },
    },
    // Tried here with 2.3.21.
    Known {
        hosts: &[],
        greetings: &["Dovecot"],
        quirks: Quirks {
            reads_ahead: true,
            ..NONE
        },
    },
];

impl Quirks {
    pub fn of(host: &str, greeting: &[u8]) -> Self {
        let greeting = String::from_utf8_lossy(greeting).to_ascii_lowercase();
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let below = |domain: &&str| {
            host.strip_suffix(*domain)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        };
        let says = |words: &&str| greeting.contains(&words.to_ascii_lowercase());
        let mut out = NONE;
        for known in KNOWN
            .iter()
            .filter(|k| k.hosts.iter().any(below) || k.greetings.iter().any(says))
        {
            let q = known.quirks;
            out.introduce |= q.introduce;
            out.ask_again |= q.ask_again;
            out.late_push |= q.late_push;
            out.reads_ahead |= q.reads_ahead;
            out.keeps_sent |= q.keeps_sent;
            out.own_folders = out.own_folders.or(q.own_folders);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognised_by_name_or_greeting() {
        assert!(Quirks::of("imap.163.com", b"").introduce);
        assert!(Quirks::of("IMAP.126.COM.", b"").introduce);
        assert!(
            Quirks::of(
                "mail.example.cn",
                b"Coremail System IMap Server Ready(example[1a2b])"
            )
            .introduce
        );
        assert!(Quirks::of("p42-imap.mail.me.com", b"").ask_again);
        assert!(Quirks::of("imap.mail.yahoo.com", b"").late_push);
        assert!(
            Quirks::of(
                "mail.example.org",
                b"[CAPABILITY IMAP4rev1] Dovecot (Debian) ready."
            )
            .reads_ahead
        );
        assert!(Quirks::of("outlook.office365.com", b"").keeps_sent);
        let bridge = Quirks::of(
            "127.0.0.1",
            b"[CAPABILITY AUTH=PLAIN ID IDLE IMAP4rev1 MOVE STARTTLS UIDPLUS UNSELECT] Proton Mail Bridge 3.21.2 - gluon session ID 1",
        );
        assert!(bridge.keeps_sent && bridge.own_folders == Some("Folders"));
        // Similar names are other people's.
        assert_eq!(Quirks::of("imap.my163.com", b"ready"), NONE);
        assert_eq!(Quirks::of("163.com.example.org", b""), NONE);
    }
}
