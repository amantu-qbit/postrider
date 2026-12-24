//! What is synchronised as a unit, how urgent it is, and whether it has changed.
//!
//! With folders each one is a scope of its own, and its id is the `remote_id` of the folder. On
//! Google there are three, because everything but spam and trash is in one mailbox.

use crate::{
    facts::Facts,
    google,
    mailboxes::{self, status_items},
    refs::Place,
    session::{LONG, Refused, Session},
    sync::{self, Seen, State},
    watch::MOST_ASKED,
    wire::{
        command::Command,
        names::{id_from_wire, wire_from_id},
        response::{ListItem, MailboxStatus, Response},
    },
};
use pr_types::{Error, MailboxRole, RemoteMailbox, Result, SyncScope, SyncState};
use std::{
    collections::{HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    time::Duration,
};

/// Without mod-sequences flags are compared when so much time has passed, in seconds.
const RECHECK_INBOX: i64 = 10 * 60;
const RECHECK: i64 = 30 * 60;

/// What [`watch`](crate::watch) hears of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hearing {
    /// Every change in every mailbox, after a few minutes at the latest.
    Everything,
    /// The same without flags, except in the inbox.
    Most,
    Nothing,
}

const fn minutes(n: u64) -> Option<Duration> {
    Some(Duration::from_mins(n))
}

/// Which scopes cover these mailboxes.
pub(crate) fn scopes(mailboxes: &[RemoteMailbox], hearing: Hearing) -> Vec<SyncScope> {
    let is_google = mailboxes
        .iter()
        .any(|m| m.remote_id.starts_with(google::LABEL));
    let (inbox, others, rarely) = match hearing {
        // Then the engine asks every hour, but every few minutes as long as nobody listens.
        Hearing::Everything => (None, None, None),
        // These have to be asked in any case, because of the flags. Then often enough for the times
        // when push is interrupted. It is one round trip.
        Hearing::Most => (minutes(5), minutes(10), minutes(30)),
        Hearing::Nothing => (minutes(2), minutes(5), minutes(15)),
    };
    let mut out = Vec::new();
    let mut in_all_mail = Vec::new();
    for m in mailboxes
        .iter()
        .filter(|m| m.selectable && !m.remote_id.starts_with(crate::keywords::KEYWORD))
    {
        let (rank, poll) = match m.role {
            Some(MailboxRole::Trash | MailboxRole::Junk) => (3, rarely),
            _ if is_google => {
                in_all_mail.push(m.remote_id.clone());
                continue;
            }
            Some(MailboxRole::Inbox) => (0, inbox),
            Some(MailboxRole::Sent | MailboxRole::Drafts) => (1, others),
            // These repeat what is in the others.
            Some(MailboxRole::All | MailboxRole::Flagged | MailboxRole::Important) => continue,
            Some(MailboxRole::Archive) | None => (2, others),
        };
        out.push(SyncScope {
            id: m.remote_id.clone(),
            mailboxes: vec![m.remote_id.clone()],
            rank,
            poll,
        });
    }
    if !in_all_mail.is_empty() {
        out.push(SyncScope {
            id: google::LABEL.into(),
            mailboxes: in_all_mail,
            rank: 0,
            poll: inbox,
        });
    }
    out.sort_by_key(|s| s.rank);
    // After the open one.
    for s in out.iter_mut().skip(MOST_ASKED).skip(1) {
        s.poll = s.poll.or(minutes(30));
    }
    out
}

/// The mailbox a scope is about.
pub(crate) async fn mailbox_of(s: &mut Session, facts: &Facts, scope: &str) -> Result<String> {
    if scope != google::LABEL {
        return Ok(scope.to_owned());
    }
    let layout = mailboxes::layout(s, facts).await?;
    layout.google.as_ref().map(|g| g.all.clone()).ok_or_else(|| {
        Error::not_found("Google does not show the mailbox \"All Mail\" any more. This can be changed in its settings")
    })
}

/// Which scopes may have changed since these states.
pub(crate) async fn changed(
    s: &mut Session,
    facts: &Facts,
    scopes: &[(SyncScope, Option<SyncState>)],
) -> Result<Vec<String>> {
    let mut changed = Vec::new();
    let mut asked = Vec::new();
    for (scope, state) in scopes {
        match state.as_ref().and_then(|s| State::decode(s).ok()) {
            Some(state) if state.gap().is_none() => {
                asked.push((scope, mailbox_of(s, facts, &scope.id).await?, state));
            }
            _ => changed.push(scope.id.clone()),
        }
    }
    let ids: Vec<&str> = asked.iter().map(|(_, id, _)| id.as_str()).collect();
    let news = ask(s, facts, &ids, false, LONG).await?;
    let now = sync::now();
    for (scope, id, state) in &asked {
        let status = facts.status(id).filter(|_| news.answered.contains(id));
        let open = s.selected.as_ref().filter(|o| o.ready && o.id == *id);
        let restless =
            open.is_some_and(|o| news.restless || o.removals > 0 || o.exists != state.exists);
        let limit = if scope.rank == 0 {
            RECHECK_INBOX
        } else {
            RECHECK
        };
        // A clock that was set back must not keep us from looking for months.
        let due =
            state.modseq.is_none() && !(0..limit).contains(&now.saturating_sub(state.checked));
        let same = status.is_some_and(|status| is_same(state, &status)) && !restless;
        // Somebody may have taken back what we have done, and then everything is as it was.
        let place = Place {
            mailbox: id.clone(),
            uidvalidity: state.uidvalidity,
        };
        let own = state.modseq.is_none() && !facts.own(&place).is_empty();
        if !same || due || own {
            changed.push(scope.id.clone());
        }
    }
    // The order of the caller, most important first.
    let named: HashSet<String> = changed.into_iter().collect();
    Ok(scopes
        .iter()
        .map(|(s, _)| s.id.clone())
        .filter(|id| named.contains(id))
        .collect())
}

