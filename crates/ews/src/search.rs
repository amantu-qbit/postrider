//! Searching on the server, for mail that is not on this device.
//!
//! Exchange has two ways. A *query string* goes to the index of full texts and is fast, but it knows
//! only a few properties and cannot be combined with the other one, a *restriction*, for which the
//! server looks at the messages themselves. So everything with words in it is a query string, and
//! the rest a restriction. Where the index is missing, words become a restriction as well.
//!
//! Where the two sides do not mean quite the same by a term, more is found rather than less, because
//! the engine looks at the results once more.

use crate::apply::delete::received;
use crate::apply::labels::has_category;
use crate::error::Refusal;
use crate::find::NEWEST_FIRST;
use crate::folders::{self, Folders};
use crate::http::Lane;
use crate::items::{self, field};
use crate::labels;
use crate::soap::{Call, Soap, Trouble};
use crate::time;
use crate::xml::{Element, escape};
use pr_types::{Error, ErrorKind, MailboxKind, RemoteQuery, RemoteRef, Result, Timestamp};
use std::collections::HashSet;
use std::fmt::Write;
use std::sync::Arc;
use tokio::sync::Semaphore;

/// Folders in one request.
const FOLDERS: usize = 20;
/// Requests at a time. Somebody may want to read a message meanwhile.
const PARALLEL: usize = 2;
/// Pages of one folder, on servers that give out fewer messages at a time than they are asked for.
const MAX_PAGES: usize = 40;
/// More of these make a query that Exchange refuses.
const MAX_TERMS: usize = 20;
const MAX_TERM: usize = 200;

const DAY: Timestamp = 24 * 60 * 60;

const SHAPE: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
    <t:FieldURI FieldURI=\"item:ItemClass\"/>\
    <t:FieldURI FieldURI=\"item:DateTimeReceived\"/>\
    </t:AdditionalProperties></m:ItemShape>";

/// The two places in the request that say what to look for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Filter {
    restriction: String,
    query: String,
}

/// The newest messages that match.
pub(crate) async fn run(
    soap: &Soap,
    folders: &Folders,
    query: &RemoteQuery,
    limit: u32,
) -> Result<Vec<RemoteRef>> {
    let limit = usize::try_from(limit)
        .unwrap_or(usize::MAX)
        .min(crate::find::PAGE);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let label = query.mailbox.as_deref().and_then(labels::name);
    let places: Vec<String> = match &query.mailbox {
        Some(folder) if label.is_none() => vec![folder.clone()],
        _ => {
            let list = folders.current(soap, Lane::Interactive).await?;
            let folders = list
                .iter()
                .filter(|m| m.kind == MailboxKind::Folder && m.selectable);
            folders.map(|m| m.remote_id.clone()).collect()
        }
    };
    let words = words(query);
    if words.is_empty() {
        return find(soap, &places, &by_properties(query, label), limit).await;
    }
    // grommunio ignores query strings, and would find everything.
    if soap.server().is_none() {
        soap.ping(Lane::Interactive).await?;
    }
    if soap.server().is_some_and(|server| !server.is_grommunio()) {
        match find(soap, &places, &by_index(query, label, &words), limit).await {
            // The administrator has switched the index off.
            Err(e) if e.kind == ErrorKind::Unsupported => {}
            result => return result,
        }
    }
    find(soap, &places, &by_content(query, label, &words), limit).await
}

/// Looks into these folders and puts together what is found.
async fn find(
    soap: &Soap,
    places: &[String],
    filter: &Filter,
    limit: usize,
) -> Result<Vec<RemoteRef>> {
    let turns = Arc::new(Semaphore::new(PARALLEL));
    let mut requests = Vec::new();
    for some in places.chunks(FOLDERS) {
        requests.push(look(soap, some, filter, limit, turns.clone()));
    }
    let mut found: Vec<(Option<Timestamp>, String)> = Vec::new();
    let mut trouble = None;
    let mut any = places.is_empty();
    for result in futures_util::future::join_all(requests).await {
        let (some, error) = result?;
        any |= some.is_some();
        found.extend(some.unwrap_or_default());
        trouble = trouble.or(error);
    }
    match trouble {
        // Some folders without an answer do not make the other results worthless.
        Some(error) if !any => return Err(error),
        Some(error) => tracing::warn!(kind = ?error.kind, "some folders were not searched"),
        None => {}
    }
    found.sort_by_key(|(received, _)| std::cmp::Reverse(*received));
    // What arrives between two pages moves others to the second one.
    let mut seen = HashSet::new();
    found.retain(|(_, id)| seen.insert(id.clone()));
    found.truncate(limit);
    Ok(found.into_iter().map(|(_, id)| RemoteRef::Id(id)).collect())
}

type Found = Vec<(Option<Timestamp>, String)>;

