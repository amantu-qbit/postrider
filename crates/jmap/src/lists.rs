//! Lists of messages that are longer than what a server gives at once.
//!
//! How much that is differs, and not every server says when it has given less than it was asked
//! for (RFC 8620, 5.5). So a list is known when the server has counted no more messages than it
//! gave, or when nothing comes after the last one. If in doubt it is not known: what is missing in
//! a list is taken for deleted.

use crate::errors::MethodError;
use crate::provider::JmapProvider;
use crate::session::Session;
use crate::sync::QueryResult;
use pr_types::{Error, Result};
use serde_json::Value;
use std::sync::Arc;

/// Ids in one list. Who needs it has to do without if there are more.
const MAX_IDS: usize = 20_000;
/// Questions about one list after the first.
const MAX_QUESTIONS: usize = 50;

/// What is known of a list.
#[derive(Debug, PartialEq)]
enum List {
    /// All of it, or all up to the message it was read for.
    Known(Vec<String>),
    /// The first ones. There are more.
    Begun(Vec<String>),
    Unknown,
}

impl List {
    /// Takes over an answer. `before`: what is known already. `last`: the message up to which the
    /// list matters.
    fn read(
        before: Vec<String>,
        answer: Result<QueryResult, MethodError>,
        last: Option<&str>,
    ) -> Result<Self> {
        let found = match answer.map_err(Error::from) {
            Ok(found) => found,
            Err(e) if e.is_transient() => return Err(e),
            Err(_) => return Ok(Self::Unknown),
        };
        if before.is_empty() && found.is_complete() {
            return Ok(Self::Known(found.ids.0));
        }
        let Some(first) = found.ids.0.first() else {
            // Without a count, an empty list at the beginning could mean anything. Later it is the
            // end, unless the count says that the server has only lost its place.
            let is_all = found.total.is_none_or(|total| total <= before.len() as u64);
            return Ok(if is_all && !before.is_empty() {
                Self::Known(before)
            } else {
                Self::Unknown
            });
        };
        if before.contains(first) {
            // There are servers that do not know anchors, and begin with the first one again.
            return Ok(Self::Unknown);
        }
        let mut all = before;
        for id in found.ids.0 {
            let is_last = Some(id.as_str()) == last;
            all.push(id);
            if is_last {
                return Ok(Self::Known(all));
            }
        }
        Ok(if all.len() < MAX_IDS {
            Self::Begun(all)
        } else {
            Self::Unknown
        })
    }
}

impl JmapProvider {
    /// The ids in the list `query` asks for, at least up to the message `last` if that is in it.
    /// `first` is the answer to the question as it is. `None` if the server cannot tell.
    ///
    /// Messages that arrive in between are missing. They have come after the state that was
    /// current before, so the next sync reports them.
    pub(crate) async fn whole_list(
        &self,
        session: &Arc<Session>,
        query: &Value,
        first: Result<QueryResult, MethodError>,
        last: Option<&str>,
    ) -> Result<Option<Vec<String>>> {
        let mut list = List::read(Vec::new(), first, last)?;
        for _ in 0..MAX_QUESTIONS {
            let List::Begun(ids) = list else { break };
            let mut query = query.clone();
            if let (Value::Object(members), Some(end)) = (&mut query, ids.last()) {
                members.insert("anchor".into(), end.clone().into());
                members.insert("anchorOffset".into(), 1.into());
            }
            let answer = self.ask(session, "Email/query", query).await?;
            list = List::read(ids, answer, last)?;
        }
        Ok(match list {
            List::Known(ids) => Some(ids),
            List::Begun(_) | List::Unknown => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_list_that_comes_in_parts() {
        let list = |ids: &str| {
            ids.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let read = |before: &str, ids: &str, total: Value| {
            let answer = json!({ "ids": list(ids), "total": total });
            List::read(
                list(before),
                Ok(serde_json::from_value(answer).unwrap()),
                Some("x"),
            )
            .unwrap()
        };
        assert_eq!(read("", "a x b", json!(3)), List::Known(list("a x b")));
        assert_eq!(
            read("", "a b", json!(2)),
            List::Known(list("a b")),
            "it is not there any more"
        );
        assert_eq!(read("", "", json!(0)), List::Known(vec![]));
        // That there are fewer than were asked for does not mean that it is all.
        assert_eq!(read("", "a b", json!(3)), List::Begun(list("a b")));
        assert_eq!(read("", "a b", Value::Null), List::Begun(list("a b")));
        assert_eq!(read("", "", Value::Null), List::Unknown);
        assert_eq!(read("", "", json!(3)), List::Unknown);
        assert_eq!(read("", "a x b", json!(9)), List::Known(list("a x")));
        assert_eq!(read("a b", "c d", json!(9)), List::Begun(list("a b c d")));
        assert_eq!(read("a b", "c x d", json!(9)), List::Known(list("a b c x")));
        // As many as are counted now need not be all: some of the first ones may be gone.
        assert_eq!(read("a b", "c d", json!(4)), List::Begun(list("a b c d")));
        // The end, also if some have gone in the meantime.
        for total in [json!(2), json!(1), Value::Null] {
            assert_eq!(read("a b", "", total), List::Known(list("a b")));
        }
        assert_eq!(
            read("a b", "", json!(4)),
            List::Unknown,
            "it has lost its place"
        );
        assert_eq!(
            read("a b", "a b", json!(9)),
            List::Unknown,
            "it begins anew"
        );
        let many: String = (0..MAX_IDS).map(|n| format!("m{n} ")).collect();
        assert_eq!(read("a", &many, Value::Null), List::Unknown);
    }

    #[test]
    fn errors_that_pass_are_worth_another_try() {
        let error = |kind: &str| {
            let error = serde_json::from_value(json!({ "type": kind })).unwrap();
            List::read(vec![], Err(error), None)
        };
        assert_eq!(error("unsupportedFilter").unwrap(), List::Unknown);
        assert_eq!(error("anchorNotFound").unwrap(), List::Unknown);
        assert!(error("serverUnavailable").is_err());
    }
}
