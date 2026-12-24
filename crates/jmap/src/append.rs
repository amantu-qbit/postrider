//! Storing a message in a mailbox: a draft, or a copy of what was sent through another server.

use crate::client::Repeat;
use crate::errors::SetError;
use crate::fetch::{Detail, ids_of};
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
/// How often the older version is looked at before it is deleted, if other things change meanwhile.
const LOOKS: usize = 4;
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

    /// Deletes the version whose place the new one has taken. A message cannot change under its id, but somebody can have
    /// sent the draft in the meantime, or filed it: then it is not in this mailbox any more, or no draft, and both stay.
    ///
    /// Whether that is so is known only for a moment. So the server is told to do nothing if anything has changed since
    /// we looked, and then we look again.
    async fn retire(&self, old: &RemoteRef, append: &Append<'_>) -> Result<()> {
        let ids = ids_of(std::slice::from_ref(old));
        for _ in 0..LOOKS {
            let now = self
                .fetch_emails(&ids, Detail::Mutable, Priority::Interactive)
                .await?;
            let Some(email) = now.found.first() else {
                // Somebody else has deleted it.
                return Ok(());
            };
            let is_draft = email.keywords.flags.contains(Flags::DRAFT);
            let is_here = email.mailboxes.iter().any(|m| m == append.mailbox);
            if !is_here || append.flags.contains(Flags::DRAFT) && !is_draft {
                return Err(Error::conflict("The draft was changed at the same time"));
            }
            let mut deletion = json!({ "destroy": ids });
            if let (Some(state), Value::Object(members)) =
                (now.states.into_iter().next(), &mut deletion)
            {
                members.insert("ifInState".into(), state.into());
            }
            let session = self.client.session().await?;
            match self
                .ask::<SetResult>(&session, "Email/set", deletion)
                .await?
            {
                Err(e) if e.is("stateMismatch") => {}
                Err(e) => return Err(e.into()),
                Ok(mut result) => match result.not_destroyed.remove(&email.id) {
                    Some(e) if e.may_pass() => {}
                    Some(e) if !e.is("notFound") => return Err(e.into()),
                    _ => return Ok(()),
                },
            }
        }
        // It is still the version that was meant, only something else happens all the time. The store asks again.
        Err(Error::network(
            "Too much is happening in the mailbox to replace the draft now",
        ))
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
