//! Query options (`concepts/query-parameters.md`, `concepts/filter-query-parameter.md`), as strict as
//! the documents allow. The real service ignores some mistakes without a word. Here they fail.

use super::reply::{Refused, refuse};
use pr_types::Timestamp;
use std::cmp::Ordering;

/// The options of a request, decoded.
#[derive(Debug, Clone, Default)]
pub(super) struct Options {
    pub all: Vec<(String, String)>,
}

impl Options {
    pub fn parse(query: &str) -> Result<Self, Refused> {
        let mut all: Vec<(String, String)> = Vec::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let (name, value) = (decode(name)?, decode(value)?);
            if all.iter().any(|(n, _)| *n == name) {
                return refuse(400, "BadRequest", "Query option specified more than once");
            }
            all.push((name, value));
        }
        Ok(Self { all })
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.all
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Everything else is a mistake.
    pub fn only(&self, allowed: &[&str]) -> Result<(), Refused> {
        match self
            .all
            .iter()
            .find(|(n, _)| !allowed.contains(&n.as_str()))
        {
            Some((name, _)) => refuse(
                400,
                "BadRequest",
                &format!("The query option {name} is not supported here"),
            ),
            None => Ok(()),
        }
    }

    pub fn select(&self, known: &[&str]) -> Result<Option<Vec<String>>, Refused> {
        self.get("$select").map(|s| select(s, known)).transpose()
    }

    pub fn number(&self, name: &str, max: usize) -> Result<Option<usize>, Refused> {
        let Some(text) = self.get(name) else {
            return Ok(None);
        };
        match text.parse() {
            Ok(n) if n <= max && (n > 0 || name == "$skip") => Ok(Some(n)),
            _ => refuse(
                400,
                "ErrorInvalidUrlQuery",
                &format!("{name} is out of range"),
            ),
        }
    }
}

pub(super) fn select(list: &str, known: &[&str]) -> Result<Vec<String>, Refused> {
    let names: Vec<String> = list.split(',').map(|n| n.trim().to_owned()).collect();
    match names.iter().find(|n| !known.contains(&n.as_str())) {
        Some(n) => refuse(
            400,
            "RequestBroker--ParseUri",
            &format!("Could not find a property named '{n}'"),
        ),
        None => Ok(names),
    }
}

fn decode(s: &str) -> Result<String, Refused> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'%' => {
                let hex: Vec<u8> = bytes.by_ref().take(2).collect();
                let hex = std::str::from_utf8(&hex).ok().filter(|h| h.len() == 2);
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => out.push(b),
                    None => return refuse(400, "BadRequest", "Malformed percent-encoding"),
                }
            }
            b'+' => out.push(b' '),
            b if b.is_ascii_graphic() => out.push(b),
            _ => return refuse(400, "BadRequest", "Character that has to be encoded"),
        }
    }
    String::from_utf8(out).or_else(|_| refuse(400, "BadRequest", "Not UTF-8"))
}

/// One segment of a path.
pub(super) fn decode_segment(s: &str) -> Result<String, Refused> {
    // A plus sign means itself in a path.
    decode(&s.replace('+', "%2B"))
}

/// `$expand=a($select=x,y),b($filter=…)`
#[derive(Debug, Clone, Default)]
pub(super) struct Expand {
    pub attachments: Option<Vec<String>>,
    pub properties: Vec<String>,
}

pub(super) const ATTACHMENT: &[&str] = &[
    "id",
    "name",
    "contentType",
    "size",
    "isInline",
    "lastModifiedDateTime",
    // `contentId` exists for files only, so it needs the name of the type before it.
    "microsoft.graph.fileAttachment/contentId",
];

