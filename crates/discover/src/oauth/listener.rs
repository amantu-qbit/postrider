//! Where the browser returns to after the user has signed in: a web server on this computer that knows
//! one page and one sign-in, and is gone afterwards (RFC 8252, section 7.3).
//!
//! Every program on this computer can connect to it, and every website the user has open can make the
//! browser do so. What they cannot know is `state`. So a request without the right one gets an error
//! and changes nothing: the real answer may still come.

use super::{service::Issuers, token::refused};
use futures_util::{StreamExt, stream::FuturesUnordered};
use pr_types::{Error, Result};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
use url::form_urlencoded;

/// Browsers open connections in advance and leave them unused.
const MAX_CONNECTIONS: usize = 32;
const MAX_HEAD: usize = 32 * 1024;
const PATIENCE: Duration = Duration::from_secs(10);

/// Says nothing about how it went, because that is not known yet.
const PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Postrider</title>\
    <style>body{font:16px/1.5 system-ui,sans-serif;max-width:28em;margin:20vh auto;padding:0 1em;text-align:center}\
    @media(prefers-color-scheme:dark){body{background:#1b1b1b;color:#e8e8e8}}</style></head>\
    <body><h1>Go back to Postrider</h1><p>It has received the answer. You can close this page.</p></body></html>";

pub(super) struct Listener {
    socket: TcpListener,
    /// Name and port, as in the `Host` header.
    authority: String,
}

/// What the right answer contains.
pub(super) struct Expected {
    pub state: String,
    pub issuers: Issuers,
    /// The provider always says who it is.
    pub names_itself: bool,
}

impl Listener {
    /// On a random port of 127.0.0.1. `name` is what the browser calls this computer.
    pub(super) async fn bind(name: &str) -> Result<Self> {
        let failed =
            |_| Error::internal("This computer does not allow the program to wait for the browser");
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(failed)?;
        let port = socket.local_addr().map_err(failed)?.port();
        Ok(Self {
            socket,
            authority: format!("{name}:{port}"),
        })
    }

    /// Name and port, for the address to return to.
    pub(super) fn authority(&self) -> &str {
        &self.authority
    }

    /// Waits for the code, or for the provider's reason why there is none. Has no limit of its own.
    pub(super) async fn answer(self, expected: &Expected) -> Result<String> {
        let mut open = FuturesUnordered::new();
        loop {
            tokio::select! {
                Some(answer) = open.next() => {
                    if let Some(answer) = answer {
                        return answer;
                    }
                }
                accepted = self.socket.accept(), if open.len() < MAX_CONNECTIONS => match accepted {
                    Ok((stream, _)) => open.push(self.serve(stream, expected)),
                    // There are too many files open, say. That passes.
                    Err(_) => sleep(Duration::from_millis(100)).await,
                },
            }
        }
    }

    /// `None` if this was not the answer.
    async fn serve(&self, mut stream: TcpStream, expected: &Expected) -> Option<Result<String>> {
        let head = timeout(PATIENCE, read_head(&mut stream)).await.ok()??;
        let answer = self.understand(&head, expected);
        let reply = match answer {
            Some(_) => format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
                 Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
                 form-action 'none'; frame-ancestors 'none'\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
                 X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{PAGE}",
                PAGE.len()
            ),
            None => "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n".into(),
        };
        // Whether the browser got to see it makes no difference.
        let _ = timeout(PATIENCE, async {
            stream.write_all(reply.as_bytes()).await?;
            stream.shutdown().await
        })
        .await;
        answer
    }

    /// The code or the provider's refusal, if everything about the request is right.
    fn understand(&self, head: &str, expected: &Expected) -> Option<Result<String>> {
        let mut lines = head.split("\r\n");
        let target = lines
            .next()?
            .strip_prefix("GET ")?
            .strip_suffix(" HTTP/1.1")?;
        let query = target.strip_prefix("/?")?;
        // A website could give itself a name that leads here. Then the browser says so.
        let mut hosts = lines
            .filter_map(|l| l.split_once(':'))
            .filter(|(name, _)| name.eq_ignore_ascii_case("host"));
        let host = hosts.next().map(|(_, value)| value.trim());
        if !host.is_some_and(|h| h.eq_ignore_ascii_case(&self.authority)) || hosts.next().is_some()
        {
            return None;
        }
        let parameters: Vec<_> = form_urlencoded::parse(query.as_bytes()).collect();
        // `Err` if there is more than one: a sign that somebody has added something.
        let one = |name: &str| {
            let mut values = parameters
                .iter()
                .filter(|(k, _)| k == name)
                .map(|(_, v)| v.as_ref());
            let value = values.next();
            if values.next().is_some() {
                Err(())
            } else {
                Ok(value)
            }
        };
        let (state, issuer) = (one("state").ok()??, one("iss").ok()?);
        if !same(state, &expected.state)
            || !issuer.map_or(!expected.names_itself, |i| expected.issuers.accept(i))
        {
            return None;
        }
        match (one("code").ok()?, one("error").ok()?) {
            (Some(code), None) if !code.is_empty() => Some(Ok(code.to_owned())),
            (None, Some(error)) => Some(Err(refused(
                error,
                one("error_description").ok()?.unwrap_or_default(),
            )
            .error)),
            _ => None,
        }
    }
}

/// Compares in a time that does not depend on how much is right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |different, (a, b)| different | (a ^ b))
            == 0
}

