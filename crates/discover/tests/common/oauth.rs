//! A sign-in service of the test world, and the browser that a user goes there with.

use super::{Reply, Request, World};
use ::base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use url::Url;

/// Strict where the standards are: a code and a verifier count once, and an old refresh token ends
/// everything.
#[derive(Clone)]
pub struct Service(Arc<Mutex<State>>);

pub struct State {
    pub issuer: String,
    /// What it says about itself. `null` if it does not.
    pub metadata: Value,
    /// Who sits in front of the browser, as claims for the ID token. `null` for no ID token.
    pub user: Value,
    pub lifetime: Value,
    /// A refresh token counts once.
    pub rotates: bool,
    /// An old refresh token still works, as for a few seconds at some providers.
    pub forgives: bool,
    pub gives_refresh_tokens: bool,
    /// Further parts of the answer to a code.
    pub more: Value,
    /// What happens to the next requests for tokens, or for ending them.
    pub next: VecDeque<Fate>,
    pub clients: Vec<Value>,
    codes: HashMap<String, HashMap<String, String>>,
    pub refresh_tokens: HashSet<String>,
    pub old_refresh_tokens: HashSet<String>,
    pub access_tokens: Vec<String>,
    /// The forms of all requests for tokens.
    pub asked: Vec<HashMap<String, String>>,
    pub revoked: Vec<HashMap<String, String>>,
    count: usize,
}

pub enum Fate {
    /// This is the answer, and nothing is done.
    Is(Reply),
    /// Everything is done, but nobody hears of it.
    Lost,
    /// Everything is done, and the answer takes this long.
    Slow(Duration),
}

impl Service {
    /// At `https://{host}`, for a user with this address.
    pub fn new(host: &str, user: &str) -> Self {
        let issuer = format!("https://{host}");
        let metadata = json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
            "registration_endpoint": format!("{issuer}/register"),
            "revocation_endpoint": format!("{issuer}/revoke"),
            "scopes_supported": ["openid", "email", "offline_access", "urn:ietf:params:oauth:scope:mail", "admin"],
            "code_challenge_methods_supported": ["S256"],
            "authorization_response_iss_parameter_supported": true,
        });
        Self(Arc::new(Mutex::new(State {
            issuer,
            metadata,
            user: json!({ "email": user }),
            lifetime: json!(3600),
            rotates: true,
            forgives: false,
            gives_refresh_tokens: true,
            more: json!({}),
            next: VecDeque::new(),
            clients: Vec::new(),
            codes: HashMap::new(),
            refresh_tokens: HashSet::new(),
            old_refresh_tokens: HashSet::new(),
            access_tokens: Vec::new(),
            asked: Vec::new(),
            revoked: Vec::new(),
            count: 0,
        })))
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// Puts it into the world.
    pub fn at(self, world: &World, hosts: &[&str]) -> Self {
        for host in hosts {
            let service = self.clone();
            world.web(host, move |request| service.state().serve(request));
        }
        self
    }

    /// The user opens the page and agrees. Returns where the browser is sent.
    pub fn consent(&self, page: &str) -> String {
        self.state().consent(page)
    }
}

impl State {
    fn token(&mut self, kind: &str) -> String {
        self.count += 1;
        format!("{kind}-{}", self.count)
    }

    fn consent(&mut self, page: &str) -> String {
        let page = Url::parse(page).unwrap();
        let parameters: Vec<_> = page.query_pairs().into_owned().collect();
        let query: HashMap<_, _> = parameters.iter().cloned().collect();
        let repeated = parameters.iter().filter(|(k, _)| k != "resource").count();
        assert_eq!(
            repeated,
            query.keys().filter(|k| *k != "resource").count(),
            "no parameter comes twice"
        );
        assert_eq!(
            (page.scheme(), query["response_type"].as_str()),
            ("https", "code")
        );
        assert_eq!(query["code_challenge_method"], "S256");
        assert!(query["state"].len() >= 22, "128 bits: {}", query["state"]);
        let code = self.token("code");
        let mut back = Url::parse(&query["redirect_uri"]).unwrap();
        back.query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", &query["state"])
            .append_pair("iss", &self.issuer);
        self.codes.insert(code, query);
        back.into()
    }

