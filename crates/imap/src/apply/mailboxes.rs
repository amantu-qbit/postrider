//! Creating, renaming and deleting mailboxes and labels.
//!
//! On a server with folders a label is a keyword. It exists as soon as a message has it, so there
//! is nothing to create. To delete it means to take it away from all messages, and to rename it, to
//! give them another one instead.

use super::flags;
use crate::{
    facts::{Facts, Layout},
    keywords,
    mailboxes::{self, Entry, family, layout, parent_of, subscribed},
    search,
    session::{LONG, Refused, Selected, Session},
    wire::{
        command::Command,
        names::{encode, wire_from_id},
    },
};
use pr_types::{Error, ErrorKind, MailboxKind, OpOutcome, Result};

/// The name of a mailbox below another one, or at the top. `name` is what the user has typed.
fn id_of(layout: &Layout, name: &str, parent: Option<&str>) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(Error::invalid("This cannot be the name of a folder"));
    }
    let delimiter = parent.map_or_else(|| layout.top().1, |p| layout.delimiter(p));
    if let Some(d) = delimiter.filter(|d| name.contains(*d)) {
        return Err(Error::invalid(format!(
            "On this server the name of a folder cannot contain “{d}”"
        )));
    }
    let above = match (parent, delimiter) {
        (Some(parent), Some(d)) => format!("{}{d}", parent.trim_end_matches(d)),
        (Some(_), None) => {
            return Err(Error::unsupported(
                "On this server a folder cannot contain others",
            ));
        }
        (None, _) => layout.top().0.to_owned(),
    };
    let id = format!("{above}{}", encode(name));
    if id.len() > 900 {
        return Err(Error::invalid("The name of this folder is too long"));
    }
    if id.eq_ignore_ascii_case("INBOX") {
        return Err(Error::invalid("A mailbox with this name exists already"));
    }
    Ok(id)
}

/// `CANNOT` means that nothing with this name can ever be made (RFC 5530), so the name is what to change.
fn about_the_name(refused: Refused) -> Error {
    if refused.code == "CANNOT" {
        Error {
            message: "The server does not accept this name".into(),
            ..refused.error
        }
    } else {
        refused.error
    }
}

fn quoted(verb: &str, s: &Session, id: &str) -> Command {
    Command::new(format!("{verb} ")).string(&wire_from_id(id, s.utf8))
}

pub(super) async fn create(
    s: &mut Session,
    facts: &Facts,
    name: &str,
    parent: Option<&str>,
    kind: MailboxKind,
) -> Result<OpOutcome> {
    if kind == MailboxKind::Label {
        return create_label(s, facts, name).await;
    }
    let layout = layout(s, facts).await?;
    let id = id_of(&layout, name, parent.or(s.quirks.own_folders))?;
    let create = quoted("CREATE", s, &id);
    if let Err(refused) = s.ask(create, LONG).await? {
        // It may be the work of an earlier attempt, or of another program.
        if refused.error.kind.is_transient()
            || !family(s, &id, None).await?.iter().any(Entry::is_selectable)
        {
            return Err(about_the_name(refused));
        }
    }
    // Without a subscription other programs do not show it. That is no reason to fail.
    let subscribe = quoted("SUBSCRIBE", s, &id);
    let _ = s.ask(subscribe, LONG).await?;
    facts.forget_layout();
    let mailbox = mailboxes::one(s, facts, &layout, &id).await?;
    Ok(OpOutcome {
        mailbox: Some(mailbox),
        ..OpOutcome::default()
    })
}

async fn create_label(s: &mut Session, facts: &Facts, name: &str) -> Result<OpOutcome> {
    let keyword = keywords::from_name(name)
        .ok_or_else(|| Error::invalid("This cannot be the name of a label"))?;
    let label = keywords::describe(&keyword)
        .ok_or_else(|| Error::invalid("This cannot be the name of a label"))?;
    if facts.keywords().is_none() {
        s.ask(Command::open("INBOX", false, s.utf8, ""), LONG)
            .await??;
        facts.set_keywords(s.selected.as_ref().is_some_and(Selected::new_keywords));
    }
    if facts.keywords() == Some(false) {
        return Err(Error::unsupported("This server does not keep labels"));
    }
    // The id is in lower case, but the user has chosen this spelling.
    facts.set_spelling(&label.remote_id, keyword);
    Ok(OpOutcome {
        mailbox: Some(label),
        ..OpOutcome::default()
    })
}

