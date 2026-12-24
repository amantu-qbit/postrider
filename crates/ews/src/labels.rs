//! Categories, which are what Exchange has for labels.
//!
//! A message carries the names of its categories. Outlook's list with their colours is a separate
//! thing: a message can have a category that is not on it. So a label is known by the name alone,
//! `kw:<name>`, and the list only adds the colour. It is kept as a piece of XML in a hidden item of
//! the calendar, the "user configuration" `CategoryList`.

use crate::http::Lane;
use crate::soap::{Call, Soap};
use crate::xml::{Scanner, Token};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use pr_types::{Error, MailboxKind, RemoteMailbox, Result};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub(crate) const PREFIX: &str = "kw:";
/// A name that is not on the list may have been added since, but not every minute.
const RELOAD: Duration = Duration::from_secs(5 * 60);
/// Names that have been introduced. Beyond this they are introduced again, which does no harm.
const MAX_INTRODUCED: usize = 2000;
const MAX_ON_LIST: usize = 5000;
/// Outlook's own limit.
const MAX_NAME: usize = 255;

/// The colours of Outlook in the order of their numbers.
const COLOURS: [&str; 25] = [
    "#e74856", "#ff8c00", "#a0522d", "#fce100", "#16a34a", "#00b7c3", "#7a9a01", "#0078d4",
    "#8764b8", "#c30052", "#6b7f95", "#3b4a5a", "#8a8886", "#5d5a58", "#1f1f1f", "#750b1c",
    "#ca5010", "#6b3f1d", "#c19c00", "#0b6a0b", "#006f78", "#4c5b0c", "#004e8c", "#5c2e91",
    "#6b0f3a",
];

/// What we know about the labels of an account.
#[derive(Debug, Default)]
pub(crate) struct Labels(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// Colours by name.
    list: Arc<HashMap<String, Option<String>>>,
    loaded: Option<Instant>,
    introduced: HashSet<String>,
}

pub(crate) fn remote_id(name: &str) -> String {
    format!("{PREFIX}{name}")
}

/// The category behind the id of a label.
pub(crate) fn name(remote_id: &str) -> Option<&str> {
    remote_id
        .strip_prefix(PREFIX)
        .filter(|name| !name.is_empty())
}

/// A new label. It exists as soon as a message has it, as with keywords on IMAP.
pub(crate) fn create(name: &str) -> Result<RemoteMailbox> {
    let name = name.trim();
    // Outlook separates categories with these when they are typed in.
    let bad = |c: char| c.is_control() || matches!(c, ',' | ';');
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(bad) {
        return Err(Error::invalid("This is not a name for a label"));
    }
    Ok(describe(name, None))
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
        // The name is all there is, and it is written on every message.
        can_rename: false,
        can_delete: true,
        total: None,
        unread: None,
        color: color.map(str::to_owned),
    }
}

impl Labels {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Descriptions of those of these labels that have not been introduced. Colours are a nicety, so
    /// whatever goes wrong with them is no reason to keep messages back.
    pub async fn introduce(
        &self,
        soap: &Soap,
        lane: Lane,
        remote_ids: &[&str],
    ) -> Vec<RemoteMailbox> {
        let mut new: Vec<&str> = {
            let state = self.state();
            let names = remote_ids.iter().filter_map(|id| name(id));
            names
                .filter(|name| !state.introduced.contains(*name))
                .collect()
        };
        if new.is_empty() {
            return Vec::new();
        }
        new.sort_unstable();
        new.dedup();
        let list = self.list(soap, lane, &new).await;
        new.iter()
            .map(|name| describe(name, list.get(*name).and_then(|c| c.as_deref())))
            .collect()
    }

    /// The store no longer has this label. Should a message still bring it up, it is new.
    pub fn forget(&self, name: &str) {
        self.state().introduced.remove(name);
    }

