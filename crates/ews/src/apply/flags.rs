//! Read, flagged, answered, forwarded.

use super::{Apply, BATCH, Fate, Tally, ids};
use crate::items::{self, tag};
use crate::soap::Call;
use crate::time;
use crate::xml::escape;
use pr_types::{Flags, OpOutcome, RemoteRef, Result};
use std::collections::HashMap;
use std::sync::atomic::Ordering;

/// How often an update is tried again because the item has changed in between.
pub(super) const ROUNDS: usize = 5;

/// What Outlook writes after an answer or a forward, and the icon it shows for it.
const ANSWERED: (u32, u32) = (102, 261);
const FORWARDED: (u32, u32) = (104, 262);

impl Apply<'_> {
    pub(super) async fn set_flags(
        &self,
        refs: &[RemoteRef],
        add: Flags,
        remove: Flags,
    ) -> Result<OpOutcome> {
        let ids = ids(refs)?;
        let updates = updates(add, remove);
        // The rest of the flags means nothing to this server.
        if updates.is_empty() {
            return Ok(OpOutcome::default());
        }
        if add.contains(Flags::SEEN) {
            self.keep_quiet(&ids).await?;
        }
        let fates = match alone(add, remove) {
            Some(verb) => self.forget_verb(&ids, verb, add, remove).await,
            None => self.overwrite(&ids, &updates).await,
        };
        let mut tally = Tally::default();
        for (r, fate) in refs.iter().zip(fates) {
            tally.add(r, fate);
        }
        tally.finish()
    }

    /// Exchange has one place for what was done last with a message. If "answered" is to be removed
    /// and it says "forwarded", then it stays, and the other way round.
    async fn forget_verb(
        &self,
        ids: &[&str],
        verb: Flags,
        add: Flags,
        remove: Flags,
    ) -> Vec<Fate<()>> {
        let shape = items::field(tag::LAST_VERB, "Integer");
        let build = |some: &[&str]| {
            format!(
                "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
                 {shape}</t:AdditionalProperties></m:ItemShape>{}</m:GetItem>",
                items::item_ids(some.iter().copied())
            )
        };
        let read = |message: crate::xml::Element<'_>| {
            let item = message.child("Items").and_then(|all| all.children().next());
            item.and_then(items::last_verb) == Some(verb)
        };
        let found = self.each("GetItem", ids, build, read, true).await;
        let mut fates: Vec<Option<Fate<()>>> = Vec::new();
        let (mut with, mut without) = (Vec::new(), Vec::new());
        for (index, (id, fate)) in ids.iter().zip(found).enumerate() {
            fates.push(match fate {
                Fate::Done(has_it) => {
                    if has_it { &mut with } else { &mut without }.push((index, *id));
                    None
                }
                Fate::Missing => Some(Fate::Missing),
                Fate::Conflict(e) | Fate::Failed(e) => Some(Fate::Failed(e)),
            });
        }
        for (some, remove) in [(with, remove), (without, remove - verb)] {
            let updates = updates(add, remove);
            let ids: Vec<&str> = some.iter().map(|(_, id)| *id).collect();
            let new = match updates.is_empty() {
                true => ids.iter().map(|_| Fate::Done(())).collect(),
                false => self.overwrite(&ids, &updates).await,
            };
            for ((index, _), fate) in some.into_iter().zip(new) {
                if let Some(place) = fates.get_mut(index) {
                    *place = Some(fate);
                }
            }
        }
        fates
            .into_iter()
            .map(|fate| fate.unwrap_or(Fate::Missing))
            .collect()
    }

    /// Makes the same change to every item, whatever others are doing to it.
    async fn overwrite(&self, ids: &[&str], updates: &str) -> Vec<Fate<()>> {
        let mut keys: HashMap<String, String> = HashMap::new();
        let mut fates: Vec<Option<Fate<()>>> = ids.iter().map(|_| None).collect();
        for round in 0..ROUNDS {
            let open: Vec<usize> = fates
                .iter()
                .enumerate()
                .filter(|(_, fate)| matches!(fate, None | Some(Fate::Conflict(_))))
                .map(|(index, _)| index)
                .collect();
            let some: Vec<&str> = open
                .iter()
                .filter_map(|index| ids.get(*index).copied())
                .collect();
            if some.is_empty() {
                break;
            }
            // Most servers take the change without knowing which version we mean. The documentation
            // says that it is needed, though, and one that says so gets it.
            if round > 0 {
                self.needs_keys.store(true, Ordering::Relaxed);
            }
            if self.needs_keys.load(Ordering::Relaxed) {
                match self.change_keys(&some).await {
                    Ok(found) => keys = found,
                    Err(e) => {
                        for index in open {
                            if let Some(fate) = fates.get_mut(index) {
                                *fate = Some(Fate::Failed(e.clone()));
                            }
                        }
                        break;
                    }
                }
            }
            let build = |some: &[&str]| {
                let changes: String = some
                    .iter()
                    .map(|id| change(id, keys.get(*id).map(String::as_str), updates))
                    .collect();
                self.update("AlwaysOverwrite", &changes)
            };
            let new = self.each("UpdateItem", &some, build, |_| (), true).await;
            for (index, fate) in open.into_iter().zip(new) {
                if let Some(old) = fates.get_mut(index) {
                    *old = Some(fate);
                }
            }
        }
        fates
            .into_iter()
            .map(|fate| fate.unwrap_or(Fate::Missing))
            .collect()
    }

    async fn change_keys(&self, ids: &[&str]) -> Result<HashMap<String, String>> {
        let build = |some: &[&str]| {
            format!(
                "<m:GetItem>{}{}</m:GetItem>",
                items::BARE,
                items::item_ids(some.iter().copied())
            )
        };
        let read = |message: crate::xml::Element<'_>| {
            let item = message.descendant("ItemId");
            item.and_then(|id| id.attribute("ChangeKey"))
                .map(str::to_owned)
        };
        let mut keys = HashMap::new();
        for (id, fate) in ids
            .iter()
            .zip(self.each("GetItem", ids, build, read, true).await)
        {
            match fate {
                Fate::Done(Some(key)) => {
                    keys.insert((*id).to_owned(), key);
                }
                Fate::Failed(e) => return Err(e),
                _ => {}
            }
        }
        Ok(keys)
    }

    /// `UpdateItem` with these `ItemChange`s, without telling anybody.
    pub(super) fn update(&self, on_conflict: &str, changes: &str) -> String {
        format!(
            "<m:UpdateItem ConflictResolution=\"{on_conflict}\" MessageDisposition=\"SaveOnly\"{}>\
             <m:ItemChanges>{changes}</m:ItemChanges></m:UpdateItem>",
            self.no_receipts(),
        )
    }

    /// The attribute that keeps the server from sending receipts, if it is known there.
    pub(super) fn no_receipts(&self) -> &'static str {
        if self.soap.has_sp1() {
            " SuppressReadReceipts=\"true\""
        } else {
            ""
        }
    }

    /// Without the service pack, the sender gets the receipt that he has asked for as soon as a
    /// message is marked as read or deleted. There, he is told "no" beforehand.
    pub(super) async fn keep_quiet(&self, ids: &[&str]) -> Result<()> {
        if self.soap.has_sp1() {
            return Ok(());
        }
        const ASKED: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
            <t:FieldURI FieldURI=\"message:IsReadReceiptRequested\"/>\
            </t:AdditionalProperties></m:ItemShape>";
        for some in ids.chunks(BATCH) {
            let body = format!(
                "<m:GetItem>{ASKED}{}</m:GetItem>",
                items::item_ids(some.iter().copied())
            );
            let mut answer = self
                .soap
                .call(Self::LANE, |_| Call::new("GetItem", body.clone()))
                .await?;
            let mut curious = String::new();
            while let Some(reply) = answer.next().await? {
                let Ok(message) = reply.check() else { continue };
                let asks = message
                    .descendant("IsReadReceiptRequested")
                    .map(|a| a.text().trim());
                let id = message.descendant("ItemId");
                if let (Some("true"), Some(id)) = (asks, id) {
                    let key = id.attribute("ChangeKey").unwrap_or_default();
                    curious += &format!(
                        "<t:SuppressReadReceipt><t:ReferenceItemId Id=\"{}\" ChangeKey=\"{}\"/>\
                         </t:SuppressReadReceipt>",
                        escape(id.attribute("Id").unwrap_or_default()),
                        escape(key),
                    );
                }
            }
            drop(answer);
            if curious.is_empty() {
                continue;
            }
            let body = format!(
                "<m:CreateItem MessageDisposition=\"SaveOnly\"><m:Items>{curious}</m:Items></m:CreateItem>"
            );
            let mut answer = self
                .soap
                .call(Self::LANE, |_| Call::new("CreateItem", body.clone()))
                .await?;
            while let Some(reply) = answer.next().await? {
                match reply.check() {
                    Err(refusal) if !refusal.is_missing_item() => return Err(refusal.error()),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// `ItemChange` for one item.
pub(super) fn change(id: &str, key: Option<&str>, updates: &str) -> String {
    let key = key
        .map(|key| format!(" ChangeKey=\"{}\"", escape(key)))
        .unwrap_or_default();
    format!(
        "<t:ItemChange><t:ItemId Id=\"{}\"{key}/><t:Updates>{updates}</t:Updates></t:ItemChange>",
        escape(id)
    )
}

/// The one of "answered" and "forwarded" that is removed, if the other one is not mentioned.
fn alone(add: Flags, remove: Flags) -> Option<Flags> {
    let verbs = Flags::ANSWERED | Flags::FORWARDED;
    let one = remove & verbs;
    (!add.intersects(verbs) && !one.is_empty() && one != verbs).then_some(one)
}

fn updates(add: Flags, remove: Flags) -> String {
    let mut updates = String::new();
    let wanted = |flag: Flags| match () {
        () if add.contains(flag) => Some(true),
        () if remove.contains(flag) => Some(false),
        () => None,
    };
    if let Some(read) = wanted(Flags::SEEN) {
        updates += &format!(
            "<t:SetItemField><t:FieldURI FieldURI=\"message:IsRead\"/>\
             <t:Message><t:IsRead>{read}</t:IsRead></t:Message></t:SetItemField>"
        );
    }
    if let Some(flagged) = wanted(Flags::FLAGGED) {
        let status = if flagged { "Flagged" } else { "NotFlagged" };
        updates += &format!(
            "<t:SetItemField><t:FieldURI FieldURI=\"item:Flag\"/><t:Message>\
             <t:Flag><t:FlagStatus>{status}</t:FlagStatus></t:Flag></t:Message></t:SetItemField>"
        );
    }
    let verb = |(verb, icon): (u32, u32)| {
        [
            property(tag::LAST_VERB, "Integer", &verb.to_string()),
            property(
                tag::LAST_VERB_TIME,
                "SystemTime",
                &time::format(time::now()),
            ),
            property(tag::ICON, "Integer", &icon.to_string()),
        ]
        .concat()
    };
    match (wanted(Flags::ANSWERED), wanted(Flags::FORWARDED)) {
        (Some(true), _) => updates += &verb(ANSWERED),
        (_, Some(true)) => updates += &verb(FORWARDED),
        (Some(false), _) | (_, Some(false)) => {
            for (tag, kind) in [
                (tag::LAST_VERB, "Integer"),
                (tag::LAST_VERB_TIME, "SystemTime"),
                (tag::ICON, "Integer"),
            ] {
                updates += &format!(
                    "<t:DeleteItemField>{}</t:DeleteItemField>",
                    items::field(tag, kind)
                );
            }
        }
        (None, None) => {}
    }
    updates
}

fn property(tag: u16, kind: &str, value: &str) -> String {
    format!(
        "<t:SetItemField>{}<t:Message>{}</t:Message></t:SetItemField>",
        items::field(tag, kind),
        items::property(tag, kind, value)
    )
}
