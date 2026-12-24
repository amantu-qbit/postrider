//! Signing in through the browser, and staying signed in.
//!
//! The program never sees the password. It opens a page of the provider, and the browser returns with
//! a code that is worth something only together with a secret that has not left this process
//! (authorization code with PKCE, RFC 7636). What the provider then issues is a [`Grant`], and
//! [`OAuthCredentials`] turns that into access tokens for as long as the account exists.
//!
//! ```text
//! start ──> Flow::auth_url ──> browser ──> Listener ──> Flow::finish ──> SignedIn
//!                                                                          ├─ grant ──> store
//!                                                                          └─ into_credentials ──> account
//! ```
//!
//! * [`service`]: endpoints, scopes and peculiarities of each provider. Services that are not built in
//!   describe themselves ([`metadata`]), and most give this program an id on the spot ([`register`]).
//! * [`listener`]: waits for the browser.
//! * [`identity`]: makes sure that the right account has signed in.
//! * [`grant`]: which servers may get the tokens.

mod credentials;
mod grant;
mod identity;
mod listener;
pub(crate) mod metadata;
mod register;
mod service;
mod token;

pub use credentials::OAuthCredentials;
pub use grant::{Grant, TokenStore};
pub(crate) use grant::{Trusted, strangers};
pub(crate) use service::resource_hosts;
pub use service::{oauth_providers, shipped_clients};

use crate::address::{Address, server_name};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use credentials::Token;
use grant::{Kept, check_hosts};
use identity::Question;
use listener::{Expected, Listener};
use pr_net::{NetContext, http};
use pr_types::{AccountConfig, Credential, Error, OAuthProvider, Result, api::OAuthClient};
use rand::RngExt;
use secrecy::{ExposeSecret, SecretString};
use service::Service;
use sha2::{Digest, Sha256};
use std::{fmt, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout, timeout_at};
use url::Url;

/// How long the user may take. Long enough to look for a second factor.
const LIMIT: Duration = Duration::from_secs(600);

/// Who wants to sign in, and for what.
#[derive(Clone, Copy)]
pub struct SignInRequest<'a> {
    /// The address of the account. The page in the browser is filled in with it.
    pub email: &'a str,
    /// Its `sign_in` names the provider, and the protocol decides what the token is for.
    pub config: &'a AccountConfig,
    /// Further addresses of the same mailbox, if they are known.
    pub aliases: &'a [String],
    /// The servers in `config` that the user has agreed to or typed. If the interface has asked about
    /// all that discovery was not sure of, these are all of its [`hosts`](crate::hosts). Only services
    /// that are not built in care: a token of Google goes to Google, whatever the user agrees to.
    pub confirmed: &'a [String],
    /// All client ids there are, the user's own before those of this build.
    pub clients: &'a [OAuthClient],
}

/// Prepares a sign-in: afterwards the browser can be opened with [`Flow::auth_url`].
///
/// Fails with `Unsupported` if the provider does not do this, with `Invalid` if it wants a client id
/// and there is none, and with `Permission` if the settings would hand the access to a server that is
/// neither the provider's nor confirmed. A client id is also needed where a service that is not built
/// in does not promise to name itself in its answers.
pub async fn start(net: &NetContext, request: &SignInRequest<'_>) -> Result<Flow> {
    prepare(net, request, service::service(net, request.config).await?).await
}

/// The same for the calendars of an account. It is a sign-in of its own: the one for mail goes on as it
/// is, and nobody is asked for calendars who does not want to see them. The settings are those of
/// [`calendar_config`](crate::calendar_config).
pub async fn start_for_calendars(net: &NetContext, request: &SignInRequest<'_>) -> Result<Flow> {
    prepare(
        net,
        request,
        service::for_calendars(net, request.config).await?,
    )
    .await
}

