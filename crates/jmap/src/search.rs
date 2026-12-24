//! Searching on the server, for mail that is not on this device.

use crate::errors::MethodError;
use crate::keywords;
use crate::provider::JmapProvider;
use crate::sync::{QueryResult, newest_first};
use crate::{dates, email};
use pr_types::{Error, RemoteQuery, RemoteRef, Result};
use serde_json::{Value, json};
use std::collections::HashSet;

/// A search stops after this many answers, whatever the limit.
const MAX_PAGES: usize = 20;
/// The largest number that JMAP has (RFC 8620, 1.3).
const MAX_NUMBER: u64 = (1 << 53) - 1;

impl JmapProvider {
    pub(crate) async fn find_messages(
        &self,
        query: &RemoteQuery,
        limit: u32,
    ) -> Result<Vec<RemoteRef>> {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let session = self.client.session().await?;
        let filter = filter(query);
        let mut found: Vec<RemoteRef> = Vec::new();
        let mut seen = HashSet::new();
        let mut position = 0_usize;
        for _ in 0..MAX_PAGES {
            let wanted = limit.saturating_sub(found.len());
            if wanted == 0 {
                break;
            }
            let arguments = json!({
                "filter": filter,
                "sort": newest_first(),
                "position": position,
                "limit": wanted,
            });
            let result: Result<QueryResult, MethodError> =
                self.ask(&session, "Email/query", arguments).await?;
            let result = result.map_err(Error::from)?;
            let ids = result.ids.0;
            // A server that gives fewer than it was asked for although there are more says so
            // (RFC 8620, 5.5).
            let is_last = ids.is_empty() || ids.len() < wanted && result.limit.is_none();
            position = position.saturating_add(ids.len());
            // When mail arrives between two pages, the second begins with the end of the first.
            let new = ids
                .into_iter()
                .filter(|id| email::is_id(id) && seen.insert(id.clone()));
            found.extend(new.take(wanted).map(RemoteRef::Id));
            if is_last {
                break;
            }
        }
        Ok(found)
    }
}

/// The question in the terms of RFC 8621, 4.4.1. Where the two do not agree about what a term means,
/// it finds more rather than less, because the engine looks at the results once more.
fn filter(query: &RemoteQuery) -> Value {
    let mut all: Vec<Value> = Vec::new();
    if let Some(mailbox) = &query.mailbox {
        all.push(match keywords::of_label(mailbox) {
            Some(keyword) => json!({ "hasKeyword": keyword }),
            None => json!({ "inMailbox": mailbox }),
        });
    }
    let terms = |name: &'static str, words: &[String]| -> Vec<Value> {
        words
            .iter()
            .filter_map(|w| term(w))
            .map(|w| json!({ name: w }))
            .collect()
    };
    all.extend(terms("text", &query.text));
    all.extend(terms("from", &query.from));
    all.extend(terms("subject", &query.subject));
    for word in query.to.iter().filter_map(|w| term(w)) {
        let anywhere = ["to", "cc", "bcc"].map(|field| json!({ field: word }));
        all.push(json!({ "operator": "OR", "conditions": anywhere }));
    }
    let has = |keyword: &str, yes: bool| {
        if yes {
            json!({ "hasKeyword": keyword })
        } else {
            json!({ "notKeyword": keyword })
        }
    };
    all.extend(query.unread.map(|unread| has("$seen", !unread)));
    all.extend(query.flagged.map(|flagged| has("$flagged", flagged)));
    all.extend(query.since.map(|t| json!({ "after": dates::format(t) })));
    all.extend(query.before.map(|t| json!({ "before": dates::format(t) })));
    all.extend(
        query
            .has_attachment
            .map(|yes| json!({ "hasAttachment": yes })),
    );
    all.extend(
        query
            .larger
            .map(|n| json!({ "minSize": n.min(MAX_NUMBER) })),
    );
    all.extend(
        query
            .smaller
            .map(|n| json!({ "maxSize": n.saturating_add(1).min(MAX_NUMBER) })),
    );
    match all.len() {
        0 => json!({}),
        1 => all.swap_remove(0),
        _ => json!({ "operator": "AND", "conditions": all }),
    }
}

/// Several words belong together, so they are written as a phrase.
fn term(words: &str) -> Option<String> {
    let words = words.trim();
    if words.is_empty() {
        return None;
    }
    if !words.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\')) {
        return Some(words.to_owned());
    }
    let mut phrase = String::with_capacity(words.len().saturating_add(8));
    phrase.push('"');
    for c in words.chars() {
        if matches!(c, '"' | '\'' | '\\') {
            phrase.push('\\');
        }
        phrase.push(c);
    }
    phrase.push('"');
    Some(phrase)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters() {
        assert_eq!(filter(&RemoteQuery::default()), json!({}));
        let q = RemoteQuery {
            mailbox: Some("kw:Work".into()),
            ..RemoteQuery::default()
        };
        assert_eq!(filter(&q), json!({ "hasKeyword": "work" }));
        let q = RemoteQuery {
            mailbox: Some("M".into()),
            text: vec![
                "a".into(),
                " ".into(),
                "two  words".into(),
                "it's \"so\"".into(),
            ],
            to: vec!["bob".into()],
            since: Some(0),
            unread: Some(true),
            flagged: Some(true),
            smaller: Some(u64::MAX),
            ..RemoteQuery::default()
        };
        assert_eq!(
            filter(&q),
            json!({ "operator": "AND", "conditions": [
                { "inMailbox": "M" },
                { "text": "a" },
                { "text": "\"two  words\"" },
                { "text": r#""it\'s \"so\"""# },
                { "operator": "OR", "conditions": [{ "to": "bob" }, { "cc": "bob" }, { "bcc": "bob" }] },
                { "notKeyword": "$seen" },
                { "hasKeyword": "$flagged" },
                { "after": "1970-01-01T00:00:00Z" },
                { "maxSize": MAX_NUMBER },
            ]})
        );
    }
}
