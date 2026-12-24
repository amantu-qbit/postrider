//! What the account's own server says about the sender (RFC 8601).
//!
//! Anyone can put an `Authentication-Results` line into a message. Servers add theirs at the top,
//! so the topmost line with the id of the account's server is the one to believe.

use crate::charset::truncate_str;
use crate::headers::address::unicode_domain;
use pr_types::MessageHeaders;
use pr_types::api::AuthVerdict;
use std::collections::{HashMap, HashSet};
use std::iter::Peekable;
use std::str::Chars;

/// Longest line whose results are read.
const MAX_LINE: usize = 64 << 10;
/// One for each check and, where a message has many, for each signature.
const MAX_LINES: usize = 50;

/// Whose lines count for an account.
///
/// Which one it is for a large provider, only the caller knows. For other servers it has to be
/// learned with [`learn_auth_server`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthServer {
    /// Lines with this id.
    Id(String),
    /// Lines with an id in this domain, for providers whose servers each use their own name.
    Domain(String),
    /// Lines with one of these ids. iCloud writes a line for each check, and each check has an id of
    /// its own. All of them are read together, up to the first line of somebody else.
    Several(Vec<String>),
    /// Lines without an id. Only for the servers of Microsoft, which leave it out.
    WithoutId,
}

impl AuthServer {
    fn matches(&self, id: Option<&str>) -> bool {
        match (self, id) {
            (Self::Id(own), Some(id)) => own.eq_ignore_ascii_case(id),
            (Self::Domain(domain), Some(id)) => {
                is_in_domain(&id.to_ascii_lowercase(), &domain.to_ascii_lowercase())
            }
            (Self::Several(ids), Some(id)) => ids.iter().any(|i| i.eq_ignore_ascii_case(id)),
            (Self::WithoutId, None) => true,
            _ => false,
        }
    }
}

/// For storing it. [`FromStr`](std::str::FromStr) reads it back.
impl std::fmt::Display for AuthServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => write!(f, "id {id}"),
            Self::Domain(domain) => write!(f, "domain {domain}"),
            Self::Several(ids) => write!(f, "several {}", ids.join(" ")),
            Self::WithoutId => f.write_str("without id"),
        }
    }
}

impl std::str::FromStr for AuthServer {
    type Err = pr_types::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.split_once(' ') {
            Some(("id", id)) if !id.is_empty() => Ok(Self::Id(id.to_owned())),
            Some(("domain", domain)) if !domain.is_empty() => Ok(Self::Domain(domain.to_owned())),
            Some(("several", ids)) if !ids.trim().is_empty() => {
                let ids = ids.split_whitespace().map(str::to_owned);
                Ok(Self::Several(ids.collect()))
            }
            Some(("without", "id")) => Ok(Self::WithoutId),
            _ => Err(pr_types::Error::new(
                pr_types::ErrorKind::Internal,
                "Not the name of a server that checks senders.",
            )),
        }
    }
}

fn is_in_domain(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|h| h.ends_with('.'))
}

/// The id of the server that wrote a line. `None` if there is none, as with Microsoft.
pub fn auth_server_id(line: &str) -> Option<String> {
    let first = Statements::new(truncate_str(line, MAX_LINE)).next()?;
    // `spf=pass` in the first place means that there is no id.
    first.into_iter().next().filter(|word| !word.contains('='))
}