impl Expand {
    pub fn parse(text: &str) -> Result<Self, Refused> {
        let mut out = Self::default();
        for item in split_top(text) {
            let (name, inner) = match item.split_once('(') {
                Some((name, rest)) => match rest.strip_suffix(')') {
                    Some(inner) => (name, inner),
                    None => return refuse(400, "BadRequest", "Unbalanced parentheses in $expand"),
                },
                None => (item, ""),
            };
            match name.trim() {
                "attachments" => {
                    let list = match inner.trim() {
                        "" => vec!["*".to_owned()],
                        inner => match inner.strip_prefix("$select=") {
                            Some(list) => select(list, ATTACHMENT)?,
                            None => {
                                return refuse(
                                    400,
                                    "BadRequest",
                                    "Only $select inside of attachments",
                                );
                            }
                        },
                    };
                    out.attachments = Some(list);
                }
                "singleValueExtendedProperties" => {
                    let Some(filter) = inner.trim().strip_prefix("$filter=") else {
                        return refuse(
                            400,
                            "ErrorInvalidProperty",
                            "Extended properties need a filter",
                        );
                    };
                    for one in filter.split(" or ") {
                        let id = one
                            .trim()
                            .strip_prefix("id eq '")
                            .and_then(|r| r.strip_suffix('\''));
                        match id.filter(|id| property_id(id).is_some()) {
                            Some(id) => out.properties.push(id.to_owned()),
                            None => {
                                return refuse(
                                    400,
                                    "ErrorInvalidProperty",
                                    "Not an extended property",
                                );
                            }
                        }
                    }
                }
                _ => return refuse(400, "BadRequest", "This cannot be expanded"),
            }
        }
        Ok(out)
    }
}

/// `String 0x001A` as its type and number.
pub(super) fn property_id(id: &str) -> Option<(&str, u32)> {
    let (kind, tag) = id.split_once(' ')?;
    let known = [
        "String",
        "Integer",
        "Long",
        "Boolean",
        "Binary",
        "SystemTime",
        "Short",
    ];
    let tag = u32::from_str_radix(
        tag.strip_prefix("0x").or_else(|| tag.strip_prefix("0X"))?,
        16,
    )
    .ok()?;
    (known.contains(&kind) && tag <= 0xFFFF).then_some((kind, tag))
}

