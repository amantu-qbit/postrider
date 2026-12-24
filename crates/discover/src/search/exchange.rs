//! Exchange on servers of a company.
//!
//! Its Autodiscover service wants a password before it says anything, but not in its newer version:
//! that one answers with the address of the web services. For older servers, the way in which they ask
//! for a password tells enough. The standard procedure also asks at the domain above and follows an
//! unencrypted redirect; both have been used to collect passwords, and neither is done here.

use super::{
    Evidence, Origin, Search,
    plan::{Plan, web_address},
};
use futures_util::{future::join_all, join};
use pr_types::{Result, api::DiscoverySource};
use serde::Deserialize;
use url::Url;

const MAX_SIZE: usize = 64 * 1024;

#[derive(Deserialize)]
struct Answer {
    #[serde(rename = "Protocol", alias = "protocol")]
    protocol: String,
    #[serde(rename = "Url", alias = "url")]
    url: String,
}

impl Search<'_> {
    pub(super) async fn exchange(&self) -> Result<()> {
        let domain = self.who.domain();
        let elsewhere = async {
            let targets = self.targets("_autodiscover").await;
            join_all(targets.iter().map(|s| self.autodiscover(&s.host, s.port))).await;
        };
        let own = format!("autodiscover.{domain}");
        join!(
            self.autodiscover(&own, 443),
            self.autodiscover(domain, 443),
            elsewhere
        );
        Ok(())
    }

    async fn autodiscover(&self, host: &str, port: u16) {
        let Some(mut question) = web_address(&format!(
            "https://{host}:{port}/autodiscover/autodiscover.json"
        )) else {
            return;
        };
        let old = question.join("autodiscover.xml").ok();
        // Goes only to servers of the domain; others hear "@example.com".
        question
            .query_pairs_mut()
            .append_pair("Email", &self.who.full())
            .append_pair("Protocol", "EWS");
        let origin = |vouched| Origin {
            evidence: Evidence::Stated,
            source: DiscoverySource::Autodiscover,
            order: 2,
            vouched,
        };
        let newer = async {
            let page = self.get(question, MAX_SIZE).await.ok()?;
            let vouched = page.home;
            let answer: Answer = serde_json::from_slice(&page.found()?).ok()?;
            let url =
                web_address(&answer.url).filter(|_| answer.protocol.eq_ignore_ascii_case("EWS"))?;
            Some((url, vouched))
        };
        let older = async {
            let page = self.get(old?, MAX_SIZE).await.ok()?;
            let asks = is_windows_sign_in(&page.wants_sign_in()?);
            asks.then(|| page.url.join("/EWS/Exchange.asmx").ok())?
        };
        match join!(newer, older) {
            (Some((url, vouched)), _) => {
                self.try_plan(
                    Plan {
                        ews: Some(url),
                        ..Plan::default()
                    },
                    origin(vouched),
                )
                .await;
            }
            (None, Some(url)) => {
                self.try_plan(
                    Plan {
                        ews: Some(url),
                        ..Plan::default()
                    },
                    origin(false),
                )
                .await
            }
            (None, None) => {}
        }
    }

    /// Whether the web services of an Exchange server are there. They want a password for everything.
    pub(super) async fn is_exchange(&self, url: &Url) -> bool {
        let Ok(page) = self.get(url.clone(), MAX_SIZE).await else {
            return false;
        };
        // The address is used as it is, so it must not be one that leads elsewhere.
        page.url == *url
            && page
                .wants_sign_in()
                .is_some_and(|ways| is_windows_sign_in(&ways))
            && !self.always_wants_sign_in(&page).await
    }
}

/// The ways to sign in that Exchange has and this program knows.
fn is_windows_sign_in(ways: &[String]) -> bool {
    ways.iter()
        .any(|w| matches!(w.as_str(), "ntlm" | "negotiate" | "basic"))
}
