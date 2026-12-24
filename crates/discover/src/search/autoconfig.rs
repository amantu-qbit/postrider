//! Reads the configuration files that Thunderbird introduced (draft-ietf-mailmaint-autoconfig).
//!
//! As the draft asks: a part that is incomplete or unknown is skipped, and the others still count.
//! Servers without encryption are left out, and so are ways to sign in that this program does not have.

use super::{
    plan::{Named, Plan, Preference, add, encrypted_first, web_address},
    xml::{self, Element},
};
use crate::address::Address;
use pr_types::TlsMode;

/// Whose files to ask for, in the order of preference. `domain` is that of the address or the one
/// whose servers receive its mail.
pub(crate) fn addresses(domain: &str, who: Option<&Address>) -> Vec<String> {
    let query = who.map_or_else(String::new, |who| {
        let address: String = url::form_urlencoded::byte_serialize(who.full().as_bytes()).collect();
        format!("?emailaddress={address}")
    });
    vec![
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml{query}"),
        format!("https://autoconfig.{domain}/.well-known/client-autoconfig.xml{query}"),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
    ]
}

/// The entry of Thunderbird's database for a domain. It hears nothing but the domain.
pub(crate) fn database(domain: &str) -> String {
    format!("https://autoconfig.thunderbird.net/v1.1/{domain}")
}

