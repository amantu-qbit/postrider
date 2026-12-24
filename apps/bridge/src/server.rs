//! The addresses the bridge answers.

use crate::files;
use crate::guard::Guard;
use crate::host::{Keychain, Opened, TestHost};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Request, State};
use axum::http::{HeaderValue, Method, Response, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::routing::{any, get, post};
use pr_engine::Engine;
use pr_types::api::{self, AppEvent};
use pr_types::{ApiError, Error, ErrorKind};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Notify, broadcast};

/// Pasted pictures travel in the request.
const LARGEST_REQUEST: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct Shared {
    pub engine: Engine,
    pub host: Arc<TestHost>,
    pub guard: Arc<Guard>,
    pub ui: Arc<Path>,
    /// Events made up by tests, on their way to every page.
    pub events: broadcast::Sender<AppEvent>,
    pub stop: Arc<Notify>,
}

type Answer = Response<Body>;

pub fn router(shared: Shared) -> Router {
    Router::new()
        .route("/rpc/{method}", post(rpc))
        .route("/events", get(events))
        .route("/shell/active", post(active))
        .route("/test/allow", post(allow))
        .route("/test/event", post(event))
        .route("/test/keychain", post(keychain))
        .route("/test/opened", post(opened))
        .route("/test/stop", post(stop))
        .route("/test/trim", post(trim))
        .route("/test/wake", post(wake))
        .route("/part/{*rest}", get(picture))
        .route("/draft/{*rest}", get(picture))
        .route("/img/{*rest}", get(picture))
        .fallback(any(page))
        .layer(DefaultBodyLimit::max(LARGEST_REQUEST))
        .layer(middleware::from_fn_with_state(shared.clone(), check))
        .with_state(shared)
}

async fn check(State(s): State<Shared>, request: Request, next: Next) -> Answer {
    let headers = request.headers();
    if !s.guard.is_from_here(headers) {
        return files::plain(StatusCode::FORBIDDEN, "Not from here");
    }
    if let Some(token) = request.uri().query().and_then(|q| q.strip_prefix("token=")) {
        return enter(&s, &request, token);
    }
    if !s.guard.has_token(headers) {
        return files::plain(
            StatusCode::FORBIDDEN,
            "Open the address that pr-bridge printed",
        );
    }
    next.run(request).await
}

/// Trade the token in the address for a cookie, and take it out of the address.
fn enter(s: &Shared, request: &Request, token: &str) -> Answer {
    if request.method() != Method::GET || request.uri().path() != "/" || !s.guard.knows(token) {
        return files::plain(StatusCode::FORBIDDEN, "This address is not valid any more");
    }
    let mut answer = files::plain(StatusCode::SEE_OTHER, "");
    answer
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static("/"));
    answer
        .headers_mut()
        .insert(header::SET_COOKIE, s.guard.cookie());
    answer
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    answer
}

async fn page(State(s): State<Shared>, method: Method, uri: Uri) -> Answer {
    if method != Method::GET {
        return files::plain(StatusCode::METHOD_NOT_ALLOWED, "Only GET");
    }
    files::serve(&s.ui, uri.path(), &files::policy(&s.guard.origin())).await
}

async fn rpc(State(s): State<Shared>, UrlPath(method): UrlPath<String>, params: String) -> Answer {
    match api::dispatch(&s.engine, &method, &params).await {
        Ok(result) => json(StatusCode::OK, String::from(Box::<str>::from(result))),
        Err(e) => refuse(&e),
    }
}

async fn picture(State(s): State<Shared>, uri: Uri) -> Answer {
    let found = s
        .engine
        .resource(uri.path_and_query().map_or("/", |p| p.as_str()))
        .await;
    let answer = Response::builder()
        .status(found.status)
        .header(header::CONTENT_TYPE, found.content_type)
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(found.body));
    answer.unwrap_or_else(|_| files::plain(StatusCode::INTERNAL_SERVER_ERROR, "Cannot answer"))
}

