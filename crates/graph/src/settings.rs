//! What belongs to the mailbox and not to a message: the automatic reply and the user's addresses.
//!
//! The service has two texts for the reply, one for the organisation and one for everybody else, both
//! in HTML and without a subject. Here it is one plain text. So a reply is read before it is
//! written, and what has not been changed is not written: a formatted text stays formatted, and two
//! texts stay two.

use crate::GraphProvider;
use crate::api::{Body, Call, Failure, Lane, Path};
use crate::model::lenient;
use crate::time;
use jiff::civil::DateTime;
use jiff::tz::{TimeZone, TimeZoneDatabase};
use pr_types::{Address, Error, Result, Timestamp, Vacation};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
use windows_timezones::WindowsTimezone;

const LIMIT: usize = 4 << 20;
/// Longer texts are cut off. Somebody writes this into a small window.
const MAX_TEXT: usize = 256 << 10;
/// The service wants an end for a reply that has a beginning. Whatever ends then has none.
const NEVER: Timestamp = 4_070_908_800; // 2099-01-01
/// A space that HTML does not merge with others.
const NO_BREAK: char = '\u{a0}';
const REPLIES: &str = "/me/mailboxSettings/automaticRepliesSetting";

/// `api-reference/v1.0/resources/automaticrepliessetting.md`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Replies {
    #[serde(deserialize_with = "lenient")]
    status: String,
    #[serde(deserialize_with = "lenient")]
    external_audience: String,
    #[serde(deserialize_with = "lenient")]
    internal_reply_message: String,
    #[serde(deserialize_with = "lenient")]
    external_reply_message: String,
    #[serde(deserialize_with = "lenient")]
    scheduled_start_date_time: Moment,
    #[serde(deserialize_with = "lenient")]
    scheduled_end_date_time: Moment,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Moment {
    #[serde(deserialize_with = "lenient")]
    date_time: String,
    #[serde(deserialize_with = "lenient")]
    time_zone: String,
}

impl Moment {
    fn seconds(&self) -> Option<Timestamp> {
        let local: DateTime = self.date_time.trim().trim_end_matches('Z').parse().ok()?;
        let zone = zone(&self.time_zone).unwrap_or(TimeZone::UTC);
        Some(local.to_zoned_datetime(zone).ok()?.timestamp().as_second())
    }
}

/// A Windows name, as `api-reference/v1.0/resources/datetimetimezone.md` shows, or one of the others.
fn zone(name: &str) -> Option<TimeZone> {
    static BUNDLED: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);
    let name = name.trim();
    let name = name
        .parse::<WindowsTimezone>()
        .map_or(name, |z| z.tzdb_id());
    BUNDLED.get(name).ok()
}

impl Replies {
    fn read(&self) -> Vacation {
        let is = |value: &str, name: &str| value.eq_ignore_ascii_case(name);
        let scheduled = is(&self.status, "scheduled");
        let text = |html: &str| text_of(html);
        let (inside, outside) = (
            text(&self.internal_reply_message),
            text(&self.external_reply_message),
        );
        Vacation {
            enabled: scheduled || is(&self.status, "alwaysEnabled"),
            from: self
                .scheduled_start_date_time
                .seconds()
                .filter(|_| scheduled),
            until: self
                .scheduled_end_date_time
                .seconds()
                .filter(|t| scheduled && *t < NEVER),
            subject: String::new(),
            message: if inside.is_empty() { outside } else { inside },
            // Nobody outside is less than the contacts, so that is the honest answer of the two.
            contacts_only: !self.external_audience.is_empty()
                && !is(&self.external_audience, "all"),
        }
    }

    /// What to change so that it says `new`.
    fn changes(&self, new: &Vacation, now: Timestamp) -> Result<Map<String, Value>> {
        let old = self.read();
        let mut out = Map::new();
        let moment = |t: Timestamp| json!({ "dateTime": time::format(t).trim_end_matches('Z'), "timeZone": "UTC" });
        // What has begun and does not end needs no dates.
        let from = new.from.filter(|t| *t > now || new.until.is_some());
        if (new.enabled, new.from, new.until) != (old.enabled, old.from, old.until) {
            let status = match (new.enabled, from, new.until) {
                (false, ..) => "disabled",
                (true, None, None) => "alwaysEnabled",
                (true, from, until) => {
                    let (from, until) = (from.unwrap_or(now), until.unwrap_or(NEVER));
                    if from >= until {
                        return Err(Error::invalid(
                            "The automatic reply has to begin before it ends",
                        ));
                    }
                    out.insert("scheduledStartDateTime".into(), moment(from));
                    out.insert("scheduledEndDateTime".into(), moment(until));
                    "scheduled"
                }
            };
            out.insert("status".into(), status.into());
        }
        if new.contacts_only != old.contacts_only {
            out.insert(
                "externalAudience".into(),
                if new.contacts_only {
                    "contactsOnly"
                } else {
                    "all"
                }
                .into(),
            );
        }
        if new.message.trim() != old.message.trim() {
            let html = html_of(new.message.trim());
            out.insert("internalReplyMessage".into(), html.clone().into());
            out.insert("externalReplyMessage".into(), html.into());
        }
        Ok(out)
    }
}

