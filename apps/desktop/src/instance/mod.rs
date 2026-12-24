//! One program per data folder.
//!
//! Two engines on the same database would damage it, so the first program holds an exclusive lock on
//! a file in the folder for as long as it lives; the system takes it back however the program ends.
//! Whoever comes second passes on what it was started for, and leaves. That goes through a socket in
//! the user's private runtime folder rather than over D-Bus, which is not there on every system.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

use crate::dirs::Dirs;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

/// How long the second program tries. The first one may just be starting, or stopping.
const PATIENCE: Duration = Duration::from_secs(10);
const LONGEST_MESSAGE: usize = 256 * 1024;
const DONE: &[u8] = b"ok";

/// What a second start wants from the program that is running.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub background: bool,
    pub mailto: Option<String>,
    /// Lets the window come to the front although another program has the focus.
    pub token: Option<String>,
    /// An engine event to act on, as JSON. For the tests; other builds ignore it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inject: Option<serde_json::Value>,
}

pub enum Claim {
    First(Instance),
    /// Somebody else is running and knows what is wanted.
    Passed,
}

/// Proof that no other program uses the data folder.
pub struct Instance {
    lock: File,
    door: Option<os::Door>,
}

/// Become the program for this folder, or tell the one that is.
///
/// Blocks for a moment, or for some seconds if the other one does not answer. The error is a sentence
/// for the user.
pub fn claim(dirs: &Dirs, request: &Request) -> Result<Claim, String> {
    let unusable = |e: io::Error| format!("The data folder cannot be used: {}", e.kind());
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let lock = options.open(dirs.data.join("lock")).map_err(unusable)?;
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => {
                tracing::warn!("this file system has no locks, so nothing prevents a second start");
                break;
            }
            Err(TryLockError::Error(e)) => return Err(unusable(e)),
        }
        match os::pass_on(dirs, request, PATIENCE.saturating_sub(start.elapsed())) {
            Ok(()) => return Ok(Claim::Passed),
            Err(e) => tracing::debug!(kind = ?e.kind(), "the other program does not listen"),
        }
        if start.elapsed() >= PATIENCE {
            return Err("Postrider is already running but does not answer".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let door = os::Door::open(dirs)
        .inspect_err(|e| tracing::warn!(kind = ?e.kind(), "later starts will not be heard"))
        .ok();
    Ok(Claim::First(Instance { lock, door }))
}

impl Instance {
    /// Hand every request to `act`, until the returned lock is dropped or the runtime ends.
    ///
    /// Drop the [`Listening`] when the program begins to stop: a start after that waits for the lock
    /// and becomes the next program, instead of talking to one that is about to vanish.
    pub fn listen<F>(self, act: impl Fn(Request) -> F + Send + Sync + 'static) -> (Lock, Listening)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let task = self
            .door
            .map(|door| tokio::spawn(door.serve(Arc::new(act))));
        (Lock(self.lock), Listening(task))
    }
}

/// Keep it as long as the engine runs.
#[expect(dead_code, reason = "the file is there to be held")]
pub struct Lock(File);

pub struct Listening(Option<tokio::task::JoinHandle<()>>);

impl Drop for Listening {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

/// One request and its answer. A caller that says nothing does not keep us.
async fn converse<F: Future<Output = ()>>(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    act: impl Fn(Request) -> F,
) {
    let talk = async {
        let mut text = Vec::new();
        let mut limited = (&mut stream).take(LONGEST_MESSAGE as u64);
        // The message ends with a line break, because a named pipe cannot be closed in one direction.
        loop {
            let before = text.len();
            if limited.read_buf(&mut text).await? == 0 || text[before..].contains(&b'\n') {
                break;
            }
        }
        let request = serde_json::from_slice(&text)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        act(request).await;
        stream.write_all(DONE).await?;
        stream.shutdown().await
    };
    if !matches!(
        tokio::time::timeout(Duration::from_secs(5), talk).await,
        Ok(Ok(()))
    ) {
        tracing::debug!("a request from another start was not understood");
    }
}

fn encode(request: &Request) -> io::Result<Vec<u8>> {
    let mut text = serde_json::to_vec(request)?;
    text.push(b'\n');
    Ok(text)
}

#[cfg(all(test, unix))]
mod tests;
