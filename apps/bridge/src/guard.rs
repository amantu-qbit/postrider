//! Who may talk to the bridge.
//!
//! * `Host` must be our own address, so that a page elsewhere cannot get in by pointing its name at
//!   127.0.0.1.
//! * `Origin` and `Sec-Fetch-Site`, which browsers set and pages cannot change, must not name another
//!   page, not even one on another port of this computer.
//! * The token must be there: as cookie for the browser, which sends it also for pictures and the
//!   WebSocket, or as `Authorization: Bearer` for scripts.

use axum::http::{HeaderMap, HeaderValue, header};

/// The cookie goes only where it came from, is out of reach for scripts, and ends with the browser.
const COOKIE_RULES: &str = "Path=/; HttpOnly; SameSite=Strict";

pub struct Guard {
    port: u16,
    token: String,
}

impl Guard {
    pub fn new(port: u16) -> Self {
        Self {
            port,
            token: format!(
                "{:032x}{:032x}",
                rand::random::<u128>(),
                rand::random::<u128>()
            ),
        }
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.host())
    }

    /// To be opened in a browser.
    pub fn address(&self) -> String {
        format!("{}/?token={}", self.origin(), self.token)
    }

    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Cookies are shared by all ports of a host, so several bridges need different names.
    fn cookie_name(&self) -> String {
        format!("pr-bridge-{}", self.port)
    }

    /// For the answer to the address with the token.
    pub fn cookie(&self) -> HeaderValue {
        let text = format!("{}={}; {COOKIE_RULES}", self.cookie_name(), self.token);
        HeaderValue::from_str(&text).unwrap_or(HeaderValue::from_static(""))
    }

    /// Whether the request comes from our own page or from nobody's.
    pub fn is_from_here(&self, headers: &HeaderMap) -> bool {
        let all = |name| headers.get_all(name).iter().map(HeaderValue::as_bytes);
        let mut hosts = all(header::HOST);
        let host_fits = hosts.next() == Some(self.host().as_bytes()) && hosts.next().is_none();
        let origin = self.origin();
        host_fits
            && all(header::ORIGIN).all(|o| o == origin.as_bytes())
            && all(header::HeaderName::from_static("sec-fetch-site"))
                .all(|s| s == b"same-origin" || s == b"none")
    }

    pub fn knows(&self, token: &str) -> bool {
        // Comparing hashes takes the same time whatever differs.
        blake3::hash(token.as_bytes()) == blake3::hash(self.token.as_bytes())
    }

    /// Whether the request carries the token.
    pub fn has_token(&self, headers: &HeaderMap) -> bool {
        let texts = |name| headers.get_all(name).iter().filter_map(|v| v.to_str().ok());
        let bearer = texts(header::AUTHORIZATION).filter_map(|v| v.strip_prefix("Bearer "));
        let name = self.cookie_name();
        let cookies = texts(header::COOKIE)
            .flat_map(|v| v.split(';'))
            .filter_map(|c| c.trim().split_once('='));
        let ours = cookies.filter(|(n, _)| *n == name).map(|(_, token)| token);
        bearer.chain(ours).any(|token| self.knows(token))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        list.iter()
            .map(|(n, v)| {
                (
                    header::HeaderName::from_static(n),
                    HeaderValue::from_str(v).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn only_our_own_page_is_from_here() {
        let g = Guard::new(4000);
        let ok = |list: &[(&'static str, &str)]| g.is_from_here(&headers(list));
        let host = ("host", "127.0.0.1:4000");
        assert!(
            ok(&[host])
                && ok(&[
                    host,
                    ("origin", "http://127.0.0.1:4000"),
                    ("sec-fetch-site", "same-origin")
                ])
        );
        assert!(ok(&[host, ("sec-fetch-site", "none")]), "typed by the user");
        for bad in [
            "localhost:4000",
            "127.0.0.1",
            "127.0.0.1:4001",
            "evil.example:4000",
            "127.0.0.1:4000.evil.example",
            "",
        ] {
            assert!(!ok(&[("host", bad)]), "{bad}");
        }
        for bad in [
            "null",
            "http://127.0.0.1:4001",
            "https://127.0.0.1:4000",
            "http://evil.example",
            "http://127.0.0.1:40000",
        ] {
            assert!(!ok(&[host, ("origin", bad)]), "{bad}");
        }
        assert!(
            !ok(&[host, ("sec-fetch-site", "same-site")])
                && !ok(&[host, ("sec-fetch-site", "cross-site")])
        );
        assert!(!ok(&[]));
        let mut twice = headers(&[host]);
        twice.append("host", HeaderValue::from_static("127.0.0.1:4000"));
        assert!(!g.is_from_here(&twice));
    }

    #[test]
    fn the_token_is_new_each_time_and_must_be_complete() {
        let g = Guard::new(4000);
        assert_ne!(g.token, Guard::new(4000).token);
        assert_eq!(g.token.len(), 64);
        assert!(g.has_token(&headers(&[(
            "authorization",
            &format!("Bearer {}", g.token)
        )])));
        assert!(g.has_token(&headers(&[(
            "cookie",
            &format!("a=b; pr-bridge-4000={}; c", g.token)
        )])));
        for bad in [
            String::new(),
            format!("pr-bridge-4001={}", g.token),
            format!("pr-bridge-4000={}", &g.token[1..]),
            "pr-bridge-4000=".into(),
            g.token.clone(),
        ] {
            assert!(!g.has_token(&headers(&[("cookie", &bad)])), "{bad}");
        }
        assert!(!g.has_token(&headers(&[("authorization", &g.token)])));
        assert!(!g.has_token(&HeaderMap::new()));
    }
}
