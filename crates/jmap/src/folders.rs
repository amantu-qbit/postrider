//! Creating, renaming, moving and deleting mailboxes.

use crate::client::Repeat;
use crate::errors::SetError;
use crate::keywords;
use crate::mailboxes::{Mailboxes, ask_for_all};
use crate::provider::JmapProvider;
use crate::set::{Created, PAUSES, SetResult};
use crate::wire::{Request, object};
use pr_types::{Error, OpOutcome, Priority, RemoteMailbox, Result};
use serde_json::{Value, json};
use std::sync::Arc;

const NEW: &str = "new";

impl JmapProvider {
    /// Creates a mailbox, or finds the one that has this name already: after an answer that was
    /// lost there is no telling who made it.
    pub(crate) async fn create_mailbox(
        &self,
        name: &str,
        parent: Option<&str>,
    ) -> Result<OpOutcome> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::invalid("A folder needs a name"));
        }
        let new = json!({ "name": name, "parentId": parent, "isSubscribed": true });
        let (result, mailboxes) = self
            .set_mailboxes(json!({ "create": { NEW: new } }))
            .await?;
        let error = match result.the_created(NEW) {
            Ok(created) => return self.outcome(&mailboxes, &created.id).await,
            Err(e) => e,
        };
        let same = error
            .existing_id
            .clone()
            .or_else(|| sibling(&mailboxes, name, parent, None));
        if let Some(id) =
            same.filter(|_| error.is("alreadyExists") || error.is("invalidProperties"))
        {
            return self.outcome(&mailboxes, &id).await;
        }
        Err(explain(error, &mailboxes, parent))
    }

    pub(crate) async fn rename_mailbox(
        &self,
        mailbox: &str,
        name: &str,
        parent: Option<Option<&str>>,
    ) -> Result<OpOutcome> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::invalid("A folder needs a name"));
        }
        refuse_keyword(mailbox)?;
        let mut change = vec![("name", Value::from(name))];
        change.extend(parent.map(|p| ("parentId", p.map_or(Value::Null, Value::from))));
        let (mut result, mailboxes) = self
            .set_mailboxes(json!({ "update": object([(mailbox, object(change))]) }))
            .await?;
        if result.updated.contains_key(mailbox) {
            return self.outcome(&mailboxes, mailbox).await;
        }
        let error = result.not_updated.remove(mailbox).unwrap_or_default();
        let parent = parent.unwrap_or_else(|| mailboxes.get(mailbox)?.parent_id.as_deref());
        if sibling(&mailboxes, name, parent, Some(mailbox)).is_some() {
            return Err(Error::conflict("There is another folder with this name"));
        }
        Err(explain(error, &mailboxes, parent))
    }

    pub(crate) async fn delete_mailbox(&self, mailbox: &str) -> Result<OpOutcome> {
        refuse_keyword(mailbox)?;
        // Mail in it must not disappear with it.
        let arguments = json!({ "destroy": [mailbox], "onDestroyRemoveEmails": false });
        let (mut result, _) = self.set_mailboxes(arguments).await?;
        match result.not_destroyed.remove(mailbox) {
            Some(e) if !e.is("notFound") => Err(e.into()),
            None if !result.destroyed.iter().any(|id| id == mailbox) => Err(Error::protocol(
                "The mail server did not say what became of the folder",
            )),
            _ => Ok(OpOutcome::default()),
        }
    }

    /// Makes a change, and reads the list after it.
    async fn set_mailboxes(
        &self,
        arguments: Value,
    ) -> Result<(SetResult<Created>, Arc<Mailboxes>)> {
        for pause in PAUSES {
            let (result, mailboxes) = self.try_to_set(arguments.clone()).await?;
            if !result.may_pass() {
                return Ok((result, mailboxes));
            }
            tokio::time::sleep(pause).await;
        }
        self.try_to_set(arguments).await
    }

    async fn try_to_set(&self, arguments: Value) -> Result<(SetResult<Created>, Arc<Mailboxes>)> {
        let session = self.client.session().await?;
        let mut request = Request::new(session.clone());
        let set = request.call("Mailbox/set", arguments);
        let list = request.has_room().then(|| ask_for_all(&mut request));
        // Not because repeating it would do harm: the second answer could be that it exists, or
        // that it does not, and neither would be the truth about the first attempt.
        let reply = self
            .client
            .request(&request, Priority::Interactive, Repeat::Never)
            .await?;
        let result = reply.get(set, "Mailbox/set").map_err(Error::from)?;
        let mailboxes = match list {
            Some(call) => self.mailboxes_in(&reply, call, &session).await?,
            None => self.fetch_mailboxes().await?,
        };
        Ok((result, mailboxes))
    }

    async fn outcome(&self, mailboxes: &Mailboxes, id: &str) -> Result<OpOutcome> {
        let read_only = self.client.session().await?.read_only;
        let mailbox: Option<RemoteMailbox> = mailboxes.describe(mailboxes.get(id), read_only).pop();
        if mailbox.is_none() {
            return Err(Error::network("The folder was changed at the same time"));
        }
        Ok(OpOutcome {
            mailbox,
            ..OpOutcome::default()
        })
    }
}

/// Another mailbox with this name in the same place. Some servers do not tell `a` from `A`.
fn sibling(
    mailboxes: &Mailboxes,
    name: &str,
    parent: Option<&str>,
    except: Option<&str>,
) -> Option<String> {
    let siblings = || {
        mailboxes
            .all
            .iter()
            .filter(|m| m.parent_id.as_deref() == parent && Some(m.id.as_str()) != except)
    };
    let same = siblings().find(|m| m.name == name);
    same.or_else(|| siblings().find(|m| m.name.to_lowercase() == name.to_lowercase()))
        .map(|m| m.id.clone())
}

fn explain(e: SetError, mailboxes: &Mailboxes, parent: Option<&str>) -> Error {
    if e.is("invalidProperties") {
        if parent.is_some_and(|p| mailboxes.get(p).is_none()) {
            return Error::not_found("The folder it is to be put into does not exist any more");
        }
        if e.concerns("name") {
            return Error::invalid("The mail server does not accept this name for a folder");
        }
    }
    e.into()
}

/// Keyword labels exist only on messages. There is nothing to rename or delete.
fn refuse_keyword(mailbox: &str) -> Result<()> {
    match keywords::of_label(mailbox) {
        Some(_) => Err(Error::unsupported(
            "This label is a keyword, which the mail server cannot rename or delete",
        )),
        None => Ok(()),
    }
}