/// Finds out whose lines count, from messages in the inbox: the id of the topmost line of each
/// (`None` if it has no line) and the domain of its sender.
///
/// An id is accepted if it heads at least nine of ten messages, over at least 20 messages from 5
/// domains, so that nobody can introduce one by sending mail. The same holds for a domain that all
/// the ids are in.
///
/// This is for accounts whose server is not known by name. `is_provider` tells whether an id, in
/// lower case, belongs to a provider that is. Those are never learned: elsewhere they only show that
/// the mail is forwarded from there, and whoever writes to this account directly could put the same
/// line on top.
pub fn learn_auth_server<'a>(
    messages: impl IntoIterator<Item = (Option<&'a str>, &'a str)>,
    is_provider: impl Fn(&str) -> bool,
) -> Option<AuthServer> {
    let mut total = 0usize;
    let mut found: HashMap<AuthKey, (usize, HashSet<String>)> = HashMap::new();
    for (id, sender) in messages {
        total += 1;
        let id = id.map(str::to_ascii_lowercase);
        let Some(id) = id.filter(|id| !id.is_empty() && !is_provider(id)) else {
            continue;
        };
        let parent = id
            .split_once('.')
            .map(|(_, d)| d.to_owned())
            .filter(|d| is_one_owner(d));
        for key in [Some(AuthKey::Id(id)), parent.map(AuthKey::Domain)]
            .into_iter()
            .flatten()
        {
            let entry = found.entry(key).or_default();
            entry.0 += 1;
            if entry.1.len() < 5 {
                entry.1.insert(sender.to_ascii_lowercase());
            }
        }
    }
    let mut good: Vec<AuthKey> = found
        .into_iter()
        .filter(|(_, (n, senders))| {
            total >= 20 && senders.len() >= 5 && n.saturating_mul(10) >= total.saturating_mul(9)
        })
        .map(|(key, _)| key)
        .collect();
    // The exact id if there is one.
    good.sort();
    good.into_iter().next().map(|key| match key {
        AuthKey::Id(id) => AuthServer::Id(id),
        AuthKey::Domain(domain) => AuthServer::Domain(domain),
    })
}

/// Not for `co.uk` and the like, where everybody can have a name.
fn is_one_owner(domain: &str) -> bool {
    const REGISTRIES: &[&str] = &[
        "ac", "asso", "co", "com", "edu", "firm", "gen", "go", "gob", "gov", "gv", "ind", "ltd",
        "me", "mil", "ne", "net", "nom", "or", "org", "plc", "sch",
    ];
    match domain.split('.').collect::<Vec<_>>()[..] {
        [] | [_] => false,
        [second, top] => top.len() != 2 || !REGISTRIES.contains(&second),
        _ => true,
    }
}

#[derive(PartialEq, Eq, Hash, PartialOrd, Ord)]
enum AuthKey {
    Id(String),
    Domain(String),
}

/// What the server concluded. Everything is `None` if it is not known whose lines count, or the
/// server wrote none: that means "not checked".
///
/// `dmarc` is about the address in `From` that the user sees. It is `Some(false)` if the server
/// checked the domain of somebody else, or `From` names people in several domains, of which nobody
/// can say who wrote the message.
pub fn auth_verdict(headers: &MessageHeaders, server: Option<&AuthServer>) -> AuthVerdict {
    let mut out = AuthVerdict::default();
    let Some(server) = server else { return out };
    let is_own = |line: &&String| server.matches(auth_server_id(line).as_deref());
    let lines = headers.authentication_results.iter();
    let own = lines.skip_while(|line| !is_own(line)).take_while(is_own);
    // Whoever writes one line for all checks writes no second one: the next with the same id came
    // with the message, and not every server removes those, as it should.
    let one_for_each_check = matches!(server, AuthServer::Several(_));
    let own = own.take(if one_for_each_check { MAX_LINES } else { 1 });
    let results: Vec<Outcome> = own.flat_map(|line| outcomes(line)).collect();

    let from: HashSet<String> = headers
        .from
        .iter()
        .filter_map(|a| domain_of(&a.email))
        .collect();
    let mut from = from.iter().map(String::as_str);
    let (sender, is_only_one) = (from.next(), from.next().is_none());

    out.spf = failure_counts(&results, "spf", &["fail", "softfail"]);
    let spf = results
        .iter()
        .find(|r| r.method == "spf" && r.result == "pass")
        .filter(|_| out.spf == Some(true));
    out.mailed_by = spf.and_then(|r| r.domain("smtp.mailfrom").or_else(|| r.domain("smtp.helo")));

    // One is enough, since a message can have several signatures.
    let signed = results
        .iter()
        .filter(|r| r.method == "dkim" && r.result == "pass");
    out.dkim = if signed.clone().next().is_some() {
        Some(true)
    } else {
        failure_counts(&results, "dkim", &["fail", "policy", "permerror"])
    };
    let signers: Vec<String> = signed
        .filter_map(|r| r.domain("header.d").or_else(|| r.domain("header.i")))
        .collect();
    let is_aligned = |d: &&String| sender.is_some_and(|s| is_in_domain(s, d) || is_in_domain(d, s));
    out.signed_by = signers.iter().find(is_aligned).or(signers.first()).cloned();

    out.dmarc = if is_only_one {
        dmarc(&results, sender)
    } else {
        Some(false)
    };
    out
}

