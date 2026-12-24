//! What belongs to the account and not to a message: how much space is left (RFC 9425), the
//! automatic reply (RFC 8621, 8) and the addresses to send from (RFC 8621, 6).

use crate::dates;
use crate::mailboxes::Got;
use crate::provider::JmapProvider;
use crate::set::SetResult;
use crate::wire::{lenient, or_default};
use pr_types::{Address, Error, Quota, Result, Vacation};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// There is one automatic reply, and this is its id.
const SINGLETON: &str = "singleton";
/// Longer ones are cut off. This is for a text somebody has written into a small window.
const MAX_REPLY: usize = 256 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
struct WireQuota {
    #[serde(deserialize_with = "lenient")]
    resource_type: Option<String>,
    #[serde(deserialize_with = "lenient")]
    used: Option<u64>,
    // The final RFC and the drafts that servers have implemented before it.
    #[serde(deserialize_with = "lenient")]
    hard_limit: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    limit: Option<u64>,
    #[serde(deserialize_with = "lenient", alias = "dataTypes")]
    types: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WireVacation {
    #[serde(deserialize_with = "or_default")]
    is_enabled: bool,
    #[serde(deserialize_with = "lenient")]
    from_date: Option<String>,
    #[serde(deserialize_with = "lenient")]
    to_date: Option<String>,
    #[serde(deserialize_with = "or_default")]
    subject: String,
    #[serde(deserialize_with = "or_default")]
    text_body: String,
    #[serde(deserialize_with = "or_default")]
    html_body: String,
}

/// An address this account may send from.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Identity {
    pub id: String,
    #[serde(deserialize_with = "or_default")]
    pub name: String,
    /// `*@example.org` stands for every address in this domain.
    #[serde(deserialize_with = "or_default")]
    pub email: String,
}

impl JmapProvider {
    /// The space that will run out first.
    pub(crate) async fn read_quota(&self) -> Result<Option<Quota>> {
        let session = self.client.session().await?;
        if !session.quota {
            return Ok(None);
        }
        let got: Got<WireQuota> = self
            .ask(&session, "Quota/get", json!({ "ids": null }))
            .await?
            .map_err(Error::from)?;
        Ok(tightest(&got.list.0))
    }

    pub(crate) async fn read_vacation(&self) -> Result<Vacation> {
        let session = self.client.session().await?;
        if !session.vacation {
            return Err(Error::unsupported("This server has no automatic replies"));
        }
        let got: Got<WireVacation> = self
            .ask(
                &session,
                "VacationResponse/get",
                json!({ "ids": [SINGLETON] }),
            )
            .await?
            .map_err(Error::from)?;
        let v = got.list.0.into_iter().next().unwrap_or_default();
        let message = if v.text_body.trim().is_empty() {
            text_of(&v.html_body)
        } else {
            v.text_body
        };
        let date = |d: Option<String>| d.as_deref().and_then(dates::parse);
        Ok(Vacation {
            enabled: v.is_enabled,
            from: date(v.from_date),
            // Ours is the last second that counts, theirs the first one that does not.
            until: date(v.to_date).map(|t| t.saturating_sub(1)),
            subject: v.subject,
            message,
            contacts_only: false,
        })
    }

    pub(crate) async fn write_vacation(&self, v: &Vacation) -> Result<()> {
        let session = self.client.session().await?;
        if !session.vacation {
            return Err(Error::unsupported("This server has no automatic replies"));
        }
        if v.contacts_only {
            // To answer everybody instead would tell strangers what the user wanted to keep from them.
            return Err(Error::unsupported(
                "This server cannot limit automatic replies to contacts",
            ));
        }
        let some = |text: &str| {
            if text.trim().is_empty() {
                Value::Null
            } else {
                text.into()
            }
        };
        let update = json!({
            "isEnabled": v.enabled,
            "fromDate": v.from.map(dates::format),
            "toDate": v.until.map(|t| dates::format(t.saturating_add(1))),
            "subject": some(&v.subject),
            "textBody": some(&v.message),
            // It would be sent in place of the text.
            "htmlBody": null,
        });
        let arguments = json!({ "update": { SINGLETON: update } });
        let mut result: SetResult = self
            .ask(&session, "VacationResponse/set", arguments)
            .await?
            .map_err(Error::from)?;
        match result.not_updated.remove(SINGLETON) {
            Some(e) => Err(e.into()),
            None if !result.updated.contains_key(SINGLETON) => Err(Error::protocol(
                "The mail server did not say whether it has stored the automatic reply",
            )),
            None => Ok(()),
        }
    }

    /// As they are now.
    pub(crate) async fn fetch_identities(&self) -> Result<Arc<Vec<Identity>>> {
        let session = self.client.session().await?;
        if session.submission.is_none() {
            return Err(Error::unsupported("This server does not send mail"));
        }
        let got: Got<Identity> = self
            .ask(&session, "Identity/get", json!({ "ids": null }))
            .await?
            .map_err(Error::from)?;
        Ok(self.remember_identities(got))
    }