/// Answers to `STATUS`.
#[derive(Debug, Default)]
pub(crate) struct News {
    pub answered: HashSet<String>,
    /// The server has reported a change in the open mailbox meanwhile. What `STATUS` says about it
    /// may be from before: Dovecot works on the two commands at the same time.
    pub restless: bool,
    /// Stands for all the names in the answer to `LIST`, whatever their order.
    pub names: u64,
}

/// Asks what is in these mailboxes, and with `names` also which mailboxes there are, in one round
/// trip if possible.
pub(crate) async fn ask(
    s: &mut Session,
    facts: &Facts,
    ids: &[&str],
    names: bool,
    wait: Duration,
) -> Result<News> {
    let mut news = News::default();
    if ids.is_empty() && !names {
        return Ok(news);
    }
    let count = facts.layout().map_or(0, |l| l.entries.len());
    let mut first = names.then(|| Command::new("LIST \"\" \"*\""));
    if s.caps.has_or_rev2("LIST-STATUS") && ids.len() > 3 && ids.len().saturating_mul(2) >= count {
        let list = Command::new(format!(
            "LIST \"\" \"*\" RETURN (STATUS ({}))",
            status_items(s)
        ));
        let outcome = collect(s, facts, vec![list], &mut news, wait).await?;
        match outcome.filter(|r| r.bad) {
            Some(refused) => {
                tracing::debug!(code = refused.code, "LIST with STATUS was refused");
                s.give_up("LIST-STATUS");
            }
            None => first = None,
        }
    }
    let utf8 = s.utf8;
    let rest: Vec<&&str> = ids
        .iter()
        .filter(|id| !news.answered.contains(**id))
        .collect();
    let items = status_items(s);
    let status = |id: &&&str| {
        Command::new("STATUS ")
            .string(&wire_from_id(id, utf8))
            .text(&format!(" ({items})"))
    };
    let mut commands: Vec<Command> = first.into_iter().chain(rest.iter().map(status)).collect();
    while !commands.is_empty() {
        let later = commands.split_off(commands.len().min(100));
        collect(s, facts, commands, &mut news, wait).await?;
        commands = later;
    }
    Ok(news)
}

/// Runs commands that are answered with `STATUS` and `LIST` responses.
async fn collect(
    s: &mut Session,
    facts: &Facts,
    mut commands: Vec<Command>,
    news: &mut News,
    wait: Duration,
) -> Result<Option<Refused>> {
    if s.selected.is_some() {
        // Servers may answer for the open mailbox from what they have told us last.
        commands.insert(0, Command::new("NOOP"));
    }
    let utf8 = s.utf8;
    let counted = |s: &Session| s.selected.as_ref().map(|o| (o.exists, o.removals));
    let before = counted(s);
    let outcomes = s
        .run(&commands, wait, &mut |_, r| match r {
            Response::Mailbox(c) => {
                if let Some(status) = MailboxStatus::parse(c) {
                    let id = id_from_wire(&status.name, utf8);
                    facts.set_status(&id, status);
                    news.answered.insert(id);
                }
            }
            Response::List(c) => {
                if let Some(item) = ListItem::parse(c) {
                    let mut hasher = DefaultHasher::new();
                    (&item.name, item.has("noselect"), item.has("nonexistent")).hash(&mut hasher);
                    news.names = news.names.wrapping_add(hasher.finish());
                }
            }
            Response::Fetch(..) => news.restless = true,
            _ => {}
        })
        .await?;
    news.restless |= counted(s) != before;
    Ok(outcomes.into_iter().find_map(std::result::Result::err))
}

