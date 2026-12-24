//! Waiting for a server that may not be there any more.
//!
//! While the computer sleeps, or when it moves to another network, connections die without anybody
//! saying so. The operating system finds out after minutes, and only if there is something to send. So
//! whoever waits for a server does it in here, and is let go soon after [`Account::wake`].

use super::Account;
use pr_types::{Error, Result};
use std::io;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::AsyncWrite;

/// A connection that has survived answers within this, or it has not survived.
pub(super) const ALIVE: Duration = Duration::from_secs(10);
/// So long nobody at the screen wonders why the server needs time for a small thing.
const PATIENT: Duration = Duration::from_secs(15);

/// Counts what arrives during a call. While it is being stored nobody may let go of the call, or the
/// interface would not hear of it.
#[derive(Debug, Default)]
pub(crate) struct Arriving {
    begun: AtomicU64,
    done: AtomicU64,
}

impl Arriving {
    /// Something has arrived, and is dealt with until this is dropped.
    pub fn storing(&self) -> Storing<'_> {
        self.begun.fetch_add(1, Ordering::SeqCst);
        Storing(self)
    }
    /// Whatever a server writes there arrives.
    pub fn counting<'a>(&'a self, out: &'a mut (dyn AsyncWrite + Send + Unpin)) -> Counting<'a> {
        Counting {
            out,
            arriving: self,
            is_storing: false,
        }
    }
    fn begun(&self) -> u64 {
        self.begun.load(Ordering::SeqCst)
    }
    fn is_storing(&self) -> bool {
        self.done.load(Ordering::SeqCst) != self.begun()
    }
}

pub(crate) struct Storing<'a>(&'a Arriving);

impl Drop for Storing<'_> {
    fn drop(&mut self) {
        self.0.done.fetch_add(1, Ordering::SeqCst);
    }
}

/// A download on its way to a file.
pub(crate) struct Counting<'a> {
    out: &'a mut (dyn AsyncWrite + Send + Unpin),
    arriving: &'a Arriving,
    /// The disk has not taken the last piece yet.
    is_storing: bool,
}

impl AsyncWrite for Counting<'_> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let me = self.get_mut();
        if !std::mem::replace(&mut me.is_storing, true) {
            me.arriving.begun.fetch_add(1, Ordering::SeqCst);
        }
        let written = Pin::new(&mut *me.out).poll_write(cx, buf);
        if written.is_ready() {
            me.is_storing = false;
            me.arriving.done.fetch_add(1, Ordering::SeqCst);
        }
        written
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.get_mut().out).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.get_mut().out).poll_shutdown(cx)
    }
}

impl Account {
    /// The answer to one call. If the connection may have died, the server has a few seconds to prove
    /// the opposite, by an answer or by anything that is `arriving`. For everything that waits for a server,
    /// but never around storing what it has said: that has to come to its end.
    pub(crate) async fn answer<T>(
        &self,
        arriving: &Arriving,
        call: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut call = pin!(call);
        let mut woken = self.generation.subscribe();
        if !self.was_woken() {
            tokio::select! {
                result = &mut call => return result,
                _ = woken.changed() => {}
            }
        }
        let mut seen = arriving.begun();
        loop {
            if let Ok(result) = tokio::time::timeout(self.pace(ALIVE), &mut call).await {
                return result;
            }
            let now = arriving.begun();
            if now == seen && !arriving.is_storing() {
                return Err(Error::network(
                    "The connection was lost while this computer was asleep or offline",
                ));
            }
            seen = now;
        }
    }

    /// Something small that the user waits for. A server can fall silent without anybody noticing, and those who
    /// work in the background have minutes. After a while everybody who waits for it has to get an answer, as
    /// after waking up.
    pub(crate) async fn promptly<T>(&self, what: impl Future<Output = T>) -> T {
        self.within(PATIENT, what).await
    }

    /// The same for something that is a lot of work for the server, like emptying a large folder.
    pub(crate) async fn patiently<T>(&self, what: impl Future<Output = T>) -> T {
        self.within(3 * PATIENT, what).await
    }

    async fn within<T>(&self, patience: Duration, what: impl Future<Output = T>) -> T {
        let mut what = pin!(what);
        if let Ok(done) = tokio::time::timeout(self.pace(patience), &mut what).await {
            return done;
        }
        self.wake();
        what.await
    }