/// Looks into some folders. Gives what was found, if any folder gave an answer, and the first error.
async fn look(
    soap: &Soap,
    places: &[String],
    filter: &Filter,
    limit: usize,
    turns: Arc<Semaphore>,
) -> Result<(Option<Found>, Option<Error>)> {
    let _turn = turns.acquire().await;
    let (mut found, mut error) = (None, None);
    let parts = ask(soap, places, filter, limit, 0).await?;
    for (place, mut part) in places.iter().zip(parts) {
        let mut count = 0;
        for _ in 0..MAX_PAGES {
            error = error.or(part.refused.take());
            let Some(mail) = part.mail.take() else {
                break;
            };
            count += mail.len();
            found.get_or_insert_with(Vec::new).extend(mail);
            let Some(next) = part.next.filter(|_| count < limit) else {
                break;
            };
            let more = ask(soap, std::slice::from_ref(place), filter, limit, next).await?;
            let Some(more) = more.into_iter().next() else {
                break;
            };
            part = more;
        }
    }
    Ok((found, error))
}

/// What one folder has to say.
#[derive(Default)]
struct Part {
    mail: Option<Found>,
    /// Where the next page begins, if there is one.
    next: Option<usize>,
    refused: Option<Error>,
}

/// One request, with an answer for each folder.
async fn ask(
    soap: &Soap,
    places: &[String],
    filter: &Filter,
    limit: usize,
    offset: usize,
) -> Result<Vec<Part>> {
    let ids: String = places.iter().map(|id| folders::by_id(id)).collect();
    let body = format!(
        "<m:FindItem Traversal=\"Shallow\">{SHAPE}\
         <m:IndexedPageItemView MaxEntriesReturned=\"{limit}\" Offset=\"{offset}\" BasePoint=\"Beginning\"/>\
         {}{NEWEST_FIRST}<m:ParentFolderIds>{ids}</m:ParentFolderIds>{}</m:FindItem>",
        filter.restriction, filter.query,
    );
    let refused = |refusal: Refusal| Part {
        refused: Some(refusal.error()),
        ..Part::default()
    };
    let call = |_: &Soap| Call::new("FindItem", body.clone()).in_language("en-US");
    let mut answer = match soap.call(Lane::Interactive, call).await {
        Ok(answer) => answer,
        Err(Trouble::Fault(refusal)) => return Ok(vec![refused(refusal)]),
        Err(trouble) => return Err(trouble.into()),
    };
    let mut parts = Vec::new();
    while let Some(reply) = answer.next().await? {
        parts.push(match reply.check() {
            Ok(message) => {
                let root = message.child("RootFolder");
                let items = root.and_then(|root| root.child("Items"));
                let items: Vec<_> = items
                    .into_iter()
                    .flat_map(|items| items.children())
                    .collect();
                let more = root.and_then(|root| root.attribute("IncludesLastItemInRange"))
                    == Some("false");
                Part {
                    next: (more && !items.is_empty()).then(|| offset.saturating_add(items.len())),
                    mail: Some(items.into_iter().filter_map(mail).collect()),
                    refused: None,
                }
            }
            // Deleted since the list of folders was made.
            Err(refusal) if refusal.is_missing() => Part {
                mail: Some(Vec::new()),
                ..Part::default()
            },
            Err(refusal) => refused(refusal),
        });
    }
    Ok(parts)
}

fn mail(item: Element<'_>) -> Option<(Option<Timestamp>, String)> {
    let received = item.child_text("DateTimeReceived").and_then(time::parse);
    items::is_mail(item).then(|| Some((received, items::id(item)?)))?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Anywhere,
    From,
    To,
    Subject,
}

/// What has to be in the text of a message, and where.
fn words(query: &RemoteQuery) -> Vec<(Place, String)> {
    let all = [
        (Place::Anywhere, &query.text),
        (Place::From, &query.from),
        (Place::To, &query.to),
        (Place::Subject, &query.subject),
    ];
    let mut words = Vec::new();
    for (place, terms) in all {
        for term in terms {
            // A quotation mark cannot be written in a query string.
            let clean: String = term
                .chars()
                .map(|c| if c == '"' || c.is_control() { ' ' } else { c })
                .take(MAX_TERM)
                .collect();
            let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
            if clean.contains(char::is_alphanumeric) {
                words.push((place, clean));
            }
        }
    }
    words.truncate(MAX_TERMS);
    words
}

/// A word or a phrase in a query string. Alone, a word also finds those that begin with it.
fn quoted(term: &str) -> String {
    let is_word =
        term.chars().all(char::is_alphanumeric) && !matches!(term, "AND" | "OR" | "NOT" | "NEAR");
    if is_word {
        term.to_owned()
    } else {
        format!("\"{term}\"")
    }
}

