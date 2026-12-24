//! Proxies: SOCKS5 (RFC 1928) with user name and password (RFC 1929), and HTTP `CONNECT`
//! (RFC 9110, 9.3.6) with Basic authentication.

use crate::host::Host;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use pr_types::{Error, Result, api::ProxyKind};
use secrecy::{ExposeSecret, SecretString};
use std::{fmt, net::IpAddr};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

/// A proxy that all connections go through, except those to this machine.
///
/// Server names are sent to the proxy and never looked up here, so it works with Tor and does not
/// tell the local network which mail servers are used.
#[derive(Clone)]
pub struct Proxy {
    pub(crate) kind: ProxyKind,
    pub(crate) host: Host,
    pub(crate) port: u16,
    pub(crate) login: Option<(String, SecretString)>,
}

impl Proxy {
    /// A proxy that lets everyone in. Takes the values of
    /// [`ProxySettings`](pr_types::api::ProxySettings).
    pub fn new(kind: ProxyKind, host: &str, port: u16) -> Result<Self> {
        if port == 0 {
            return Err(Error::invalid("0 is not a valid port"));
        }
        Ok(Self {
            kind,
            host: Host::parse(host)?,
            port,
            login: None,
        })
    }

    /// Signs in to the proxy. Both kinds send the password as it is, so this only makes sense for a
    /// proxy on this machine or in a trusted network.
    pub fn with_login(mut self, username: &str, password: SecretString) -> Result<Self> {
        let secret = password.expose_secret();
        match self.kind {
            ProxyKind::Socks5 => {
                if [username, secret]
                    .iter()
                    .any(|part| part.is_empty() || part.len() > 255)
                {
                    return Err(Error::invalid(
                        "The user name and password of a proxy must have between 1 and 255 bytes",
                    ));
                }
            }
            // The first colon ends the user name.
            ProxyKind::Http => {
                if username.contains(':')
                    || [username, secret]
                        .iter()
                        .any(|part| part.contains(char::is_control))
                {
                    return Err(Error::invalid(
                        "The user name or password contains a character that cannot be sent to the proxy",
                    ));
                }
            }
        }
        self.login = Some((username.to_owned(), password));
        Ok(self)
    }
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proxy")
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("login", &self.login.is_some())
            .finish()
    }
}

/// Asks the proxy at the other end of `io` to connect to `host`. Afterwards `io` leads there, and
/// nothing the server sent has been read.
pub(crate) async fn connect<S>(io: &mut S, proxy: &Proxy, host: &Host, port: u16) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    match proxy.kind {
        ProxyKind::Socks5 => socks5(io, proxy, host, port).await,
        ProxyKind::Http => http(io, proxy, host, port).await,
    }
}

/// A proxy explains a refusal with a page, which is not read. The head is a few hundred bytes.
const MAX_HEAD: usize = 16 * 1024;

async fn http<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut S,
    proxy: &Proxy,
    host: &Host,
    port: u16,
) -> Result<()> {
    let target = match host {
        Host::Ip(IpAddr::V6(ip)) => format!("[{ip}]:{port}"),
        host => format!("{host}:{port}"),
    };
    let mut request = Zeroizing::new(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n"));
    if let Some((username, password)) = &proxy.login {
        let login = Zeroizing::new(format!("{username}:{}", password.expose_secret()));
        let login = Zeroizing::new(BASE64_STANDARD.encode(login.as_bytes()));
        request.reserve_exact(login.len() + 64);
        for part in ["Proxy-Authorization: Basic ", &login, "\r\n"] {
            request.push_str(part);
        }
    }
    request.push_str("\r\n");
    io.write_all(request.as_bytes()).await.map_err(lost)?;
    io.flush().await.map_err(lost)?;

    // One byte at a time: what follows the head may be the greeting of the server.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && !head.ends_with(b"\n\n") {
        if head.len() >= MAX_HEAD {
            return Err(Error::network(
                "The proxy sent an answer that makes no sense",
            ));
        }
        head.push(io.read_u8().await.map_err(lost)?);
    }
    let answer = || Error::network("The proxy does not speak HTTP");
    let line = head.split(|b| *b == b'\n').next().unwrap_or_default();
    let line = std::str::from_utf8(line).map_err(|_| answer())?;
    let status = line
        .strip_prefix("HTTP/1.")
        .and_then(|l| l.split_whitespace().nth(1))
        .ok_or_else(answer)?;
    match status.parse::<u16>().map_err(|_| answer())? {
        200..=299 => Ok(()),
        // Not ErrorKind::Auth: the engine would ask for the password of the mailbox.
        407 if proxy.login.is_none() => Err(Error::network(
            "The proxy asks for a user name and password",
        )),
        407 => Err(Error::network(
            "The proxy did not accept the user name or password",
        )),
        // Many only let web traffic through, which is port 443.
        403 | 405 => Err(Error::network(format!(
            "The proxy does not allow connections to {host} on port {port}"
        ))),
        500..=599 => Err(Error::network(format!(
            "{host} could not be reached (reported by the proxy)"
        ))),
        other => Err(Error::network(format!(
            "The proxy refused to connect to {host} (status {other})"
        ))),
    }
}

