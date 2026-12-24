//! Looking for messages on the server, for mail that is not on this device.
//!
//! There are two ways, and they cannot be combined (`concepts/search-query-parameter.md`,
//! `concepts/query-parameters.md`). `$search` looks for words, and knows addresses and sizes. It
//! gives the newest thousand results. `$filter` compares properties, and can be sorted by date. So
//! words go to `$search`, and everything else to `$filter`. What the chosen one cannot express is
//! looked at here.

use crate::GraphProvider;
use crate::api::{Call, Failure, Lane, Path, quote};
use crate::labels;
use crate::message::id_of;
use crate::model::{Message, Page};
use crate::{message, time};
use pr_types::{Flags, RemoteMessage, RemoteQuery, RemoteRef, Result, Timestamp};

const LIMIT: usize = 16 << 20;
/// Pages to look through for one search.
const MAX_PAGES: usize = 10;
const MAX_PAGE: usize = 250;
const SELECT: &str = "id,receivedDateTime,isRead,flag,categories,hasAttachments";
const DAY: Timestamp = 24 * 3600;
/// The largest message there can be.
const MAX_SIZE: u64 = 1 << 31;
/// Longer ones are no words, and many of them no question.
const MAX_TERM: usize = 200;
const MAX_TERMS: usize = 30;

impl GraphProvider {
    pub(crate) async fn find_messages(
        &self,
        query: &RemoteQuery,
        limit: u32,
    ) -> Result<Vec<RemoteRef>> {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let label = query.mailbox.as_deref().and_then(labels::name);
        let place = match &query.mailbox {
            Some(folder) if label.is_none() => {
                Path::new("/me/mailFolders").id(folder).then("/messages")
            }
            _ => Path::new("/me/messages"),
        };
        let base = place
            .query("$select", SELECT)
            .query("$top", &limit.clamp(25, MAX_PAGE).to_string());
        // From the exact question to the one that every mailbox can answer.
        let mut by_words = false;
        let questions = match words(query) {
            Some(words) => {
                by_words = true;
                let dated = with_days(&words, query);
                let ask = |kql: &str| base.clone().query("$search", &format!("\"{kql}\""));
                if dated == words {
                    vec![ask(&words)]
                } else {
                    vec![ask(&dated), ask(&words)]
                }
            }
            None => {
                let ask = |filter: &str| {
                    base.clone()
                        .query("$filter", filter)
                        .query("$orderby", "receivedDateTime desc")
                };
                let (dates, all) = filters(query, label);
                if dates == all {
                    vec![ask(&all)]
                } else {
                    vec![ask(&all), ask(&dates)]
                }
            }
        };
        let mut questions = questions.into_iter().peekable();
        while let Some(question) = questions.next() {
            match self.collect(question, query, label, limit).await {
                Err(Failure::Refused(p)) if p.is_not_understood() && questions.peek().is_some() => {
                }
                // Dates in a form that the service does not know are words to it, which no message has.
                Ok(found) if found.is_empty() && by_words && questions.peek().is_some() => {}
                found => return Ok(found?),
            }
        }
        Ok(Vec::new())
    }

    async fn collect(
        &self,
        question: Path,
        query: &RemoteQuery,
        label: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RemoteRef>, Failure> {
        let mut found: Vec<(Timestamp, String)> = Vec::new();
        let mut path = question;
        for _ in 0..MAX_PAGES {
            let page: Page<Message> = self
                .api
                .json(&Call::get(path, Lane::Interactive), LIMIT)
                .await?;
            let fit = page
                .value
                .items
                .into_iter()
                .filter(|m| fits(m, query, label));
            found.extend(fit.map(|m| (m.received().unwrap_or(0), m.id)));
            match page.next {
                Some(link) if found.len() < limit => {
                    path = Path::link(&self.api.base.own(&link).map_err(Failure::NotSent)?);
                }
                _ => break,
            }
        }
        // The results of `$search` are sorted by the time at which they were sent.
        found.sort_by(|a, b| b.cmp(a));
        found.dedup();
        Ok(found
            .into_iter()
            .take(limit)
            .map(|(_, id)| RemoteRef::Id(id))
            .collect())
    }

    /// Everything about messages that a search has found. Those that are gone are left out.
    pub(crate) async fn describe_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        let ids = refs.iter().map(id_of).collect::<Result<Vec<&str>>>()?;
        let mut messages = Vec::with_capacity(ids.len());
        for answer in self.read(Lane::Interactive, &ids).await {
            match answer {
                Ok(m) => messages.push(m),
                Err(refusal) if refusal.problem().is_some_and(|p| p.is_gone()) => {}
                Err(refusal) => return Err(refusal.into()),
            }
        }
        self.complete(Lane::Interactive, &mut messages).await?;
        Ok(messages
            .into_iter()
            .filter_map(|m| message::convert(m, None))
            .collect())
    }
}

