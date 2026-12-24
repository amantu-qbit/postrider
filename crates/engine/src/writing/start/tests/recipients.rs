//! Who gets an answer, and from which address: real cases, as headers.

use crate::writing::original::Correspondents;
use crate::writing::people::Own;
use crate::writing::start::recipients::{Question, Recipients, has_list, list_address};
use pr_types::api::{Account, Identity};
use pr_types::{
    AccountConfig, AccountId, Address, AuthMethod, IdentityId, Incoming, MessageHeaders, Outgoing,
    ProviderCaps, ServerConfig, SignIn, TlsMode,
};

fn account(id: i64, enabled: bool, emails: &[&str]) -> Account {
    let identity = |(n, email): (usize, &&str)| Identity {
        id: IdentityId(id * 10 + n as i64),
        account_id: AccountId(id),
        name: "Me".into(),
        email: (*email).into(),
        reply_to: None,
        signature_html: String::new(),
        is_default: n == 0,
        pgp_key: None,
        smime_cert: None,
        sign_by_default: false,
        encrypt_when_possible: false,
    };
    let server = ServerConfig {
        host: "mail.example.com".into(),
        port: 993,
        tls: TlsMode::Implicit,
        username: String::new(),
        auth: AuthMethod::Auto,
    };
    Account {
        id: AccountId(id),
        email: emails[0].into(),
        name: String::new(),
        color: String::new(),
        config: AccountConfig {
            incoming: Incoming::Imap {
                server: server.clone(),
            },
            outgoing: Outgoing::Smtp { server },
            sieve: None,
            sign_in: SignIn::Password,
        },
        own_smtp_password: false,
        caps: ProviderCaps::default(),
        enabled,
        position: 0,
        identities: emails.iter().enumerate().map(identity).collect(),
        only_here: 0,
        certificate_exceptions: Vec::new(),
    }
}

/// The first one has the message.
fn accounts() -> Vec<Account> {
    vec![
        account(
            1,
            true,
            &["me@example.com", "sales@example.com", "jörg@bücher.example"],
        ),
        account(2, true, &["private@example.net"]),
        account(3, false, &["old@example.net"]),
    ]
}

fn headers(text: &str) -> MessageHeaders {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    pr_mime::parse_message(format!("{}\r\n\r\n", lines.join("\r\n")).as_bytes()).headers
}

fn people(h: &MessageHeaders) -> Correspondents {
    Correspondents {
        from: h.from.clone(),
        reply_to: h.reply_to.clone(),
        to: h.to.clone(),
        cc: h.cc.clone(),
        ..Correspondents::default()
    }
}

fn show(list: &[Address]) -> String {
    let one = |a: &Address| match &a.name {
        Some(name) => format!("{name} <{}>", a.email),
        None => a.email.clone(),
    };
    list.iter().map(one).collect::<Vec<_>>().join(", ")
}

/// The sender, the recipients of an answer, and those of an answer to all.
fn answers(h: &MessageHeaders) -> [String; 3] {
    let accounts = accounts();
    let (own, people) = (Own::of(&accounts), people(h));
    let q = Question {
        own: &own,
        people: &people,
        bcc: &h.bcc,
        delivered_to: &h.delivered_to,
        account: AccountId(1),
    };
    let list = |r: Recipients| {
        let fields = [("", r.to), ("; Cc ", r.cc), ("; Bcc ", r.bcc)];
        let fields = fields.iter().filter(|(_, l)| !l.is_empty());
        fields
            .map(|(name, l)| format!("{name}{}", show(l)))
            .collect::<String>()
    };
    [
        q.sender().unwrap().1.email.clone(),
        list(q.recipients(false, None)),
        list(q.recipients(true, None)),
    ]
}

