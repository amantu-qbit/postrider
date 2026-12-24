//! What a "no" of the server means.
//!
//! The engine decides from the kind of an error whether to try again, to ask the user or to give
//! up, so this has to be exact. The first digit of the code says whether it is worth trying again,
//! with one exception: many providers use a permanent code when somebody has sent too much for
//! today. The enhanced status (RFC 3463) says most of the rest, and where there is none the
//! command that was refused does.

use crate::reply::{Reply, Status};
use pr_types::Error;
use std::time::Duration;

/// What the server was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// To talk to us at all.
    Hello,
    SignIn,
    Sender,
    Recipient,
    Message,
}

/// The usual setting of greylisting servers.
const GREYLISTING: Duration = Duration::from_secs(5 * 60);
/// Limits count messages per hour or day.
const SENDING_LIMIT: Duration = Duration::from_secs(60 * 60);
const LONGEST_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// The error for a reply that turns something down. Its `detail` is what the server said.
pub(crate) fn refusal(stage: Stage, reply: &Reply) -> Error {
    tracing::debug!(?stage, ?reply, "refused");
    let words = own_words(reply);
    let wants_tls = reply.code == 538
        || matches!(reply.status, Some(Status(7, 10 | 11)))
        || words.contains("starttls");
    let error = if wants_tls {
        Error::tls_required("The server demands encryption")
    } else if reply.is_temporary() {
        temporary(stage, reply, &words)
    } else {
        permanent(stage, reply, &words)
    };
    error.with_detail(reply.said())
}

fn temporary(stage: Stage, reply: &Reply, words: &str) -> Error {
    let wait = requested_wait(words);
    let greylisting = [
        "greylist",
        "graylist",
        "grey-list",
        "gray-list",
        "grey list",
    ];
    let is_limit = has_any(words, &["too many", "limit", "throttl", "rate"]);
    let error = if has_any(words, &greylisting) {
        return Error::rate_limited("The server accepts the message only after a while")
            .with_retry_after(wait.unwrap_or(GREYLISTING));
    } else if is_limit {
        Error::rate_limited("The server accepts no more for the moment")
    } else if reply.code == 421 {
        Error::network("The server is ending the connection")
    } else if stage == Stage::SignIn {
        // Says nothing about the password, so the user must not be asked for it.
        Error::network("The server cannot check the sign-in at the moment")
    } else if reply.has_status(2, 2) {
        Error::rate_limited("The mailbox of the recipient is full at the moment")
    } else if reply.has_status(1, 2) || reply.has_status(1, 8) {
        Error::rate_limited("The server cannot find the domain of an address at the moment")
    } else {
        Error::rate_limited("The server asks to try again later")
    };
    match wait {
        Some(wait) => error.with_retry_after(wait),
        None => error,
    }
}

fn permanent(stage: Stage, reply: &Reply, words: &str) -> Error {
    let status = reply.status.unwrap_or(Status(0, 0));
    if is_sending_limit(status, words) {
        return Error::rate_limited("The sending limit of the account is reached")
            .with_retry_after(requested_wait(words).unwrap_or(SENDING_LIMIT));
    }
    // 5.7.30 and 5.7.57 are how Microsoft says it.
    if matches!(reply.code, 525 | 530 | 534 | 535)
        || matches!(status, Status(7, 8 | 9 | 12 | 13 | 30 | 57))
    {
        return Error::auth("The server did not accept the sign-in for sending");
    }
    if matches!(reply.code, 500 | 502 | 503 | 504) {
        return Error::protocol("The server did not understand a command");
    }
    if reply.code == 555 {
        return Error::unsupported("The server does not support how the message has to be sent");
    }
    let is_size = matches!(status, Status(3, 4) | Status(2, 3)) || reply.code == 523;
    if is_size || reply.code == 552 {
        return Error::quota(match stage {
            Stage::Recipient if is_size => "The message is larger than the recipient accepts",
            Stage::Recipient => "The mailbox of the recipient is full",
            _ => "The message is larger than the server accepts",
        });
    }
    if is_sender_refused(stage, status, words) {
        return Error::permission("The server does not allow this sender address");
    }
    match (stage, status) {
        (Stage::Hello, _) => Error::permission("The server refuses connections from this network"),
        (Stage::SignIn, _) => Error::permission("The server refuses the sign-in for sending"),
        (Stage::Recipient, Status(2, 2)) => Error::quota("The mailbox of the recipient is full"),
        (Stage::Recipient, Status(1, 3)) => {
            Error::invalid("The address of the recipient is not valid")
        }
        (Stage::Recipient, Status(7, _)) => {
            Error::permission("The server does not pass on mail to the recipient")
        }
        (Stage::Recipient, _) => Error::not_found("The recipient does not exist"),
        _ => Error::permission("The server refused the message"),
    }
}

