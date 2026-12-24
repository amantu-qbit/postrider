//! How the program is doing: for the page that shows it, and for a report that the user may send to
//! somebody. Nothing in it says who they are or which servers they use, except in the words of an error.

use crate::session::Session;
use pr_types::api::{Account, AccountDiagnostics, Diagnostics};
use pr_types::{Incoming, Outgoing, ProviderCaps, Result, ServerConfig};
use std::sync::Arc;
use std::time::Duration;

/// Names of features come from the servers, some of them.
const MAX_FEATURES: usize = 60;
const MAX_FEATURE: usize = 200;

/// `app.diagnostics`
pub(crate) async fn diagnostics(s: &Arc<Session>, uptime: Duration) -> Result<Diagnostics> {
    let (numbers, rows) = tokio::try_join!(s.store.statistics(), s.store.accounts())?;
    Ok(Diagnostics {
        version: s.options.version.clone(),
        uptime_secs: uptime.as_secs(),
        memory_bytes: memory().await,
        database_bytes: numbers.database_bytes,
        files_bytes: numbers.file_bytes,
        messages: numbers.messages,
        threads: numbers.conversations,
        queued_operations: u32::try_from(numbers.queued).unwrap_or(u32::MAX),
        problems: s.timers.problems(),
        accounts: rows.iter().map(|row| about(s, row)).collect(),
    })
}

/// What this process occupies in memory, or 0 if the system does not say. It is a file on Linux, and a call
/// that returns at once elsewhere.
async fn memory() -> u64 {
    let read =
        || share().or_else(|| u64::try_from(memory_stats::memory_stats()?.physical_mem).ok());
    tokio::task::spawn_blocking(read)
        .await
        .ok()
        .flatten()
        .unwrap_or(0)
}

/// Its share of all memory. Of a library that several programs use, each of them has a part, so that the numbers of
/// all programs together are what is in use. The usual number counts such libraries in full for everybody, and with
/// those that show a window it is mostly about them.
#[cfg(target_os = "linux")]
fn share() -> Option<u64> {
    let all = std::fs::read_to_string("/proc/self/smaps_rollup").ok()?;
    let line = all.lines().find_map(|l| l.strip_prefix("Pss:"))?;
    let kilobytes: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kilobytes << 10)
}

#[cfg(not(target_os = "linux"))]
const fn share() -> Option<u64> {
    None
}

fn about(s: &Session, row: &Account) -> AccountDiagnostics {
    let protocol = match row.config.incoming {
        Incoming::Imap { .. } => "imap",
        Incoming::Pop3 { .. } => "pop3",
        Incoming::Jmap { .. } => "jmap",
        Incoming::Graph => "graph",
        Incoming::Ews { .. } => "ews",
    };
    // One whose settings make no sense is stored, but does not run.
    let running = s.account(row.id).ok();
    let connected = row.enabled && running.as_ref().is_some_and(|a| a.is_online());
    let caps = running
        .as_ref()
        .map_or_else(|| row.caps.clone(), |a| a.caps());
    let status = running.as_ref().map(|a| a.status());
    AccountDiagnostics {
        account_id: row.id,
        protocol: protocol.into(),
        connected,
        push: connected && running.as_ref().is_some_and(|a| a.is_listening()),
        tls: running
            .filter(|_| connected)
            .and_then(|a| a.link.provider.security()),
        caps: without_names(caps, row),
        last_sync: status.as_ref().and_then(|s| s.last_sync),
        last_error: status.and_then(|s| s.error),
    }
}

/// A feature can be named after the server, or after its maker's web site.
fn without_names(mut caps: ProviderCaps, row: &Account) -> ProviderCaps {
    let hosts = hosts(row);
    caps.features.retain(|f| {
        let f = f.to_lowercase();
        f.len() <= MAX_FEATURE
            && !f.contains('@')
            && !f.contains("://")
            && !hosts.iter().any(|h| f.contains(h))
    });
    caps.features.truncate(MAX_FEATURES);
    caps
}

fn hosts(row: &Account) -> Vec<String> {
    let host = |server: &ServerConfig| server.host.clone();
    let of_url = |url: &str| {
        url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
    };
    let mut all: Vec<Option<String>> = vec![
        row.email
            .rsplit_once('@')
            .map(|(_, domain)| domain.to_owned()),
    ];
    all.push(match &row.config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => Some(host(server)),
        Incoming::Jmap {
            session_url: url, ..
        }
        | Incoming::Ews { url, .. } => of_url(url),
        Incoming::Graph => None,
    });
    if let Outgoing::Smtp { server } = &row.config.outgoing {
        all.push(Some(host(server)));
    }
    all.push(row.config.sieve.as_ref().map(host));
    all.into_iter()
        .flatten()
        .filter(|h| !h.is_empty())
        .map(|h| h.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests;
