//! Addresses in messages: which links are allowed, and what becomes of pictures.

use crate::parse::{PART_SCHEME, is_web_image};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::{Engine, alphabet};
use hmac::{Hmac, KeyInit, Mac};
use pr_types::{MessageId, RemotePart};
use sha2::Sha256;
use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use url::Url;

/// Longer links do not work in browsers either.
const MAX_LINK: usize = 16 * 1024;
const MAX_IMAGE_URL: usize = 8 * 1024;
/// 128 bits are plenty for a tag that is only checked on this device.
const MAC_BYTES: usize = 16;

/// What the address of a link may be. Anything else is no link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Links {
    /// Web and mail.
    Received,
    /// Telephone numbers as well, which people like to have in signatures.
    Written,
}

/// Normalises the target of a link the way browsers read it. `None` if it must not be followed.
pub(crate) fn link(href: &str, base: Option<&Url>, links: Links) -> Option<String> {
    let mut url = absolute(href, base)?;
    match url.scheme() {
        "http" | "https" => {
            url.host_str().filter(|h| !h.is_empty())?;
            // "https://bank.example@evil.example" is only ever a trick.
            let _ = url.set_username("");
            let _ = url.set_password(None);
        }
        "mailto" => {}
        "tel" if links == Links::Written => {}
        _ => return None,
    }
    let url = String::from(url);
    (url.len() <= MAX_LINK).then_some(url)
}

/// A picture on the web: its normalised address, and whether it is only there to report that the
/// message was opened. `None` for any other address.
pub(crate) fn remote(src: &str, base: Option<&Url>, invisible: bool) -> Option<(String, bool)> {
    let url = absolute(src, base)?;
    if !matches!(url.scheme(), "http" | "https") || !url.host_str().is_some_and(is_host_name) {
        return None;
    }
    let tracker = invisible || is_tracker(&url);
    let url = String::from(url);
    (url.len() <= MAX_IMAGE_URL).then_some((url, tracker))
}

/// The rules for addresses allow quotes and brackets in a host, but no server has such a name.
fn is_host_name(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:[]".contains(&b))
}

/// Like browsers, with help for addresses that were written without a scheme.
fn absolute(address: &str, base: Option<&Url>) -> Option<Url> {
    let address = address.trim_matches(|c: char| c.is_whitespace() || c.is_control());
    if address.is_empty() || address.starts_with('#') || address.len() > MAX_LINK {
        return None;
    }
    if address
        .get(..4)
        .is_some_and(|w| w.eq_ignore_ascii_case("www."))
    {
        return Url::parse(&format!("https://{address}")).ok();
    }
    match (Url::parse(address), base) {
        (Ok(url), _) => Some(url),
        (Err(_), Some(base)) => base.join(address).ok(),
        (Err(_), None) if address.starts_with("//") => Url::parse(&format!("https:{address}")).ok(),
        _ => None,
    }
}

/// The base of relative addresses, from `<base href>`.
pub(crate) fn base(href: &str) -> Option<Url> {
    let url = Url::parse(href.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

/// Where the app serves a part of a message, for pictures. Ids from JMAP, Graph and EWS can contain
/// any character, so they are percent-encoded.
pub fn part_url(resource_base: &str, message_id: MessageId, part: &str) -> String {
    let mut url = format!("{resource_base}/part/{message_id}/");
    for b in part.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            url.push(char::from(b));
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

/// The inverse of [`part_url`], for the path of a request, starting with `/part/`.
pub fn parse_part_path(path: &str) -> Option<(MessageId, String)> {
    let (id, part) = path.strip_prefix("/part/")?.split_once('/')?;
    let part = percent_decode(part).into_owned();
    (!part.is_empty()).then_some((MessageId(id.parse().ok()?), part))
}

/// Makes addresses of remote pictures that the engine is allowed to fetch. Without the key nobody
/// can make one, so a message cannot have the engine fetch something of its own choice.
#[derive(Clone, Copy)]
pub struct ImageKey<'a>(pub &'a [u8]);

impl ImageKey<'_> {
    fn mac(&self, message_id: MessageId, url: &str) -> Option<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.0).ok()?;
        mac.update(&message_id.0.to_be_bytes());
        mac.update(url.as_bytes());
        Some(mac)
    }

    /// The address under which the picture at `url` is shown in this message.
    pub fn sign(&self, resource_base: &str, message_id: MessageId, url: &str) -> Option<String> {
        let mac = self.mac(message_id, url)?.finalize().into_bytes();
        let mac = URL_SAFE_NO_PAD.encode(mac.get(..MAC_BYTES)?);
        let url = URL_SAFE_NO_PAD.encode(url);
        Some(format!("{resource_base}/img/{message_id}/{mac}/{url}"))
    }

    /// Checks the path of a request, starting with `/img/`, and returns what to fetch.
    pub fn verify(&self, path: &str) -> Option<(MessageId, String)> {
        let (message_id, mac, url) = split_image_path(path)?;
        let mac = URL_SAFE_NO_PAD
            .decode(mac)
            .ok()
            .filter(|m| m.len() == MAC_BYTES)?;
        self.mac(message_id, &url)?
            .verify_truncated_left(&mac)
            .ok()?;
        Some((message_id, url))
    }
}

