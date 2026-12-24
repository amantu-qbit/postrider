//! Whatever is in a file, reading it does no harm, and what comes out can be used without a second look.

use super::{
    autoconfig, jmap, pacc,
    plan::{Plan, web_address},
};
use crate::{
    address::{Address, server_name},
    damage::damaged,
};
use pr_types::TlsMode;

fn check(plan: &Plan) {
    let lines = [&plan.imap, &plan.pop3, &plan.smtp].into_iter().flatten();
    for server in lines.chain(&plan.sieve) {
        assert_eq!(server_name(&server.host).as_ref(), Some(&server.host));
        assert!(server.port != 0 && server.tls != TlsMode::None);
        let is_name = |u: &String| !u.is_empty() && !u.contains(char::is_control);
        assert!(server.username.as_ref().is_none_or(is_name));
    }
    let web = [&plan.jmap, &plan.ews].into_iter().flatten();
    assert!(web.into_iter().all(|u| u.scheme() == "https"));
    let issuer = plan.issuer.as_deref();
    assert!(issuer.is_none_or(|i| web_address(i).is_some()));
    assert!(!plan.is_empty());
}

#[test]
fn files_of_the_older_kind() {
    let sample = r#"<?xml version="1.0"?><!-- for all --><clientConfig version="1.1"><emailProvider id="a">
        <incomingServer type="imap"><hostname>imap.%EMAILDOMAIN%</hostname><port>993</port><socketType>SSL</socketType>
        <username>%EMAILADDRESS%</username><authentication>OAuth2</authentication></incomingServer>
        <incomingServer type="pop3"><hostname>pop.a.test</hostname><port>110</port><socketType>STARTTLS</socketType>
        <username>%EMAILLOCALPART%</username></incomingServer>
        <incomingServer type="jmap"><url>https://a.test/jmap?a=1&amp;b=2</url></incomingServer>
        <incomingServer type="ews"><url>https://a.test/EWS</url></incomingServer>
        <outgoingServer type="smtp"><hostname><![CDATA[smtp.a.test]]></hostname><port>465</port>
        <socketType>SSL</socketType></outgoingServer></emailProvider>
        <oAuth2><issuer>login.a.test</issuer></oAuth2></clientConfig>"#;
    let who = Address::parse("jo@example.com").unwrap();
    let samples = [sample];
    let plans = damaged(&samples).filter_map(|file| autoconfig::read(&file, &who));
    assert!(plans.inspect(check).count() > 0);
}

#[test]
fn files_of_the_newer_kind() {
    let sample = r#"{"protocols":{"jmap":{"url":"https://a.test/jmap"},"imap":{"host":"imap.a.test"},
        "pop3":{"host":"pop.a.test"},"submit":{"host":"smtp.a.test"},"managesieve":{"host":"a.test"}},
        "authentication":{"oauth-public":{"issuer":"https://login.a.test"},"password":true}}"#;
    let samples = [sample];
    let plans = damaged(&samples).filter_map(|file| pacc::read(&file));
    assert!(plans.inspect(check).count() > 0);
    // The checksum of an empty file.
    let record = "v=UAAC1; a=sha256; d=47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
    assert!(pacc::matches(b"", &[record.to_owned()]) && !pacc::matches(b"x", &[record.to_owned()]));
    for text in damaged(&[record]) {
        pacc::matches(b"", &[String::from_utf8_lossy(&text).into_owned()]);
    }
}

#[test]
fn sessions() {
    let sample = r#"{"capabilities":{"urn:ietf:params:jmap:core":{"maxSizeUpload":5}},"apiUrl":"/jmap","accounts":{}}"#;
    assert!(damaged(&[sample]).any(|s| jmap::is_session(&s)));
}