/// Splits at commas that are not inside of parentheses or quotes.
fn split_top(text: &str) -> Vec<&str> {
    let (mut depth, mut quoted, mut start) = (0, false, 0);
    let mut out = Vec::new();
    for (i, c) in text.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Value {
    Null,
    Bool(bool),
    Text(String),
    Time(Timestamp),
    Number(i64),
    List(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Expr {
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Compare(String, Op, Value),
    /// `path/any(x:x eq 'value')`
    Any(String, String),
    /// `singleValueExtendedProperties/any(ep:ep/id eq 'id' and ep/value eq 'value')`
    Property(String, Op, String),
    Contains(String, String),
    StartsWith(String, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

impl Op {
    fn holds(self, o: Option<Ordering>) -> bool {
        match (self, o) {
            (Self::Eq, o) => o == Some(Ordering::Equal),
            (Self::Ne, o) => o != Some(Ordering::Equal),
            (Self::Gt, o) => o == Some(Ordering::Greater),
            (Self::Ge, o) => matches!(o, Some(Ordering::Greater | Ordering::Equal)),
            (Self::Lt, o) => o == Some(Ordering::Less),
            (Self::Le, o) => matches!(o, Some(Ordering::Less | Ordering::Equal)),
        }
    }
}

/// What can be filtered, and of which type it is.
const FILTERABLE: &[(&str, &str)] = &[
    ("receivedDateTime", "time"),
    ("sentDateTime", "time"),
    ("lastModifiedDateTime", "time"),
    ("createdDateTime", "time"),
    ("isRead", "bool"),
    ("isDraft", "bool"),
    ("hasAttachments", "bool"),
    ("subject", "text"),
    ("importance", "text"),
    ("conversationId", "text"),
    ("internetMessageId", "text"),
    ("from/emailAddress/address", "text"),
    ("sender/emailAddress/address", "text"),
    ("flag/flagStatus", "text"),
    ("categories", "list"),
];

pub(super) fn filter(text: &str) -> Result<Expr, Refused> {
    let tokens = tokens(text)?;
    let mut at = Parser {
        tokens: &tokens,
        at: 0,
    };
    let expr = at.or()?;
    if at.at == tokens.len() {
        Ok(expr)
    } else {
        refuse(400, "BadRequest", "Syntax error in $filter")
    }
}

fn tokens(text: &str) -> Result<Vec<String>, Refused> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if "(),:".contains(c) {
            chars.next();
            out.push(c.to_string());
        } else if c == '\'' {
            chars.next();
            let mut s = String::from("'");
            loop {
                match chars.next() {
                    Some('\'') if chars.peek() == Some(&'\'') => {
                        chars.next();
                        s.push('\'');
                    }
                    Some('\'') => break,
                    Some(c) => s.push(c),
                    None => return refuse(400, "BadRequest", "Unterminated string in $filter"),
                }
            }
            out.push(s);
        } else {
            let mut s = String::new();
            while let Some(&c) = chars.peek() {
                // A date contains colons, `any(x:…)` one after a name.
                let time = s.contains('T') && s.as_bytes()[0].is_ascii_digit();
                if c.is_whitespace() || "(),'".contains(c) || c == ':' && !time {
                    break;
                }
                s.push(c);
                chars.next();
            }
            out.push(s);
        }
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: &'a [String],
    at: usize,
}

impl Parser<'_> {
    fn next(&mut self) -> Result<&str, Refused> {
        self.at += 1;
        match self.tokens.get(self.at - 1) {
            Some(t) => Ok(t),
            None => refuse(400, "BadRequest", "$filter ends too early"),
        }
    }
    fn is(&mut self, word: &str) -> bool {
        let is = self.tokens.get(self.at).is_some_and(|t| t == word);
        self.at += usize::from(is);
        is
    }
    fn expect(&mut self, word: &str) -> Result<(), Refused> {
        if self.is(word) {
            Ok(())
        } else {
            refuse(400, "BadRequest", &format!("{word} expected in $filter"))
        }
    }
    fn text(&mut self) -> Result<String, Refused> {
        match self.next()?.strip_prefix('\'') {
            Some(s) => Ok(s.to_owned()),
            None => refuse(400, "BadRequest", "String expected in $filter"),
        }
    }

    fn or(&mut self) -> Result<Expr, Refused> {
        let mut left = self.and()?;
        while self.is("or") {
            left = Expr::Or(Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }
    fn and(&mut self) -> Result<Expr, Refused> {
        let mut left = self.not()?;
        while self.is("and") {
            left = Expr::And(Box::new(left), Box::new(self.not()?));
        }
        Ok(left)
    }
    fn not(&mut self) -> Result<Expr, Refused> {
        if self.is("not") {
            Ok(Expr::Not(Box::new(self.primary()?)))
        } else {
            self.primary()
        }
    }

    fn primary(&mut self) -> Result<Expr, Refused> {
        if self.is("(") {
            let inner = self.or()?;
            self.expect(")")?;
            return Ok(inner);
        }
        let path = self.next()?.to_owned();
        if path == "contains" || path == "startswith" {
            self.expect("(")?;
            let on = self.next()?.to_owned();
            kind(&on)?;
            self.expect(",")?;
            let what = self.text()?;
            self.expect(")")?;
            return Ok(if path == "contains" {
                Expr::Contains(on, what)
            } else {
                Expr::StartsWith(on, what)
            });
        }
        if let Some(on) = path.strip_suffix("/any") {
            return self.any(on);
        }
        let op = self.op()?;
        let value = self.next()?.to_owned();
        let time = |s: &str| crate::time::parse(s).map(Value::Time);
        let value = match kind(&path)? {
            _ if value == "null" => Some(Value::Null),
            "time" => time(&value),
            "bool" => value.parse().ok().map(Value::Bool),
            "text" => value.strip_prefix('\'').map(|s| Value::Text(s.to_owned())),
            _ => None,
        };
        match value {
            Some(value) => Ok(Expr::Compare(path, op, value)),
            None => refuse(
                400,
                "BadRequest",
                "Operands of incompatible types in $filter",
            ),
        }
    }

    fn any(&mut self, on: &str) -> Result<Expr, Refused> {
        self.expect("(")?;
        let var = self.next()?.to_owned();
        self.expect(":")?;
        let expr = match on {
            "categories" => {
                self.expect(&var)?;
                self.expect("eq")?;
                Expr::Any(on.to_owned(), self.text()?)
            }
            "singleValueExtendedProperties" => {
                self.expect(&format!("{var}/id"))?;
                self.expect("eq")?;
                let id = self.text()?;
                if property_id(&id).is_none() {
                    return refuse(400, "ErrorInvalidProperty", "Not an extended property");
                }
                self.expect("and")?;
                self.expect(&format!("{var}/value"))?;
                let op = self.op()?;
                Expr::Property(id, op, self.text()?)
            }
            _ => return refuse(400, "ErrorInvalidUrlQueryFilter", "any does not work here"),
        };
        self.expect(")")?;
        Ok(expr)
    }

    fn op(&mut self) -> Result<Op, Refused> {
        Ok(match self.next()? {
            "eq" => Op::Eq,
            "ne" => Op::Ne,
            "gt" => Op::Gt,
            "ge" => Op::Ge,
            "lt" => Op::Lt,
            "le" => Op::Le,
            _ => return refuse(400, "BadRequest", "Operator expected in $filter"),
        })
    }
}

fn kind(path: &str) -> Result<&'static str, Refused> {
    match FILTERABLE.iter().find(|(p, _)| *p == path) {
        Some((_, kind)) => Ok(kind),
        None => refuse(
            400,
            "ErrorInvalidUrlQueryFilter",
            &format!("The property '{path}' does not support filtering"),
        ),
    }
}

impl Expr {
    /// The properties in the order in which they appear.
    pub fn paths(&self) -> Vec<&str> {
        match self {
            Self::And(a, b) | Self::Or(a, b) => [a.paths(), b.paths()].concat(),
            Self::Not(a) => a.paths(),
            Self::Compare(p, ..)
            | Self::Any(p, _)
            | Self::Contains(p, _)
            | Self::StartsWith(p, _) => vec![p],
            Self::Property(..) => vec!["singleValueExtendedProperties"],
        }
    }

    /// Limits for the date of arrival that must hold: from, and up to but not including.
    pub fn received(&self) -> (Timestamp, Timestamp) {
        let all = (Timestamp::MIN, Timestamp::MAX);
        match self {
            Self::And(a, b) => {
                let (a, b) = (a.received(), b.received());
                (a.0.max(b.0), a.1.min(b.1))
            }
            Self::Compare(p, op, Value::Time(t)) if p == "receivedDateTime" => match op {
                Op::Eq => (*t, t + 1),
                Op::Gt => (t + 1, all.1),
                Op::Ge => (*t, all.1),
                Op::Lt => (all.0, *t),
                Op::Le => (all.0, t + 1),
                Op::Ne => all,
            },
            _ => all,
        }
    }

    pub fn holds(&self, of: &dyn Fn(&str) -> Value) -> bool {
        let text = |p: &str| match of(p) {
            Value::Text(t) => t.to_lowercase(),
            _ => String::new(),
        };
        match self {
            Self::And(a, b) => a.holds(of) && b.holds(of),
            Self::Or(a, b) => a.holds(of) || b.holds(of),
            Self::Not(a) => !a.holds(of),
            Self::Compare(p, op, v) => op.holds(match (of(p), v) {
                (Value::Text(a), Value::Text(b)) => Some(a.to_lowercase().cmp(&b.to_lowercase())),
                (Value::Time(a), Value::Time(b)) => Some(a.cmp(b)),
                (Value::Number(a), Value::Number(b)) => Some(a.cmp(b)),
                (a, b) => (a == *b).then_some(Ordering::Equal),
            }),
            Self::Any(p, v) => {
                matches!(of(p), Value::List(l) if l.iter().any(|e| e.eq_ignore_ascii_case(v)))
            }
            Self::Contains(p, v) => text(p).contains(&v.to_lowercase()),
            Self::StartsWith(p, v) => text(p).starts_with(&v.to_lowercase()),
            Self::Property(id, op, v) => op.holds(match of(id) {
                Value::Text(a) => Some(a.cmp(v)),
                Value::Number(a) => v.parse().ok().map(|b: i64| a.cmp(&b)),
                _ => None,
            }),
        }
    }
}

/// `receivedDateTime desc` and the like.
pub(super) fn order(text: &str) -> Result<Vec<(String, bool)>, Refused> {
    let mut out = Vec::new();
    for one in text.split(',') {
        let mut words = one.split_whitespace();
        let path = words.next().unwrap_or_default();
        kind(path)?;
        let desc = match words.next() {
            None | Some("asc") => false,
            Some("desc") => true,
            _ => return refuse(400, "BadRequest", "Syntax error in $orderby"),
        };
        out.push((path.to_owned(), desc));
    }
    Ok(out)
}

/// The rules of `api-reference/v1.0/api/user-list-messages.md` about using both.
pub(super) fn compatible(filter: &Expr, order: &[(String, bool)]) -> Result<(), Refused> {
    let mut used = filter.paths();
    let mut seen = Vec::new();
    used.retain(|p| {
        !seen.contains(p) && {
            seen.push(p);
            true
        }
    });
    if order.iter().zip(&used).all(|((o, _), u)| o == u) && order.len() <= used.len() {
        return Ok(());
    }
    refuse(
        400,
        "InefficientFilter",
        "The restriction or sort order is too complex for this operation.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(text: &str) -> bool {
        filter(text).unwrap().holds(&|p| match p {
            "isRead" => Value::Bool(false),
            "receivedDateTime" => Value::Time(1000),
            "subject" => Value::Text("It's (a) test".into()),
            "categories" => Value::List(vec!["Red".into(), "a, b".into()]),
            "Integer 0x0E08" => Value::Number(500),
            _ => Value::Null,
        })
    }

    #[test]
    fn filters() {
        assert!(eval("isRead eq false"));
        assert!(eval(
            "receivedDateTime lt 1970-01-01T00:16:41Z and (isRead eq true or subject eq 'it''s (a) test')"
        ));
        assert!(!eval("not (isRead eq false)"));
        assert!(eval("categories/any(c:c eq 'a, b')"));
        assert!(eval(
            "singleValueExtendedProperties/any(ep:ep/id eq 'Integer 0x0E08' and ep/value gt '499')"
        ));
        assert!(eval(
            "startswith(subject,'It') and contains(subject,'TEST')"
        ));
        for bad in [
            "",
            "isRead eq 'false'",
            "receivedDateTime lt '1970-01-01T00:16:41Z'",
            "id eq 'x'",
            "isRead eq false)",
            "isRead",
            "subject eq 'x",
        ] {
            assert!(filter(bad).is_err(), "{bad}");
        }
        let both = filter(
            "receivedDateTime ge 1970-01-01T00:00:10Z and receivedDateTime lt 1970-01-01T00:00:20Z",
        );
        assert_eq!(both.unwrap().received(), (10, 20));
    }

    #[test]
    fn sorting_needs_the_same_properties_in_the_filter() {
        let check = |f: &str, o: &str| compatible(&filter(f).unwrap(), &order(o).unwrap()).is_ok();
        assert!(check(
            "receivedDateTime ge 1970-01-01T00:00:10Z and isRead eq false",
            "receivedDateTime desc"
        ));
        assert!(!check(
            "isRead eq false and receivedDateTime ge 1970-01-01T00:00:10Z",
            "receivedDateTime desc"
        ));
        assert!(!check("isRead eq false", "receivedDateTime desc"));
    }

    #[test]
    fn expansions() {
        let e = Expand::parse(
            "singleValueExtendedProperties($filter=id eq 'Integer 0x0E08' or id eq 'String 0x001A'),\
             attachments($select=id,microsoft.graph.fileAttachment/contentId)",
        )
        .unwrap();
        assert_eq!(e.properties, ["Integer 0x0E08", "String 0x001A"]);
        assert_eq!(e.attachments.unwrap().len(), 2);
        for bad in [
            "attachments($select=contentId)",
            "attachments($select=contentBytes)",
            "body",
            "attachments(",
        ] {
            assert!(Expand::parse(bad).is_err(), "{bad}");
        }
    }
}
