//! Certificates that nobody vouches for, and what the user may decide about them.
//!
//! An exception is made for one certificate of one mail server. It is refused where it would only help an
//! attacker: at the providers we know, whose certificates are in order, and at a server that had a valid
//! certificate before. Self-made certificates do not appear from one day to the next where a proper one
//! was; what does happen is that somebody forgets to renew one, so an expired one with the same key can be
//! accepted.
//!
//! The user decides about a certificate, and not about a port: nobody wants to be asked for receiving mail,
//! again for sending it, and once more for filters. So a decision holds for all ports of the host that
//! accounts use ([`missing`]), also when it is taken back. In the store each port has an exception of its own,
//! because each account needs those of its servers, whichever others are removed.
//!
//! Whether the user may decide is said in one place, [`judge`], through which the errors of all links
//! pass. Everything that does not come from a link has nothing to do with a mail server, and there
//! `can_trust` stays `false`, as `pr-net` leaves it.

use super::servers::{self, Endpoint};
use crate::session::Session;
use pr_discover::known_host;
use pr_net::{CertificateException, NetContext, SeenCertificate, Standing};
use pr_store::AcceptedCertificate;
use pr_types::api::{Account, AppEvent, TrustCertificateReq};
use pr_types::{AccountConfig, CertificateProblem, Error, Result};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

/// How many problems are remembered. A certificate that the user is asked about was shown moments ago.
const MAX_SHOWN: usize = 32;
/// Where the servers of a host are tried if they are not where somebody typed.
const USUAL_PORTS: [u16; 7] = [993, 143, 995, 110, 465, 587, 4190];

/// What servers have shown since the data was opened, the latest last.
#[derive(Default)]
pub(crate) struct Shown(Mutex<VecDeque<Case>>);

#[derive(Clone)]
struct Case {
    server: Endpoint,
    problem: CertificateProblem,
    seen: SeenCertificate,
}

impl Shown {
    fn add(&self, case: Case) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|c| (&c.server, &c.problem.sha256) != (&case.server, &case.problem.sha256));
        if all.len() >= MAX_SHOWN {
            all.pop_front();
        }
        all.push_back(case);
    }
    fn find(&self, server: &Endpoint, sha256: &str) -> Option<Case> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter()
            .find(|c| &c.server == server && c.problem.sha256 == sha256)
            .cloned()
    }
}

/// Every error about a certificate passes here on its way to the interface. `server` is the mail server the
/// connection was meant for.
pub(crate) async fn judge(
    s: &Session,
    net: &NetContext,
    server: Option<&Endpoint>,
    mut error: Error,
) -> Error {
    let Some(problem) = &mut error.certificate else {
        return error;
    };
    problem.can_trust = false;
    let Some(server) =
        server.filter(|e| Endpoint::new(&problem.host, problem.port).as_ref() == Some(*e))
    else {
        // The server has sent us somewhere else.
        return error;
    };
    if let Some(seen) = net
        .certificate_of(&server.host, server.port)
        .filter(|c| c.sha256 == problem.sha256)
    {
        problem.can_trust = can_trust(s, server, &seen).await;
        s.setup.shown.add(Case {
            server: server.clone(),
            problem: (**problem).clone(),
            seen,
        });
    }
    error
}

async fn can_trust(s: &Session, server: &Endpoint, seen: &SeenCertificate) -> bool {
    if known_host(&server.host).is_some_and(|p| !p.allows_certificate_exception()) {
        return false;
    }
    match s.store.server_key(&server.host, server.port).await {
        Ok(None) => true,
        Ok(Some(key)) => seen.standing == Standing::Expired && seen.public_key == key,
        Err(error) => {
            tracing::warn!(%error, "it is not known which certificate a server had");
            false
        }
    }
}

