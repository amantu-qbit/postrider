//! [`discover`]: from an address to settings that work.
//!
//! A provider in the table is an answer without any question. For every other domain a number of
//! sources are asked at the same time:
//!
//! * whose servers receive the mail (MX): a provider in the table hosts many domains,
//! * files with settings on servers of the domain, and Thunderbird's database,
//! * SRV records, JMAP's well-known address, Exchange's Autodiscover,
//! * servers with the usual names, such as `imap.example.com`.
//!
//! What a source says is a [`Plan`](plan::Plan). [`trial`] turns it into candidates by visiting the
//! servers, so nothing is offered that does not work. How good the source is ([`Evidence`]) decides
//! the order, and also how long to wait for a better one: an answer from the domain itself ends the
//! search half a second later, a guess leaves the others more time.
//!
//! The rules that keep a password from going to the wrong server:
//!
//! 1. Files come over HTTPS with a valid certificate or not at all.
//! 2. Nothing here ever has a password or a token. Autodiscover is asked at the domain itself, never
//!    at one above it, which might belong to somebody else.
//! 3. The table, the database and files from servers of the domain are believed. Names that came
//!    another way are listed in [`Candidate::unverified_hosts`], and the user is asked: DNS answers are
//!    not authenticated, and whoever can forge them could name a server of his own with a valid
//!    certificate. There is one exception, because it is safe: an MX record may choose a provider in
//!    the table, since that leads to no server but the provider's. And one the other way round: when
//!    one signs in at one company and the mail is at another, the user is asked whoever says so,
//!    because a domain could name the service of somebody else to get at tokens for it.
//! 4. The part before the @ goes to servers of the domain only.
//! 5. Names of providers, hints and help pages come from the table, because a page that asks for
//!    passwords would be easy to dress up with them.
//! 6. With a proxy nothing goes around it. DNS does, so then there are no MX and SRV records, and the
//!    proxy resolves names.

mod autoconfig;
#[cfg(test)]
mod damaged;
mod exchange;
mod files;
mod guess;
#[cfg(test)]
mod ispdb;
mod jmap;
mod pacc;
mod plan;
mod race;
mod records;
mod trial;
mod xml;

pub(crate) use jmap::is_session;
pub(crate) use race::best_of;

use crate::{
    address::{Address, server_name},
    dns::{Dns, Mx},
    providers::{self, Provider},
    session::{Offer, Service, Session},
    web::{self, Page},
};
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use plan::Named;
use pr_net::NetContext;
use pr_types::{
    AccountConfig, Error, ErrorKind, Incoming, OAuthProvider, Outgoing, Result, ServerConfig,
    SignIn, TlsMode,
    api::{Candidate, Discovery, DiscoverySource, OAuthClient},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, OnceCell},
    time::{Instant, sleep_until, timeout},
};
use url::Url;

/// Nobody likes to look at a spinner for longer.
const LIMIT: Duration = Duration::from_secs(6);
/// For one file, one lookup or one visit to a server.
const ONE_ANSWER: Duration = Duration::from_secs(4);
/// For a server of the domain itself, after one was found that the user has to be asked about.
const ALTERNATIVE: Duration = Duration::from_millis(500);
/// A domain cannot make this program visit more servers than this.
const MAX_VISITS: usize = 60;
/// Nobody reads more alternatives than this.
const MAX_CANDIDATES: usize = 8;