/// `api-reference/v1.0/resources/user.md`
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct User {
    #[serde(deserialize_with = "lenient")]
    display_name: String,
    #[serde(deserialize_with = "lenient")]
    mail: String,
    #[serde(deserialize_with = "lenient")]
    user_principal_name: String,
    #[serde(deserialize_with = "lenient")]
    proxy_addresses: Vec<String>,
}

impl User {
    /// The main address first.
    fn addresses(&self) -> Vec<Address> {
        // `SMTP:` marks the main one, `smtp:` the others. There are also entries for other protocols.
        let proxies = |main: bool| {
            let prefix = if main { "SMTP:" } else { "smtp:" };
            self.proxy_addresses
                .iter()
                .filter_map(move |a| a.strip_prefix(prefix))
                .map(str::trim)
        };
        let mut all: Vec<&str> = [self.mail.trim()]
            .into_iter()
            .chain(proxies(true))
            .chain(proxies(false))
            .collect();
        all.retain(|a| a.contains('@'));
        // A name for the sign-in, which need not be an address.
        if all.is_empty()
            && self.user_principal_name.contains('@')
            && !self.user_principal_name.contains("#EXT#")
        {
            all.push(self.user_principal_name.trim());
        }
        let name = Some(self.display_name.trim()).filter(|n| !n.is_empty());
        let mut out: Vec<Address> = Vec::new();
        for a in all {
            if !out.iter().any(|known| known.email.eq_ignore_ascii_case(a)) {
                out.push(Address::new(name, a));
            }
        }
        out
    }
}

impl GraphProvider {
    async fn replies(&self) -> Result<Replies> {
        Ok(self
            .api
            .json(&Call::get(Path::new(REPLIES), Lane::Interactive), LIMIT)
            .await?)
    }

    pub(crate) async fn read_vacation(&self) -> Result<Vacation> {
        Ok(self.replies().await?.read())
    }

    pub(crate) async fn write_vacation(&self, new: &Vacation) -> Result<()> {
        let changes = self.replies().await?.changes(new, time::now())?;
        if changes.is_empty() {
            return Ok(());
        }
        let body = Body::json(&json!({ "automaticRepliesSetting": changes }))?;
        let call = Call::new(
            Method::PATCH,
            Path::new("/me/mailboxSettings"),
            Lane::Interactive,
        )
        .repeatable();
        self.api.call(&Call { body, ..call }).await?;
        Ok(())
    }

    /// The addresses of the user, as far as we are allowed to see them.
    pub(crate) async fn own_addresses(&self) -> Result<Vec<Address>> {
        let ask = |select| Call::get(Path::new("/me").query("$select", select), Lane::Interactive);
        let refused = |f: &Failure| {
            f.problem()
                .is_some_and(|p| p.status == StatusCode::FORBIDDEN || p.is_not_understood())
        };
        let mut user = self
            .api
            .json::<User>(
                &ask("displayName,mail,userPrincipalName,proxyAddresses"),
                LIMIT,
            )
            .await;
        if user.as_ref().is_err_and(refused) {
            user = self
                .api
                .json(&ask("displayName,mail,userPrincipalName"), LIMIT)
                .await;
        }
        match user {
            Ok(user) => Ok(user.addresses()),
            // The permission for the mailbox does not include the one for the profile.
            Err(f) if refused(&f) => Ok(Vec::new()),
            Err(f) => Err(f.into()),
        }
    }
}

