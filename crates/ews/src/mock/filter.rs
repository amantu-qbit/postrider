//! What a client looks for: restrictions, which look at properties, and query strings, which ask the
//! index of texts.

use super::render;
use super::reply::{Refused, refuse};
use super::state::Item;
use super::time::{self, Millis};
use super::xml::Node;

/// The value of a property of an item.
enum Value {
    Text(String),
    Texts(Vec<String>),
    Number(i64),
    Truth(bool),
    Time(Millis),
}

const HOUR: Millis = 3_600_000;

/// The property that a path names. `Ok(None)` if this item does not have it.
fn property(item: &Item, path: &Node) -> Result<Option<Value>, Refused> {
    let headers = &item.message.headers;
    let text = |text: &str| Some(Value::Text(text.to_owned()));
    if let Some(tag) = render::tag(path) {
        let value = render::extended(item, tag);
        return Ok(match path.attribute("PropertyType") {
            Some("Integer" | "Long") => value.and_then(|v| v.parse().ok()).map(Value::Number),
            Some("Boolean") => value.map(|v| Value::Truth(v == "true")),
            Some("SystemTime") => value.and_then(|v| time::parse(&v)).map(Value::Time),
            Some("String") => value.map(Value::Text),
            _ => {
                return refuse(
                    "ErrorUnsupportedPathForQuery",
                    "This property cannot be used in a restriction.",
                );
            }
        });
    }
    Ok(match path.attribute("FieldURI").unwrap_or_default() {
        "item:Subject" => text(&headers.subject),
        "item:ItemClass" => text(&item.class),
        "item:Body" => text(&item.message.as_text()),
        "item:Categories" => Some(Value::Texts(item.categories.clone())),
        "item:DateTimeReceived" => Some(Value::Time(item.received)),
        "item:DateTimeCreated" => Some(Value::Time(item.created)),
        "item:DateTimeSent" => item.message.sent.map(Value::Time),
        "item:Size" => i64::try_from(item.raw.len() + 500).ok().map(Value::Number),
        "item:HasAttachments" => Some(Value::Truth(item.message.has_files())),
        "item:IsDraft" => Some(Value::Truth(item.draft)),
        "message:IsRead" => Some(Value::Truth(item.read)),
        "message:InternetMessageId" => headers
            .message_id
            .as_ref()
            .and_then(|id| text(&format!("<{id}>"))),
        _ => {
            return refuse(
                "ErrorUnsupportedPathForQuery",
                "This property cannot be used in a restriction.",
            );
        }
    })
}