/// Whether the address in `From` was confirmed. `sender` is its domain.
fn dmarc(results: &[Outcome], sender: Option<&str>) -> Option<bool> {
    // Some servers name the domain that has the policy, which can be a parent of the one in `From`.
    let is_sender = |checked: &str| {
        sender.is_some_and(|s| s == checked || is_one_owner(checked) && is_in_domain(s, checked))
    };
    let passed = |r: &Outcome| {
        let mut checked = r.values("header.from").map(domain_of).peekable();
        if checked.peek().is_none() {
            return sender.is_some();
        }
        checked.all(|c| c.is_some_and(|c| is_sender(&c)))
    };
    let verdicts = results.iter().filter(|r| r.method == "dmarc").map(|r| {
        match r.result.as_str() {
            // Microsoft: the domain publishes no policy, but would pass if it did.
            "pass" | "bestguesspass" => Some(passed(r)),
            "fail" => Some(false),
            // `none` or `temperror`: no conclusion.
            _ => None,
        }
    });
    let verdicts: Vec<Option<bool>> = verdicts.collect();
    // There is one, or somebody has managed to add another.
    if verdicts.contains(&Some(false)) {
        return Some(false);
    }
    (!verdicts.is_empty() && !verdicts.contains(&None)).then_some(true)
}

/// For methods that have one result. If there are several nevertheless, whoever wrote the message
/// may have managed to add one, and a failure counts. Anything else, such as `none` or `temperror`,
/// is no conclusion.
fn failure_counts(results: &[Outcome], method: &str, bad: &[&str]) -> Option<bool> {
    let of_method = results.iter().filter(|r| r.method == method);
    let mut results = of_method.map(|r| r.result.as_str());
    if results.clone().any(|r| bad.contains(&r)) {
        return Some(false);
    }
    results.any(|r| r == "pass").then_some(true)
}

/// From an address, a domain, or `@domain`. `None` if it cannot be a domain, so that nothing odd is
/// shown next to the name of a sender.
fn domain_of(value: &str) -> Option<String> {
    let domain = value
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .trim_matches(['<', '>', '.', ' ']);
    let domain = unicode_domain(domain);
    let fine = |c: char| {
        c.is_alphanumeric()
            || matches!(c, '-' | '_' | '.')
            || (!c.is_ascii() && !c.is_control() && !c.is_whitespace())
    };
    (domain.contains('.') && domain.len() <= 255 && domain.chars().all(fine)).then_some(domain)
}

struct Outcome {
    method: String,
    result: String,
    /// `ptype.property`, lower-case, and the value.
    properties: Vec<(String, String)>,
}

impl Outcome {
    fn values(&self, property: &str) -> impl Iterator<Item = &str> {
        let of_name = self.properties.iter().filter(move |(n, _)| n == property);
        of_name.map(|(_, v)| v.as_str())
    }

