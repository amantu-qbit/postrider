//! A Unix socket in the private runtime folder. Only processes of this user get to it.

use super::{DONE, Request, converse, encode};
use crate::dirs::Dirs;
use std::future::Future;
use std::io::{self, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn socket(dirs: &Dirs) -> PathBuf {
    dirs.runtime.join("instance")
}

/// Fails at once if nobody listens.
pub fn pass_on(dirs: &Dirs, request: &Request, patience: Duration) -> io::Result<()> {
    let patience = Some(patience.max(Duration::from_millis(1)));
    let mut stream = UnixStream::connect(socket(dirs))?;
    stream.set_write_timeout(patience)?;
    stream.set_read_timeout(patience)?;
    stream.write_all(&encode(request)?)?;
    let mut answer = [0; DONE.len()];
    stream.read_exact(&mut answer)?;
    if answer == DONE {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

pub struct Door {
    listener: UnixListener,
    path: PathBuf,
}

impl Door {
    /// Only for whoever holds the lock: a socket that is still there belongs to nobody.
    pub fn open(dirs: &Dirs) -> io::Result<Self> {
        let path = socket(dirs);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Self { listener, path })
    }

    pub async fn serve<F: Future<Output = ()> + Send + 'static>(
        self,
        act: Arc<impl Fn(Request) -> F + Send + Sync + 'static>,
    ) {
        // Removed when the task is dropped, before the lock is given back.
        let _path = RemoveOnDrop(self.path);
        let Ok(listener) = tokio::net::UnixListener::from_std(self.listener) else {
            return;
        };
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let act = act.clone();
                    tokio::spawn(converse(stream, move |r| act(r)));
                }
                // Out of file descriptors, most likely.
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
    }
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
