//! Listing a folder from new to old while others change it.
//!
//! Pages are asked for by position, and positions shift with everything that arrives or disappears
//! above them. So each page overlaps with what is known, and has to prove that it does: it contains
//! the item where the last one ended, or begins with something newer. If it does not, items have
//! disappeared above and the page before is asked for.
//!
//! Exchange knows the time of arrival by the second here. Items of the same second come in some
//! order that stays the same, but a range of time can only be complete if it consists of whole
//! seconds. That is why a stretch ends where a second ends.

use super::Folder;
use super::state::{Head, Mark, Phase};
use crate::find::{self, PAGE, Page};
use crate::items::Listed;
use pr_types::{Error, RemoteChange, Result, Timestamp};

/// Items that a page repeats from the one before it.
const OVERLAP: usize = 20;
/// More than this in one second does not happen, except when a program has stored them all under
/// the time of its own run. Then we give up on finding out which of them have disappeared while
/// there was no token, and keep the memory.
const MAX_IN_ONE_SECOND: usize = 20_000;
/// Requests for one stretch. Reached only if the folder changes faster than it can be read.
const MAX_REQUESTS: usize = 10_000;

/// Neighbouring items of a folder, from new to old.
#[derive(Debug)]
pub(crate) struct Stretch {
    /// Each with the time that it is sorted under.
    items: Vec<(Timestamp, Listed)>,
    /// So many of them are dealt with.
    done: usize,
    /// How many items the folder has before the first of these.
    offset: usize,
    /// Where the stretch begins.
    after: Option<Mark>,
    /// The folder ends with it.
    is_last: bool,
    retain: Option<RemoteChange>,
    /// The token has been at the present since the list was made.
    pub mentioned: bool,
    pub total: Option<usize>,
}

/// The time an item is sorted under: that of its arrival, or if it has none or a server does not
/// sort properly, that of the item before it. So these times never increase, and no item is under
/// a later time than its own.
fn sorted_under(item: &Listed, before: Timestamp) -> Timestamp {
    item.received.map_or(before, |time| time.min(before))
}

impl Stretch {
    /// A folder as a whole, in any order.
    pub fn whole(mut listed: Vec<Listed>) -> Self {
        listed.sort_by_key(|item| std::cmp::Reverse(item.received));
        let mut stretch = Self::new(None, 0);
        stretch.total = Some(listed.len());
        stretch.extend(listed);
        stretch.end(true);
        stretch.mentioned = true;
        stretch
    }

    fn new(after: Option<Mark>, offset: usize) -> Self {
        Self {
            items: Vec::new(),
            done: 0,
            offset,
            after,
            is_last: false,
            retain: None,
            mentioned: false,
            total: None,
        }
    }

    fn extend(&mut self, listed: Vec<Listed>) {
        let mut time = match self.items.last() {
            Some((time, _)) => *time,
            None => self.after.as_ref().map_or(Timestamp::MAX, |mark| mark.time),
        };
        self.items.extend(listed.into_iter().map(|item| {
            time = sorted_under(&item, time);
            (time, item)
        }));
    }

    /// Cuts off the last second unless it is known to be complete. False if nothing would remain,
    /// so that more is needed.
    fn end(&mut self, is_last: bool) -> bool {
        let last = self.items.last().map(|(time, _)| *time);
        let from = match last {
            _ if is_last => Timestamp::MIN,
            None => return false,
            Some(last) => {
                let complete = self.items.partition_point(|(time, _)| *time > last);
                if complete == 0 {
                    return false;
                }
                self.items.truncate(complete);
                last.saturating_add(1)
            }
        };
        self.is_last = is_last;
        // The second of the mark was complete in the stretch before.
        let until = self.after.as_ref().map_or(Timestamp::MAX, |mark| mark.time);
        let present = self.items.iter().map(|(_, item)| item.id.clone()).collect();
        self.retain = (from < until).then_some(RemoteChange::RetainIds {
            from,
            until,
            present,
        });
        true
    }

    /// Says which messages exist in the time that the stretch covers. Only once.
    pub fn take_retain(&mut self) -> Option<RemoteChange> {
        self.retain.take()
    }

    /// Whether filling can go on with this after `mark`.
    pub fn continues(&self, mark: Option<&Mark>) -> bool {
        self.mark_at(self.done).as_ref() == mark
    }

    pub fn is_empty(&self) -> bool {
        self.done >= self.items.len()
    }

