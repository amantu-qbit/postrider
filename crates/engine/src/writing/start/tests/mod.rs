//! How messages begin, with the store and a server behind them.

mod answers;
mod disputed;
mod recipients;
mod resumed;

use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use crate::writing::testing::{
    blank, enclose, forward, idle, person, raw, received, reply, reply_all, save, start, stored,
};
use pr_types::api::{ComposeFrom, CryptoScheme, Draft, DraftKind, Settings, Template};
use pr_types::{AccountId, ErrorKind, MailboxRole, MessageId, TemplateId};

async fn change_settings(b: &Bench, change: impl FnOnce(&mut Settings)) {
    let mut settings = b.session.store.settings().await.unwrap();
    change(&mut settings);
    b.session.store.set_settings(settings).await.unwrap();
}

async fn sign_with(b: &Bench, signature: &str) {
    let mut me = crate::writing::testing::identity(b).await;
    me.signature_html = signature.into();
    b.session.store.save_identity(me).await.unwrap();
}

#[tokio::test]
async fn an_empty_message() {
    let b = idle().await;
    let d = blank(&b).await;
    let me = crate::writing::testing::identity(&b).await;
    assert_eq!((d.account_id, d.identity_id, d.rev), (b.id, me.id, 0));
    assert_eq!(d.html, "<div><br></div>");
    assert_eq!(
        (d.kind, d.related, d.thread_id, d.on_server),
        (DraftKind::New, None, None, false)
    );
    assert_eq!(
        (d.sign, d.encrypt, d.scheme, d.crypto_chosen),
        (false, false, CryptoScheme::OpenPgp, false)
    );
    assert!(!d.plain_text && d.quote_html.is_none() && d.to.is_empty() && d.subject.is_empty());

    sign_with(
        &b,
        "Kind regards<br><b onclick=\"x()\">Me</b><script>x()</script>",
    )
    .await;
    change_settings(&b, |s| s.compose_plain_text = true).await;
    let next = blank(&b).await;
    assert_ne!(next.id, d.id);
    assert_eq!(
        next.html,
        "<div><br></div><div><br></div><div class=\"pr-signature\">Kind regards<br><b>Me</b></div>"
    );
    assert!(next.plain_text);
    // Nothing of them is stored, so nobody has to tidy up.
    assert!(stored_drafts(&b).await.is_empty());
    let mut d = d;
    save(&b, &mut d).await;
    assert_eq!(stored(&b, d.id).await.html, "<div><br></div>");
}

async fn stored_drafts(b: &Bench) -> Vec<String> {
    b.subjects(b.role(MailboxRole::Drafts)).await
}

#[tokio::test]
async fn an_empty_signature_is_none() {
    let b = idle().await;
    for (signature, is_there) in [
        ("", false),
        (" <div><br></div>&nbsp; ", false),
        (
            "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==\">",
            true,
        ),
        ("-", true),
    ] {
        sign_with(&b, signature).await;
        assert_eq!(
            blank(&b).await.html.contains("pr-signature"),
            is_there,
            "{signature}"
        );
    }
}

#[tokio::test]
async fn which_account_begins() {
    let b = idle().await;
    let other = b
        .add_account("other@example.com", &FakeServer::new(Style::Labels))
        .await;
    let chosen = async |id| {
        start(&b, ComposeFrom::Blank { account_id: id })
            .await
            .unwrap()
            .account_id
    };
    assert_eq!(chosen(None).await, b.id);
    assert_eq!(chosen(Some(other)).await, other);
    assert_eq!(
        chosen(Some(AccountId(99))).await,
        b.id,
        "one that was removed meanwhile"
    );
    change_settings(&b, |s| s.default_account = Some(other)).await;
    assert_eq!(chosen(None).await, other);
    assert_eq!(chosen(Some(b.id)).await, b.id);
    let off = pr_store::AccountSettings {
        enabled: Some(false),
        ..Default::default()
    };
    b.session.store.update_account(other, off).await.unwrap();
    assert_eq!(chosen(None).await, b.id);
    assert_eq!(chosen(Some(other)).await, other, "the user wants it so");
}