const VERSION: u8 = 5;
const NO_LOGIN: u8 = 0;
const PASSWORD: u8 = 2;

async fn socks5<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut S,
    proxy: &Proxy,
    host: &Host,
    port: u16,
) -> Result<()> {
    let methods: &[u8] = if proxy.login.is_some() {
        &[NO_LOGIN, PASSWORD]
    } else {
        &[NO_LOGIN]
    };
    let mut hello = vec![VERSION, methods.len() as u8];
    hello.extend_from_slice(methods);
    io.write_all(&hello).await.map_err(lost)?;
    io.flush().await.map_err(lost)?;

    let mut reply = [0; 2];
    io.read_exact(&mut reply).await.map_err(lost)?;
    match (reply, &proxy.login) {
        ([VERSION, NO_LOGIN], _) => {}
        ([VERSION, PASSWORD], Some((username, password))) => {
            let mut login = Zeroizing::new(Vec::with_capacity(3 + 255 + 255));
            login.push(1);
            for part in [username.as_str(), password.expose_secret()] {
                login.push(
                    u8::try_from(part.len())
                        .map_err(|_| Error::internal("proxy login too long"))?,
                );
                login.extend_from_slice(part.as_bytes());
            }
            io.write_all(&login).await.map_err(lost)?;
            io.flush().await.map_err(lost)?;
            let mut reply = [0; 2];
            io.read_exact(&mut reply).await.map_err(lost)?;
            if reply[1] != 0 {
                return Err(Error::network(
                    "The proxy did not accept the user name or password",
                ));
            }
        }
        ([VERSION, _], None) => {
            return Err(Error::network(
                "The proxy asks for a user name and password",
            ));
        }
        ([VERSION, _], Some(_)) => {
            return Err(Error::network(
                "The proxy offers no way to sign in that is supported",
            ));
        }
        _ => return Err(Error::network("The proxy does not speak SOCKS5")),
    }

    let mut request = vec![VERSION, 1, 0];
    match host {
        Host::Ip(IpAddr::V4(ip)) => {
            request.push(1);
            request.extend_from_slice(&ip.octets());
        }
        Host::Ip(IpAddr::V6(ip)) => {
            request.push(4);
            request.extend_from_slice(&ip.octets());
        }
        Host::Name(name) => {
            request.push(3);
            request.push(
                u8::try_from(name.len())
                    .map_err(|_| Error::invalid("The server name is too long"))?,
            );
            request.extend_from_slice(name.as_bytes());
        }
    }
    request.extend_from_slice(&port.to_be_bytes());
    io.write_all(&request).await.map_err(lost)?;
    io.flush().await.map_err(lost)?;

    let mut reply = [0; 4];
    io.read_exact(&mut reply).await.map_err(lost)?;
    let [version, status, _, kind] = reply;
    if version != VERSION {
        return Err(Error::network("The proxy does not speak SOCKS5"));
    }
    if status != 0 {
        return Err(Error::network(format!(
            "{} (reported by the proxy)",
            refusal(status, host, port)
        )));
    }
    // The address the proxy uses on its side. Of no interest, but it has to be read to the last
    // byte, because the server's first bytes follow right after it.
    let len = match kind {
        1 => 4,
        4 => 16,
        3 => usize::from(io.read_u8().await.map_err(lost)?),
        _ => {
            return Err(Error::network(
                "The proxy sent an answer that makes no sense",
            ));
        }
    };
    let mut address = [0; 255 + 2];
    let address = address
        .get_mut(..len + 2)
        .ok_or_else(|| Error::internal("proxy address length"))?;
    io.read_exact(address).await.map_err(lost)?;
    Ok(())
}