    pub fn serve(&mut self, request: &Request) -> Reply {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/.well-known/oauth-authorization-server") if !self.metadata.is_null() => {
                Reply::json(200, self.metadata.clone())
            }
            ("POST", "/register") => {
                self.clients
                    .push(serde_json::from_str(&request.body).unwrap());
                Reply::json(
                    201,
                    json!({ "client_id": format!("client-{}", self.clients.len()) }),
                )
            }
            ("POST", "/revoke") => {
                if let Some(Fate::Is(reply)) = self.next.pop_front() {
                    return reply;
                }
                self.revoked.push(request.form());
                Reply::ok("")
            }
            ("POST", path) if path.ends_with("/token") => {
                self.asked.push(request.form());
                match self.next.pop_front() {
                    None => self.tokens(&request.form()),
                    Some(Fate::Is(reply)) => reply,
                    Some(Fate::Slow(delay)) => self.tokens(&request.form()).after(delay),
                    Some(Fate::Lost) => {
                        self.tokens(&request.form());
                        Reply::lost()
                    }
                }
            }
            _ => Reply::not_found(),
        }
    }

    fn tokens(&mut self, form: &HashMap<String, String>) -> Reply {
        let no = |error: &str| {
            Reply::json(
                400,
                json!({ "error": error, "error_description": "what jo@example.com did" }),
            )
        };
        let mut answer = match form["grant_type"].as_str() {
            "authorization_code" => {
                let Some(page) = self.codes.remove(&form["code"]) else {
                    return no("invalid_grant");
                };
                let challenge =
                    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&form["code_verifier"]));
                let same = |name: &str| page.get(name) == form.get(name);
                if challenge != page["code_challenge"]
                    || !same("redirect_uri")
                    || !same("client_id")
                {
                    return no("invalid_grant");
                }
                let mut answer = self.more.clone();
                if !self.user.is_null() {
                    answer["id_token"] = id_token(&self.issuer, &page, &self.user).into();
                }
                answer
            }
            "refresh_token" => {
                let old = &form["refresh_token"];
                if self.old_refresh_tokens.contains(old) && !self.forgives {
                    self.refresh_tokens.clear();
                }
                if !self.refresh_tokens.contains(old)
                    && !(self.forgives && self.old_refresh_tokens.contains(old))
                {
                    return no("invalid_grant");
                }
                if self.rotates {
                    self.refresh_tokens.remove(old);
                    self.old_refresh_tokens.insert(old.clone());
                }
                json!({})
            }
            _ => return no("unsupported_grant_type"),
        };
        if self.gives_refresh_tokens && (self.rotates || form["grant_type"] == "authorization_code")
        {
            let token = self.token("refresh");
            self.refresh_tokens.insert(token.clone());
            answer["refresh_token"] = token.into();
        }
        let access = self.token("access");
        self.access_tokens.push(access.clone());
        answer["access_token"] = access.into();
        answer["token_type"] = "Bearer".into();
        answer["expires_in"] = self.lifetime.clone();
        Reply::json(200, answer)
    }
}

/// With all that has to be in it, unless `user` says otherwise.
fn id_token(issuer: &str, page: &HashMap<String, String>, user: &Value) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut claims = json!({ "iss": issuer, "sub": "4711", "aud": page["client_id"], "iat": now, "exp": now + 3600 });
    if let Some(nonce) = page.get("nonce") {
        claims["nonce"] = nonce.as_str().into();
    }
    for (name, value) in user.as_object().unwrap() {
        claims[name] = value.clone();
    }
    let part = |value: &Value| BASE64_URL_SAFE_NO_PAD.encode(value.to_string());
    format!("{}.{}.sig", part(&json!({ "alg": "RS256" })), part(&claims))
}

/// Opens an address of this computer, as the browser does after the user has agreed. Returns the
/// whole answer.
pub async fn visit(address: &str) -> std::io::Result<String> {
    let url = Url::parse(address).unwrap();
    let authority = format!("{}:{}", url.host_str().unwrap(), url.port().unwrap());
    let mut stream = TcpStream::connect(("127.0.0.1", url.port().unwrap())).await?;
    let target = &url[url::Position::BeforePath..];
    let request =
        format!("GET {target} HTTP/1.1\r\nHost: {authority}\r\nAccept: text/html\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    Ok(answer)
}
