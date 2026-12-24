//! Services between a link and the page it leads to.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use url::{Url, form_urlencoded};

/// Where a link leads after all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Way {
    /// The last address that can be known.
    pub to: Url,
    /// What happens there.
    pub then: Then,
    /// A guard is on the way.
    pub guarded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Then {
    /// It is the page, as far as one can tell.
    Arrived,
    /// A service that passes visitors on without saying where to. It counts them or makes long addresses
    /// short.
    PassedOn,
    /// A guard that looks at the page before it lets anybody through, but does not say which one it is.
    Checked,
}

/// Firewalls for mail replace every link by one to themselves, and some web sites do so with links that lead
/// away from them. Such a link shows one address and leads to another, but it is not up to anything.
pub(super) fn way(url: &Url) -> Way {
    let mut way = Way {
        to: url.clone(),
        then: Then::Arrived,
        guarded: false,
    };
    // One can lead to the next: a message that has passed two firewalls.
    for _ in 0..4 {
        let host = way.to.host_str().unwrap_or_default();
        let service = SERVICES.iter().find(|s| s.is_at(host, way.to.path()));
        way.guarded |= service.is_some_and(|s| s.guard);
        match service.and_then(|s| s.target(&way.to)) {
            Some(target) => way.to = target,
            None => {
                if service.is_some_and(|s| s.guard) {
                    way.then = Then::Checked;
                } else if is_or_below(host, SHORTENERS) || mailer(host).is_some() {
                    way.then = Then::PassedOn;
                }
                break;
            }
        }
    }
    way
}

struct Service {
    /// The host, or its end if it begins with a dot. Alternatives are separated by blanks.
    host: &'static str,
    path: &'static str,
    target: Target,
    /// It protects the reader of the message, and somebody other than the sender has put it there.
    guard: bool,
}

