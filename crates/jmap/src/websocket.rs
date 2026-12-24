//! A WebSocket connection (RFC 6455) for the announcements of the server (RFC 8887). Only what is
//! needed for that: small messages in text, no extensions.

use aws_lc_rs::{digest, rand};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pr_net::{Conn, NetContext};
use pr_types::{Error, ErrorKind, Result, TlsMode};
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::time::Duration;
use tokio::time::Instant;
use url::{Position, Url};

/// After this long without a word the server is asked whether it is still there. Routers forget
/// connections that are silent for a few minutes.
const QUIET: Duration = Duration::from_secs(60);
/// It has this long to answer.
const PONG_WITHIN: Duration = Duration::from_secs(20);
/// Announcements have a few hundred bytes.
const MAX_MESSAGE: usize = 1024 * 1024;
const MAX_LINE: usize = 16 * 1024;
const MAX_FIELDS: usize = 200;
/// What RFC 6455 has everybody add to the key.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

const CONTINUATION: u8 = 0;
const TEXT: u8 = 1;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

pub(crate) struct WebSocket {
    conn: Conn,
    /// What has arrived of a message that comes in several frames.
    partial: Option<Vec<u8>>,
    heard: Instant,
    asked: bool,
}

impl WebSocket {
    /// Connects and signs in. Fails with `Auth` if the credential is not accepted.
    pub async fn open(net: &NetContext, url: &Url, credential: &HeaderValue) -> Result<Self> {
        let (tls, port) = match url.scheme() {
            "wss" | "https" => (TlsMode::Implicit, 443),
            _ => (TlsMode::None, 80),
        };
        let host = url
            .host_str()
            .ok_or_else(|| Error::protocol("The address for announcements has no host"))?;
        // An IPv6 address in brackets is one for URLs only.
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let mut conn = net.connect(bare, url.port().unwrap_or(port), tls).await?;
        let key = BASE64.encode(random::<16>()?);
        let start = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Protocol: jmap\r\nAuthorization: ",
            &url[Position::BeforePath..Position::AfterQuery],
            &url[Position::BeforeHost..Position::AfterPort],
        );
        conn.send_secret(&[start.as_bytes(), credential.as_bytes(), b"\r\n\r\n"])
            .await?;

