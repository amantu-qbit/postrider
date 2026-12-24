//! From a plan to candidates: the servers are visited, and what they offer decides how one signs in.

use super::{
    Evidence, Origin, Rank, Search,
    plan::{Named, Plan, Preference},
    race::best_of,
};
use crate::{
    oauth::{Trusted, metadata, resource_hosts, strangers},
    providers::{self, Provider},
    session::{Offer, Service},
};
use futures_util::{FutureExt, join};
use pr_types::{
    AccountConfig, AuthMethod, Error, ErrorKind, Incoming, OAuthProvider, Outgoing, ServerConfig,
    SignIn, TlsMode, api::Candidate,
};
use std::{collections::BTreeSet, sync::Mutex, time::Duration};
use tokio::time::timeout;
use url::Url;

/// Before the next server is tried as well.
const HEAD_START: Duration = Duration::from_millis(300);
/// For a better server, once another works.
const PATIENCE: Duration = Duration::from_millis(400);

/// The order of protocols in [`Rank`].
pub(super) const JMAP: u8 = 0;
const IMAP: u8 = 1;
const EXCHANGE: u8 = 2;
const POP3: u8 = 3;

/// What became of a list of servers.
#[derive(Clone)]
enum Outcome {
    Works(Named, Offer),
    /// None could be visited, but this one is worth mentioning.
    Doubtful(Named),
    Nothing,
}

impl Outcome {
    /// With what it offers, if it could be visited.
    fn server(&self) -> Option<(&Named, Option<&Offer>)> {
        match self {
            Self::Works(server, offer) => Some((server, Some(offer))),
            Self::Doubtful(server) => Some((server, None)),
            Self::Nothing => None,
        }
    }
}

/// A service where one signs in with the browser, and that this program can talk to.
#[derive(Clone)]
pub(super) struct Browser {
    issuer: String,
    needs_client_id: bool,
    trusted: Trusted,
}

/// One way to sign in.
struct Way {
    sign_in: SignIn,
    needs_client_id: bool,
    /// For signing in with the browser.
    trusted: Trusted,
}

impl Way {
    fn without_browser(sign_in: SignIn) -> Self {
        Self {
            sign_in,
            needs_client_id: false,
            trusted: Trusted::default(),
        }
    }
}

