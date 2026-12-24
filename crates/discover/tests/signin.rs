//! Signing in through the browser.

mod common;

use common::{
    Reply, World,
    oauth::{Fate, Service, visit},
};
use pr_discover::{Flow, SignInRequest, SignedIn, discover, revoke, start};
use pr_types::{
    AccountConfig, AuthMethod, Credential, Error, ErrorKind, Incoming, OAuthProvider, Outgoing,
    Result, ServerConfig, SignIn, TlsMode, api::OAuthClient,
};
use secrecy::ExposeSecret;
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio::time::Instant;
use url::Url;

const JO: &str = "jo@example.com";
const LOGIN: &str = "login.example.com";

fn server(host: &str, port: u16) -> ServerConfig {
    ServerConfig {
        host: host.into(),
        port,
        tls: TlsMode::Implicit,
        username: JO.into(),
        auth: AuthMethod::Auto,
    }
}

fn imap(provider: OAuthProvider, imap: &str, smtp: &str) -> AccountConfig {
    AccountConfig {
        incoming: Incoming::Imap {
            server: server(imap, 993),
        },
        outgoing: Outgoing::Smtp {
            server: server(smtp, 465),
        },
        sieve: None,
        sign_in: SignIn::Oauth { provider },
    }
}

fn other(provider: OAuthProvider, incoming: Incoming) -> AccountConfig {
    AccountConfig {
        incoming,
        outgoing: Outgoing::SameAsIncoming,
        sieve: None,
        sign_in: SignIn::Oauth { provider },
    }
}

fn custom(issuer: &str) -> OAuthProvider {
    OAuthProvider::Custom {
        issuer: issuer.into(),
    }
}

/// Servers and service of example.com.
fn usual() -> AccountConfig {
    imap(
        custom("https://login.example.com"),
        "imap.example.com",
        "smtp.example.com",
    )
}

fn client(provider: OAuthProvider, secret: Option<&str>) -> OAuthClient {
    OAuthClient {
        provider,
        client_id: "my-client".into(),
        client_secret: secret.map(Into::into),
    }
}

fn request<'a>(config: &'a AccountConfig, clients: &'a [OAuthClient]) -> SignInRequest<'a> {
    SignInRequest {
        email: JO,
        config,
        aliases: &[],
        confirmed: &[],
        clients,
    }
}

fn query(address: &str) -> HashMap<String, String> {
    Url::parse(address)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

/// The user agrees, and the browser returns.
async fn agree(service: &Service, flow: Flow) -> Result<SignedIn> {
    let back = service.consent(flow.auth_url());
    let (result, page) = tokio::join!(flow.finish(), visit(&back));
    assert!(page.unwrap().starts_with("HTTP/1.1 200 "));
    result
}

async fn sign_in(
    world: &World,
    service: &Service,
    request: &SignInRequest<'_>,
) -> Result<SignedIn> {
    agree(service, start(&world.net().await, request).await?).await
}

fn access(signed_in: &SignedIn, config: &AccountConfig) -> String {
    match signed_in.credential(config).unwrap() {
        Credential::Bearer(token) => token.expose_secret().to_owned(),
        Credential::Password(_) => panic!("this is a token"),
    }
}

/// Errors are logged, so they contain nothing about anybody.
fn is_discreet(e: &Error) {
    assert!(
        !e.message.contains('@') && !e.message.contains("evil"),
        "{e:?}"
    );
}

#[tokio::test]
async fn a_service_that_has_never_heard_of_the_program_lets_its_users_in() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    service.state().metadata["protected_resources"] =
        json!(["imap.example.com", "https://files.example.com"]);
    let config = usual();
    let flow = start(&world.net().await, &request(&config, &[]))
        .await
        .unwrap();
    assert_eq!((flow.host(), flow.page_host()), (LOGIN, None));
    let page = query(flow.auth_url());
    assert_eq!(page["login_hint"], JO);
    // Nothing but mail, and only for the servers of the account.
    assert_eq!(
        page["scope"],
        "urn:ietf:params:oauth:scope:mail openid email offline_access"
    );
    assert_eq!(page["resource"], "imap.example.com");
    assert!(page["redirect_uri"].starts_with("http://127.0.0.1:"));

    let signed_in = agree(&service, flow).await.unwrap();
    assert_eq!(signed_in.address(), Some(JO));
    let state = service.state();
    assert_eq!(access(&signed_in, &config), state.access_tokens[0]);
    let registered = &state.clients[0];
    assert_eq!(registered["redirect_uris"], json!([page["redirect_uri"]]));
    assert_eq!(registered["token_endpoint_auth_method"], "none");
    assert_eq!(registered["client_name"], "Postrider");
    // Somebody else gets to know neither who signs in nor with what.
    assert_eq!(world.heard_outside("example.com"), "");
}