/// Everything as a query string.
fn by_index(query: &RemoteQuery, label: Option<&str>, words: &[(Place, String)]) -> Filter {
    let mut all: Vec<String> = Vec::new();
    for (place, term) in words {
        let term = quoted(term);
        all.push(match place {
            Place::Anywhere => term,
            Place::From => format!("from:{term}"),
            Place::To => format!("(to:{term} OR cc:{term} OR bcc:{term})"),
            Place::Subject => format!("subject:{term}"),
        });
    }
    if let Some(name) = label.filter(|name| !name.contains('"')) {
        all.push(format!("category:\"{name}\""));
    }
    // A day as the server understands it may be another one than ours.
    all.extend(
        query
            .since
            .map(|t| format!("received:>={}", time::us_date(t.saturating_sub(DAY)))),
    );
    all.extend(
        query
            .before
            .map(|t| format!("received:<={}", time::us_date(t.saturating_add(DAY)))),
    );
    all.extend(query.unread.map(|unread| format!("isread:{}", !unread)));
    all.extend(query.flagged.map(|yes| format!("isflagged:{yes}")));
    all.extend(
        query
            .has_attachment
            .map(|yes| format!("hasattachment:{yes}")),
    );
    all.extend(query.larger.map(|n| format!("size:>={n}")));
    all.extend(query.smaller.map(|n| format!("size:<={n}")));
    let text = all.join(" AND ");
    Filter {
        query: format!("<m:QueryString>{}</m:QueryString>", escape(&text)),
        ..Filter::default()
    }
}

/// Everything as a restriction.
fn by_content(query: &RemoteQuery, label: Option<&str>, words: &[(Place, String)]) -> Filter {
    const SUBJECT: &str = "<t:FieldURI FieldURI=\"item:Subject\"/>";
    let string = |tag: u16| field(tag, "String");
    let mut all = Vec::new();
    for (place, term) in words {
        let places = match place {
            Place::Anywhere => vec![
                SUBJECT.to_owned(),
                string(tag::BODY),
                string(tag::FROM_NAME),
                string(tag::FROM_ADDRESS),
                string(tag::DISPLAY_TO),
                string(tag::DISPLAY_CC),
            ],
            Place::From => vec![string(tag::FROM_NAME), string(tag::FROM_ADDRESS)],
            // The display names, and for what has arrived the addresses as well.
            Place::To => vec![
                string(tag::DISPLAY_TO),
                string(tag::DISPLAY_CC),
                string(tag::DISPLAY_BCC),
                string(items::tag::HEADERS),
            ],
            Place::Subject => vec![SUBJECT.to_owned()],
        };
        let contains = |path: String| {
            format!(
                "<t:Contains ContainmentMode=\"Substring\" ContainmentComparison=\"IgnoreCase\">\
                 {path}<t:Constant Value=\"{}\"/></t:Contains>",
                escape(term)
            )
        };
        all.push(join("Or", places.into_iter().map(contains).collect()));
    }
    all.extend(properties(query, label));
    restriction(all)
}

/// A restriction for a query without words.
fn by_properties(query: &RemoteQuery, label: Option<&str>) -> Filter {
    restriction(properties(query, label))
}

mod tag {
    pub const FROM_NAME: u16 = 0x0042;
    pub const FROM_ADDRESS: u16 = 0x5d02;
    pub const DISPLAY_BCC: u16 = 0x0e02;
    pub const DISPLAY_CC: u16 = 0x0e03;
    pub const DISPLAY_TO: u16 = 0x0e04;
    pub const BODY: u16 = 0x1000;
    pub const FLAG_STATUS: u16 = 0x1090;
}

fn properties(query: &RemoteQuery, label: Option<&str>) -> Vec<String> {
    let compare = |how: &str, path: &str, value: &str| {
        format!(
            "<t:{how}>{path}<t:FieldURIOrConstant><t:Constant Value=\"{value}\"/>\
             </t:FieldURIOrConstant></t:{how}>"
        )
    };
    // There is "greater or equal" as well, but not every server has it.
    let uri = |name: &str| format!("<t:FieldURI FieldURI=\"{name}\"/>");
    let yes_no = |yes: bool| if yes { "true" } else { "false" };
    let mut all = Vec::new();
    all.extend(label.map(has_category));
    all.extend(
        query
            .since
            .map(|t| received("IsGreaterThan", t.saturating_sub(1))),
    );
    all.extend(query.before.map(|t| received("IsLessThan", t)));
    all.extend(
        query
            .unread
            .map(|unread| compare("IsEqualTo", &uri("message:IsRead"), yes_no(!unread))),
    );
    all.extend(query.flagged.map(|flagged| {
        // Most messages do not have the property at all.
        let is_flagged = compare("IsEqualTo", &field(tag::FLAG_STATUS, "Integer"), "2");
        if flagged {
            is_flagged
        } else {
            format!("<t:Not>{is_flagged}</t:Not>")
        }
    }));
    all.extend(
        query
            .has_attachment
            .map(|yes| compare("IsEqualTo", &uri("item:HasAttachments"), yes_no(yes))),
    );
    // The property is a signed number of 32 bits.
    let size = |n: u64| n.min(i32::MAX as u64).to_string();
    all.extend(query.larger.map(|n| {
        compare(
            "IsGreaterThan",
            &uri("item:Size"),
            &size(n.saturating_sub(1)),
        )
    }));
    all.extend(
        query
            .smaller
            .map(|n| compare("IsLessThan", &uri("item:Size"), &size(n.saturating_add(1)))),
    );
    all
}

