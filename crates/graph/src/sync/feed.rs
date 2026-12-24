//! The feed of changes in a folder.
//!
//! `concepts/delta-query-messages.md` and `api-reference/v1.0/api/message-delta.md`: at first the
//! service names every message in the folder, page by page, and then hands out a link that leads to
//! what has changed since. Items can come several times and in any order, changed ones with nothing
//! but their id and what is different, and messages that moved away like deleted ones.
//!
//! So we take from it only *which* messages have changed, and ask for each what it is like now, see
//! [`resolve`](super::resolve).

use super::listing::LIGHT;
use crate::GraphProvider;
use crate::api::{Call, Failure, Lane, Path};
use crate::model::{Message, Page};
use pr_types::{Error, Result};
use std::collections::HashSet;

/// A page of light descriptions.
const LIMIT: usize = 16 << 20;

/// One page of the feed.
#[derive(Debug, Default)]
pub(super) struct News {
    /// Changed or new, or named for no reason.
    pub named: Vec<Message>,
    /// No longer in the folder, as the feed has it. Not in `named`.
    pub removed: Vec<String>,
    /// Where to go on.
    pub link: String,
    /// The link leads to more of the same, not to what is yet to happen.
    pub more: bool,
}

impl News {
    pub fn is_empty(&self) -> bool {
        self.named.is_empty() && self.removed.is_empty()
    }
}

/// The address that begins a feed.
pub(super) fn beginning(folder: &str) -> Path {
    Path::new("/me/mailFolders")
        .id(folder)
        .then("/messages/delta")
        .query("$select", LIGHT)
}

/// `concepts/delta-query-messages.md`: the size of a page is a preference and not part of the link.
pub(super) fn page_size(n: usize) -> String {
    format!("odata.maxpagesize={n}")
}

impl GraphProvider {
    pub(super) fn news(&self, page: Page<Message>) -> Result<News> {
        // Never both, says the document.
        let (link, more) = match (&page.next, &page.delta) {
            (Some(next), _) => (self.api.base.own(next)?, true),
            (None, Some(delta)) => (self.api.base.own(delta)?, false),
            (None, None) => {
                return Err(Error::protocol(
                    "Microsoft did not say how the list of changes goes on",
                ));
            }
        };
        if !page.value.whole {
            return Err(Error::protocol(
                "Microsoft sent a list of changes that we do not understand",
            ));
        }
        let (removed, named): (Vec<Message>, Vec<Message>) = page
            .value
            .items
            .into_iter()
            .filter(|m| !m.id.is_empty())
            .partition(|m| m.removed.is_some());
        let still_named: HashSet<&str> = named.iter().map(|m| m.id.as_str()).collect();
        let mut seen = HashSet::new();
        let removed: Vec<String> = removed
            .iter()
            .filter(|m| !still_named.contains(m.id.as_str()))
            .map(|m| m.id.clone())
            .collect();
        let removed = removed
            .into_iter()
            .filter(|id| seen.insert(id.clone()))
            .collect();
        Ok(News {
            named,
            removed,
            link,
            more,
        })
    }

    pub(super) async fn follow(
        &self,
        lane: Lane,
        link: &str,
        size: usize,
    ) -> Result<News, Failure> {
        let call = Call::get(Path::link(link), lane).prefer(page_size(size));
        let page = self.api.json(&call, LIMIT).await?;
        self.news(page).map_err(Failure::Lost)
    }

    pub(super) async fn begin(
        &self,
        lane: Lane,
        folder: &str,
        size: usize,
    ) -> Result<News, Failure> {
        let page = self
            .api
            .json(
                &Call::get(beginning(folder), lane).prefer(page_size(size)),
                LIMIT,
            )
            .await?;
        self.news(page).map_err(Failure::Lost)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_page_of_changes() {
        let provider = crate::tests::provider();
        let page = |body: &str| provider.news(serde_json::from_str(body).unwrap());
        let news = page(
            r#"{"@odata.deltaLink":"https://graph.microsoft.com/v1.0/me/d?$deltatoken=x","value":[
                {"id":"a","isRead":"true"},{"id":"b","@removed":{"reason":"deleted"}},{"id":"a"},
                {"id":"b","@removed":{"reason":"changed"}},{"id":"c","@removed":{"reason":"changed"}},{"id":"c"},{}]}"#,
        )
        .unwrap();
        assert_eq!(
            news.named.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a", "a", "c"]
        );
        assert_eq!(
            (news.removed.as_slice(), news.more),
            (["b".to_owned()].as_slice(), false)
        );
        assert_eq!(news.link, "/me/d?$deltatoken=x");
        for bad in [
            r#"{"value":[]}"#,
            r#"{"@odata.deltaLink":"https://graph.microsoft.com/v1.0/me/d"}"#,
            r#"{"@odata.deltaLink":"https://evil.example/v1.0/me/d","value":[]}"#,
            r#"{"@odata.nextLink":"https://graph.microsoft.com/v1.0/me/d","value":[1]}"#,
        ] {
            assert!(page(bad).is_err(), "{bad}");
        }
    }
}