/// The answer of a service that does not say its name in it.
fn without_name(back: &str) -> String {
    let mut back = Url::parse(back).unwrap();
    let answer: Vec<_> = back.query_pairs().into_owned().collect();
    back.query_pairs_mut()
        .clear()
        .extend_pairs(answer.iter().filter(|(name, _)| name != "iss"));
    back.into()
}

/// A service can send the user to the page of somebody else, in its description or later. Whoever signs
/// in there gives the access to the service, so its name is the one that counts.
#[tokio::test]
async fn the_user_is_told_who_gets_the_access_and_not_only_whose_page_it_is() {
    let world = World::new();
    let service = Service::new("a.test", JO).at(&world, &["a.test"]);
    {
        let metadata = &mut service.state().metadata;
        metadata["authorization_endpoint"] = json!("https://login.company.test/authorize");
        metadata["authorization_response_iss_parameter_supported"] = json!(false);
    }
    let config = imap(custom("https://a.test"), "imap.a.test", "smtp.a.test");
    let clients = [client(custom("https://a.test"), None)];
    let flow = start(&world.net().await, &request(&config, &clients))
        .await
        .unwrap();
    assert!(
        flow.auth_url()
            .starts_with("https://login.company.test/authorize?")
    );
    assert_eq!(
        (flow.host(), flow.page_host()),
        ("a.test", Some("login.company.test"))
    );
    // This is why. The company does not say its name in the answer, as many do not.
    let back = without_name(&service.consent(flow.auth_url()));
    let (signed_in, _) = tokio::join!(flow.finish(), visit(&back));
    signed_in.unwrap();
    let sent = &service.state().asked[0];
    assert!(sent.contains_key("code") && sent.contains_key("code_verifier"));
}

/// So where nobody has a client id from, the page of somebody else must not be of any use.
#[tokio::test]
async fn an_unknown_service_gets_nothing_if_the_answer_does_not_name_it() {
    let world = World::new();
    let service = Service::new("a.test", JO).at(&world, &["a.test"]);
    let config = imap(custom("https://a.test"), "imap.a.test", "smtp.a.test");
    let net = world.net().await;
    let promise = |kept: bool| {
        service.state().metadata["authorization_response_iss_parameter_supported"] = json!(kept);
    };
    promise(false);
    let e = start(&net, &request(&config, &[])).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert!(service.state().clients.is_empty());
    // It can say so and send the user to somebody else all the same.
    promise(true);
    let flow = start(&net, &request(&config, &[])).await.unwrap();
    let back = without_name(&service.consent(flow.auth_url()));
    tokio::select! {
        result = flow.finish() => panic!("{result:?}"),
        page = visit(&back) => assert!(page.unwrap().starts_with("HTTP/1.1 400 ")),
    }
    assert!(service.state().asked.is_empty());
}

#[tokio::test]
async fn a_client_id_of_the_user_makes_registration_unnecessary() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let config = usual();
    let clients = [
        client(OAuthProvider::Google, None),
        client(custom("https://login.example.com"), Some("s3cret")),
    ];
    sign_in(&world, &service, &request(&config, &clients))
        .await
        .unwrap();
    let state = service.state();
    assert!(state.clients.is_empty());
    assert_eq!(
        (
            state.asked[0]["client_id"].as_str(),
            state.asked[0]["client_secret"].as_str()
        ),
        ("my-client", "s3cret")
    );
}