/// Where the address of a service has that of the page.
enum Target {
    /// In one of these parameters.
    In(&'static [&'static str]),
    /// In this parameter, with other signs in place of `%` and `/` (Proofpoint).
    Mangled(&'static str),
    /// In this parameter, in base64.
    Base64(&'static str),
    /// Only the host, in this parameter.
    Domain(&'static str),
    /// Between two of these in the path.
    Between(&'static str, &'static str),
    /// Behind this in the path, up to the next slash.
    Segment(&'static str),
    /// It is the last part of the path.
    Last,
    /// Only the host, in front of that of the service.
    Below,
    /// Nowhere.
    Hidden,
}

const fn guard(host: &'static str, path: &'static str, target: Target) -> Service {
    Service {
        host,
        path,
        target,
        guard: true,
    }
}
const fn exit(host: &'static str, path: &'static str, target: Target) -> Service {
    Service {
        host,
        path,
        target,
        guard: false,
    }
}

const SERVICES: &[Service] = &[
    // Microsoft Defender
    guard(
        ".safelinks.protection.outlook.com .safelinks.protection.office365.us",
        "/",
        Target::In(&["url"]),
    ),
    guard(
        "statics.teams.cdn.office.net",
        "/evergreen-assets/safelinks/",
        Target::In(&["url"]),
    ),
    // Proofpoint
    guard("urldefense.proofpoint.com", "/v1/url", Target::In(&["u"])),
    guard("urldefense.proofpoint.com", "/v2/url", Target::Mangled("u")),
    guard(
        "urldefense.com urldefense.us urldefense.proofpoint.com",
        "/v3/",
        Target::Between("__", "__;"),
    ),
    // Barracuda
    guard("linkprotect.cudasvc.com", "/", Target::In(&["a"])),
    // Mimecast says as much as the administrator allows.
    guard(
        ".mimecast.com .mimecastprotect.com",
        "/s/",
        Target::Domain("domain"),
    ),
    // Cisco
    guard("secure-web.cisco.com", "/", Target::Last),
    // Sophos
    guard(".protection.sophos.com", "/", Target::Base64("u")),
    // Trend Micro
    guard(".trendmicro.com", "/wis/clicktime/", Target::In(&["url"])),
    // Symantec, Trellix (FireEye), Trustwave, Vade, Zix, Libraesva
    guard("clicktime.symantec.com", "/", Target::In(&["u"])),
    guard(".fireeye.com", "/url", Target::In(&["u"])),
    guard(".fireeye.com", "/v1/url", Target::In(&["u"])),
    guard("scanmail.trustwave.com", "/", Target::In(&["u"])),
    guard("antiphishing.vadesecure.com", "/", Target::In(&["u"])),
    guard("link.edgepilot.com", "/s/", Target::In(&["u"])),
    guard("urlsand.esvalabs.com", "/", Target::In(&["u"])),
    // Check Point
    guard(
        "protect.checkpoint.com url.avanan.click",
        "/v2/",
        Target::Between("___", "___"),
    ),
    guard(".url-protection.com", "/v1/url", Target::In(&["o", "url"])),
    // INKY names the host only, Hornetsecurity and Intermedia nothing at all.
    guard("shared.outlook.inky.com", "/link", Target::Domain("domain")),
    guard(
        "atpscan.global.hornetsecurity.com url.emailprotection.link",
        "/",
        Target::Hidden,
    ),
    // Companies let their people work through Microsoft Defender for Cloud Apps. Whoever copies an address there
    // copies it with this end.
    exit(".mcas.ms", "/", Target::Below),
    // Web sites that show the way out.
    exit(
        "www.google.com google.com",
        "/url",
        Target::In(&["q", "url"]),
    ),
    exit("www.youtube.com", "/redirect", Target::In(&["q"])),
    exit(
        "l.facebook.com lm.facebook.com l.messenger.com",
        "/l.php",
        Target::In(&["u"]),
    ),
    exit("l.instagram.com", "/", Target::In(&["u"])),
    exit("l.wl.co", "/l", Target::In(&["u"])),
    exit("www.linkedin.com", "/redir/", Target::In(&["url"])),
    exit("www.linkedin.com", "/safety/go", Target::In(&["url"])),
    exit("slack-redir.net", "/link", Target::In(&["url"])),
    exit(
        "steamcommunity.com",
        "/linkfilter/",
        Target::In(&["u", "url"]),
    ),
    exit(".awstrack.me", "/", Target::Segment("/L0/")),
    exit(
        "emails.azure.microsoft.com .safelink.emails.azure.net",
        "/redirect/",
        Target::In(&["destination"]),
    ),
];

/// Services that send newsletters for others and count the readers. Each with all its names: those that links
/// lead to, and those that stand in the header of what they send.
const MAILERS: &[&[&str]] = &[
    // ActiveCampaign
    &[
        "acemlna.com",
        "acemlnb.com",
        "acemlnc.com",
        "activehosted.com",
    ],
    // Amazon
    &["awstrack.me", "amazonses.com"],
    &["beehiiv.com"],
    // Brevo
    &[
        "sendibm1.com",
        "sendibm3.com",
        "sendibt2.com",
        "sendibt3.com",
        "sendinblue.com",
    ],
    // Campaign Monitor
    &[
        "cmail19.com",
        "cmail20.com",
        "createsend.com",
        "createsend1.com",
    ],
    &["cleverreach.com"],
    &["constantcontact.com", "rs6.net", "ccsend.com"],
    &["customeriomail.com", "customer.io"],
    &["emarsys.net"],
    &["emltrk.com"],
    &["getresponse.com"],
    &["hubspotemail.net", "hubspotlinks.com"],
    &["intercom-mail.com"],
    // Klaviyo
    &[
        "klaviyomail.com",
        "klclick.com",
        "klclick1.com",
        "klclick2.com",
        "kmail-lists.com",
    ],
    // Mailchimp
    &[
        "list-manage.com",
        "mailchi.mp",
        "mandrillapp.com",
        "mcsv.net",
        "mcdlv.net",
        "rsgsv.net",
    ],
    &["mailgun.org", "mailgun.net"],
    &["mailjet.com", "mjt.lu"],
    // Marketo
    &["mktomail.com"],
    &["newsletter2go.com"],
    // Salesforce
    &["exacttarget.com", "exct.net", "pardot.com"],
    &["sendgrid.net"],
    &[
        "sparkpostmail.com",
        "sparkpostmail2.com",
        "sparkpostmail3.com",
    ],
];

/// They make long addresses short, for everybody.
const SHORTENERS: &[&str] = &[
    "bit.ly",
    "buff.ly",
    "cutt.ly",
    "goo.gl",
    "is.gd",
    "lnkd.in",
    "ow.ly",
    "rb.gy",
    "rebrand.ly",
    "t.co",
    "t.ly",
    "tiny.cc",
    "tinyurl.com",
    "trib.al",
    "v.gd",
];

fn mailer(host: &str) -> Option<&'static [&'static str]> {
    MAILERS
        .iter()
        .copied()
        .find(|names| is_or_below(host, names))
}

/// Both belong to one service that sends newsletters for others.
pub(super) fn is_same_mailer(a: &str, b: &str) -> bool {
    mailer(a).is_some_and(|names| is_or_below(b, names))
}

fn is_or_below(host: &str, sites: &[&str]) -> bool {
    let mut rest = sites.iter().filter_map(|site| host.strip_suffix(*site));
    rest.any(|rest| rest.is_empty() || rest.ends_with('.'))
}

impl Service {
    fn is_at(&self, host: &str, path: &str) -> bool {
        let is = |h: &str| {
            if h.starts_with('.') {
                host.ends_with(h)
            } else {
                host == h
            }
        };
        self.host.split(' ').any(is) && path.starts_with(self.path)
    }

    fn target(&self, url: &Url) -> Option<Url> {
        let parameter = |names: &[&str]| {
            url.query_pairs()
                .find(|(name, _)| names.contains(&name.as_ref()))
                .map(|(_, value)| value.into_owned())
        };
        let text = match self.target {
            Target::In(names) => parameter(names)?,
            Target::Mangled(name) => {
                decoded(&parameter(&[name])?.replace('-', "%").replace('_', "/"))
            }
            Target::Base64(name) => from_base64(&parameter(&[name])?)?,
            Target::Domain(name) => format!("https://{}/", parameter(&[name])?),
            // With everything that follows the path, because the other address may have a query of its own.
            Target::Between(start, end) => {
                let rest = url.as_str().split_once(start)?.1;
                rest.split_once(end)
                    .map_or(rest, |(inner, _)| inner)
                    .to_owned()
            }
            Target::Segment(start) => decoded(url.path().split_once(start)?.1.split('/').next()?),
            Target::Last => decoded(url.path().rsplit('/').next()?),
            Target::Below => format!("https://{}/", url.host_str()?.strip_suffix(self.host)?),
            Target::Hidden => return None,
        };
        let target = Url::parse(text.trim())
            .ok()
            .filter(|t| matches!(t.scheme(), "http" | "https"))?;
        // Letters that are not ASCII have been replaced by stars. It is not known by which ones.
        target
            .host_str()
            .is_some_and(|host| !host.contains('*'))
            .then_some(target)
    }
}

fn decoded(text: &str) -> String {
    // A plus sign becomes a blank, but there is none in a host.
    form_urlencoded::parse(text.as_bytes())
        .next()
        .map(|(first, _)| first.into_owned())
        .unwrap_or_default()
}

fn from_base64(text: &str) -> Option<String> {
    // Decoding the query has made a blank of every plus sign.
    let text = text
        .trim_end_matches('=')
        .replace([' ', '-'], "+")
        .replace('_', "/");
    String::from_utf8(STANDARD_NO_PAD.decode(text).ok()?).ok()
}