/// The user has sent too much, which most providers report as if it were for good: Google with
/// 5.4.5, Microsoft with 5.1.90 and 5.7.23x, others only in words.
fn is_sending_limit(status: Status, words: &str) -> bool {
    matches!(
        status,
        Status(4, 5) | Status(1, 90) | Status(7, 232 | 233 | 236)
    ) || has_any(
        words,
        &[
            "sending limit",
            "send limit",
            "sending quota",
            "submissionquota",
            "sending rate",
            "daily limit",
            "daily quota",
            "rate limit",
            "ratelimit",
            "throttl",
            "per hour",
            "per day",
            "too many messages",
            "too many emails",
            "unusual sending activity",
        ],
    )
}

/// Servers may say this at any point, even after the message.
fn is_sender_refused(stage: Stage, status: Status, words: &str) -> bool {
    matches!(status, Status(1, 7 | 8) | Status(7, 60) | Status(2, 252))
        || has_any(
            words,
            &[
                "sender address rejected",
                "sender rejected",
                "sendasdenied",
                "send as this sender",
                "not owned by",
                "not allowed to send from",
                "sender verify failed",
            ],
        )
        // There is nothing else in the command that could be refused like this.
        || stage == Stage::Sender && matches!(status, Status(0 | 1 | 5 | 7, _))
}

/// What the server says, in lower case and without the addresses it repeats: the word `throttle` in
/// one of them means nothing.
fn own_words(reply: &Reply) -> String {
    let words = reply.words().to_lowercase();
    let its_own = words.split_whitespace().filter(|w| !w.contains('@'));
    its_own.collect::<Vec<_>>().join(" ")
}

fn has_any(words: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| words.contains(n))
}

/// How long the server wants us to wait, if it says so: `try again in 300 seconds`, `come back in
/// 00:04:59`. Within sensible bounds, whatever it says.
fn requested_wait(words: &str) -> Option<Duration> {
    let is_about_waiting = has_any(
        words,
        &[
            "again", "retry", "back in", "wait", "greylist", "graylist", "later",
        ],
    );
    if !is_about_waiting {
        return None;
    }
    let tokens: Vec<&str> = words
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == ':'))
        .filter(|t| !t.is_empty())
        .take(200)
        .collect();
    let seconds = tokens.iter().enumerate().find_map(|(i, token)| {
        let digits = token
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(token.len());
        let (number, rest) = token.split_at_checked(digits)?;
        if rest.starts_with(':') {
            let follows_in = i > 0 && matches!(tokens.get(i - 1), Some(&("in" | "for" | "after")));
            return follows_in.then(|| clock(token)).flatten();
        }
        let number: u64 = (number.len() <= 6).then(|| number.parse().ok()).flatten()?;
        let unit = if rest.is_empty() {
            tokens.get(i + 1)?
        } else {
            rest
        };
        let seconds = match unit {
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
            _ => return None,
        };
        number.checked_mul(seconds)
    })?;
    Some(Duration::from_secs(seconds.max(1)).min(LONGEST_WAIT))
}