fn split_image_path(path: &str) -> Option<(MessageId, &str, String)> {
    let mut pieces = path.strip_prefix("/img/")?.split('/');
    let (id, mac, url) = (pieces.next()?, pieces.next()?, pieces.next()?);
    if pieces.next().is_some() {
        return None;
    }
    let url = String::from_utf8(URL_SAFE_NO_PAD.decode(url).ok()?).ok()?;
    Some((MessageId(id.parse().ok()?), mac, url))
}

/// The original address in the path of one of ours. It is not verified, because in a message we
/// send it is no more than any other address the user could have typed.
pub(crate) fn original_image(path: &str) -> Option<String> {
    split_image_path(path).map(|(_, _, url)| url)
}

/// What to do with a picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Picture {
    Show(String),
    /// On the web, and shown through the app.
    Proxied {
        shown: String,
        original: String,
    },
    /// On the web, and the user has not agreed to load it.
    Blocked(String),
    Tracker,
    /// Not a picture we can show.
    Missing,
}

impl Picture {
    pub(crate) fn shown(self) -> Option<String> {
        match self {
            Self::Show(url) | Self::Proxied { shown: url, .. } => Some(url),
            _ => None,
        }
    }
}

/// Decides about the pictures of one message and keeps count.
pub(crate) struct Pictures<'a> {
    pub message_id: MessageId,
    pub resource_base: &'a str,
    pub parts: &'a [RemotePart],
    /// Set if remote pictures may be loaded.
    pub key: Option<ImageKey<'a>>,
    /// Ids of the parts that are shown, in order of appearance.
    pub used_parts: Vec<String>,
    hasher: RandomState,
    blocked: HashSet<u64>,
    trackers: HashSet<u64>,
}

impl<'a> Pictures<'a> {
    pub(crate) fn new(
        message_id: MessageId,
        resource_base: &'a str,
        parts: &'a [RemotePart],
        key: Option<ImageKey<'a>>,
    ) -> Self {
        Self {
            message_id,
            resource_base,
            parts,
            key,
            used_parts: Vec::new(),
            hasher: RandomState::new(),
            blocked: HashSet::new(),
            trackers: HashSet::new(),
        }
    }

    /// Different pictures that were left out.
    pub(crate) fn blocked(&self) -> u32 {
        u32::try_from(self.blocked.len()).unwrap_or(u32::MAX)
    }

    pub(crate) fn trackers(&self) -> u32 {
        u32::try_from(self.trackers.len()).unwrap_or(u32::MAX)
    }

