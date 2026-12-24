//! Message headers.

pub(crate) mod address;
pub(crate) mod date;
pub(crate) mod field;

use crate::content_type::ContentType;
use address::MAX_ADDRESSES;
use field::{Field, clean_line, fields, unfold};
use pr_types::{Address, MessageHeaders};
use std::collections::HashSet;

const MAX_AUTH_RESULTS: usize = 50;
const MAX_UNSUBSCRIBE: usize = 10;
const MAX_URL: usize = 8192;
const MAX_REFERENCES: usize = 200;
/// Messages that one can be an answer to.
const MAX_PARENTS: usize = 50;

/// Reads a header block: a complete one, a selection of fields, or a whole message, of which
/// everything after the first empty line is ignored. Never fails; what is missing or unreadable
/// is left at its default.
pub fn parse_headers(raw: &[u8]) -> MessageHeaders {
    let mut h = MessageHeaders::default();
    let mut autocrypt: Vec<String> = Vec::new();
    // A field with addresses came more than once.
    let mut repeated = false;

    // Raw 8-bit text in a header is usually in the charset of the body.
    let charset = if raw.is_ascii() {
        None
    } else {
        body_charset(raw)
    };
    let cs = charset.as_deref();

    for f in fields(raw) {
        // Dispatch on the first letter keeps the common case, a field we do not know, cheap.
        let Some(first) = f.name.bytes().next() else {
            continue;
        };
        match first.to_ascii_lowercase() {
            b'a' if f.is("Authentication-Results") => {
                if h.authentication_results.len() < MAX_AUTH_RESULTS {
                    h.authentication_results
                        .push(clean_line(&unfold(f.value, cs)));
                }
            }
            b'a' if f.is("Autocrypt") => autocrypt.push(unfold(f.value, cs)),
            b'a' if f.is("Auto-Submitted") => {
                let v = unfold(f.value, cs);
                let v = v.split(';').next().unwrap_or_default().trim();
                h.auto_submitted |= !v.is_empty() && !v.eq_ignore_ascii_case("no");
            }
            b'b' if f.is("Bcc") => repeated |= extend(&mut h.bcc, &f, cs),
            b'c' if f.is("Cc") => repeated |= extend(&mut h.cc, &f, cs),
            b'c' if f.is("Content-Type") && h.content_type.is_none() => {
                if let Some(ct) = ContentType::parse(f.value, cs) {
                    let multipart = ct.mime.starts_with("multipart/");
                    h.content_protocol = ct
                        .param("protocol")
                        .filter(|_| multipart)
                        .map(|p| p.trim().to_ascii_lowercase());
                    h.content_type = Some(ct.mime);
                }
            }
            b'd' if f.is("Date") && h.date.is_none() => {
                h.date = date::parse_date(&unfold(f.value, cs));
            }
            b'd' if f.is("Delivered-To") => delivered_to(&mut h, &f, cs),
            b'd' if f.is("Disposition-Notification-To") => {
                repeated |= extend(&mut h.disposition_notification_to, &f, cs);
            }
            b'e' if f.is("Envelope-To") => delivered_to(&mut h, &f, cs),
            b'f' if f.is("From") => repeated |= extend(&mut h.from, &f, cs),
            b'i' if f.is("In-Reply-To") => {
                let room = MAX_PARENTS - h.in_reply_to.len().min(MAX_PARENTS);
                let ids = address::message_ids(&unfold(f.value, cs));
                h.in_reply_to.extend(ids.into_iter().take(room));
            }
            b'i' if f.is("Importance") => {
                h.high_priority |= unfold(f.value, cs).eq_ignore_ascii_case("high");
            }
            b'l' => list_field(&mut h, &f, cs),
            b'm' if f.is("Message-ID") && h.message_id.is_none() => {
                h.message_id = address::message_ids(&unfold(f.value, cs))
                    .into_iter()
                    .next();
            }
            b'p' if f.is("Precedence") => {
                let v = unfold(f.value, cs).to_ascii_lowercase();
                h.bulk |= matches!(v.as_str(), "bulk" | "list" | "junk");
            }
            b'p' if f.is("Priority") => {
                h.high_priority |= unfold(f.value, cs).eq_ignore_ascii_case("urgent");
            }
            b'r' if f.is("References") => {
                h.references
                    .extend(address::message_ids(&unfold(f.value, cs)));
            }
            b'r' if f.is("Reply-To") => repeated |= extend(&mut h.reply_to, &f, cs),
            b'r' if f.is("Return-Path") && h.return_path.is_none() => {
                h.return_path = first_address(&f, cs).map(|a| a.email);
            }
            b's' if f.is("Subject") && h.subject.is_empty() => {
                h.subject = field::text(f.value, cs);
            }
            b's' if f.is("Sender") && h.sender.is_none() => {
                h.sender = first_address(&f, cs);
            }
            b't' if f.is("To") => repeated |= extend(&mut h.to, &f, cs),
            b'x' if f.is("X-Priority") => {
                h.high_priority |= matches!(unfold(f.value, cs).bytes().next(), Some(b'1' | b'2'));
            }
            b'x' if f.is("X-Original-To") || f.is("X-Delivered-To") => {
                delivered_to(&mut h, &f, cs);
            }
            _ => {}
        }
    }

    trim_references(&mut h.references);
    if repeated {
        for list in [
            &mut h.from,
            &mut h.reply_to,
            &mut h.to,
            &mut h.cc,
            &mut h.bcc,
            &mut h.disposition_notification_to,
        ] {
            without_repetition(list);
        }
    }
    // The server that checks the sender skips words that are no address. Next to one they would
    // only hide it, since everybody takes the first author for the sender.
    if h.from.iter().any(has_domain) {
        h.from.retain(has_domain);
    }
    // Nobody can answer to a mere name.
    h.reply_to.retain(|a| !a.email.is_empty());
    h.disposition_notification_to.retain(has_domain);
    h.autocrypt = select_autocrypt(autocrypt, &h.from);
    h
}