/// Finds the settings for an address, the best first.
///
/// The provider in the table answers at once. Otherwise it takes as long as the servers do, at most
/// six seconds. No candidates mean that everybody was asked and nobody knew anything; that nobody
/// could be asked is an error (`Network` or `Timeout`). `Unsupported` means that the provider lets no
/// mail program in.
///
/// `clients` are the client ids there are for signing in with OAuth. A candidate that needs one but
/// has none is marked, and stays where it belongs in the order.
///
/// Servers of the candidates have been visited, except those of providers in the table. Dropping the
/// future ends all of it.
pub async fn discover(
    net: &NetContext,
    dns: &dyn Dns,
    email: &str,
    clients: &[OAuthClient],
) -> Result<Discovery> {
    let who = Address::parse(email)?;
    if let Some(provider) = providers::by_domain(who.domain()) {
        provider.is_open()?;
        return Ok(Discovery {
            provider: provider.name_for(false).to_owned(),
            candidates: provider.candidates(&who, false, clients),
        });
    }
    let search = Search {
        net,
        // Rule 6.
        dns: Some(dns).filter(|dns| !net.uses_proxy() || !dns.goes_around_proxy()),
        who: &who,
        clients,
        mx: OnceCell::new(),
        visits: Mutex::default(),
        vouched: Mutex::default(),
        found: Mutex::default(),
        news: Notify::new(),
        dns_answered: AtomicBool::new(false),
        web_answered: AtomicBool::new(false),
        trouble: Mutex::default(),
    };
    search.run().await?;
    search.conclude()
}

/// How much a source is worth, the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Evidence {
    /// The mail is delivered to a provider in the table.
    Hosted,
    /// The domain or the database says so.
    Stated,
    /// Somebody says so who cannot be sure, or cannot be trusted.
    Hearsay,
    /// A server of the domain with a usual name works.
    Guessed,
    /// A server with a usual name works at the company that receives the mail.
    GuessedElsewhere,
    /// There is a server, or a good source says so, but it could not be visited. Better than nothing,
    /// because the error that adding the account then gives says what is wrong.
    Doubtful,
}

/// The order of candidates: compared from top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    evidence: Evidence,
    /// JMAP, then IMAP and Exchange, then POP3.
    protocol: u8,
    /// Which source it was.
    source: u8,
    /// The preferred way to sign in first.
    way: u8,
}

struct Found {
    rank: Rank,
    candidate: Candidate,
    /// If the settings are those of the table.
    provider: Option<&'static Provider>,
    at: Instant,
    /// How long to wait for something as good or better.
    patience: Duration,
}

/// Where a plan comes from.
#[derive(Debug, Clone, Copy)]
struct Origin {
    evidence: Evidence,
    source: DiscoverySource,
    order: u8,
    /// What it says may be believed without asking the user. See rule 3.
    vouched: bool,
}

struct Search<'a> {
    net: &'a NetContext,
    /// `None` if it may not be used.
    dns: Option<&'a dyn Dns>,
    who: &'a Address,
    clients: &'a [OAuthClient],
    mx: OnceCell<Vec<Mx>>,
    visits: Mutex<Visits>,
    /// Servers named by a source that may be believed.
    vouched: Mutex<HashSet<String>>,
    found: Mutex<Vec<Found>>,
    /// Something was added to `found`.
    news: Notify,
    dns_answered: AtomicBool,
    /// Some web server has answered under its own name. So there is a network, and nobody who sits in
    /// between and answers for everybody.
    web_answered: AtomicBool,
    /// Why the database could not be asked, which should always be possible.
    trouble: Mutex<Option<Error>>,
}

