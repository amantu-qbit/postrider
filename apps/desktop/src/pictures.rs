//! The address `mail://localhost`, under which the interface finds the pictures in messages.

use crate::shell::Shell;
use pr_engine::Resource;
use std::borrow::Cow;
use std::sync::Arc;
use tauri::http::{Method, Request, Response, StatusCode, header};
use tauri::{Manager as _, UriSchemeContext, UriSchemeResponder, Wry};

pub const SCHEME: &str = "mail";

/// Prefix of all addresses, as the interface puts them into a message.
pub const fn base() -> &'static str {
    // WebView2 knows no schemes of our own.
    if cfg!(windows) {
        "http://mail.localhost"
    } else {
        "mail://localhost"
    }
}

pub fn serve(
    ctx: UriSchemeContext<'_, Wry>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let ours = ctx.webview_label() == crate::window::LABEL;
    let shell = ctx.app_handle().state::<Arc<Shell>>().inner().clone();
    tauri::async_runtime::spawn(async move {
        let found = if !ours {
            empty(StatusCode::FORBIDDEN)
        } else if request.method() != Method::GET {
            empty(StatusCode::METHOD_NOT_ALLOWED)
        } else {
            match shell.engine().await {
                Ok(engine) => {
                    engine
                        .resource(request.uri().path_and_query().map_or("/", |p| p.as_str()))
                        .await
                }
                Err(_) => empty(StatusCode::SERVICE_UNAVAILABLE),
            }
        };
        responder.respond(response(found));
    });
}

fn empty(status: StatusCode) -> Resource {
    Resource {
        status: status.as_u16(),
        content_type: "application/octet-stream",
        body: Vec::new(),
    }
}

fn response(found: Resource) -> Response<Cow<'static, [u8]>> {
    let answer = Response::builder()
        .status(found.status)
        .header(header::CONTENT_TYPE, found.content_type)
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Cow::Owned(found.body));
    answer.unwrap_or_else(|_| {
        let mut broken = Response::new(Cow::Borrowed(&[][..]));
        *broken.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        broken
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_answer_carries_its_restrictions() {
        for (status, content_type) in [
            (200, "image/png"),
            (403, "text/plain"),
            (7, "image/png"),
            (200, "a\nb"),
        ] {
            let r = response(Resource {
                status,
                content_type,
                body: vec![1],
            });
            if r.status() == 500 {
                assert!(r.body().is_empty());
                continue;
            }
            assert_eq!(
                r.headers()["content-security-policy"],
                "sandbox; default-src 'none'"
            );
            assert_eq!(r.headers()["x-content-type-options"], "nosniff");
            assert_eq!(r.headers()["cache-control"], "no-store");
            assert_eq!(
                (
                    r.status().as_u16(),
                    r.headers()["content-type"].to_str().unwrap()
                ),
                (status, content_type)
            );
        }
    }
}
