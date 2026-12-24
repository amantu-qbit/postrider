//! What has become of messages that the feed has named.
//!
//! Asking for each of them makes the feed's order, repetitions and omissions irrelevant. It also
//! covers what `concepts/outlook-immutable-id.md` warns of: with immutable ids, a message that leaves
//! a folder and comes back may be reported as gone and never as back. So those that are said to be
//! gone are looked up as well.

use super::feed::News;
use super::state::Cursor;
use crate::GraphProvider;
use crate::api::{Call, Failure, Item, Lane, Path, Refusal};
use crate::model::Message;
use pr_types::{ErrorKind, Result};
use std::collections::{HashMap, HashSet};

const LIMIT: usize = 48 << 20;
/// So many messages in a batch, because each brings all of its headers.
const BATCH: usize = 20;
/// With so many changes it can be better to read a piece of the folder than one after the other.
const MANY: usize = 40;
const PIECE: usize = 200;
/// If so many in a row are gone for good, somebody has emptied something, and the rest is believed.
const BELIEVED: usize = 38;

/// What there is to see of a message that the service cannot read as a whole.
const BASICS: &str = "id,changeKey,conversationId,parentFolderId,receivedDateTime,sentDateTime,subject,from,sender,\
    toRecipients,ccRecipients,replyTo,isRead,isDraft,flag,categories,hasAttachments,importance,internetMessageId,bodyPreview";

/// How things are.
#[derive(Debug, Default)]
pub(super) struct Truth {
    /// In the folder.
    pub present: Vec<Message>,
    /// In another folder by now.
    pub elsewhere: Vec<Message>,
    pub gone: Vec<String>,
}

impl GraphProvider {
    /// `skip` leaves out what looks the same as when it was read last.
    pub(super) async fn resolve(
        &self,
        lane: Lane,
        folder: &str,
        news: &News,
        skip: bool,
    ) -> Result<Truth> {
        let mut truth = Truth::default();
        // A message can be named several times. If one of the times is news, it is read.
        let mut open: HashMap<&str, Option<i64>> = HashMap::new();
        self.with_seen(|seen| {
            for m in news
                .named
                .iter()
                .filter(|m| !skip || !seen.is_current(m, folder))
            {
                open.insert(&m.id, m.received());
            }
        });
        let mut rest = Vec::new();
        if open.len() >= MANY {
            self.pieces(lane, folder, &mut open, &mut rest, &mut truth)
                .await?;
        }
        rest.extend(open.into_keys());
        for m in self.look_up(lane, folder, &rest).await? {
            match m {
                Found::Here(m) => truth.sort(*m, folder, true),
                Found::Gone(id) => truth.gone.push(id),
                Found::Unknown(_) => {}
            }
        }
        for some in news.removed.chunks(BELIEVED) {
            let begun = truth.gone.len();
            for m in self
                .look_up(
                    lane,
                    folder,
                    &some.iter().map(String::as_str).collect::<Vec<_>>(),
                )
                .await?
            {
                match m {
                    Found::Here(m) => truth.sort(*m, folder, false),
                    Found::Gone(id) => truth.gone.push(id),
                    Found::Unknown(_) => {}
                }
            }
            if truth.gone.len() - begun == BELIEVED {
                let known: HashSet<String> = truth.gone.iter().cloned().collect();
                let looked_up = |id: &&String| {
                    truth
                        .present
                        .iter()
                        .chain(&truth.elsewhere)
                        .any(|m| m.id == **id)
                };
                let believed: Vec<String> = news
                    .removed
                    .iter()
                    .filter(|id| !known.contains(*id) && !looked_up(id))
                    .cloned()
                    .collect();
                truth.gone.extend(believed);
                break;
            }
        }
        Ok(truth)
    }

