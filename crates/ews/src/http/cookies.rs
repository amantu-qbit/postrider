//! Cookies of the one server we talk to.
//!
//! Load balancers and Exchange's own front end use them to keep a client on the server that has
//! its mailbox open. Without them a streaming subscription may not be found again.

const MAX_COOKIES: usize = 30;
const MAX_LENGTH: usize = 4096;

/// Names with their values, in the order in which the server first set them.
#[derive(Debug, Default)]
pub(super) struct Cookies(Vec<(String, String)>);

impl Cookies {
    /// Takes in a `Set-Cookie` field. Where a cookie applies is of no interest, as there is only
    /// one address.
    pub fn set(&mut self, field: &str) {
        let mut parts = field.split(';');
        let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else {
            return;
        };
        let (name, value) = (name.trim(), value.trim());
        let clean = |s: &str| s.bytes().all(|b| (0x21..0x7f).contains(&b) && b != b';');
        if name.is_empty() || name.len() + value.len() > MAX_LENGTH || !clean(name) || !clean(value)
        {
            return;
        }
        let gone = value.is_empty()
            || parts.any(|attribute| {
                let (key, value) = attribute.split_once('=').unwrap_or((attribute, ""));
                let (key, value) = (key.trim(), value.trim());
                key.eq_ignore_ascii_case("max-age") && value.parse::<i64>().is_ok_and(|n| n <= 0)
                    || key.eq_ignore_ascii_case("expires")
                        && httpdate::parse_http_date(value)
                            .is_ok_and(|when| when <= std::time::SystemTime::now())
            });
        let known = self.0.iter().position(|(known, _)| known == name);
        match (known, gone) {
            (Some(at), true) => drop(self.0.remove(at)),
            (Some(at), false) => {
                if let Some(cookie) = self.0.get_mut(at) {
                    cookie.1 = value.to_owned();
                }
            }
            (None, true) => {}
            (None, false) => {
                if self.0.len() >= MAX_COOKIES {
                    self.0.remove(0);
                }
                self.0.push((name.to_owned(), value.to_owned()));
            }
        }
    }

    /// The value for a `Cookie` field, or `None` if there is nothing to send.
    pub fn header(&self) -> Option<String> {
        let pairs: Vec<_> = self
            .0
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_replaces_and_forgets() {
        let mut cookies = Cookies::default();
        assert_eq!(cookies.header(), None);
        cookies.set(
            "X-BackEndCookie=S-1=abc==; expires=Fri, 01-Jan-2100 00:00:00 GMT; path=/EWS; HttpOnly",
        );
        cookies.set("ClientId=1; secure");
        cookies.set("ClientId=2");
        assert_eq!(
            cookies.header().unwrap(),
            "X-BackEndCookie=S-1=abc==; ClientId=2"
        );
        cookies.set("X-BackEndCookie=x; expires=Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(cookies.header().unwrap(), "ClientId=2");
        cookies.set("ClientId=2; Max-Age=0");
        assert_eq!(cookies.header(), None);
    }

    #[test]
    fn cannot_be_used_to_smuggle_or_to_fill_memory() {
        let mut cookies = Cookies::default();
        cookies.set("a=b\r\nX: y");
        cookies.set("=b");
        cookies.set("nothing");
        cookies.set(&format!("a={}", "x".repeat(MAX_LENGTH)));
        assert_eq!(cookies.header(), None);
        for n in 0..1000 {
            cookies.set(&format!("n{n}=v"));
        }
        assert_eq!(cookies.0.len(), MAX_COOKIES);
    }
}
