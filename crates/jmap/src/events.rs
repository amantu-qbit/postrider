//! Announcements as `text/event-stream` (RFC 8620, 7.3): an HTTP response that does not end.

use pr_types::{Error, Result};
use reqwest::Response;
use serde::Deserialize;
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::{Instant, timeout};

/// Announcements have a few hundred bytes.
const MAX_EVENT: usize = 1024 * 1024;
/// How often the server is asked to say something, whether there is news or not.
pub(crate) const PING: Duration = Duration::from_secs(60);
/// A server may shorten or lengthen this, within limits.
const LONGEST_PING: Duration = Duration::from_secs(900);
/// It may be this much late.
const SLACK: Duration = Duration::from_secs(30);

/// A stream that is being listened to.
pub(crate) struct Events {
    response: Response,
    parser: Parser,
    waiting: VecDeque<Event>,
    interval: Duration,
    heard: Instant,
    /// Anything has arrived at all. There are proxies that hold back a response until it is
    /// complete, which is never.
    pub gets_through: bool,
}

impl Events {
    pub fn new(response: Response) -> Self {
        Self {
            response,
            parser: Parser::default(),
            waiting: VecDeque::new(),
            interval: PING,
            heard: Instant::now(),
            gets_through: false,
        }
    }

    /// The data of the next announcement. Fails when the server has been silent for too long. Can
    /// be dropped at any time without losing anything.
    pub async fn next(&mut self) -> Result<Vec<u8>> {
        loop {
            while let Some(event) = self.waiting.pop_front() {
                match event.name.as_str() {
                    "state" => return Ok(event.data),
                    "ping" => self.set_interval(&event.data),
                    _ => {}
                }
            }
            let until = self
                .heard
                .checked_add(self.interval.saturating_add(SLACK))
                .unwrap_or(self.heard);
            let chunk = timeout(
                until.saturating_duration_since(Instant::now()),
                self.response.chunk(),
            )
            .await
            .map_err(|_| Error::timeout("The mail server has stopped announcing changes"))?
            .map_err(pr_net::http::error)?
            .ok_or_else(|| {
                Error::network("The mail server has ended the connection for announcements")
            })?;
            (self.heard, self.gets_through) = (Instant::now(), true);
            self.waiting.extend(self.parser.feed(&chunk)?);
        }
    }

    /// The server says how often it is really going to send something.
    fn set_interval(&mut self, data: &[u8]) {
        #[derive(Deserialize)]
        struct Ping {
            interval: u64,
        }
        if let Ok(ping) = serde_json::from_slice::<Ping>(data)
            && ping.interval > 0
        {
            self.interval = Duration::from_secs(ping.interval).min(LONGEST_PING);
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Event {
    name: String,
    data: Vec<u8>,
}

/// Takes the stream apart as the HTML standard says: lines that end in CR, LF or both, and an empty
/// line after each event.
#[derive(Default)]
struct Parser {
    line: Vec<u8>,
    after_cr: bool,
    event: Event,
    size: usize,
}

impl Parser {
    fn feed(&mut self, chunk: &[u8]) -> Result<Vec<Event>> {
        let mut events = Vec::new();
        for b in chunk {
            let follows_cr = std::mem::replace(&mut self.after_cr, *b == b'\r');
            match b {
                b'\n' if follows_cr => {}
                b'\r' | b'\n' => events.extend(self.end_line()),
                b => {
                    self.size = self.size.saturating_add(1);
                    if self.size > MAX_EVENT {
                        return Err(Error::protocol(
                            "The announcement of the mail server is too long",
                        ));
                    }
                    self.line.push(*b);
                }
            }
        }
        Ok(events)
    }

    fn end_line(&mut self) -> Option<Event> {
        let line = std::mem::take(&mut self.line);
        if line.is_empty() {
            self.size = 0;
            return Some(std::mem::take(&mut self.event)).filter(|e| !e.data.is_empty());
        }
        let line = line.strip_prefix("\u{feff}".as_bytes()).unwrap_or(&line);
        let colon = line.iter().position(|b| *b == b':').unwrap_or(line.len());
        let (field, value) = line.split_at_checked(colon).unwrap_or_default();
        let value = value.strip_prefix(b":").unwrap_or(value);
        let value = value.strip_prefix(b" ").unwrap_or(value);
        match field {
            b"event" => self.event.name = String::from_utf8_lossy(value).into_owned(),
            b"data" => {
                if !self.event.data.is_empty() {
                    self.event.data.push(b'\n');
                }
                self.event.data.extend_from_slice(value);
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(name: &str, data: &str) -> Event {
        Event {
            name: name.into(),
            data: data.into(),
        }
    }

    #[test]
    fn a_stream_in_any_pieces() {
        let stream = "\u{feff}event: state\r\nid: 5\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\n: comment\n\nevent:ping\ndata:x\n\n\
                      retry: 5\rdata: no name\r\revent: empty\n\nevent: state\ndata: cut off";
        let expected = [
            event("state", "{\"a\":\n1}"),
            event("ping", "x"),
            event("", "no name"),
        ];
        for size in 1..stream.len() {
            let mut parser = Parser::default();
            let events: Vec<Event> = stream
                .as_bytes()
                .chunks(size)
                .flat_map(|c| parser.feed(c).unwrap())
                .collect();
            assert_eq!(events, expected, "in pieces of {size}");
        }
    }

    #[test]
    fn an_endless_event() {
        for line in [
            &b"data: xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n"[..],
            b"xxxxxxxxxxxxxxxxxxxx",
            b"event: a\n",
        ] {
            let mut parser = Parser::default();
            assert!((0..200_000).any(|_| parser.feed(line).is_err()));
        }
    }
}
