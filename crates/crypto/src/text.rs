//! Small helpers for what users read: addresses, names, dates, fingerprints.

use pr_types::Timestamp;
use std::fmt::Write as _;

/// Upper-case hexadecimal, the usual notation for fingerprints.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            let _ = write!(out, "{b:02X}");
            out
        })
}

/// The day of a timestamp in UTC as `2026-12-23`.
pub(crate) fn date(at: Timestamp) -> String {
    // Days to civil date, after Howard Hinnant. The era arithmetic is exact for all of i64 / 86400.
    let days = at.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Makes text from a key or certificate safe to show: one line, no invisible characters that
/// reorder or hide text, bounded length.
pub(crate) fn display(raw: &str) -> String {
    const MAX: usize = 200;
    let visible = raw
        .chars()
        .filter(|c| !is_deceptive(*c))
        .take(MAX)
        .collect::<String>();
    visible.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_deceptive(c: char) -> bool {
    matches!(c,
        '\0'..='\u{8}' | '\u{e}'..='\u{1f}' | '\u{7f}'..='\u{84}' | '\u{86}'..='\u{9f}' | '\u{ad}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
        | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// An address in the form used for comparing and listing: lower case, domain in Unicode.
/// `None` if it is not an address.
///
/// Local parts are case-sensitive on paper only. No provider hands out two mailboxes that differ in
/// case, while people do write their address in different ways.
pub(crate) fn canonical_email(raw: &str) -> Option<String> {
    let (local, domain) = split_email(raw)?;
    let (domain, valid) = idna::domain_to_unicode(domain);
    (valid.is_ok() && !domain.is_empty()).then(|| format!("{}@{domain}", local.to_lowercase()))
}

/// The two halves of an address after a check of its form. The domain is as given.
pub(crate) fn split_email(raw: &str) -> Option<(&str, &str)> {
    let (local, domain) = raw.trim().rsplit_once('@')?;
    let sane = |part: &str, max: usize| {
        !part.is_empty()
            && part.len() <= max
            && !part.chars().any(|c| {
                c.is_whitespace()
                    || c.is_control()
                    || is_deceptive(c)
                    || "<>,;:\"()[]\\".contains(c)
            })
    };
    (sane(local, 64 * 4) && sane(domain, 255) && !local.contains('@')).then_some((local, domain))
}

/// Splits a user id or mailbox such as `Ada Lovelace (work) <ada@example.org>` into name and
/// canonical address.
pub(crate) fn split_mailbox(raw: &str) -> (Option<String>, Option<String>) {
    let raw = raw.trim();
    if let Some((name, rest)) = raw.rsplit_once('<')
        && let Some(address) = rest.strip_suffix('>')
    {
        let name = display(name.trim().trim_matches('"'));
        return ((!name.is_empty()).then_some(name), canonical_email(address));
    }
    match canonical_email(raw) {
        Some(email) => (None, Some(email)),
        None => (Some(display(raw)).filter(|n| !n.is_empty()), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(-1), "1969-12-31");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_709_164_799), "2024-02-28");
        assert_eq!(date(1_709_164_800), "2024-02-29");
        assert_eq!(date(4_107_542_399), "2100-02-28");
        assert_eq!(date(4_107_542_400), "2100-03-01");
        // Absurd values in a certificate must not panic.
        date(i64::MAX);
        date(i64::MIN);
    }

    #[test]
    fn mailboxes() {
        let check = |raw, name: Option<&str>, email: Option<&str>| {
            assert_eq!(
                split_mailbox(raw),
                (name.map(Into::into), email.map(Into::into)),
                "{raw}"
            );
        };
        check(
            "Ada Lovelace (work) <Ada@Example.ORG>",
            Some("Ada Lovelace (work)"),
            Some("ada@example.org"),
        );
        check(
            "\"Lovelace, Ada\" <ada@example.org>",
            Some("Lovelace, Ada"),
            Some("ada@example.org"),
        );
        check("ada@example.org", None, Some("ada@example.org"));
        check(
            "<ada@xn--bcher-kva.example>",
            None,
            Some("ada@bücher.example"),
        );
        check("Ada", Some("Ada"), None);
        check("Ada <not an address>", Some("Ada"), None);
        check("", None, None);
        // The address that counts is the one in angle brackets, whatever the name claims.
        check(
            "bank@example.com <evil@example.net>",
            Some("bank@example.com"),
            Some("evil@example.net"),
        );
    }

    #[test]
    fn deceptive_characters_are_dropped() {
        assert_eq!(display("Ada\u{202e}\r\nBcc: x\0\u{200b}"), "Ada Bcc: x");
        assert_eq!(display(&"é".repeat(5000)).chars().count(), 200);
        assert_eq!(canonical_email("a\u{200b}da@example.org"), None);
        assert_eq!(canonical_email("ada@exam ple.org"), None);
        assert_eq!(canonical_email("a@b@example.org"), None);
        assert_eq!(canonical_email("@example.org"), None);
        assert_eq!(canonical_email("ada@"), None);
    }
}