        let (status, headers) = read_head(&mut conn).await?;
        if status != StatusCode::SWITCHING_PROTOCOLS {
            return Err(match status.is_success() {
                true => Error::unsupported(
                    "The mail server does not speak WebSocket at the address it gave",
                ),
                false => pr_net::http::status_error(status, &headers),
            });
        }
        let value = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .trim()
        };
        if value("sec-websocket-accept") != accept(&key)
            || !value("sec-websocket-protocol").eq_ignore_ascii_case("jmap")
        {
            return Err(Error::unsupported(
                "The mail server does not speak JMAP over WebSocket at the address it gave",
            ));
        }
        Ok(Self {
            conn,
            partial: None,
            heard: Instant::now(),
            asked: false,
        })
    }

    pub async fn send(&mut self, text: &[u8]) -> Result<()> {
        self.queue(TEXT, text)?;
        self.conn.flush().await
    }

    /// The next message. Sees to it that the server is still there, and fails if it is not. Can be
    /// dropped at any time without losing anything.
    pub async fn next(&mut self) -> Result<Vec<u8>> {
        loop {
            while let Some(frame) = Frame::read(self.conn.buffer())? {
                let payload = self
                    .conn
                    .buffer()
                    .get(frame.payload.clone())
                    .unwrap_or_default()
                    .to_vec();
                self.conn.consume(frame.payload.end);
                if let Some(message) = self.take(&frame, payload)? {
                    return Ok(message);
                }
            }
            // The answer to a ping, or what a dropped call has left behind.
            self.conn.flush().await?;
            let patience = if self.asked { PONG_WITHIN } else { QUIET };
            let until = self.heard.checked_add(patience).unwrap_or(self.heard);
            match self
                .conn
                .fill_within(MAX_MESSAGE, until.saturating_duration_since(Instant::now()))
                .await
            {
                Ok(_) => (self.heard, self.asked) = (Instant::now(), false),
                Err(e) if e.kind == ErrorKind::Timeout && !self.asked => {
                    self.queue(PING, b"")?;
                    (self.heard, self.asked) = (Instant::now(), true);
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn take(&mut self, frame: &Frame, payload: Vec<u8>) -> Result<Option<Vec<u8>>> {
        match frame.opcode {
            CLOSE => {
                return Err(Error::network(
                    "The mail server has ended the connection for announcements",
                ));
            }
            PING => self.queue(PONG, &payload)?,
            PONG => {}
            TEXT | CONTINUATION => {
                let mut message = match (frame.opcode, self.partial.take()) {
                    (TEXT, None) => Vec::new(),
                    (CONTINUATION, Some(partial)) => partial,
                    _ => return Err(broken()),
                };
                if payload.len() > MAX_MESSAGE.saturating_sub(message.len()) {
                    return Err(broken());
                }
                message.extend(payload);
                if frame.is_last {
                    return Ok(Some(message));
                }
                self.partial = Some(message);
            }
            _ => return Err(broken()),
        }
        Ok(None)
    }

    /// Frames of a client are masked, so that nobody can make it send bytes of their choice.
    fn queue(&mut self, opcode: u8, payload: &[u8]) -> Result<()> {
        let mask = random::<4>()?;
        let mut frame = vec![0x80 | opcode];
        match (u8::try_from(payload.len()), u16::try_from(payload.len())) {
            (Ok(n), _) if n < 126 => frame.push(0x80 | n),
            (_, Ok(n)) => {
                frame.push(0x80 | 126);
                frame.extend(n.to_be_bytes());
            }
            _ => {
                frame.push(0x80 | 127);
                frame.extend((payload.len() as u64).to_be_bytes());
            }
        }
        frame.extend(mask);
        frame.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
        self.conn.queue(&frame);
        Ok(())
    }
}

fn broken() -> Error {
    Error::protocol("The mail server does not keep to the rules of WebSocket")
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    rand::fill(&mut bytes).map_err(|_| Error::crypto("There are no random numbers"))?;
    Ok(bytes)
}

/// What a server that has understood the request answers to this key.
fn accept(key: &str) -> String {
    let hash = digest::digest(
        &digest::SHA1_FOR_LEGACY_USE_ONLY,
        format!("{key}{GUID}").as_bytes(),
    );
    BASE64.encode(hash.as_ref())
}

/// The status line and the fields of an HTTP response.
async fn read_head(conn: &mut Conn) -> Result<(StatusCode, HeaderMap)> {
    let wrong =
        || Error::protocol("The mail server does not speak HTTP at the address for announcements");
    let line = conn.read_line(MAX_LINE).await?;
    let mut words = line.split(|b| *b == b' ');
    let version = words.next().unwrap_or_default();
    let status = words
        .next()
        .and_then(|code| StatusCode::from_bytes(code).ok());
    let (true, Some(status)) = (version.starts_with(b"HTTP/1."), status) else {
        return Err(wrong());
    };
    let mut headers = HeaderMap::new();
    for _ in 0..MAX_FIELDS {
        let line = conn.read_line(MAX_LINE).await?;
        if line.is_empty() {
            return Ok((status, headers));
        }
        let Some(colon) = line.iter().position(|b| *b == b':') else {
            return Err(wrong());
        };
        let (name, value) = line.split_at_checked(colon).unwrap_or_default();
        let value = value.get(1..).unwrap_or_default().trim_ascii();
        if let (Ok(name), Ok(value)) =
            (HeaderName::from_bytes(name), HeaderValue::from_bytes(value))
        {
            headers.append(name, value);
        }
    }
    Err(wrong())
}

/// The beginning of a frame, and where in the data the rest is.
#[derive(Debug, PartialEq, Eq)]
struct Frame {
    is_last: bool,
    opcode: u8,
    payload: std::ops::Range<usize>,
}

impl Frame {
    /// The frame at the beginning of `data`, `None` if it is not there completely.
    fn read(data: &[u8]) -> Result<Option<Self>> {
        let [first, second, rest @ ..] = data else {
            return Ok(None);
        };
        let (is_last, opcode) = (first & 0x80 != 0, first & 0x0f);
        // Bits for extensions we have not agreed on, or a mask, which only clients use.
        if first & 0x70 != 0 || second & 0x80 != 0 {
            return Err(broken());
        }
        let short = usize::from(second & 0x7f);
        let (start, len) = match (short, rest) {
            (126, [a, b, ..]) => (4, usize::from(u16::from_be_bytes([*a, *b]))),
            (127, [a, b, c, d, e, f, g, h, ..]) => {
                let len = u64::from_be_bytes([*a, *b, *c, *d, *e, *f, *g, *h]);
                (10, usize::try_from(len).unwrap_or(usize::MAX))
            }
            (126 | 127, _) => return Ok(None),
            (len, _) => (2, len),
        };
        // Control frames are short and in one piece.
        if opcode >= CLOSE && (short > 125 || !is_last) {
            return Err(broken());
        }
        if len > MAX_MESSAGE {
            return Err(broken());
        }
        let end = start + len;
        Ok((data.len() >= end).then_some(Self {
            is_last,
            opcode,
            payload: start..end,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    fn pair() -> (WebSocket, DuplexStream) {
        let (ours, theirs) = tokio::io::duplex(4 * 1024 * 1024);
        let conn = Conn::local(ours);
        (
            WebSocket {
                conn,
                partial: None,
                heard: Instant::now(),
                asked: false,
            },
            theirs,
        )
    }

    /// A frame as a server sends it.
    fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![first];
        match payload.len() {
            n @ 0..126 => out.push(n as u8),
            n @ 126..65536 => out.extend([&[126][..], &(n as u16).to_be_bytes()].concat()),
            n => out.extend([&[127][..], &(n as u64).to_be_bytes()].concat()),
        }
        out.extend(payload);
        out
    }

    /// Reads a frame of the client and takes the mask off.
    async fn received(from: &mut DuplexStream) -> (u8, Vec<u8>) {
        let first = from.read_u8().await.unwrap();
        let len = match from.read_u8().await.unwrap() & 0x7f {
            126 => usize::from(from.read_u16().await.unwrap()),
            127 => from.read_u64().await.unwrap() as usize,
            n => usize::from(n),
        };
        let mut mask = [0; 4];
        from.read_exact(&mut mask).await.unwrap();
        let mut payload = vec![0; len];
        from.read_exact(&mut payload).await.unwrap();
        payload
            .iter_mut()
            .zip(mask.iter().cycle())
            .for_each(|(b, m)| *b ^= m);
        (first, payload)
    }

    #[test]
    fn the_example_of_the_rfc() {
        assert_eq!(
            accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn messages_in_both_directions() {
        let (mut ws, mut server) = pair();
        for len in [0, 1, 125, 126, 65_535, 65_536, 200_000] {
            let text = vec![b'x'; len];
            ws.send(&text).await.unwrap();
            assert_eq!(received(&mut server).await, (0x81, text.clone()));
            server.write_all(&frame(0x81, &text)).await.unwrap();
            assert_eq!(ws.next().await.unwrap(), text);
        }
        // In pieces, with a ping in between.
        for piece in [
            frame(0x01, b"ab"),
            frame(0x89, b"!"),
            frame(0x00, b""),
            frame(0x80, b"cd"),
            frame(0x81, b"e"),
        ] {
            server.write_all(&piece).await.unwrap();
        }
        assert_eq!(ws.next().await.unwrap(), b"abcd");
        assert_eq!(ws.next().await.unwrap(), b"e");
        assert!(
            tokio::time::timeout(Duration::from_millis(20), ws.next())
                .await
                .is_err()
        );
        assert_eq!(received(&mut server).await, (0x8a, b"!".to_vec()));
    }

    /// Byte by byte, and with the future dropped after each.
    #[tokio::test(start_paused = true)]
    async fn nothing_is_lost_when_waiting_is_given_up() {
        let (mut ws, mut server) = pair();
        let mut got = Vec::new();
        let stream = [
            frame(0x81, &[b'a'; 300]),
            frame(0x01, b"b"),
            frame(0x89, b"p"),
            frame(0x80, b"c"),
        ]
        .concat();
        for byte in stream {
            server.write_u8(byte).await.unwrap();
            if let Ok(message) = tokio::time::timeout(Duration::from_millis(1), ws.next()).await {
                got.push(message.unwrap());
            }
        }
        assert_eq!(got, [vec![b'a'; 300], b"bc".to_vec()]);
        assert_eq!(received(&mut server).await, (0x8a, b"p".to_vec()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dead_connection_is_noticed() {
        let (mut ws, mut server) = pair();
        let start = Instant::now();
        let answering = async {
            // One ping is answered, the next one is not.
            assert_eq!(received(&mut server).await, (0x89, Vec::new()));
            assert_eq!(start.elapsed().as_secs(), 60);
            server.write_all(&frame(0x8a, b"")).await.unwrap();
            assert_eq!(received(&mut server).await.0, 0x89);
            std::future::pending::<()>().await
        };
        tokio::select! {
            error = ws.next() => assert_eq!(error.unwrap_err().kind, ErrorKind::Timeout),
            () = answering => {}
        }
        assert_eq!(start.elapsed().as_secs(), 60 + 60 + 20);
    }

    #[tokio::test]
    async fn against_the_rules() {
        let mut too_long = vec![0x81, 127];
        too_long.extend(u64::MAX.to_be_bytes());
        let cases = [
            ("close", frame(0x88, &[3, 232])),
            ("masked", vec![0x81, 0x80, 1, 2, 3, 4]),
            ("compressed", frame(0xc1, b"x")),
            ("binary", frame(0x82, b"x")),
            ("unknown", frame(0x83, b"x")),
            ("continues nothing", frame(0x80, b"x")),
            (
                "begins twice",
                [frame(0x01, b"x"), frame(0x81, b"y")].concat(),
            ),
            ("long ping", frame(0x89, &[0; 126])),
            ("ping in pieces", frame(0x09, b"")),
            ("too long", too_long),
            ("endless", frame(0x00, &[b'x'; 60_000]).repeat(20)),
        ];
        for (name, data) in cases {
            let (mut ws, mut server) = pair();
            if name == "endless" {
                server.write_all(&frame(0x01, b"")).await.unwrap();
            }
            server.write_all(&data).await.unwrap();
            let error = ws.next().await.expect_err(name);
            assert!(
                matches!(error.kind, ErrorKind::Protocol | ErrorKind::Network),
                "{name}: {error}"
            );
        }
    }
}
