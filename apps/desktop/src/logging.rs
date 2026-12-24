//! What goes to standard error. Nothing is written to a file.
//!
//! Only our own crates are listened to. They promise not to log addresses, subjects, content or
//! credentials; the libraries for HTTP and D-Bus promise no such thing and print whole messages when
//! asked for everything.

use std::panic::PanicHookInfo;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::{FilterExt as _, Targets, filter_fn};
use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};
use tracing_subscriber::util::SubscriberInitExt as _;

/// Quiet unless something is wrong. `POSTRIDER_LOG` takes a level (`debug`) or a list
/// (`pr_engine=debug,info`).
pub fn start() {
    let wanted = std::env::var("POSTRIDER_LOG").unwrap_or_default();
    let filter = levels(&wanted).and(filter_fn(|m| is_ours(m.target())));
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(filter);
    let _ = tracing_subscriber::registry().with(layer).try_init();
    std::panic::set_hook(Box::new(|info| eprintln!("{}", describe(info))));
}

fn levels(wanted: &str) -> Targets {
    match wanted.parse::<Targets>() {
        Ok(targets) if !wanted.trim().is_empty() => targets,
        _ => Targets::new().with_default(LevelFilter::WARN),
    }
}

fn is_ours(target: &str) -> bool {
    target.starts_with("postrider") || target.starts_with("pr_")
}

/// The message of a panic often contains the data that caused it, which may be somebody's mail.
fn describe(info: &PanicHookInfo<'_>) -> String {
    match info.location() {
        Some(l) => format!(
            "postrider: internal error at {}:{}:{}",
            l.file(),
            l.line(),
            l.column()
        ),
        None => "postrider: internal error".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::Level;

    #[test]
    fn only_our_own_crates_are_heard() {
        assert!(is_ours("pr_engine::outbox") && is_ours("postrider::window"));
        for other in ["zbus::connection", "hyper::proto", "rustls", "tokio", "wry"] {
            assert!(!is_ours(other), "{other}");
        }
    }

    #[test]
    fn quiet_unless_told_otherwise() {
        for nothing in ["", "  ", "=,=nonsense="] {
            let t = levels(nothing);
            assert!(t.would_enable("pr_store", &Level::WARN), "{nothing}");
            assert!(!t.would_enable("pr_store", &Level::INFO), "{nothing}");
        }
        assert!(levels("debug").would_enable("pr_imap", &Level::DEBUG));
        let one = levels("pr_engine=debug,info");
        assert!(
            one.would_enable("pr_engine::sync", &Level::DEBUG)
                && !one.would_enable("pr_imap", &Level::DEBUG)
        );
    }
}
