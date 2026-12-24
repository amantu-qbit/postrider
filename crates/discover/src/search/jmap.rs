//! JMAP servers introduce themselves at a well-known address (RFC 8620, section 2.2).

use super::{Evidence, Origin, Search, plan::Plan, race::best_of};
use crate::web::Page;
use pr_types::{Result, api::DiscoverySource};
use rand::{RngExt, distr::Alphanumeric};
use serde_json::Value;
use std::time::Duration;
use url::Url;

const MAX_SIZE: usize = 256 * 1024;

/// A server that asks to sign in before it gives a session.
pub(super) struct Jmap {
    /// Where the session is, after all redirects.
    pub session: Url,
    pub password: bool,
    pub token: bool,
}

impl Search<'_> {
    /// At the domain itself, or at a server with a usual name.
    pub(super) async fn well_known_jmap(&self) -> Result<()> {
        let domain = self.who.domain();
        let mut look = Vec::new();
        for host in [
            domain.to_owned(),
            format!("mail.{domain}"),
            format!("jmap.{domain}"),
        ] {
            look.push(async move {
                let url = Url::parse(&format!("https://{host}/.well-known/jmap")).ok()?;
                Some(self.look_for_jmap(url).await?.session)
            });
        }
        let session = best_of(look, Duration::from_millis(50), Duration::from_millis(200)).await;
        let plan = Plan {
            jmap: session,
            ..Plan::default()
        };
        // The address may have led to another domain, so this is not simply believed.
        let origin = Origin {
            evidence: Evidence::Stated,
            source: DiscoverySource::JmapWellKnown,
            order: 3,
            vouched: false,
        };
        if plan.jmap.is_some() {
            self.try_plan(plan, origin).await;
        }
        Ok(())
    }

    /// Whether there is a session under this address. Its content is a secret, so a server that wants
    /// a password or token first is what one normally finds.
    pub(super) async fn look_for_jmap(&self, url: Url) -> Option<Jmap> {
        let page = self.get(url, MAX_SIZE).await.ok()?;
        let session = page.url.clone();
        if session.scheme() != "https" {
            return None;
        }
        if let Some(ways) = page.wants_sign_in() {
            if self.always_wants_sign_in(&page).await {
                return None;
            }
            let has = |name: &str| ways.iter().any(|w| w == name);
            // Not every server says how.
            return Some(Jmap {
                session,
                password: has("basic") || ways.is_empty(),
                token: has("bearer"),
            });
        }
        // One without accounts, for somebody who is not signed in. It does not say how one does that.
        is_session(&page.found()?).then_some(Jmap {
            session,
            password: true,
            token: true,
        })
    }

    /// Some servers want a password for every page, also for those that they do not have. Then being
    /// asked for one says nothing.
    pub(super) async fn always_wants_sign_in(&self, page: &Page) -> bool {
        let name: String = rand::rng()
            .sample_iter(Alphanumeric)
            .take(20)
            .map(char::from)
            .collect();
        let mut url = page.url.clone();
        url.set_path(&format!("/{name}"));
        url.set_query(None);
        self.get(url, MAX_SIZE)
            .await
            .map_or(true, |other| other.wants_sign_in().is_some())
    }
}

pub(crate) fn is_session(body: &[u8]) -> bool {
    let Ok(Value::Object(session)) = serde_json::from_slice(body) else {
        return false;
    };
    let core = session
        .get("capabilities")
        .and_then(|c| c.get("urn:ietf:params:jmap:core"));
    core.is_some_and(Value::is_object) && session.get("apiUrl").is_some_and(Value::is_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_told_from_other_answers() {
        assert!(is_session(
            br#"{"capabilities":{"urn:ietf:params:jmap:core":{}},"apiUrl":"/jmap/","accounts":{}}"#
        ));
        for other in [
            "",
            "{}",
            "[]",
            "<html>",
            r#"{"capabilities":{},"apiUrl":"/"}"#,
            r#"{"capabilities":{"urn:ietf:params:jmap:core":{}}}"#,
        ] {
            assert!(!is_session(other.as_bytes()), "{other}");
        }
    }
}
