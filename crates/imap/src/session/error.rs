//! What a refusal means.
//!
//! The engine decides from the kind of an error whether to try again, to ask the user or to give
//! up, so this has to be exact. Response codes (RFC 5530 and others) say it best. Many servers do
//! not send any, so their usual texts are recognised, too. The text itself goes into
//! `Error::detail` and nowhere else.

use crate::wire::{
    names::display,
    response::{Answer, Status},
};
use pr_types::{Error, ErrorKind};
use std::time::Duration;

/// A command that did not work.
#[derive(Debug, Clone)]
pub(crate) struct Refused {
    /// `BAD`: the server did not understand the command, or says so.
    pub bad: bool,
    /// The response code in upper case.
    pub code: String,
    pub error: Error,
}

impl From<Refused> for Error {
    fn from(r: Refused) -> Self {
        r.error
    }
}

impl From<Error> for Refused {
    fn from(error: Error) -> Self {
        Self {
            bad: false,
            code: String::new(),
            error,
        }
    }
}

impl Refused {
    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }

    /// A login was refused, and the server did not say more than that.
    pub fn is_plain_no(&self) -> bool {
        self.error.message == WRONG.1
    }
}

/// Where in the conversation something was refused. The same words mean different things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum During {
    /// Up to the end of signing in.
    Login,
    Command,
}

/// The server, or somebody on the way, limits the number of connections.
pub(crate) fn is_connection_limit(e: &Error) -> bool {
    e.kind == TOO_MANY.0 && e.message == TOO_MANY.1
}

/// The server has not told us yet that a message is gone.
pub(crate) fn is_outdated(e: &Error) -> bool {
    e.kind == DELETED.0 && e.message == DELETED.1
}

/// Characters of a text that are looked at.
const MOST_TEXT: usize = 2000;

/// How long to wait when a server has had enough and does not say for how long.
const PAUSE: Duration = Duration::from_secs(60);
/// The same when it counts what we do over a day.
const LONG_PAUSE: Duration = Duration::from_secs(15 * 60);

pub(crate) fn refused(answer: &Answer<'_>, during: During) -> Refused {
    let text = String::from_utf8_lossy(answer.text);
    let words = own_words(&text, answer.sent);
    let code = answer.code.name();
    let bad = answer.status == Status::Bad;
    // Who hangs up in the middle of work does not answer a question. "Selected mailbox does not
    // exist" must not lead to a mailbox being forgotten.
    let is_reason = |m: &Meaning| {
        answer.status != Status::Bye
            || during == During::Login
            || matches!(m.0, ErrorKind::RateLimited | ErrorKind::Auth)
    };
    let (kind, message) = by_code(&code, &words, during)
        .or_else(|| by_words(&words, during))
        .filter(is_reason)
        .unwrap_or_else(|| by_status(answer.status, during));
    let mut error = Error::new(kind, message).with_detail(&text);
    if kind == ErrorKind::RateLimited {
        error = error.with_retry_after(if (kind, message) == SPENT {
            LONG_PAUSE
        } else {
            PAUSE
        });
    }
    Refused { bad, code, error }
}

/// The words of the server in lower case, without what is not its own: it repeats names we have
/// sent, and a folder called "Unavailable" or the user `backend@example.org` say nothing about the
/// server. An empty word stands for what was left out.
fn own_words(text: &str, sent: &[String]) -> Vec<String> {
    let text: String = text.chars().take(MOST_TEXT).collect();
    let mut own = words_of(&unquoted(&text));
    if own.iter().all(String::is_empty) {
        // Some put everything in quotes.
        own = words_of(&text);
    }
    let mut names: Vec<Vec<String>> = Vec::new();
    for name in sent.iter().flat_map(|n| [n.clone(), display(n)]) {
        for part in name.split(['/', '\\']) {
            match part.split_once('@') {
                // Not the parts of the domain: "Too many connections" means what it says, also for
                // somebody at connections.example.org.
                Some((user, _)) => names.push(split(user)),
                None => names.extend(part.split('.').map(split)),
            }
        }
        names.push(split(&name));
    }
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    names.dedup();
    for name in names.iter().filter(|n| !n.is_empty()) {
        let mut rest = own.as_mut_slice();
        while let Some(at) = rest.windows(name.len()).position(|w| w == name) {
            let (_, found) = rest.split_at_mut(at);
            let (found, after) = found.split_at_mut(name.len());
            found.iter_mut().for_each(String::clear);
            rest = after;
        }
    }
    own
}

