//! Categories, which are what this service has for labels.
//!
//! A message carries the names of its categories. The list with their colours
//! (`api-reference/v1.0/resources/outlookcategory.md`) is a separate thing: a message can have a
//! category that is not on it. So a label is known by the name alone, `kw:<name>`, and the list only
//! adds the colour.

use crate::api::{Body, Call, Client, Lane, Path, quote};
use crate::model::{Category, Message, Page};
use pr_types::{Error, ErrorKind, MailboxKind, OpOutcome, RemoteMailbox, Result};
use reqwest::Method;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

pub(crate) const PREFIX: &str = "kw:";
const LIMIT: usize = 4 << 20;
/// A name that is not on the list may have been added since, but not every minute.
const RELOAD: Duration = Duration::from_secs(5 * 60);
/// Names that the store has been told of. Beyond this it is told again, which does no harm.
const MAX_ANNOUNCED: usize = 2000;
const MAX_NAME: usize = 255;
const MAX_PAGES: usize = 50;
const LIST: &str = "/me/outlook/masterCategories";

/// `preset0` to `preset24`, in the shades Outlook shows.
const PRESETS: [&str; 25] = [
    "#e74856", "#ff8c00", "#a0522d", "#fce100", "#16a34a", "#00b7c3", "#7a9a01", "#0078d4",
    "#8764b8", "#c30052", "#6b7f95", "#3b4a5a", "#8a8886", "#5d5a58", "#1f1f1f", "#750b1c",
    "#ca5010", "#6b3f1d", "#c19c00", "#0b6a0b", "#006f78", "#4c5b0c", "#004e8c", "#5c2e91",
    "#6b0f3a",
];

#[derive(Debug, Default)]
pub(crate) struct Labels(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// By name.
    list: Arc<HashMap<String, Entry>>,
    loaded: Option<Instant>,
    announced: HashSet<String>,
}

#[derive(Debug, Clone)]
struct Entry {
    id: String,
    color: Option<String>,
}

pub(crate) fn remote_id(name: &str) -> String {
    format!("{PREFIX}{name}")
}

/// The category behind the id of a label.
pub(crate) fn name(remote_id: &str) -> Option<&str> {
    remote_id.strip_prefix(PREFIX).filter(|n| !n.is_empty())
}

fn describe(name: &str, color: Option<&str>) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: remote_id(name),
        path: vec![name.to_owned()],
        parent: None,
        stable_id: None,
        role: None,
        kind: MailboxKind::Label,
        selectable: true,
        subscribed: true,
        // `outlookcategory-update.md`: only the colour can be changed.
        can_rename: false,
        can_delete: true,
        total: None,
        unread: None,
        color: color.map(str::to_owned),
    }
}

impl Labels {
    fn state<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Descriptions of those labels of these messages that the store has not been told of, as far as
    /// [`told`](Self::told) knows. Colours are a nicety, so whatever goes wrong with them is no reason
    /// to keep the messages back.
    pub async fn unknown(
        &self,
        api: &Client,
        lane: Lane,
        messages: &[Message],
    ) -> Vec<RemoteMailbox> {
        let names: HashSet<&str> = messages
            .iter()
            .flat_map(|m| m.categories.iter().flatten())
            .map(String::as_str)
            .collect();
        let mut new: Vec<&str> = self.state(|s| {
            names
                .into_iter()
                .filter(|n| !n.is_empty() && !s.announced.contains(*n))
                .collect()
        });
        if new.is_empty() {
            return Vec::new();
        }
        new.sort_unstable();
        let list = self.list(api, lane, &new).await;
        new.iter()
            .map(|n| describe(n, list.get(*n).and_then(|e| e.color.as_deref())))
            .collect()
    }

    /// The store has these labels now, by their `remote_id`.
    pub fn told(&self, labels: Vec<String>) {
        self.state(|s| {
            if s.announced.len() > MAX_ANNOUNCED {
                s.announced.clear();
            }
            s.announced
                .extend(labels.iter().filter_map(|id| name(id)).map(str::to_owned));
        });
    }

    /// The store may not have any of them any more.
    pub fn forget_told(&self) {
        self.state(|s| s.announced.clear());
    }

    /// The list, reloaded if it lacks one of these names and is not fresh.
    async fn list(&self, api: &Client, lane: Lane, names: &[&str]) -> Arc<HashMap<String, Entry>> {
        let (list, fresh) = self.state(|s| {
            (
                s.list.clone(),
                s.loaded.is_some_and(|at| at.elapsed() < RELOAD),
            )
        });
        if fresh || names.iter().all(|n| list.contains_key(*n)) {
            return list;
        }
        // Without permission for the settings of the mailbox there are no colours, and asking again
        // does not change that.
        match load(api, lane).await {
            Ok(list) => self.state(|s| {
                s.list = Arc::new(list);
                s.loaded = Some(Instant::now());
                s.list.clone()
            }),
            Err(error) => {
                tracing::debug!(kind = ?error.kind, "the colours of the categories are not available");
                self.state(|s| s.loaded = Some(Instant::now()));
                list
            }
        }
    }

