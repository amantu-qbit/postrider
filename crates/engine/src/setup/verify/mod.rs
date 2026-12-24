//! Trying settings before they are stored.
//!
//! What was typed is corrected first, see [`typed`]. Then the account signs in on both sides with the
//! connections that it goes on to use once it is stored.

mod typed;

use super::certificates;
use crate::account::{Keys, Link};
use crate::session::Session;
use pr_net::NetContext;
use pr_types::api::Account;
use pr_types::{
    AccountConfig, Address, Error, ErrorKind, Incoming, Outgoing, ProviderCaps, Result, ServerPart,
};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::{Instant, sleep, sleep_until, timeout};
pub(super) use typed::Typed;

/// For each side. Nobody waits longer than this for a server that may never answer.
const LIMIT: Duration = Duration::from_secs(30);
/// For the other side once one has failed. It is worth a moment to know whether both have.
const PATIENCE: Duration = Duration::from_secs(2);
/// It is nice to know which addresses the user can write from, but not worth waiting for.
const IDENTITIES: Duration = Duration::from_secs(5);

/// While somebody else is in a drop box. That can be the account we have there already, or an attempt from a
/// moment ago.
const BUSY: Duration = Duration::from_secs(2);
const ATTEMPTS: u32 = 5;

/// What has to be tried.
#[derive(Debug, Clone, Copy)]
pub(super) struct Sides {
    pub incoming: bool,
    pub outgoing: bool,
}

/// Settings that work.
pub(super) struct Trial {
    /// As they were entered, or corrected.
    pub config: AccountConfig,
    pub keys: Keys,
    link: OnTrial,
    /// `None` if the incoming side was not tried.
    pub caps: Option<ProviderCaps>,
    /// The user's addresses, as far as the server names them.
    pub identities: Vec<Address>,
    net: watch::Receiver<NetContext>,
}

impl Trial {
    /// The connection that has just been made, for the account to go on with. Not if the proxy was changed
    /// meanwhile: nothing may go the old way any more. Whoever asks holds
    /// [`Changing`](crate::session::Changing), so that this does not happen later either.
    pub fn take_link(&mut self, row: &Account) -> Option<Link> {
        let is_current = self.net.has_changed().is_ok_and(|changed| !changed);
        if row.enabled && is_current {
            self.link.link.take()
        } else {
            None
        }
    }
}

/// A link that is closed if nobody takes it, also when a request is dropped in the middle.
struct OnTrial {
    session: Arc<Session>,
    link: Option<Link>,
}

impl OnTrial {
    fn new(s: &Arc<Session>, config: &AccountConfig, keys: &Keys) -> Result<Self> {
        Ok(Self {
            session: s.clone(),
            link: Some(s.trial(config, keys)?),
        })
    }
    fn get(&self) -> Result<&Link> {
        self.link
            .as_ref()
            .ok_or_else(|| Error::internal("A connection is gone"))
    }
}

impl Drop for OnTrial {
    fn drop(&mut self) {
        // Without a runtime the program is ending, and all connections with it.
        if let Some(link) = self.link.take()
            && Handle::try_current().is_ok()
        {
            self.session
                .tasks
                .spawn(async move { link.provider.close().await });
        }
    }
}

/// Signs in on the sides that have to be tried. An error says which one it is about.
pub(super) async fn verify(
    s: &Arc<Session>,
    email: &str,
    config: AccountConfig,
    keys: Keys,
    sides: Sides,
    typed: Typed,
) -> Result<Trial> {
    let work = async {
        certificates::accept_elsewhere(s, &config).await?;
        let config = typed::correct(s, email, config, &keys, typed).await?;
        sign_in(s, config, keys, sides).await
    };
    work.await.map_err(|mut e| {
        // To the interface this means that an account or a sign-in in the browser is gone. Here it is a web
        // address where there is no mail service.
        if e.kind == ErrorKind::NotFound {
            e.kind = ErrorKind::Protocol;
        }
        e
    })
}

async fn sign_in(
    s: &Arc<Session>,
    config: AccountConfig,
    keys: Keys,
    sides: Sides,
) -> Result<Trial> {
    let net = s.net_changes();
    let link = OnTrial::new(s, &config, &keys)?;
    let attempt = Attempt {
        s,
        config: &config,
        link: link.get()?,
    };
    let (incoming, outgoing) = (
        attempt.incoming(sides.incoming),
        attempt.outgoing(sides.outgoing),
    );
    let received = if config.outgoing == Outgoing::SameAsIncoming {
        // One after the other: with a wrong password one attempt is enough, and the second question is
        // quick on a connection that is there.
        let received = incoming.await?;
        outgoing.await?;
        received
    } else {
        together(incoming, outgoing, s.pace(PATIENCE)).await?.0
    };
    Ok(Trial {
        config,
        keys,
        link,
        caps: received.caps,
        identities: received.identities,
        net,
    })
}

/// What was found out about the incoming side.
#[derive(Default)]
struct Received {
    caps: Option<ProviderCaps>,
    identities: Vec<Address>,
}

struct Attempt<'a> {
    s: &'a Session,
    config: &'a AccountConfig,
    link: &'a Link,
}

