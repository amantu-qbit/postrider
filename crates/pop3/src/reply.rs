//! Status lines, and what a refusal means.

use pr_net::Conn;
use pr_types::{Error, Result};
use std::time::Duration;

/// RFC 2449 allows 512 bytes. Challenges are longer.
const MAX_LINE: usize = 8192;
/// Another session has the mailbox. A session that died without a word blocks it for ten minutes
/// at least (RFC 1939, 3), but most of the time it is another device that is done in a moment.
const IN_USE: Duration = Duration::from_secs(30);
/// If the server does not say how often one may sign in.
const LOGIN_DELAY: Duration = Duration::from_secs(5 * 60);

/// It is about the password, whatever else is said. Some servers list everything that could be the
/// reason. If it is taken for something that passes, the user never hears of it, and the wrong
/// password is sent again and again.
const WRONG: [&str; 16] = [
    "incorrect",
    "not correct",
    "invalid",
    "bad password",
    "wrong password",
    "wrong user",
    "password is wrong",
    "unknown user",
    "app password",
    "app-specific",
    "application password",
    "application-specific",
    "authorization code",
    "authorized code",
    "web login",
    "web browser",
];
const IN_USE_WORDS: [&str; 28] = [
    "unable to lock",
    "cannot lock",
    "can't lock",
    "could not lock",
    "failed to lock",
    "lock busy",
    "already locked",
    "maildrop lock",
    "maildrop is locked",
    "maildrop busy",
    "maildrop is busy",
    "maildrop in use",
    "mailbox lock",
    "mailbox is locked",
    "mailbox busy",
    "mailbox is busy",
    "mailbox in use",
    "is in use",
    "already in use",
    "currently in use",
    "in use by",
    "already logged in",
    "already open",
    "another session",
    "another mua",
    "another client",
    "another connection",
    "another pop",
];
const TOO_OFTEN: [&str; 5] = ["too many", "too often", "too frequent", "rate", "minutes"];
const BUSY: [&str; 6] = [
    "temporar",
    "try again later",
    "try later",
    "unavailable",
    "internal error",
    "busy",
];
const SWITCHED_OFF: [&str; 5] = [
    "not enabled",
    "disabled",
    "not allowed",
    "aktivier",
    "deaktivier",
];

/// `-ERR`, taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    /// The response code in square brackets (RFC 2449, 8), in upper case. Often missing.
    code: String,
    /// All of it, for the user.
    text: String,
}

/// What the server answers to a command.
pub(crate) type Answer = Result<String, Refusal>;

/// Reads a status line, which is `+OK` or `-ERR` and some text.
pub(crate) async fn read(conn: &mut Conn, wait: Duration) -> Result<Answer> {
    parse(&conn.read_line_within(MAX_LINE, wait).await?)
}

/// While signing in, the server may also ask back.
pub(crate) enum Step {
    Challenge(Vec<u8>),
    Answer(Answer),
}

pub(crate) async fn read_step(conn: &mut Conn, wait: Duration) -> Result<Step> {
    let line = conn.read_line_within(MAX_LINE, wait).await?;
    match line.strip_prefix(b"+") {
        Some(challenge) if challenge.is_empty() || challenge.starts_with(b" ") => {
            Ok(Step::Challenge(challenge.trim_ascii().to_vec()))
        }
        _ => parse(&line).map(Step::Answer),
    }
}

fn parse(line: &[u8]) -> Result<Answer> {
    let word = |word: &[u8]| {
        let (start, rest) = line.split_at_checked(word.len())?;
        let ends = rest.first().is_none_or(u8::is_ascii_whitespace);
        (start.eq_ignore_ascii_case(word) && ends)
            .then(|| String::from_utf8_lossy(rest.trim_ascii()).into_owned())
    };
    if let Some(text) = word(b"+OK") {
        return Ok(Ok(text));
    }
    let Some(text) = word(b"-ERR") else {
        return Err(Error::protocol(
            "The server answered with something that is not POP3",
        ));
    };
    let code = text
        .strip_prefix('[')
        .and_then(|t| t.split_once(']'))
        .map(|(code, _)| code.trim().to_ascii_uppercase())
        .unwrap_or_default();
    Ok(Err(Refusal { code, text }))
}

impl Refusal {
    /// Whether one of these is in the text. They have to begin where a word begins: there is no
    /// `rate` in `generate`. Nor do addresses count, which servers like to repeat.
    fn has(&self, phrases: &[&str]) -> bool {
        let text = self.text.to_ascii_lowercase();
        let its_own = text.split_whitespace().filter(|w| !w.contains('@'));
        let text = its_own.collect::<Vec<_>>().join(" ");
        let begins_word = |at: usize| {
            let before = text.get(..at).and_then(|t| t.chars().next_back());
            before.is_none_or(|c| !c.is_alphanumeric())
        };
        let is_there = |phrase: &&str| text.match_indices(*phrase).any(|(at, _)| begins_word(at));
        phrases.iter().any(is_there)
    }