/// `None` if this is not such a file or names nothing usable.
pub(crate) fn read(file: &[u8], who: &Address) -> Option<Plan> {
    let root = xml::parse(file).filter(|r| r.name == "clientConfig")?;
    let provider = root.all("emailProvider").next()?;
    let mut plan = Plan::default();
    let mut browser = None;
    for server in provider.all("incomingServer") {
        let sign_in = SignIns::of(server);
        if !sign_in.usable() {
            continue;
        }
        let known = match server
            .attribute("type")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "imap" => {
                add(&mut plan.imap, named(server, who));
                true
            }
            "pop3" => {
                add(&mut plan.pop3, named(server, who));
                false
            }
            "jmap" => {
                plan.jmap = plan.jmap.or_else(|| address(server, "url", who));
                true
            }
            "ews" => {
                plan.ews = plan.ews.or_else(|| address(server, "url", who));
                false
            }
            // The older form.
            "exchange" => {
                plan.ews = plan.ews.or_else(|| address(server, "ewsURL", who));
                false
            }
            _ => false,
        };
        if known {
            browser.get_or_insert(sign_in.preference());
        }
    }
    for server in provider.all("outgoingServer") {
        if server
            .attribute("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("smtp"))
            && SignIns::of(server).usable()
        {
            add(&mut plan.smtp, named(server, who));
        }
    }
    let filters = root.all("setupServer").chain(provider.all("setupServer"));
    plan.sieve = filters
        .filter(|s| {
            s.attribute("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("managesieve"))
        })
        .find_map(|s| named(s, who));
    plan.issuer = root
        .all("oAuth2")
        .chain(provider.all("oAuth2"))
        .find_map(|o| {
            let issuer = expand(o.text_of("issuer")?, who)?;
            // Older files have the bare name.
            let issuer = if issuer.contains("://") {
                issuer
            } else {
                format!("https://{issuer}")
            };
            web_address(&issuer).map(|_| issuer)
        });
    plan.browser = browser.unwrap_or_default();
    for list in [&mut plan.imap, &mut plan.pop3, &mut plan.smtp] {
        encrypted_first(list);
    }
    (!plan.is_empty()).then_some(plan)
}

/// The ways to sign in that a server lists, in the order of the file.
struct SignIns {
    /// Whether it has any, as the element is not always there.
    listed: bool,
    password: Option<usize>,
    browser: Option<usize>,
}

impl SignIns {
    fn of(server: &Element) -> Self {
        let mut found = Self {
            listed: false,
            password: None,
            browser: None,
        };
        for (i, way) in server.all("authentication").enumerate() {
            found.listed = true;
            match way.text.to_ascii_lowercase().as_str() {
                // The last ones are names of SASL and HTTP, which the draft allows as well.
                "password-cleartext" | "password-encrypted" | "plain" | "login" | "basic"
                | "http-basic" | "digest" | "cram-md5" | "scram-sha-1" | "scram-sha-1-plus"
                | "scram-sha-256" | "scram-sha-256-plus" | "ntlm" => {
                    found.password = found.password.or(Some(i));
                }
                "oauth2" | "oauthbearer" | "xoauth2" | "bearer" => {
                    found.browser = found.browser.or(Some(i))
                }
                _ => {}
            }
        }
        found
    }

    fn usable(&self) -> bool {
        !self.listed || self.password.is_some() || self.browser.is_some()
    }

    fn preference(&self) -> Preference {
        match (self.browser, self.password) {
            (Some(_), None) => Preference::BrowserOnly,
            (Some(browser), Some(password)) if browser < password => Preference::BrowserFirst,
            _ => Preference::PasswordFirst,
        }
    }
}

fn named(server: &Element, who: &Address) -> Option<Named> {
    let tls = match server.text_of("socketType")?.to_ascii_uppercase().as_str() {
        "SSL" | "TLS" => TlsMode::Implicit,
        "STARTTLS" => TlsMode::StartTls,
        _ => return None,
    };
    let host = expand(server.text_of("hostname")?, who)?;
    let mut named = Named::new(&host, server.text_of("port")?.parse().ok()?, tls)?;
    if let Some(user) = server.text_of("username") {
        named.username = Some(expand(user, who)?).filter(|u| *u != who.full());
    }
    Some(named)
}

fn address(server: &Element, element: &str, who: &Address) -> Option<url::Url> {
    web_address(&expand(server.text_of(element)?, who)?)
}

/// Fills in the address. `None` for a text with other placeholders, which stand for questions to the
/// user, and for one that cannot be a name.
fn expand(text: &str, who: &Address) -> Option<String> {
    const MAX: usize = 1000;
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        let (name, after) = after.split_once('%')?;
        match name {
            "EMAILADDRESS" => out.push_str(&who.full()),
            "EMAILLOCALPART" => out.push_str(who.local()),
            "EMAILDOMAIN" => out.push_str(who.domain()),
            _ => return None,
        }
        rest = after;
        if out.len() > MAX {
            return None;
        }
    }
    out.push_str(rest);
    let plain = !out.is_empty()
        && out.len() <= MAX
        && !out.chars().any(|c| c.is_control() || c.is_whitespace());
    plain.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who() -> Address {
        Address::parse("Jo@example.com").unwrap()
    }

    fn file(servers: &str) -> Option<Plan> {
        let file = format!(
            "<clientConfig version='1.1'><emailProvider id='x'><domain>example.com</domain>{servers}</emailProvider></clientConfig>"
        );
        read(file.as_bytes(), &who())
    }

    fn server(kind: &str, host: &str, port: &str, socket: &str, more: &str) -> String {
        let tag = if kind == "smtp" {
            "outgoingServer"
        } else {
            "incomingServer"
        };
        format!(
            "<{tag} type='{kind}'><hostname>{host}</hostname><port>{port}</port><socketType>{socket}</socketType>{more}</{tag}>"
        )
    }

    #[test]
    fn a_complete_file_is_read() {
        let user = "<username>%EMAILADDRESS%</username><authentication>password-cleartext</authentication>";
        let plan = file(
            &[
                server("imap", "imap.example.com", "143", "STARTTLS", user),
                server("imap", "imap.example.com", "993", "SSL", user),
                server(
                    "pop3",
                    "pop.%EMAILDOMAIN%",
                    "995",
                    "SSL",
                    "<username>%EMAILLOCALPART%</username>",
                ),
                server("smtp", "SMTP.Example.com", "465", "SSL", user),
            ]
            .concat(),
        )
        .unwrap();
        // The one that is encrypted from the start goes first, whatever the order in the file.
        let ports: Vec<_> = plan.imap.iter().map(|s| (s.port, s.tls)).collect();
        assert_eq!(ports, [(993, TlsMode::Implicit), (143, TlsMode::StartTls)]);
        assert_eq!(plan.imap[0].username, None);
        assert_eq!(
            (plan.pop3[0].host.as_str(), plan.pop3[0].username.as_deref()),
            ("pop.example.com", Some("Jo"))
        );
        assert_eq!(plan.smtp[0].host, "smtp.example.com");
        assert_eq!(
            (plan.browser, plan.issuer),
            (Preference::PasswordFirst, None)
        );
    }

    #[test]
    fn a_broken_part_does_not_spoil_the_others() {
        let good = server("imap", "good.example.com", "993", "SSL", "");
        for bad in [
            server("imap", "bad.example.com", "143", "plain", ""),
            server("imap", "bad.example.com", "143", "", ""),
            server("imap", "bad.example.com", "0", "SSL", ""),
            server("imap", "bad.example.com", "99999", "SSL", ""),
            server("imap", "", "993", "SSL", ""),
            server("imap", "192.0.2.1", "993", "SSL", ""),
            server("imap", "bad example.com", "993", "SSL", ""),
            server(
                "imap",
                "bad.example.com",
                "993",
                "SSL",
                "<username>%CUSTOMER_NUMBER%</username>",
            ),
            server(
                "imap",
                "bad.example.com",
                "993",
                "SSL",
                "<username>50%</username>",
            ),
            server(
                "imap",
                "bad.example.com",
                "993",
                "SSL",
                "<authentication>GSSAPI</authentication>",
            ),
            server("owa", "bad.example.com", "993", "SSL", ""),
            "<incomingServer/>".into(),
            "<somethingNew type='imap'/>".into(),
        ] {
            let plan = file(&format!("{bad}{good}")).unwrap();
            let hosts: Vec<_> = plan.imap.iter().map(|s| s.host.as_str()).collect();
            assert_eq!(hosts, ["good.example.com"], "{bad}");
        }
    }

    #[test]
    fn other_files_are_not_settings() {
        for other in [
            "<html><body>Welcome</body></html>",
            "<clientConfig/>",
            "<clientConfig><emailProvider/></clientConfig>",
            "<Autodiscover xmlns='x'><Response/></Autodiscover>",
            "{}",
        ] {
            assert!(read(other.as_bytes(), &who()).is_none(), "{other}");
        }
        // Only a server for sending.
        assert!(file(&server("smtp", "smtp.example.com", "465", "SSL", "")).is_none());
    }

    #[test]
    fn the_order_of_the_ways_to_sign_in_is_kept() {
        let ways = |list: &[&str]| {
            let list: String = list
                .iter()
                .map(|w| format!("<authentication>{w}</authentication>"))
                .collect();
            file(&server("imap", "imap.example.com", "993", "SSL", &list)).map(|p| p.browser)
        };
        assert_eq!(
            ways(&["OAuth2", "password-cleartext"]),
            Some(Preference::BrowserFirst)
        );
        assert_eq!(
            ways(&["password-cleartext", "OAuth2"]),
            Some(Preference::PasswordFirst)
        );
        assert_eq!(ways(&["OAuth2"]), Some(Preference::BrowserOnly));
        assert_eq!(
            ways(&["GSSAPI", "password-encrypted"]),
            Some(Preference::PasswordFirst)
        );
        assert_eq!(ways(&["TLS-client-cert"]), None);
    }

    #[test]
    fn web_services_filters_and_the_issuer_are_read() {
        let file = b"<clientConfig><emailProvider>
            <incomingServer type='jmap'><url>https://jmap.example.com/session</url><authentication system='http'>Bearer</authentication></incomingServer>
            <incomingServer type='jmap'><url>https://second.example.com/</url></incomingServer>
            <incomingServer type='exchange'><ewsURL>https://x.example.com/EWS/Exchange.asmx</ewsURL></incomingServer>
            </emailProvider>
            <setupServer type='managesieve'><hostname>sieve.example.com</hostname><port>4190</port><socketType>STARTTLS</socketType></setupServer>
            <oAuth2><issuer>login.example.com</issuer></oAuth2></clientConfig>";
        let plan = read(file, &who()).unwrap();
        assert_eq!(
            plan.jmap.unwrap().as_str(),
            "https://jmap.example.com/session"
        );
        assert_eq!(
            plan.ews.unwrap().as_str(),
            "https://x.example.com/EWS/Exchange.asmx"
        );
        assert_eq!(plan.sieve.unwrap().host, "sieve.example.com");
        assert_eq!(plan.issuer.as_deref(), Some("https://login.example.com"));
        assert_eq!(plan.browser, Preference::BrowserOnly);
    }

    #[test]
    fn unencrypted_web_services_are_left_out() {
        for url in [
            "http://jmap.example.com/",
            "https://192.0.2.1/",
            "https://localhost:1/x y",
            "ftp://a.example.com/",
            "x",
        ] {
            let plan = file(&format!(
                "<incomingServer type='jmap'><url>{url}</url></incomingServer>"
            ));
            // `localhost` is a name, and the program itself decides whether it may connect there.
            assert!(
                plan.is_none_or(|p| p.jmap.unwrap().host_str() == Some("localhost")),
                "{url}"
            );
        }
    }

    #[test]
    fn a_file_cannot_make_the_program_ask_endless_servers() {
        let many: String = (0..500)
            .map(|i| server("imap", &format!("h{i}.example.com"), "993", "SSL", ""))
            .collect();
        assert_eq!(file(&many).unwrap().imap.len(), 6);
    }

    #[test]
    fn placeholders_do_not_grow_without_limit() {
        assert_eq!(expand(&"%EMAILADDRESS%".repeat(5000), &who()), None);
        assert_eq!(
            expand("%EMAILLOCALPART%.%EMAILDOMAIN%", &who()).as_deref(),
            Some("Jo.example.com")
        );
        assert_eq!(expand("%%", &who()), None);
    }

    #[test]
    fn the_address_is_sent_only_where_it_may_go() {
        let own = addresses("example.com", Some(&who()));
        assert!(own[0].ends_with("?emailaddress=Jo%40example.com"));
        for address in addresses("hoster.test", None) {
            assert!(
                !address.contains("Jo") && !address.contains('?'),
                "{address}"
            );
        }
        assert_eq!(
            database("example.com"),
            "https://autoconfig.thunderbird.net/v1.1/example.com"
        );
    }
}
