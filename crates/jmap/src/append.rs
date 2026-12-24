//! Storing a message in a mailbox: a draft, or a copy of what was sent through another server.

use crate::client::Repeat;
use crate::errors::SetError;
use crate::fetch::ids_of;
use crate::ops::Patch;
use crate::provider::JmapProvider;
use crate::set::{Created, SetResult};
use crate::sync::{COMBINE, QueryResult, newest_first};
use crate::wire::{Few, Request, object, result};
use crate::{dates, keywords};
use pr_types::{Error, Flags, MessageSource, OpOutcome, Priority, RemoteRef, Result, Timestamp};
use serde::Deserialize;
use serde_json::{Value, json};

const NEW: &str = "new";
/// Where a message that was stored a moment ago is looked for.
const RECENT: usize = 200;

/// What [`pr_types::RemoteOp::Append`] says.
pub(crate) struct Append<'a> {
    pub mailbox: &'a str,
    pub message: &'a dyn MessageSource,
    pub flags: Flags,
    pub received_at: Option<Timestamp>,
    pub message_id: &'a str,
    pub replace: Option<&'a RemoteRef>,
}

impl JmapProvider {
    pub(crate) async fn append(&self, append: Append<'_>, retry: bool) -> Result<OpOutcome> {
        let earlier = if retry {
            self.find_appended(&append).await?
        } else {
            None
        };
        let id = match earlier {
            Some(id) => id,
            None => self.import(&append).await?,
        };
        self.fleeting.remember([id.clone()]);
        let mut outcome = OpOutcome {
            created: Some(RemoteRef::Id(id.clone())),
            ..OpOutcome::default()
        };
        // Only now that the new one is known to exist.
        let old = append
            .replace
            .filter(|old| ids_of(std::slice::from_ref(old)) != [id]);
        if let Some(old) = old
            && let Err(e) = self.retire(old, &append).await
        {
            outcome.failed.push((old.clone(), e));
        }
        Ok(outcome)
    }

    /// Deletes the version whose place the new one has taken, unless somebody has sent or filed it since: then both stay.
    async fn retire(&self, old: &RemoteRef, append: &Append<'_>) -> Result<()> {
        let is_draft = append.flags.contains(Flags::DRAFT);
        let outcome = self
            .delete_unchanged(std::slice::from_ref(old), append.mailbox, is_draft)
            .await?;
        // It does not matter if somebody else has deleted it.
        let failed = outcome.failed.into_iter().next();
        failed.map_or(Ok(()), |(_, e)| Err(e))
    }

    async fn import(&self, append: &Append<'_>) -> Result<String> {
        let blob = self.upload(append.message).await?;
        let mut email = json!({
            "blobId": blob,
            "mailboxIds": { append.mailbox: true },
            "keywords": object(keywords::to_set(append.flags).map(|k| (k, true))),
        });
        if let (Some(t), Value::Object(members)) = (append.received_at, &mut email) {
            members.insert("receivedAt".into(), dates::format(t).into());
        }
        let mut request = Request::new(self.client.session().await?);
        let call = request.call("Email/import", json!({ "emails": { NEW: email } }));
        let reply = self
            .client
            .request(&request, Priority::Interactive, Repeat::Never)
            .await?;
        let imported: SetResult<Created> = reply.get(call, "Email/import").map_err(Error::from)?;
        match imported.the_created(NEW) {
            Ok(created) => Ok(created.id),
            // The same bytes are in the account already. That one will do, once it is in the right
            // place.
            Err(SetError {
                existing_id: Some(id),
                kind,
                ..
            }) if kind == "alreadyExists" => {
                let existing = [RemoteRef::Id(id.clone())];
                self.update_messages(&existing, Patch::places(&[append.mailbox.to_owned()], &[]))
                    .await?;
                self.update_messages(&existing, Patch::flags(append.flags, Flags::empty()))
                    .await?;
                Ok(id)
            }
            Err(e) if e.concerns("mailboxIds") => Err(Error::not_found(
                "The folder does not exist on the mail server any more",
            )),
            Err(e) => Err(e.into()),
        }
    }

    /// The message, if an earlier attempt has stored it. Its Message-ID tells, unless it is the one
    /// to be replaced: that has the same if the server has filed what was sent, and now the version
    /// is to take its place that names the hidden recipients.
    async fn find_appended(&self, append: &Append<'_>) -> Result<Option<String>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Named {
            id: String,
            #[serde(default, deserialize_with = "crate::wire::lenient")]
            message_id: Option<Vec<String>>,
        }
        #[derive(Deserialize)]
        struct Got {
            list: Few<Named, 10_000>,
        }
        let session = self.client.session().await?;
        let mut filter = json!({ "inMailbox": append.mailbox });
        if let (Some(t), Value::Object(members)) = (append.received_at, &mut filter) {
            // It has the time it was given, so it is not among the newest.
            members.insert("after".into(), dates::format(t.saturating_sub(1)).into());
            members.insert("before".into(), dates::format(t.saturating_add(2)).into());
        }
        let limit = RECENT.min(session.limits.objects_in_get);
        let query = json!({ "filter": filter, "sort": newest_first(), "limit": limit });
        let names = ["id", "messageId"];
        let got: Got = if session.limits.calls >= COMBINE {
            let mut request = Request::new(session);
            let found = request.call("Email/query", query);
            let ids = result(found, "Email/query", "/ids");
            let named = request.call("Email/get", json!({ "#ids": ids, "properties": names }));
            let reply = self.client.send(&request, Priority::Interactive).await?;
            reply.get(named, "Email/get").map_err(Error::from)?
        } else {
            let found: QueryResult = self
                .ask(&session, "Email/query", query)
                .await?
                .map_err(Error::from)?;
            let arguments = json!({ "ids": found.ids.0, "properties": names });
            self.ask(&session, "Email/get", arguments)
                .await?
                .map_err(Error::from)?
        };
        let bare = |id: &str| {
            id.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_owned()
        };
        let wanted = bare(append.message_id);
        let is_old = |m: &Named| matches!(append.replace, Some(RemoteRef::Id(old)) if *old == m.id);
        let is_it =
            |m: &Named| !is_old(m) && m.message_id.iter().flatten().any(|id| bare(id) == wanted);
        Ok(got.list.0.into_iter().find(is_it).map(|m| m.id))
    }
}