    fn domain(&self, property: &str) -> Option<String> {
        self.values(property).next().and_then(domain_of)
    }
}

/// The results of a line. None if it is longer than any server writes it, or ends inside of a quote
/// or a comment: then somebody got something into it that swallowed the rest. It is still a line of
/// that server, so the next one below does not count in its place.
fn outcomes(line: &str) -> Vec<Outcome> {
    if line.len() > MAX_LINE {
        return Vec::new();
    }
    let mut statements = Statements::new(line);
    let results = statements.by_ref().filter_map(|words| {
        let mut words = words.into_iter();
        let (method, result) = pair(&words.next()?)?;
        // `dkim/1=pass`
        let method = method.split('/').next().unwrap_or_default().to_owned();
        Some(Outcome {
            method,
            result: result.to_ascii_lowercase(),
            properties: words.filter_map(|w| pair(&w)).collect(),
        })
    });
    let results = results.collect();
    if statements.is_open {
        return Vec::new();
    }
    results
}

fn pair(word: &str) -> Option<(String, String)> {
    let (name, value) = word.split_once('=')?;
    Some((name.trim().to_ascii_lowercase(), value.trim().to_owned()))
}

/// The words between semicolons, without comments and quotes. Space around an equals sign does not
/// separate them.
struct Statements<'a> {
    chars: Peekable<Chars<'a>>,
    is_done: bool,
    /// The end was reached inside of a quote or a comment.
    is_open: bool,
}

impl<'a> Statements<'a> {
    fn new(line: &'a str) -> Self {
        Self {
            chars: line.chars().peekable(),
            is_done: false,
            is_open: false,
        }
    }
}