    /// `invisible`: it takes no space, which only makes sense if loading it is the purpose.
    pub(crate) fn resolve(&mut self, src: &str, base: Option<&Url>, invisible: bool) -> Picture {
        let src = src.trim();
        let scheme_is = |s: &str| {
            src.get(..s.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(s))
        };
        if scheme_is("cid:") {
            return self.embedded(src.get(4..).unwrap_or_default());
        }
        if let Some(id) = src.strip_prefix(PART_SCHEME) {
            let found = self.parts.iter().any(|p| p.id == id);
            return if found {
                self.show_part(id)
            } else {
                Picture::Missing
            };
        }
        if scheme_is("data:") {
            return data(src).map_or(Picture::Missing, |d| Picture::Show(d.into_owned()));
        }
        let Some((url, tracker)) = remote(src, base, invisible) else {
            return self.embedded(src);
        };
        // Our own server is not on the web, and only we may point there.
        if url.starts_with(self.resource_base) && !self.resource_base.is_empty() {
            return Picture::Missing;
        }
        let hash = self.hasher.hash_one(&url);
        if tracker {
            self.trackers.insert(hash);
            return Picture::Tracker;
        }
        let shown = self
            .key
            .and_then(|k| k.sign(self.resource_base, self.message_id, &url));
        match shown {
            Some(shown) => Picture::Proxied {
                shown,
                original: url,
            },
            None => {
                self.blocked.insert(hash);
                Picture::Blocked(url)
            }
        }
    }

    fn show_part(&mut self, id: &str) -> Picture {
        if !self.used_parts.iter().any(|p| p == id) {
            self.used_parts.push(id.to_owned());
        }
        Picture::Show(part_url(self.resource_base, self.message_id, id))
    }

    /// A part by its Content-ID or, as some senders have it, by its file name.
    fn embedded(&mut self, reference: &str) -> Picture {
        let decoded = percent_decode(reference);
        let names = [reference, &decoded];
        let is_picture = |p: &&RemotePart| {
            is_web_image(&p.mime) || (p.mime == "application/octet-stream" && p.name.is_some())
        };
        let same = |a: Option<&str>, b: &str| {
            a.is_some_and(|a| !b.is_empty() && a.eq_ignore_ascii_case(b))
        };
        let mut pictures = self.parts.iter().filter(is_picture);
        let found = pictures
            .clone()
            .find(|p| names.iter().any(|n| same(p.content_id.as_deref(), n)))
            .or_else(|| pictures.find(|p| names.iter().any(|n| same(p.name.as_deref(), n))));
        match found.map(|p| p.id.clone()) {
            Some(id) => self.show_part(&id),
            None => Picture::Missing,
        }
    }
}

pub(crate) fn percent_decode(s: &str) -> Cow<'_, str> {
    if !s.contains('%') {
        return Cow::Borrowed(s);
    }
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.as_bytes();
    while let Some((&b, rest)) = bytes.split_first() {
        let hex = rest
            .get(..2)
            .filter(|h| b == b'%' && h.iter().all(u8::is_ascii_hexdigit));
        let hex = hex.and_then(|h| std::str::from_utf8(h).ok());
        let value = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
        match value {
            Some(v) => {
                out.push(v);
                bytes = rest.get(2..).unwrap_or_default();
            }
            None => {
                out.push(b);
                bytes = rest;
            }
        }
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

/// Accepts pictures that are part of the document itself, in formats that cannot contain anything
/// else.
pub(crate) fn data(url: &str) -> Option<Cow<'_, str>> {
    let (head, payload) = url.split_once(',')?;
    let mut fields = head
        .get(5..)?
        .split(';')
        .map(|f| f.trim().to_ascii_lowercase());
    let mime = fields.next().filter(|m| is_web_image(m))?;
    if fields.next_back().as_deref() != Some("base64") {
        return None;
    }
    let is_base64 = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=');
    let mut out = format!("data:{mime};base64,");
    if payload.bytes().all(is_base64) {
        if head.len() + 1 == out.len() && url.starts_with(&out) {
            return Some(Cow::Borrowed(url));
        }
        out.push_str(payload);
        return Some(Cow::Owned(out));
    }
    // Line breaks and percent-encoding are fine, anything else is not base64.
    let payload = percent_decode(payload);
    for c in payload.chars().filter(|c| !c.is_ascii_whitespace()) {
        if !u8::try_from(c).is_ok_and(is_base64) {
            return None;
        }
        out.push(c);
    }
    Some(Cow::Owned(out))
}