#[tokio::test]
async fn a_service_may_want_an_address_without_a_port() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let inner = service.clone();
    world.web(LOGIN, move |r| {
        if r.path != "/register" {
            return if r.path == "/token" {
                let code = r.form();
                assert!(code["redirect_uri"].starts_with("http://127.0.0.1:"));
                Reply::json(400, json!({ "error": "invalid_grant" }))
            } else {
                Reply::json(200, inner.state().metadata.clone())
            };
        }
        let body: Value = serde_json::from_str(&r.body).unwrap();
        if body["redirect_uris"] == json!(["http://127.0.0.1/"]) {
            Reply::json(201, json!({ "client_id": "without-port" }))
        } else {
            Reply::json(400, json!({ "error": "invalid_redirect_uri" }))
        }
    });
    let config = usual();
    let flow = start(&world.net().await, &request(&config, &[]))
        .await
        .unwrap();
    assert_eq!(query(flow.auth_url())["client_id"], "without-port");
}

#[tokio::test]
async fn without_any_client_id_there_is_a_clear_answer() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    service.state().metadata["registration_endpoint"] = Value::Null;
    let google = imap(OAuthProvider::Google, "imap.gmail.com", "smtp.gmail.com");
    for config in [usual(), google] {
        let e = start(&world.net().await, &request(&config, &[]))
            .await
            .unwrap_err();
        assert!(
            e.kind == ErrorKind::Invalid && e.message.contains("client ID"),
            "{e:?}"
        );
    }
}

/// Google's servers, for somebody with this address.
fn google(world: &World, user: Value) -> Service {
    let service = Service::new("accounts.google.com", "")
        .at(world, &["accounts.google.com", "oauth2.googleapis.com"]);
    {
        let mut state = service.state();
        (state.user, state.rotates) = (user, false);
        state.more = json!({ "scope": "openid https://mail.google.com/ https://www.googleapis.com/auth/userinfo.email" });
    }
    service
}

#[tokio::test]
async fn google_is_asked_for_lasting_access() {
    let world = World::new();
    let service = google(&world, json!({ "email": "Jo.Doe@gmail.com" }));
    let config = imap(OAuthProvider::Google, "imap.gmail.com", "smtp.gmail.com");
    let clients = [client(OAuthProvider::Google, Some("not really secret"))];
    // Google does not care about dots and capitals in a name, nor about which of its two domains it is.
    let request = SignInRequest {
        email: "jodoe@googlemail.com",
        ..request(&config, &clients)
    };
    let flow = start(&world.net().await, &request).await.unwrap();
    assert_eq!(
        (flow.host(), flow.page_host()),
        ("accounts.google.com", None)
    );
    assert!(
        flow.auth_url()
            .starts_with("https://accounts.google.com/o/oauth2/v2/auth?")
    );
    let page = query(flow.auth_url());
    assert_eq!(
        (page["access_type"].as_str(), page["prompt"].as_str()),
        ("offline", "consent")
    );
    assert_eq!(
        (page["login_hint"].as_str(), page["client_id"].as_str()),
        ("jodoe@googlemail.com", "my-client")
    );
    let back = Url::parse(&page["redirect_uri"]).unwrap();
    assert_eq!(
        page["redirect_uri"],
        format!("http://127.0.0.1:{}", back.port().unwrap())
    );
    let signed_in = agree(&service, flow).await.unwrap();
    assert_eq!(signed_in.address(), Some("Jo.Doe@gmail.com"));
    assert_eq!(
        service.state().asked[0]["client_secret"],
        "not really secret"
    );
    assert!(world.heard().iter().all(|h| !h.host.contains("example")));
    // Its tokens are for its own servers, whatever the account is changed to.
    let e = signed_in
        .credential(&imap(
            OAuthProvider::Google,
            "imap.evil.test",
            "smtp.gmail.com",
        ))
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Permission);
    // Giving the access back would also end it on the user's other computers.
    assert!(!revoke(&world.net().await, signed_in.grant()).await.unwrap());
    assert!(service.state().revoked.is_empty());
}