/// The request up to the empty line. Nothing with a body is of interest.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut chunk = [0; 2048];
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        head.extend_from_slice(chunk.get(..n)?);
        // A browser that tries encryption first should notice quickly that there is none.
        if !head.first().is_some_and(u8::is_ascii_uppercase) {
            return None;
        }
        if let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            head.truncate(end);
            return String::from_utf8(head).ok();
        }
        if n == 0 || head.len() > MAX_HEAD {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;

    fn expected(names_itself: bool) -> Expected {
        let issuers = Issuers::Named(vec!["https://login.test".into()]);
        Expected {
            state: "right".into(),
            issuers,
            names_itself,
        }
    }

    async fn send(authority: &str, request: &str) -> String {
        let port = authority
            .rsplit(':')
            .next()
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream
            .write_all(request.replace("HOST", authority).as_bytes())
            .await
            .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    fn get(target: &str) -> String {
        format!("GET {target} HTTP/1.1\r\nHost: HOST\r\n\r\n")
    }

    /// Sends the requests one after the other. All but the last have to be refused.
    async fn answers(name: &str, names_itself: bool, requests: &[String]) -> Result<String> {
        let listener = Listener::bind(name).await.unwrap();
        let authority = listener.authority.clone();
        let requests = requests.to_vec();
        let browser = tokio::spawn(async move {
            let (last, others) = requests.split_last().unwrap();
            for request in others {
                let answer = send(&authority, request).await;
                assert!(answer.starts_with("HTTP/1.1 400 "), "{request}: {answer}");
            }
            send(&authority, last).await
        });
        let answer = timeout(
            Duration::from_secs(20),
            listener.answer(&expected(names_itself)),
        )
        .await
        .unwrap();
        let page = browser.await.unwrap();
        assert!(
            page.starts_with("HTTP/1.1 200 ") && page.contains("Cache-Control: no-store"),
            "{page}"
        );
        // Nothing of the request is in it.
        assert!(
            !page.contains("right") && !page.contains("secret-code") && !page.contains("evil"),
            "{page}"
        );
        answer
    }

    #[tokio::test]
    async fn only_the_right_request_counts() {
        let refused = [
            get("/"),
            get("/favicon.ico"),
            get("/other?state=right&code=secret-code"),
            get("//?state=right&code=evil"),
            get("/?code=evil"),
            get("/?state=wrong&code=evil"),
            get("/?state=Right&code=evil"),
            get("/?state=righ&code=evil"),
            get("/?state=&code=evil"),
            get("/?state=right"),
            get("/?state=right&code="),
            get("/?state=right&state=right&code=evil"),
            get("/?state=right&code=evil&code=evil"),
            get("/?state=right&code=evil&error=evil"),
            get("/?state=right&code=evil&iss=https://evil.test"),
            get("/?state=right&error=access_denied&iss=https://evil.test"),
            "POST /?state=right&code=evil HTTP/1.1\r\nHost: HOST\r\nContent-Length: 0\r\n\r\n"
                .into(),
            "GET /?state=right&code=evil HTTP/1.1\r\nHost: evil.test\r\n\r\n".into(),
            "GET /?state=right&code=evil HTTP/1.1\r\nHost: localhost:1\r\n\r\n".into(),
            "GET /?state=right&code=evil HTTP/1.1\r\n\r\n".into(),
            "GET /?state=right&code=evil HTTP/1.1\r\nHost: HOST\r\nHost: evil.test\r\n\r\n".into(),
            "GET /?state=right&code=evil\r\n\r\n".into(),
        ];
        let right = get("/?state=right&code=secret-code&iss=https%3A%2F%2Flogin.test&more=1");
        let requests: Vec<_> = refused.into_iter().chain([right]).collect();
        assert_eq!(
            answers("127.0.0.1", false, &requests).await.unwrap(),
            "secret-code"
        );
    }

    #[tokio::test]
    async fn damage_does_not_make_a_wrong_request_right() {
        let listener = Listener::bind("127.0.0.1").await.unwrap();
        let answer = "/?state=right&code=secret-code&iss=https%3A%2F%2Flogin.test";
        let right = get(answer).replace("HOST", &listener.authority);
        let mut good = 0;
        for head in crate::damage::damaged(&[right.trim_end()]) {
            let head = String::from_utf8_lossy(&head);
            if let Some(answer) = listener.understand(&head, &expected(true)) {
                good += 1;
                assert!(answer.is_ok_and(|code| !code.is_empty()));
                let needed = ["GET /?", "state=right", "code=", "iss=https", "login.test"];
                assert!(needed.iter().all(|part| head.contains(part)), "{head}");
                assert!(head.contains(&listener.authority), "{head}");
            }
        }
        assert!(good > 0);
    }

    #[tokio::test]
    async fn a_provider_that_always_says_its_name_has_to() {
        let requests = [
            get("/?state=right&code=evil"),
            get("/?state=right&code=secret-code&iss=https://login.test"),
        ];
        assert_eq!(
            answers("localhost", true, &requests).await.unwrap(),
            "secret-code"
        );
    }

    #[tokio::test]
    async fn a_refusal_is_an_answer_too() {
        let request = [get(
            "/?state=right&error=access_denied&error_description=evil+words",
        )];
        let e = answers("127.0.0.1", false, &request).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Permission);
        assert!(!e.message.contains("evil") && e.detail.unwrap().contains("evil words"));
    }

    #[tokio::test]
    async fn connections_that_say_nothing_are_in_nobodys_way() {
        let listener = Listener::bind("127.0.0.1").await.unwrap();
        let authority = listener.authority.clone();
        let port = authority
            .rsplit(':')
            .next()
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut idle = Vec::new();
        for _ in 0..MAX_CONNECTIONS - 1 {
            idle.push(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        }
        let endless = tokio::spawn(async move {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            // Ends when the server has had enough.
            while stream.write_all(&[b'X'; 4096]).await.is_ok() {}
        });
        let browser =
            tokio::spawn(
                async move { send(&authority, &get("/?state=right&code=secret-code")).await },
            );
        let answer = timeout(Duration::from_secs(9), listener.answer(&expected(false)))
            .await
            .unwrap();
        assert_eq!(answer.unwrap(), "secret-code");
        browser.await.unwrap();
        endless.await.unwrap();
        // It is gone now.
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }
}
