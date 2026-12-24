//! The authorities that can vouch for an S/MIME certificate.
//!
//! The list is Mozilla's, like that of Thunderbird: operating systems have one, too, but few of them say
//! who may be trusted for mail rather than for websites. It is part of the program, takes a millisecond to
//! read, and is only in memory while a certificate is judged. `assets/authorities.py` makes a new one.

use crate::session::Session;
use pr_crypto::smime::Roots;

/// A few lines of text about its origin, an empty one, and certificates in DER one after the other.
/// Compressed it would only be a quarter smaller, because most of it is random numbers.
static LIST: &[u8] = include_bytes!("../../assets/authorities.der");

pub(super) fn load(s: &Session) -> Roots {
    let given = &s.options.extra_roots;
    let more = if given.is_empty() {
        Vec::new()
    } else {
        pr_net::roots_from_pem(given).unwrap_or_default()
    };
    let more = more.iter().map(|c| c.as_ref());
    #[cfg(test)]
    let own = s.keys.authority.lock().unwrap().clone();
    #[cfg(test)]
    let more = more.chain(own.iter().map(Vec::as_slice));
    Roots::new(certificates(LIST).chain(more))
}

fn certificates(list: &[u8]) -> impl Iterator<Item = &[u8]> {
    let start = list
        .windows(2)
        .position(|w| w == b"\n\n")
        .map_or(list.len(), |n| n + 2);
    let mut rest = list.get(start..).unwrap_or_default();
    std::iter::from_fn(move || {
        // Each is a sequence of more than 255 and less than 65 536 bytes.
        let [0x30, 0x82, high, low, ..] = *rest else {
            return None;
        };
        let (one, more) =
            rest.split_at_checked(4 + usize::from(u16::from_be_bytes([high, low])))?;
        rest = more;
        Some(one)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_certificate_in_the_list_can_be_used() {
        let text = String::from_utf8_lossy(LIST);
        let promised: usize = text
            .split(": ")
            .nth(2)
            .and_then(|t| t.split(' ').next())
            .unwrap()
            .parse()
            .unwrap();
        assert!(promised > 50, "{promised}");
        assert_eq!(certificates(LIST).count(), promised);
        assert_eq!(Roots::new(certificates(LIST)).len(), promised);
        let length: usize = certificates(LIST).map(<[u8]>::len).sum();
        assert_eq!(
            LIST.len(),
            length + text.find("\n\n").unwrap() + 2,
            "nothing is left over"
        );
    }
}