pub(super) async fn rename(
    s: &mut Session,
    facts: &Facts,
    old: &str,
    name: &str,
    parent: Option<Option<&str>>,
    retry: bool,
) -> Result<OpOutcome> {
    if old.starts_with(keywords::KEYWORD) {
        return if parent.flatten().is_none() {
            rename_label(s, facts, old, name).await
        } else {
            Err(Error::invalid(
                "On this server a label cannot be inside of another",
            ))
        };
    }
    if old == "INBOX" {
        return Err(Error::invalid("The inbox cannot get another name"));
    }
    let layout = layout(s, facts).await?;
    let delimiter = layout.delimiter(old);
    let parent = match parent {
        Some(p) => p.map(str::to_owned),
        None => parent_of(old, &layout, delimiter),
    };
    let parent = parent.or_else(|| s.quirks.own_folders.map(str::to_owned));
    let new = id_of(&layout, name, parent.as_deref())?;
    let below = |id: &str, top: &str| {
        delimiter.is_some_and(|d| id.strip_prefix(top).is_some_and(|r| r.starts_with(d)))
    };
    if below(&new, old) {
        return Err(Error::invalid("A folder cannot be moved into itself"));
    }
    let mut out = OpOutcome::default();
    if new != old {
        let mut moved: Vec<String> = family(s, old, delimiter)
            .await?
            .into_iter()
            .map(|e| e.id)
            .collect();
        let names = subscribed(s, old, delimiter).await?;
        leave(s, |open| open == old || below(open, old)).await?;
        let rename = quoted("RENAME", s, old)
            .text(" ")
            .string(&wire_from_id(&new, s.utf8));
        if let Err(refused) = s.ask(rename, LONG).await? {
            // An earlier attempt has worked if the old one is gone and the new one is there.
            let there = if retry && moved.is_empty() {
                family(s, &new, delimiter).await?
            } else {
                Vec::new()
            };
            if there.is_empty() {
                return Err(about_the_name(refused));
            }
            moved = there
                .iter()
                .filter_map(|e| Some(format!("{old}{}", e.id.strip_prefix(&new)?)))
                .collect();
        }
        let renamed = |id: &str| id.strip_prefix(old).map(|rest| format!("{new}{rest}"));
        let mut commands = Vec::new();
        if moved.len() > 1 {
            // The others should have gone with it (RFC 3501, 6.3.5).
            for e in family(s, old, delimiter)
                .await?
                .iter()
                .filter(|e| e.id != old && e.is_selectable())
            {
                if let Some(new) = renamed(&e.id) {
                    commands.push(
                        quoted("RENAME", s, &e.id)
                            .text(" ")
                            .string(&wire_from_id(&new, s.utf8)),
                    );
                }
            }
        }
        for id in &names {
            if let Some(new) = renamed(id) {
                commands.extend([quoted("SUBSCRIBE", s, &new), quoted("UNSUBSCRIBE", s, id)]);
            }
        }
        s.run(&commands, LONG, &mut |_, _| {}).await?;
        out.renamed.push((old.to_owned(), new.clone()));
        out.renamed.extend(
            moved
                .into_iter()
                .filter(|id| id != old)
                .filter_map(|id| renamed(&id).map(|new| (id, new))),
        );
        facts.forget_layout();
    }
    out.mailbox = Some(mailboxes::one(s, facts, &layout, &new).await?);
    Ok(out)
}