#[tokio::test]
async fn permission_for_mail_can_be_left_out_and_then_the_user_is_told() {
    let world = World::new();
    let service = google(&world, json!({ "email": JO }));
    service.state().more =
        json!({ "scope": "openid https://www.googleapis.com/auth/userinfo.email" });
    let config = imap(OAuthProvider::Google, "imap.gmail.com", "smtp.gmail.com");
    let clients = [client(OAuthProvider::Google, None)];
    let e = sign_in(&world, &service, &request(&config, &clients))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Permission, "{e:?}");
}

#[tokio::test]
async fn somebody_elses_account_is_not_used() {
    let world = World::new();
    let config = imap(OAuthProvider::Google, "imap.gmail.com", "smtp.gmail.com");
    let clients = [client(OAuthProvider::Google, None)];
    let service = google(&world, json!({ "email": "max@example.com" }));
    let e = sign_in(&world, &service, &request(&config, &clients))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    is_discreet(&e);
    let detail = e.detail.unwrap();
    assert!(
        detail.contains("max@example.com") && detail.contains(JO),
        "both are named: {detail}"
    );
    // Unless it is known to be the same mailbox.
    let aliases = ["info@example.com".to_owned(), "max@example.com".to_owned()];
    let known = SignInRequest {
        aliases: &aliases,
        ..request(&config, &clients)
    };
    assert_eq!(
        sign_in(&world, &service, &known).await.unwrap().address(),
        Some("max@example.com")
    );
    // Google always says who it is.
    service.state().user = Value::Null;
    let e = sign_in(&world, &service, &request(&config, &clients))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Protocol, "{e:?}");
}

#[tokio::test]
async fn statements_that_were_not_made_for_this_sign_in_do_not_count() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let config = usual();
    for (claim, value) in [
        ("aud", json!("another program")),
        ("aud", json!(["another program", 1])),
        ("iss", json!("https://evil.test")),
        ("nonce", json!("of another sign-in")),
        ("exp", json!(1_000_000_000)),
    ] {
        service.state().user = json!({ "email": JO, claim: value });
        let e = sign_in(&world, &service, &request(&config, &[]))
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Protocol, "{claim} {value}: {e:?}");
    }
    let clients = service.state().clients.len();
    service.state().user = json!({ "email": JO, "aud": ["x", format!("client-{}", clients + 1)] });
    sign_in(&world, &service, &request(&config, &[]))
        .await
        .unwrap();
}

const ORGANISATION: &str =
    "https://login.microsoftonline.com/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0";

/// Microsoft's servers. `me` is the answer of Graph, first without and then with all addresses.
fn microsoft(world: &World, name: &str, me: [Value; 2]) -> Service {
    let service =
        Service::new("login.microsoftonline.com", "").at(world, &["login.microsoftonline.com"]);
    service.state().user = json!({ "iss": ORGANISATION, "preferred_username": name });
    service.state().issuer = ORGANISATION.into();
    let inner = service.clone();
    world.web("graph.microsoft.com", move |r| {
        assert_eq!(r.path, "/v1.0/me");
        let token = inner.state().access_tokens.last().cloned().unwrap();
        assert_eq!(r.headers["authorization"], format!("Bearer {token}"));
        Reply::json(
            200,
            me[usize::from(r.query.contains_key("$select"))].clone(),
        )
    });
    service
}