/// Type and content of what [`data`] returned.
pub(crate) fn decode_data(url: &str) -> Option<(String, Vec<u8>)> {
    let (mime, payload) = url.strip_prefix("data:")?.split_once(";base64,")?;
    // Padding is often missing.
    let bytes = STANDARD_NO_PAD_INDIFFERENT.decode(payload).ok()?;
    (!bytes.is_empty()).then(|| (mime.to_owned(), bytes))
}

const STANDARD_NO_PAD_INDIFFERENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Candidates of a `srcset` with their descriptors.
pub(crate) fn srcset(value: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = value;
    while out.len() < 6 {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let (url, after) = rest.split_at_checked(end).unwrap_or((rest, ""));
        let (descriptor, next) = if url.ends_with(',') {
            ("", after)
        } else {
            after.split_once(',').unwrap_or((after, ""))
        };
        out.push((url.trim_end_matches(','), descriptor.trim()));
        rest = next;
    }
    out
}

/// Services whose pictures only report that a message was opened.
const TRACKER_HOSTS: &[&str] = &[
    "2o7.net",
    "awstrack.me",
    "bl-1.com",
    "ctrk.klclick.com",
    "demdex.net",
    "doubleclick.net",
    "emltrk.com",
    "getnotify.com",
    "google-analytics.com",
    "mailfoogae.appspot.com",
    "mailstat.us",
    "mailtrack.io",
    "mltrk.io",
    "omtrdc.net",
    "pixel.watch",
    "pixel.app.returnpath.net",
    "r.superhuman.com",
    "readnotify.com",
    "scorecardresearch.com",
    "sidekickopen.com",
    "t.hubspotemail.net",
    "t.sidekickopen.com",
    "t.yesware.com",
    "track.customer.io",
    "track.hubspot.com",
    "track.mixmax.com",
    "trk.klaviyomail.com",
];

/// Parts of the path that services use on the domains of their customers.
const TRACKER_PATHS: &[&str] = &[
    "/__ptq.gif",
    "/e/open",
    "/email_open_log_pic.php",
    "/emimp/",
    "/open.aspx",
    "/open.gif",
    "/open.php",
    "/open_pixel",
    "/on.jsp",
    "/pixel.gif",
    "/pixel.png",
    "/t/open",
    "/track/open",
    "/trackopen",
    "/tracking/open",
    "/wf/open",
];