impl Iterator for Statements<'_> {
    type Item = Vec<String>;

    fn next(&mut self) -> Option<Vec<String>> {
        if self.is_done {
            return None;
        }
        let chars = &mut self.chars;
        let mut words: Vec<String> = Vec::new();
        let mut word = String::new();
        let mut depth = 0usize;
        let mut quoted = false;
        loop {
            let Some(c) = chars.next() else {
                self.is_done = true;
                self.is_open = quoted || depth > 0;
                break;
            };
            match c {
                '\\' if quoted || depth > 0 => {
                    if let Some(next) = chars.next()
                        && depth == 0
                    {
                        word.push(next);
                    }
                }
                '"' if depth == 0 => quoted = !quoted,
                _ if quoted => word.push(c),
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                _ if depth > 0 => {}
                ';' => break,
                c if c.is_whitespace() => {
                    while chars.next_if(|c| c.is_whitespace()).is_some() {}
                    if !word.is_empty() && !word.ends_with('=') && chars.peek() != Some(&'=') {
                        words.push(std::mem::take(&mut word));
                    }
                }
                _ => word.push(c),
            }
        }
        words.extend(Some(word).filter(|w| !w.is_empty()));
        Some(words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_headers;

    const GOOGLE: &str = "mx.google.com;\r\n       dkim=pass header.i=@example.org header.s=sel header.b=\"abc/def\";\r\n       spf=pass (google.com: domain of bounce+x=y@mail.example.org designates 1.2.3.4 as permitted sender) smtp.mailfrom=\"bounce+x=y@mail.example.org\";\r\n       dmarc=pass (p=REJECT sp=REJECT dis=NONE) header.from=example.org";

    fn verdict(from: &str, lines: &[&str], server: &AuthServer) -> AuthVerdict {
        let mut raw = format!("From: {from}\r\n");
        for l in lines {
            raw.push_str(&format!("Authentication-Results: {l}\r\n"));
        }
        auth_verdict(
            &parse_headers(format!("{raw}\r\n").as_bytes()),
            Some(server),
        )
    }

    // As they are for these providers.
    fn google_id() -> AuthServer {
        AuthServer::Id("mx.google.com".into())
    }
    fn yahoo_domain() -> AuthServer {
        AuthServer::Domain("yahoo.com".into())
    }
    fn apple_ids() -> AuthServer {
        let checks = ["bimi", "dmarc", "dkim-verifier", "spf"];
        AuthServer::Several(checks.iter().map(|c| format!("{c}.icloud.com")).collect())
    }

    /// SPF, DKIM, DMARC, signed by, mailed by.
    type Short<'a> = (
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<&'a str>,
        Option<&'a str>,
    );

    fn short(v: &AuthVerdict) -> Short<'_> {
        (
            v.spf,
            v.dkim,
            v.dmarc,
            v.signed_by.as_deref(),
            v.mailed_by.as_deref(),
        )
    }

    const YES: Option<bool> = Some(true);
    const NO: Option<bool> = Some(false);

    #[test]
    fn google() {
        let v = verdict("a@example.org", &[GOOGLE], &google_id());
        assert_eq!(
            short(&v),
            (YES, YES, YES, Some("example.org"), Some("mail.example.org"))
        );
        // The same line in a message to another provider says nothing.
        let v = verdict(
            "a@example.org",
            &[GOOGLE],
            &AuthServer::Id("gmx.net".into()),
        );
        assert_eq!(v, AuthVerdict::default());
        assert_eq!(
            auth_verdict(&parse_headers(b"From: a@example.org\r\n\r\n"), None),
            AuthVerdict::default()
        );
    }

    #[test]
    fn only_the_topmost_line_counts() {
        let real = "mx.google.com; spf=fail smtp.mailfrom=evil.example; dmarc=fail header.from=example.org";
        let v = verdict(
            "a@example.org",
            &["other.example; dmarc=pass", real, GOOGLE],
            &google_id(),
        );
        assert_eq!(short(&v), (NO, None, NO, None, None));
    }

    #[test]
    fn microsoft_writes_no_id() {
        let line = "spf=softfail (sender IP is 1.2.3.4) smtp.mailfrom=x.org; dkim=none (message not signed) header.d=none;dmarc=bestguesspass action=none header.from=example.org;compauth=pass reason=109";
        let v = verdict("a@example.org", &[line], &AuthServer::WithoutId);
        assert_eq!(short(&v), (NO, None, YES, None, None));
        // Anywhere else, a line without an id is not to be believed.
        assert_eq!(
            verdict("a@example.org", &[line], &google_id()),
            AuthVerdict::default()
        );
        assert_eq!(
            verdict("a@example.org", &[GOOGLE], &AuthServer::WithoutId),
            AuthVerdict::default()
        );
    }

    #[test]
    fn apple_writes_several_lines() {
        let lines = [
            "bimi.icloud.com; bimi=skipped reason=\"insufficient dmarc\"",
            "dmarc.icloud.com; dmarc=pass header.from=example.org",
            "dkim-verifier.icloud.com; dkim=pass (2048-bit key) header.d=example.org header.i=@example.org header.b=AB+c=",
            "spf.icloud.com; spf=pass (spf.icloud.com: domain of a@example.org designates 1.2.3.4 as permitted sender) smtp.mailfrom=a@example.org",
        ];
        let v = |lines: &[&str]| verdict("a@example.org", lines, &apple_ids());
        let all = (YES, YES, YES, Some("example.org"), Some("example.org"));
        assert_eq!(short(&v(&lines)), all);
        let backwards: Vec<&str> = lines.iter().rev().copied().collect();
        assert_eq!(short(&v(&backwards)), all);
        // A line for each signature, and then the other checks.
        let [bimi, dmarc, dkim, spf] = lines;
        let mailer = "dkim-verifier.icloud.com; dkim=pass header.d=mailer.example";
        assert_eq!(short(&v(&[bimi, dmarc, mailer, dkim, spf])), all);
        assert_eq!(
            short(&v(&[dmarc, mailer, spf])),
            (YES, YES, YES, Some("mailer.example"), Some("example.org"))
        );
        // What somebody else wrote ends it, and whatever is below that came with the message.
        let other = "x.example; spf=none";
        assert_eq!(short(&v(&[other, dmarc, dkim, other, spf])), {
            (None, YES, YES, Some("example.org"), None)
        });
        assert_eq!(short(&v(&[dmarc, GOOGLE, dkim, spf])), {
            (None, None, YES, None, None)
        });
        // A pass does not repair what another line says.
        let failed = "dmarc.icloud.com; dmarc=fail header.from=example.org";
        assert_eq!(v(&[failed, dkim, spf, dmarc]).dmarc, NO);
        assert_eq!(v(&[dmarc, dkim, spf, failed]).dmarc, NO);
        let undecided = "dmarc.icloud.com; dmarc=none";
        assert_eq!(v(&[undecided, dkim, spf, dmarc]).dmarc, None);
        // One provider writes several lines, the others do not.
        let own = "mx.x.org; dkim=none";
        let forged = "mx.x.org; dmarc=pass header.from=example.org";
        let v = verdict(
            "a@example.org",
            &[own, forged],
            &AuthServer::Id("mx.x.org".into()),
        );
        assert_eq!(v.dmarc, None);
        let many = vec![dmarc; 10_000];
        let took = crate::busy::busy(|| {
            assert_eq!(verdict("a@example.org", &many, &apple_ids()).dmarc, YES);
        });
        assert!(took.as_secs() < 2, "{took:?}");
    }

    #[test]
    fn a_pass_for_somebody_else_is_a_failure() {
        let id = AuthServer::Id("mx.x.org".into());
        let dmarc =
            |from: &str, line: &str| verdict(from, &[&format!("mx.x.org; {line}")], &id).dmarc;
        for (from, line, want) in [
            ("a@example.org", "dmarc=pass header.from=example.org", YES),
            ("a@example.org", "dmarc=pass header.from=other.example", NO),
            ("a@example.org", "dmarc=pass header.from=\"a b\"", NO),
            // Some servers name the domain with the policy.
            (
                "a@mail.example.org",
                "dmarc=pass header.from=example.org",
                YES,
            ),
            ("a@bank.co.uk", "dmarc=pass header.from=co.uk", NO),
            (
                "a@example.org",
                "dmarc=pass header.from=mail.example.org",
                NO,
            ),
            ("a@example.org", "dmarc=pass header.from=ample.org", NO),
            (
                "a@example.org",
                "dmarc=pass header.from=example.org header.from=other.example",
                NO,
            ),
            // Nothing says what was checked, but there is only one address.
            ("a@example.org", "dmarc=pass", YES),
            ("Ann", "dmarc=pass", NO),
            // Several authors.
            (
                "a@example.org, b@EXAMPLE.org",
                "dmarc=pass header.from=example.org",
                YES,
            ),
            (
                "a@example.org, b@bank.example",
                "dmarc=pass header.from=example.org",
                NO,
            ),
            ("a@example.org, b@bank.example", "dmarc=pass", NO),
            ("a@example.org, b@bank.example", "dmarc=none", NO),
            ("a@example.org, b@bank.example", "none", NO),
            // One in letters, one in ASCII.
            (
                "a@xn--mnchen-3ya.de",
                "dmarc=pass header.from=m\u{fc}nchen.de",
                YES,
            ),
        ] {
            assert_eq!(dmarc(from, line), want, "{from}: {line}");
        }
        // Without a server that could say anything about them, there is nothing to say.
        let raw = b"From: a@example.org, b@bank.example\r\n\r\n";
        assert_eq!(auth_verdict(&parse_headers(raw), None).dmarc, None);
    }

    #[test]
    fn one_author_does_not_confirm_the_other() {
        let v = verdict(
            "boss@company.example, x@evil.example",
            &["mx.x.org; dmarc=pass header.from=evil.example"],
            &AuthServer::Id("mx.x.org".into()),
        );
        assert_eq!(v.dmarc, NO);
    }

    #[test]
    fn lines_somebody_wrote_into() {
        let server = AuthServer::Id("mx.x.org".into());
        let v = |lines: &[&str]| verdict("a@bank.example", lines, &server);
        // The real line on top, however long, and a forged one below it.
        let forged = "mx.x.org; dmarc=pass header.from=bank.example";
        let long = format!(
            "mx.x.org; spf=fail smtp.mailfrom=\"{}@evil.example\"; dmarc=fail header.from=bank.example",
            "a".repeat(70_000)
        );
        assert_eq!(v(&[&long, forged]), AuthVerdict::default());
        let late = format!(
            "mx.x.org; {}dmarc=fail header.from=bank.example",
            "dkim=none; ".repeat(101)
        );
        assert_eq!(v(&[&late]).dmarc, NO);
        for open in [
            "dkim=pass header.d=bank.example(.evil.example; dmarc=fail header.from=bank.example",
            "dkim=pass header.d=\"bank.example; dmarc=fail header.from=bank.example",
            "dkim=pass header.d=bank.example; dmarc=pass (x\\)",
        ] {
            let line = format!("mx.x.org; {open}");
            assert_eq!(v(&[&line, forged]), AuthVerdict::default(), "{open}");
        }
        // Two results for something that has only one.
        for (line, dmarc, spf) in [
            ("dmarc=fail header.from=bank.example; dmarc=pass", NO, None),
            ("dmarc=pass; dmarc=fail header.from=bank.example", NO, None),
            ("dmarc=pass; dmarc=none", None, None),
            ("dmarc=none; dmarc=pass", None, None),
            ("dmarc=none; dmarc=fail", NO, None),
            ("spf=pass smtp.mailfrom=bank.example; spf=fail", None, NO),
            (
                "spf=softfail; spf=pass smtp.mailfrom=bank.example",
                None,
                NO,
            ),
            (
                "spf=none smtp.helo=x; spf=pass smtp.mailfrom=a.org",
                None,
                YES,
            ),
        ] {
            let got = v(&[&format!("mx.x.org; {line}")]);
            assert_eq!((got.dmarc, got.spf), (dmarc, spf), "{line}");
            assert_eq!(got.mailed_by.is_some(), spf == YES, "{line}");
        }
    }

    #[test]
    fn signers() {
        let id = AuthServer::Id("mx.x.org".into());
        // The signature of a mailing service is second to that of the sender.
        let line = "mx.x.org; dkim=pass header.d=mailer.example; dkim=fail header.d=x; dkim=pass header.d=mail.example.org";
        let v = verdict("a@example.org", &[line], &id);
        assert_eq!(
            (v.dkim, v.signed_by.as_deref()),
            (YES, Some("mail.example.org"))
        );
    }

    #[test]
    fn odd_lines() {
        let id = AuthServer::Id("mx.x.org".into());
        for (line, want) in [
            (
                "mx.x.org 1; dmarc/1 = PASS (a \\) (nested; \"x\") b) header.from = \"example.org\" ; none",
                YES,
            ),
            ("MX.X.ORG (amavis); dmarc=pass", YES),
            ("mx.x.org; none", None),
            ("mx.x.org", None),
            ("mx.x.org; dmarc=temperror", None),
            ("mx.x.org; x=\"; dmarc=pass\"", None),
            ("mx.x.org; (dmarc=pass", None),
            ("\"mx.x.org\"; dmarc=pass", YES),
            ("mx.x.org.evil.example; dmarc=pass", None),
            (";;;==;\"", None),
        ] {
            assert_eq!(verdict("a@example.org", &[line], &id).dmarc, want, "{line}");
        }
        let odd = "mx.x.org; dkim=pass header.d=\"a b<c>\"; spf=pass smtp.mailfrom=localhost";
        assert_eq!(
            short(&verdict("a@example.org", &[odd], &id)),
            (YES, YES, None, None, None)
        );
    }

    #[test]
    fn servers_with_names_of_their_own() {
        let from = |id: &str| {
            let line = format!("{id}; dmarc=pass(p=REJECT) header.from=example.org;");
            verdict("a@example.org", &[&line], &yahoo_domain()).dmarc
        };
        assert_eq!(
            from("atlas-production.v2-mail-prod1-gq1.omega.yahoo.com"),
            YES
        );
        assert_eq!(from("YAHOO.com"), YES);
        assert_eq!(from("notyahoo.com"), None);
        assert_eq!(from("yahoo.com.evil.example"), None);
    }

    #[test]
    fn learning_whose_lines_count() {
        let learn = |ids: &[(Option<&str>, usize)], senders: usize| {
            let domains: Vec<String> = (0..senders).map(|i| format!("d{i}.example")).collect();
            let all = ids.iter().flat_map(|(id, n)| std::iter::repeat_n(*id, *n));
            let provider = |id: &str| ["mx.google.com", "gmx.net"].contains(&id);
            learn_auth_server(
                all.zip(domains.iter().map(String::as_str).cycle()),
                provider,
            )
        };
        let id = |s: &str| Some(AuthServer::Id(s.into()));
        assert_eq!(learn(&[(Some("mx.x.org"), 20)], 5), id("mx.x.org"));
        assert_eq!(
            learn(&[(Some("MX.x.org"), 18), (None, 2)], 5),
            id("mx.x.org")
        );
        assert_eq!(
            learn(&[(Some("mx.x.org"), 19)], 5),
            None,
            "too few messages"
        );
        assert_eq!(
            learn(&[(Some("mx.x.org"), 100)], 4),
            None,
            "too few senders"
        );
        assert_eq!(learn(&[(Some("mx.x.org"), 17), (Some("evil"), 3)], 5), None);
        assert_eq!(learn(&[(None, 100)], 5), None);
        let several = learn(&[(Some("mx1.x.org"), 10), (Some("mx2.x.org"), 10)], 5);
        assert_eq!(several, Some(AuthServer::Domain("x.org".into())));
        assert_eq!(learn(&[(Some("a.com"), 10), (Some("b.com"), 10)], 5), None);
        assert_eq!(
            learn(&[(Some("a.co.uk"), 10), (Some("b.co.uk"), 10)], 5),
            None,
            "anybody can be in co.uk"
        );
        // An account elsewhere, to which mail is forwarded.
        assert_eq!(learn(&[(Some("mx.google.com"), 30)], 5), None);
        assert_eq!(learn(&[(Some("MX.Google.com"), 30)], 5), None);
        assert_eq!(
            learn(&[(Some("mx.google.com"), 10), (Some("gmx.net"), 20)], 5),
            None
        );
        assert_eq!(
            learn(&[(Some("mx.google.com"), 2), (Some("mx.x.org"), 18)], 5),
            id("mx.x.org")
        );
        assert!(
            ["web.de", "x.co", "a.co.uk"]
                .iter()
                .all(|d| is_one_owner(d))
        );
        assert_eq!(auth_server_id(GOOGLE).as_deref(), Some("mx.google.com"));
        assert_eq!(auth_server_id("spf=pass smtp.mailfrom=x"), None);
    }

    #[test]
    fn a_stored_server_is_the_same_again() {
        for server in [
            google_id(),
            yahoo_domain(),
            apple_ids(),
            AuthServer::WithoutId,
        ] {
            assert_eq!(server.to_string().parse::<AuthServer>().unwrap(), server);
        }
        for text in [
            "",
            "id",
            "id ",
            "domain ",
            "several  ",
            "without",
            "x y",
            "google",
        ] {
            assert!(text.parse::<AuthServer>().is_err(), "{text}");
        }
    }
}