async fn prepare(net: &NetContext, request: &SignInRequest<'_>, service: Service) -> Result<Flow> {
    let who = Address::parse(request.email)?;
    let provider = service::provider(request.config)?.clone();
    let mut trusted = Trusted::new(&who, &provider, service.hosts.clone());
    trusted
        .hosts
        .extend(request.confirmed.iter().filter_map(|h| server_name(h)));
    check_hosts(&provider, request.config, &trusted)?;

    let (this_computer, path) = service.returns_to;
    let listener = Listener::bind(this_computer).await?;
    let redirect = format!("http://{}{path}", listener.authority());
    let known = request
        .clients
        .iter()
        .find(|c| c.provider == provider)
        .cloned();
    let client = match (known, &service.register) {
        (Some(client), _) => client,
        (None, Some(endpoint)) => {
            register::register(net, endpoint, &provider, &redirect, &service.scope).await?
        }
        (None, None) => {
            return Err(Error::invalid(
                "This provider wants a client ID, and there is none in the settings",
            ));
        }
    };

    let (state, nonce) = (random::<16>(), random::<16>());
    let verifier = random::<32>();
    let auth_url = auth_url(
        &service, &client, &redirect, &who, &state, &nonce, &verifier,
    )?;
    Ok(Flow {
        expected: Expected {
            state,
            issuers: service.issuers.clone(),
            names_itself: service.names_itself,
        },
        auth_url,
        listener,
        deadline: Instant::now() + LIMIT,
        rest: Rest {
            net: net.clone(),
            who,
            aliases: request.aliases.to_vec(),
            config: request.config.clone(),
            redirect,
            verifier: verifier.into(),
            nonce,
            kept: Kept {
                provider,
                client_id: client.client_id,
                client_secret: client.client_secret,
                token_endpoint: service.token.clone(),
                revocation_endpoint: service.revoke.clone(),
                scope: service.repeats_scope.then(|| service.scope.clone()),
                resources: service.resources.clone(),
                trusted,
            },
            service,
        },
    })
}

fn auth_url(
    service: &Service,
    client: &OAuthClient,
    redirect: &str,
    who: &Address,
    state: &str,
    nonce: &str,
    verifier: &str,
) -> Result<Url> {
    let mut url = Url::parse(&service.authorize)
        .map_err(|_| Error::protocol("The sign-in page has no valid address"))?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
    let mut query = url.query_pairs_mut();
    query
        .append_pair("response_type", "code")
        .append_pair("client_id", &client.client_id)
        .append_pair("redirect_uri", redirect)
        .append_pair("state", state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        // So that the right account is chosen, or the name at least filled in.
        .append_pair("login_hint", &who.full());
    if !service.scope.is_empty() {
        query.append_pair("scope", &service.scope);
    }
    if service.scope.split(' ').any(|s| s == "openid") {
        query.append_pair("nonce", nonce);
    }
    query
        .extend_pairs(service.resources.iter().map(|r| ("resource", r)))
        .extend_pairs(service.extra);
    drop(query);
    Ok(url)
}

/// `N` random bytes as text that is safe in an address.
fn random<const N: usize>() -> String {
    URL_SAFE_NO_PAD.encode(rand::rng().random::<[u8; N]>())
}

/// A sign-in that waits for the user. Dropping it, or the future of [`finish`](Self::finish), gives it
/// up: nothing keeps listening.
pub struct Flow {
    auth_url: Url,
    listener: Listener,
    expected: Expected,
    deadline: Instant,
    rest: Rest,
}

struct Rest {
    net: NetContext,
    who: Address,
    aliases: Vec<String>,
    config: AccountConfig,
    service: Service,
    redirect: String,
    verifier: SecretString,
    nonce: String,
    kept: Kept,
}

impl Flow {
    /// The page to open in the browser.
    pub fn auth_url(&self) -> &str {
        self.auth_url.as_str()
    }

    /// Who gets the access: the host in the name of the service. If it is not built in, the user has to
    /// see this before the page opens. The page itself does not tell, because a service can send the
    /// user to that of somebody else, and still gets what the user allows there.
    pub fn host(&self) -> &str {
        &self.rest.service.host
    }

    /// The host of the page, if it is another one. For the user to see as well, but it proves nothing:
    /// any page can lead on to the next.
    pub fn page_host(&self) -> Option<&str> {
        let page = self.auth_url.host_str()?;
        Some(page.strip_suffix('.').unwrap_or(page)).filter(|page| *page != self.host())
    }

    /// Waits until the user has signed in, at most ten minutes, and fetches the first tokens.
    ///
    /// `Timeout`: the browser did not come back. `Permission`: the user or the provider said no.
    /// `Invalid`: somebody else has signed in; `Error::detail` names both.
    pub async fn finish(self) -> Result<SignedIn> {
        let late = |_| Error::timeout("The browser has not come back from the sign-in page");
        let code = timeout_at(self.deadline, self.listener.answer(&self.expected))
            .await
            .map_err(late)??;
        self.rest.finish(&code).await
    }
}

impl Rest {
    async fn finish(self, code: &str) -> Result<SignedIn> {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &self.redirect),
            ("client_id", &self.kept.client_id),
            ("code_verifier", self.verifier.expose_secret()),
        ];
        form.extend(
            self.kept
                .client_secret
                .as_deref()
                .map(|s| ("client_secret", s)),
        );
        form.extend(self.kept.resources.iter().map(|r| ("resource", r.as_str())));
        let tokens = token::request(&self.net, &self.kept.token_endpoint, &form)
            .await
            .map_err(|f| f.error)?;
        // The user can leave out single permissions there.
        if self.kept.provider == OAuthProvider::Google {
            let wanted = self.service.scope.split(' ').next().unwrap_or_default();
            if !tokens.allows(wanted) {
                return Err(Error::permission(
                    "Google was not allowed to give the access that was asked for. Sign in again and tick every box",
                ));
            }
        }
        let question = Question {
            net: &self.net,
            service: &self.service,
            config: &self.config,
            provider: &self.kept.provider,
            client_id: &self.kept.client_id,
            nonce: &self.nonce,
            tokens: &tokens,
            who: &self.who,
            aliases: &self.aliases,
        };
        // If it is somebody else, the tokens are simply forgotten. Giving them back would, at Google, end
        // the access of another account of this program that belongs to him.
        let address = question.answer().await?;
        let token = Token::new(&tokens);
        let refresh_token = tokens.refresh.ok_or_else(|| {
            Error::unsupported(
                "The provider gave access for a short time only, so new mail could not be fetched later",
            )
        })?;
        Ok(SignedIn {
            address,
            grant: Grant {
                kept: self.kept,
                refresh_token,
            },
            token,
        })
    }
}