/// Whether the mailbox is as it was when we looked last.
fn is_same(state: &State, now: &MailboxStatus) -> bool {
    if now.uidvalidity.is_some_and(|v| v != state.uidvalidity) {
        return false;
    }
    // Some servers count differently in `STATUS` than in `SELECT`, so what `STATUS` said back then
    // is as good.
    if state.status.as_ref() == Some(&Seen::from(now)) {
        return true;
    }
    let unseen = state.modseq.is_some() || state.status.as_ref().is_none_or(|s| s.same_unseen(now));
    now.uidnext == Some(state.expects())
        && now.messages == Some(state.exists)
        && (state.modseq.is_none() || now.modseq == state.modseq)
        && unseen
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::MailboxKind;

    fn mailbox(id: &str, role: Option<MailboxRole>) -> RemoteMailbox {
        RemoteMailbox {
            selectable: !id.ends_with('/'),
            ..crate::google::label(id, vec![id.into()], role, None)
        }
    }

    fn ids(scopes: &[SyncScope]) -> Vec<(&str, u8)> {
        scopes.iter().map(|s| (s.id.as_str(), s.rank)).collect()
    }

    #[test]
    fn a_scope_for_each_folder() {
        let list = [
            mailbox("Trash", Some(MailboxRole::Trash)),
            mailbox("Work", None),
            mailbox("Folders/", None),
            mailbox("Sent", Some(MailboxRole::Sent)),
            mailbox("kw:later", None),
            mailbox("All", Some(MailboxRole::All)),
            mailbox("INBOX", Some(MailboxRole::Inbox)),
        ];
        let s = scopes(&list, Hearing::Most);
        assert_eq!(
            ids(&s),
            [("INBOX", 0), ("Sent", 1), ("Work", 2), ("Trash", 3)]
        );
        assert_eq!((s[0].poll, s[2].poll), (minutes(5), minutes(10)));
        assert_eq!(scopes(&list, Hearing::Nothing)[0].poll, minutes(2));
        assert!(
            scopes(&list, Hearing::Everything)
                .iter()
                .all(|s| s.poll.is_none())
        );
    }

    /// Nobody asks about so many every few minutes.
    #[test]
    fn a_great_many_folders() {
        let list: Vec<_> = (0..300).map(|i| mailbox(&format!("F{i}"), None)).collect();
        let s = scopes(&list, Hearing::Everything);
        assert_eq!(
            (s[200].poll, s[201].poll, s.len()),
            (None, minutes(30), 300)
        );
    }

    #[test]
    fn three_scopes_on_google() {
        let folder = |id: &str, role| RemoteMailbox {
            kind: MailboxKind::Folder,
            ..mailbox(id, role)
        };
        let list = [
            mailbox("gl:\\Inbox", Some(MailboxRole::Inbox)),
            mailbox("gl:Work", None),
            folder("[Gmail]/All Mail", Some(MailboxRole::All)),
            folder("[Gmail]/Spam", Some(MailboxRole::Junk)),
            folder("[Gmail]/Trash", Some(MailboxRole::Trash)),
            mailbox("kw:work", None),
        ];
        let s = scopes(&list, Hearing::Everything);
        assert_eq!(
            ids(&s),
            [("gl:", 0), ("[Gmail]/Spam", 3), ("[Gmail]/Trash", 3)]
        );
        assert_eq!(
            s[0].mailboxes,
            ["gl:\\Inbox", "gl:Work", "[Gmail]/All Mail"]
        );
        // Nothing of it is kept on this device.
        assert_eq!(
            ids(&scopes(&list[3..4], Hearing::Everything)),
            [("[Gmail]/Spam", 3)]
        );
    }

    #[test]
    fn what_counts_as_changed() {
        let mut state = State::new(7, 100, None);
        (state.exists, state.modseq) = (50, Some(9));
        let now = MailboxStatus {
            uidvalidity: Some(7),
            uidnext: Some(100),
            messages: Some(50),
            unseen: Some(3),
            modseq: Some(9),
            ..MailboxStatus::default()
        };
        assert!(is_same(&state, &now));
        for other in [
            MailboxStatus {
                uidvalidity: Some(8),
                ..now.clone()
            },
            MailboxStatus {
                uidnext: Some(101),
                ..now.clone()
            },
            MailboxStatus {
                messages: Some(49),
                ..now.clone()
            },
            MailboxStatus {
                modseq: Some(10),
                ..now.clone()
            },
            MailboxStatus {
                modseq: None,
                ..now.clone()
            },
            MailboxStatus::default(),
        ] {
            assert!(!is_same(&state, &other), "{other:?}");
        }
        // The server counts one more in STATUS, always.
        let odd = MailboxStatus {
            modseq: Some(10),
            ..now.clone()
        };
        state.status = Some(Seen::from(&odd));
        assert!(is_same(&state, &odd) && is_same(&state, &now));
        assert!(!is_same(
            &state,
            &MailboxStatus {
                modseq: Some(11),
                ..now.clone()
            }
        ));

        // Without mod-sequences the number of unread messages is the only hint.
        state.modseq = None;
        state.status = Some(Seen::from(&MailboxStatus {
            uidnext: Some(90),
            ..now.clone()
        }));
        assert!(is_same(&state, &now));
        assert!(!is_same(
            &state,
            &MailboxStatus {
                unseen: Some(4),
                ..now
            }
        ));
    }
}