    /// These have reached the store.
    pub fn introduced<'a>(&self, labels: impl Iterator<Item = &'a RemoteMailbox>) {
        let mut state = self.state();
        if state.introduced.len() > MAX_INTRODUCED {
            state.introduced.clear();
        }
        state
            .introduced
            .extend(labels.filter_map(|l| name(&l.remote_id)).map(str::to_owned));
    }

    /// The list, loaded again if it lacks one of these names and is not fresh.
    async fn list(
        &self,
        soap: &Soap,
        lane: Lane,
        names: &[&str],
    ) -> Arc<HashMap<String, Option<String>>> {
        let (list, fresh) = {
            let state = self.state();
            (
                state.list.clone(),
                state.loaded.is_some_and(|at| at.elapsed() < RELOAD),
            )
        };
        if fresh || names.iter().all(|name| list.contains_key(*name)) {
            return list;
        }
        let loaded = load(soap, lane).await;
        let mut state = self.state();
        state.loaded = Some(Instant::now());
        match loaded {
            Ok(list) => state.list = Arc::new(list),
            // Outlook makes the list, so in a new mailbox there is none.
            Err(e) => tracing::debug!(kind = ?e.kind, "no colours for the categories"),
        }
        state.list.clone()
    }
}

async fn load(soap: &Soap, lane: Lane) -> Result<HashMap<String, Option<String>>> {
    let mut answer = soap
        .call(lane, |_| {
            Call::new(
                "GetUserConfiguration",
                "<m:GetUserConfiguration><m:UserConfigurationName Name=\"CategoryList\">\
                 <t:DistinguishedFolderId Id=\"calendar\"/></m:UserConfigurationName>\
                 <m:UserConfigurationProperties>XmlData</m:UserConfigurationProperties>\
                 </m:GetUserConfiguration>",
            )
        })
        .await?;
    let message = answer.only().await?;
    let data = message
        .descendant("XmlData")
        .map(|data| data.text())
        .unwrap_or_default();
    let data: Vec<u8> = data.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let xml = STANDARD
        .decode(data)
        .map_err(|_| Error::protocol("The list of categories is damaged"))?;
    parse(&xml)
}

/// `<categories><category name="Red Category" color="0" …/>…`
fn parse(xml: &[u8]) -> Result<HashMap<String, Option<String>>> {
    let mut list = HashMap::new();
    let mut scanner = Scanner::new();
    scanner.feed(xml);
    while let Some(token) = scanner.next()? {
        let Token::Start(tag) = token else { continue };
        if tag.name() != "category" || list.len() >= MAX_ON_LIST {
            continue;
        }
        if let Some(name) = tag.attribute("name")?.filter(|name| !name.is_empty()) {
            // -1 is "no colour".
            let number = tag
                .attribute("color")?
                .and_then(|c| c.trim().parse::<usize>().ok());
            let colour = number.and_then(|n| COLOURS.get(n)).map(|c| (*c).to_owned());
            list.insert(name, colour);
        }
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list_of_outlook() {
        let list = parse(
            br#"<?xml version="1.0"?>
<categories default="Red Category" lastSavedSession="5" xmlns="CategoryList.xsd">
  <category name="Red Category" color="0" keyboardShortcut="0" guid="{2B7FC69C-7046-44A2-8FF3-007D7467DC82}"/>
  <category name="A &amp; B" color="24"/><category name="Plain" color="-1"/><category name="New" color="99"/>
  <category color="3"/>
</categories>"#,
        )
        .unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list["Red Category"].as_deref(), Some("#e74856"));
        assert_eq!(list["A & B"].as_deref(), Some("#6b0f3a"));
        assert!(list["Plain"].is_none() && list["New"].is_none());
        assert!(parse(b"<!DOCTYPE x><categories/>").is_err());
    }

    #[test]
    fn names_and_ids() {
        assert_eq!(name("kw:Red category"), Some("Red category"));
        assert_eq!(name(&remote_id("kw:")), Some("kw:"));
        assert_eq!((name("kw:"), name("AAMk")), (None, None));
        let label = create(" Two words ").unwrap();
        assert_eq!(
            (label.remote_id.as_str(), label.kind),
            ("kw:Two words", MailboxKind::Label)
        );
        for bad in ["", "  ", "a,b", "a;b", "a\nb", &"x".repeat(256)] {
            assert!(create(bad).is_err(), "{bad}");
        }
    }
}