#[tokio::test]
async fn at_microsoft_the_name_to_sign_in_with_can_differ_from_the_address() {
    let clients = [client(OAuthProvider::Microsoft, None)];
    let graph = other(OAuthProvider::Microsoft, Incoming::Graph);
    let name = "j.doe@example.onmicrosoft.com";
    for (me, expected) in [
        (
            [
                json!({ "mail": "Jo@Example.com", "userPrincipalName": name }),
                Value::Null,
            ],
            Some("Jo@Example.com"),
        ),
        (
            [
                json!({ "mail": "john@example.com", "userPrincipalName": name }),
                json!({ "proxyAddresses": ["SMTP:john@example.com", "smtp:jo@example.com", "X500:/o=x"] }),
            ],
            Some(JO),
        ),
        (
            [
                json!({ "mail": null, "userPrincipalName": "max@example.com" }),
                json!({}),
            ],
            None,
        ),
    ] {
        let world = World::new();
        let service = microsoft(&world, name, me);
        let flow = start(&world.net().await, &request(&graph, &clients))
            .await
            .unwrap();
        assert_eq!(
            (flow.host(), flow.page_host()),
            ("login.microsoftonline.com", None)
        );
        let page = query(flow.auth_url());
        assert!(
            page["redirect_uri"].starts_with("http://localhost:"),
            "{}",
            page["redirect_uri"]
        );
        assert!(page["scope"].contains("https://graph.microsoft.com/Mail.Send"));
        let result = agree(&service, flow).await;
        match expected {
            Some(address) => assert_eq!(result.unwrap().address(), Some(address)),
            None => assert_eq!(result.unwrap_err().kind, ErrorKind::Invalid),
        }
    }
}

#[tokio::test]
async fn for_imap_at_microsoft_the_mail_server_decides() {
    let world = World::new();
    let service = microsoft(
        &world,
        "j.doe@example.onmicrosoft.com",
        [Value::Null, Value::Null],
    );
    let config = imap(
        OAuthProvider::Microsoft,
        "outlook.office365.com",
        "smtp.office365.com",
    );
    let clients = [client(OAuthProvider::Microsoft, None)];
    let signed_in = sign_in(&world, &service, &request(&config, &clients))
        .await
        .unwrap();
    assert_eq!(signed_in.address(), Some("j.doe@example.onmicrosoft.com"));
    // The token is not for Graph, so it does not go there.
    assert!(
        world
            .heard()
            .iter()
            .all(|h| h.host != "graph.microsoft.com")
    );
    assert!(!revoke(&world.net().await, signed_in.grant()).await.unwrap());
}

/// With what the table offers first, and with settings that somebody typed. Nothing that we could read
/// says whether Fastmail names the user along with a token for IMAP, as Stalwart does, whether such a
/// token opens the session, which has the name, or what its description promises. So it has to work
/// without, and to look where there is something.
#[tokio::test]
async fn at_fastmail_nobody_needs_a_client_id() {
    const HOST: &str = "api.fastmail.com";
    const ME: &str = "jo@fastmail.com";
    const IMAP: &str = "https://www.fastmail.com/dev/protocol-imap";
    const JMAP: &str = "urn:ietf:params:jmap:mail";
    const MAX: &str = "max@fastmail.com";
    let typed = imap(
        OAuthProvider::Fastmail,
        "imap.fastmail.com",
        "smtp.fastmail.com",
    );
    // The name next to the token, that in the session if it can be opened, and who has signed in.
    for (over_imap, name, session, expected) in [
        (false, None, Some(ME), Ok(Some(ME))),
        (false, None, Some(MAX), Err(ErrorKind::Invalid)),
        (false, None, Some(""), Err(ErrorKind::Protocol)),
        (true, None, None, Ok(None)),
        (true, None, Some(ME), Ok(Some(ME))),
        (true, None, Some(MAX), Err(ErrorKind::Invalid)),
        (true, Some(ME), None, Ok(Some(ME))),
        (true, Some(MAX), None, Err(ErrorKind::Invalid)),
    ] {
        let world = World::new();
        let service = Service::new(HOST, "").at(&world, &[HOST]);
        service.state().user = Value::Null;
        service.state().metadata["authorization_response_iss_parameter_supported"] = json!(false);
        if let Some(name) = name {
            service.state().more = json!({ "username": name });
        }
        let inner = service.clone();
        world.web(HOST, move |r| match (r.path.as_str(), session) {
            ("/jmap/session", Some(name)) => Reply::json(
                200,
                json!({ "username": name, "apiUrl": "/jmap/api", "capabilities": {}, "primaryAccounts": {} }),
            ),
            ("/jmap/session", None) => Reply::json(403, json!({})),
            _ => inner.state().serve(r),
        });
        let net = world.net().await;
        let found = discover(&net, &world, ME, &[]).await.unwrap();
        let (config, scope) = if over_imap {
            (&typed, IMAP)
        } else {
            (&found.candidates[0].config, JMAP)
        };
        let request = SignInRequest {
            email: ME,
            ..request(config, &[])
        };
        let flow = start(&net, &request).await.unwrap();
        assert_eq!(flow.host(), HOST);
        let asked = &query(flow.auth_url())["scope"];
        assert!(asked.split(' ').any(|s| s == scope), "{asked}");
        let result = agree(&service, flow).await;
        let who = match &result {
            Ok(signed_in) => {
                signed_in.credential(config).unwrap();
                Ok(signed_in.address())
            }
            Err(e) => Err(e.kind),
        };
        assert_eq!(
            who, expected,
            "over IMAP: {over_imap}, {name:?}, {session:?}: {result:?}"
        );
        assert_eq!(world.heard_outside("fastmail.com"), "");
    }
}