/// What has been learned about servers, shared by all sources that name the same one.
type Visits = HashMap<(Service, String, u16, bool), Arc<OnceCell<Result<Offer>>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Search<'_> {
    /// Asks everybody until nothing better can be expected.
    async fn run(&self) -> Result<()> {
        let sources = self.sources();
        // The best that each of those still running may deliver.
        let mut left: Vec<Evidence> = sources.iter().map(|(best, _)| *best).collect();
        let mut running: FuturesUnordered<_> = sources
            .into_iter()
            .map(|(best, source)| async move { (best, source.await) })
            .collect();
        let limit = Instant::now() + LIMIT;
        loop {
            let (best, mut until, first) = {
                let found = lock(&self.found);
                (
                    found.iter().map(|f| f.rank.evidence).min(),
                    found.iter().map(|f| f.at + f.patience).min(),
                    found.iter().map(|f| f.at).min(),
                )
            };
            if !left.iter().any(|l| best.is_none_or(|best| *l <= best)) {
                // The user may answer that he does not know this server, and then this is what is left.
                if best != Some(Evidence::Hearsay) || !left.contains(&Evidence::Guessed) {
                    return Ok(());
                }
                until = until.min(first.map(|at| at + ALTERNATIVE));
            }
            tokio::select! {
                Some((best, outcome)) = running.next() => {
                    // The provider is known, and lets nobody in.
                    outcome?;
                    if let Some(i) = left.iter().position(|l| *l == best) {
                        left.swap_remove(i);
                    }
                }
                () = self.news.notified() => {}
                () = sleep_until(until.map_or(limit, |u| u.min(limit))) => return Ok(()),
            }
        }
    }

    /// Everybody who may know something, with the best that can be expected.
    fn sources(&self) -> Vec<(Evidence, BoxFuture<'_, Result<()>>)> {
        let domain = self.who.domain();
        let mut all: Vec<(Evidence, BoxFuture<'_, Result<()>>)> = Vec::new();
        for (i, address) in autoconfig::addresses(domain, Some(self.who))
            .into_iter()
            .enumerate()
        {
            all.push((Evidence::Stated, Box::pin(self.file(address, i))));
        }
        all.push((Evidence::Stated, Box::pin(self.user_agent_file())));
        all.push((Evidence::Stated, Box::pin(self.database(domain, true))));
        all.push((Evidence::Stated, Box::pin(self.well_known_jmap())));
        // As good as the MX, for a company that has some mailboxes there and some at Microsoft.
        all.push((Evidence::Hosted, Box::pin(self.exchange())));
        all.push((Evidence::Guessed, Box::pin(self.usual_names())));
        if self.dns.is_some() {
            all.push((Evidence::Hosted, Box::pin(self.hosting_provider())));
            all.push((Evidence::Stated, Box::pin(self.service_records())));
            all.push((Evidence::Hearsay, Box::pin(self.traces_of_providers())));
            all.push((Evidence::Hearsay, Box::pin(self.files_of_mail_host())));
            all.push((
                Evidence::GuessedElsewhere,
                Box::pin(self.usual_names_of_mail_host()),
            ));
        }
        all
    }

    // What the sources need.

    /// The servers that receive the mail of the domain, the first ones first.
    async fn mx(&self) -> &[Mx] {
        let look = async {
            let Some(dns) = self.dns else {
                return Vec::new();
            };
            let mut found = self
                .ask(dns.mx(self.who.domain()))
                .await
                .unwrap_or_default();
            found.retain_mut(|mx| server_name(&mx.host).map(|host| mx.host = host).is_some());
            found.sort_by_key(|mx| mx.preference);
            found.truncate(8);
            found
        };
        self.mx.get_or_init(|| look).await
    }

    /// `None` if there was no answer.
    async fn ask<T>(&self, lookup: impl Future<Output = Result<T>>) -> Option<T> {
        let answer = timeout(ONE_ANSWER, lookup).await.ok()?.ok()?;
        self.dns_answered.store(true, Ordering::Relaxed);
        Some(answer)
    }

    async fn get(&self, url: Url, limit: usize) -> Result<Page> {
        let page = timeout(ONE_ANSWER, web::get(self.net, self.who, url, limit)).await;
        let page =
            page.unwrap_or_else(|_| Err(Error::timeout("The server did not answer in time")))?;
        self.web_answered.store(true, Ordering::Relaxed);
        Ok(page)
    }

    async fn visit(&self, service: Service, server: &Named) -> Result<Offer> {
        let key = (
            service,
            server.host.clone(),
            server.port,
            server.tls == TlsMode::Implicit,
        );
        let cell = {
            let mut visits = lock(&self.visits);
            if visits.len() >= MAX_VISITS && !visits.contains_key(&key) {
                return Err(Error::not_found("There are too many servers to visit"));
            }
            visits.entry(key).or_default().clone()
        };
        let visit = async {
            let session = Session::open(self.net, service, &server.host, server.port, server.tls);
            let session = timeout(ONE_ANSWER, session).await;
            let late = |_| {
                Err(Error::timeout(format!(
                    "{} did not answer in time",
                    server.host
                )))
            };
            let session = session.unwrap_or_else(late)?;
            let offer = session.offer.clone();
            // Nobody has to wait for that.
            tokio::spawn(timeout(Duration::from_secs(2), session.leave()));
            Ok(offer)
        };
        cell.get_or_init(|| visit).await.clone()
    }

    fn vouch(&self, hosts: impl Iterator<Item = String>) {
        lock(&self.vouched).extend(hosts);
    }

    /// Returns the place of the candidate, for [`add_filters`](Self::add_filters).
    fn found(
        &self,
        rank: Rank,
        candidate: Candidate,
        provider: Option<&'static Provider>,
    ) -> usize {
        let patience = match rank.evidence {
            // At Microsoft some mailboxes of a company may still be on its own servers. Otherwise the
            // MX leaves no doubt.
            Evidence::Hosted if !provider.is_some_and(Provider::has_graph) => 0,
            Evidence::Hosted | Evidence::Stated => 500,
            Evidence::Hearsay => 1500,
            Evidence::Guessed | Evidence::GuessedElsewhere => 2000,
            Evidence::Doubtful => 10_000,
        };
        self.news.notify_one();
        let mut found = lock(&self.found);
        found.push(Found {
            rank,
            candidate,
            provider,
            at: Instant::now(),
            patience: Duration::from_millis(patience),
        });
        found.len() - 1
    }

    fn add_filters(&self, place: usize, server: ServerConfig) {
        if let Some(found) = lock(&self.found).get_mut(place) {
            found.candidate.config.sieve = Some(server);
        }
    }

    fn has_client(&self, provider: &OAuthProvider) -> bool {
        self.clients.iter().any(|c| c.provider == *provider)
    }

    // The end.

    fn conclude(&self) -> Result<Discovery> {
        let mut found = std::mem::take(&mut *lock(&self.found));
        found.sort_by_key(|f| f.rank);
        let web_answered = self.web_answered.load(Ordering::Relaxed);
        let best = match found.first().map(|f| f.rank.evidence) {
            None => return self.nothing(web_answered),
            // In a hotel that answers for every server until one has paid, all certificates are wrong,
            // and nobody should be asked whether to trust them.
            Some(Evidence::Doubtful) if !web_answered && !self.who.is_local() => {
                return self.nothing(false);
            }
            Some(best) => best,
        };
        found.retain(|f| match best {
            // Many domains have a file from the company that hosts the website, and it names that
            // company's servers even if the mail is somewhere else.
            Evidence::Hosted => {
                f.rank.evidence == Evidence::Hosted
                    || f.candidate.source == DiscoverySource::Autodiscover
            }
            // A guess adds nothing to what somebody says.
            Evidence::Stated => f.rank.evidence <= Evidence::Hearsay,
            // But the user may answer that this is not the right server.
            Evidence::Hearsay => f.rank.evidence <= Evidence::Guessed,
            _ => f.rank.evidence == best,
        });
        let known = found
            .first()
            .and_then(|f| f.provider)
            .map(|p| p.name_for(true));
        let provider = known.unwrap_or(self.who.shown_domain()).to_owned();
        let vouched = lock(&self.vouched);
        let mut candidates: Vec<Candidate> = Vec::new();
        for Found { mut candidate, .. } in found {
            if candidates.len() == MAX_CANDIDATES
                || candidates
                    .iter()
                    .any(|c| self.same(&c.config, &candidate.config))
            {
                continue;
            }
            let strangers = std::mem::take(&mut candidate.unverified_hosts);
            candidate.unverified_hosts = hosts(&candidate.config);
            let is_known = |h: &String| self.who.is_home(h) || vouched.contains(h);
            candidate
                .unverified_hosts
                .retain(|h| strangers.contains(h) || !is_known(h));
            make_label_unique(&mut candidate, &candidates);
            candidates.push(candidate);
        }
        Ok(Discovery {
            provider,
            candidates,
        })
    }

    /// Whether two candidates lead to the same mailbox in the same way. Of two ports the better source
    /// has chosen the right one, and it also decides about the server for sending.
    ///
    /// Two names with one certificate are one server, or two of the same company. For JMAP it is
    /// enough that both names belong to the domain: nobody runs two of those.
    fn same(&self, a: &AccountConfig, b: &AccountConfig) -> bool {
        let (Some(first), Some(second)) = (Place::of(a), Place::of(b)) else {
            return false;
        };
        let certificate = |place: &Place| {
            self.net
                .certificate_of(&place.host, place.port)
                .map(|c| c.sha256)
        };
        let is_home = |place: &Place| self.who.is_home(&place.host);
        a.sign_in == b.sign_in
            && first.protocol == second.protocol
            && (first.host == second.host
                || first.protocol == "JMAP" && is_home(&first) && is_home(&second)
                || certificate(&first).is_some_and(|c| certificate(&second) == Some(c)))
    }

    /// Nobody knows this domain, or nobody could be asked.
    fn nothing(&self, web_answered: bool) -> Result<Discovery> {
        let trouble = lock(&self.trouble).take().filter(|_| !web_answered);
        match trouble.map(|e| e.kind) {
            Some(ErrorKind::Certificate | ErrorKind::TlsRequired) => Err(Error::network(
                "Something in this network answers in the name of other servers. It may want you to sign in to it in a browser first",
            )),
            Some(kind) if !self.dns_answered.load(Ordering::Relaxed) => Err(match kind {
                ErrorKind::Timeout => {
                    Error::timeout("Nobody who might know the settings answered in time")
                }
                _ => Error::network("Nobody who might know the settings could be reached"),
            }),
            _ => Ok(Discovery {
                provider: self.who.shown_domain().to_owned(),
                candidates: Vec::new(),
            }),
        }
    }
}

