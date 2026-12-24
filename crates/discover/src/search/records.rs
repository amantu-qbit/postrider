//! The sources that are DNS records.

use super::{
    Evidence, Origin, Search,
    plan::{Named, Plan, add, web_address},
};
use crate::{
    address::{is_within, server_name},
    dns::Srv,
    providers::{self, Provider},
};
use futures_util::join;
use pr_types::{Result, TlsMode, api::DiscoverySource};

/// More servers for one service are only there for times when the first ones are down.
const MAX_TARGETS: usize = 2;

impl Search<'_> {
    /// A provider in the table that receives the mail of the domain.
    pub(super) async fn hosting_provider(&self) -> Result<()> {
        if let Some(provider) = providers::by_mx(self.mx().await) {
            provider.is_open()?;
            let origin = Origin {
                evidence: Evidence::Hosted,
                source: DiscoverySource::BuiltIn,
                order: 0,
                vouched: true,
            };
            self.offer_provider(provider, origin);
        }
        Ok(())
    }

    /// The first server that receives the mail, if it belongs to a company that is neither in the
    /// table nor the domain itself.
    pub(super) async fn foreign_mail_host(&self) -> Option<String> {
        let mx = self.mx().await;
        if providers::by_mx(mx).is_some() {
            return None;
        }
        mx.first()
            .map(|mx| mx.host.clone())
            .filter(|host| !self.who.is_home(host))
    }

    /// The records of RFC 6186 and RFC 8314 for IMAP, POP3 and sending, and those of JMAP and
    /// ManageSieve.
    pub(super) async fn service_records(&self) -> Result<()> {
        let (jmap, imaps, imap, pop3s, pop3, submissions, submission, sieve) = join!(
            self.targets("_jmap"),
            self.targets("_imaps"),
            self.targets("_imap"),
            self.targets("_pop3s"),
            self.targets("_pop3"),
            self.targets("_submissions"),
            self.targets("_submission"),
            self.targets("_sieve"),
        );
        let list = |encrypted: Vec<Srv>, upgraded: Vec<Srv>| {
            let mut list = Vec::new();
            for (servers, tls) in [
                (encrypted, TlsMode::Implicit),
                (upgraded, TlsMode::StartTls),
            ] {
                servers
                    .iter()
                    .for_each(|s| add(&mut list, Named::new(&s.host, s.port, tls)));
            }
            list
        };
        let plan = Plan {
            jmap: jmap.first().and_then(|s| {
                web_address(&format!("https://{}:{}/.well-known/jmap", s.host, s.port))
            }),
            imap: list(imaps, imap),
            pop3: list(pop3s, pop3),
            smtp: list(submissions, submission),
            sieve: sieve
                .first()
                .and_then(|s| Named::new(&s.host, s.port, TlsMode::StartTls)),
            ..Plan::default()
        };
        // Whoever forges these can also have a valid certificate for the names in them.
        let origin = Origin {
            evidence: Evidence::Stated,
            source: DiscoverySource::Dns,
            order: 4,
            vouched: false,
        };
        self.try_plan(plan, origin).await;
        Ok(())
    }

    /// Where the domain offers a service, the first place first.
    pub(super) async fn targets(&self, service: &str) -> Vec<Srv> {
        let Some(dns) = self.dns else {
            return Vec::new();
        };
        let name = format!("{service}._tcp.{}", self.who.domain());
        let mut found = self.ask(dns.srv(&name)).await.unwrap_or_default();
        found.retain_mut(|s| {
            s.port != 0 && server_name(&s.host).map(|host| s.host = host).is_some()
        });
        found.sort_by_key(|s| (s.priority, u16::MAX - s.weight));
        found.truncate(MAX_TARGETS);
        found
    }

    /// Companies often have a filter in front of their mail, and then the MX says nothing about where
    /// the mailboxes are. Other records may.
    pub(super) async fn traces_of_providers(&self) -> Result<()> {
        let Some(dns) = self.dns else { return Ok(()) };
        if providers::by_mx(self.mx().await).is_some() {
            return Ok(());
        }
        let domain = self.who.domain();
        let autodiscover = format!("autodiscover.{domain}");
        let (alias, texts) = join!(
            self.ask(dns.cname(&autodiscover)),
            self.ask(dns.txt(domain))
        );
        // Microsoft asks its customers for this record, and nobody else would make it.
        let alias = alias.flatten().and_then(|a| server_name(&a));
        if alias.is_some_and(|a| is_within(&a, "outlook.com"))
            && let Some(microsoft) = providers::receives_mail_at("mail.protection.outlook.com")
        {
            let origin = Origin {
                evidence: Evidence::Hearsay,
                source: DiscoverySource::Autodiscover,
                order: 7,
                vouched: false,
            };
            self.offer_provider(microsoft, origin);
            return Ok(());
        }
        // Who may send mail in the name of the domain. The mailboxes are often there too, but not
        // always, so this is worth less than a server that answers.
        let texts = texts.unwrap_or_default();
        for (i, provider) in senders(&texts).into_iter().enumerate() {
            let order = u8::try_from(i).unwrap_or(u8::MAX);
            let origin = Origin {
                evidence: Evidence::GuessedElsewhere,
                source: DiscoverySource::Dns,
                order,
                vouched: false,
            };
            self.offer_provider(provider, origin);
        }
        Ok(())
    }
}

/// The providers with mailboxes that an SPF record (RFC 7208) allows to send.
fn senders(texts: &[String]) -> Vec<&'static Provider> {
    // What they tell their customers to write, and where they receive mail.
    const NAMES: [(&str, &str); 4] = [
        ("_spf.google.com", "aspmx.l.google.com"),
        ("spf.protection.outlook.com", "mail.protection.outlook.com"),
        ("spf.messagingengine.com", "in1-smtp.messagingengine.com"),
        ("zoho.com", "mx.zoho.com"),
    ];
    let mut found: Vec<&'static Provider> = Vec::new();
    let records = texts
        .iter()
        .filter(|t| t.to_ascii_lowercase().starts_with("v=spf1 "));
    for term in records.flat_map(|r| r.split_ascii_whitespace()).take(50) {
        let term = term.to_ascii_lowercase();
        let Some(name) = term.trim_start_matches('+').strip_prefix("include:") else {
            continue;
        };
        let host = NAMES
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, host)| *host);
        if let Some(provider) = host.and_then(providers::receives_mail_at)
            && !found.iter().any(|p| std::ptr::eq(*p, provider))
        {
            found.push(provider);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_spf_record_names_providers_in_its_order() {
        let names = |text: &str| {
            senders(&[text.to_owned()])
                .into_iter()
                .map(Provider::name)
                .collect::<Vec<_>>()
        };
        for (name, provider) in [
            ("spf.messagingengine.com", "Fastmail"),
            ("zoho.com", "Zoho Mail"),
        ] {
            assert_eq!(names(&format!("v=spf1 include:{name} -all")), [provider]);
        }
        assert_eq!(
            names("v=spf1 ip4:192.0.2.1 include:_spf.google.com ~all"),
            ["Google"]
        );
        assert_eq!(
            names(
                "v=spf1 include:spf.protection.outlook.com include:mail.zendesk.com include:_spf.google.com include:_spf.google.com -all"
            ),
            ["Microsoft 365", "Google"]
        );
        assert_eq!(
            names("google-site-verification=x include:_spf.google.com"),
            Vec::<&str>::new()
        );
        assert_eq!(names("v=spf1 -all"), Vec::<&str>::new());
        assert_eq!(
            names(&format!("v=spf1 {}", "include:x.test ".repeat(5000))),
            Vec::<&str>::new()
        );
    }
}
