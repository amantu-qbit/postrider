//! The first part of a response.

use pr_types::{Error, Result};
use std::time::{Duration, SystemTime};

/// Largest head. IIS allows 16 KB, some proxies add a lot.
pub(super) const MAX_HEAD: usize = 64 * 1024;
const MAX_FIELDS: usize = 200;
/// No server asks for more than this in earnest.
const MAX_WAIT: Duration = Duration::from_secs(24 * 3600);

/// Status and header fields of a response.
#[derive(Debug, Clone)]
pub(crate) struct Head {
    pub status: u16,
    /// Names in lower case.
    fields: Vec<(String, String)>,
    /// HTTP/1.0, where connections close unless agreed otherwise.
    old: bool,
}

/// How the end of the body is recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Framing {
    Counted(u64),
    Chunked,
    UntilClosed,
}

impl Head {
    /// Parses the head at the start of `input`. Returns it with its length, or `None` if it is
    /// not complete yet.
    pub fn parse(input: &[u8]) -> Result<Option<(Self, usize)>> {
        let mut fields = [httparse::EMPTY_HEADER; MAX_FIELDS];
        let mut parsed = httparse::Response::new(&mut fields);
        let length = match parsed.parse(input) {
            Ok(httparse::Status::Complete(length)) => length,
            Ok(httparse::Status::Partial) => return Ok(None),
            Err(_) => return Err(Error::protocol("The server did not answer with HTTP")),
        };
        let head = Self {
            status: parsed.code.unwrap_or_default(),
            fields: parsed
                .headers
                .iter()
                .map(|field| {
                    let value = String::from_utf8_lossy(field.value);
                    (field.name.to_ascii_lowercase(), value.trim().to_owned())
                })
                .collect(),
            old: parsed.version == Some(0),
        };
        Ok(Some((head, length)))
    }

    /// All values of a field. `name` in lower case.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.fields
            .iter()
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The first value of a field.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Whether a field that is a list contains `item`.
    fn lists(&self, name: &str, item: &str) -> bool {
        self.all(name)
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case(item))
    }

    /// The server keeps the connection open after this response.
    pub(super) fn keeps_open(&self) -> bool {
        if self.old {
            self.lists("connection", "keep-alive")
        } else {
            !self.lists("connection", "close")
        }
    }

    pub(super) fn is_gzip(&self) -> bool {
        self.lists("content-encoding", "gzip") || self.lists("content-encoding", "x-gzip")
    }

    /// Whether the connection can be used again, and how to find the end of the body.
    pub(super) fn framing(&self) -> Result<Framing> {
        let damaged = || Error::protocol("The server sent a damaged response");
        if matches!(self.status, 100..=199 | 204 | 304) {
            return Ok(Framing::Counted(0));
        }
        if let Some(coding) = self.all("transfer-encoding").last() {
            // With anything but "chunked" at the end, the end of the connection is the end.
            let last = coding.rsplit(',').next().unwrap_or_default().trim();
            return Ok(if last.eq_ignore_ascii_case("chunked") {
                Framing::Chunked
            } else {
                Framing::UntilClosed
            });
        }
        let mut lengths = self
            .all("content-length")
            .flat_map(|v| v.split(','))
            .map(str::trim);
        let Some(first) = lengths.next() else {
            return Ok(Framing::UntilClosed);
        };
        if !first.bytes().all(|b| b.is_ascii_digit()) || lengths.any(|other| other != first) {
            return Err(damaged());
        }
        first.parse().map(Framing::Counted).map_err(|_| damaged())
    }

    /// How long the server wants to be left alone.
    pub fn retry_after(&self) -> Option<Duration> {
        let value = self.get("retry-after")?;
        let wait = match value.parse::<u64>() {
            Ok(seconds) => Duration::from_secs(seconds),
            Err(_) => httpdate::parse_http_date(value)
                .ok()?
                .duration_since(SystemTime::now())
                .unwrap_or_default(),
        };
        Some(wait.min(MAX_WAIT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(text: &str) -> Head {
        let text = text.replace('\n', "\r\n") + "\r\n\r\n";
        let (head, length) = Head::parse(text.as_bytes()).unwrap().unwrap();
        assert_eq!(length, text.len());
        head
    }

    #[test]
    fn finds_the_end_of_the_body() {
        for (fields, framing) in [
            ("200 OK\nContent-Length: 12", Framing::Counted(12)),
            ("200 OK\nContent-Length: 12, 12", Framing::Counted(12)),
            ("204 x\nContent-Length: 12", Framing::Counted(0)),
            (
                "200 OK\nTransfer-Encoding: chunked\nContent-Length: 12",
                Framing::Chunked,
            ),
            ("200 OK\nTransfer-Encoding: gzip, Chunked", Framing::Chunked),
            ("200 OK\nTransfer-Encoding: identity", Framing::UntilClosed),
            ("200 OK", Framing::UntilClosed),
        ] {
            assert_eq!(
                head(&format!("HTTP/1.1 {fields}")).framing().unwrap(),
                framing,
                "{fields}"
            );
        }
        for bad in ["-1", "+1", "", "0x10", "99999999999999999999", "1, 2"] {
            let head = head(&format!("HTTP/1.1 200 OK\nContent-Length: {bad}"));
            assert!(head.framing().is_err(), "{bad}");
        }
    }

    #[test]
    fn knows_whether_the_connection_stays_open() {
        assert!(head("HTTP/1.1 200 OK").keeps_open());
        assert!(!head("HTTP/1.1 200 OK\nConnection: Foo, Close").keeps_open());
        assert!(!head("HTTP/1.0 200 OK").keeps_open());
        assert!(head("HTTP/1.0 200 OK\nConnection: keep-alive").keeps_open());
    }

    #[test]
    fn reads_when_to_come_back() {
        let wait = |v: &str| head(&format!("HTTP/1.1 503 x\nRetry-After: {v}")).retry_after();
        assert_eq!(wait("30"), Some(Duration::from_secs(30)));
        assert_eq!(wait("99999999999"), Some(MAX_WAIT));
        assert_eq!(wait("Wed, 21 Oct 2015 07:28:00 GMT"), Some(Duration::ZERO));
        assert_eq!(wait("soon"), None);
    }

    #[test]
    fn waits_for_the_rest_and_refuses_nonsense() {
        assert!(
            Head::parse(b"HTTP/1.1 200 OK\r\nA: b\r\n")
                .unwrap()
                .is_none()
        );
        assert!(Head::parse(b"220 smtp.example.org ESMTP\r\n\r\n").is_err());
    }
}