/// The server that has the mailbox.
struct Place {
    protocol: &'static str,
    host: String,
    port: u16,
}

impl Place {
    fn of(config: &AccountConfig) -> Option<Self> {
        let web = |protocol, url: &str| {
            let url = Url::parse(url).ok()?;
            Some(Self {
                protocol,
                host: url.host_str()?.to_owned(),
                port: url.port_or_known_default()?,
            })
        };
        let line = |protocol, server: &ServerConfig| {
            Some(Self {
                protocol,
                host: server.host.clone(),
                port: server.port,
            })
        };
        match &config.incoming {
            Incoming::Imap { server } => line("IMAP", server),
            Incoming::Pop3 { server, .. } => line("POP3", server),
            Incoming::Jmap { session_url, .. } => web("JMAP", session_url),
            Incoming::Ews { url, .. } => web("Exchange", url),
            Incoming::Graph => Some(Self {
                protocol: "Graph",
                host: providers::GRAPH_HOST.to_owned(),
                port: 443,
            }),
        }
    }
}

/// The names of all servers that get to see a password or token of the account, including the service
/// where one signs in if that is not built in.
pub fn hosts(config: &AccountConfig) -> Vec<String> {
    let mut all: Vec<Option<String>> = Vec::new();
    let of = |url: &str| Url::parse(url).ok()?.host_str().map(str::to_owned);
    match &config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => {
            all.push(Some(server.host.clone()))
        }
        Incoming::Jmap {
            session_url: url, ..
        }
        | Incoming::Ews { url, .. } => all.push(of(url)),
        Incoming::Graph => all.push(Some(providers::GRAPH_HOST.to_owned())),
    }
    if let Outgoing::Smtp { server } = &config.outgoing {
        all.push(Some(server.host.clone()));
    }
    all.extend(config.sieve.iter().map(|s| Some(s.host.clone())));
    if let SignIn::Oauth {
        provider: OAuthProvider::Custom { issuer },
    } = &config.sign_in
    {
        all.push(of(issuer));
    }
    let mut unique = Vec::new();
    for host in all
        .into_iter()
        .flatten()
        .map(|h| server_name(&h).unwrap_or(h))
    {
        if !unique.contains(&host) {
            unique.push(host);
        }
    }
    unique
}

/// The interface tells candidates apart by their labels.
fn make_label_unique(candidate: &mut Candidate, others: &[Candidate]) {
    let taken = |label: &str| others.iter().any(|c| c.label == label);
    if taken(&candidate.label)
        && let Some(label) = (2..)
            .map(|n| format!("{} ({n})", candidate.label))
            .find(|l| !taken(l))
    {
        candidate.label = label;
    }
}
