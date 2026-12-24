//! Filters, in terms that a mail server can understand.
//!
//! This is what the search syntax becomes on its way to the server. Whoever translates it can say
//! everything that a filter can mean; what a server cannot do becomes a note for the user.

use serde::{Deserialize, Serialize};

/// What to do with some of the new messages. Rules are applied in their order, and all that match
/// count, up to one that says [`stop`](Self::stop).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// The same for ever and on every computer.
    pub id: String,
    /// For people who look at the script.
    pub name: String,
    /// Which messages.
    pub condition: Condition,
    /// What happens to them.
    pub actions: Vec<Action>,
    /// Do not look at later rules after this one matched.
    pub stop: bool,
    /// Whatever the caller wants to find again on another computer, such as the filter as the user
    /// wrote it. It is stored in the script.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

/// What has to be true of a message. Everything is compared without regard to case and accents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    /// Every one of them. Without any it is true for every message.
    All(Vec<Condition>),
    /// At least one of them.
    Any(Vec<Condition>),
    /// Not this.
    Not(Box<Condition>),
    /// One of these header fields, with everything in it: names as well as addresses.
    Header {
        /// Such as `Subject`.
        fields: Vec<String>,
        /// What to look for.
        text: Text,
    },
    /// The addresses in one of these header fields, without names.
    Address {
        /// Such as `From`.
        fields: Vec<String>,
        /// Which part of the address.
        part: AddressPart,
        /// What to look for.
        text: Text,
    },
    /// Part of the address that the message was delivered to.
    DeliveredTo(String),
    /// Part of the List-Id.
    List(String),
    /// The text of the message.
    Body(Text),
    /// It has attachments.
    HasAttachment,
    /// Part of the name of an attachment.
    Filename(String),
    /// More than so many bytes.
    Larger(u64),
    /// Less than so many bytes.
    Smaller(u64),
    /// Something that only this computer knows. The text goes on after "The server does not know",
    /// such as "which messages are important".
    OnlyHere(String),
}

/// A text, and how it is compared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Text {
    /// These words next to each other, in this order. `invoice` does not match `invoices`.
    Words(String),
    /// Part of the text, wherever it begins.
    Part(String),
    /// The whole text. For fields with people that is everything that stands there.
    Is(String),
}

/// A part of `local@domain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressPart {
    /// All of it.
    All,
    /// Before the `@`.
    Local,
    /// After the `@`.
    Domain,
}

/// What happens to a message. Folders are named by their `RemoteMailbox::remote_id` over IMAP.
///
/// Nothing here deletes a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Out of the inbox and into this folder, for example the archive. If several rules say where
    /// a message goes, the last one counts.
    File(String),
    /// The same with the trash. There is no automatic reply to such a message.
    Trash(String),
    /// It stays in the inbox, whatever the rules before have said.
    Keep,
    /// A copy goes into this folder.
    Copy(String),
    /// Add a flag or keyword: `\Seen`, `\Flagged`, a label.
    Flag(String),
    /// Send it on to this address. The message stays here.
    Redirect(String),
    /// Something that only this computer can do. The text goes on after "The server cannot", such
    /// as "choose a tab".
    OnlyHere(String),
}

impl Condition {
    /// `subject:`
    #[must_use]
    pub fn subject(words: &str) -> Self {
        Self::header(&["Subject"], Text::Words(words.into()))
    }

    /// `from:`, part of a name or address.
    #[must_use]
    pub fn from(part: &str) -> Self {
        Self::header(&["From"], Text::Part(part.into()))
    }

    /// `to:`, any recipient, part of a name or address.
    #[must_use]
    pub fn to(part: &str) -> Self {
        Self::header(&["To", "Cc", "Bcc"], Text::Part(part.into()))
    }

    /// `rfc822msgid:`
    #[must_use]
    pub fn message_id(id: &str) -> Self {
        let id = id.trim_matches(['<', '>', ' ']);
        Self::header(&["Message-ID"], Text::Is(format!("<{id}>")))
    }

    /// Words without an operator: subject, people, text or names of attachments.
    #[must_use]
    pub fn anywhere(words: &str) -> Self {
        let text = Text::Words(words.into());
        Self::Any(vec![
            Self::header(&["Subject", "From", "To", "Cc", "Bcc"], text.clone()),
            Self::Filename(words.into()),
            Self::Body(text),
        ])
    }

    /// Something in one of these header fields.
    #[must_use]
    pub fn header(fields: &[&str], text: Text) -> Self {
        let fields = fields.iter().map(|&f| f.into()).collect();
        Self::Header { fields, text }
    }
}

impl Action {
    /// Mark it as read.
    #[must_use]
    pub fn mark_read() -> Self {
        Self::Flag("\\Seen".into())
    }

    /// Give it a star.
    #[must_use]
    pub fn star() -> Self {
        Self::Flag("\\Flagged".into())
    }
}

/// What becomes of a rule on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The server applies it. Otherwise it is left to this computer.
    pub on_server: bool,
    /// In words for the user: why the server cannot apply it, or what is different there.
    pub note: Option<String>,
}