/// Whether an item meets all of these conditions.
pub(super) fn restriction(item: &Item, conditions: &[Node]) -> Result<bool, Refused> {
    for condition in conditions {
        if !meets(item, condition)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn meets(item: &Item, condition: &Node) -> Result<bool, Refused> {
    let operands = &condition.children;
    let kind = condition.local();
    match kind {
        "And" => return restriction(item, operands),
        "Or" => {
            for operand in operands {
                if meets(item, operand)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        "Not" => return Ok(!restriction(item, operands)?),
        _ => {}
    }
    let Some(path) = operands.first() else {
        return Ok(false);
    };
    let property = property(item, path)?;
    let constant = operands.last().and_then(|node| match node.local() {
        "Constant" => node.attribute("Value"),
        _ => node.child("Constant")?.attribute("Value"),
    });
    if kind == "Exists" {
        return Ok(property.is_some());
    }
    let Some(constant) = constant else {
        return refuse(
            "ErrorInvalidRestriction",
            "Two properties cannot be compared here.",
        );
    };
    let Some(property) = property else {
        return Ok(false);
    };
    if kind == "Contains" {
        let texts = match property {
            Value::Text(text) => vec![text],
            Value::Texts(texts) => texts,
            _ => {
                return refuse(
                    "ErrorContainsFilterWrongType",
                    "Only text can contain something.",
                );
            }
        };
        let exact = condition
            .attribute("ContainmentComparison")
            .is_none_or(|how| how == "Exact");
        let fold = |text: &str| {
            if exact {
                text.to_owned()
            } else {
                text.to_lowercase()
            }
        };
        let wanted = fold(constant);
        return Ok(texts.iter().map(|text| fold(text)).any(|text| {
            match condition.attribute("ContainmentMode") {
                Some("Substring") => text.contains(&wanted),
                Some("Prefixed") => text.starts_with(&wanted),
                Some("PrefixOnWords") => text
                    .split_whitespace()
                    .any(|word| word.starts_with(&wanted)),
                _ => text == wanted,
            }
        }));
    }
    let wrong = || {
        Refused::new(
            "ErrorUnsupportedTypeForConversion",
            "The constant is not of the type of the property.",
        )
    };
    let compare = |how: std::cmp::Ordering| match kind {
        "IsEqualTo" => how.is_eq(),
        "IsNotEqualTo" => how.is_ne(),
        "IsGreaterThan" => how.is_gt(),
        "IsGreaterThanOrEqualTo" => how.is_ge(),
        "IsLessThan" => how.is_lt(),
        _ => how.is_le(),
    };
    Ok(match property {
        Value::Text(text) => compare(text.to_lowercase().cmp(&constant.to_lowercase())),
        Value::Texts(texts) => texts
            .iter()
            .any(|text| compare(text.to_lowercase().cmp(&constant.to_lowercase()))),
        Value::Number(n) => compare(n.cmp(&constant.parse().map_err(|_| wrong())?)),
        Value::Truth(yes) => match constant {
            "true" | "1" => compare(yes.cmp(&true)),
            "false" | "0" => compare(yes.cmp(&false)),
            _ => return Err(wrong()),
        },
        Value::Time(at) => compare(at.cmp(&time::parse(constant).ok_or_else(wrong)?)),
    })
}

/// A query string in the language of Exchange, as far as it is needed here.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Query {
    All(Vec<Query>),
    Any(Vec<Query>),
    /// A property if one is named, how to compare, the value, and whether it was in quotes.
    Term {
        key: Option<String>,
        how: String,
        value: String,
        quoted: bool,
    },
}

impl Query {
    pub fn read(text: &str) -> Result<Self, Refused> {
        let mut rest = text;
        let query = Self::any(&mut rest)?;
        if rest.trim().is_empty() {
            return Ok(query);
        }
        refuse(
            "ErrorInvalidArgument",
            "The query string cannot be understood.",
        )
    }

    fn word(rest: &mut &str, word: &str) -> bool {
        let trimmed = rest.trim_start();
        match trimmed.strip_prefix(word) {
            Some(after) if after.starts_with([' ', '(']) => {
                *rest = after;
                true
            }
            _ => false,
        }
    }

    fn any(rest: &mut &str) -> Result<Self, Refused> {
        let mut all = vec![Self::all(rest)?];
        while Self::word(rest, "OR") {
            all.push(Self::all(rest)?);
        }
        Ok(if all.len() == 1 {
            all.remove(0)
        } else {
            Self::Any(all)
        })
    }

    fn all(rest: &mut &str) -> Result<Self, Refused> {
        let mut all = vec![Self::one(rest)?];
        while Self::word(rest, "AND") {
            all.push(Self::one(rest)?);
        }
        Ok(if all.len() == 1 {
            all.remove(0)
        } else {
            Self::All(all)
        })
    }

    fn one(rest: &mut &str) -> Result<Self, Refused> {
        *rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix('(') {
            *rest = after;
            let query = Self::any(rest)?;
            *rest = rest.trim_start().strip_prefix(')').ok_or_else(|| {
                Refused::new(
                    "ErrorInvalidArgument",
                    "A bracket is missing in the query string.",
                )
            })?;
            return Ok(query);
        }
        let mut key = None;
        if let Some((name, after)) = rest.split_once(':')
            && !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_lowercase())
        {
            key = Some(name.to_owned());
            *rest = after;
        }
        let how = [">=", "<=", ">", "<"]
            .into_iter()
            .find(|how| rest.starts_with(how))
            .unwrap_or_default();
        *rest = &rest[how.len()..];
        let (value, quoted) = match rest.strip_prefix('"') {
            Some(after) => {
                let (value, after) = after.split_once('"').ok_or_else(|| {
                    Refused::new("ErrorInvalidArgument", "A quotation mark is missing.")
                })?;
                *rest = after;
                (value, true)
            }
            None => {
                let end = rest.find([' ', ')', '(', '"']).unwrap_or(rest.len());
                let (value, after) = rest.split_at(end);
                *rest = after;
                (value, false)
            }
        };
        if value.is_empty() {
            return refuse(
                "ErrorInvalidArgument",
                "The query string cannot be understood.",
            );
        }
        Ok(Self::Term {
            key,
            how: how.to_owned(),
            value: value.to_owned(),
            quoted,
        })
    }

    /// Whether an item matches. `zone` is where the server is, in hours ahead of UTC.
    pub fn matches(&self, item: &Item, zone: i64) -> Result<bool, Refused> {
        let (key, how, value, quoted) = match self {
            Self::All(all) => {
                for query in all {
                    if !query.matches(item, zone)? {
                        return Ok(false);
                    }
                }
                return Ok(true);
            }
            Self::Any(all) => {
                for query in all {
                    if query.matches(item, zone)? {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            Self::Term {
                key,
                how,
                value,
                quoted,
            } => (key.as_deref(), how.as_str(), value, *quoted),
        };
        let headers = &item.message.headers;
        let people = |all: &[pr_types::Address]| {
            all.iter()
                .map(|a| format!("{} {}", a.name.as_deref().unwrap_or_default(), a.email))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let has = |text: &str| contains(text, value, quoted);
        let truth = |is: bool| Ok(value == if is { "true" } else { "false" });
        let compare = |of: i64, n: i64| match how {
            ">=" => of >= n,
            "<=" => of <= n,
            ">" => of > n,
            "<" => of < n,
            _ => of == n,
        };
        match key {
            None => {
                let files: Vec<&str> = item
                    .message
                    .attachments
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect();
                let all = [
                    headers.subject.clone(),
                    item.message.as_text(),
                    people(&headers.from),
                    people(&headers.to),
                    people(&headers.cc),
                    people(&headers.bcc),
                    files.join(" "),
                ];
                Ok(all.iter().any(|text| has(text)))
            }
            Some("from") => Ok(has(&people(&headers.from))),
            Some("to") => Ok(has(&people(&headers.to))),
            Some("cc") => Ok(has(&people(&headers.cc))),
            Some("bcc") => Ok(has(&people(&headers.bcc))),
            Some("subject") => Ok(has(&headers.subject)),
            Some("category") => Ok(item
                .categories
                .iter()
                .any(|c| c.eq_ignore_ascii_case(value))),
            Some("isread") => truth(item.read),
            Some("isflagged") => truth(item.flag == "Flagged"),
            Some("hasattachment") => truth(item.message.has_files()),
            Some("size") => match value.parse() {
                Ok(n) => Ok(compare(item.raw.len() as i64 + 500, n)),
                Err(_) => refuse("ErrorInvalidArgument", "This is not a size."),
            },
            Some("received") => {
                let mut parts = value.split('/').map(|part| part.parse::<i64>().ok());
                let (Some(Some(month)), Some(Some(day)), Some(Some(year))) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    return refuse(
                        "ErrorInvalidArgument",
                        "This is not a date in the language of the request.",
                    );
                };
                // Days as people at the server have them, without a time.
                let number = |date: &str| date.replace('-', "").parse::<i64>().unwrap_or_default();
                let of = time::format(item.received + zone * HOUR);
                Ok(compare(
                    number(&of[..10]),
                    year * 10_000 + month * 100 + day,
                ))
            }
            Some(_) => refuse(
                "ErrorInvalidArgument",
                "The index does not know this property.",
            ),
        }
    }
}

/// Whether the words of the wanted text are in the text, one after the other. The last may be the
/// beginning of a longer one if it was not in quotes.
fn contains(text: &str, wanted: &str, quoted: bool) -> bool {
    let words = |text: &str| -> Vec<String> {
        let lower = text.to_lowercase();
        lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let (text, wanted) = (words(text), words(wanted));
    let Some((last, before)) = wanted.split_last() else {
        return false;
    };
    text.windows(wanted.len()).any(|here| {
        here[..before.len()] == *before
            && here.last().is_some_and(|word| {
                if quoted {
                    word == last
                } else {
                    word.starts_with(last)
                }
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_strings() {
        let term = |key: Option<&str>, how: &str, value: &str, quoted| Query::Term {
            key: key.map(str::to_owned),
            how: how.into(),
            value: value.into(),
            quoted,
        };
        let query = Query::read("a AND \"b OR c\" AND (to:d OR cc:\"e f\") AND size:>=10").unwrap();
        let any = Query::Any(vec![
            term(Some("to"), "", "d", false),
            term(Some("cc"), "", "e f", true),
        ]);
        let expected = vec![
            term(None, "", "a", false),
            term(None, "", "b OR c", true),
            any,
            term(Some("size"), ">=", "10", false),
        ];
        assert_eq!(query, Query::All(expected));
        for bad in ["", "a AND", "(a", "\"a", "a)", "a b"] {
            assert!(Query::read(bad).is_err(), "{bad}");
        }
        assert!(
            contains("Grüße aus Berlin", "ber", false)
                && !contains("Grüße aus Berlin", "ber", true)
        );
        assert!(
            contains("Grüße aus Berlin", "aus berlin", true)
                && !contains("Grüße aus Berlin", "grüße berlin", true)
        );
    }
}
