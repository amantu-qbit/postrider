//! Servers with the usual names. A guess is offered only if there is a server, and only if nobody knew
//! better.

use super::{
    Evidence, Origin, Search,
    plan::{Named, Plan, add},
};
use crate::{address::domains_above, session::Service};
use futures_util::future::{Either, select};
use pr_types::{Result, TlsMode, api::DiscoverySource};
use std::{future::ready, pin::pin, time::Duration};
use tokio::time::timeout;

/// Many websites are on a computer that ignores all other ports. Whoever has no better server than
/// that will enter it by hand, and should not have to wait for it.
const LIMIT: Duration = Duration::from_secs(4);
/// For IMAP, before POP3 is tried as well.
const HEAD_START: Duration = Duration::from_secs(1);

impl Search<'_> {
    /// Below the domain of the address.
    pub(super) async fn usual_names(&self) -> Result<()> {
        let domain = self.who.domain();
        let hosts = |name: &str| {
            vec![
                format!("{name}.{domain}"),
                format!("mail.{domain}"),
                domain.to_owned(),
            ]
        };
        self.guess(
            &hosts("imap"),
            &hosts("smtp"),
            &hosts("pop"),
            Evidence::Guessed,
        )
        .await;
        Ok(())
    }

    /// At the company that receives the mail.
    pub(super) async fn usual_names_of_mail_host(&self) -> Result<()> {
        let Some(host) = self.foreign_mail_host().await else {
            return Ok(());
        };
        // The highest name that is still the company's.
        let Some(company) = domains_above(&host).last() else {
            return Ok(());
        };
        let hosts = |name: &str| {
            vec![
                format!("{name}.{company}"),
                format!("mail.{company}"),
                host.clone(),
            ]
        };
        self.guess(
            &hosts("imap"),
            &hosts("smtp"),
            &hosts("pop"),
            Evidence::GuessedElsewhere,
        )
        .await;
        Ok(())
    }

    async fn guess(&self, imap: &[String], smtp: &[String], pop3: &[String], evidence: Evidence) {
        let list = |hosts: &[String], encrypted, upgraded| {
            let mut list = Vec::new();
            for (port, tls) in [
                (encrypted, TlsMode::Implicit),
                (upgraded, TlsMode::StartTls),
            ] {
                hosts
                    .iter()
                    .for_each(|host| add(&mut list, Named::new(host, port, tls)));
            }
            list
        };
        let plan = Plan {
            imap: list(imap, 993, 143),
            smtp: list(smtp, 465, 587),
            pop3: list(pop3, 995, 110),
            ..Plan::default()
        };
        let origin = Origin {
            evidence,
            source: DiscoverySource::Guess,
            order: 8,
            vouched: false,
        };
        // Nobody wants POP3 where there is IMAP.
        let mut imap = pin!(self.try_lines(Service::Imap, &plan, ready(None), origin));
        let pop3 = pin!(self.try_lines(Service::Pop3, &plan, ready(None), origin));
        let both = async {
            let there_is_imap = match timeout(HEAD_START, &mut imap).await {
                Ok(found) => found,
                Err(_) => match select(imap, pop3).await {
                    Either::Left((found, pop3)) => return found || pop3.await,
                    Either::Right((_, imap)) => return imap.await,
                },
            };
            there_is_imap || pop3.await
        };
        // What was found until then has been offered already.
        let _ = timeout(LIMIT, both).await;
    }
}