/// With `careful` only if there are no messages in it.
pub(super) async fn delete(
    s: &mut Session,
    facts: &Facts,
    id: &str,
    careful: bool,
) -> Result<OpOutcome> {
    if id.starts_with(keywords::KEYWORD) {
        return delete_label(s, facts, id).await;
    }
    if id == "INBOX" {
        return Err(Error::invalid("The inbox cannot be deleted"));
    }
    let layout = layout(s, facts).await?;
    let delimiter = layout.delimiter(id);
    let found = family(s, id, delimiter).await?;
    if found.iter().any(|e| e.id != id) {
        return Err(Error::invalid("There are other folders inside this one"));
    }
    if careful && found.iter().any(Entry::is_selectable) && holds_messages(s, id).await? {
        return Err(Error::invalid("There are still messages in this folder"));
    }
    if !found.is_empty() {
        leave(s, |open| open == id).await?;
        let delete = quoted("DELETE", s, id);
        match s.ask(delete, LONG).await? {
            Err(refused) if refused.error.kind != ErrorKind::NotFound => return Err(refused.error),
            _ => {}
        }
    }
    let unsubscribe = quoted("UNSUBSCRIBE", s, id);
    let _ = s.ask(unsubscribe, LONG).await?;
    facts.forget_layout();
    Ok(OpOutcome::default())
}

/// Messages that are marked as deleted do not count. Nobody sees them.
async fn holds_messages(s: &mut Session, id: &str) -> Result<bool> {
    if let Err(refused) = s.ask(Command::open(id, true, s.utf8, ""), LONG).await? {
        return if refused.error.kind == ErrorKind::NotFound {
            Ok(false)
        } else {
            Err(refused.error)
        };
    }
    if s.selected.as_ref().is_some_and(|o| o.exists == 0) {
        return Ok(false);
    }
    Ok(!s.find_one("UNDELETED".into()).await??.is_empty())
}

/// Closes the open mailbox, but without removing the messages that are marked in it, as `CLOSE`
/// would.
async fn leave(s: &mut Session, is_it: impl Fn(&str) -> bool) -> Result<()> {
    if !s.selected.as_ref().is_some_and(|o| is_it(&o.id)) {
        return Ok(());
    }
    s.ask(Command::open("INBOX", true, s.utf8, ""), LONG)
        .await??;
    Ok(())
}

async fn rename_label(s: &mut Session, facts: &Facts, old: &str, name: &str) -> Result<OpOutcome> {
    if keywords::is_tag(old) {
        return Err(Error::unsupported(
            "Other programs know this label only by the name it has",
        ));
    }
    let mut out = create_label(s, facts, name).await?;
    let new = out.mailbox.as_ref().map(|m| m.remote_id.clone());
    // To a server it is the same one if only the case differs.
    if let Some(new) = new.filter(|new| new != old) {
        let wish = flags::Wish::labels(std::slice::from_ref(&new), &[old.to_owned()])?;
        change_label(s, facts, old, &wish).await?;
        out.renamed.push((old.to_owned(), new));
    }
    Ok(out)
}

async fn delete_label(s: &mut Session, facts: &Facts, id: &str) -> Result<OpOutcome> {
    let wish = flags::Wish::labels(&[], &[id.to_owned()])?;
    change_label(s, facts, id, &wish).await?;
    Ok(OpOutcome::default())
}

/// Something that takes a label away from all messages, wherever they are.
async fn change_label(s: &mut Session, facts: &Facts, id: &str, wish: &flags::Wish) -> Result<()> {
    let layout = layout(s, facts).await?;
    let mut out = OpOutcome::default();
    for (place, mut uids) in search::with_keyword(s, &layout, id).await? {
        match super::enter(s, &place).await {
            Err(e) if e.kind == ErrorKind::NotFound => {}
            other => {
                other?;
                flags::set(s, facts, &place, &mut uids, wish, &mut out).await?;
            }
        }
    }
    // Those that could not be changed are of no interest one by one.
    if let Some((_, e)) = out.failed.pop() {
        return Err(e);
    }
    facts.unannounce(id);
    Ok(())
}
