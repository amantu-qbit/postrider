//! Delta queries (`concepts/delta-query-messages.md`, `api-reference/v1.0/api/message-delta.md`).
//!
//! The first round lists the folder as it is at the moment of each page. A message that was changed
//! before its page came is not mentioned again: that is allowed, and a client which believes that
//! only changes after the *first* page matter loses something here.

use super::query::{Expand, Options, filter};
use super::render::{MESSAGE, Style, View};
use super::reply::{Refused, Reply, refuse};
use super::state::{Change, FolderId, Position, UserId, World};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use pr_types::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::ops::Bound;

/// What a link stands for.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Token {
    select: Option<String>,
    expand: Option<String>,
    newest_first: bool,
    since_date: Option<Timestamp>,
    /// Changes up to here are known to the client.
    since: u64,
    /// Where the first round is, as long as it lasts.
    at: Option<Position>,
    /// The first round, whose pages the server remembers, and how many of them the client has.
    round: Option<u64>,
    pages: usize,
    issued: u64,
    count: usize,
}

const DEFAULT_PAGE: usize = 10;

pub(super) fn delta(
    world: &mut World,
    user: UserId,
    folder: FolderId,
    options: &Options,
    link: &str,
    page: Option<usize>,
) -> Result<Reply, Refused> {
    let quirks = world.quirks.clone();
    if world.users[user].full {
        return refuse(403, "ErrorQuotaExceeded", "The mailbox is full.");
    }
    let mut token = begin(world, user, folder, options)?;
    token.count += 1;
    if token.at.is_some() && token.round.is_none() {
        token.round = Some(world.next());
    }
    let size = page.unwrap_or(DEFAULT_PAGE).clamp(1, quirks.delta_page);
    let select: Option<Vec<String>> = token
        .select
        .as_ref()
        .map(|s| s.split(',').map(str::to_owned).collect());
    let expand = token
        .expand
        .as_deref()
        .map(Expand::parse)
        .transpose()?
        .unwrap_or_default();

    let mut out: Vec<Value> = Vec::new();
    let u = &world.users[user];
    let f = &u.folders[folder];
    let show = |id: &str| -> Option<Value> {
        let view = View::new(u.messages.get(id)?, u);
        Some(Value::Object(view.json(
            select.as_deref(),
            &expand,
            Style::default(),
            quirks.whole_files,
        )))
    };
    let empty = quirks.empty_pages && token.count % 2 == 1;
    let mut more = true;
    if empty {
        // Nothing this time, but the link goes on.
    } else if let Some(at) = token.at.clone() {
        let from = token
            .since_date
            .map_or(Bound::Unbounded, |s| Bound::Included((s, String::new())));
        let wanted: Vec<&Position> = if token.newest_first {
            f.index
                .range((from, Bound::Excluded(at)))
                .rev()
                .take(size + 1)
                .collect()
        } else {
            f.index
                .range((Bound::Excluded(at), Bound::Unbounded))
                .take(size + 1)
                .collect()
        };
        for position in wanted.iter().take(size) {
            out.extend(show(&position.1));
        }
        let last = wanted
            .get(size - 1)
            .map(|p| (*p).clone())
            .filter(|_| wanted.len() > size);
        let end = if token.newest_first {
            (Timestamp::MIN, String::new())
        } else {
            (Timestamp::MAX, String::new())
        };
        let pages = world
            .rounds
            .entry(token.round.unwrap_or_default())
            .or_default();
        // The same link may be used again, if its answer was lost.
        pages.truncate(token.pages);
        pages.push((last.clone().unwrap_or(end), world.seq));
        token.pages = pages.len();
        more = last.is_some();
        token.at = last;
        if !more && quirks.replays {
            token.round = None;
        }
    } else {
        let pages = token
            .round
            .and_then(|r| world.rounds.get(&r))
            .map_or(&[][..], |p| p);
        let pages = pages.get(..token.pages).unwrap_or(pages);

        let mut rest = f
            .log
            .range((Bound::Excluded(token.since), Bound::Unbounded))
            .peekable();
        while out.len() < size {
            let Some((seq, change)) = rest.next() else {
                break;
            };
            token.since = *seq;
            match change {
                Change::Gone { id, deleted } => {
                    let reason = if *deleted { "deleted" } else { "changed" };
                    out.push(json!({"@removed": {"reason": reason}, "id": id}));
                }
                Change::Here(id) => {
                    let Some(m) = u.messages.get(id) else {
                        continue;
                    };
                    if has_shown(pages, token.newest_first, &(m.received, id.clone()), *seq) {
                        continue;
                    }
                    if quirks.partial_updates {
                        out.push(json!({"id": id, "isRead": m.read}));
                    } else {
                        out.extend(show(id));
                    }
                }
            }
        }
        more = rest.peek().is_some();
        if !more {
            token.since = world.seq;
            token.round = None;
        }
    }
    if quirks.duplicates
        && let Some(first) = out.first().cloned()
    {
        out.push(first);
    }
    if quirks.shuffled {
        out.reverse();
        let middle = out.len() / 2;
        out.rotate_left(middle);
    }
    token.issued = world.seq;
    let kind = if more { "$skiptoken" } else { "$deltatoken" };
    let text = BASE64URL.encode(serde_json::to_vec(&token).unwrap_or_default());
    let mut body = Map::new();
    body.insert(
        "@odata.context".into(),
        json!("https://graph.microsoft.com/v1.0/$metadata#Collection(message)"),
    );
    let name = if more {
        "@odata.nextLink"
    } else {
        "@odata.deltaLink"
    };
    body.insert(name.into(), json!(format!("{link}?{kind}={text}")));
    body.insert("value".into(), Value::Array(out));
    Ok(Reply::json(200, &Value::Object(body)))
}

