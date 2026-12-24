//! Changes on their way to the store.

use crate::{
    facts::Facts,
    google::{self, LABEL},
    keywords::{self, KEYWORD},
    message::Folder,
    wire::fetch::Fetch,
};
use pr_types::{RemoteChange, RemoteMessage, Result, SyncBatch, SyncContext, UidRange, UidSet};

use super::state::State;

/// More changes than this are not kept back.
pub(crate) const LARGEST: usize = 400;

/// Collects changes in the order the store wants them: removals first, and labels before they are
/// used.
#[derive(Debug, Default)]
pub(crate) struct Batch {
    removals: Vec<RemoteChange>,
    changes: Vec<RemoteChange>,
    /// Labels that this batch announces.
    announced: Vec<String>,
    /// Labels that have to be looked up before the store hears of them.
    pub unknown: Vec<String>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.removals.is_empty() && self.changes.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.removals.len().saturating_add(self.changes.len()) >= LARGEST
    }

    pub fn reset(&mut self, folder: &Folder) {
        self.removals.push(RemoteChange::ResetMailbox {
            mailbox: folder.id.clone(),
            uidvalidity: folder.uidvalidity,
        });
    }

    /// Of the messages in `range`, only these exist.
    pub fn retain(&mut self, folder: &Folder, range: UidRange, present: UidSet) {
        self.removals
            .push(if range.first == range.last && present.is_empty() {
                RemoteChange::Remove(folder.reference(range.first))
            } else {
                RemoteChange::RetainUids {
                    mailbox: folder.id.clone(),
                    uidvalidity: folder.uidvalidity,
                    range,
                    present,
                }
            });
    }

    pub fn remove(&mut self, folder: &Folder, uid: u32) {
        self.removals
            .push(RemoteChange::Remove(folder.reference(uid)));
    }

    pub fn update(&mut self, folder: &Folder, facts: &Facts, uid: u32, fetch: &Fetch) {
        let change = folder.update(uid, fetch);
        if let RemoteChange::Update {
            mailboxes: Some(ids),
            ..
        } = &change
        {
            self.announce(
                folder,
                facts,
                ids,
                fetch.flags.as_ref().map_or(&[], |f| &f.keywords),
            );
        }
        self.changes.push(change);
    }

    /// `words` are the keywords of the message.
    pub fn upsert(
        &mut self,
        folder: &Folder,
        facts: &Facts,
        message: RemoteMessage,
        words: &[String],
    ) {
        self.announce(folder, facts, &message.mailboxes, words);
        self.changes.push(RemoteChange::Upsert(Box::new(message)));
    }

    /// Whatever is decided because of these labels only counts if they are known.
    pub fn ask_about(&mut self, folder: &Folder, ids: &[String]) {
        for id in ids.iter().filter(|id| folder.names.is_unknown(id)) {
            if !self.unknown.contains(id) {
                self.unknown.push(id.clone());
            }
        }
    }

    /// The store has to hear of a label before a message has it, and from every scope that uses it.
    fn announce(&mut self, folder: &Folder, facts: &Facts, ids: &[String], words: &[String]) {
        for id in ids {
            let is_label = id.starts_with(KEYWORD) || id.starts_with(LABEL);
            if !is_label || self.announced.contains(id) || facts.is_announced(&folder.id, id) {
                continue;
            }
            if folder.names.is_unknown(id) {
                self.ask_about(folder, std::slice::from_ref(id));
                continue;
            }
            // As the user has written it, even if the server has changed that.
            let written = facts.spelling(id);
            let word = written.as_ref().or_else(|| {
                words
                    .iter()
                    .find(|w| keywords::id_of(w).as_ref() == Some(id))
            });
            let label = word
                .and_then(|w| keywords::describe(w))
                .or_else(|| google::unlisted(id, facts));
            if let Some(label) = label {
                self.announced.push(id.clone());
                self.changes.push(RemoteChange::Mailbox(Box::new(label)));
            }
        }
    }

    /// Hands everything over, together with the state it leads to.
    pub async fn commit(
        self,
        folder: &Folder,
        ctx: &dyn SyncContext,
        facts: &Facts,
        state: Option<&State>,
    ) -> Result<()> {
        let mut changes = self.removals;
        changes.extend(self.changes);
        if changes.is_empty() && state.is_none() {
            return Ok(());
        }
        ctx.commit(SyncBatch {
            changes,
            state: state.map(State::encode).transpose()?,
        })
        .await?;
        if !self.announced.is_empty() {
            facts.set_announced(&folder.id, self.announced);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announced(facts: &Facts, mailbox: &str, word: &str) -> Vec<String> {
        let folder = Folder {
            id: mailbox.to_owned(),
            ..Folder::default()
        };
        let mut batch = Batch::default();
        let ids: Vec<String> = keywords::id_of(word).into_iter().collect();
        batch.announce(&folder, facts, &ids, &[word.to_owned()]);
        facts.set_announced(mailbox, batch.announced);
        let name = |c: RemoteChange| match c {
            RemoteChange::Mailbox(m) => m.path.concat(),
            other => panic!("{other:?}"),
        };
        batch.changes.into_iter().map(name).collect()
    }

    #[test]
    fn a_label_is_announced_by_each_mailbox_that_uses_it() {
        let facts = Facts::default();
        assert_eq!(announced(&facts, "INBOX", "Follow_up"), ["Follow up"]);
        assert_eq!(announced(&facts, "INBOX", "FOLLOW_UP"), [""; 0]);
        assert_eq!(announced(&facts, "Work", "Follow_up"), ["Follow up"]);
        facts.unannounce("kw:follow_up");
        assert_eq!(announced(&facts, "Work", "follow_up"), ["follow up"]);
    }

    #[test]
    fn a_server_that_changes_the_case_does_not_rename_labels() {
        let facts = Facts::default();
        let label = |keyword: &str| keywords::describe(keyword).unwrap();
        // One of Thunderbird's has a name that has nothing to do with the keyword.
        keywords::remember(&[label("Follow_Up"), label("$label1")], &facts);
        assert_eq!(announced(&facts, "INBOX", "follow_up"), ["Follow Up"]);
        assert_eq!(announced(&facts, "INBOX", "$label1"), ["Important"]);
        assert_eq!(announced(&facts, "INBOX", "important"), ["important"]);
    }
}