    /// The items that are not dealt with yet, up to the first that `stop` is true for.
    pub fn open(&self, mut stop: impl FnMut(&Listed) -> bool) -> Vec<&Listed> {
        let open = self.items.iter().skip(self.done).map(|(_, item)| item);
        open.take_while(|item| !stop(item)).collect()
    }

    pub fn advance(&mut self, n: usize) {
        self.done = self.done.saturating_add(n).min(self.items.len());
    }

    /// The position after the first `n` items.
    fn mark_at(&self, n: usize) -> Option<Mark> {
        let Some((time, item)) = n.checked_sub(1).and_then(|n| self.items.get(n)) else {
            return self.after.clone();
        };
        Some(Mark {
            time: *time,
            id: Some(item.id.clone()),
            offset: self.offset.saturating_add(n),
        })
    }

    /// Where filling stands when `n` more items are dealt with. `wanted_no_more` says that what
    /// follows is too old, so that the next call sees it without asking the server.
    pub fn phase(&self, n: usize, wanted_no_more: bool, head: &Head) -> Phase {
        let n = self.done.saturating_add(n);
        let offset = self.offset.saturating_add(n);
        let mark = match self.items.get(n) {
            None if self.is_last => return Phase::Complete,
            Some((time, _)) if wanted_no_more => Some(Mark {
                time: *time,
                id: None,
                offset,
            }),
            _ => self.mark_at(n),
        };
        let head = if offset > head.count + PAGE {
            Head::default()
        } else {
            head.clone()
        };
        Phase::Filling { mark, head }
    }
}

/// Whether a page follows what comes before the mark without a gap.
fn reaches(page: &Page, offset: usize, mark: &Mark) -> bool {
    offset == 0
        || page
            .items
            .iter()
            .any(|item| Some(&item.id) == mark.id.as_ref())
        || page
            .items
            .iter()
            .find_map(|item| item.received)
            .is_some_and(|time| time > mark.time)
}

/// The index of the first item after the mark.
fn start(page: &Page, mark: &Mark) -> Option<usize> {
    if let Some(at) = page
        .items
        .iter()
        .position(|item| Some(&item.id) == mark.id.as_ref())
    {
        return (at + 1 < page.items.len()).then_some(at + 1);
    }
    // The item is gone. Those of its second are listed again, which does no harm.
    page.items
        .iter()
        .position(|item| item.received.is_some_and(|time| time <= mark.time))
}