/// Whether the first round has shown the message in the state it got with this change.
fn has_shown(
    pages: &[(Position, u64)],
    newest_first: bool,
    position: &Position,
    change: u64,
) -> bool {
    let page = pages.iter().find(|(end, _)| {
        if newest_first {
            position >= end
        } else {
            position <= end
        }
    });
    page.is_some_and(|(_, sent)| change <= *sent)
}

fn begin(
    world: &World,
    user: UserId,
    folder: FolderId,
    options: &Options,
) -> Result<Token, Refused> {
    let link = options
        .get("$skiptoken")
        .or_else(|| options.get("$deltatoken"));
    if let Some(text) = link {
        if options.all.len() != 1 {
            return refuse(
                400,
                "BadRequest",
                "A link of a delta query is used as it is",
            );
        }
        let token: Option<Token> = BASE64URL
            .decode(text)
            .ok()
            .and_then(|t| serde_json::from_slice(&t).ok());
        let Some(token) = token else {
            return refuse(400, "BadRequest", "Badly formed token.");
        };
        if token.issued < world.users[user].folders[folder].oldest_link {
            return refuse(
                410,
                "syncStateNotFound",
                "The sync state generation is not found; id='x'.",
            );
        }
        return Ok(token);
    }
    options.only(&[
        "$select",
        "$expand",
        "$top",
        "$orderby",
        "$filter",
        "changeType",
    ])?;
    options.select(MESSAGE)?;
    if let Some(e) = options.get("$expand") {
        Expand::parse(e)?;
    }
    let newest_first = match options.get("$orderby") {
        None => false,
        Some("receivedDateTime desc") => true,
        Some(_) => {
            return refuse(
                400,
                "ErrorInvalidUrlQuery",
                "Delta queries sort by receivedDateTime desc only",
            );
        }
    };
    let since_date = match options.get("$filter") {
        None => None,
        Some(f) => {
            let expr = filter(f)?;
            let (from, until) = expr.received();
            if expr.paths() != ["receivedDateTime"]
                || from == Timestamp::MIN
                || until != Timestamp::MAX
            {
                return refuse(
                    400,
                    "ErrorInvalidUrlQuery",
                    "Delta queries filter by receivedDateTime ge or gt only",
                );
            }
            Some(from)
        }
    };
    let start = if newest_first {
        Timestamp::MAX
    } else {
        Timestamp::MIN
    };
    Ok(Token {
        select: options.get("$select").map(str::to_owned),
        expand: options.get("$expand").map(str::to_owned),
        newest_first,
        since_date,
        since: world.seq,
        at: Some((start, String::new())),
        ..Token::default()
    })
}