/// The result of a sign-in.
pub struct SignedIn {
    address: Option<String>,
    grant: Grant,
    token: Token,
}

impl SignedIn {
    /// Who has signed in, if the provider says so. Normally the address of the account or an alias. Only
    /// for IMAP at Microsoft it can be another one, because there the server compares them.
    pub fn address(&self) -> Option<&str> {
        self.address.as_deref()
    }

    /// Save this, as [`Grant::to_secret`], when the account is added.
    pub fn grant(&self) -> &Grant {
        &self.grant
    }

    /// The first access token, for [`try_settings`](crate::try_settings). Fails with `Permission` if it
    /// must not go to the servers in `config`.
    pub fn credential(&self, config: &AccountConfig) -> Result<Credential> {
        self.grant.check_hosts(config)?;
        Ok(self.token.credential())
    }

    /// For the running account. The grant has to be in the store by now.
    pub fn into_credentials(
        self,
        net: NetContext,
        config: &AccountConfig,
        store: Arc<dyn TokenStore>,
    ) -> Result<OAuthCredentials> {
        OAuthCredentials::with(net, config, self.grant, Some(self.token), store)
    }
}

/// Gives the access back, when the account is removed. `false` if the provider has no way to do this;
/// users can always withdraw it on its website. An error is no reason to keep the account: it also comes
/// from providers where the access has ended already.
///
/// Not at Google: there it would end all sign-ins of this program for the same user, also those on other
/// computers.
pub async fn revoke(net: &NetContext, grant: &Grant) -> Result<bool> {
    if matches!(grant.provider(), OAuthProvider::Google) {
        return Ok(false);
    }
    let Some(endpoint) = &grant.kept.revocation_endpoint else {
        return Ok(false);
    };
    let mut form = vec![
        ("token", grant.refresh_token.expose_secret()),
        ("token_type_hint", "refresh_token"),
        ("client_id", &grant.kept.client_id),
    ];
    form.extend(
        grant
            .kept
            .client_secret
            .as_deref()
            .map(|s| ("client_secret", s)),
    );
    let ask = async {
        http::check(
            net.http()
                .post(endpoint)
                .form(&form)
                .send()
                .await
                .map_err(http::error)?,
        )
    };
    let late = |_| Err(Error::timeout("The sign-in service did not answer in time"));
    timeout(Duration::from_secs(20), ask)
        .await
        .unwrap_or_else(late)
        .map(|_| true)
}

// A `Debug` for these would show addresses, codes or tokens.

impl fmt::Debug for Flow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Flow")
            .field("host", &self.host())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedIn")
            .field("grant", &self.grant)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for SignInRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInRequest").finish_non_exhaustive()
    }
}