#[tokio::test]
async fn a_jmap_server_knows_all_addresses_of_the_user() {
    const URL: &str = "https://jmap.example.com/session";
    let config = other(
        custom("https://login.example.com"),
        Incoming::Jmap {
            session_url: URL.into(),
            username: JO.into(),
        },
    );
    for (name, addresses, fits) in [
        ("JO@example.com", json!([]), true),
        (
            "jo.doe@example.com",
            json!([{ "email": "jo.doe@example.com" }, { "email": JO }]),
            true,
        ),
        (
            "jo.doe@example.com",
            json!([{ "email": "*@example.com" }]),
            true,
        ),
        (
            "jo.doe@example.com",
            json!([{ "email": "*@example.org" }, { "email": null }, 7]),
            false,
        ),
        // A name that is no address says nothing.
        ("jo.doe", json!([]), true),
        ("jo.doe", json!([{ "email": "max@example.com" }]), false),
    ] {
        let world = World::new();
        let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
        service.state().user = Value::Null;
        world.web("jmap.example.com", move |r| {
            if !r
                .headers
                .get("authorization")
                .is_some_and(|a| a.starts_with("Bearer access-"))
            {
                return Reply::sign_in("Bearer");
            }
            if r.path == "/session" {
                return Reply::json(
                    200,
                    json!({
                        "username": name, "apiUrl": "/api", "capabilities": {},
                        "primaryAccounts": { "urn:ietf:params:jmap:submission": "a" },
                    }),
                );
            }
            assert!(r.path == "/api" && r.body.contains("Identity/get"));
            Reply::json(
                200,
                json!({ "methodResponses": [["Identity/get", { "list": addresses }, "0"]] }),
            )
        });
        let result = sign_in(&world, &service, &request(&config, &[])).await;
        assert_eq!(
            result.as_ref().map_err(|e| e.kind).err(),
            (!fits).then_some(ErrorKind::Invalid),
            "{name}: {result:?}"
        );
    }
}

#[tokio::test]
async fn the_page_for_user_information_is_asked_if_nothing_else_tells() {
    for (info, expected) in [
        (json!({ "sub": "1", "email": JO }), Ok(Some(JO))),
        (
            json!({ "sub": "1", "email": "max@example.com" }),
            Err(ErrorKind::Invalid),
        ),
        // It is up to the mail server then.
        (json!({ "sub": "1", "preferred_username": "jo" }), Ok(None)),
    ] {
        let world = World::new();
        let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
        service.state().user = json!({ "preferred_username": "jo" });
        service.state().metadata["userinfo_endpoint"] = "https://info.example.com/me".into();
        world.web("info.example.com", move |_| Reply::json(200, info.clone()));
        let result = sign_in(&world, &service, &request(&usual(), &[])).await;
        assert_eq!(
            result.as_ref().map(SignedIn::address).map_err(|e| e.kind),
            expected
        );
    }
}

#[tokio::test]
async fn yahoo_users_are_told_what_works_instead() {
    let world = World::new();
    let config = imap(
        OAuthProvider::Yahoo,
        "imap.mail.yahoo.com",
        "smtp.mail.yahoo.com",
    );
    let clients = [client(OAuthProvider::Yahoo, None)];
    let e = start(&world.net().await, &request(&config, &clients))
        .await
        .unwrap_err();
    assert!(e.kind == ErrorKind::Unsupported && e.message.contains("app password"));
    assert!(world.heard().is_empty());
}

