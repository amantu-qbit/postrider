//! The search syntax, for the search box, filters and searching on servers.
//!
//! Text becomes an [`Expr`]. The store evaluates it, for all messages or for those that somebody has
//! picked, and servers do, as far as they can: see [`Query::remote`].
//!
//! The syntax is Google's. Words are combined with AND. `OR` in capitals or `|` binds more tightly
//! than that, so `a b OR c` is `a (b OR c)`. A `-` directly in front negates a word, an operator or a
//! group. `( )` groups, `{ }` groups with OR, and a group after an operator belongs to it, as in
//! `from:(anna OR ben)`. Names of operators and of what they know can be written in any case.
//!
//! What means something else than one might think:
//!
//! * Words are whole words: `post` does not find "postrider". Only the last word of a search may go
//!   on while the user is typing it, if it has three letters. A word with punctuation inside, such as
//!   `foo-bar`, is a phrase. Only letters and digits count.
//! * Dates and times are those of this computer's time zone, and are worked out when the text is
//!   parsed. A filter with `older_than:` has to be parsed again each time it is used.
//! * A colon only makes an operator where one of the known names is in front of it. Another name with
//!   something directly behind the colon is reported, unless it looks like an ordinary text:
//!   `Re: hello`, `12:30`, `https://…`.
//! * `in:"Sent"` and `label:"Sent"` with quotation marks are the mailbox with this name, without them
//!   everything that was sent.

mod lex;
mod parse;
mod remote;
#[cfg(test)]
mod tests;
mod value;

pub(crate) use lex::is_quote;
pub(crate) use remote::is_me;

use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use pr_types::{Category, MailboxRole, Timestamp};

/// A parsed query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    text: String,
    root: Expr,
    /// The last word may go on. [`Phrase::prefix`] says so where there is one; this is for names of
    /// people, files and mailboxes as well.
    open: bool,
}

/// What could not be understood, for the user. The rest of the query still counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryError {
    /// In plain words, such as `Unknown date in after:`.
    pub message: String,
    /// Where, in bytes from the start.
    pub at: usize,
}

/// Terms and how they are combined.
///
/// The lists that [`Query::parse`] makes have at least two members and contain none of their own
/// kind, except that a query without any condition is `All` of nothing. How deep they go is limited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    /// Every one of them. Without any it is true for every message.
    All(Vec<Expr>),
    /// At least one of them.
    Any(Vec<Expr>),
    /// Not this.
    Not(Box<Expr>),
    /// A single condition.
    Is(Term),
}

/// Words next to each other in this order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phrase {
    /// As typed, without quotes and without punctuation at both ends. Contains a letter or digit.
    /// There is only one space at a time in it, and no control character.
    pub text: String,
    /// The last word may go on, because the user is still typing. Never in filters.
    pub prefix: bool,
}

/// One condition. Texts are compared without regard to case and accents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    /// Subject, people, text or names of attachments.
    Anywhere(Phrase),
    /// `subject:`
    Subject(Phrase),
    /// `from:`, words of a name or address. `me` stands for the user's own addresses.
    From(String),
    /// `to:`, which is To, Cc or Bcc.
    To(String),
    /// `cc:`
    Cc(String),
    /// `bcc:`
    Bcc(String),
    /// `deliveredto:`
    DeliveredTo(String),
    /// `list:`, words of the List-Id.
    List(String),
    /// `rfc822msgid:`, without angle brackets.
    MessageId(String),
    /// `label:` and `in:` with a name. Dashes stand for spaces, slashes for nesting.
    Mailbox(String),
    /// `in:inbox` and other mailboxes with a role.
    Role(MailboxRole),
    /// `in:anywhere`: trash and junk as well.
    Everywhere,
    /// `is:unread`, `is:read`
    Unread(bool),
    /// `is:starred`, `has:star`
    Starred,
    /// `is:important`
    Important,
    /// `is:snoozed`, `in:snoozed`
    Snoozed,
    /// `is:muted`
    Muted,
    /// `has:attachment`
    HasAttachment,
    /// `filename:`, words of the name or the extension.
    Filename(String),
    /// `larger:`, in bytes: this size or more.
    Larger(u64),
    /// `smaller:`, in bytes: less than that.
    Smaller(u64),
    /// `after:`, `newer:`, `newer_than:`: received at this moment or later.
    Since(Timestamp),
    /// `before:`, `older:`, `older_than:`: received earlier.
    Before(Timestamp),
    /// `category:`
    Category(Category),
}

impl Query {
    /// Never fails: what cannot be understood is taken as words, and reported. Dates are read in the
    /// time zone of this computer.
    ///
    /// `typing`: the text comes from the search box and its last word may not be finished. Then an
    /// operator without a value at the end, an open bracket or an open quotation mark say nothing yet
    /// and are no error.
    pub fn parse(text: &str, typing: bool) -> (Self, Option<QueryError>) {
        Self::parse_in(text, typing, &ZonedDateTime::now())
    }

    /// [`parse`](Self::parse) at another time, for `newer_than:` and `older_than:`.
    pub fn parse_at(text: &str, typing: bool, now: Timestamp) -> (Self, Option<QueryError>) {
        let now = jiff::Timestamp::from_second(now).unwrap_or_default();
        Self::parse_in(text, typing, &now.to_zoned_datetime(TimeZone::system()))
    }

    fn parse_in(text: &str, typing: bool, now: &ZonedDateTime) -> (Self, Option<QueryError>) {
        let parse::Parsed { root, open, error } = parse::parse(text, typing, now);
        (
            Self {
                text: text.to_owned(),
                root,
                open,
            },
            error,
        )
    }

    /// As it was typed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// For translating it into another language, such as Sieve.
    pub fn expr(&self) -> &Expr {
        &self.root
    }

    /// Conditions that nobody has typed.
    pub(crate) fn of(root: Expr, open: bool) -> Self {
        Self {
            text: String::new(),
            root,
            open,
        }
    }

    /// Where everything is that this finds, if it says so.
    pub(crate) fn role(&self) -> Option<MailboxRole> {
        let role = |e: &Expr| match e {
            Expr::Is(Term::Role(r)) => Some(*r),
            _ => None,
        };
        match &self.root {
            Expr::All(list) => list.iter().find_map(role),
            one => role(one),
        }
    }

    /// Whether the last word may go on, which can be a part of any kind of name.
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Whether it has no condition.
    pub fn is_empty(&self) -> bool {
        self.root == Expr::All(Vec::new())
    }
}