fn refusal(status: u8, host: &Host, port: u16) -> String {
    match status {
        2 => format!("The proxy does not allow connections to {host} on port {port}"),
        3 => format!("There is no route to the network of {host}"),
        4 | 0xf0 | 0xf2 | 0xf3 => format!("{host} could not be reached"),
        5 => format!("{host} refused the connection on port {port}"),
        6 => format!("{host} did not answer"),
        _ => format!("The connection to {host} failed"),
    }
}

fn lost(e: std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof => Error::network("The proxy closed the connection"),
        _ => Error::network("The connection to the proxy was lost"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    /// Plays the proxy: expects each of the client's messages and answers it.
    async fn run(
        proxy: Proxy,
        host: &str,
        script: &[(&[u8], &[u8])],
        after: &[u8],
    ) -> Result<Vec<u8>> {
        let (mut client, mut server) = duplex(4096);
        let script: Vec<(Vec<u8>, Vec<u8>)> = script
            .iter()
            .map(|(a, b)| (a.to_vec(), b.to_vec()))
            .collect();
        let after = after.to_vec();
        let server = tokio::spawn(async move {
            for (expected, answer) in script {
                let mut got = vec![0; expected.len()];
                server.read_exact(&mut got).await.unwrap();
                assert_eq!(got, expected);
                // One byte at a time, as a slow or malicious proxy might.
                for b in answer {
                    server.write_all(&[b]).await.unwrap();
                    tokio::task::yield_now().await;
                }
            }
            server.write_all(&after).await.unwrap();
        });
        let result = connect(&mut client, &proxy, &Host::parse(host).unwrap(), 993).await;
        server.await.unwrap();
        result?;
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        Ok(rest)
    }

    fn open() -> Proxy {
        Proxy::new(ProxyKind::Socks5, "127.0.0.1", 9050).unwrap()
    }

    fn web() -> Proxy {
        Proxy::new(ProxyKind::Http, "proxy.example", 3128).unwrap()
    }

    fn with_login() -> Proxy {
        open().with_login("user", "pässword".into()).unwrap()
    }

    const NAME: &[u8] = b"\x05\x01\x00\x03\x10imap.example.com\x03\xe1";

    #[tokio::test]
    async fn the_name_is_resolved_by_the_proxy() {
        let ok_v4 = b"\x05\x00\x00\x01\x0a\x00\x00\x01\x12\x34";
        let rest = run(
            open(),
            "imap.example.com",
            &[(b"\x05\x01\x00", b"\x05\x00"), (NAME, ok_v4)],
            b"* OK",
        )
        .await;
        assert_eq!(
            rest.unwrap(),
            b"* OK",
            "nothing after the reply is swallowed"
        );
    }

    #[tokio::test]
    async fn every_kind_of_bound_address_is_skipped_exactly() {
        let v6: Vec<u8> = [&b"\x05\x00\x00\x04"[..], &[7; 16], b"\x12\x34"].concat();
        let long: Vec<u8> = [&b"\x05\x00\x00\x03\xff"[..], &[b'x'; 255], b"\x12\x34"].concat();
        let empty = b"\x05\x00\x00\x03\x00\x12\x34".to_vec();
        for answer in [v6, long, empty] {
            let rest = run(
                open(),
                "imap.example.com",
                &[(b"\x05\x01\x00", b"\x05\x00"), (NAME, &answer)],
                b"!",
            )
            .await;
            assert_eq!(rest.unwrap(), b"!");
        }
    }

    #[tokio::test]
    async fn addresses_are_sent_as_addresses() {
        let v4 = b"\x05\x01\x00\x01\xc0\x00\x02\x01\x03\xe1";
        let v6 = b"\x05\x01\x00\x04\x20\x01\x0d\xb8\0\0\0\0\0\0\0\0\0\0\0\x01\x03\xe1";
        let ok = b"\x05\x00\x00\x01\0\0\0\0\0\0";
        run(
            open(),
            "192.0.2.1",
            &[(b"\x05\x01\x00", b"\x05\x00"), (v4, ok)],
            b"",
        )
        .await
        .unwrap();
        run(
            open(),
            "2001:db8::1",
            &[(b"\x05\x01\x00", b"\x05\x00"), (v6, ok)],
            b"",
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn signs_in_only_when_asked() {
        let ok = b"\x05\x00\x00\x01\0\0\0\0\0\0";
        let hello: &[u8] = b"\x05\x02\x00\x02";
        let login = "\u{1}\u{4}user\u{9}pässword".as_bytes();
        run(
            with_login(),
            "imap.example.com",
            &[(hello, b"\x05\x02"), (login, b"\x01\x00"), (NAME, ok)],
            b"",
        )
        .await
        .unwrap();
        run(
            with_login(),
            "imap.example.com",
            &[(hello, b"\x05\x00"), (NAME, ok)],
            b"",
        )
        .await
        .unwrap();

        let refused = run(
            with_login(),
            "imap.example.com",
            &[(hello, b"\x05\x02"), (login, b"\x01\x01")],
            b"",
        )
        .await;
        let error = refused.unwrap_err();
        assert_eq!(error.kind, pr_types::ErrorKind::Network);
        assert!(error.message.contains("user name or password"), "{error}");
    }

    #[tokio::test]
    async fn refusals_and_garbage() {
        let cases: &[(&[u8], &str)] = &[
            (b"\x05\x05\x00\x01", "refused the connection on port 993"),
            (b"\x05\x04\x00\x01", "could not be reached"),
            (b"\x05\x02\x00\x01", "does not allow"),
            (b"\x05\xf0\x00\x01", "could not be reached"),
            (b"\x05\x00\x00\x09", "makes no sense"),
            (b"\x04\x00\x00\x01", "does not speak SOCKS5"),
            (b"\x05\x00\x00", "closed the connection"),
            (b"\x05\x00\x00\x01\x00", "closed the connection"),
        ];
        for (answer, expected) in cases {
            let error = run(
                open(),
                "imap.example.com",
                &[(b"\x05\x01\x00", b"\x05\x00"), (NAME, answer)],
                b"",
            )
            .await
            .unwrap_err();
            assert_eq!(error.kind, pr_types::ErrorKind::Network);
            assert!(error.message.contains(expected), "{error} for {answer:?}");
        }
        for (answer, expected) in [
            (&b"\x05\xff"[..], "asks for a user name"),
            (b"HT", "does not speak"),
            (b"\x05\x02", "asks for a user name"),
        ] {
            let error = run(
                open(),
                "imap.example.com",
                &[(b"\x05\x01\x00", answer)],
                b"",
            )
            .await
            .unwrap_err();
            assert!(error.message.contains(expected), "{error}");
        }
    }

    // --- HTTP ---

    const CONNECT: &str = "CONNECT imap.example.com:993 HTTP/1.1\r\nHost: imap.example.com:993\r\n";

    async fn run_http(proxy: Proxy, host: &str, request: &str, answer: &[u8]) -> Result<Vec<u8>> {
        run(
            proxy,
            host,
            &[(request.as_bytes(), answer)],
            b"* OK ready\r\n",
        )
        .await
    }

    #[tokio::test]
    async fn a_tunnel_through_a_web_proxy() {
        let request = format!("{CONNECT}\r\n");
        let long = format!("HTTP/1.0 200 OK\r\nX: {}\r\n\r\n", "x".repeat(10_000));
        for answer in [
            "HTTP/1.1 200 Connection established\r\n\r\n",
            // Neither is allowed to mean that a body follows.
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n",
            "HTTP/1.0 200\n\n",
            &long,
        ] {
            let rest = run_http(web(), "imap.example.com", &request, answer.as_bytes()).await;
            assert_eq!(
                rest.unwrap(),
                b"* OK ready\r\n",
                "the greeting is still there"
            );
        }
        let v6 = "CONNECT [2001:db8::1]:993 HTTP/1.1\r\nHost: [2001:db8::1]:993\r\n\r\n";
        run_http(web(), "2001:db8::1", v6, b"HTTP/1.1 200 OK\r\n\r\n")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn signs_in_to_a_web_proxy() {
        // Base64 of "user:pässword:1".
        let request =
            format!("{CONNECT}Proxy-Authorization: Basic dXNlcjpww6Rzc3dvcmQ6MQ==\r\n\r\n");
        let proxy = web().with_login("user", "pässword:1".into()).unwrap();
        run_http(
            proxy.clone(),
            "imap.example.com",
            &request,
            b"HTTP/1.1 200 OK\r\n\r\n",
        )
        .await
        .unwrap();
        let refused =
            b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic\r\n\r\n";
        let e = run_http(proxy, "imap.example.com", &request, refused)
            .await
            .unwrap_err();
        assert_eq!(e.kind, pr_types::ErrorKind::Network);
        assert!(e.message.contains("did not accept"), "{e}");
    }

    #[tokio::test]
    async fn web_proxies_that_refuse_or_talk_nonsense() {
        let request = format!("{CONNECT}\r\n");
        let endless = vec![b'x'; MAX_HEAD];
        let cases: &[(&[u8], &str)] = &[
            (b"HTTP/1.1 407 No\r\n\r\n", "asks for a user name"),
            (
                b"HTTP/1.1 403 No\r\n\r\n",
                "does not allow connections to imap.example.com on port 993",
            ),
            (
                b"HTTP/1.1 502 Bad Gateway\r\n\r\n",
                "imap.example.com could not be reached",
            ),
            (
                b"HTTP/1.1 302 Found\r\nLocation: /login\r\n\r\n",
                "status 302",
            ),
            (b"HTTP/1.1 100 Continue\r\n\r\n", "status 100"),
            (b"HTTP/2 200\r\n\r\n", "does not speak HTTP"),
            (b"HTTP/1.1\r\n\r\n", "does not speak HTTP"),
            (b"HTTP/1.1 2x0 OK\r\n\r\n", "does not speak HTTP"),
            (b"HTTP/1.1 99999 OK\r\n\r\n", "does not speak HTTP"),
            (b"\r\n\r\n", "does not speak HTTP"),
            (b"\xff\n\n", "does not speak HTTP"),
            (&endless, "makes no sense"),
        ];
        for (answer, expected) in cases {
            let e = run_http(web(), "imap.example.com", &request, answer)
                .await
                .unwrap_err();
            assert_eq!(e.kind, pr_types::ErrorKind::Network);
            assert!(e.message.contains(expected), "{e}");
        }
        let cut_off = run(
            web(),
            "imap.example.com",
            &[(request.as_bytes(), b"HTTP/1.1 200 OK\r\n")],
            b"",
        )
        .await;
        assert!(
            cut_off
                .unwrap_err()
                .message
                .contains("closed the connection")
        );
    }

    #[test]
    fn what_makes_a_proxy_and_its_login() {
        assert!(web().with_login("a:b", "x".into()).is_err());
        assert!(web().with_login("a", "x\r\nHost: evil".into()).is_err());
        assert!(web().with_login("a\r\nX: y", "x".into()).is_err());
        assert!(web().with_login("token", "".into()).is_ok());
        assert!(open().with_login("", "x".into()).is_err());
        assert!(open().with_login("x", "".into()).is_err());
        assert!(open().with_login("x", "y".repeat(256).into()).is_err());
        assert!(Proxy::new(ProxyKind::Http, "proxy.example", 0).is_err());
    }

    #[test]
    fn debug_output_contains_no_login() {
        let proxy = web().with_login("alice", "secret".into()).unwrap();
        let shown = format!("{proxy:?}");
        assert!(shown.contains("proxy.example"), "{shown}");
        assert!(
            !shown.contains("alice") && !shown.contains("secret"),
            "{shown}"
        );
    }
}