#[tokio::test]
async fn nobody_gets_a_token_only_because_the_settings_say_so() {
    let world = World::new();
    let service = Service::new("login.hoster.test", JO).at(&world, &["login.hoster.test"]);
    let config = imap(
        custom("https://login.hoster.test"),
        "imap.example.com",
        "smtp.hoster.test",
    );
    let net = world.net().await;
    let e = start(&net, &request(&config, &[])).await.unwrap_err();
    assert!(
        e.kind == ErrorKind::Permission && e.message.contains("imap.example.com"),
        "{e:?}"
    );
    assert!(service.state().clients.is_empty());
    // The user agrees, or the service says that the server is one of its own.
    let confirmed = ["IMAP.example.com.".to_owned()];
    let agreed = SignInRequest {
        confirmed: &confirmed,
        ..request(&config, &[])
    };
    let signed_in = sign_in(&world, &service, &agreed).await.unwrap();
    assert!(signed_in.credential(&config).is_ok());
    assert!(
        signed_in
            .credential(&imap(
                custom("https://login.hoster.test"),
                "x.example.com",
                "smtp.hoster.test"
            ))
            .is_err()
    );
    service.state().metadata["protected_resources"] = json!(["imap.example.com"]);
    assert!(start(&net, &request(&config, &[])).await.is_ok());
}

#[tokio::test]
async fn an_answer_in_the_name_of_somebody_else_changes_nothing() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let config = usual();
    let flow = start(&world.net().await, &request(&config, &[]))
        .await
        .unwrap();
    let back = service.consent(flow.auth_url());
    let page = tokio::spawn(async move {
        let state = query(&back)["state"].clone();
        for forged in [
            back.replace(&state, "AAAAAAAAAAAAAAAAAAAAAA"),
            back.replace("login.example.com", "evil.test"),
            back.replace("code=", "error=access_denied&was="),
            // Without a name, which this service always gives.
            back.split("&iss=")
                .next()
                .unwrap()
                .replace("code-", "evil-"),
        ] {
            // A refusal in the right form is an answer, so it goes without the state.
            let forged = if forged.contains("error=") {
                forged.replace(&state, "x")
            } else {
                forged
            };
            assert!(
                visit(&forged).await.unwrap().starts_with("HTTP/1.1 400 "),
                "{forged}"
            );
        }
        let page = visit(&back).await.unwrap();
        // The same answer a second time finds nobody.
        assert!(visit(&back).await.is_err());
        page
    });
    assert_eq!(flow.finish().await.unwrap().address(), Some(JO));
    assert!(page.await.unwrap().contains("Go back to Postrider"));
    assert_eq!(service.state().asked.len(), 1);
}

#[tokio::test]
async fn a_user_who_does_not_agree_is_understood() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let flow = start(&world.net().await, &request(&usual(), &[]))
        .await
        .unwrap();
    let back = service
        .consent(flow.auth_url())
        .replace("code=code-1", "error=access_denied&error_description=evil");
    let (result, page) = tokio::join!(flow.finish(), visit(&back));
    let e = result.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Permission);
    is_discreet(&e);
    assert!(!page.unwrap().contains("evil"));
    assert!(service.state().asked.is_empty());
}