impl Folder<'_> {
    /// Lists what comes after the mark.
    pub(super) async fn next_stretch(&self, after: Option<&Mark>) -> Result<Stretch> {
        let mut stretch: Option<Stretch> = None;
        let mut requests = 0;
        loop {
            let last = stretch.as_ref().and_then(|s| s.mark_at(s.items.len()));
            let (offset, page) = self
                .following(last.as_ref().or(after), &mut requests)
                .await?;
            let stretch = stretch.get_or_insert_with(|| Stretch::new(after.cloned(), offset));
            stretch.total = page.total;
            stretch.extend(page.items);
            if stretch.end(page.is_last) {
                break;
            }
            if stretch.items.len() >= MAX_IN_ONE_SECOND {
                tracing::warn!("too many messages have arrived in the same second to compare them");
                break;
            }
        }
        stretch.ok_or_else(|| Error::internal("a loop ended before it began"))
    }

    /// One page with the items that come after the mark, and its position. Empty only at the end
    /// of the folder.
    async fn following(&self, after: Option<&Mark>, requests: &mut usize) -> Result<(usize, Page)> {
        let mut offset = after.map_or(0, |mark| mark.offset.saturating_sub(OVERLAP));
        let mut back = OVERLAP;
        loop {
            self.check_cancelled()?;
            *requests += 1;
            if *requests > MAX_REQUESTS {
                return Err(Error::protocol("The folder changes too fast to be listed"));
            }
            let mut page = find::page(self.soap, Self::LANE, self.id, offset, PAGE).await?;
            let Some(mark) = after else {
                return Ok((offset, page));
            };
            if !reaches(&page, offset, mark) {
                back = back.saturating_mul(4);
                offset = offset.saturating_sub(back);
                continue;
            }
            match start(&page, mark) {
                Some(at) => {
                    page.items.drain(..at);
                    return Ok((offset.saturating_add(at), page));
                }
                None if page.is_last => {
                    page.items.clear();
                    return Ok((page.next, page));
                }
                // So much is new that everything on this page is.
                None => offset = page.next,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{Flags, RemoteFlags};

    fn item(id: &str, received: impl Into<Option<Timestamp>>) -> Listed {
        Listed {
            id: id.into(),
            received: received.into(),
            is_mail: true,
            version: 0,
            flags: RemoteFlags {
                known: Flags::empty(),
                set: Flags::empty(),
            },
            labels: Vec::new(),
        }
    }
    fn range(stretch: &mut Stretch) -> (Timestamp, Timestamp, String) {
        let Some(RemoteChange::RetainIds {
            from,
            until,
            present,
        }) = stretch.take_retain()
        else {
            panic!("nothing to retain")
        };
        (from, until, present.concat())
    }
    fn mark(time: Timestamp, id: &str) -> Mark {
        Mark {
            time,
            id: Some(id.into()),
            offset: 100,
        }
    }

    #[test]
    fn ends_where_a_second_ends() {
        let mut stretch = Stretch::new(None, 0);
        stretch.extend(vec![item("a", 9), item("b", 7), item("c", 5), item("d", 5)]);
        assert!(stretch.end(false));
        assert_eq!(range(&mut stretch), (6, Timestamp::MAX, "ab".into()));
        assert!(stretch.take_retain().is_none());

        let mut stretch = Stretch::new(Some(mark(5, "b")), 100);
        stretch.extend(vec![item("c", 5), item("d", 5)]);
        assert!(!stretch.end(false), "the second may go on");
        stretch.extend(vec![item("e", 5), item("f", 4), item("g", 3)]);
        assert!(stretch.end(false));
        assert_eq!(range(&mut stretch), (4, 5, "cdef".into()));
        assert_eq!(
            stretch.mark_at(3),
            Some(Mark {
                time: 5,
                id: Some("e".into()),
                offset: 103
            })
        );

        let mut stretch = Stretch::new(Some(mark(5, "b")), 100);
        assert!(stretch.end(true));
        assert_eq!(range(&mut stretch), (Timestamp::MIN, 5, String::new()));
        assert_eq!(stretch.phase(0, false, &Head::default()), Phase::Complete);
    }

    #[test]
    fn items_without_a_date_or_out_of_order_cost_nobody_else() {
        let mut stretch = Stretch::new(None, 0);
        stretch.extend(vec![
            item("a", None),
            item("b", 7),
            item("c", 9),
            item("d", None),
            item("e", 3),
        ]);
        assert!(stretch.end(false));
        let times: Vec<_> = stretch.items.iter().map(|(time, _)| *time).collect();
        assert_eq!(times, [Timestamp::MAX, 7, 7, 7]);
        // Whatever the stretches after this one retain, it ends before the time of any of these.
        assert_eq!(range(&mut stretch), (4, Timestamp::MAX, "abcd".into()));
    }

    #[test]
    fn a_folder_as_a_whole() {
        let mut stretch = Stretch::whole(vec![item("a", 1), item("b", None), item("c", 3)]);
        assert_eq!(range(&mut stretch).2, "cab");
        assert_eq!(stretch.open(|_| false).len(), 3);
        assert_eq!(stretch.open(|item| item.received == Some(1)).len(), 1);
        stretch.advance(1);
        let Phase::Filling { mark, .. } = stretch.phase(0, true, &Head::default()) else {
            panic!()
        };
        assert_eq!(
            mark,
            Some(Mark {
                time: 1,
                id: None,
                offset: 1
            })
        );
        assert_eq!(stretch.phase(2, false, &Head::default()), Phase::Complete);
        assert!(stretch.continues(Some(&Mark {
            time: 3,
            id: Some("c".into()),
            offset: 1
        })));
        assert!(!stretch.continues(None));
    }

    #[test]
    fn a_page_has_to_prove_that_nothing_is_missing() {
        let page = |items: Vec<Listed>| Page {
            items,
            ..Page::default()
        };
        let mark = mark(5, "m");
        let newer = page(vec![item("x", 6), item("y", 5), item("z", 4)]);
        assert!(reaches(&newer, 80, &mark));
        assert_eq!(start(&newer, &mark), Some(1));
        let same_second = page(vec![item("y", 5), item("z", 4)]);
        assert!(!reaches(&same_second, 80, &mark));
        assert!(reaches(&same_second, 0, &mark));
        let with_mark = page(vec![item("y", 5), item("m", 5), item("z", 5)]);
        assert!(reaches(&with_mark, 80, &mark));
        assert_eq!(start(&with_mark, &mark), Some(2));
        assert!(!reaches(&page(Vec::new()), 80, &mark));
        assert_eq!(start(&page(vec![item("x", 9), item("y", 6)]), &mark), None);
        assert_eq!(start(&page(vec![item("x", 9), item("m", 6)]), &mark), None);
    }
}
