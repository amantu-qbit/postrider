//! The built interface, from the disk, so that a new build shows after a reload.

use axum::body::Body;
use axum::http::{Response, StatusCode, header};
use std::path::{Component, Path, PathBuf};

/// The policy of the desktop program, with the addresses of this one.
pub fn policy(origin: &str) -> String {
    let events = origin.replacen("http", "ws", 1);
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; \
         connect-src 'self' {events}; frame-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'"
    )
}

/// `path` as in the request, beginning with a slash.
pub async fn serve(folder: &Path, path: &str, policy: &str) -> Response<Body> {
    let Some((file, kind)) = find(folder, path) else {
        return plain(StatusCode::NOT_FOUND, "Not found");
    };
    let Ok(content) = tokio::fs::read(file).await else {
        return plain(StatusCode::NOT_FOUND, "Not found");
    };
    let answer = Response::builder()
        .header(header::CONTENT_TYPE, kind)
        .header(header::CONTENT_SECURITY_POLICY, policy)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(content));
    answer.unwrap_or_else(|_| plain(StatusCode::INTERNAL_SERVER_ERROR, "Cannot answer"))
}

pub fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut answer = Response::new(Body::from(text));
    *answer.status_mut() = status;
    answer
}

/// Only plain names below the folder, and only kinds of files the build produces.
fn find(folder: &Path, path: &str) -> Option<(PathBuf, &'static str)> {
    let path = Path::new(match path.trim_start_matches('/') {
        "" => "index.html",
        path => path,
    });
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let kind = match path.extension()?.to_str()? {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "json" => "application/json",
        _ => return None,
    };
    Some((folder.join(path), kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_outside_the_folder_can_be_reached() {
        let find = |path| find(Path::new("/ui"), path).map(|(p, _)| p);
        assert_eq!(find("/"), Some("/ui/index.html".into()));
        assert_eq!(
            find("/assets/index-1.js"),
            Some("/ui/assets/index-1.js".into())
        );
        assert_eq!(find("//etc/hosts.html"), Some("/ui/etc/hosts.html".into()));
        for bad in [
            "/../secret.html",
            "/a/../../b.js",
            "/assets",
            "/x.exe",
            "/.html",
            "/a%2f..%2fb",
        ] {
            assert_eq!(find(bad), None, "{bad}");
        }
    }
}