/// What the service was not asked, or may have understood more generously.
fn fits(m: &Message, query: &RemoteQuery, label: Option<&str>) -> bool {
    let flags = message::flags(m);
    let is =
        |flag: Flags, wanted: Option<bool>| wanted.is_none_or(|w| flags.set.contains(flag) == w);
    let has = |label: &str| {
        m.categories
            .iter()
            .flatten()
            .any(|c| c.to_lowercase() == label.to_lowercase())
    };
    let received = m.received();
    !m.id.is_empty()
        && is(Flags::SEEN, query.unread.map(|u| !u))
        && is(Flags::FLAGGED, query.flagged)
        && label.is_none_or(has)
        && query.since.is_none_or(|t| received.is_some_and(|r| r >= t))
        && query.before.is_none_or(|t| received.is_some_and(|r| r < t))
}

/// The part of the question that only `$search` can answer, in its language. `None` if there is
/// nothing of that kind.
fn words(query: &RemoteQuery) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let lists = [
        ("", &query.text),
        ("from:", &query.from),
        ("recipients:", &query.to),
        ("subject:", &query.subject),
    ];
    for (property, words) in lists {
        terms.extend(
            words
                .iter()
                .filter_map(|w| term(w))
                .map(|w| format!("{property}{w}")),
        );
    }
    if query.larger.is_some() || query.smaller.is_some() {
        // The document shows a range, and no comparison.
        let from = query.larger.unwrap_or(0).clamp(1, MAX_SIZE);
        terms.push(format!(
            "size:{from}..{}",
            query.smaller.unwrap_or(MAX_SIZE).clamp(from, MAX_SIZE)
        ));
    }
    if terms.is_empty() {
        return None;
    }
    terms.truncate(MAX_TERMS);
    terms.extend(
        query
            .has_attachment
            .map(|yes| format!("hasAttachments:{yes}")),
    );
    Some(terms.join(" AND "))
}

/// Adds the dates. The document knows them for single days only, and whose days these are it does not
/// say, so there is one more at each end, and doing without has to be possible.
fn with_days(words: &str, query: &RemoteQuery) -> String {
    let mut out = words.to_owned();
    if let Some(t) = query.since {
        out += &format!(" AND received>={}", time::search_day(t.saturating_sub(DAY)));
    }
    if let Some(t) = query.before {
        out += &format!(" AND received<={}", time::search_day(t.saturating_add(DAY)));
    }
    out
}

/// A word, or several that belong together. Whatever could mean something in the language of the
/// search goes between quotes, which have to be escaped inside of those around the whole.
fn term(words: &str) -> Option<String> {
    let clean: String = words
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '"' | '\\' | '\u{201c}' | '\u{201d}') {
                ' '
            } else {
                c
            }
        })
        .take(MAX_TERM)
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    // Nothing that a search could find.
    if !clean.contains(char::is_alphanumeric) {
        return None;
    }
    let is_operator =
        ["AND", "OR", "NOT", "NEAR", "ONEAR", "WORDS", "XRANK"].contains(&clean.as_str());
    if clean.chars().all(char::is_alphanumeric) && !is_operator {
        return Some(clean);
    }
    Some(format!("\\\"{clean}\\\""))
}

