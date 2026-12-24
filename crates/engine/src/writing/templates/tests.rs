use crate::testing::Bench;
use crate::writing::testing::idle;
use crate::writing::{delete_template, save_template};
use pr_types::api::{AppEvent, Template, TemplateRef};
use pr_types::{ErrorKind, TemplateId};

fn template(name: &str, html: &str) -> Template {
    Template {
        id: TemplateId(0),
        name: name.into(),
        subject: "Hello\nyou".into(),
        html: html.into(),
    }
}

async fn told(b: &mut Bench) {
    b.event("the list has changed", |e| {
        matches!(e, AppEvent::SettingsChanged).then_some(())
    })
    .await;
}

#[tokio::test]
async fn templates_are_kept_clean() {
    let mut b = idle().await;
    let new = template(
        " Offer ",
        "<div onclick=\"x()\">Dear <b>friend</b><script>x()</script></div>",
    );
    let one = save_template(&b.session, new).await.unwrap();
    told(&mut b).await;
    assert_ne!(one.id.0, 0);
    assert_eq!(
        (one.name.as_str(), one.subject.as_str()),
        ("Offer", "Hello you")
    );
    assert_eq!(one.html, "<div>Dear <b>friend</b></div>");

    let renamed = Template {
        name: "Offer 2".into(),
        ..one.clone()
    };
    let changed = save_template(&b.session, renamed.clone()).await.unwrap();
    told(&mut b).await;
    assert_eq!(changed, renamed);
    assert_eq!(b.session.store.templates().await.unwrap(), [renamed]);

    let e = save_template(&b.session, template("  ", "x"))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    let e = save_template(&b.session, template("long", &"x".repeat(6 << 20)))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Quota);

    delete_template(
        &b.session,
        TemplateRef {
            template_id: one.id,
        },
    )
    .await
    .unwrap();
    told(&mut b).await;
    assert_eq!(b.session.store.templates().await.unwrap(), []);
}