impl Search<'_> {
    pub(super) async fn try_plan(&self, plan: Plan, origin: Origin) {
        if origin.vouched {
            self.vouch(plan.hosts());
        }
        // The table knows better how one signs in there, and what has to be done first.
        let outgoing = plan.smtp.first().map(|s| s.host.as_str());
        if let Some(provider) = plan
            .mailbox_hosts()
            .find_map(|host| providers::by_hosts(&host, outgoing))
        {
            return self.offer_provider(provider, origin);
        }
        let browser = async { self.browser(plan.issuer.as_deref()?).await }.shared();
        let jmap = async {
            if let Some(url) = &plan.jmap {
                self.try_jmap(url.clone(), browser.clone(), plan.browser, origin)
                    .await;
            }
        };
        let exchange = async {
            if let Some(url) = &plan.ews {
                self.try_exchange(url.clone(), origin).await;
            }
        };
        let imap = self.try_lines(Service::Imap, &plan, browser.clone(), origin);
        let pop3 = self.try_lines(Service::Pop3, &plan, browser.clone(), origin);
        join!(jmap, exchange, imap, pop3);
    }

    /// The settings from the table, for a domain that uses the provider's servers.
    pub(super) fn offer_provider(&self, provider: &'static Provider, origin: Origin) {
        let evidence = if origin.vouched {
            origin.evidence
        } else {
            origin.evidence.max(Evidence::Hearsay)
        };
        for (way, mut candidate) in provider
            .candidates(self.who, true, self.clients)
            .into_iter()
            .enumerate()
        {
            if origin.vouched {
                self.vouch(super::hosts(&candidate.config).into_iter());
            }
            candidate.source = origin.source;
            let way = u8::try_from(way).unwrap_or(u8::MAX);
            self.found(
                Rank {
                    evidence,
                    protocol: 0,
                    source: origin.order,
                    way,
                },
                candidate,
                Some(provider),
            );
        }
    }

    /// Whether this service can be used, which takes asking it.
    async fn browser(&self, issuer: &str) -> Option<Browser> {
        let metadata = timeout(super::ONE_ANSWER, metadata::fetch(self.net, issuer))
            .await
            .ok()?
            .ok()?;
        let provider = OAuthProvider::Custom {
            issuer: issuer.to_owned(),
        };
        let needs_client_id = metadata.registration().is_none() && !self.has_client(&provider);
        let trusted = Trusted::new(self.who, &provider, resource_hosts(&metadata));
        Some(Browser {
            issuer: issuer.to_owned(),
            needs_client_id,
            trusted,
        })
    }

    async fn try_jmap(
        &self,
        url: Url,
        browser: impl Future<Output = Option<Browser>>,
        preference: Preference,
        origin: Origin,
    ) {
        let (Some(found), browser) = join!(self.look_for_jmap(url), browser) else {
            return;
        };
        let browser = match browser {
            Some(browser) => Some(browser),
            // It often signs people in itself.
            None if found.token => {
                self.browser(&found.session.origin().ascii_serialization())
                    .await
            }
            None => None,
        };
        let mut ways = ways(found.password, found.token, browser, preference);
        if ways.is_empty() && found.token {
            ways.push(Way::without_browser(SignIn::ApiToken));
        }
        let host = found.session.host_str().unwrap_or_default().to_owned();
        for (i, way) in ways.into_iter().enumerate() {
            let config = AccountConfig {
                incoming: Incoming::Jmap {
                    session_url: found.session.to_string(),
                    username: self.who.full(),
                },
                outgoing: Outgoing::SameAsIncoming,
                sieve: None,
                sign_in: way.sign_in.clone(),
            };
            self.offer("JMAP", &host, JMAP, i, config, &way, origin, false);
        }
    }

    pub(super) async fn try_exchange(&self, url: Url, origin: Origin) {
        if !self.is_exchange(&url).await {
            return;
        }
        let host = url.host_str().unwrap_or_default().to_owned();
        let config = AccountConfig {
            incoming: Incoming::Ews {
                url: url.to_string(),
                username: self.who.full(),
            },
            outgoing: Outgoing::SameAsIncoming,
            sieve: None,
            sign_in: SignIn::Password,
        };
        let way = Way::without_browser(SignIn::Password);
        self.offer("Exchange", &host, EXCHANGE, 0, config, &way, origin, false);
    }

    /// IMAP or POP3, together with a server for sending. Returns whether there is something to offer.
    pub(super) async fn try_lines(
        &self,
        service: Service,
        plan: &Plan,
        browser: impl Future<Output = Option<Browser>>,
        origin: Origin,
    ) -> bool {
        let (servers, name, protocol) = match service {
            Service::Pop3 => (&plan.pop3, "POP3", POP3),
            _ => (&plan.imap, "IMAP", IMAP),
        };
        let Some(first) = servers.first() else {
            return false;
        };
        let sending = if plan.smtp.is_empty() {
            self.usual_senders(&first.host)
        } else {
            plan.smtp.clone()
        };
        let receiving = self.best(service, servers, origin).shared();
        let main = async {
            let (incoming, outgoing, browser) = join!(
                receiving.clone(),
                self.best(Service::Smtp, &sending, origin),
                browser
            );
            let (Some((incoming, offer)), Some((outgoing, sending))) =
                (incoming.server(), outgoing.server())
            else {
                return Vec::new();
            };
            // Without a visit a password is the most likely.
            let both = |has: fn(&Offer) -> bool| offer.is_none_or(has) && sending.is_none_or(has);
            let doubtful = offer.is_none() || sending.is_none();
            let mut ways = ways(
                both(Offer::password),
                !doubtful && both(Offer::token),
                browser,
                plan.browser,
            );
            if service == Service::Pop3 {
                // It is only there for the rare case that nothing else works, and one way is enough.
                ways.truncate(1);
            }
            let mut offered = Vec::new();
            for (i, way) in ways.into_iter().enumerate() {
                let server = self.config(incoming);
                let config = AccountConfig {
                    incoming: match service {
                        Service::Pop3 => Incoming::Pop3 {
                            server,
                            keep_days: None,
                        },
                        _ => Incoming::Imap { server },
                    },
                    outgoing: Outgoing::Smtp {
                        server: self.config(outgoing),
                    },
                    sieve: None,
                    sign_in: way.sign_in.clone(),
                };
                let place = self.offer(
                    name,
                    &incoming.host,
                    protocol,
                    i,
                    config,
                    &way,
                    origin,
                    doubtful,
                );
                offered.push((place, way.sign_in == SignIn::Password));
            }
            offered
        };
        let filters = async {
            if service != Service::Imap {
                return None;
            }
            let mut host = first.host.clone();
            // Nearly always there is one name, and then this need not wait for an answer from there.
            if servers.iter().any(|s| s.host != host) {
                host = receiving.clone().await.server()?.0.host.clone();
            }
            let server = plan
                .sieve
                .clone()
                .or_else(|| Named::new(&host, 4190, TlsMode::StartTls))?;
            let offer = self.visit(Service::Sieve, &server).await.ok()?;
            Some((server, offer))
        };
        // Filters are nice to have. So they are added when they turn up, and the search does not wait
        // for them any longer than for something better.
        let (offered, filters) = join!(main, filters);
        if let Some((server, offer)) = filters {
            for (place, password) in &offered {
                if if *password {
                    offer.password()
                } else {
                    offer.token()
                } {
                    self.add_filters(*place, self.config(&server));
                }
            }
        }
        !offered.is_empty()
    }

    fn config(&self, server: &Named) -> ServerConfig {
        ServerConfig {
            host: server.host.clone(),
            port: server.port,
            tls: server.tls,
            username: server.username.clone().unwrap_or_else(|| self.who.full()),
            auth: AuthMethod::Auto,
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "all of it is needed once, and nothing belongs together"
    )]
    fn offer(
        &self,
        name: &str,
        host: &str,
        protocol: u8,
        order: usize,
        config: AccountConfig,
        way: &Way,
        origin: Origin,
        doubtful: bool,
    ) -> usize {
        // The user has to agree before a token goes to a server that has nothing to do with the service,
        // no matter who names them both.
        let unverified_hosts = match &way.sign_in {
            SignIn::Oauth { provider } => strangers(provider, &config, &way.trusted),
            _ => Vec::new(),
        };
        let is_unknown = |h: &String| !origin.vouched && !self.who.is_home(h);
        let strange = !unverified_hosts.is_empty() || super::hosts(&config).iter().any(is_unknown);
        let evidence = match origin.evidence {
            _ if doubtful => Evidence::Doubtful,
            Evidence::Stated if strange => Evidence::Hearsay,
            evidence => evidence,
        };
        let label = match &way.sign_in {
            SignIn::Oauth {
                provider: OAuthProvider::Custom { issuer },
            } => {
                let at = Url::parse(issuer)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_owned));
                format!("{name}, signing in at {}", at.as_deref().unwrap_or(host))
            }
            SignIn::ApiToken => format!("{name} with an API token"),
            _ => format!("{name} · {host}"),
        };
        let candidate = Candidate {
            config,
            label,
            source: origin.source,
            needs_client_id: way.needs_client_id,
            hint: None,
            help_url: None,
            unverified_hosts,
        };
        let way = u8::try_from(order).unwrap_or(u8::MAX);
        self.found(
            Rank {
                evidence,
                protocol,
                source: origin.order,
                way,
            },
            candidate,
            None,
        )
    }

    /// The best of these servers that works.
    async fn best(&self, service: Service, servers: &[Named], origin: Origin) -> Outcome {
        let doubtful = Mutex::new(BTreeSet::new());
        let mut visits = Vec::new();
        for (i, server) in servers.iter().enumerate() {
            let doubtful = &doubtful;
            visits.push(async move {
                match self.visit(service, server).await {
                    Ok(offer) => Some((server.clone(), offer)),
                    Err(e) => {
                        if self.is_worth_mentioning(&e, server, origin) {
                            super::lock(doubtful).insert(i);
                        }
                        None
                    }
                }
            });
        }
        if let Some((server, offer)) = best_of(visits, HEAD_START, PATIENCE).await {
            return Outcome::Works(server, offer);
        }
        let first = super::lock(&doubtful).first().and_then(|i| servers.get(*i));
        first.map_or(Outcome::Nothing, |server| Outcome::Doubtful(server.clone()))
    }

    fn is_worth_mentioning(&self, e: &Error, server: &Named, origin: Origin) -> bool {
        match e.kind {
            // There is a server. Whether its certificate can be accepted is up to the user. For a stranger
            // that would be two questions at once, and the likely answer to both is no.
            ErrorKind::Certificate => origin.vouched || self.who.is_home(&server.host),
            // Perhaps this network lets nobody through to it, as many do with port 465.
            ErrorKind::Network | ErrorKind::Timeout => origin.vouched,
            _ => false,
        }
    }

    /// Where mail can be handed over if nobody says it: usually the same server.
    fn usual_senders(&self, host: &str) -> Vec<Named> {
        let domain = self.who.domain();
        let hosts = [
            host.to_owned(),
            format!("smtp.{domain}"),
            format!("mail.{domain}"),
        ];
        let mut all = Vec::new();
        for (port, tls) in [(465, TlsMode::Implicit), (587, TlsMode::StartTls)] {
            for host in &hosts {
                super::plan::add(&mut all, Named::new(host, port, tls));
            }
        }
        all
    }
}

/// The ways to sign in that the servers and this program have in common, the best first.
fn ways(password: bool, token: bool, browser: Option<Browser>, preference: Preference) -> Vec<Way> {
    let browser = browser.filter(|_| token).map(|b| Way {
        sign_in: SignIn::Oauth {
            provider: OAuthProvider::Custom { issuer: b.issuer },
        },
        needs_client_id: b.needs_client_id,
        trusted: b.trusted,
    });
    // If the source knows only the browser and that does not work, the password is worth a try.
    let password = (password && (preference != Preference::BrowserOnly || browser.is_none()))
        .then_some(Way::without_browser(SignIn::Password));
    let both = if preference == Preference::PasswordFirst {
        [password, browser]
    } else {
        [browser, password]
    };
    both.into_iter().flatten().collect()
}