fn html_of(text: &str) -> String {
    let text = text
        .get(..text.floor_char_boundary(MAX_TEXT))
        .unwrap_or_default();
    let mut out = String::with_capacity(text.len() + 32);
    out.push_str("<html><body><div>");
    let mut last = '\n';
    for c in text.chars().filter(|c| *c != '\r') {
        match c {
            // Several spaces are one in HTML, and none at the beginning of a line.
            ' ' if matches!(last, ' ' | '\n') => out.push_str("&nbsp;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' => out.push_str("<br>\n"),
            c => out.push(c),
        }
        last = c;
    }
    out.push_str("</div></body></html>");
    out
}

/// The text of a short piece of HTML, for somebody who wrote it elsewhere and wants to change it here.
fn text_of(html: &str) -> String {
    let mut rest = html
        .get(..html.floor_char_boundary(MAX_TEXT))
        .unwrap_or_default();
    let mut out = String::new();
    while let Some(at) = rest.find('<') {
        let (text, tag) = rest.split_at(at);
        push_text(text, &mut out);
        // What is in these is for programs.
        let hidden = [
            ("<!--", "-->"),
            ("<style", "</style"),
            ("<script", "</script"),
            ("<title", "</title"),
        ];
        let hidden = hidden.into_iter().find(|(begin, _)| begins(tag, begin));
        let tag = match hidden {
            Some((_, end)) => match find(tag, end) {
                Some(at) => tag.get(at..).unwrap_or_default(),
                None => return out.trim().to_owned(),
            },
            None => tag,
        };
        let Some((name, after)) = tag.split_once('>') else {
            return out.trim().to_owned();
        };
        rest = after;
        let closes = name.starts_with("</");
        let name = name.trim_start_matches(['<', '/']);
        let name: String = name
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        match name.to_ascii_lowercase().as_str() {
            "br" => out.push('\n'),
            "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" if closes && !out.ends_with('\n') => {
                out.push('\n')
            }
            _ => {}
        }
    }
    push_text(rest, &mut out);
    let lines: Vec<&str> = out.trim().split('\n').map(str::trim_end).collect();
    lines.join("\n")
}

fn begins(text: &str, with: &str) -> bool {
    text.get(..with.len())
        .is_some_and(|t| t.eq_ignore_ascii_case(with))
}

fn find(text: &str, what: &str) -> Option<usize> {
    text.as_bytes()
        .windows(what.len())
        .position(|w| w.eq_ignore_ascii_case(what.as_bytes()))
}

fn push_text(html: &str, out: &mut String) {
    let mut rest = html;
    while let Some(c) = rest.chars().next() {
        let (c, n) = if c == '&' {
            entity(rest)
        } else {
            (c, c.len_utf8())
        };
        rest = rest.get(n..).unwrap_or_default();
        // Line breaks in the source are spaces to the reader, and several of those are one.
        if c == NO_BREAK {
            out.push(' ');
        } else if !c.is_whitespace() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
    }
}

/// The character that `text` begins with, and the length of its name.
fn entity(text: &str) -> (char, usize) {
    let name = text
        .get(1..)
        .and_then(|t| t.split_once(';'))
        .map(|(name, _)| name)
        .filter(|n| n.len() < 10);
    let number = |n: &str| match n.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => n.parse().ok(),
    };
    let c = match name {
        Some("nbsp") => Some(NO_BREAK),
        Some("lt") => Some('<'),
        Some("gt") => Some('>'),
        Some("quot") => Some('"'),
        Some("amp") => Some('&'),
        Some(n) => n
            .strip_prefix('#')
            .and_then(number)
            .and_then(char::from_u32)
            .filter(|c| !c.is_control()),
        None => None,
    };
    c.zip(name)
        .map_or(('&', 1), |(c, name)| (c, name.len() + 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replies(status: &str, audience: &str, inside: &str, outside: &str) -> Replies {
        let moment = |s: &str| Moment {
            date_time: s.to_owned(),
            time_zone: "W. Europe Standard Time".to_owned(),
        };
        Replies {
            status: status.into(),
            external_audience: audience.into(),
            internal_reply_message: inside.into(),
            external_reply_message: outside.into(),
            scheduled_start_date_time: moment("2026-12-23T09:00:00.0000000"),
            scheduled_end_date_time: moment("2026-07-01T09:00:00.0000000"),
        }
    }

    #[test]
    fn dates_in_all_zones() {
        let at = |time: &str, zone: &str| {
            Moment {
                date_time: time.into(),
                time_zone: zone.into(),
            }
            .seconds()
        };
        assert_eq!(
            at("2018-11-12T10:01:02.0000000", "UTC"),
            Some(1_542_016_862)
        );
        assert_eq!(
            at("2018-11-12T11:01:02", "W. Europe Standard Time"),
            Some(1_542_016_862)
        );
        assert_eq!(
            at("2018-11-12T05:01:02", "America/New_York"),
            Some(1_542_016_862)
        );
        assert_eq!(
            at("2018-11-12T10:01:02", "tzone://Microsoft/Utc"),
            Some(1_542_016_862)
        );
        assert_eq!(at("tomorrow", "UTC"), None);
    }

    #[test]
    fn reading() {
        let v = replies("Scheduled", "ContactsOnly", "<p>Away</p>", "x").read();
        assert_eq!(
            (v.enabled, v.contacts_only, v.message.as_str()),
            (true, true, "Away")
        );
        // Winter and summer.
        assert_eq!(
            (v.from, v.until),
            (Some(1_798_012_800), Some(1_782_889_200))
        );
        let v = replies("alwaysEnabled", "all", "", "<div>Out</div>").read();
        assert_eq!(
            (v.enabled, v.contacts_only, v.message.as_str(), v.from),
            (true, false, "Out", None)
        );
        let v = replies("disabled", "none", "", "").read();
        assert_eq!((v.enabled, v.contacts_only, v.from), (false, true, None));
    }

    #[test]
    fn only_changes_are_written() {
        let old = replies("alwaysEnabled", "none", "<b>In</b>", "<b>Out</b>");
        let now = 1_000_000_000;
        assert!(old.changes(&old.read(), now).unwrap().is_empty());
        let changes = |f: &dyn Fn(&mut Vacation)| {
            let mut v = old.read();
            f(&mut v);
            old.changes(&v, now).map(Value::Object)
        };
        assert_eq!(
            changes(&|v| v.enabled = false).unwrap(),
            json!({"status": "disabled"})
        );
        assert_eq!(
            changes(&|v| v.contacts_only = false).unwrap(),
            json!({"externalAudience": "all"})
        );
        assert_eq!(
            changes(&|v| v.message = "a < b\nc".into()).unwrap()["internalReplyMessage"],
            "<html><body><div>a &lt; b<br>\nc</div></body></html>"
        );
        assert_eq!(
            changes(&|v| v.until = Some(now + 60)).unwrap(),
            json!({
                "status": "scheduled",
                "scheduledStartDateTime": {"dateTime": "2001-09-09T01:46:40", "timeZone": "UTC"},
                "scheduledEndDateTime": {"dateTime": "2001-09-09T01:47:40", "timeZone": "UTC"},
            })
        );
        let later = changes(&|v| v.from = Some(now + 60)).unwrap();
        assert_eq!(
            later["scheduledEndDateTime"]["dateTime"],
            "2099-01-01T00:00:00"
        );
        // It has begun long ago.
        assert_eq!(
            changes(&|v| v.from = Some(now - 60)).unwrap(),
            json!({"status": "alwaysEnabled"})
        );
        assert!(changes(&|v| (v.from, v.until) = (Some(now + 60), Some(now + 60))).is_err());
        assert!(changes(&|v| v.until = Some(now - 60)).is_err());
    }

    #[test]
    fn text_from_html() {
        for (html, text) in [
            (
                "<html><head><title>x</title><style>p {a > b}</style></head><body><p>Hi &amp; bye,</p>\r\n<p>I am\n  away.</p></body></html>",
                "Hi & bye,\nI am away.",
            ),
            ("a<br>b<br/><br>c", "a\nb\n\nc"),
            (
                "&#8364;5 &#x20ac;6 &lt;b&gt; &copy; & &",
                "\u{20ac}5 \u{20ac}6 <b> &copy; & &",
            ),
            ("<!-- <p>no</p> -->yes<!-- no", "yes"),
            ("no tags", "no tags"),
            ("a < b", "a"),
            ("é<é>é", "éé"),
            ("", ""),
        ] {
            assert_eq!(text_of(html), text, "{html}");
        }
        let text = "a < b & c > d\n\n  ünï   \"q\" 'q'\nend";
        assert_eq!(text_of(&html_of(text)), text);
        text_of(&"é".repeat(MAX_TEXT));
    }

    #[test]
    fn addresses_of_the_user() {
        let user = |json: &str| {
            let u: User = serde_json::from_str(json).unwrap();
            u.addresses()
                .into_iter()
                .map(|a| a.email)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            user(
                r#"{"displayName":"Ann","mail":"ann@x.org","userPrincipalName":"a1@y.org",
                "proxyAddresses":["SIP:ann@x.org","smtp:info@x.org","SMTP:Ann@x.org","X500:/o=x"]}"#
            ),
            ["ann@x.org", "info@x.org"]
        );
        assert_eq!(
            user(r#"{"mail":null,"userPrincipalName":"ann@outlook.com"}"#),
            ["ann@outlook.com"]
        );
        assert!(
            user(r#"{"mail":null,"userPrincipalName":"ann_x.org#EXT#@y.onmicrosoft.com"}"#)
                .is_empty()
        );
        assert!(user("{}").is_empty());
    }
}
