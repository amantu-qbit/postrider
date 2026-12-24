//! Vocabulary shared by providers, the store, the engine and the UI.

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

/// Local row ids. They are never sent to a server and never reused.
macro_rules! ids {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => { $(
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
        #[cfg_attr(feature = "ts", derive(ts_rs::TS))]
        #[serde(transparent)]
        pub struct $name(#[cfg_attr(feature = "ts", ts(type = "number"))] pub i64);
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.0.fmt(f) }
        }
        impl From<i64> for $name { fn from(v: i64) -> Self { Self(v) } }
    )* };
}
ids! {
    AccountId, IdentityId, MailboxId, ThreadId, MessageId, DraftId, OutboxId, RuleId, TemplateId,
    ContactId,
    /// Where calendars come from: a mail account, or a server that has only those.
    CalendarSourceId, CalendarId,
    /// An event with all its repetitions.
    EventId,
    /// A user action that can be undone.
    ActionId,
}

/// Seconds since the Unix epoch, UTC. Used everywhere; there are no naive local times.
pub type Timestamp = i64;

bitflags! {
    /// Message flags with the same meaning on every protocol.
    /// Anything else a server knows about travels as a keyword string.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct Flags: u32 {
        const SEEN      = 1;
        const ANSWERED  = 1 << 1;
        const FLAGGED   = 1 << 2;
        const DRAFT     = 1 << 3;
        const DELETED   = 1 << 4;
        const FORWARDED = 1 << 5;
        const MDN_SENT  = 1 << 6;
        const JUNK      = 1 << 7;
        const NOT_JUNK  = 1 << 8;
        const PHISHING  = 1 << 9;
        const IMPORTANT = 1 << 10;
    }
}

impl Flags {
    /// The standard keyword for a flag that IMAP and JMAP represent as `$Keyword`.
    /// Matching is case-insensitive (RFC 5788).
    pub fn from_keyword(k: &str) -> Option<Self> {
        Some(match k.to_ascii_lowercase().as_str() {
            "$forwarded" | "forwarded" => Self::FORWARDED,
            "$mdnsent" => Self::MDN_SENT,
            "$junk" | "junk" => Self::JUNK,
            "$notjunk" | "nonjunk" | "notjunk" => Self::NOT_JUNK,
            "$phishing" => Self::PHISHING,
            "$important" => Self::IMPORTANT,
            _ => return None,
        })
    }
    /// Every spelling [`Flags::from_keyword`] accepts, the one to set first. Clearing a flag has to
    /// remove all of them, or Thunderbird's `Junk` brings it back.
    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::FORWARDED => &["$Forwarded", "Forwarded"],
            Self::MDN_SENT => &["$MDNSent"],
            Self::JUNK => &["$Junk", "Junk"],
            Self::NOT_JUNK => &["$NotJunk", "NonJunk", "NotJunk"],
            Self::PHISHING => &["$Phishing"],
            Self::IMPORTANT => &["$Important"],
            _ => &[],
        }
    }
    /// Inverse of [`Flags::from_keyword`] for single flags; `None` for IMAP system flags.
    pub fn keyword(self) -> Option<&'static str> {
        Some(match self {
            Self::FORWARDED => "$Forwarded",
            Self::MDN_SENT => "$MDNSent",
            Self::JUNK => "$Junk",
            Self::NOT_JUNK => "$NotJunk",
            Self::PHISHING => "$Phishing",
            Self::IMPORTANT => "$Important",
            _ => return None,
        })
    }
}

/// What a mailbox is for (RFC 6154 special use, extended).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MailboxRole {
    Inbox,
    Archive,
    Drafts,
    Sent,
    Trash,
    Junk,
    /// Google's "All Mail": holds every message except trash and spam.
    All,
    Flagged,
    Important,
}

impl MailboxRole {
    pub const ALL: [Self; 9] = [
        Self::Inbox,
        Self::Archive,
        Self::Drafts,
        Self::Sent,
        Self::Trash,
        Self::Junk,
        Self::All,
        Self::Flagged,
        Self::Important,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Archive => "archive",
            Self::Drafts => "drafts",
            Self::Sent => "sent",
            Self::Trash => "trash",
            Self::Junk => "junk",
            Self::All => "all",
            Self::Flagged => "flagged",
            Self::Important => "important",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MailboxKind {
    /// A message lives in exactly one folder. Filing it means moving it.
    Folder,
    /// A message can carry any number of labels. Google labels, JMAP mailboxes, Outlook categories
    /// and IMAP keywords all end up here, which is what makes labels work on any account.
    Label,
}

/// Inbox tabs. Assigned on this device by local rules; nothing leaves the machine to compute them.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Category {
    #[default]
    Primary,
    Social,
    Promotions,
    Updates,
    Forums,
}

impl Category {
    pub const ALL: [Self; 5] = [
        Self::Primary,
        Self::Social,
        Self::Promotions,
        Self::Updates,
        Self::Forums,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Address {
    pub name: Option<String>,
    /// Domain part lower-cased, local part as written. Unicode, not punycode.
    pub email: String,
}

impl Address {
    pub fn new(name: Option<&str>, email: &str) -> Self {
        let email = email.trim();
        let email = match email.rsplit_once('@') {
            Some((l, d)) => format!("{l}@{}", d.to_lowercase()),
            None => email.to_owned(),
        };
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty() && *n != email)
            .map(str::to_owned);
        Self { name, email }
    }
    pub fn domain(&self) -> Option<&str> {
        self.email.rsplit_once('@').map(|(_, d)| d)
    }
}

/// Everything we keep from a message header, decoded and normalised.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageHeaders {
    /// Without angle brackets.
    pub message_id: Option<String>,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub subject: String,
    pub from: Vec<Address>,
    pub sender: Option<Address>,
    pub reply_to: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    /// From the `Date` header, if it parses. Untrusted.
    pub date: Option<Timestamp>,
    /// Only what is between the angle brackets.
    pub list_id: Option<String>,
    pub list_post: bool,
    /// `mailto:` and `https:` targets in order of appearance. Others are left out.
    pub list_unsubscribe: Vec<String>,
    /// `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058).
    pub list_unsubscribe_one_click: bool,
    /// Raw `Authentication-Results` values, topmost first. Anyone can write such a line; see
    /// "Who wrote it" in the architecture document for the ones that count.
    pub authentication_results: Vec<String>,
    pub return_path: Option<String>,
    pub delivered_to: Vec<String>,
    /// Raw `Autocrypt` header value.
    pub autocrypt: Option<String>,
    /// `Auto-Submitted` present with any value but `no`.
    pub auto_submitted: bool,
    /// `Precedence: bulk | list | junk`.
    pub bulk: bool,
    pub high_priority: bool,
    /// Lower-case `type/subtype` of the outermost part.
    pub content_type: Option<String>,
    /// The `protocol` parameter of multipart/signed and multipart/encrypted.
    pub content_protocol: Option<String>,
    /// Who wants a read receipt. More than one is a reason to ask first (RFC 8098, 2.1).
    pub disposition_notification_to: Vec<Address>,
}