/// Without what is between quotation marks or angle brackets.
fn unquoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, open)) = rest.char_indices().find(|(at, c)| {
        // Not the apostrophe in "doesn't".
        let in_word = || {
            rest.get(..*at)
                .is_some_and(|b| b.ends_with(char::is_alphanumeric))
        };
        matches!(c, '"' | '<' | '“' | '`') || *c == '\'' && !in_word()
    }) {
        let (before, quoted) = rest.split_at_checked(at).unwrap_or((rest, ""));
        let mut inner = quoted.chars();
        inner.next();
        let is_end = |c: char| match open {
            '<' => c == '>',
            '“' => c == '”',
            '`' => matches!(c, '`' | '\''),
            _ => c == open,
        };
        out.push_str(before);
        out.push(' ');
        match inner.as_str().split_once(is_end) {
            Some((_, after)) => {
                out.push_str("* ");
                rest = after;
            }
            None => rest = inner.as_str(),
        }
    }
    out.push_str(rest);
    out
}

/// Without addresses of any kind.
fn words_of(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for word in text.split_whitespace() {
        let core = word.trim_matches(|c: char| !c.is_alphanumeric());
        // The end of a sentence is followed by a space or a capital letter.
        let is_host = core
            .split('.')
            .skip(1)
            .any(|part| part.starts_with(|c: char| c.is_lowercase() || c.is_numeric()));
        if is_host || word == "*" || word.contains('@') || word.contains("://") {
            out.push(String::new());
        } else {
            out.extend(split(word));
        }
    }
    out
}