    pub(crate) fn remember_identities(&self, got: Got<Identity>) -> Arc<Vec<Identity>> {
        let usable = |i: &Identity| !i.id.is_empty() && i.email.contains('@');
        let identities = Arc::new(got.list.0.into_iter().filter(usable).collect::<Vec<_>>());
        self.identities.set(Some(identities.clone()));
        identities
    }

    /// The addresses to send from, the account's own first.
    pub(crate) async fn list_identities(&self) -> Result<Vec<Address>> {
        let session = self.client.session().await?;
        if session.submission.is_none() {
            return Ok(Vec::new());
        }
        let identities = self.fetch_identities().await?;
        let own = [session.username.as_str(), self.client.username()];
        let mut addresses: Vec<Address> = Vec::new();
        for i in identities.iter().filter(|i| !i.email.starts_with("*@")) {
            if !addresses
                .iter()
                .any(|a| a.email.eq_ignore_ascii_case(&i.email))
            {
                let name = Some(i.name.trim()).filter(|n| !n.is_empty());
                addresses.push(Address::new(name, &i.email));
            }
        }
        addresses.sort_by_key(|a| !own.iter().any(|o| o.eq_ignore_ascii_case(&a.email)));
        Ok(addresses)
    }
}

/// Of the limits that apply to mail and are counted in bytes, the one with the least space left.
fn tightest(all: &[WireQuota]) -> Option<Quota> {
    let concerns_mail = |q: &&WireQuota| {
        let types = q.types.as_deref().unwrap_or_default();
        types.is_empty() || types.iter().any(|t| matches!(t.as_str(), "Email" | "Mail"))
    };
    all.iter()
        .filter(|q| q.resource_type.as_deref() == Some("octets"))
        .filter(concerns_mail)
        .filter_map(|q| {
            Some(Quota {
                used: q.used.unwrap_or(0),
                limit: q.hard_limit.or(q.limit).filter(|l| *l > 0)?,
            })
        })
        .min_by_key(|q| q.limit.saturating_sub(q.used))
}

/// The text of a small piece of HTML, for somebody who wrote the reply on a web page and is going
/// to change it here. Formatting is lost.
fn text_of(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html
        .get(..html.floor_char_boundary(MAX_REPLY))
        .unwrap_or_default();
    while let Some(at) = rest.find('<') {
        let (text, tag) = rest.split_at(at);
        push_text(text, &mut out);
        let Some((tag, after)) = tag.split_once('>') else {
            rest = "";
            break;
        };
        let name: String = tag
            .trim_start_matches(['<', '/'])
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        let closes = tag.starts_with("</");
        match name.to_ascii_lowercase().as_str() {
            "br" => out.push('\n'),
            "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" if closes => out.push('\n'),
            _ => {}
        }
        rest = after;
    }
    push_text(rest, &mut out);
    out.trim().to_owned()
}

fn push_text(html: &str, out: &mut String) {
    for word in html.split_inclusive(char::is_whitespace) {
        let bare = word.trim_end();
        let mut text = bare.to_owned();
        for (entity, character) in [
            ("&nbsp;", " "),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&quot;", "\""),
            ("&#39;", "'"),
            ("&amp;", "&"),
        ] {
            text = text.replace(entity, character);
        }
        out.push_str(&text);
        // Line breaks in the source are spaces to the reader.
        if bare.len() < word.len() && !out.is_empty() && !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quota_that_runs_out_first() {
        let read = |json: &str| tightest(&serde_json::from_str::<Vec<WireQuota>>(json).unwrap());
        let q = read(
            r#"[{"id":"1","resourceType":"count","used":5,"hardLimit":6,"types":["Email"]},
                {"id":"2","resourceType":"octets","used":50,"hardLimit":1000,"scope":"domain","types":["Mail","Calendar"]},
                {"id":"3","resourceType":"octets","used":70,"limit":100,"dataTypes":["Email"]},
                {"id":"4","resourceType":"octets","used":9,"hardLimit":10,"types":["Calendar"]},
                {"id":"5","resourceType":"octets","used":9,"hardLimit":0}]"#,
        );
        assert_eq!(
            q,
            Some(Quota {
                used: 70,
                limit: 100
            })
        );
        assert_eq!(read("[]"), None);
        assert_eq!(
            read(r#"[{"resourceType":"octets","used":"much","hardLimit":10}]"#),
            Some(Quota { used: 0, limit: 10 })
        );
    }

    #[test]
    fn text_from_html() {
        assert_eq!(
            text_of(
                "<div>Hi &amp; bye,<br/>I am\n away &lt;until&gt; <b>Monday</b>.</div><P>Regards</P>"
            ),
            "Hi & bye,\nI am away <until> Monday.\nRegards"
        );
        assert_eq!(text_of("no tags"), "no tags");
        assert_eq!(text_of("a < b"), "a");
        assert_eq!(text_of("é<é>é"), "éé");
        assert_eq!(text_of(""), "");
        text_of(&"é".repeat(MAX_REPLY));
    }
}