    /// Connections that look alive may be dead, and the worker has not replaced them yet.
    pub(super) fn was_woken(&self) -> bool {
        *self.generation.borrow() != self.sound.load(Ordering::SeqCst)
    }

    pub(super) fn uses_connection(&self) {
        self.used.store(true, Ordering::SeqCst);
    }
    /// Whether that has happened since the last call.
    pub(super) fn was_used(&self) -> bool {
        self.used.swap(false, Ordering::SeqCst)
    }

    /// Give up connections that nobody uses at the moment. They are closed politely, but not at any
    /// price: the server may not be there any more.
    pub(super) async fn trim(&self) {
        let generation = *self.generation.borrow();
        // Whoever uses one from now on has it given back the next time.
        self.used.store(false, Ordering::SeqCst);
        let _ = tokio::time::timeout(self.pace(ALIVE), self.link.provider.trim()).await;
        self.sound.store(generation, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::server::{FakeServer, Style};
    use crate::testing::{Bench, in_time, one_of_several};
    use pr_types::ErrorKind;
    use tokio::io::AsyncWriteExt;

    fn run(f: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
            .block_on(f);
    }
    fn millis(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    /// The ten seconds after waking up are 50 ms here. This call goes on for longer.
    async fn wake_during<T>(
        b: &Bench,
        arriving: &Arriving,
        call: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let account = b.account();
        let wake = async {
            tokio::time::sleep(millis(10)).await;
            account.wake();
        };
        tokio::join!(account.answer(arriving, call), wake).0
    }

    #[test]
    fn whoever_waits_in_vain_is_let_go_after_waking_up() {
        run(async {
            let b = Bench::new(FakeServer::new(Style::Folders)).await;
            let never = std::future::pending::<Result<()>>();
            let nothing = Arriving::default();
            let waiting = in_time("nobody waits any more", wake_during(&b, &nothing, never));
            assert_eq!(waiting.await.unwrap_err().kind, ErrorKind::Network);
            // An answer that comes in time counts.
            let slow = async || {
                tokio::time::sleep(millis(30)).await;
                Ok(())
            };
            one_of_several(
                async || wake_during(&b, &nothing, slow()).await,
                Result::is_ok,
            )
            .await
            .unwrap();
        });
    }

    #[test]
    fn a_large_file_goes_on_arriving_after_waking_up() {
        run(async {
            let b = Bench::new(FakeServer::new(Style::Folders)).await;
            let slow = async || {
                let (arriving, mut file) = (Arriving::default(), Vec::new());
                let mut out = arriving.counting(&mut file);
                let call = async {
                    for _ in 0..8 {
                        tokio::time::sleep(millis(20)).await;
                        out.write_all(b"and more").await.unwrap();
                    }
                    Ok(())
                };
                wake_during(&b, &arriving, call).await.map(|()| file.len())
            };
            assert_eq!(one_of_several(slow, Result::is_ok).await.unwrap(), 64);
        });
    }

    #[test]
    fn storing_what_has_arrived_is_not_interrupted() {
        run(async {
            let b = Bench::new(FakeServer::new(Style::Folders)).await;
            // The disk takes its time, and the interface does not know yet what is new.
            let arriving = Arriving::default();
            let slow = async {
                let _storing = arriving.storing();
                tokio::time::sleep(millis(250)).await;
                Ok(1)
            };
            assert_eq!(wake_during(&b, &arriving, slow).await.unwrap(), 1);
            // After that the server has another ten seconds, and no more.
            let arriving = Arriving::default();
            let broken_off = async {
                drop(arriving.storing());
                tokio::time::sleep(millis(20)).await;
                drop(arriving.storing());
                std::future::pending::<Result<()>>().await
            };
            let waiting = in_time(
                "nobody waits any more",
                wake_during(&b, &arriving, broken_off),
            );
            assert_eq!(waiting.await.unwrap_err().kind, ErrorKind::Network);
        });
    }

    #[test]
    fn a_connection_that_goes_on_after_the_sleep_is_not_given_up() {
        run(async {
            let b = Bench::new(FakeServer::new(Style::Folders)).await;
            let arriving = Arriving::default();
            let slow = async || {
                // A long mailbox comes piece by piece.
                for _ in 0..8 {
                    tokio::time::sleep(millis(30)).await;
                    drop(arriving.storing());
                }
                Ok(())
            };
            one_of_several(
                async || wake_during(&b, &arriving, slow()).await,
                Result::is_ok,
            )
            .await
            .unwrap();
        });
    }
}