fn split(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether one of these phrases is among the words. The last word of it may be in the plural.
fn says(words: &[String], phrases: &[&str]) -> bool {
    let is_there = |phrase: &&str| {
        let wanted: Vec<&str> = phrase.split(' ').collect();
        let Some((last, first)) = wanted.split_last() else {
            return false;
        };
        words.windows(wanted.len()).any(|found| {
            found.split_last().is_some_and(|(l, f)| {
                (l == last || l.strip_suffix('s') == Some(*last))
                    && f.iter().zip(first).all(|(a, b)| a == b)
            })
        })
    };
    phrases.iter().any(is_there)
}

type Meaning = (ErrorKind, &'static str);

const TOO_MANY: Meaning = (
    ErrorKind::RateLimited,
    "The server allows no more connections at the moment",
);
const BUSY: Meaning = (
    ErrorKind::RateLimited,
    "The server is busy and asks to try again later",
);
const SPENT: Meaning = (
    ErrorKind::RateLimited,
    "The provider limits how much may be transferred in a day, and refuses to go on for a while",
);
const FULL: Meaning = (ErrorKind::Quota, "The mailbox is full");
const TOO_BIG: Meaning = (
    ErrorKind::Quota,
    "The server does not take messages of this size",
);
const GONE: Meaning = (
    ErrorKind::NotFound,
    "This mailbox does not exist on the server",
);
const DELETED: Meaning = (
    ErrorKind::NotFound,
    "The message was deleted in the meantime",
);
const DENIED: Meaning = (ErrorKind::Permission, "The server does not allow this");
const EXISTS: Meaning = (
    ErrorKind::Invalid,
    "A mailbox with this name exists already",
);
const NEEDS_TLS: Meaning = (
    ErrorKind::TlsRequired,
    "The server wants an encrypted connection",
);
const WRONG: Meaning = (
    ErrorKind::Auth,
    "The server did not accept the user name or password",
);
const APP_PASSWORD: Meaning = (
    ErrorKind::Auth,
    "The provider does not accept the normal password here, but an app password made for this purpose",
);
const SWITCHED_OFF: Meaning = (
    ErrorKind::Auth,
    "Access with IMAP is switched off for this account. It can be switched on in the settings of the provider",
);

fn by_code(code: &str, words: &[String], during: During) -> Option<Meaning> {
    Some(match code {
        // The code is right, but the text can say more.
        "AUTHENTICATIONFAILED" | "AUTHORIZATIONFAILED" => by_words(words, during)
            .filter(|m| *m != DENIED)
            .unwrap_or(WRONG),
        "EXPIRED" => (
            ErrorKind::Auth,
            "The password or the access of this account has expired",
        ),
        "PRIVACYREQUIRED" => NEEDS_TLS,
        "CONTACTADMIN" => (
            ErrorKind::Permission,
            "The server asks you to contact its administrator",
        ),
        // Dovecot 2.3 says it like this when there are too many connections.
        "UNAVAILABLE" | "INUSE" | "THROTTLED" => by_words(words, during)
            .filter(|m| *m == TOO_MANY)
            .unwrap_or(BUSY),
        "LIMIT" if during == During::Login => TOO_MANY,
        "LIMIT" => match by_words(words, during) {
            Some(m) if m.0 == ErrorKind::RateLimited => m,
            _ => (ErrorKind::Quota, "This exceeds a limit of the server"),
        },
        // Google: "Account exceeded command or bandwidth limits".
        "OVERQUOTA" if says(words, &["bandwidth"]) => SPENT,
        "OVERQUOTA" => FULL,
        "TOOBIG" => TOO_BIG,
        "NONEXISTENT" | "TRYCREATE" => GONE,
        "ALREADYEXISTS" => EXISTS,
        "NOPERM" | "READ-ONLY" => DENIED,
        "HASCHILDREN" => (
            ErrorKind::Invalid,
            "There are other mailboxes inside this one",
        ),
        "CANNOT" | "USEATTR" => (ErrorKind::Invalid, "The server cannot do this"),
        "BADCHARSET" => (
            ErrorKind::Unsupported,
            "The server cannot search for these characters",
        ),
        "CORRUPTION" | "SERVERBUG" => (
            ErrorKind::Protocol,
            "The server reports a problem of its own",
        ),
        "EXPUNGEISSUED" => DELETED,
        // Dovecot, before a user may sign in at all, and others in passing.
        _ => return None,
    })
}

/// Usual texts of servers that send no code, or `ALERT`, which means nothing.
fn by_words(words: &[String], during: During) -> Option<Meaning> {
    let has = |phrases: &[&str]| says(words, phrases);
    let login = during == During::Login;
    Some(
        if has(&[
            "too many",
            "maximum number of",
            "connection limit",
            "exceeded the limit",
            "connections exceeded",
        ]) && has(&[
            "connection",
            "session",
            "login",
            "log in",
            "simultaneous",
            "command",
        ]) {
            TOO_MANY
        } else if login
            && has(&[
                "application specific password",
                "app specific password",
                "app password",
                "application password",
                "authorized code",
                "authorization code",
                "authorisation code",
                "web login required",
                "via your web browser",
                "external password",
            ])
        {
            APP_PASSWORD
        } else if login
            && has(&["imap"])
            && has(&[
                "not enabled",
                "disabled",
                "not allowed",
                "service is not open",
            ])
        {
            SWITCHED_OFF
        } else if has(&[
            // Exchange Online, for a while after its backend has moved.
            "authenticated but not connected",
            "try again later",
            "try later",
            "temporary",
            "temporarily",
            "unavailable",
            "throttle",
            "throttled",
            "throttling",
            "rate limit",
            "server busy",
            "server is busy",
            "too busy",
            "timed out",
            "backend",
        ]) {
            BUSY
        } else if has(&[
            "overquota",
            "over quota",
            "quota exceeded",
            "exceeds quota",
            "mailbox full",
            "mailbox is full",
            "not enough disk",
            "storage limit",
            "no space",
        ]) {
            FULL
        } else if has(&[
            "message too large",
            "message size exceeds",
            "too big",
            "exceeds maximum",
            "size limit",
        ]) {
            TOO_BIG
        } else if login {
            return None;
        } else if has(&["already exist", "duplicate folder name"]) {
            EXISTS
        } else if has(&[
            "doesn t exist",
            "not exist",
            "no such",
            "not found",
            "nonexistent",
            "non existent",
            "unknown mailbox",
            "unknown folder",
            "deleted under us",
        ]) {
            GONE
        } else if has(&[
            "permission",
            "denied",
            "not permitted",
            "not allowed",
            "read only",
            "readonly",
        ]) {
            DENIED
        } else {
            return None;
        },
    )
}

fn by_status(status: Status, during: During) -> Meaning {
    match (status, during) {
        (Status::Bye, _) => (ErrorKind::Network, "The server ended the connection"),
        (Status::Bad, _) => (
            ErrorKind::Protocol,
            "The server did not understand a command",
        ),
        (_, During::Login) => WRONG,
        (_, During::Command) => DENIED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::response::Response;

    fn kind(during: During, line: &str) -> (ErrorKind, &'static str) {
        after(during, line, &[])
    }

    /// The same when these names have been sent.
    fn after(during: During, line: &str, names: &[&str]) -> (ErrorKind, &'static str) {
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        match Response::parse(line.as_bytes()) {
            Response::Status(mut a) | Response::Done(_, mut a) => {
                a.sent = &names;
                let r = refused(&a, during);
                assert!(!line.contains(&r.error.message), "{line}: our own words");
                let said = String::from_utf8_lossy(a.text);
                assert_eq!(r.error.detail.unwrap_or_default(), said.trim(), "{line}");
                let m = [
                    TOO_MANY,
                    BUSY,
                    FULL,
                    GONE,
                    DENIED,
                    EXISTS,
                    WRONG,
                    APP_PASSWORD,
                    SWITCHED_OFF,
                    SPENT,
                ];
                let name = m.iter().position(|m| m.1 == r.error.message);
                let names = [
                    "many", "busy", "full", "gone", "denied", "exists", "wrong", "app", "off",
                    "spent",
                ];
                (r.error.kind, name.map_or("other", |i| names[i]))
            }
            other => panic!("{other:?}"),
        }
    }

    /// What servers really say when somebody signs in.
    #[test]
    fn signing_in() {
        use ErrorKind::*;
        for (line, want) in [
            (
                "p1 NO [AUTHENTICATIONFAILED] Authentication failed.",
                (Auth, "wrong"),
            ),
            (
                "p1 NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)",
                (Auth, "wrong"),
            ),
            (
                "p1 NO [ALERT] Application-specific password required: https://support.google.com/accounts/answer/185833 (Failure)",
                (Auth, "app"),
            ),
            (
                "p1 NO [ALERT] Please log in via your web browser: https://support.google.com/mail/accounts/answer/78754 (Failure)",
                (Auth, "app"),
            ),
            (
                "p1 NO [ALERT] Your account is not enabled for IMAP use. Please visit your Google settings page and enable your account for IMAP access. (Failure)",
                (Auth, "off"),
            ),
            (
                "p1 NO [ALERT] Too many simultaneous connections. (Failure)",
                (RateLimited, "many"),
            ),
            (
                "* BYE [ALERT] Too many connections from your IP address",
                (RateLimited, "many"),
            ),
            (
                "p1 NO [ALERT] Maximum number of connections from user+IP exceeded (mail_max_userip_connections=10)",
                (RateLimited, "many"),
            ),
            (
                "p1 NO [LIMIT] Maximum number of connections from user+IP exceeded",
                (RateLimited, "many"),
            ),
            (
                "p1 NO [UNAVAILABLE] Maximum number of connections from user+IP exceeded (mail_max_userip_connections=10)",
                (RateLimited, "many"),
            ),
            ("* BYE Autologout; idle for too long", (Network, "other")),
            (
                "p1 NO [UNAVAILABLE] Temporary authentication failure. [mail:2024-01-01 00:00:00]",
                (RateLimited, "busy"),
            ),
            (
                "p1 NO [AUTHENTICATIONFAILED] LOGIN Temporary System Error",
                (RateLimited, "busy"),
            ),
            ("p1 NO LOGIN failed.", (Auth, "wrong")),
            ("p1 NO AUTHENTICATE failed.", (Auth, "wrong")),
            (
                "p1 BAD User is authenticated but not connected.",
                (RateLimited, "busy"),
            ),
            (
                "p1 NO Login fail. Please using authorization code to login. More information at http://service.mail.qq.com",
                (Auth, "app"),
            ),
            (
                "p1 NO [AUTHENTICATIONFAILED] (#AUTH012) Incorrect username or app-password.",
                (Auth, "app"),
            ),
            (
                "p1 NO [PRIVACYREQUIRED] Plaintext authentication disallowed on non-secure (SSL/TLS) connections.",
                (TlsRequired, "other"),
            ),
            ("p1 NO [EXPIRED] Password expired", (Auth, "other")),
            ("p1 NO [CONTACTADMIN] Account locked", (Permission, "other")),
            ("p1 BAD Unknown command", (Protocol, "other")),
        ] {
            assert_eq!(kind(During::Login, line), want, "{line}");
        }
    }

    #[test]
    fn working_with_mailboxes() {
        use ErrorKind::*;
        for (line, want) in [
            (
                "p1 NO [NONEXISTENT] Mailbox doesn't exist: foo",
                (NotFound, "gone"),
            ),
            ("p1 NO [TRYCREATE] No such mailbox", (NotFound, "gone")),
            ("p1 NO Mailbox does not exist", (NotFound, "gone")),
            ("p1 NO foo doesn't exist.", (NotFound, "gone")),
            ("p1 NO Mailbox was deleted under us", (NotFound, "gone")),
            (
                "p1 NO [ALREADYEXISTS] Mailbox already exists",
                (Invalid, "exists"),
            ),
            ("p1 NO [CANNOT] Invalid mailbox name", (Invalid, "other")),
            ("p1 NO [NOPERM] Permission denied", (Permission, "denied")),
            (
                "p1 NO [OVERQUOTA] Quota exceeded (mailbox for user is full)",
                (Quota, "full"),
            ),
            ("p1 NO Over quota", (Quota, "full")),
            (
                "p1 NO [OVERQUOTA] Account exceeded command or bandwidth limits. (Failure)",
                (RateLimited, "spent"),
            ),
            ("p1 NO [LIMIT] Too many keywords", (Quota, "other")),
            ("p1 NO [LIMIT] FETCH Rate limit hit.", (RateLimited, "busy")),
            ("p1 NO [INUSE] Mailbox is locked", (RateLimited, "busy")),
            ("p1 NO Message size exceeds fixed limit", (Quota, "other")),
            (
                "p1 NO [SERVERBUG] Internal error occurred. Refer to server log",
                (Protocol, "other"),
            ),
            ("p1 NO", (Permission, "denied")),
            (
                "p1 BAD Error in IMAP command: Unknown argument",
                (Protocol, "other"),
            ),
            ("* BYE Disconnected for inactivity.", (Network, "other")),
            (
                "* BYE Selected mailbox was deleted, have to disconnect.",
                (Network, "other"),
            ),
            (
                "* BYE The selected mailbox does not exist",
                (Network, "other"),
            ),
            (
                "* BYE Too many commands, try again later",
                (RateLimited, "many"),
            ),
            ("* BYE", (Network, "other")),
        ] {
            assert_eq!(kind(During::Command, line), want, "{line}");
        }
    }

    /// Names that look like a reason, in all the ways in which servers repeat them.
    #[test]
    fn names_say_nothing() {
        use ErrorKind::*;
        let users = ["backend@example.org", "EXAMPLE\\unavailable", "throttled"];
        for user in users {
            let bare = user.rsplit('\\').next().unwrap();
            let bare = bare.split('@').next().unwrap();
            for line in [
                format!("p1 NO Login failed for {user}"),
                format!("p1 NO Login failed for user {bare}."),
                format!("p1 NO [AUTHENTICATIONFAILED] {bare}: invalid password"),
                format!("p1 NO [ALERT] Wrong password for <{user}>"),
                format!("p1 NO [AUTHENTICATIONFAILED] Unknown user '{bare}'"),
            ] {
                assert_eq!(
                    after(During::Login, &line, &[user]),
                    (Auth, "wrong"),
                    "{line}"
                );
            }
            let line = format!("p1 NO {bare}: too many connections");
            assert_eq!(after(During::Login, &line, &[user]), (RateLimited, "many"));
        }
        let line = "p1 NO Too many connections";
        let user = "joe@connections.too-many.example.org";
        assert_eq!(after(During::Login, line, &[user]), (RateLimited, "many"));
        // Somebody else, whom we have not named.
        for line in [
            "p1 NO Mailbox is owned by temporary@example.org",
            "p1 NO See https://example.org/temporarily/unavailable",
            "p1 NO imap-backend.example.org says no",
            "p1 NO Rule \"try again later\" applies",
        ] {
            assert_eq!(
                kind(During::Command, line),
                (Permission, "denied"),
                "{line}"
            );
        }

        for (name, shown) in [
            ("Unavailable", "Unavailable"),
            ("INBOX.Too many connections", "INBOX.Too many connections"),
            ("Work/Backend", "Work/Backend"),
            ("Quota exceeded", "Quota exceeded"),
            ("Already exists", "ALREADY EXISTS"),
            ("&ANw-ber/Try again later", "Über/Try again later"),
            ("Permission denied", "Permission denied"),
        ] {
            let last = shown.rsplit(['/', '.']).next().unwrap();
            for line in [
                format!("p1 NO Mailbox doesn't exist: {shown}"),
                format!("p1 NO Mailbox doesn't exist: {name}"),
                format!("p1 NO {last} does not exist."),
                format!("p1 NO \"{shown}\" not found"),
                format!("p1 NO Folder '{last}' doesn't exist, sorry"),
                format!("p1 NO No such mailbox ({name})"),
            ] {
                assert_eq!(
                    after(During::Command, &line, &["me", name]),
                    (NotFound, "gone"),
                    "{line}"
                );
            }
            let line = format!("p1 NO Cannot open {shown}");
            assert_eq!(
                after(During::Command, &line, &["me", name]),
                (Permission, "denied")
            );
            if name != "Already exists" {
                // Otherwise nobody can tell whose words these are.
                let line = format!("p1 NO {shown} already exists");
                assert_eq!(
                    after(During::Command, &line, &["me", name]),
                    (Invalid, "exists")
                );
            }
            let line = format!("* BYE Selected mailbox {shown} was deleted");
            assert_eq!(
                after(During::Command, &line, &["me", name]),
                (Network, "other")
            );
        }
    }

    #[test]
    fn only_whole_words_count() {
        use ErrorKind::*;
        for (line, want) in [
            ("p1 NO Unlimited backends", (RateLimited, "busy")),
            ("p1 NO Playbackend", (Permission, "denied")),
            ("p1 NO Contemporary art", (Permission, "denied")),
            ("p1 NO \"Mailbox does not exist\"", (NotFound, "gone")),
            ("p1 NO Mailbox doesn\u{2019}t exist", (NotFound, "gone")),
            ("p1 NO It isn't there, it doesn't exist", (NotFound, "gone")),
            (
                "p1 NO Quota exceeded.Please delete something",
                (Quota, "full"),
            ),
            ("p1 NO \"unbalanced over quota", (Quota, "full")),
        ] {
            assert_eq!(kind(During::Command, line), want, "{line}");
        }
    }

    #[test]
    fn a_pause_comes_with_every_request_to_slow_down() {
        let Response::Done(_, a) = Response::parse(b"p1 NO [THROTTLED] slow down") else {
            panic!()
        };
        assert_eq!(refused(&a, During::Command).error.retry_after, Some(PAUSE));
    }
}