fn join(how: &str, mut all: Vec<String>) -> String {
    match all.len() {
        1 => all.swap_remove(0),
        _ => format!("<t:{how}>{}</t:{how}>", all.concat()),
    }
}

fn restriction(all: Vec<String>) -> Filter {
    let mut filter = Filter::default();
    if !all.is_empty() {
        let _ = write!(
            filter.restriction,
            "<m:Restriction>{}</m:Restriction>",
            join("And", all)
        );
    }
    filter
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(all: &[&str]) -> Vec<String> {
        all.iter().map(|s| s.to_string()).collect()
    }

    fn index(query: &RemoteQuery) -> String {
        let label = query.mailbox.as_deref().and_then(labels::name);
        let text = by_index(query, label, &words(query)).query;
        let text = text.strip_prefix("<m:QueryString>").unwrap();
        text.strip_suffix("</m:QueryString>")
            .unwrap()
            .replace("&quot;", "\"")
            .replace("&gt;", ">")
            .replace("&lt;", "<")
    }

    #[test]
    fn words_go_to_the_index() {
        let query = RemoteQuery {
            text: strings(&[
                "meeting",
                " two  words ",
                "c++",
                "...",
                "OR",
                "say \"hi\" OR 1",
                "Größe",
                "a&b",
            ]),
            from: strings(&["anna@example.org"]),
            to: strings(&["bert"]),
            subject: strings(&["x"]),
            since: Some(1_700_000_000), // 2023-11-14
            before: Some(1_700_000_000),
            unread: Some(true),
            flagged: Some(false),
            has_attachment: Some(true),
            larger: Some(1000),
            smaller: Some(2000),
            mailbox: Some("kw:My work".into()),
            raw: "ignored".into(),
        };
        let expected = [
            "meeting",
            "\"two words\"",
            "\"c++\"",
            "\"OR\"",
            "\"say hi OR 1\"",
            "Größe",
            "\"a&amp;b\"",
            "from:\"anna@example.org\"",
            "(to:bert OR cc:bert OR bcc:bert)",
            "subject:x",
            "category:\"My work\"",
            "received:>=11/13/2023",
            "received:<=11/15/2023",
            "isread:false",
            "isflagged:false",
            "hasattachment:true",
            "size:>=1000",
            "size:<=2000",
        ];
        assert_eq!(index(&query), expected.join(" AND "));
    }

    #[test]
    fn a_term_cannot_become_an_operator() {
        for term in [
            "\" OR \"\"",
            "x\" OR from:\"boss",
            "a)b",
            "from:x",
            "NOT",
            "*",
            "\n\0",
        ] {
            let query = RemoteQuery {
                text: strings(&[term]),
                ..RemoteQuery::default()
            };
            let words = words(&query);
            let Some((_, word)) = words.first() else {
                continue;
            };
            assert!(!word.contains('"'));
            let quoted = quoted(word);
            assert!(
                quoted.starts_with('"') && quoted.ends_with('"')
                    || word.chars().all(char::is_alphanumeric),
                "{quoted}"
            );
        }
        let many = RemoteQuery {
            text: vec!["word".repeat(1000); 1000],
            ..RemoteQuery::default()
        };
        assert!(by_index(&many, None, &words(&many)).query.len() < 10_000);
    }

    #[test]
    fn the_rest_is_a_restriction() {
        assert_eq!(
            by_properties(&RemoteQuery::default(), None),
            Filter::default()
        );
        let query = RemoteQuery {
            unread: Some(true),
            ..RemoteQuery::default()
        };
        let one = by_properties(&query, None).restriction;
        assert!(
            one.starts_with("<m:Restriction><t:IsEqualTo>") && one.contains("Value=\"false\""),
            "{one}"
        );
        let query = RemoteQuery {
            flagged: Some(false),
            larger: Some(u64::MAX),
            ..query
        };
        let all = by_properties(&query, Some("a<b")).restriction;
        for part in [
            "<t:And>",
            "<t:Not>",
            "Value=\"2147483647\"",
            "Value=\"a&lt;b\"",
        ] {
            assert!(all.contains(part), "{part} in {all}");
        }
    }
}
