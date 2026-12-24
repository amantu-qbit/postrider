//! A named pipe. Untried, because there was no Windows to try it on.

use super::{DONE, Request, converse, encode};
use crate::dirs::Dirs;
use std::future::Future;
use std::io::{self, Read as _, Write as _};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

fn pipe(dirs: &Dirs) -> String {
    format!(r"\\.\pipe\postrider-{}", dirs.tag)
}

/// Fails at once if nobody listens. A pipe has no time limits of its own; the server answers within
/// its own limit or closes.
pub fn pass_on(dirs: &Dirs, request: &Request, _: Duration) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt as _;
    /// Whoever is at the other end may see who we are, but not act as us.
    const SECURITY_IDENTIFICATION: u32 = 1 << 16;
    let mut stream = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(pipe(dirs))?;
    let_others_come_forward();
    stream.write_all(&encode(request)?)?;
    let mut answer = [0; DONE.len()];
    stream.read_exact(&mut answer)?;
    if answer == DONE {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

/// Windows lets only the program with the focus bring a window to the front. The user has just
/// started this one, so it may pass that right on.
#[allow(unsafe_code)]
fn let_others_come_forward() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // SAFETY: takes a number and changes nothing in this process.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

pub struct Door {
    name: String,
}

impl Door {
    pub fn open(dirs: &Dirs) -> io::Result<Self> {
        Ok(Self { name: pipe(dirs) })
    }

    pub async fn serve<F: Future<Output = ()> + Send + 'static>(
        self,
        act: Arc<impl Fn(Request) -> F + Send + Sync + 'static>,
    ) {
        // The first instance must be ours: another program could otherwise wait here for our links.
        let mut next = match self.server(true) {
            Ok(server) => Ok(server),
            Err(e) => {
                tracing::warn!(
                    "Links from other programs cannot be received, because the pipe is taken: {e}"
                );
                return;
            }
        };
        loop {
            let connected = match next {
                Ok(server) => server.connect().await.map(|()| server),
                Err(e) => Err(e),
            };
            next = self.server(false);
            match connected {
                Ok(server) => {
                    let act = act.clone();
                    tokio::spawn(converse(server, move |r| act(r)));
                }
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
    }

    fn server(&self, first: bool) -> io::Result<NamedPipeServer> {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create(&self.name)
    }
}
