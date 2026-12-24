//! Reading a folder sorted by date, newest first.
//!
//! A place in the folder is a date and not a number of messages to skip, so mail that comes or goes
//! meanwhile shifts nothing, and a listing that was interrupted goes on after days as if nothing had
//! happened. Dates are whole seconds here. Where a page ends in the middle of a second, the next one
//! begins with that second again.
//!
//! `api-reference/v1.0/api/user-list-messages.md` wants the property to sort by in the filter as
//! well, if there is one, before all others.

use super::resolve::Found;
use super::state::Cursor;
use crate::GraphProvider;
use crate::api::{Call, Failure, Lane, Path};
use crate::model::{Folder, Message, Page};
use pr_types::{Error, ErrorKind, Result, Timestamp};
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::time::Instant;

/// What tells two versions of a message apart, see [`Seen`](super::state::Seen).
pub(super) const LIGHT: &str =
    "id,changeKey,parentFolderId,receivedDateTime,isRead,flag,categories";
/// One page of whole messages. Two hundred of them have between one and four megabytes.
pub(super) const LIMIT: usize = 48 << 20;
/// `concepts/paging.md` and the documents about lists: up to 1000, but large pages can end in 504.
/// So we begin in the middle and see how long it takes.
pub(crate) const FIRST_SIZE: usize = 100;
const SMALLEST: usize = 10;
const LARGEST: usize = 250;
const QUICK: Duration = Duration::from_millis(1500);
const SLOW: Duration = Duration::from_secs(6);
const ATTEMPTS: u32 = 3;
/// When many messages have the same second: this many are read again with the next page, to see that
/// none was skipped. No more of them than fit into the smallest page.
const OVERLAP: usize = 3;
/// Pages of ids that all have the same second.
const MAX_PAGES: usize = 30;
/// How often such a list is read until it is the same twice.
const ROUNDS: usize = 4;

/// A piece of a folder.
#[derive(Debug, Default)]
pub(super) struct Window {
    pub messages: Vec<Message>,
    /// Others in the range that `covers` says, which came with earlier windows.
    pub also: Vec<String>,
    /// Everything received from the first of these until before the second is here. `None` if that
    /// cannot be said of any range. Never empty, once [`GraphProvider::place`] is done with it.
    pub covers: Option<(Timestamp, Timestamp)>,
    /// Where to go on, if there is something older.
    pub next: Option<Cursor>,
}

fn request(folder: &str, cursor: &Cursor, size: usize) -> Path {
    let mut path = Path::new("/me/mailFolders").id(folder).then("/messages");
    if let Some(before) = cursor.before {
        path = path.query(
            "$filter",
            &format!("receivedDateTime lt {}", crate::time::format(before)),
        );
    }
    let path = path
        .query("$orderby", "receivedDateTime desc")
        .query("$top", &size.to_string());
    match &cursor.within {
        Some((read, _)) => path.query("$skip", &read.saturating_sub(OVERLAP).to_string()),
        None => path,
    }
}

/// What a page says, and does not say.
pub(super) fn cut(page: Page<Message>, cursor: &Cursor) -> Result<Window> {
    let until = cursor.before.unwrap_or(Timestamp::MAX);
    // Those without a date are filed at 0, where no range begins.
    let whole = page.value.whole && page.value.items.iter().all(|m| !m.id.is_empty());
    let mut messages = page.value.items;
    let more = page.next.is_some();
    // Of the second that a page did not suffice for, only the rest is here.
    let until = match &cursor.within {
        None => until,
        Some((_, last)) => {
            let Some(at) = messages.iter().position(|m| m.id == *last) else {
                // Something is gone and the others have moved up. Begin this second again.
                let next = Some(Cursor {
                    within: None,
                    ..cursor.clone()
                });
                return Ok(Window {
                    next,
                    ..Window::default()
                });
            };
            messages.drain(..=at);
            until - 1
        }
    };
    if !more {
        let covers = whole.then_some((1, until)).filter(|(a, b)| a < b);
        return Ok(Window {
            messages,
            covers,
            ..Window::default()
        });
    }
    let Some(oldest) = messages.iter().filter_map(Message::received).min() else {
        return Err(Error::protocol(
            "Microsoft sent a page of messages that leads nowhere",
        ));
    };
    let next = oldest.saturating_add(1);
    // A second that did not fit into a page is complete as soon as something older appears. That is
    // read again from its beginning, because it may not fit either.
    if next < until || next == until && cursor.within.is_some() {
        let covers = whole.then_some((next, until));
        return Ok(Window {
            messages,
            covers,
            next: Some(Cursor::before(next)),
            ..Window::default()
        });
    }
    let read = cursor.within.as_ref().map_or(0, |(n, _)| *n) + messages.len();
    let within = messages.last().map(|m| (read, m.id.clone()));
    let before = cursor.before.or(Some(next));
    Ok(Window {
        messages,
        next: Some(Cursor { before, within }),
        ..Window::default()
    })
}

