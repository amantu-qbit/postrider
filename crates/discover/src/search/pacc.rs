//! Automatic configuration of user agents (draft-ietf-mailmaint-pacc, revision 05).
//!
//! A JSON file with server names. Everything else is fixed: the usual ports, encryption from the
//! start, and the whole address as the user name. A TXT record may contain the checksum of the file.

use super::plan::{Named, Plan, Preference, add, web_address};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use pr_types::TlsMode;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub(crate) const MAX_SIZE: usize = 64 * 1024;

pub(crate) fn address(domain: &str) -> String {
    format!("https://ua-auto-config.{domain}/.well-known/user-agent-configuration.json")
}

/// The name of the TXT record.
pub(crate) fn record(domain: &str) -> String {
    format!("_ua-auto-config.{domain}")
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct File {
    protocols: Protocols,
    authentication: Authentication,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Protocols {
    jmap: Option<Web>,
    imap: Option<Host>,
    pop3: Option<Host>,
    submit: Option<Host>,
    /// The name in earlier revisions, which Stalwart uses.
    smtp: Option<Host>,
    managesieve: Option<Host>,
}

#[derive(Deserialize)]
struct Web {
    url: String,
}

#[derive(Deserialize)]
struct Host {
    host: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Authentication {
    #[serde(rename = "oauth-public")]
    oauth: Option<Issuer>,
    password: bool,
}

#[derive(Deserialize)]
struct Issuer {
    issuer: String,
}

pub(crate) fn read(file: &[u8]) -> Option<Plan> {
    let File {
        protocols,
        authentication,
    } = serde_json::from_slice(file).ok()?;
    let server = |host: Option<Host>, port| Named::new(&host?.host, port, TlsMode::Implicit);
    let mut plan = Plan {
        jmap: protocols.jmap.and_then(|j| web_address(&j.url)),
        // The port is in no revision, but ManageSieve has only one, and it starts unencrypted.
        sieve: protocols
            .managesieve
            .and_then(|h| Named::new(&h.host, 4190, TlsMode::StartTls)),
        issuer: authentication
            .oauth
            .map(|o| o.issuer)
            .filter(|i| web_address(i).is_some()),
        ..Plan::default()
    };
    add(&mut plan.imap, server(protocols.imap, 993));
    add(&mut plan.pop3, server(protocols.pop3, 995));
    add(
        &mut plan.smtp,
        server(protocols.submit.or(protocols.smtp), 465),
    );
    plan.browser = match (&plan.issuer, authentication.password) {
        (None, _) => Preference::PasswordFirst,
        (Some(_), true) => Preference::BrowserFirst,
        (Some(_), false) => Preference::BrowserOnly,
    };
    (!plan.is_empty()).then_some(plan)
}

/// Whether the TXT records agree with the file. Without a record there is nothing to compare.
pub(crate) fn matches(file: &[u8], records: &[String]) -> bool {
    let checksum: [u8; 32] = Sha256::digest(file).into();
    let mut found = false;
    for record in records {
        let mut tags = record
            .split(';')
            .filter_map(|t| t.split_once('='))
            .map(|(k, v)| (k.trim(), v.trim()));
        if tags.next() != Some(("v", "UAAC1")) {
            continue;
        }
        let (mut algorithm, mut value) = (None, None);
        for (key, v) in tags {
            match key {
                "a" => algorithm = Some(v),
                "d" => value = Some(v),
                _ => {}
            }
        }
        // Records with an algorithm from the future say nothing to us.
        if algorithm.is_some_and(|a| a.eq_ignore_ascii_case("sha256")) {
            found = true;
            if value
                .and_then(|v| STANDARD.decode(v).ok())
                .is_some_and(|v| v == checksum)
            {
                return true;
            }
        }
    }
    !found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Stalwart 1.3 serves it.
    const FILE: &str = r#"{"protocols":{"jmap":{"url":"https://mail.stalwart.test/jmap/session"},"imap":{"host":"mail.stalwart.test"},
        "pop3":{"host":"mail.stalwart.test"},"smtp":{"host":"mail.stalwart.test"},"caldav":{"url":"https://mail.stalwart.test/dav/cal/"},
        "managesieve":{"host":"mail.stalwart.test"}},"authentication":{"oauth-public":{"issuer":"https://login.stalwart.test"},"password":true},
        "info":{"provider":{"name":"Stalwart"}}}"#;

    #[test]
    fn a_file_is_read() {
        let plan = read(FILE.as_bytes()).unwrap();
        assert_eq!(plan.jmap.unwrap().path(), "/jmap/session");
        assert_eq!(
            (plan.imap[0].port, plan.imap[0].tls),
            (993, TlsMode::Implicit)
        );
        assert_eq!((plan.pop3[0].port, plan.smtp[0].port), (995, 465));
        assert_eq!(
            plan.sieve.map(|s| (s.port, s.tls)),
            Some((4190, TlsMode::StartTls))
        );
        assert_eq!(plan.issuer.as_deref(), Some("https://login.stalwart.test"));
        assert_eq!(plan.browser, Preference::BrowserFirst);
    }

    #[test]
    fn the_newer_name_of_the_server_for_sending_counts() {
        let plan = read(br#"{"protocols":{"imap":{"host":"a.test"},"submit":{"host":"new.test"},"smtp":{"host":"old.test"}}}"#);
        assert_eq!(plan.unwrap().smtp[0].host, "new.test");
    }

    #[test]
    fn strange_files_are_refused() {
        for bad in [
            "",
            "[]",
            "{}",
            "null",
            r#"{"protocols":{}}"#,
            r#"{"protocols":{"imap":{"host":"192.0.2.1"}}}"#,
            r#"{"protocols":{"jmap":{"url":"http://a.test/"}}}"#,
            r#"{"protocols":{"imap":7}}"#,
            "<html/>",
        ] {
            assert!(read(bad.as_bytes()).is_none(), "{bad}");
        }
        assert!(read("[".repeat(60_000).as_bytes()).is_none());
    }

    #[test]
    fn the_checksum_in_dns_has_to_fit_if_there_is_one() {
        let sum = STANDARD.encode(Sha256::digest(FILE));
        let check = |records: &[String]| matches(FILE.as_bytes(), records);
        assert!(check(&[]));
        assert!(check(&["v=spf1 -all".into()]));
        assert!(check(&[format!("v=UAAC1; a=sha256; d={sum}")]));
        assert!(check(&[format!("v=UAAC1;d={sum};x=1;a=sha256;")]));
        // While the file is being replaced there are two.
        assert!(check(&[
            "v=UAAC1; a=sha256; d=AAAA".into(),
            format!("v=UAAC1; a=sha256; d={sum}")
        ]));
        assert!(!check(&["v=UAAC1; a=sha256; d=AAAA".into()]));
        assert!(!check(&["v=UAAC1; a=sha256".into()]));
        assert!(!check(&["v=UAAC1; a=sha256; d=!".into()]));
        assert!(check(&["v=UAAC1; a=sha3; d=AAAA".into()]));
    }
}
