//! The envelope in the form for the wire.

use pr_mime::wire_address;
use pr_types::{Envelope, Error, Result};
use std::collections::HashSet;

/// Longer than any address that works, and short enough for every server's command line.
const MAX_ADDRESS: usize = 512;

/// Who sends what to whom.
#[derive(Clone)]
pub(crate) struct Order {
    /// Empty for messages nobody should answer automatically, such as read receipts.
    pub sender: String,
    pub recipients: Vec<Recipient>,
    /// An address has letters outside ASCII before the `@`.
    pub utf8: bool,
    pub require_tls: bool,
}

#[derive(Clone)]
pub(crate) struct Recipient {
    /// As the caller wrote it.
    pub given: String,
    pub wire: String,
}

impl Order {
    /// Brings the addresses into the form servers expect and refuses what could be taken for
    /// another command.
    pub fn new(envelope: &Envelope) -> Result<Self> {
        let sender = match envelope.mail_from.trim() {
            "" | "<>" => String::new(),
            address => address_for_wire(address)?,
        };
        let mut seen = HashSet::new();
        let mut recipients = Vec::new();
        for given in &envelope.rcpt_to {
            let wire = address_for_wire(given)?;
            // Somebody in both To and Cc would get the message twice from some servers.
            if seen.insert(wire.clone()) {
                recipients.push(Recipient {
                    given: given.clone(),
                    wire,
                });
            }
        }
        if recipients.is_empty() {
            return Err(Error::invalid("The message has no recipients"));
        }
        let utf8 = !sender.is_ascii() || recipients.iter().any(|r| !r.wire.is_ascii());
        Ok(Self {
            sender,
            recipients,
            utf8,
            require_tls: envelope.require_tls,
        })
    }
}

fn address_for_wire(address: &str) -> Result<String> {
    let wire = wire_address(address, true)?;
    // `wire_address` leaves no control characters. Checked again because everything depends on it.
    if wire.len() > MAX_ADDRESS || wire.contains(|c: char| c.is_control()) {
        return Err(Error::invalid("This is not a valid email address"));
    }
    Ok(wire)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;

    fn order(from: &str, to: &[&str]) -> Result<Order> {
        Order::new(&Envelope {
            mail_from: from.to_owned(),
            rcpt_to: to.iter().map(|t| (*t).to_owned()).collect(),
            require_tls: false,
        })
    }

    fn wire(to: &[&str]) -> Vec<String> {
        let order = order("a@example.org", to).unwrap();
        order.recipients.into_iter().map(|r| r.wire).collect()
    }

    #[test]
    fn addresses_get_the_form_for_the_wire() {
        assert_eq!(
            wire(&[
                "bob@example.org",
                " carol@Bücher.example ",
                "john doe@example.org",
                "\"already quoted\"@example.org",
                "a@[192.0.2.1]",
            ]),
            [
                "bob@example.org",
                "carol@xn--bcher-kva.example",
                "\"john doe\"@example.org",
                "\"already quoted\"@example.org",
                "a@[192.0.2.1]",
            ]
        );
        assert!(!order("a@example.org", &["x@bücher.example"]).unwrap().utf8);
        assert!(
            order("a@example.org", &["jürgen@example.org"])
                .unwrap()
                .utf8
        );
        assert!(
            order("jürgen@example.org", &["a@example.org"])
                .unwrap()
                .utf8
        );
        assert_eq!(order("", &["a@example.org"]).unwrap().sender, "");
        assert_eq!(order("<>", &["a@example.org"]).unwrap().sender, "");
    }

    #[test]
    fn everybody_gets_it_once() {
        assert_eq!(
            wire(&[
                "a@example.org",
                "b@example.org",
                "a@EXAMPLE.org",
                "A@example.org"
            ]),
            ["a@example.org", "b@example.org", "A@example.org"],
            "only the server knows whether A and a are the same person"
        );
    }

    #[test]
    fn nothing_breaks_out_of_the_command() {
        for bad in [
            "a@example.org>\r\nRCPT TO:<b@example.org",
            "a@example.org\nDATA",
            "a\r\n@example.org",
            "\"a\r\nb\"@example.org",
            "a@example.org> SIZE=1",
            "a@exam ple.org",
            "a@\u{2028}example.org",
            "a@[1.2.3.4]\r\n",
            "a@[1.2.3.4>]",
            "no at sign",
            "@example.org",
            "a@",
            "a\0@example.org",
        ] {
            for order in [
                order("x@example.org", &[bad]),
                order(bad, &["x@example.org"]),
            ] {
                let order = match order {
                    Err(e) => {
                        assert_eq!(e.kind, ErrorKind::Invalid, "{bad:?}");
                        continue;
                    }
                    Ok(order) => order,
                };
                for wire in [&order.sender, &order.recipients[0].wire] {
                    let (local, domain) = wire.rsplit_once('@').unwrap();
                    let outside_quotes = if local.starts_with('"') { domain } else { wire };
                    assert!(
                        !outside_quotes.contains(['<', '>', ' '])
                            && !wire.contains(char::is_control),
                        "{bad:?} became {wire:?}"
                    );
                }
            }
        }
        let long = format!("{}@example.org", "x".repeat(600));
        assert_eq!(order("", &[&long]).err().unwrap().kind, ErrorKind::Invalid);
        assert_eq!(
            order("a@example.org", &[]).err().unwrap().kind,
            ErrorKind::Invalid
        );
    }

    #[test]
    fn errors_do_not_repeat_the_address() {
        let e = order("", &["very secret\0@example.org"]).err().unwrap();
        assert!(!e.message.contains("secret"));
    }
}