impl GraphProvider {
    /// Whole messages from a place in a folder on.
    pub(super) async fn window(
        &self,
        lane: Lane,
        folder: &str,
        cursor: &Cursor,
        size: Option<usize>,
    ) -> Result<Window> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let usual = self.page.load(Ordering::Relaxed);
            let size = size.unwrap_or(usual).min(usual);
            let path = self.shape.of(request(folder, cursor, size));
            let begun = Instant::now();
            // Not repeated as it is: if it takes too long, a smaller one may not.
            let answer = match self.api.call(&Call::get(path, lane).once()).await {
                Ok(reply) => match reply.bytes(LIMIT).await {
                    Ok(body) => Ok(serde_json::from_slice::<Page<Message>>(&body)?),
                    Err(e) => Err(e),
                },
                Err(Failure::Refused(p)) if self.shape.simplify(&p) => continue,
                // Without a connection, a smaller page does not help either.
                Err(Failure::NotSent(e)) => return Err(e),
                Err(failure) => Err(failure.error()),
            };
            let again = |e: &Error| {
                matches!(e.kind, ErrorKind::Network | ErrorKind::Timeout) && attempt < ATTEMPTS
            };
            let page = match answer {
                Ok(page) => page,
                // More than any page of messages without their attachments can have.
                Err(e)
                    if e.kind == ErrorKind::Protocol
                        && (self.shape.too_large() || size > SMALLEST) =>
                {
                    self.page.store((size / 2).max(SMALLEST), Ordering::Relaxed);
                    continue;
                }
                Err(e) if again(&e) => {
                    self.page
                        .store((usual / 3).max(SMALLEST), Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(300 << attempt)).await;
                    continue;
                }
                Err(e) if matches!(e.kind, ErrorKind::Network | ErrorKind::Timeout) => {
                    return self.piecemeal(lane, folder, cursor).await;
                }
                Err(e) => return Err(e),
            };
            match begun.elapsed() {
                t if t < QUICK && size == usual => self
                    .page
                    .store((usual * 3 / 2).min(LARGEST), Ordering::Relaxed),
                t if t > SLOW => self.page.store((size / 2).max(SMALLEST), Ordering::Relaxed),
                _ => {}
            }
            let mut window = self.place(lane, folder, page, cursor).await?;
            self.complete(lane, &mut window.messages).await?;
            return Ok(window);
        }
    }

    /// Messages one by one, where the service fails for all of them together. One that it cannot read
    /// would otherwise be the end of the folder.
    async fn piecemeal(&self, lane: Lane, folder: &str, cursor: &Cursor) -> Result<Window> {
        let mut window = self.glance(lane, folder, cursor, SMALLEST).await?;
        let ids: Vec<String> = window.messages.drain(..).map(|m| m.id).collect();
        for found in self
            .look_up(
                lane,
                folder,
                &ids.iter().map(String::as_str).collect::<Vec<_>>(),
            )
            .await?
        {
            match found {
                Found::Here(m) if m.parent_folder_id.as_deref().is_none_or(|p| p == folder) => {
                    window.messages.push(*m)
                }
                // It is there, whatever it is.
                Found::Unknown(id) => window.also.push(id),
                Found::Here(_) | Found::Gone(_) => {}
            }
        }
        Ok(window)
    }

    /// Messages from a place on, with no more than it takes to see whether they have changed.
    pub(super) async fn glance(
        &self,
        lane: Lane,
        folder: &str,
        cursor: &Cursor,
        size: usize,
    ) -> Result<Window> {
        let path = request(folder, cursor, size).query("$select", LIGHT);
        let page = self.api.json(&Call::get(path, lane), LIMIT).await?;
        self.place(lane, folder, page, cursor).await
    }

    async fn place(
        &self,
        lane: Lane,
        folder: &str,
        page: Page<Message>,
        cursor: &Cursor,
    ) -> Result<Window> {
        if page.value.items.is_empty() && page.next.is_some() {
            return Err(Error::protocol(
                "Microsoft sent a page without messages in the middle of a folder",
            ));
        }
        let mut window = cut(page, cursor)?;
        // A second that took several pages can only be judged as a whole.
        if cursor.within.is_some()
            && let Some((from, second)) = window.covers
            && let Some(all) = self.around(lane, folder, second).await?
        {
            window.also = all;
            window.covers = Some((from, second.saturating_add(1)));
        }
        window.covers = window.covers.filter(|(from, until)| from < until);
        Ok(window)
    }

    /// The ids of all messages that were received in a second, and in the ones before and after it,
    /// because no document says whether the service cuts off fractions or rounds them. `None` if the
    /// list does not end or does not hold still.
    async fn around(
        &self,
        lane: Lane,
        folder: &str,
        second: Timestamp,
    ) -> Result<Option<Vec<String>>> {
        let (from, until) = (second.saturating_sub(1).max(1), second.saturating_add(2));
        let (a, b) = (crate::time::format(from), crate::time::format(until));
        let first = Path::new("/me/mailFolders")
            .id(folder)
            .then("/messages")
            .query("$select", "id");
        let first = first.query(
            "$filter",
            &format!("receivedDateTime ge {a} and receivedDateTime lt {b}"),
        );
        let first = first.query("$top", "1000");
        let mut before = None;
        for _ in 0..ROUNDS {
            let (mut all, mut pages, mut path) = (HashSet::new(), 0, Some(first.clone()));
            while let Some(this) = path.take() {
                let page: Page<Message> = self.api.json(&Call::get(this, lane), LIMIT).await?;
                pages += 1;
                if !page.value.whole || page.next.is_some() && pages >= MAX_PAGES {
                    return Ok(None);
                }
                all.extend(page.value.items.into_iter().map(|m| m.id));
                path = page
                    .next
                    .map(|link| self.api.base.own(&link))
                    .transpose()?
                    .map(|link| Path::link(&link));
            }
            // A page shows one moment. Between two of them a message can disappear, and then the
            // next one moves up into the page that has been read already, and is not seen.
            if pages == 1 || before.as_ref() == Some(&all) {
                return Ok(Some(all.into_iter().collect()));
            }
            before = Some(all);
        }
        Ok(None)
    }

    /// How many things the folder contains. Not all of them have to be messages.
    pub(super) async fn count(&self, lane: Lane, folder: &str) -> Result<u64> {
        let folder: Folder = self
            .api
            .json(&Call::get(counting(folder), lane), LIMIT)
            .await?;
        Ok(folder.total_item_count.unwrap_or_default().into())
    }

    /// The first look at a folder, to be asked together with others.
    pub(super) fn first_window(&self, folder: &str, size: usize) -> Path {
        self.shape.of(request(folder, &Cursor::default(), size))
    }
}