async fn events(State(s): State<Shared>, upgrade: WebSocketUpgrade) -> Answer {
    // Subscribed before the page hears that it is connected, so that nothing falls in between.
    let engine = s.engine.events();
    let made_up = s.events.subscribe();
    upgrade.on_upgrade(move |socket| pass_on(socket, engine, made_up))
}

async fn pass_on(
    mut socket: WebSocket,
    mut engine: pr_engine::Events,
    mut made_up: broadcast::Receiver<AppEvent>,
) {
    loop {
        let event = tokio::select! {
            event = engine.next() => event,
            event = made_up.recv() => event.ok(),
            // The page says nothing. This is how one hears that it is gone.
            message = socket.recv() => match message {
                Some(Ok(_)) => continue,
                _ => return,
            },
        };
        let Some(text) = event.and_then(|e| serde_json::to_string(&e).ok()) else {
            return;
        };
        if socket.send(Message::Text(text.into())).await.is_err() {
            return;
        }
    }
}

async fn active(State(s): State<Shared>) -> Answer {
    s.engine.active();
    done()
}

/// `{"paths": [...]}`: as if the user had chosen these files or folders.
async fn allow(State(s): State<Shared>, body: Bytes) -> Answer {
    #[derive(Deserialize)]
    struct Paths {
        paths: Vec<PathBuf>,
    }
    with(&body, |Paths { paths }| {
        paths.into_iter().for_each(|p| s.engine.allow_path(p))
    })
}

/// An [`AppEvent`]: every page gets it, as if it came from the engine or the desktop.
async fn event(State(s): State<Shared>, body: Bytes) -> Answer {
    with(&body, |event: AppEvent| drop(s.events.send(event)))
}

/// `"file"`, `"missing"` or `"broken"`, from now on.
async fn keychain(State(s): State<Shared>, body: Bytes) -> Answer {
    let kind = serde_json::from_slice::<String>(&body)
        .ok()
        .and_then(|n| Keychain::named(&n));
    match kind {
        Some(kind) => {
            s.host.set_keychain(kind);
            done()
        }
        None => refuse(&Error::invalid("There is no such keychain").into()),
    }
}

/// The pages and files the engine wanted to open since the last call: `[{"url": …}, {"file": …}]`.
async fn opened(State(s): State<Shared>) -> Answer {
    let list: Vec<Opened> = s.host.take_opened();
    match serde_json::to_string(&list) {
        Ok(text) => json(StatusCode::OK, text),
        Err(_) => refuse(&Error::internal("Not a readable path").into()),
    }
}

async fn stop(State(s): State<Shared>) -> Answer {
    s.stop.notify_one();
    done()
}

async fn trim(State(s): State<Shared>) -> Answer {
    s.engine.trim();
    done()
}

async fn wake(State(s): State<Shared>) -> Answer {
    s.engine.wake();
    done()
}

fn with<T: for<'a> Deserialize<'a>>(body: &[u8], act: impl FnOnce(T)) -> Answer {
    match serde_json::from_slice(body) {
        Ok(value) => {
            act(value);
            done()
        }
        Err(_) => refuse(&Error::invalid("Not what this address takes").into()),
    }
}

fn done() -> Answer {
    json(StatusCode::OK, "null".into())
}

fn refuse(e: &ApiError) -> Answer {
    let status = match e.kind {
        ErrorKind::Internal | ErrorKind::Storage => StatusCode::INTERNAL_SERVER_ERROR,
        ErrorKind::Locked => StatusCode::LOCKED,
        ErrorKind::NotFound => StatusCode::NOT_FOUND,
        ErrorKind::Permission => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_REQUEST,
    };
    json(
        status,
        serde_json::to_string(e).unwrap_or_else(|_| "null".into()),
    )
}

fn json(status: StatusCode, text: String) -> Answer {
    let mut answer = Response::new(Body::from(text));
    *answer.status_mut() = status;
    let headers = answer.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    answer
}
