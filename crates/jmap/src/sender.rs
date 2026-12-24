//! Who a message is from, as far as the server has to know: the address in its `From` field and the
//! identity (RFC 8621, 6) that goes with it.

use crate::settings::Identity;
use bytes::BytesMut;
use pr_types::{Error, MessageSource, Result};
use tokio::io::AsyncReadExt;
use url::Host;

/// `From` has to be found within this much of a message.
const MAX_HEADER: usize = 256 * 1024;

/// The address in the `From` field, the first if there are several.
pub(crate) async fn sender_of(message: &dyn MessageSource) -> Result<String> {
    let mut reader = message.open().await?;
    let mut start = BytesMut::new();
    let mut looked = 0usize;
    loop {
        // The end of the header may lie across two reads.
        let new = start.get(looked.saturating_sub(3)..).unwrap_or_default();
        let is_complete = has_end(new);
        looked = start.len();
        if is_complete || looked >= MAX_HEADER || reader.read_buf(&mut start).await? == 0 {
            break;
        }
    }
    field(&start, "from")
        .and_then(|value| address_in(&value))
        .ok_or_else(|| Error::invalid("The message does not say who it is from"))
}

fn has_end(bytes: &[u8]) -> bool {
    bytes.windows(2).any(|w| w == b"\n\n") || bytes.windows(4).any(|w| w == b"\r\n\r\n")
}

/// The value of the first field with this name, on one line.
fn field(header: &[u8], name: &str) -> Option<String> {
    let mut value: Option<Vec<u8>> = None;
    for line in header.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let continues = line.starts_with(b" ") || line.starts_with(b"\t");
        if let Some(value) = &mut value {
            if !continues {
                break;
            }
            value.extend_from_slice(line);
        } else if line.is_empty() {
            break;
        } else if let Some((found, rest)) = line.split_at_checked(name.len())
            && found.eq_ignore_ascii_case(name.as_bytes())
            && let Some(rest) = rest.trim_ascii_start().strip_prefix(b":")
        {
            value = Some(rest.to_vec());
        }
    }
    value.map(|v| String::from_utf8_lossy(&v).into_owned())
}

/// The first address in a list of them: `"Ann, at work" (office) <ann@example.org>, ...`.
fn address_in(value: &str) -> Option<String> {
    let mut bare = String::new();
    let mut comments = 0usize;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => drop(chars.next()),
            '(' => comments = comments.saturating_add(1),
            ')' => comments = comments.saturating_sub(1),
            _ if comments > 0 => {}
            '"' => {
                // It can be part of an address, and then the quotes are too.
                bare.push(c);
                while let Some(c) = chars.next() {
                    bare.push(c);
                    match c {
                        '\\' => bare.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '<' => {
                bare = chars.by_ref().take_while(|c| *c != '>').collect();
                break;
            }
            ',' | ';' => break,
            _ => bare.push(c),
        }
    }
    let address: String = bare.chars().filter(|c| !c.is_whitespace()).collect();
    address.contains('@').then_some(address)
}

/// The identity that may send from an address: the one with this very address or, if there is none,
/// one for its whole domain.
pub(crate) fn choose<'a>(identities: &'a [Identity], from: &str) -> Option<&'a Identity> {
    let (local, domain) = split(from)?;
    let find = |wanted: &str| {
        let is_it = |(l, d): (&str, String)| l.eq_ignore_ascii_case(wanted) && d == domain;
        identities
            .iter()
            .find(|i| split(&i.email).is_some_and(is_it))
    };
    find(local).or_else(|| find("*"))
}

/// The two halves of an address, with the domain in the form in which DNS has it.
fn split(address: &str) -> Option<(&str, String)> {
    let (local, domain) = address.trim().rsplit_once('@')?;
    let domain =
        Host::parse(domain).map_or_else(|_| domain.to_ascii_lowercase(), |host| host.to_string());
    Some((local, domain))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    async fn from(message: &str) -> Option<String> {
        sender_of(&Bytes::copy_from_slice(message.as_bytes()))
            .await
            .ok()
    }

    #[tokio::test]
    async fn the_address_in_a_message() {
        for (value, address) in [
            ("ann@example.org", "ann@example.org"),
            ("Ann <ann@example.org>", "ann@example.org"),
            ("\"Smith, Ann <x@y>\" <ann@example.org>", "ann@example.org"),
            ("\"quo\\\"te <a@b>\" <ann@example.org>", "ann@example.org"),
            (
                "=?utf-8?q?=C3=84nn?=\r\n\t(at (work) <a@b>) <ann@example.org>",
                "ann@example.org",
            ),
            ("ann@example.org (Ann <a@b>)", "ann@example.org"),
            ("ann@example.org, bob@example.org", "ann@example.org"),
            (
                "< ann@example.org >, Bob <bob@example.org>",
                "ann@example.org",
            ),
            ("\"odd name\"@example.org", "\"oddname\"@example.org"),
        ] {
            let message = format!(
                "X-From: no@example.org\r\nFROM : {value}\r\nTo: to@example.org\r\n\r\nFrom: body@b\r\n"
            );
            assert_eq!(from(&message).await.as_deref(), Some(address), "{value}");
        }
        assert_eq!(
            from("From: ann@example.org\n\nHi").await.as_deref(),
            Some("ann@example.org")
        );
        for nothing in [
            "",
            "\r\n",
            "To: a@b\r\n\r\nFrom: x@y",
            "From: \r\n\r\n",
            "From: Ann\r\n\r\n",
            "From: (a@b",
            "From: <",
        ] {
            assert_eq!(from(nothing).await, None, "{nothing:?}");
        }
        // Not found where it could be anything.
        let long = format!("{}From: a@b\r\n\r\n", "X: y\r\n".repeat(200_000));
        assert_eq!(from(&long).await, None);
        let deep = format!("From: {}a@b\r\n\r\n", "(".repeat(100_000));
        assert_eq!(from(&deep).await, None);
    }

    #[test]
    fn the_identity_for_an_address() {
        let all: Vec<Identity> = [
            "Ann@Example.org",
            "*@example.com",
            "sales@example.com",
            "x@xn--bcher-kva.example",
            "none",
        ]
        .iter()
        .map(|e| Identity {
            id: (*e).into(),
            name: String::new(),
            email: (*e).into(),
        })
        .collect();
        let chosen = |from: &str| choose(&all, from).map(|i| i.id.as_str());
        assert_eq!(chosen("ann@example.ORG"), Some("Ann@Example.org"));
        assert_eq!(chosen("sales@example.com"), Some("sales@example.com"));
        assert_eq!(chosen("anything@example.com"), Some("*@example.com"));
        assert_eq!(chosen("x@bücher.example"), Some("x@xn--bcher-kva.example"));
        for unknown in [
            "bob@example.org",
            "a@sub.example.com",
            "none",
            "*@example.org",
            "",
        ] {
            assert_eq!(chosen(unknown), None, "{unknown}");
        }
    }
}