/// After a connection has worked: if somebody vouches for the server, there is no exception for it from now
/// on. `known` is what has been stored already, so that this costs nothing when connections come and go.
pub(crate) async fn remember_key(
    s: &Session,
    net: &NetContext,
    server: &Endpoint,
    known: &Mutex<Option<String>>,
) {
    let seen = net
        .certificate_of(&server.host, server.port)
        .filter(|c| c.standing == Standing::Valid);
    let Some(key) = seen.map(|c| c.public_key) else {
        return;
    };
    if known
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        == Some(&key)
    {
        return;
    }
    let store = async {
        // Where no exceptions are made anyway, there is nothing to remember. Nor at a server that is only
        // being tried, because it may never become part of an account.
        if known_host(&server.host).is_none() {
            if accounts_at(s, server).await?.is_empty() {
                return Ok(false);
            }
            s.store
                .set_server_key(&server.host, server.port, &key)
                .await?;
            // It needs none any more, and whoever has the key to an old certificate shall gain nothing by it.
            if !refuse(s, |a| is_for(a, server)).await?.is_empty() {
                apply(s).await?;
                s.send(AppEvent::AccountsChanged);
            }
        }
        Ok::<_, Error>(true)
    };
    match store.await {
        Ok(true) => *known.lock().unwrap_or_else(PoisonError::into_inner) = Some(key),
        Ok(false) => {}
        Err(error) => tracing::warn!(%error, "the key of a server could not be stored"),
    }
}

/// The same for all servers of an account that has just been stored. They were asked before.
pub(super) async fn remember_keys(s: &Session, config: &AccountConfig) {
    for server in servers::all(config) {
        remember_key(s, &s.net(), &server, &Mutex::default()).await;
    }
}

async fn accounts_at(s: &Session, server: &Endpoint) -> Result<Vec<Account>> {
    let mut all = s.store.accounts().await?;
    all.retain(|a| servers::all(&a.config).contains(server));
    Ok(all)
}

fn is_for(a: &AcceptedCertificate, server: &Endpoint) -> bool {
    (a.host.as_str(), a.port) == (server.host.as_str(), server.port)
}

/// The exceptions that `servers` lack, because a certificate was accepted at another port of the same host.
///
/// Where a server had a valid certificate, there is one only if the key was the same at both. Then it has been
/// found out at the other port that the certificate has only expired.
async fn missing(s: &Session, servers: &[Endpoint]) -> Result<Vec<AcceptedCertificate>> {
    let all = s.store.accepted_certificates().await?;
    let mut missing: Vec<AcceptedCertificate> = Vec::new();
    for server in servers {
        for a in all.iter().filter(|a| a.host == server.host) {
            let is_there =
                |b: &AcceptedCertificate| is_for(b, server) && b.problem.sha256 == a.problem.sha256;
            if all.iter().any(is_there) || missing.iter().any(is_there) {
                continue;
            }
            let key = s.store.server_key(&server.host, server.port).await?;
            if key.is_some() && key != s.store.server_key(&a.host, a.port).await? {
                continue;
            }
            let problem = CertificateProblem {
                port: server.port,
                ..a.problem.clone()
            };
            missing.push(AcceptedCertificate {
                host: server.host.clone(),
                port: server.port,
                problem,
            });
        }
    }
    Ok(missing)
}

/// Before settings are tried: nobody is asked about a certificate that they have accepted for this host.
pub(super) async fn accept_elsewhere(s: &Arc<Session>, config: &AccountConfig) -> Result<()> {
    let typed = servers::all(config);
    let usual = typed.iter().flat_map(|server| {
        USUAL_PORTS.map(|port| Endpoint {
            port,
            ..server.clone()
        })
    });
    let servers: Vec<_> = typed.iter().cloned().chain(usual).collect();
    if missing(s, &servers).await?.is_empty() {
        return Ok(());
    }
    let me = s.clone();
    s.finish(async move {
        let _nothing_is_deleted = me.setup.deleting.write().await;
        let _changing = me.change_accounts().await;
        for certificate in missing(&me, &servers).await? {
            me.store.accept_certificate(certificate).await?;
        }
        apply(&me).await
    })
    .await
}

/// Take back those that are meant. The answer is where there were any.
async fn refuse(
    s: &Session,
    which: impl Fn(&AcceptedCertificate) -> bool,
) -> Result<Vec<Endpoint>> {
    let mut refused = Vec::new();
    for a in s.store.accepted_certificates().await? {
        if which(&a)
            && s.store
                .refuse_certificate(&a.host, a.port, &a.problem.sha256)
                .await?
        {
            refused.extend(Endpoint::new(&a.host, a.port));
        }
    }
    Ok(refused)
}