#[test]
fn who_gets_an_answer() {
    let ann = "Ann <ann@example.org>";
    for (what, header, sender, one, all) in [
        (
            "from one to one",
            "From: Ann <ann@example.org>\nTo: Me <me@example.com>",
            "me@example.com",
            ann,
            ann,
        ),
        (
            "to several",
            "From: Ann <ann@example.org>\nTo: me@example.com, Bob <bob@example.org>\nCc: Cid <cid@example.org>",
            "me@example.com",
            ann,
            "Ann <ann@example.org>, Bob <bob@example.org>; Cc Cid <cid@example.org>",
        ),
        (
            "elsewhere, please",
            "From: Ann <ann@example.org>\nReply-To: Desk <desk@example.org>\nTo: me@example.com, bob@example.org",
            "me@example.com",
            "Desk <desk@example.org>",
            "Desk <desk@example.org>, bob@example.org",
        ),
        (
            "to more than one address",
            "From: ann@example.org\nReply-To: ann@example.org, desk@example.org\nTo: me@example.com",
            "me@example.com",
            "ann@example.org, desk@example.org",
            "ann@example.org, desk@example.org",
        ),
        (
            "a program that asks me to answer myself",
            "From: Shop <shop@example.org>\nReply-To: me@example.com\nTo: me@example.com",
            "me@example.com",
            "Shop <shop@example.org>",
            "Shop <shop@example.org>",
        ),
        (
            "a contact form that writes in my name",
            "From: Web <me@example.com>\nReply-To: Ann <ann@example.org>\nTo: me@example.com",
            "me@example.com",
            ann,
            ann,
        ),
        (
            "to another address of mine",
            "From: Ann <ann@example.org>\nTo: Sales <SALES@example.com>\nCc: me@example.com",
            "sales@example.com",
            ann,
            ann,
        ),
        (
            "to an address with a tag",
            "From: Ann <ann@example.org>\nTo: sales+spring@example.com, bob@example.org",
            "sales@example.com",
            ann,
            "Ann <ann@example.org>, bob@example.org",
        ),
        (
            "the exact address counts more than one with a tag",
            "From: Ann <ann@example.org>\nTo: sales+spring@example.com\nCc: me@example.com",
            "me@example.com",
            ann,
            ann,
        ),
        (
            "to another account, collected in this one",
            "From: Ann <ann@example.org>\nTo: private@example.net",
            "private@example.net",
            ann,
            ann,
        ),
        (
            "to both",
            "From: Ann <ann@example.org>\nTo: private@example.net, me@example.com",
            "me@example.com",
            ann,
            ann,
        ),
        (
            "to an account that is switched off",
            "From: Ann <ann@example.org>\nTo: old@example.net",
            "me@example.com",
            ann,
            ann,
        ),
        (
            "a hidden copy",
            "Delivered-To: sales@example.com\nFrom: Ann <ann@example.org>\nTo: bob@example.org",
            "sales@example.com",
            ann,
            "Ann <ann@example.org>, bob@example.org",
        ),
        (
            "a hidden copy, and nobody has noted for whom",
            "From: Ann <ann@example.org>\nTo: undisclosed-recipients:;",
            "me@example.com",
            ann,
            ann,
        ),
        (
            "through a list, which stands in To",
            "From: Ann <ann@example.org>\nTo: Talk <talk@lists.example.org>\nList-Post: <mailto:talk@lists.example.org>",
            "me@example.com",
            ann,
            "Ann <ann@example.org>, Talk <talk@lists.example.org>",
        ),
        (
            "through a list that wants all answers",
            "From: Ann <ann@example.org>\nReply-To: talk@lists.example.org\nTo: talk@lists.example.org\nCc: bob@example.org",
            "me@example.com",
            "talk@lists.example.org",
            "talk@lists.example.org; Cc bob@example.org",
        ),
        (
            "my own message goes on to those who have it",
            "From: me@example.com\nTo: Ann <ann@example.org>, bob@example.org\nCc: cid@example.org\nBcc: dora@example.org",
            "me@example.com",
            "Ann <ann@example.org>, bob@example.org",
            "Ann <ann@example.org>, bob@example.org; Cc cid@example.org; Bcc dora@example.org",
        ),
        (
            "from another address of mine",
            "From: Sales <sales@example.com>\nTo: Ann <ann@example.org>\nCc: me@example.com",
            "sales@example.com",
            ann,
            ann,
        ),
        (
            "from another account of mine to this one",
            "From: Me <private@example.net>\nTo: sales@example.com, Ann <ann@example.org>",
            "sales@example.com",
            "Me <private@example.net>",
            "Me <private@example.net>, Ann <ann@example.org>",
        ),
        (
            "a hidden copy from another account of mine",
            "Delivered-To: sales@example.com\nFrom: private@example.net\nTo: Ann <ann@example.org>",
            "sales@example.com",
            "private@example.net",
            "private@example.net, Ann <ann@example.org>",
        ),
        (
            "from another account of mine, which asks this one to answer itself",
            "From: old@example.net\nReply-To: me@example.com\nTo: me@example.com, private@example.net",
            "me@example.com",
            "old@example.net",
            "old@example.net",
        ),
        (
            "what another account of mine has sent, and this one only keeps",
            "From: private@example.net\nTo: Ann <ann@example.org>",
            "private@example.net",
            ann,
            ann,
        ),
        (
            "my own, and only with copies",
            "From: me@example.com\nCc: Ann <ann@example.org>",
            "me@example.com",
            ann,
            ann,
        ),
        (
            "my own, and only with hidden copies",
            "From: me@example.com\nBcc: Ann <ann@example.org>",
            "me@example.com",
            "me@example.com",
            "; Bcc Ann <ann@example.org>",
        ),
        (
            "a note to myself",
            "From: Me <me@example.com>\nTo: me@example.com",
            "me@example.com",
            "Me <me@example.com>",
            "Me <me@example.com>",
        ),
        (
            "nobody twice, and the name is kept",
            "From: ann@example.org\nTo: me@example.com, Ann <ANN@EXAMPLE.ORG>, Bob <bob@example.org>\n\
             Cc: bob@example.org, ann@example.org, Cid <cid@example.org>, cid@Example.org",
            "me@example.com",
            "ann@example.org",
            "Ann <ann@example.org>, Bob <bob@example.org>; Cc Cid <cid@example.org>",
        ),
        (
            "addresses that are none",
            "From: Ann <ann@example.org>\nTo: me@example.com, bob, \"Cid\" <>, dora@, @example.org",
            "me@example.com",
            ann,
            ann,
        ),
        (
            "nobody to answer",
            "From: MAILER-DAEMON\nTo: me@example.com",
            "me@example.com",
            "",
            "",
        ),
        (
            "names and domains from everywhere",
            "From: =?UTF-8?B?0JDQvdC90LA=?= <anna@xn--e1afmkfd.example>\n\
             To: jörg@xn--bcher-kva.example, 山田 <yamada@例え.example>, YAMADA@xn--r8jz45g.example",
            "jörg@bücher.example",
            "Анна <anna@пример.example>",
            "Анна <anna@пример.example>, 山田 <yamada@例え.example>",
        ),
        (
            "a group",
            "From: Ann <ann@example.org>\nTo: Friends: Bob <bob@example.org>, me@example.com;, cid@example.org",
            "me@example.com",
            ann,
            "Ann <ann@example.org>, Bob <bob@example.org>, cid@example.org",
        ),
        (
            "several authors",
            "From: Ann <ann@example.org>, Bob <bob@example.org>\nSender: ann@example.org\nTo: me@example.com",
            "me@example.com",
            "Ann <ann@example.org>, Bob <bob@example.org>",
            "Ann <ann@example.org>, Bob <bob@example.org>",
        ),
    ] {
        assert_eq!(answers(&headers(header)), [sender, one, all], "{what}");
    }
}

