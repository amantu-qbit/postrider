//! Listening for changes on the server.

use super::Account;
use super::backoff::{Backoff, Patience, refuses_us};
use crate::session::Session;
use pr_types::{ErrorKind, RemoteSignal};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// A server that ends the connection sooner than this has a problem, although it said it listens.
const STABLE: Duration = Duration::from_secs(60);
/// A server that cannot announce changes may be able to later: often it is something in between that
/// keeps announcements back.
const ASK_AGAIN: Duration = Duration::from_secs(60 * 60);

/// Runs until the account is stopped. Has its own connection and its own patience: as long as the
/// server does not listen, the worker asks more often.
pub(super) async fn run(session: Arc<Session>, account: Arc<Account>) {
    let mut online = account.online.subscribe();
    let mut scopes = account.scopes.subscribe();
    let mut generation = account.generation.subscribe();
    let mut backoff = Backoff::default();
    // The server has said that it cannot listen, or that it does not let us. When that changes, the
    // provider wants other intervals.
    let mut is_silent = false;
    loop {
        // Without the worker's connection there is no point in trying another one.
        if online.wait_for(|o| *o).await.is_err()
            || scopes.wait_for(|s| !s.is_empty()).await.is_err()
        {
            return;
        }
        generation.mark_unchanged();
        account.listens(false);
        let list = scopes.borrow_and_update().clone();
        let (tx, mut signals) = mpsc::channel(16);
        let began = Instant::now();
        let watching = account.link.provider.watch(&list, tx);
        tokio::pin!(watching);
        let ended = loop {
            tokio::select! {
                // What was reported before the end still counts.
                biased;
                Some(signal) = signals.recv() => {
                    if matches!(signal, RemoteSignal::Listening) && std::mem::take(&mut is_silent) {
                        account.selection_changed();
                    }
                    heard(&account, &list, signal);
                }
                result = &mut watching => break Some(result),
                changed = scopes.changed() => match changed {
                    Ok(()) => break None,
                    Err(_) => return,
                },
                // This connection may have died while the computer was asleep.
                _ = generation.changed() => break None,
                gone = online.wait_for(|o| !*o) => match gone {
                    Ok(_) => break None,
                    Err(_) => return,
                },
            }
        };
        let Some(result) = ended else { continue };
        account.listens(false);
        if began.elapsed() >= session.pace(STABLE) {
            backoff.reset();
        }
        let error = match result {
            Err(e) if e.kind == ErrorKind::Unsupported => {
                if !std::mem::replace(&mut is_silent, true) {
                    account.selection_changed();
                }
                tokio::select! {
                    // Another set of mailboxes may be within what the server can do, or another
                    // network may let it through.
                    changed = scopes.changed() => if changed.is_err() { return },
                    _ = generation.changed() => {}
                    () = tokio::time::sleep(session.pace(ASK_AGAIN)) => {}
                }
                continue;
            }
            Err(e) => e,
            Ok(()) => pr_types::Error::network("The server ended the connection"),
        };
        tracing::debug!(account = account.id.0, kind = ?error.kind, "watch ended");
        // It may not be about listening alone. The worker has nothing to do and would find that out only the next
        // time it asks for mail, minutes later.
        account.due.ask(|w| match error.kind {
            ErrorKind::RateLimited => w.limited = true,
            // An account that was blocked is something that the server does not permit.
            kind if refuses_us(kind) || kind == ErrorKind::Permission => w.doubt = true,
            // The network may be gone.
            _ => w.check = true,
        });
        tokio::select! {
            () = tokio::time::sleep(session.pace(backoff.failed(&error, Patience::with(&error)))) => {}
            _ = generation.changed() => if error.is_transient() { backoff.reset() },
        }
    }
}

fn heard(account: &Account, list: &[pr_types::SyncScope], signal: RemoteSignal) {
    if matches!(signal, RemoteSignal::Listening) {
        account.listens(true);
    }
    account.due.ask(|w| match signal {
        RemoteSignal::Changed { scopes } => w.scopes.extend(scopes),
        RemoteSignal::MailboxesChanged => w.mailboxes = true,
        // Whatever happened between the last look and now was not announced to anybody.
        RemoteSignal::Listening => {
            w.mailboxes = true;
            w.ask.extend(list.iter().map(|s| s.id.clone()));
        }
    });
}