#[tokio::test]
async fn without_an_account_there_is_nothing_to_write_with() {
    let b = idle().await;
    b.session.store.remove_account(b.id).await.unwrap();
    let e = start(&b, ComposeFrom::Blank { account_id: None })
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.message.as_str()),
        (ErrorKind::Invalid, "Add an account first")
    );
}

#[tokio::test]
async fn a_link_shows_everything_it_does() {
    let b = idle().await;
    sign_with(&b, "Me").await;
    let link = |url: &str| start(&b, ComposeFrom::Mailto { url: url.into() });
    let d = link(
        "mailto:ann@example.org,bob@example.org?cc=cid@example.org&bcc=dora@example.org&subject=Lunch%20%26%20more\
         &body=Hi%0D%0A%3Cscript%3Ex()%3C/script%3E&attach=/etc/passwd&attachment=/etc/passwd&from=boss@example.org",
    )
    .await
    .unwrap();
    let emails = |l: &[pr_types::Address]| l.iter().map(|a| a.email.clone()).collect::<Vec<_>>();
    assert_eq!(emails(&d.to), ["ann@example.org", "bob@example.org"]);
    assert_eq!(
        (emails(&d.cc), emails(&d.bcc)),
        (
            vec!["cid@example.org".into()],
            vec!["dora@example.org".into()]
        )
    );
    assert_eq!(d.subject, "Lunch & more");
    assert!(
        d.html.contains("Hi") && d.html.contains("&lt;script&gt;") && !d.html.contains("<script"),
        "{}",
        d.html
    );
    assert!(
        d.html
            .ends_with("</div><div><br></div><div class=\"pr-signature\">Me</div>")
            && !d.html.contains("<div><br></div><div><br></div>"),
        "{}",
        d.html
    );
    assert!(d.attachments.is_empty() && !d.html.contains("passwd"));
    assert_eq!(
        link("mailto:").await.unwrap().html,
        "<div><br></div><div><br></div><div class=\"pr-signature\">Me</div>"
    );
    for bad in [
        "https://example.org",
        "",
        "javascript:alert(1)",
        "ann@example.org",
    ] {
        assert_eq!(
            link(bad).await.unwrap_err().kind,
            ErrorKind::Invalid,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn a_template_begins_with_its_text() {
    let b = idle().await;
    sign_with(&b, "Me").await;
    let html = "<div>Dear friend</div>".to_owned();
    let t = Template {
        id: TemplateId(0),
        name: "Offer".into(),
        subject: "Our offer".into(),
        html,
    };
    let t = crate::writing::save_template(&b.session, t).await.unwrap();
    let d = start(&b, ComposeFrom::Template { template_id: t.id })
        .await
        .unwrap();
    assert_eq!(d.subject, "Our offer");
    assert_eq!(
        d.html,
        "<div>Dear friend</div><div><br></div><div class=\"pr-signature\">Me</div>"
    );
    let gone = ComposeFrom::Template {
        template_id: TemplateId(99),
    };
    assert_eq!(start(&b, gone).await.unwrap_err().kind, ErrorKind::NotFound);
}

#[tokio::test]
async fn keys_decide_about_the_defaults() {
    let b = idle().await;
    let mut me = crate::writing::testing::identity(&b).await;
    for (pgp, smime, wants, scheme, signs) in [
        (None, None, true, CryptoScheme::OpenPgp, false),
        (Some("AB"), None, true, CryptoScheme::OpenPgp, true),
        (Some("AB"), None, false, CryptoScheme::OpenPgp, false),
        (None, Some("CD"), true, CryptoScheme::Smime, true),
        (Some("AB"), Some("CD"), true, CryptoScheme::OpenPgp, true),
    ] {
        me.pgp_key = pgp.map(str::to_owned);
        me.smime_cert = smime.map(str::to_owned);
        me.sign_by_default = wants;
        b.session.store.save_identity(me.clone()).await.unwrap();
        let d = blank(&b).await;
        assert_eq!(
            (d.scheme, d.sign, d.encrypt),
            (scheme, signs, false),
            "{pgp:?} {smime:?} {wants}"
        );
    }
}