pub(super) fn counting(folder: &str) -> Path {
    Path::new("/me/mailFolders")
        .id(folder)
        .query("$select", "id,totalItemCount")
}

/// Whether a list that ends after `listed` messages can be believed. The service has an own count.
/// It may be higher, because a folder can contain other things than messages, but a list that is
/// empty or short for no reason must not empty the folder here as well.
pub(super) fn plausible(listed: u64, count: u64) -> bool {
    count
        <= listed
            .saturating_mul(2)
            .max(if listed == 0 { 0 } else { 50 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(items: &[(&str, i64)], more: bool) -> Page<Message> {
        let items: Vec<String> = items
            .iter()
            .map(|(id, t)| {
                format!(
                    r#"{{"id":"{id}","receivedDateTime":"{}"}}"#,
                    crate::time::format(*t)
                )
            })
            .collect();
        let next = if more {
            r#","@odata.nextLink":"x""#
        } else {
            ""
        };
        serde_json::from_str(&format!(r#"{{"value":[{}]{next}}}"#, items.join(","))).unwrap()
    }
    fn ids(w: &Window) -> String {
        w.messages.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn a_page_covers_whole_seconds_only() {
        let w = cut(
            page(&[("a", 90), ("b", 80), ("c", 80)], true),
            &Cursor::default(),
        )
        .unwrap();
        assert_eq!(
            (w.covers, w.next),
            (Some((81, i64::MAX)), Some(Cursor::before(81)))
        );
        let w = cut(
            page(&[("b", 80), ("c", 80), ("d", 80), ("e", 70)], true),
            &Cursor::before(81),
        )
        .unwrap();
        assert_eq!(
            (w.covers, w.next),
            (Some((71, 81)), Some(Cursor::before(71)))
        );
        let w = cut(page(&[("e", 70)], false), &Cursor::before(71)).unwrap();
        assert_eq!((w.covers, w.next), (Some((1, 71)), None));
        assert_eq!(
            cut(page(&[], false), &Cursor::default()).unwrap().covers,
            Some((1, i64::MAX))
        );
    }

    #[test]
    fn a_second_with_more_than_a_page() {
        let at = Cursor::before(81);
        let w = cut(page(&[("a", 80), ("b", 80), ("c", 80)], true), &at).unwrap();
        let next = w.next.unwrap();
        assert_eq!(
            (w.covers, &next),
            (
                None,
                &Cursor {
                    before: Some(81),
                    within: Some((3, "c".into()))
                }
            )
        );
        // The overlap shows that nothing has been skipped.
        let w = cut(
            page(
                &[("b", 80), ("c", 80), ("d", 80), ("e", 79), ("f", 78)],
                true,
            ),
            &next,
        )
        .unwrap();
        assert_eq!(
            (ids(&w).as_str(), w.covers, w.next),
            ("def", Some((79, 80)), Some(Cursor::before(79)))
        );
        // The second before it may be just as full.
        let w = cut(page(&[("c", 80), ("d", 80), ("e", 79)], true), &next).unwrap();
        assert_eq!(
            (ids(&w).as_str(), w.covers, w.next),
            ("de", Some((80, 80)), Some(Cursor::before(80)))
        );
        // Something has been.
        let w = cut(page(&[("d", 80), ("e", 79)], true), &next).unwrap();
        assert_eq!((ids(&w).as_str(), w.covers, w.next), ("", None, Some(at)));
    }

    #[test]
    fn a_message_without_a_date() {
        let page = r#"{"value":[{"id":"a","receivedDateTime":"1970-01-01T00:01:30Z"},{"id":"b"}]}"#;
        let w = cut(serde_json::from_str(page).unwrap(), &Cursor::default()).unwrap();
        assert_eq!((ids(&w).as_str(), w.covers), ("ab", Some((1, i64::MAX))));
    }

    #[test]
    fn what_cannot_be_read_removes_nothing() {
        let broken = r#"{"value":[{"id":"a","receivedDateTime":"1970-01-01T00:01:00Z"},7]}"#;
        assert_eq!(
            cut(serde_json::from_str(broken).unwrap(), &Cursor::default())
                .unwrap()
                .covers,
            None
        );
        for nothing in ["{}", r#"{"value":null}"#, r#"{"error":{}}"#] {
            assert_eq!(
                cut(serde_json::from_str(nothing).unwrap(), &Cursor::default())
                    .unwrap()
                    .covers,
                None
            );
        }
        assert!(
            cut(
                serde_json::from_str(r#"{"value":[{"id":"a"}],"@odata.nextLink":"x"}"#).unwrap(),
                &Cursor::default()
            )
            .is_err()
        );
    }

    #[test]
    fn a_list_that_is_too_short_is_not_believed() {
        assert!(plausible(0, 0) && plausible(3, 40) && plausible(1000, 1900));
        assert!(!plausible(0, 1) && !plausible(3, 5000) && !plausible(1000, 50_000));
    }
}