fn body_charset(raw: &[u8]) -> Option<String> {
    let f = fields(raw).find(|f| f.is("Content-Type"))?;
    ContentType::parse(f.value, None)?
        .param("charset")
        .map(str::to_owned)
}

fn addresses(f: &Field<'_>, charset: Option<&str>) -> Vec<Address> {
    address::parse(&unfold(f.value, charset))
}

/// For fields that have only one.
fn first_address(f: &Field<'_>, charset: Option<&str>) -> Option<Address> {
    addresses(f, charset)
        .into_iter()
        .find(|a| !a.email.is_empty())
}

fn has_domain(address: &Address) -> bool {
    address.email.contains('@')
}

/// A field that appears twice counts as one long field. For `From`, where that is a trick to
/// show one sender and authenticate another, it means that both become visible. Returns whether
/// it is one that appears again.
fn extend(list: &mut Vec<Address>, f: &Field<'_>, charset: Option<&str>) -> bool {
    if list.is_empty() {
        *list = addresses(f, charset);
        return false;
    }
    let room = MAX_ADDRESSES.saturating_sub(list.len());
    if room > 0 {
        list.extend(addresses(f, charset).into_iter().take(room));
    }
    true
}

/// Keeps the first of several equal ones.
fn without_repetition(list: &mut Vec<Address>) {
    let mut seen = HashSet::with_capacity(list.len());
    let first: Vec<bool> = list.iter().map(|a| seen.insert(a)).collect();
    let mut first = first.into_iter();
    list.retain(|_| first.next().unwrap_or(true));
}

fn delivered_to(h: &mut MessageHeaders, f: &Field<'_>, charset: Option<&str>) {
    for a in addresses(f, charset) {
        if !h.delivered_to.contains(&a.email) && h.delivered_to.len() < 20 {
            h.delivered_to.push(a.email);
        }
    }
}

fn list_field(h: &mut MessageHeaders, f: &Field<'_>, charset: Option<&str>) {
    if f.is("List-Id") {
        if h.list_id.is_none() {
            h.list_id = list_id(&unfold(f.value, charset));
        }
    } else if f.is("List-Post") {
        let v = unfold(f.value, charset);
        h.list_post |= !v.is_empty() && !v.to_ascii_uppercase().starts_with("NO");
    } else if f.is("List-Unsubscribe") {
        for target in bracketed(&unfold(f.value, charset)) {
            if h.list_unsubscribe.len() < MAX_UNSUBSCRIBE && !h.list_unsubscribe.contains(&target) {
                h.list_unsubscribe.push(target);
            }
        }
    } else if f.is("List-Unsubscribe-Post") {
        let v: String = unfold(f.value, charset).split_whitespace().collect();
        h.list_unsubscribe_one_click |= v.eq_ignore_ascii_case("List-Unsubscribe=One-Click");
    }
}

/// The identifier between the brackets, which is what stays the same when a list is renamed.
/// RFC 2919 compares it without regard to case.
fn list_id(value: &str) -> Option<String> {
    let id = match value.rsplit_once('<') {
        Some((_, rest)) => rest.split('>').next().unwrap_or_default(),
        None => value,
    };
    let id = clean_line(id).to_lowercase();
    (!id.is_empty()).then_some(id)
}