    /// Reads pieces of the folder as long as many of the wanted messages are in them. Those that
    /// should have been in one and were not go to `missing`.
    async fn pieces<'a>(
        &self,
        lane: Lane,
        folder: &str,
        open: &mut HashMap<&'a str, Option<i64>>,
        missing: &mut Vec<&'a str>,
        truth: &mut Truth,
    ) -> Result<()> {
        while let Some(newest) = open
            .values()
            .flatten()
            .max()
            .copied()
            .filter(|_| open.len() >= MANY)
        {
            let size = open.len().saturating_mul(2).min(PIECE);
            let window = self
                .window(
                    lane,
                    folder,
                    &Cursor::before(newest.saturating_add(1)),
                    Some(size),
                )
                .await?;
            let read = window.messages.len();
            let wanted = window
                .messages
                .iter()
                .filter(|m| open.remove(m.id.as_str()).is_some())
                .count();
            for m in window.messages {
                truth.sort(m, folder, true);
            }
            let Some((from, _)) = window.covers else {
                break;
            };
            open.retain(|id, received| {
                let covered = received.is_some_and(|t| t >= from);
                if covered {
                    missing.push(id);
                }
                !covered
            });
            if wanted * 3 < read {
                break;
            }
        }
        Ok(())
    }

    /// What has become of each of these messages.
    pub(super) async fn look_up(
        &self,
        lane: Lane,
        folder: &str,
        ids: &[&str],
    ) -> Result<Vec<Found>> {
        let mut out = Vec::with_capacity(ids.len());
        for some in ids.chunks(2 * BATCH) {
            let (mut messages, mut positions) = (Vec::new(), Vec::new());
            let (mut hopeless, mut failure) = (Vec::new(), None);
            for (id, answer) in some.iter().zip(self.read(lane, some).await) {
                match answer {
                    Ok(m) => {
                        self.trouble().worked(id);
                        positions.push(out.len());
                        out.push(Found::Unknown((*id).to_owned()));
                        messages.push(m);
                    }
                    Err(Refusal::Problem(p)) if p.is_gone() => {
                        out.push(Found::Gone((*id).to_owned()))
                    }
                    // Not there in another way than we know. It may still be there tomorrow, so it
                    // is neither removed, nor does it keep everything else from going on.
                    Err(Refusal::Problem(p)) if p.status == 404 || p.is_not_understood() => {
                        tracing::warn!(
                            status = p.status.as_u16(),
                            "a changed message cannot be read"
                        );
                        out.push(Found::Unknown((*id).to_owned()));
                    }
                    Err(Refusal::Problem(p)) if p.is_failure() => {
                        if self.trouble().failed(id) {
                            hopeless.push((out.len(), *id));
                        } else {
                            failure = Some(p);
                        }
                        out.push(Found::Unknown((*id).to_owned()));
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            if let Some(p) = failure {
                return Err(p.into());
            }
            if !hopeless.is_empty() && messages.is_empty() {
                self.check_others(lane, folder, &hopeless).await?;
            }
            self.complete(lane, &mut messages).await?;
            for (at, id) in hopeless {
                if let (Some(found), Some(slot)) = (self.basics(lane, id).await?, out.get_mut(at)) {
                    *slot = found;
                }
            }
            for (at, m) in positions.into_iter().zip(messages) {
                if let Some(slot) = out.get_mut(at) {
                    *slot = Found::Here(Box::new(m));
                }
            }
        }
        Ok(out)
    }

    /// Fails if the service cannot read other messages in the folder either. Then the trouble is not
    /// about single ones, and none of them may be skipped.
    async fn check_others(
        &self,
        lane: Lane,
        folder: &str,
        failing: &[(usize, &str)],
    ) -> Result<()> {
        let newest = self
            .glance(lane, folder, &Cursor::default(), 2 * BATCH)
            .await?;
        let others = newest
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .filter(|id| failing.iter().all(|(_, f)| f != id));
        let mut failure = None;
        for answer in self
            .read(lane, &others.take(BATCH).collect::<Vec<_>>())
            .await
        {
            match answer {
                Ok(_) => return Ok(()),
                Err(Refusal::Problem(p)) if p.is_gone() => {}
                Err(refusal) => failure = Some(refusal),
            }
        }
        failure.map_or(Ok(()), |refusal| Err(refusal.into()))
    }

    /// What can be seen of a message that the service fails for, if there is anything.
    async fn basics(&self, lane: Lane, id: &str) -> Result<Option<Found>> {
        let path = Path::new("/me/messages").id(id).query("$select", BASICS);
        let basics = match self
            .api
            .json::<Message>(&Call::get(path, lane), LIMIT)
            .await
        {
            Ok(basics) => basics,
            Err(Failure::Refused(p)) if p.is_gone() => return Ok(Some(Found::Gone(id.to_owned()))),
            Err(Failure::Refused(p)) if p.is_failure() => {
                tracing::warn!(
                    status = p.status.as_u16(),
                    "the service cannot read a message, going on without it"
                );
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        // The service may have recovered a moment ago.
        let mut found = [basics];
        if let Some(Ok(whole)) = self.read(lane, &[id]).await.pop() {
            self.trouble().worked(id);
            found = [whole];
            self.complete(lane, &mut found).await?;
        }
        let [m] = found;
        Ok(Some(Found::Here(Box::new(m))))
    }

    /// Messages by their ids, whole but for the attachments that did not come along.
    pub(crate) async fn read(&self, lane: Lane, ids: &[&str]) -> Vec<Result<Message, Refusal>> {
        let mut out: Vec<Option<Result<Message, Refusal>>> = ids.iter().map(|_| None).collect();
        let mut open: Vec<usize> = (0..ids.len()).collect();
        while !open.is_empty() {
            let place = Path::new("/me/messages");
            let path = |i: &usize| {
                self.shape
                    .of(place.clone().id(ids.get(*i).copied().unwrap_or_default()))
            };
            let items: Vec<Item> = open.iter().map(|i| Item::get(path(i))).collect();
            let answers = self.api.batch(lane, &items, BATCH, LIMIT).await;
            let mut again = Vec::new();
            let mut simplified = false;
            for (i, answer) in open.into_iter().zip(answers) {
                let answer = answer.and_then(|a| a.json::<Message>().map_err(Refusal::Error));
                // Too much for one answer, which only whole files can be.
                if let Err(Refusal::Error(e)) = &answer
                    && e.kind == ErrorKind::Protocol
                    && (simplified || self.shape.too_large())
                {
                    simplified = true;
                    again.push(i);
                    continue;
                }
                if let Err(Refusal::Problem(p)) = &answer
                    && p.is_not_understood()
                    && (simplified || self.shape.simplify(p))
                {
                    // One step for all of them.
                    simplified = true;
                    again.push(i);
                    continue;
                }
                if let Some(slot) = out.get_mut(i) {
                    *slot = Some(answer);
                }
            }
            open = again;
        }
        out.into_iter().flatten().collect()
    }
}

pub(super) enum Found {
    /// In this folder or in another one.
    Here(Box<Message>),
    Gone(String),
    /// It exists, but the service cannot say more.
    Unknown(String),
}

impl Truth {
    /// `named` if the feed says that it is in the folder.
    fn sort(&mut self, m: Message, folder: &str, named: bool) {
        match m.parent_folder_id.as_deref() {
            Some(parent) if parent == folder => self.present.push(m),
            Some(_) => self.elsewhere.push(m),
            // Should the service not say where it is, the feed is all there is to go by.
            None if named => self.present.push(m),
            None => self.gone.push(m.id),
        }
    }
}
