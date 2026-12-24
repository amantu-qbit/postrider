//! The parts of this crate, put together.

use crate::{
    apply, content,
    facts::Facts,
    google, keywords, mailboxes,
    pool::{Lane, Lease, Pool, on_connection},
    quirks::Quirks,
    quota,
    scopes::{self, Hearing},
    search,
    session::{Caps, Connector, LONG},
    sync::{self, Job},
    watch,
    wire::command::Command,
};
use async_trait::async_trait;
use pr_net::NetContext;
use pr_types::{
    BackfillReport, ContentRequest, ContentSink, CredentialSource, MailProvider, OpOutcome,
    Priority, ProviderCaps, Quota, RemoteMailbox, RemoteMessage, RemoteOp, RemotePart, RemoteQuery,
    RemoteRef, RemoteSignal, Result, ServerConfig, SyncContext, SyncReport, SyncScope, SyncState,
};
use std::sync::Arc;
use tokio::{io::AsyncWrite, sync::mpsc};

/// A mail account on an IMAP server.
pub struct ImapProvider {
    pool: Pool,
    facts: Facts,
    host: String,
}

impl std::fmt::Debug for ImapProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImapProvider")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

impl ImapProvider {
    /// Nothing is connected until something is needed.
    pub fn new(
        net: NetContext,
        server: ServerConfig,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        let host = server.host.clone();
        Self {
            pool: Pool::new(Connector::new(net, server, credentials)),
            facts: Facts::default(),
            host,
        }
    }

    fn known_caps(&self) -> Caps {
        self.pool.connector.memory.after_login().unwrap_or_default()
    }

    fn hearing(&self) -> Hearing {
        let caps = self.known_caps();
        if self.pool.is_without_push() || !caps.has("IDLE") && !caps.is_empty() {
            Hearing::Nothing
        } else if caps.has("NOTIFY") || caps.condstore() {
            Hearing::Everything
        } else {
            Hearing::Most
        }
    }

    async fn on_scope<'a>(
        &'a self,
        lease: &'a mut Lease<'_>,
        scope: &'a SyncScope,
        ctx: &'a dyn SyncContext,
        backwards: bool,
    ) -> Result<(SyncReport, BackfillReport)> {
        let mailbox = scopes::mailbox_of(lease.session(), &self.facts, &scope.id).await?;
        let wanted = lease.wanted();
        let job = Job {
            s: lease.session(),
            facts: &self.facts,
            ctx,
            scope,
            labels: scope.id == google::LABEL,
            mailbox: &mailbox,
            hurry: &wanted,
        };
        if backwards {
            Ok((SyncReport::default(), sync::backfill(job).await?))
        } else {
            let report = sync::sync(job).await?;
            // The store may just have been told that messages are gone which are only marked.
            if !report.more
                && let Err(e) = apply::finish(lease.session(), &self.facts, &mailbox).await
            {
                tracing::debug!(kind = ?e.kind, "messages that are marked as deleted could not be removed");
            }
            Ok((report, BackfillReport::default()))
        }
    }
}

fn capabilities(caps: &Caps, keywords: bool, quirks: Quirks, is_google: bool) -> ProviderCaps {
    let mut features = caps.notable();
    if caps.is_google() && !is_google {
        features.push("Google with folders, because \"All Mail\" is hidden from IMAP".into());
    }
    ProviderCaps {
        multi_mailbox: is_google,
        keywords,
        push: caps.has("IDLE"),
        server_search: true,
        server_threads: caps.is_google() || caps.has("OBJECTID") || caps.has("OBJECTID+"),
        quota: caps.has("QUOTA"),
        submission: false,
        auto_saves_sent: caps.is_google() || quirks.keeps_sent,
        vacation: false,
        create_mailboxes: true,
        drop_box: false,
        features,
    }
}

#[async_trait]
impl MailProvider for ImapProvider {
    async fn verify(&self) -> Result<ProviderCaps> {
        on_connection!(self.pool, Lane::Bulk, |lease| async {
            let s = lease.session();
            let is_google =
                s.caps.is_google() && mailboxes::layout(s, &self.facts).await?.google.is_some();
            let keywords = match self.facts.keywords() {
                Some(k) => {
                    s.ask(Command::new("NOOP"), LONG).await??;
                    k
                }
                None => {
                    // Whether there can be keywords is said when a mailbox is opened, and only
                    // then.
                    s.ask(Command::open("INBOX", false, s.utf8, ""), LONG)
                        .await??;
                    let k = s
                        .selected
                        .as_ref()
                        .is_some_and(crate::session::Selected::new_keywords);
                    self.facts.set_keywords(k);
                    k
                }
            };
            Ok(capabilities(&s.caps, keywords, s.quirks, is_google))
        }
        .await)
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        let list = on_connection!(self.pool, Lane::Bulk, |lease| mailboxes::list(
            lease.session(),
            &self.facts
        )
        .await)?;
        self.facts.set_listed(&list);
        Ok(list)
    }

    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        // This is what the store has, perhaps from an earlier time.
        keywords::remember(mailboxes, &self.facts);
        self.facts.change_names(|names| names.add(mailboxes));
        scopes::scopes(mailboxes, self.hearing())
    }

    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        on_connection!(self.pool, Lane::Bulk, |lease| scopes::changed(
            lease.session(),
            &self.facts,
            scopes
        )
        .await)
    }

    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        on_connection!(self.pool, Lane::Bulk, |lease| self
            .on_scope(lease, scope, ctx, false)
            .await
            .map(|r| r.0))
    }

    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        on_connection!(self.pool, Lane::Bulk, |lease| self
            .on_scope(lease, scope, ctx, true)
            .await
            .map(|r| r.1))
    }

    async fn watch(&self, scopes: &[SyncScope], signals: mpsc::Sender<RemoteSignal>) -> Result<()> {
        watch::watch(&self.pool, &self.facts, scopes, &signals).await
    }

    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        if refs.is_empty() {
            return Ok(Vec::new());
        }
        on_connection!(self.pool, Lane::Interactive, |lease| {
            content::messages(lease.session(), &self.facts, refs).await
        })
    }

    async fn fetch_content(
        &self,
        requests: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        let mut texts = content::Texts::new(&requests, sink).await?;
        if texts.is_done() {
            return Ok(());
        }
        on_connection!(self.pool, Lane::of(priority), |lease| texts
            .fetch(lease.session())
            .await)
    }

    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        on_connection!(self.pool, Lane::of(priority), |lease| content::raw(
            lease.session(),
            r,
            out
        )
        .await)
    }

    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        on_connection!(self.pool, Lane::of(priority), |lease| content::part(
            lease.session(),
            r,
            part,
            out
        )
        .await)
    }

    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        apply::run(&self.pool, &self.facts, &op, retry).await
    }

    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        on_connection!(self.pool, Lane::Interactive, |lease| {
            search::search(lease.session(), &self.facts, query, limit).await
        })
    }

    async fn quota(&self) -> Result<Option<Quota>> {
        on_connection!(self.pool, Lane::Bulk, |lease| quota::quota(lease.session())
            .await)
    }

    fn security(&self) -> Option<String> {
        self.pool.connector.memory.security()
    }

    async fn trim(&self) {
        self.pool.trim().await;
    }

    async fn close(&self) {
        self.pool.close().await;
    }
}
