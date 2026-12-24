//! The few DNS lookups that finding a mail server takes.

#[cfg(test)]
mod tests;

use crate::address::server_name;
use async_trait::async_trait;
use hickory_resolver::{
    ResolverBuilder, TokioResolver,
    config::ResolveHosts,
    lookup::Lookup,
    net::{NetError, runtime::TokioRuntimeProvider},
    proto::rr::{Name, RData, RecordType},
};
use pr_types::{Error, Result};
use std::time::Duration;

/// A server that accepts mail for a domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mx {
    /// Lower is better.
    pub preference: u16,
    pub host: String,
}

/// Where a domain offers a service (RFC 2782).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Srv {
    /// Lower is better.
    pub priority: u16,
    /// Among those of one priority, higher is better.
    pub weight: u16,
    pub port: u16,
    /// Empty if the domain states that it does not offer the service.
    pub host: String,
}

/// Looks names up. A trait, so that tests can answer.
///
/// An empty answer means that there is nothing under this name. An error means that nobody could be
/// asked. Nothing in an answer is authenticated, so [`discover`](crate::discover) treats it as a
/// hint. Names in answers may be in any form.
///
/// A `Result` is a `Dns`, too: where nobody can be asked, every question gets that error.
#[async_trait]
pub trait Dns: Send + Sync {
    async fn mx(&self, domain: &str) -> Result<Vec<Mx>>;
    async fn srv(&self, name: &str) -> Result<Vec<Srv>>;
    async fn txt(&self, name: &str) -> Result<Vec<String>>;
    /// What this name is an alias of, one step.
    async fn cname(&self, name: &str) -> Result<Option<String>>;

    /// Whether questions go out to the network directly. With a proxy they would go around it, so
    /// then nothing is asked. Only an implementation that goes through the proxy itself, or one that
    /// asks nobody, may say no.
    fn goes_around_proxy(&self) -> bool {
        true
    }
}

/// The name servers this computer is configured to use.
///
/// Make a new one for each search: it reads the configuration once, and a laptop changes networks.
pub struct SystemDns(TokioResolver);

impl SystemDns {
    /// Reads the configuration of the operating system. Has to be called within a tokio runtime.
    ///
    /// An error is no reason to give up a search, because much is found without name servers of one's
    /// own. So hand over the `Result` as it is: `discover(&net, &SystemDns::new(), …)`.
    pub fn new() -> Result<Self> {
        Self::with(TokioResolver::builder_tokio().map_err(broken)?)
    }

    fn with(mut builder: ResolverBuilder<TokioRuntimeProvider>) -> Result<Self> {
        let options = builder.options_mut();
        options.timeout = options
            .timeout
            .clamp(Duration::from_secs(1), Duration::from_secs(3));
        options.attempts = options.attempts.clamp(1, 2);
        options.cache_size = 64;
        // It knows addresses only, and none of the records asked for here.
        options.use_hosts_file = ResolveHosts::Never;
        builder.build().map(Self).map_err(broken)
    }

    async fn ask(&self, name: &str, kind: RecordType) -> Result<Option<Lookup>> {
        let Ok(mut name) = Name::from_ascii(name) else {
            return Ok(None);
        };
        // Otherwise the search domains of this network would be tried as well.
        name.set_fqdn(true);
        match self.0.lookup(name, kind).await {
            Ok(lookup) => Ok(Some(lookup)),
            Err(e) if e.is_no_records_found() || e.is_nx_domain() => Ok(None),
            Err(NetError::Timeout) => {
                Err(Error::timeout("The name servers did not answer in time"))
            }
            Err(_) => Err(Error::network("The name servers could not be asked")),
        }
    }
}

fn broken(_: NetError) -> Error {
    Error::network("The name servers of this computer could not be determined")
}

fn data(lookup: &Option<Lookup>) -> impl Iterator<Item = &RData> {
    lookup
        .iter()
        .flat_map(|l| l.answers())
        .map(|record| &record.data)
}

/// Empty for the root, which stands for "no server" in both kinds of records.
fn host(name: &Name) -> String {
    server_name(&name.to_ascii()).unwrap_or_default()
}

#[async_trait]
impl Dns for SystemDns {
    async fn mx(&self, domain: &str) -> Result<Vec<Mx>> {
        let found = self.ask(domain, RecordType::MX).await?;
        let mx = data(&found).filter_map(|d| match d {
            RData::MX(mx) => Some(Mx {
                preference: mx.preference,
                host: host(&mx.exchange),
            }),
            _ => None,
        });
        Ok(mx.filter(|mx| !mx.host.is_empty()).collect())
    }

    async fn srv(&self, name: &str) -> Result<Vec<Srv>> {
        let found = self.ask(name, RecordType::SRV).await?;
        let srv = data(&found).filter_map(|d| match d {
            RData::SRV(srv) => Some(Srv {
                priority: srv.priority,
                weight: srv.weight,
                port: srv.port,
                host: host(&srv.target),
            }),
            _ => None,
        });
        Ok(srv.collect())
    }

    async fn txt(&self, name: &str) -> Result<Vec<String>> {
        let found = self.ask(name, RecordType::TXT).await?;
        let txt = data(&found).filter_map(|d| match d {
            RData::TXT(txt) => Some(String::from_utf8_lossy(&txt.txt_data.concat()).into_owned()),
            _ => None,
        });
        Ok(txt.collect())
    }

    async fn cname(&self, name: &str) -> Result<Option<String>> {
        let found = self.ask(name, RecordType::CNAME).await?;
        let target = data(&found).find_map(|d| match d {
            RData::CNAME(target) => Some(host(target)),
            _ => None,
        });
        Ok(target.filter(|t| !t.is_empty()))
    }
}

#[async_trait]
impl<D: Dns> Dns for Result<D> {
    async fn mx(&self, domain: &str) -> Result<Vec<Mx>> {
        self.as_ref().map_err(Clone::clone)?.mx(domain).await
    }

    async fn srv(&self, name: &str) -> Result<Vec<Srv>> {
        self.as_ref().map_err(Clone::clone)?.srv(name).await
    }

    async fn txt(&self, name: &str) -> Result<Vec<String>> {
        self.as_ref().map_err(Clone::clone)?.txt(name).await
    }

    async fn cname(&self, name: &str) -> Result<Option<String>> {
        self.as_ref().map_err(Clone::clone)?.cname(name).await
    }

    fn goes_around_proxy(&self) -> bool {
        self.as_ref().map_or(true, Dns::goes_around_proxy)
    }
}