/// `accounts.trust_certificate`
pub(super) async fn trust(s: &Arc<Session>, req: TrustCertificateReq) -> Result<()> {
    let refused = || Error::permission("No exception can be made for this certificate");
    let server = Endpoint::new(&req.host, req.port).ok_or_else(refused)?;
    let sha256 = req.sha256.to_ascii_lowercase();
    if !req.trusted {
        let me = s.clone();
        return s
            .finish(async move { take_back(&me, &server, &sha256).await })
            .await;
    }
    let case = s.setup.shown.find(&server, &sha256).ok_or_else(refused)?;
    // Since it was shown the server may have proved that it has a proper one.
    if !case.problem.can_trust || !can_trust(s, &server, &case.seen).await {
        return Err(refused());
    }
    let me = s.clone();
    s.finish(async move { accept(&me, case).await }).await
}

async fn accept(s: &Arc<Session>, case: Case) -> Result<()> {
    let _nothing_is_deleted = s.setup.deleting.write().await;
    let changing = s.change_accounts().await;
    let Case {
        server, problem, ..
    } = case;
    let mut concerned = s.store.accounts().await?;
    concerned.retain(|a| {
        servers::all(&a.config)
            .iter()
            .any(|e| e.host == server.host)
    });
    let accepted = AcceptedCertificate {
        host: server.host.clone(),
        port: server.port,
        problem,
    };
    s.store.accept_certificate(accepted).await?;
    let in_use: Vec<_> = concerned
        .iter()
        .flat_map(|a| servers::all(&a.config))
        .collect();
    for certificate in missing(s, &in_use).await? {
        s.store.accept_certificate(certificate).await?;
    }
    apply(s).await?;
    drop(changing);
    for account in concerned.iter().filter_map(|a| s.account(a.id).ok()) {
        account.wake();
    }
    s.calendar.wake_all();
    s.send(AppEvent::AccountsChanged);
    Ok(())
}

/// Connections that rest on the exception end, too. Otherwise the server would be believed until the next
/// interruption.
async fn take_back(s: &Arc<Session>, server: &Endpoint, sha256: &str) -> Result<()> {
    let changing = s.change_accounts().await;
    let refused = refuse(s, |a| a.host == server.host && a.problem.sha256 == sha256).await;
    // Also if not all could be taken back.
    apply(s).await?;
    let refused = refused?;
    let mut concerned = s.store.accounts().await?;
    concerned.retain(|a| servers::all(&a.config).iter().any(|e| refused.contains(e)));
    // What talks HTTP keeps connections for the next request, whichever account that is for.
    s.net().forget_connections();
    for account in concerned {
        changing.start(account, None).await?;
    }
    if !refused.is_empty() {
        s.send(AppEvent::AccountsChanged);
    }
    Ok(())
}

/// Make the exceptions in the store those of the network.
pub(super) async fn apply(s: &Session) -> Result<()> {
    // Whoever is the last to do this has read what all others have stored.
    let _one_after_the_other = s.setup.applying.lock().await;
    s.net().set_exceptions(exceptions(s).await?);
    Ok(())
}

pub(crate) async fn exceptions(s: &Session) -> Result<Vec<CertificateException>> {
    let all = s.store.accepted_certificates().await?;
    let exception =
        |a: &AcceptedCertificate| CertificateException::new(&a.host, a.port, &a.problem.sha256);
    Ok(all.iter().filter_map(|a| exception(a).ok()).collect())
}

/// Forget the exceptions that belong to no account: somebody accepted a certificate while setting up an
/// account, and then did not finish.
pub(super) async fn forget_unused(s: &Session) -> Result<()> {
    let accounts = s.store.accounts().await?;
    let mut used: Vec<_> = accounts
        .iter()
        .flat_map(|a| servers::all(&a.config))
        .collect();
    let sources = s.store.calendar_sources().await?;
    used.extend(
        sources
            .iter()
            .filter_map(|c| servers::of_calendars(&c.server)),
    );
    refuse(s, |a| !used.iter().any(|e| is_for(a, e))).await?;
    Ok(())
}