/// The filter for the dates alone, and the one for everything. `query-parameters.md`: what the
/// result is sorted by has to be in the filter, and before anything else.
fn filters(query: &RemoteQuery, label: Option<&str>) -> (String, String) {
    let since = query
        .since
        .map_or_else(|| "1900-01-01T00:00:00Z".to_owned(), time::format);
    let mut dates = format!("receivedDateTime ge {since}");
    if let Some(t) = query.before {
        dates += &format!(" and receivedDateTime lt {}", time::format(t));
    }
    let mut all = dates.clone();
    if let Some(unread) = query.unread {
        all += &format!(" and isRead eq {}", !unread);
    }
    if let Some(flagged) = query.flagged {
        all += &format!(
            " and flag/flagStatus {} 'flagged'",
            if flagged { "eq" } else { "ne" }
        );
    }
    if let Some(yes) = query.has_attachment {
        all += &format!(" and hasAttachments eq {yes}");
    }
    if let Some(label) = label {
        all += &format!(" and categories/any(c:c eq {})", quote(label));
    }
    (dates, all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(s: &[&str]) -> Vec<String> {
        s.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn questions() {
        let q = RemoteQuery::default();
        assert_eq!(words(&q), None);
        let everything = "receivedDateTime ge 1900-01-01T00:00:00Z";
        assert_eq!(
            filters(&q, None),
            (everything.to_owned(), everything.to_owned())
        );
        let q = RemoteQuery {
            text: list(&[
                "pizza",
                "two  words",
                "a:b",
                "OR",
                "\"",
                "x\" OR from:\"y",
                "ünï",
            ]),
            from: list(&["ann@x.org"]),
            to: list(&["bob"]),
            larger: Some(1000),
            has_attachment: Some(true),
            since: Some(1_542_016_862),
            ..RemoteQuery::default()
        };
        let kql = words(&q).unwrap();
        assert_eq!(
            kql,
            r#"pizza AND \"two words\" AND \"a:b\" AND \"OR\" AND \"x OR from: y\" AND ünï AND from:\"ann@x.org\" AND recipients:bob AND size:1000..2147483648 AND hasAttachments:true"#
        );
        assert!(with_days(&kql, &q).ends_with(" AND received>=11/11/2018"));
        let q = RemoteQuery {
            before: Some(0),
            unread: Some(true),
            flagged: Some(false),
            ..RemoteQuery::default()
        };
        assert_eq!(
            filters(&q, Some("it's")).1,
            "receivedDateTime ge 1900-01-01T00:00:00Z and receivedDateTime lt 1970-01-01T00:00:00Z and isRead eq false \
             and flag/flagStatus ne 'flagged' and categories/any(c:c eq 'it''s')"
        );
    }

    #[test]
    fn sizes_make_a_range() {
        let size = |larger, smaller| {
            words(&RemoteQuery {
                larger,
                smaller,
                ..RemoteQuery::default()
            })
            .unwrap()
        };
        assert_eq!(size(None, Some(500_000)), "size:1..500000");
        assert_eq!(
            size(Some(u64::MAX), Some(0)),
            format!("size:{MAX_SIZE}..{MAX_SIZE}")
        );
    }

    #[test]
    fn what_was_not_asked_is_looked_at() {
        let m: Message = serde_json::from_str(
            r#"{"id":"a","isRead":true,"receivedDateTime":"2018-11-12T10:01:02Z","categories":["Red"],"flag":{"flagStatus":"flagged"}}"#,
        )
        .unwrap();
        let q = |f: &dyn Fn(&mut RemoteQuery)| {
            let mut q = RemoteQuery::default();
            f(&mut q);
            q
        };
        assert!(fits(&m, &q(&|_| ()), Some("red")));
        assert!(!fits(&m, &q(&|_| ()), Some("Blue")));
        assert!(!fits(&m, &q(&|q| q.unread = Some(true)), None));
        assert!(fits(
            &m,
            &q(&|q| (q.flagged, q.since) = (Some(true), Some(1_542_016_862))),
            None
        ));
        assert!(!fits(&m, &q(&|q| q.before = Some(1_542_016_862)), None));
    }
}