    /// Put a category on the list. One that is there already is what was wanted.
    pub async fn create(&self, api: &Client, name: &str) -> Result<OpOutcome> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
        {
            return Err(Error::invalid("This is not a name for a label"));
        }
        let mut list = load(api, Lane::Background).await?;
        // Names on the list differ in more than case.
        let there = list
            .iter()
            .find(|(n, _)| n.to_lowercase() == name.to_lowercase());
        let (name, color) = match there {
            Some((n, e)) => (n.clone(), e.color.clone()),
            None => {
                let preset = unused(&list);
                let color = format!("preset{preset}");
                let body = Body::json(&json!({ "displayName": name, "color": color }))?;
                let made: Category = match api
                    .json(&Call::post(Path::new(LIST), body, Lane::Background), LIMIT)
                    .await
                {
                    Ok(made) => made,
                    Err(failure) => {
                        let e = failure.error();
                        if e.kind != ErrorKind::Conflict {
                            return Err(e);
                        }
                        Category::default()
                    }
                };
                let color = hex(&color);
                list.insert(
                    name.to_owned(),
                    Entry {
                        id: made.id,
                        color: color.clone(),
                    },
                );
                (name.to_owned(), color)
            }
        };
        let mailbox = describe(&name, color.as_deref());
        self.state(|s| {
            s.list = Arc::new(list);
            s.loaded = Some(Instant::now());
        });
        Ok(OpOutcome {
            mailbox: Some(mailbox),
            ..OpOutcome::default()
        })
    }

    /// Take a category off the list, if no message has it any more.
    pub async fn delete(&self, api: &Client, name: &str) -> Result<OpOutcome> {
        let filter = format!("categories/any(c:c eq {})", quote(name));
        let path = Path::new("/me/messages")
            .query("$filter", &filter)
            .query("$select", "id")
            .query("$top", "1");
        let used: Page<Message> = api.json(&Call::get(path, Lane::Background), LIMIT).await?;
        if !used.value.items.is_empty() {
            return Err(Error::invalid("There are still messages with this label"));
        }
        let mut list = load(api, Lane::Background).await?;
        if let Some(entry) = list.remove(name) {
            let call = Call::new(
                Method::DELETE,
                Path::new(LIST).id(&entry.id),
                Lane::Background,
            );
            match api.call(&call.repeatable()).await {
                Err(e) if !e.problem().is_some_and(|p| p.is_gone()) => return Err(e.into()),
                _ => {}
            }
        }
        self.state(|s| {
            s.announced.remove(name);
            s.list = Arc::new(list);
        });
        Ok(OpOutcome::default())
    }
}

async fn load(api: &Client, lane: Lane) -> Result<HashMap<String, Entry>> {
    let mut list = HashMap::new();
    let mut path = Path::new(LIST);
    for _ in 0..MAX_PAGES {
        let page: Page<Category> = api.json(&Call::get(path, lane), LIMIT).await?;
        list.extend(page.value.items.into_iter().map(|c| {
            let color = c.color.as_deref().and_then(hex);
            (c.display_name, Entry { id: c.id, color })
        }));
        match page.next {
            Some(link) => path = Path::link(&api.base.own(&link)?),
            None => break,
        }
    }
    Ok(list)
}

fn hex(color: &str) -> Option<String> {
    let n: usize = color
        .to_ascii_lowercase()
        .strip_prefix("preset")?
        .parse()
        .ok()?;
    PRESETS.get(n).map(|c| (*c).to_owned())
}

/// The colour that the fewest categories have.
fn unused(list: &HashMap<String, Entry>) -> usize {
    let used = |hex: &str| {
        list.values()
            .filter(|e| e.color.as_deref() == Some(hex))
            .count()
    };
    (0..PRESETS.len())
        .min_by_key(|n| (PRESETS.get(*n).map_or(0, |hex| used(hex)), *n))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(hex("preset0").as_deref(), Some("#e74856"));
        assert_eq!(hex("Preset24").as_deref(), Some("#6b0f3a"));
        for bad in ["none", "preset25", "preset", "preset-1", ""] {
            assert_eq!(hex(bad), None, "{bad}");
        }
        let entry = |c: &str| Entry {
            id: String::new(),
            color: hex(c),
        };
        let mut list = HashMap::from([
            ("a".to_owned(), entry("preset0")),
            ("b".to_owned(), entry("preset1")),
        ]);
        assert_eq!(unused(&list), 2);
        for n in 0..25 {
            list.insert(format!("x{n}"), entry(&format!("preset{n}")));
        }
        assert_eq!(unused(&list), 2);
    }

    #[test]
    fn names() {
        assert_eq!(name("kw:Red category"), Some("Red category"));
        assert_eq!(name(&remote_id("kw:")), Some("kw:"));
        assert_eq!(name("kw:"), None);
        assert_eq!(name("AAMk"), None);
    }
}