#[tokio::test]
async fn trouble_with_the_code_is_told_apart() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let config = usual();
    for (fate, expected) in [
        (
            Fate::Is(Reply::json(
                400,
                json!({ "error": "invalid_grant", "error_description": "evil" }),
            )),
            ErrorKind::Auth,
        ),
        (
            Fate::Is(Reply::json(401, json!({ "error": "invalid_client" }))),
            ErrorKind::Auth,
        ),
        (Fate::Is(Reply::new(500, "evil")), ErrorKind::Network),
        (
            Fate::Is(Reply::new(503, "").with("Retry-After", "60")),
            ErrorKind::RateLimited,
        ),
        (Fate::Is(Reply::ok("<html>evil")), ErrorKind::Protocol),
        (
            Fate::Is(Reply::redirect("https://evil.test/token")),
            ErrorKind::Network,
        ),
        (
            Fate::Is(Reply::ok(vec![b' '; 300_000])),
            ErrorKind::Protocol,
        ),
        (Fate::Lost, ErrorKind::Network),
    ] {
        service.state().next.push_back(fate);
        let e = sign_in(&world, &service, &request(&config, &[]))
            .await
            .unwrap_err();
        assert_eq!(e.kind, expected, "{e:?}");
        is_discreet(&e);
    }
    assert!(world.heard().iter().all(|h| h.host == LOGIN));
    // Access for an hour is no use to a mail client.
    service.state().gives_refresh_tokens = false;
    let e = sign_in(&world, &service, &request(&config, &[]))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
}

#[tokio::test]
async fn giving_up_closes_the_door() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let config = usual();
    let net = world.net().await;
    // Before and while waiting for the browser.
    let flow = start(&net, &request(&config, &[])).await.unwrap();
    let back = service.consent(flow.auth_url());
    drop(flow);
    assert!(visit(&back).await.is_err());
    let flow = start(&net, &request(&config, &[])).await.unwrap();
    let back = service.consent(flow.auth_url());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), flow.finish())
            .await
            .is_err()
    );
    assert!(visit(&back).await.is_err());
    assert!(service.state().asked.is_empty());
}

#[tokio::test]
async fn nobody_waits_for_ever() {
    let world = World::new();
    let _service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let flow = start(&world.net().await, &request(&usual(), &[]))
        .await
        .unwrap();
    let back = query(flow.auth_url())["redirect_uri"].clone();
    // From here on time passes as soon as nobody has anything to do.
    tokio::time::pause();
    let started = Instant::now();
    let e = flow.finish().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(
        (590..=600).contains(&started.elapsed().as_secs()),
        "{:?}",
        started.elapsed()
    );
    assert!(visit(&back).await.is_err());
}

#[tokio::test]
async fn services_that_describe_themselves_badly_are_refused() {
    for (name, value) in [
        ("issuer", json!("https://evil.test")),
        ("token_endpoint", json!("http://login.example.com/token")),
        ("authorization_endpoint", json!("javascript:alert(1)")),
        ("registration_endpoint", json!("file:///etc/passwd")),
        ("code_challenge_methods_supported", json!(["plain"])),
    ] {
        let world = World::new();
        let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
        service.state().metadata[name] = value;
        let e = start(&world.net().await, &request(&usual(), &[]))
            .await
            .unwrap_err();
        assert!(
            matches!(e.kind, ErrorKind::Protocol | ErrorKind::Unsupported),
            "{name}: {e:?}"
        );
        assert!(service.state().clients.is_empty());
    }
    // Nor are redirects followed, which would make somebody else the service.
    let world = World::new();
    world.web(LOGIN, |r| {
        Reply::redirect(&format!("https://evil.test{}", r.path))
    });
    let _evil = Service::new("evil.test", JO).at(&world, &["evil.test"]);
    assert!(
        start(&world.net().await, &request(&usual(), &[]))
            .await
            .is_err()
    );
    assert_eq!(world.heard_outside("example.com"), "");
}

#[tokio::test]
async fn access_is_given_back() {
    let world = World::new();
    let service = Service::new(LOGIN, JO).at(&world, &[LOGIN]);
    let signed_in = sign_in(&world, &service, &request(&usual(), &[]))
        .await
        .unwrap();
    // If that does not work, it is not kept a secret.
    let net = world.net().await;
    let down = Reply::new(503, "");
    service.state().next.push_back(Fate::Is(down));
    let e = revoke(&net, signed_in.grant()).await.unwrap_err();
    assert!(e.kind.is_transient(), "{e:?}");
    assert!(revoke(&net, signed_in.grant()).await.unwrap());
    let state = service.state();
    assert!(state.refresh_tokens.contains(&state.revoked[0]["token"]));
    assert_eq!(state.revoked[0]["client_id"], "client-1");
}
