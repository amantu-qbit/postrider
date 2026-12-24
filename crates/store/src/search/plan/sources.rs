//! What a query refers to outside of messages.
//!
//! Everything is looked up when it is needed, and only once, however many queries ask for it.

use super::super::facts::Marks;
use crate::fault::Res;
use crate::query::is_quote;
use crate::roles::category_number;
use crate::words::fold;
use crate::work::Boxes;
use pr_types::{Category, MailboxRole};
use rusqlite::{Connection, params_from_iter};
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

/// Where conditions are looked up.
pub(in crate::search) struct Sources<'a> {
    pub conn: &'a Connection,
    /// Only what belongs to this account counts.
    pub account: Option<i64>,
    /// If only a few conversations are of interest, these are they.
    pub among: Option<Vec<u32>>,
    /// The query is a filter, which goes on working when nobody thinks of it any more. If a mailbox was
    /// renamed since, not everything may count as mail that is not in there.
    pub careful: bool,
    boxes: OnceCell<Boxes>,
    names: OnceCell<Vec<Name>>,
    /// Several filters may ask for the same.
    looked_up: RefCell<Vec<(Conversations, Rc<Marks>)>>,
}

/// What a mailbox can be called.
struct Name {
    id: i64,
    /// With the names of those it is in.
    exact: String,
    whole: String,
    last: String,
}

impl<'a> Sources<'a> {
    pub fn new(conn: &'a Connection, account: Option<i64>) -> Self {
        Self {
            conn,
            account,
            among: None,
            careful: false,
            boxes: OnceCell::new(),
            names: OnceCell::new(),
            looked_up: RefCell::default(),
        }
    }

    pub fn into_boxes(self) -> Res<Boxes> {
        self.boxes()?;
        Ok(self.boxes.into_inner().unwrap_or_default())
    }

    pub fn boxes(&self) -> Res<&Boxes> {
        if self.boxes.get().is_none() {
            let _ = self.boxes.set(Boxes::load(self.conn)?);
        }
        Ok(self.boxes.get_or_init(Boxes::default))
    }

    pub(super) fn accounts(&self) -> Res<Vec<i64>> {
        let all = self.boxes()?.account_ids();
        Ok(all
            .filter(|a| self.account.is_none_or(|of| of == *a))
            .collect())
    }

    /// All mailboxes of the accounts that these belong to.
    pub(super) fn next_to(&self, ids: &[i64]) -> Res<Vec<i64>> {
        let boxes = self.boxes()?;
        let of: BTreeSet<i64> = ids
            .iter()
            .filter_map(|id| boxes.get(*id))
            .map(|b| b.account)
            .collect();
        let all = boxes.all().filter(|b| of.contains(&b.account));
        Ok(all.map(|b| b.id).collect())
    }

    /// The mailboxes with this role.
    pub(super) fn with_role(&self, role: MailboxRole) -> Res<Vec<i64>> {
        let boxes = self.boxes()?;
        let of = |a: i64| boxes.account(a).and_then(|info| info.role(role));
        Ok(self.accounts()?.into_iter().filter_map(of).collect())
    }

    /// Conversations of which something is true that `thread` knows.
    pub(super) fn conversations(&self, state: Conversations) -> Res<Rc<Marks>> {
        let known = |all: &Vec<(Conversations, Rc<Marks>)>| {
            let one = all.iter().find(|(s, _)| *s == state)?;
            Some(one.1.clone())
        };
        if let Some(marks) = known(&self.looked_up.borrow()) {
            return Ok(marks);
        }
        let marks = Rc::new(self.look_up(state)?);
        self.looked_up.borrow_mut().push((state, marks.clone()));
        Ok(marks)
    }

    fn look_up(&self, state: Conversations) -> Res<Marks> {
        let (all, one) = match state {
            Conversations::Snoozed => (
                "SELECT id FROM thread INDEXED BY thread_snooze WHERE snoozed_until IS NOT NULL",
                "snoozed_until IS NOT NULL",
            ),
            Conversations::Muted => (
                "SELECT id FROM thread INDEXED BY thread_muted WHERE muted = 1",
                "muted = 1",
            ),
            Conversations::InTab(_) => (
                "SELECT id FROM thread INDEXED BY thread_category WHERE category = ?1 AND category <> 0",
                "category = ?2 AND category <> 0",
            ),
            Conversations::InAnyTab => (
                "SELECT id FROM thread INDEXED BY thread_category WHERE category <> 0",
                "category <> 0",
            ),
        };
        let value = match state {
            Conversations::InTab(c) => Some(category_number(c)),
            _ => None,
        };
        let mut out = Marks::default();
        match &self.among {
            None => {
                let mut s = self.conn.prepare_cached(all)?;
                let mut rows = s.query(params_from_iter(value))?;
                while let Some(r) = rows.next()? {
                    u32::try_from(r.get::<_, i64>(0)?)
                        .into_iter()
                        .for_each(|id| _ = out.insert(id));
                }
            }
            Some(some) => {
                let mut s = self
                    .conn
                    .prepare_cached(&format!("SELECT 1 FROM thread WHERE id = ?1 AND {one}"))?;
                for id in some {
                    if s.exists(params_from_iter(
                        [Some(i64::from(*id)), value].into_iter().flatten(),
                    ))? {
                        out.insert(*id);
                    }
                }
            }
        }
        Ok(out)
    }

    /// The mailboxes that somebody who writes this name can mean. `open`: they are still writing.
    pub(super) fn named(&self, name: &str, open: bool) -> Res<Vec<i64>> {
        let names = self.names()?;
        let (exact, asked) = (fold(name), loose(name));
        // The first way of reading it that leads somewhere counts.
        let ways: [&dyn Fn(&Name) -> bool; 4] = [
            &|n| n.exact == exact,
            &|n| n.whole == asked,
            &|n| n.last == asked,
            &|n| open && (n.whole.starts_with(&asked) || n.last.starts_with(&asked)),
        ];
        let found = ways.iter().map(|fits| {
            let those = names.iter().filter(|n| fits(n)).map(|n| n.id);
            those.collect::<Vec<_>>()
        });
        Ok(found
            .into_iter()
            .find(|f| !f.is_empty())
            .unwrap_or_default())
    }

    fn names(&self) -> Res<&[Name]> {
        if let Some(names) = self.names.get() {
            return Ok(names);
        }
        let boxes = self.boxes()?;
        let mut names = Vec::new();
        let mut s = self
            .conn
            .prepare_cached("SELECT id, path FROM mailbox WHERE gone = 0")?;
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            let id = r.get(0)?;
            let here = boxes
                .get(id)
                .filter(|b| self.account.is_none_or(|a| a == b.account));
            if here.is_none() {
                continue;
            }
            let path: Vec<String> =
                serde_json::from_str(r.get_ref(1)?.as_str().unwrap_or_default())?;
            let whole = path.join("/");
            names.push(Name {
                id,
                exact: fold(&whole),
                whole: loose(&whole),
                last: path.last().map_or_else(String::new, |n| loose(n)),
            });
        }
        Ok(self.names.get_or_init(|| names))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Conversations {
    Snoozed,
    Muted,
    InTab(Category),
    InAnyTab,
}

/// A name in which it does not matter whether words are separated by blanks, dashes or slashes. It is
/// without its quotation marks, because a query cannot have them: they would end the name there.
pub(in crate::search) fn loose(name: &str) -> String {
    fold(name)
        .chars()
        .filter(|c| !is_quote(*c))
        .map(|c| {
            if matches!(c, ' ' | '-' | '_' | '/') {
                '-'
            } else {
                c
            }
        })
        .collect()
}