/// `mm:ss` or `hh:mm:ss`.
fn clock(text: &str) -> Option<u64> {
    let parts: Vec<u64> = text
        .split(':')
        .map(|p| (matches!(p.len(), 1..=2)).then(|| p.parse().ok()).flatten())
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [m, s] => Some(m * 60 + s),
        [h, m, s] => Some(h * 3600 + m * 60 + s),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind::{self, *};

    fn reply(text: &str) -> Reply {
        let (near, mut far) = tokio::io::duplex(8192);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            use tokio::io::AsyncWriteExt;
            far.write_all(format!("{text}\r\n").as_bytes())
                .await
                .unwrap();
            let mut conn = pr_net::Conn::local(near);
            Reply::read(&mut conn, Duration::from_secs(1))
                .await
                .unwrap()
        })
    }

    fn check(stage: Stage, cases: &[(&str, ErrorKind, Option<u64>)]) {
        for (text, kind, wait) in cases {
            let e = refusal(stage, &reply(text));
            let got = e.retry_after.map(|d| d.as_secs());
            assert_eq!((e.kind, got), (*kind, *wait), "{stage:?}: {text}");
            assert!(e.detail.unwrap().starts_with(&text[..3]));
            assert!(!e.message.contains('@'));
        }
    }

    /// Texts as real servers send them, with addresses replaced.
    #[test]
    fn signing_in() {
        check(
            Stage::SignIn,
            &[
                (
                    "535-5.7.8 Username and Password not accepted. For more information, go to\r\n535 5.7.8  https://support.google.com/mail/?p=BadCredentials x - gsmtp",
                    Auth,
                    None,
                ),
                (
                    "534-5.7.9 Application-specific password required. For more information, go to\r\n534 5.7.9  https://support.google.com/mail/?p=InvalidSecondFactor x - gsmtp",
                    Auth,
                    None,
                ),
                (
                    "535 5.7.139 Authentication unsuccessful, SmtpClientAuthentication is disabled for the Tenant.",
                    Auth,
                    None,
                ),
                ("535 5.7.3 Authentication unsuccessful", Auth, None),
                (
                    "550 5.7.30 Basic authentication is not supported for Client Submission.",
                    Auth,
                    None,
                ),
                (
                    "535 5.7.8 Error: authentication failed: UGFzc3dvcmQ6",
                    Auth,
                    None,
                ),
                ("535 Authentication credentials invalid", Auth, None),
                (
                    "454 4.7.0 Temporary authentication failure: Connection lost to authentication server",
                    Network,
                    None,
                ),
                (
                    "454 4.7.0 Too many login attempts, please try again later. x - gsmtp",
                    RateLimited,
                    None,
                ),
                (
                    "451 4.7.0 Temporary server error. Please try again later. PRX4",
                    Network,
                    None,
                ),
                ("421 4.7.0 Too many errors", RateLimited, None),
                (
                    "421 4.4.2 mail.example.org Error: timeout exceeded",
                    Network,
                    None,
                ),
                (
                    "530 5.7.0 Must issue a STARTTLS command first",
                    TlsRequired,
                    None,
                ),
                (
                    "538 5.7.11 Encryption required for requested authentication mechanism",
                    TlsRequired,
                    None,
                ),
                ("503 5.5.1 Error: already authenticated", Protocol, None),
                ("554 5.7.1 Access denied", Permission, None),
            ],
        );
    }

    #[test]
    fn senders() {
        check(
            Stage::Sender,
            &[
                (
                    "530 5.7.0 Authentication Required. For more information, go to x",
                    Auth,
                    None,
                ),
                (
                    "530 5.7.57 Client not authenticated to send mail.",
                    Auth,
                    None,
                ),
                (
                    "553 5.7.1 <a@b.test>: Sender address rejected: not owned by user c@b.test",
                    Permission,
                    None,
                ),
                (
                    "501 5.5.4 You are not allowed to send from this address.",
                    Permission,
                    None,
                ),
                (
                    "550 5.1.8 <a@b.test>: Sender address rejected: Domain not found",
                    Permission,
                    None,
                ),
                ("550 Sender verify failed", Permission, None),
                ("552 5.3.4 Message size exceeds fixed limit", Quota, None),
                (
                    "552-5.2.3 Your message exceeded Google's message size limits.\r\n552 5.2.3 Please visit x",
                    Quota,
                    None,
                ),
                ("552 Message too large", Quota, None),
                ("452 4.3.1 Insufficient system storage", RateLimited, None),
                (
                    "550-5.4.5 Daily user sending limit exceeded. For more information on Google\r\n550 5.4.5 sending limits go to x",
                    RateLimited,
                    Some(3600),
                ),
                (
                    "454 Throttling failure: Maximum sending rate exceeded.",
                    RateLimited,
                    None,
                ),
                (
                    "555 5.5.4 Unsupported option: REQUIRETLS",
                    Unsupported,
                    None,
                ),
                ("502 5.5.2 Error: command not recognized", Protocol, None),
                (
                    "451 5.7.3 STARTTLS is required to send mail",
                    TlsRequired,
                    None,
                ),
            ],
        );
    }

    #[test]
    fn recipients() {
        check(
            Stage::Recipient,
            &[
                (
                    "550 5.1.1 <a@b.test>: Recipient address rejected: User unknown in virtual mailbox table",
                    NotFound,
                    None,
                ),
                ("550 No such user here", NotFound, None),
                // The words of an address are not those of the server.
                (
                    "550 5.1.1 <throttle@b.test>: Recipient address rejected: User unknown",
                    NotFound,
                    None,
                ),
                (
                    "554 5.7.1 <starttls-policy@b.test>: Relay access denied",
                    Permission,
                    None,
                ),
                (
                    "450 4.1.1 <greylist@b.test>: Recipient address rejected: unverified address",
                    RateLimited,
                    None,
                ),
                (
                    "550 5.1.10 RESOLVER.ADR.RecipientNotFound; Recipient not found by SMTP address lookup",
                    NotFound,
                    None,
                ),
                (
                    "553-5.1.3 The recipient address <x> is not a valid RFC 5321 address.\r\n553 5.1.3 more",
                    Invalid,
                    None,
                ),
                (
                    "554 5.7.1 <a@b.test>: Relay access denied",
                    Permission,
                    None,
                ),
                (
                    "553 5.7.1 <a@b.test>: Sender address rejected: not owned by user c@b.test",
                    Permission,
                    None,
                ),
                (
                    "552 5.2.2 <a@b.test>: Recipient address rejected: Mailbox full",
                    Quota,
                    None,
                ),
                (
                    "452 4.2.2 The email account that you tried to reach is over quota.",
                    RateLimited,
                    None,
                ),
                (
                    "450 4.1.2 <a@b.test>: Recipient address rejected: Domain not found",
                    RateLimited,
                    None,
                ),
                (
                    "450 4.2.0 <a@b.test>: Recipient address rejected: Greylisted, see http://postgrey.example/help/b.test.html",
                    RateLimited,
                    Some(300),
                ),
                (
                    "451 4.7.1 Greylisting in action, please come back in 00:04:59",
                    RateLimited,
                    Some(299),
                ),
                (
                    "450 4.7.1 You are being greylisted; retry in 2 minutes",
                    RateLimited,
                    Some(120),
                ),
                (
                    "451 4.7.1 <a@b.test>: Recipient address rejected: Please try again later in 10min",
                    RateLimited,
                    Some(600),
                ),
                ("452 4.5.3 Error: too many recipients", RateLimited, None),
                (
                    "550 5.1.90 Your message can't be sent because you've reached your daily limit for message recipients.",
                    RateLimited,
                    Some(3600),
                ),
            ],
        );
    }

    #[test]
    fn messages() {
        check(
            Stage::Message,
            &[
                ("554 5.7.1 Spam message rejected", Permission, None),
                (
                    "550 5.7.60 SMTP; Client does not have permissions to send as this sender",
                    Permission,
                    None,
                ),
                (
                    "554 5.2.252 SendAsDenied; a@b.test not allowed to send as c@b.test",
                    Permission,
                    None,
                ),
                (
                    "554 5.6.0 Message contains invalid header",
                    Permission,
                    None,
                ),
                ("552 5.3.4 Error: message file too big", Quota, None),
                (
                    "554 5.2.0 STOREDRV.Submission.Exception:SubmissionQuotaExceededException",
                    RateLimited,
                    Some(3600),
                ),
                (
                    "550 Domain b.test has exceeded the max emails per hour (125/100 (125%)) allowed.  Message discarded.",
                    RateLimited,
                    Some(3600),
                ),
                (
                    "550 5.4.6 Unusual sending activity detected. Please try after sometime.",
                    RateLimited,
                    Some(3600),
                ),
                ("451 4.3.0 Try again later", RateLimited, None),
                (
                    "432 4.3.2 STOREDRV.ClientSubmit; sender thread limit exceeded",
                    RateLimited,
                    None,
                ),
                ("421 4.3.2 Service shutting down", Network, None),
            ],
        );
        check(
            Stage::Hello,
            &[(
                "554 5.7.1 Your address is on a block list",
                Permission,
                None,
            )],
        );
    }

    #[test]
    fn waits_are_bounded_and_not_read_out_of_thin_air() {
        for (words, seconds) in [
            ("try again in 99999999999999999999 seconds", None),
            ("try again in 999999 hours", Some(24 * 3600)),
            ("try again in 0 seconds", Some(1)),
            ("retry after 30s", Some(30)),
            ("wait 1 hour", Some(3600)),
            ("please try again in 0:90", Some(90)),
            ("please try again at 12:30:45", None),
            ("try again, 12 messages are waiting", None),
            ("mailbox of 5 minutes", None),
            ("try again in 5 parsecs", None),
            ("try again in 1:2:3:4", None),
            ("try again in", None),
            ("try again 7", None),
        ] {
            let wait = requested_wait(words).map(|d| d.as_secs());
            assert_eq!(wait, seconds, "{words}");
        }
    }
}
