//! The sources that are files: the domain's own, Thunderbird's database, and those of the company
//! that receives the mail.

use super::{Evidence, Origin, Search, autoconfig, pacc, plan::web_address, xml};
use crate::address::domains_above;
use futures_util::{future::join_all, join};
use pr_types::{Result, api::DiscoverySource};

impl Search<'_> {
    /// One of the addresses for files of the kind Thunderbird introduced.
    pub(super) async fn file(&self, address: String, order: usize) -> Result<()> {
        let Some(url) = web_address(&address) else {
            return Ok(());
        };
        let Ok(page) = self.get(url, xml::MAX_SIZE).await else {
            return Ok(());
        };
        let vouched = page.home;
        if let Some(plan) = page
            .found()
            .and_then(|file| autoconfig::read(&file, self.who))
        {
            let order = 1u8.saturating_add(u8::try_from(order).unwrap_or(u8::MAX));
            let origin = Origin {
                evidence: Evidence::Stated,
                source: DiscoverySource::Provider,
                order,
                vouched,
            };
            self.try_plan(plan, origin).await;
        }
        Ok(())
    }

    /// The newer kind.
    pub(super) async fn user_agent_file(&self) -> Result<()> {
        let domain = self.who.domain();
        let Some(url) = web_address(&pacc::address(domain)) else {
            return Ok(());
        };
        let record = async {
            match self.dns {
                Some(dns) => self
                    .ask(dns.txt(&pacc::record(domain)))
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let (page, records) = join!(self.get(url, pacc::MAX_SIZE), record);
        let Ok(page) = page else { return Ok(()) };
        let vouched = page.home;
        let file = page.found().filter(|file| pacc::matches(file, &records));
        if let Some(plan) = file.and_then(|file| pacc::read(&file)) {
            // It knows about OAuth and JMAP, so it goes before the older kind.
            let origin = Origin {
                evidence: Evidence::Stated,
                source: DiscoverySource::Provider,
                order: 0,
                vouched,
            };
            self.try_plan(plan, origin).await;
        }
        Ok(())
    }

    /// Thunderbird's database, which hears the domain and nothing else. An entry for the domain of the
    /// address is believed; one found through an MX record is not.
    pub(super) async fn database(&self, domain: &str, own: bool) -> Result<()> {
        // Such a name means nothing outside, and nobody outside should hear it.
        if self.who.is_local() {
            return Ok(());
        }
        let Some(url) = web_address(&autoconfig::database(domain)) else {
            return Ok(());
        };
        let page = match self.get(url, xml::MAX_SIZE).await {
            Ok(page) => page,
            Err(e) => {
                *super::lock(&self.trouble) = Some(e);
                return Ok(());
            }
        };
        if let Some(plan) = page
            .found()
            .and_then(|file| autoconfig::read(&file, self.who))
        {
            let evidence = if own {
                Evidence::Stated
            } else {
                Evidence::Hearsay
            };
            let origin = Origin {
                evidence,
                source: DiscoverySource::IspDatabase,
                order: 5,
                vouched: own,
            };
            self.try_plan(plan, origin).await;
        }
        Ok(())
    }

    /// The same for the company whose servers receive the mail. That it does is only known from DNS,
    /// so nothing from here is believed.
    pub(super) async fn files_of_mail_host(&self) -> Result<()> {
        let Some(host) = self.foreign_mail_host().await else {
            return Ok(());
        };
        let files = domains_above(&host).flat_map(|domain| {
            // Only the first address: the others are for the domain of an address.
            let file = autoconfig::addresses(domain, None).into_iter().take(1);
            file.map(|address| self.foreign_file(address))
        });
        let database = domains_above(&host).map(|domain| self.database(domain, false));
        join!(join_all(files), join_all(database));
        Ok(())
    }

    async fn foreign_file(&self, address: String) {
        let Some(url) = web_address(&address) else {
            return;
        };
        let Ok(page) = self.get(url, xml::MAX_SIZE).await else {
            return;
        };
        if let Some(plan) = page
            .found()
            .and_then(|file| autoconfig::read(&file, self.who))
        {
            let origin = Origin {
                evidence: Evidence::Hearsay,
                source: DiscoverySource::Provider,
                order: 6,
                vouched: false,
            };
            self.try_plan(plan, origin).await;
        }
    }
}