#[test]
fn a_hundred_thousand_people_are_too_many() {
    let to: String = (0..100_000)
        .map(|n| format!("p{n}@example.org, "))
        .collect();
    let started = std::time::Instant::now();
    let h = headers(&format!(
        "From: ann@example.org\nTo: {to}me@example.com\nCc: {to}"
    ));
    let accounts = accounts();
    let (own, people) = (Own::of(&accounts), people(&h));
    let q = Question {
        own: &own,
        people: &people,
        bcc: &[],
        delivered_to: &[],
        account: AccountId(1),
    };
    let r = q.recipients(true, None);
    assert!(r.to.len() + r.cc.len() <= 2000 && r.to[0].email == "ann@example.org");
    // So nobody gets an answer that seems to be for all of them.
    assert!(q.is_crowd(true) && !q.is_crowd(false));
    assert_eq!(q.sender().unwrap().1.email, "me@example.com");
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn the_address_of_a_list() {
    for (header, want) in [
        (
            "List-Post: <mailto:talk@lists.example.org>",
            Some("talk@lists.example.org"),
        ),
        (
            "From: x\r\nlist-post:\r\n <https://example.org/post>,\r\n\t<mailto:talk@lists.example.org?subject=x> (Moderated)\r\nTo: y",
            Some("talk@lists.example.org"),
        ),
        ("List-Post: NO (posting not allowed on this list)", None),
        ("List-Post: <mailto:>", None),
        ("List-Post: <mailto:nobody>", None),
        ("X-List-Post: <mailto:talk@lists.example.org>", None),
        ("List-Post", None),
        ("", None),
    ] {
        let found = list_address(header.as_bytes()).map(|a| a.email);
        assert_eq!(found.as_deref(), want, "{header}");
    }
    let h = headers("From: ann@example.org\nTo: Talk@Lists.example.org");
    assert!(has_list(&people(&h), "talk.lists.example.org"));
    assert!(!has_list(&people(&h), "news.lists.example.org"));
}