/// `mailto:` and `https:` URLs of a List-Unsubscribe field. White space inside the brackets comes
/// from folding a long URL.
fn bracketed(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some((_, after)) = rest.split_once('<') {
        let (url, r) = after.split_once('>').unwrap_or((after, ""));
        out.extend(unsubscribe_target(url));
        rest = r;
    }
    if out.is_empty() && !value.contains('<') {
        out.extend(value.split(',').filter_map(unsubscribe_target));
    }
    out
}

fn unsubscribe_target(url: &str) -> Option<String> {
    let url: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect();
    let scheme = url.split(':').next()?.to_ascii_lowercase();
    let ok = matches!(scheme.as_str(), "mailto" | "https") && url.len() <= MAX_URL;
    (ok && url::Url::parse(&url).is_ok()).then_some(url)
}

/// Keeps the root of the thread and the nearest ancestors.
fn trim_references(references: &mut Vec<String>) {
    let mut seen = HashSet::new();
    references.retain(|r| seen.insert(r.clone()));
    if references.len() > MAX_REFERENCES {
        references.drain(1..references.len() - MAX_REFERENCES + 1);
    }
}

/// The Autocrypt specification lets only a header for the From address count, and none at all if
/// there are several of either.
fn select_autocrypt(mut found: Vec<String>, from: &[Address]) -> Option<String> {
    let [Address { email: from, .. }] = from else {
        return None;
    };
    found.retain(|v| {
        v.split(';').any(|attribute| {
            attribute.split_once('=').is_some_and(|(k, a)| {
                k.trim().eq_ignore_ascii_case("addr")
                    && address::clean_email(a).eq_ignore_ascii_case(from)
            })
        })
    });
    if found.len() == 1 { found.pop() } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emails(list: &[Address]) -> Vec<&str> {
        list.iter().map(|a| a.email.as_str()).collect()
    }

    #[test]
    fn a_complete_header() {
        let h = parse_headers(
            b"Return-Path: <bounce+x@News.Example.com>\r\n\
              Delivered-To: me@example.org\r\n\
              X-Original-To: alias@example.org\r\n\
              Authentication-Results: mx.example.org;\r\n\tdkim=pass header.d=example.com\r\n\
              Authentication-Results: forged.example; dmarc=pass\r\n\
              From: =?utf-8?Q?J=C3=B6rg?= <joerg@example.com>\r\n\
              Sender: robot@example.com\r\n\
              Reply-To: list@example.com\r\n\
              To: me@example.org, Other <o@example.org>\r\n\
              Cc: c@example.org\r\n\
              Subject: =?utf-8?Q?Gr=C3=BC=C3=9Fe?= aus\r\n Berlin\r\n\
              Date: Tue, 1 Jul 2003 10:52:37 +0200\r\n\
              Message-ID: <id1@example.com>\r\n\
              In-Reply-To: <id0@example.com>\r\n\
              References: <root@example.com>\r\n <id0@example.com>\r\n\
              List-Id: \"The List\" <The-List.example.com>\r\n\
              List-Post: <mailto:list@example.com>\r\n\
              List-Unsubscribe: <mailto:u@example.com?subject=x>,\r\n <https://example.com/u?a=1&b=2>, <http://insecure.example/>\r\n\
              List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\
              Auto-Submitted: auto-generated\r\n\
              Precedence: bulk\r\n\
              X-Priority: 1 (Highest)\r\n\
              Disposition-Notification-To: J <joerg@example.com>\r\n\
              Content-Type: Multipart/Signed; protocol=\"application/PGP-signature\"; micalg=pgp-sha256; boundary=x\r\n\
              \r\n\
              Subject: body\r\n",
        );
        assert_eq!(h.return_path.as_deref(), Some("bounce+x@news.example.com"));
        assert_eq!(h.delivered_to, ["me@example.org", "alias@example.org"]);
        assert_eq!(h.authentication_results.len(), 2);
        assert_eq!(
            h.authentication_results[0],
            "mx.example.org; dkim=pass header.d=example.com"
        );
        assert_eq!(h.from, [Address::new(Some("Jörg"), "joerg@example.com")]);
        assert_eq!(
            h.sender.map(|a| a.email).as_deref(),
            Some("robot@example.com")
        );
        assert_eq!(emails(&h.reply_to), ["list@example.com"]);
        assert_eq!(emails(&h.to), ["me@example.org", "o@example.org"]);
        assert_eq!(emails(&h.cc), ["c@example.org"]);
        assert_eq!(h.subject, "Grüße aus Berlin");
        assert_eq!(h.date, Some(1_057_049_557));
        assert_eq!(h.message_id.as_deref(), Some("id1@example.com"));
        assert_eq!(h.in_reply_to, ["id0@example.com"]);
        assert_eq!(h.references, ["root@example.com", "id0@example.com"]);
        assert_eq!(h.list_id.as_deref(), Some("the-list.example.com"));
        assert!(h.list_post && h.list_unsubscribe_one_click);
        assert_eq!(
            h.list_unsubscribe,
            [
                "mailto:u@example.com?subject=x",
                "https://example.com/u?a=1&b=2"
            ]
        );
        assert!(h.auto_submitted && h.bulk && h.high_priority);
        assert_eq!(
            emails(&h.disposition_notification_to),
            ["joerg@example.com"]
        );
        assert_eq!(h.content_type.as_deref(), Some("multipart/signed"));
        assert_eq!(
            h.content_protocol.as_deref(),
            Some("application/pgp-signature")
        );
    }

    #[test]
    fn nothing_is_invented_for_missing_fields() {
        assert_eq!(parse_headers(b""), MessageHeaders::default());
        assert_eq!(parse_headers(b"\r\nSubject: x"), MessageHeaders::default());
        assert_eq!(parse_headers(b"X-Other: 1\r\n"), MessageHeaders::default());
        let h = parse_headers(b"Auto-Submitted: no\r\nPrecedence: first-class\r\nList-Post: NO\r\nX-Priority: 3\r\nDate: soon\r\n");
        assert_eq!(h, MessageHeaders::default());
    }

    #[test]
    fn raw_8bit_headers_use_the_charset_of_the_body() {
        let h = parse_headers(b"Subject: \xf0\xd2\xc9\xd7\xc5\xd4\r\nFrom: \xf0\xc5\xd4\xd2 <p@x.ru>\r\nContent-Type: text/plain; charset=koi8-r\r\n");
        assert_eq!(h.subject, "Привет");
        assert_eq!(h.from[0].name.as_deref(), Some("Петр"));
        let h = parse_headers(b"Subject: caf\xe9\r\n");
        assert_eq!(h.subject, "café");
        let h = parse_headers("Subject: café\r\n".as_bytes());
        assert_eq!(h.subject, "café");
    }

    #[test]
    fn two_senders_are_both_visible() {
        let h = parse_headers(
            b"From: a@bank.example\r\nTo: x@x.org\r\nFrom: b@evil.example\r\nTo: y@x.org\r\n",
        );
        assert_eq!(emails(&h.from), ["a@bank.example", "b@evil.example"]);
        assert_eq!(emails(&h.to), ["x@x.org", "y@x.org"]);
    }

    #[test]
    fn a_name_in_front_of_a_comma_is_not_the_sender() {
        for from in [
            "\"Bank of Example\", <x@evil.example>",
            "PayPal, <x@evil.example>",
            "=?utf-8?Q?boss=40company.example?=, <x@evil.example>",
            "=?utf-8?B?PGJvc3NAY29tcGFueS5leGFtcGxlPg==?=,<x@evil.example>",
            // Without brackets, before and after, in a group, in a field of its own.
            "PayPal, x@evil.example",
            "=?utf-8?Q?boss=40company.example?=, x@evil.example",
            "\"boss@company.example\", x@evil.example",
            "x@evil.example, \"boss@company.example\"",
            "PayPal; x@evil.example",
            "PayPal: x@evil.example;",
            "PayPal, Service: <x@evil.example>;",
            "boss@company.example <>, x@evil.example",
            "PayPal\r\nFrom: x@evil.example",
        ] {
            let h = parse_headers(format!("From: {from}\r\n\r\n").as_bytes());
            assert_eq!(emails(&h.from), ["x@evil.example"], "{from}: {:?}", h.from);
        }
        // There is nobody else.
        let h = parse_headers(b"From: Cron Daemon\r\nTo: PayPal, <a@x.org>, root\r\n");
        assert_eq!(h.from, [Address::new(Some("Cron Daemon"), "")]);
        assert_eq!(emails(&h.to), ["a@x.org", "root"]);
    }

    #[test]
    fn nobody_is_answered_without_an_address() {
        let h = parse_headers(
            b"Reply-To: Support\r\nReply-To: \"The Team\", <t@x.org>\r\nSender: \"a@b.org\", s@x.org\r\nReturn-Path: \"x\"\r\n",
        );
        assert_eq!(emails(&h.reply_to), ["Support", "t@x.org"]);
        assert_eq!(h.sender.unwrap().email, "s@x.org");
        assert_eq!(h.return_path, None);
        let h = parse_headers(b"Reply-To: Support Team\r\n");
        assert!(h.reply_to.is_empty(), "{:?}", h.reply_to);
    }

    #[test]
    fn repeated_fields_are_merged_in_linear_time() {
        let mut raw = String::from("To: a@x.org, a@x.org\r\nCc: A <a@x.org>\r\n");
        raw.push_str("Cc: a@x.org, A <a@x.org>, b@x.org, a@x.org\r\n");
        let h = parse_headers(raw.as_bytes());
        assert_eq!(emails(&h.cc), ["a@x.org", "a@x.org", "b@x.org"]);
        assert_eq!(h.cc[0].name.as_deref(), Some("A"));

        let mut raw = String::new();
        for f in 0..12 {
            raw.push_str("To: ");
            for i in 0..10_000 {
                raw.push_str(&format!("{f:x}{i:04x}@a,"));
            }
            raw.push_str("\r\nIn-Reply-To: ");
            raw.push_str(&format!("<{f}@x>").repeat(400));
            raw.push_str("\r\n");
        }
        let took = crate::busy::busy(|| {
            let h = parse_headers(raw.as_bytes());
            assert_eq!(h.to.len(), MAX_ADDRESSES);
            assert_eq!(h.in_reply_to.len(), MAX_PARENTS);
        });
        assert!(took.as_secs() < 5, "{took:?}");
    }

    #[test]
    fn header_injection_through_encoded_words_is_harmless() {
        let h = parse_headers(
            b"Subject: =?utf-8?Q?a=0D=0ABcc:_v@x.org?=\r\nTo: =?utf-8?Q?b=0D=0A?= <t@x.org>\r\n",
        );
        assert_eq!(h.subject, "a Bcc: v@x.org");
        assert!(h.bcc.is_empty());
        assert_eq!(h.to[0].name.as_deref(), Some("b"));
    }

    #[test]
    fn autocrypt_must_match_the_sender_and_be_unique() {
        let key = "addr=a@x.org; prefer-encrypt=mutual; keydata=AAAA";
        let h = parse_headers(format!("From: A <a@X.org>\r\nAutocrypt: {key}\r\n").as_bytes());
        assert_eq!(h.autocrypt.as_deref(), Some(key));
        let h = parse_headers(format!("From: b@x.org\r\nAutocrypt: {key}\r\n").as_bytes());
        assert_eq!(h.autocrypt, None);
        let two = format!("From: a@x.org\r\nAutocrypt: {key}\r\nAutocrypt: {key}\r\n");
        assert_eq!(parse_headers(two.as_bytes()).autocrypt, None);
        let other =
            format!("From: a@x.org\r\nAutocrypt: addr=z@x.org; keydata=B\r\nAutocrypt: {key}\r\n");
        assert_eq!(
            parse_headers(other.as_bytes()).autocrypt.as_deref(),
            Some(key)
        );
        // The same domain, once in letters and once in ASCII.
        let idn = "From: a@m\u{fc}nchen.de\r\nAutocrypt: addr=a@xn--mnchen-3ya.de; keydata=B\r\n";
        assert!(parse_headers(idn.as_bytes()).autocrypt.is_some());
    }

    #[test]
    fn long_reference_chains_keep_the_root_and_the_end() {
        let refs: String = (0..1000).map(|i| format!("<{i}@x>\r\n ")).collect();
        let h = parse_headers(format!("References: {refs}\r\n").as_bytes());
        assert_eq!(h.references.len(), MAX_REFERENCES);
        assert_eq!(h.references[0], "0@x");
        assert_eq!(h.references[1], "801@x");
        assert_eq!(h.references.last().unwrap(), "999@x");
    }

    #[test]
    fn folded_unsubscribe_url_is_joined() {
        let h =
            parse_headers(b"List-Unsubscribe: <https://example.com/very/long/\r\n path?x=1>\r\n");
        assert_eq!(
            h.list_unsubscribe,
            ["https://example.com/very/long/path?x=1"]
        );
        let h = parse_headers(b"List-Unsubscribe: https://example.com/u\r\n");
        assert_eq!(h.list_unsubscribe, ["https://example.com/u"]);
        let h = parse_headers(b"List-Unsubscribe: <javascript:alert(1)>, <file:///etc/passwd>\r\n");
        assert!(h.list_unsubscribe.is_empty());
    }
}
