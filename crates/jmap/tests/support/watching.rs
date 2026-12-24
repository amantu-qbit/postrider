//! Listening to the announcements of a provider.

use pr_jmap::JmapProvider;
use pr_types::{Error, MailProvider, RemoteSignal, Result, SyncScope};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// A provider that is listening.
pub struct Watching {
    pub signals: mpsc::Receiver<RemoteSignal>,
    pub task: JoinHandle<Result<()>>,
}

impl Watching {
    pub fn begin(p: &Arc<JmapProvider>, scope: &SyncScope) -> Self {
        let (tx, signals) = mpsc::channel(16);
        let (p, scopes) = (p.clone(), vec![scope.clone()]);
        let task = tokio::spawn(async move { p.watch(&scopes, tx).await });
        Self { signals, task }
    }

    /// Waits until it says that it is listening.
    pub async fn start(p: &Arc<JmapProvider>, scope: &SyncScope) -> Self {
        let mut watching = Self::begin(p, scope);
        assert_eq!(watching.next().await, RemoteSignal::Listening);
        watching
    }

    pub async fn next(&mut self) -> RemoteSignal {
        match timeout(Duration::from_secs(10), self.signals.recv()).await {
            Ok(Some(signal)) => signal,
            Ok(None) => panic!("ended"),
            Err(_) => panic!("nothing was announced"),
        }
    }

    /// Everything that comes until it is quiet.
    pub async fn rest(&mut self) -> Vec<RemoteSignal> {
        let mut all = Vec::new();
        while let Ok(Some(signal)) = timeout(Duration::from_millis(700), self.signals.recv()).await
        {
            all.push(signal);
        }
        all
    }

    /// The error with which it ends.
    pub async fn end(self) -> Error {
        let ended = timeout(Duration::from_secs(10), self.task)
            .await
            .expect("still listening");
        ended.unwrap().expect_err("ended without an error")
    }
}

pub fn changed(scope: &SyncScope) -> RemoteSignal {
    RemoteSignal::Changed {
        scopes: vec![scope.id.clone()],
    }
}
