//! A service to sign in with, for what the one of the testbed does not show: who has given a permission
//! back, and what happens when an answer takes long in the wrong moment.

use crate::tiny::{Identity, config};
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

type Form = HashMap<String, String>;

/// Strict where providers are: a refresh token counts once, and one that comes back is taken for stolen and
/// ends everything.
#[derive(Clone)]
pub struct Service {
    pub issuer: String,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
pub struct State {
    /// How long it thinks about each request for tokens, and to take a permission back.
    pub delay: Duration,
    pub renewed: usize,
    /// Refresh tokens that somebody has given back.
    pub revoked: Vec<String>,
    /// The one that is valid, for each user.
    refresh: HashMap<String, String>,
    access: Vec<String>,
    codes: HashMap<String, Form>,
    count: usize,
}

impl Service {
    pub async fn new(identity: &Identity) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let service = Self {
            issuer,
            state: Arc::default(),
        };
        let (me, acceptor) = (service.clone(), TlsAcceptor::from(config(identity)));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (me, acceptor) = (me.clone(), acceptor.clone());
                tokio::spawn(async move { me.serve(acceptor, stream).await });
            }
        });
        service
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    pub fn is_valid(&self, access_token: &str) -> bool {
        self.state().access.iter().any(|a| a == access_token)
    }
    /// The refresh token that a user could still use.
    pub fn valid(&self, user: &str) -> Option<String> {
        self.state().refresh.get(user).cloned()
    }

    async fn serve(&self, acceptor: TlsAcceptor, stream: TcpStream) -> std::io::Result<()> {
        let mut io = acceptor.accept(stream).await?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(io.read_u8().await?);
        }
        let head = String::from_utf8(head).unwrap();
        let length = head.lines().find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(str::to_owned)
        });
        let mut body = vec![0; length.map_or(0, |l| l.trim().parse().unwrap())];
        io.read_exact(&mut body).await?;
        let target = head.split(' ').nth(1).unwrap();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let form = |text: &[u8]| {
            url::form_urlencoded::parse(text)
                .into_owned()
                .collect::<Form>()
        };
        let (status, more, answer) = match path {
            "/.well-known/oauth-authorization-server" => ("200 OK", String::new(), self.metadata()),
            "/authorize" => (
                "302 Found",
                format!("Location: {}\r\n", self.consent(form(query.as_bytes()))),
                json!({}),
            ),
            "/token" => {
                // What is done is done, also if nobody waits for the answer.
                let answer = self.tokens(&form(&body));
                let delay = self.state().delay;
                tokio::time::sleep(delay).await;
                match answer {
                    Some(answer) => ("200 OK", String::new(), answer),
                    None => (
                        "400 Bad Request",
                        String::new(),
                        json!({ "error": "invalid_grant" }),
                    ),
                }
            }
            "/revoke" => {
                let delay = self.state().delay;
                tokio::time::sleep(delay).await;
                let token = form(&body)["token"].clone();
                let mut state = self.state();
                state.refresh.retain(|_, valid| *valid != token);
                state.revoked.push(token);
                ("200 OK", String::new(), json!({}))
            }
            _ => ("404 Not Found", String::new(), json!({})),
        };
        let answer = answer.to_string();
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{more}Connection: close\r\n\r\n",
            answer.len()
        );
        io.write_all(format!("{head}{answer}").as_bytes()).await?;
        io.shutdown().await
    }

    fn metadata(&self) -> Value {
        let at = |path: &str| format!("{}{path}", self.issuer);
        json!({
            "issuer": self.issuer,
            "authorization_endpoint": at("/authorize"),
            "token_endpoint": at("/token"),
            "revocation_endpoint": at("/revoke"),
            "scopes_supported": ["openid", "email", "offline_access"],
            "code_challenge_methods_supported": ["S256"],
        })
    }

    /// The user agrees at once.
    fn consent(&self, page: Form) -> String {
        let mut state = self.state();
        state.count += 1;
        let code = format!("code-{}", state.count);
        let mut back = url::Url::parse(&page["redirect_uri"]).unwrap();
        back.query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", &page["state"]);
        state.codes.insert(code, page);
        back.into()
    }

    fn tokens(&self, form: &Form) -> Option<Value> {
        let mut state = self.state();
        let mut answer = json!({ "token_type": "Bearer", "expires_in": 3600 });
        let user = if form["grant_type"] == "authorization_code" {
            let page = state.codes.remove(&form["code"])?;
            let user = page["login_hint"].clone();
            answer["id_token"] = self.id_token(&page, &user).into();
            user
        } else {
            let old = &form["refresh_token"];
            state.renewed += 1;
            let user = state
                .refresh
                .iter()
                .find(|(_, valid)| *valid == old)
                .map(|(user, _)| user.clone());
            if user.is_none() {
                state.refresh.clear();
            }
            user?
        };
        state.count += 1;
        let (access, refresh) = (
            format!("access-{}", state.count),
            format!("refresh-{}", state.count),
        );
        state.access.push(access.clone());
        state.refresh.insert(user, refresh.clone());
        answer["access_token"] = access.into();
        answer["refresh_token"] = refresh.into();
        Some(answer)
    }

    fn id_token(&self, page: &Form, user: &str) -> String {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut claims = json!({
            "iss": self.issuer, "sub": user, "aud": page["client_id"], "iat": now, "exp": now + 600, "email": user,
        });
        if let Some(nonce) = page.get("nonce") {
            claims["nonce"] = nonce.as_str().into();
        }
        let part = |value: Value| BASE64_URL_SAFE_NO_PAD.encode(value.to_string());
        format!("{}.{}.sig", part(json!({ "alg": "RS256" })), part(claims))
    }
}