impl Attempt<'_> {
    async fn incoming(&self, wanted: bool) -> Result<Received> {
        if !wanted {
            return Ok(Received::default());
        }
        self.in_time(ServerPart::Incoming, self.receive()).await
    }

    async fn receive(&self) -> Result<Received> {
        let provider = &self.link.provider;
        let mut attempts = 1;
        let caps = loop {
            match provider.verify().await {
                Err(e) if e.retry_after.is_some() && attempts < ATTEMPTS && self.is_drop_box() => {
                    attempts += 1;
                    sleep(self.s.pace(BUSY)).await;
                }
                other => break other?,
            }
        };
        let identities = timeout(self.s.pace(IDENTITIES), provider.identities()).await;
        Ok(Received {
            caps: Some(caps),
            identities: identities.ok().and_then(Result::ok).unwrap_or_default(),
        })
    }

    fn is_drop_box(&self) -> bool {
        matches!(self.config.incoming, Incoming::Pop3 { .. })
    }

    async fn outgoing(&self, wanted: bool) -> Result<()> {
        if !wanted {
            return Ok(());
        }
        let work = async { self.link.submitter.verify().await.map(drop) };
        self.in_time(ServerPart::Outgoing, work).await
    }

    async fn in_time<T>(
        &self,
        part: ServerPart,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let done = timeout(self.s.pace(LIMIT), work).await;
        done.unwrap_or_else(|_| Err(Error::timeout("The server did not answer in time")))
            .map_err(|e| if e.server.is_some() { e } else { e.at(part) })
    }
}

/// Two servers at the same time. Once one has failed the other does not get long to finish.
async fn together<A, B>(
    a: impl Future<Output = Result<A>>,
    b: impl Future<Output = Result<B>>,
    patience: Duration,
) -> Result<(A, B)> {
    let (mut a, mut b) = (pin!(a), pin!(b));
    let (mut incoming, mut outgoing) = (None, None);
    let mut until: Option<Instant> = None;
    while incoming.is_none() || outgoing.is_none() {
        tokio::select! {
            // On a busy computer the time may be up although the answer is there.
            biased;
            r = &mut a, if incoming.is_none() => incoming = Some(r),
            r = &mut b, if outgoing.is_none() => outgoing = Some(r),
            () = async { sleep_until(until.unwrap_or_else(Instant::now)).await }, if until.is_some() => break,
        }
        let failed = matches!(incoming, Some(Err(_))) || matches!(outgoing, Some(Err(_)));
        if failed && until.is_none() {
            until = Some(Instant::now() + patience);
        }
    }
    match (incoming, outgoing) {
        (Some(Ok(a)), Some(Ok(b))) => Ok((a, b)),
        // The same reason needs to be said only once.
        (Some(Err(a)), Some(Err(b))) if a.kind == b.kind => Err(a),
        (Some(Err(mut a)), Some(Err(b))) => {
            a.message = format!(
                "{}. Sending mail does not work either: {}",
                a.message, b.message
            );
            Err(a)
        }
        (Some(Err(e)), _) => Err(e.context("Receiving mail")),
        (_, Some(Err(e))) => Err(e.context("Sending mail")),
        // The loop does not end like this.
        (..) => Err(Error::internal("Nobody knows whether the settings work")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind::{Auth, Network, Timeout};

    async fn after<T>(millis: u64, result: Result<T>) -> Result<T> {
        tokio::time::sleep(Duration::from_millis(millis)).await;
        result
    }
    fn failed(kind: ErrorKind, part: ServerPart) -> Result<()> {
        Err(Error::new(kind, format!("{kind:?}")).at(part))
    }

    async fn outcome(
        a: (u64, Result<()>),
        b: (u64, Result<()>),
    ) -> (Option<ServerPart>, String, u128) {
        let start = Instant::now();
        let e = together(after(a.0, a.1), after(b.0, b.1), PATIENCE)
            .await
            .unwrap_err();
        (e.server, e.message, start.elapsed().as_millis())
    }

    #[tokio::test(start_paused = true)]
    async fn the_answer_says_which_side_failed_and_does_not_wait_for_a_server_that_hangs() {
        use ServerPart::{Incoming as In, Outgoing as Out};
        let ok = |after| (after, Ok(()));
        let e = |after, kind, part| (after, failed(kind, part));
        assert!(
            together(after(9, Ok(1)), after(20_000, Ok(2)), PATIENCE)
                .await
                .is_ok(),
            "slow is not wrong"
        );

        // One side.
        assert_eq!(
            outcome(e(10, Auth, In), ok(500)).await,
            (Some(In), "Receiving mail: Auth".into(), 500)
        );
        assert_eq!(
            outcome(ok(10), e(900, Auth, Out)).await,
            (Some(Out), "Sending mail: Auth".into(), 900)
        );
        // The other one is taking its time, and nobody will know what came of it.
        assert_eq!(
            outcome(e(10, Auth, In), ok(29_000)).await,
            (Some(In), "Receiving mail: Auth".into(), 2010)
        );
        assert_eq!(
            outcome(ok(29_000), e(10, Auth, Out)).await,
            (Some(Out), "Sending mail: Auth".into(), 2010)
        );
        // Both.
        assert_eq!(
            outcome(e(10, Auth, In), e(20, Auth, Out)).await,
            (Some(In), "Auth".into(), 20)
        );
        let both = "Auth. Sending mail does not work either: Network".to_owned();
        assert_eq!(
            outcome(e(30, Auth, In), e(20, Network, Out)).await,
            (Some(In), both, 30)
        );
        assert_eq!(
            outcome(e(30_000, Timeout, In), e(30_000, Timeout, Out))
                .await
                .2,
            30_000
        );
    }
}