    /// The error if signing in was refused. `delay` is what the server says about how often one
    /// may sign in.
    pub fn sign_in(&self, delay: Option<Duration>) -> Error {
        let error = match self.code.as_str() {
            "IN-USE" => in_use(),
            "LOGIN-DELAY" => too_often(delay),
            "SYS/TEMP" => busy(),
            "SYS/PERM" => {
                Error::permission("The server does not give access to the mailbox through POP3")
            }
            "AUTH" => wrong(),
            _ if self.has(&WRONG) => wrong(),
            _ if self.has(&IN_USE_WORDS) => in_use(),
            _ if self.has(&TOO_OFTEN) => too_often(delay),
            _ if self.has(&BUSY) => busy(),
            _ if self.has(&SWITCHED_OFF) => {
                Error::permission("Access through POP3 is switched off for this account")
            }
            _ => wrong(),
        };
        error.with_detail(&self.text)
    }

    /// The error if anything else was refused.
    pub fn command(&self) -> Error {
        let error = match self.code.as_str() {
            "SYS/TEMP" | "IN-USE" => busy(),
            "SYS/PERM" => Error::permission("The server refused the request for good"),
            _ => Error::protocol("The server refused a request that every server has to answer"),
        };
        error.with_detail(&self.text)
    }

    /// The server's words.
    pub fn text(&self) -> &str {
        &self.text
    }
}

fn wrong() -> Error {
    Error::auth("The server did not accept the user name or password")
}

fn in_use() -> Error {
    Error::network("Another program is using the mailbox at the moment").with_retry_after(IN_USE)
}

fn busy() -> Error {
    Error::network("The server has a temporary problem")
}

fn too_often(delay: Option<Duration>) -> Error {
    Error::rate_limited("The server does not allow signing in this often")
        .with_retry_after(delay.unwrap_or(LOGIN_DELAY))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;

    #[test]
    fn status_lines() {
        let ok = |line: &[u8]| parse(line).unwrap().unwrap();
        assert_eq!(ok(b"+OK"), "");
        assert_eq!(ok(b"+ok 3 400 "), "3 400");
        let refusal = parse(b"-ERR [in-use] Do you have another session?")
            .unwrap()
            .unwrap_err();
        assert_eq!(refusal.code, "IN-USE");
        assert_eq!(refusal.text, "[in-use] Do you have another session?");
        for line in [
            "",
            "+",
            "+OKAY",
            "-ERROR",
            "* OK IMAP4rev1",
            "220 smtp",
            "OK",
        ] {
            let error = parse(line.as_bytes()).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Protocol, "{line}");
        }
    }

    #[test]
    fn refused_sign_ins() {
        use ErrorKind::*;
        for (said, expected) in [
            ("[AUTH] Authentication failed.", Auth),
            (
                "[AUTH] Web login required: https://support.google.com/mail/answer/78754",
                Auth,
            ),
            ("Logon failure: unknown user name or bad password.", Auth),
            ("invalid user or password", Auth),
            // Next to the password, other words do not count.
            ("Invalid login. Please generate an app password", Auth),
            ("Your account is blocked, wrong password", Auth),
            (
                "Login fail. Account is abnormal, service is not open, password is incorrect, \
                 login frequency limited, or system is busy.",
                Auth,
            ),
            (
                "Too many attempts with a wrong password, wait 15 minutes",
                Auth,
            ),
            // Nor do words that are only a part of others, or that mean something else here.
            ("Please use a separate password for mail programs", Auth),
            ("Sign in to your corporate account first", Auth),
            ("Your account is locked, ask your administrator", Auth),
            ("Your account has been blocked", Auth),
            ("This address is no longer in use", Auth),
            ("Choose another way to sign in", Auth),
            ("You have already closed this account", Auth),
            // The server repeats the name of the user.
            ("Unable to log on user minutes@example.org", Auth),
            ("Logon failure for <busy@example.org>.", Auth),
            (
                "[IN-USE] Unable to lock maildrop: Mailbox is locked by POP server",
                Network,
            ),
            ("Unable to lock maildrop", Network),
            ("Another MUA active, try again later", Network),
            ("anna lock busy!  Is another session active? (11)", Network),
            ("maildrop already locked", Network),
            ("Mailbox is locked, try again later", Network),
            ("The mailbox is in use by another client", Network),
            ("(mailbox in use)", Network),
            ("Already logged in", Network),
            // The password has not even been looked at.
            ("Cannot check the password, the system is busy", Network),
            ("Password database temporarily unavailable", Network),
            ("Something went wrong, try again later", Network),
            ("[SYS/TEMP] Temporary authentication failure.", Network),
            ("Service temporarily unavailable", Network),
            (
                "[LOGIN-DELAY] minimum time between mail checks violation",
                RateLimited,
            ),
            ("Too many logins, wait 15 minutes", RateLimited),
            ("Login rate exceeded", RateLimited),
            ("rate-limited", RateLimited),
            (
                "[SYS/PERM] Your account is not enabled for POP access.",
                Permission,
            ),
            ("POP3 access disabled for this user", Permission),
            ("Der Abruf mit POP3 ist deaktiviert", Permission),
            ("Bitte aktivieren Sie POP3 in den Einstellungen", Permission),
        ] {
            let refusal = parse(format!("-ERR {said}").as_bytes())
                .unwrap()
                .unwrap_err();
            let error = refusal.sign_in(None);
            assert_eq!(error.kind, expected, "{said}");
            assert_eq!(error.detail.as_deref(), Some(said));
        }
        let refusal = parse(b"-ERR [LOGIN-DELAY] wait").unwrap().unwrap_err();
        let wait = Duration::from_secs(900);
        assert_eq!(refusal.sign_in(Some(wait)).retry_after, Some(wait));
    }
}