fn is_tracker(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let known = TRACKER_HOSTS.iter().any(|t| {
        host.strip_suffix(t)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    });
    if known {
        return true;
    }
    let path = url.path().to_ascii_lowercase();
    TRACKER_PATHS.iter().any(|t| path.contains(t))
        || (host.ends_with("facebook.com") && path == "/tr")
        || (path.starts_with("/t/") && path.ends_with("/o.gif"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{PartRole, TransferEncoding};

    fn part(id: &str, mime: &str, cid: Option<&str>, name: Option<&str>) -> RemotePart {
        RemotePart {
            id: id.into(),
            mime: mime.into(),
            charset: None,
            encoding: TransferEncoding::Base64,
            name: name.map(str::to_owned),
            size: 1,
            content_id: cid.map(str::to_owned),
            role: PartRole::Inline,
            in_text: false,
            in_html: false,
        }
    }

    #[test]
    fn links_are_normalised() {
        let base = base("https://news.example/2024/");
        let get = |s| link(s, base.as_ref(), Links::Received);
        for (href, want) in [
            ("https://example.com", "https://example.com/"),
            (" HTTPS://Example.COM/a b ", "https://example.com/a%20b"),
            ("//example.com/x", "https://example.com/x"),
            ("www.example.com:443/x", "https://www.example.com/x"),
            ("../up", "https://news.example/up"),
            (
                "https://bank.example@evil.example/",
                "https://evil.example/",
            ),
            (
                "https://bank.example:x@evil.example/",
                "https://evil.example/",
            ),
            ("ht\ntps://exa\tmple.com/", "https://example.com/"),
            ("https:\\\\example.com\\a", "https://example.com/a"),
            (
                "mailto:a@example.com?subject=x",
                "mailto:a@example.com?subject=x",
            ),
            (
                "https://b\u{fc}cher.example/",
                "https://xn--bcher-kva.example/",
            ),
        ] {
            assert_eq!(get(href).as_deref(), Some(want), "{href:?}");
        }
    }

    #[test]
    fn everything_else_is_no_link() {
        for href in [
            "",
            "#top",
            " # ",
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "java\nscript:alert(1)",
            "\u{1}javascript:alert(1)",
            "vbscript:x",
            "data:text/html,<script>",
            "file:///etc/passwd",
            "about:blank",
            "blob:https://x",
            "ftp://example.com",
            "view-source:https://x.org",
            "pr-link:1/2",
            "smb://x/y",
            "ms-msdt:/id",
            "tel:+1",
            "/relative",
            "x",
            "http://",
        ] {
            assert_eq!(link(href, None, Links::Received), None, "{href:?}");
        }
        assert_eq!(
            link("tel:+1 234", None, Links::Written).as_deref(),
            Some("tel:+1 234")
        );
        assert!(
            link(
                &format!("https://x.org/{}", "a".repeat(20_000)),
                None,
                Links::Received
            )
            .is_none()
        );
    }

    #[test]
    fn embedded_pictures_are_found_by_content_id_or_name() {
        let parts = [
            part("1.2", "image/png", Some("Logo@x"), None),
            part("2", "image/jpeg", None, Some("photo 1.jpg")),
            part("3", "text/html", Some("page"), None),
            part("4", "image/svg+xml", Some("vector"), None),
        ];
        let mut p = Pictures::new(MessageId(7), "app://r", &parts, None);
        for (src, id) in [
            ("cid:Logo@x", "1.2"),
            ("CID:logo%40X", "1.2"),
            ("cid:photo%201.jpg", "2"),
            ("photo 1.jpg", "2"),
            ("x-pr-part:2", "2"),
        ] {
            let want = Picture::Show(format!("app://r/part/7/{id}"));
            assert_eq!(p.resolve(src, None, false), want, "{src}");
        }
        for src in [
            "cid:",
            "cid:none",
            "cid:page",
            "cid:vector",
            "x-pr-part:9",
            "",
            "x.png",
        ] {
            assert_eq!(p.resolve(src, None, false), Picture::Missing, "{src}");
        }
        assert_eq!(p.used_parts, ["1.2", "2"]);
        assert_eq!((p.blocked(), p.trackers()), (0, 0));
    }

    #[test]
    fn remote_pictures_are_blocked_and_counted_once() {
        let mut p = Pictures::new(MessageId(7), "app://r", &[], None);
        for src in [
            "https://x.org/a.png",
            "https://X.org/a.png",
            "//x.org/a.png",
            "http://x.org/b.png",
        ] {
            assert!(
                matches!(p.resolve(src, None, false), Picture::Blocked(_)),
                "{src}"
            );
        }
        assert_eq!(p.blocked(), 2);
        let base = base("https://x.org/n/");
        assert_eq!(
            p.resolve("c.png", base.as_ref(), false),
            Picture::Blocked("https://x.org/n/c.png".into())
        );
        for src in [
            "https://x\"y.org/a.png",
            "http://x.org(a)/",
            "ftp://x.org/a.png",
            "file:///a.png",
            "javascript:x",
            "app://r/part/8/1",
            "app://r/img/1/x/y",
        ] {
            assert_eq!(p.resolve(src, None, false), Picture::Missing, "{src}");
        }
        let mut http = Pictures::new(MessageId(7), "http://127.0.0.1:8/r", &[], None);
        assert_eq!(
            http.resolve("http://127.0.0.1:8/r/part/9/1", None, false),
            Picture::Missing
        );
    }

    #[test]
    fn trackers_are_recognised_and_never_shown() {
        let key = ImageKey(b"key");
        let mut p = Pictures::new(MessageId(7), "app://r", &[], Some(key));
        for src in [
            "https://news.us1.list-manage.com/track/open.php?u=1&id=2",
            "https://u1.ct.sendgrid.net/wf/open?upn=x",
            "https://mailtrack.io/trace/mail/x.png",
            "https://a.b.mltrk.io/x",
            "http://www.google-analytics.com/collect?v=1",
            "https://www.facebook.com/email_open_log_pic.php?mid=1",
            "https://r20.rs6.net/on.jsp?ca=1",
            "https://shop.cmail19.com/t/j-o-abc/o.gif",
            "https://click.x.org/open.aspx?ffcb=1",
            "https://www.linkedin.com/emimp/ip_x.gif",
        ] {
            assert_eq!(p.resolve(src, None, false), Picture::Tracker, "{src}");
        }
        assert_eq!(
            p.resolve("https://x.org/logo.png", None, true),
            Picture::Tracker
        );
        assert_eq!((p.blocked(), p.trackers()), (0, 11));
        for src in [
            "https://notmailtrack.io/a.png",
            "https://x.org/opening.png",
            "https://x.org/track.png",
        ] {
            assert!(
                matches!(p.resolve(src, None, false), Picture::Proxied { .. }),
                "{src}"
            );
        }
    }

    #[test]
    fn signed_addresses_cannot_be_changed_or_used_elsewhere() {
        let key = ImageKey(b"secret");
        let url = "https://x.org/a.png?b=c&d=\u{e4}";
        let signed = key.sign("app://r", MessageId(7), url).unwrap();
        let path = signed.strip_prefix("app://r").unwrap();
        assert_eq!(key.verify(path), Some((MessageId(7), url.to_owned())));
        assert_eq!(original_image(path).as_deref(), Some(url));
        assert_eq!(ImageKey(b"other").verify(path), None);
        assert_eq!(key.verify(&path.replacen("/7/", "/8/", 1)), None);
        let other = key
            .sign("app://r", MessageId(7), "https://x.org/b.png")
            .unwrap();
        let (_, other_url) = other.rsplit_once('/').unwrap();
        let (prefix, _) = path.rsplit_once('/').unwrap();
        assert_eq!(key.verify(&format!("{prefix}/{other_url}")), None);
        for bad in [
            "",
            "/img/",
            "/img/7",
            "/img/7//",
            "/img/7/AAAA/aHR0cA",
            "/part/7/1",
            "/img/x/y/z",
            &format!("{path}/x"),
        ] {
            assert_eq!(key.verify(bad), None, "{bad}");
        }
    }

    #[test]
    fn part_ids_can_contain_anything() {
        for id in ["1.2", "AAMk/x+y=", "a b?c#d%e", "\u{e4}"] {
            let url = part_url("app://r", MessageId(7), id);
            assert!(!url.contains([' ', '?', '#', '+']), "{url}");
            let path = url.strip_prefix("app://r").unwrap();
            assert_eq!(parse_part_path(path), Some((MessageId(7), id.to_owned())));
        }
        for bad in ["/part/", "/part/7", "/part/7/", "/part/x/1", "/img/7/1", ""] {
            assert_eq!(parse_part_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn data_urls_are_only_pictures() {
        assert_eq!(
            data("data:image/png;base64,AAAA").as_deref(),
            Some("data:image/png;base64,AAAA")
        );
        assert_eq!(
            data("DATA:IMAGE/GIF; base64,A A\nA%3D").as_deref(),
            Some("data:image/gif;base64,AAA=")
        );
        assert_eq!(
            data("data:image/png;charset=x;base64,AA").as_deref(),
            Some("data:image/png;base64,AA")
        );
        for bad in [
            "data:text/html;base64,AAAA",
            "data:image/svg+xml;base64,AAAA",
            "data:image/png,AAAA",
            "data:image/png;base64,\"><script>",
            "data:;base64,AA",
            "data:",
            "data:image/png;base64,\u{e4}",
        ] {
            assert_eq!(data(bad), None, "{bad}");
        }
    }

    #[test]
    fn srcset_candidates() {
        assert_eq!(
            srcset("a.png, b.png 2x,c.png  300w , "),
            [("a.png", ""), ("b.png", "2x"), ("c.png", "300w")]
        );
        assert_eq!(
            srcset("https://x.org/a,b.png 1x"),
            [("https://x.org/a,b.png", "1x")]
        );
        assert!(srcset(" , ").is_empty());
        assert_eq!(srcset(&"a 1x,".repeat(1000)).len(), 6);
    }
}
