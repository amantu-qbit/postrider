//! Notifications and what a click on them does.

use crate::harness::{Desk, a_moment, until};
use serde_json::{Value, json};

fn mail(thread: i64, title: &str, more: u32) -> Value {
    json!({
        "type": "notify", "kind": "new_mail", "account_id": 1, "thread_id": thread,
        "title": title, "body": "Subject <b>1</b>", "more": more, "sound": true,
    })
}

#[test]
fn one_per_account_that_is_replaced() {
    let Some(desk) = Desk::new() else { return };
    let _app = desk.start(&["--background"]);
    desk.inject(&mail(1, "Ada", 0));
    let first = desk.others.notification(1);
    assert_eq!(
        (first.title.as_str(), first.body.as_str(), first.replaces),
        ("Ada", "Subject &lt;b&gt;1&lt;/b&gt;", 0)
    );
    assert_eq!(
        first.actions,
        [
            "default",
            "Open",
            "archive",
            "Archive",
            "read",
            "Mark as read"
        ]
    );
    let has = |hints: &[String], name: &str| hints.iter().any(|h| h == name);
    assert!(has(&first.hints, "desktop-entry") && has(&first.hints, "sound-name"));
    desk.inject(&mail(2, "Grace", 3));
    let second = desk.others.notification(2);
    assert_eq!(second.replaces, first.id);
    assert!(second.body.ends_with("and 3 more"));
    assert_eq!(
        second.actions,
        ["default", "Open"],
        "a button would not say which one it means"
    );
    let mut other = mail(3, "Work", 0);
    other["account_id"] = json!(2);
    other["sound"] = json!(false);
    desk.inject(&other);
    let third = desk.others.notification(3);
    assert_eq!(third.replaces, 0);
    assert!(has(&third.hints, "suppress-sound") && !has(&third.hints, "sound-name"));
}

#[test]
fn a_click_opens_the_conversation() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page
        .wait("the interface", "document.querySelector('.app')");
    app.page.listen();
    desk.inject(&mail(77, "Ada", 0));
    let shown = desk.others.notification(1);
    desk.others.click_notification(shown.id, "default");
    app.page.told(r#""type":"open_thread","thread_id":77"#);
    until("the notification to go", || {
        desk.others
            .closed_notifications()
            .contains(&shown.id)
            .then_some(())
    });
}

#[test]
fn a_click_creates_the_window() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.start(&["--background"]);
    desk.others.tray();
    desk.inject(&mail(5, "Ada", 0));
    let shown = desk.others.notification(1);
    assert!(desk.windows().is_empty());
    desk.others.click_notification(shown.id + 1, "default");
    a_moment();
    assert!(desk.windows().is_empty(), "that was somebody else's");
    desk.others.click_notification(shown.id, "default");
    desk.window("Postrider");
    // The interface had to be loaded first.
    until("the conversation to be asked for", || {
        app.log().contains("told the interface").then_some(())
    });
    assert!(!app.log().contains("does not listen"), "{}", app.log());
}

#[test]
fn nothing_is_told_while_locked() {
    let Some(desk) = Desk::with(|c| c.actions = false) else {
        return;
    };
    let _app = desk.start(&["--background"]);
    desk.inject(&mail(1, "Ada", 0));
    let before = desk.others.notification(1);
    assert!(before.actions.is_empty(), "this desktop has no buttons");
    assert_eq!(before.body, "Subject <b>1</b>", "nor markup");
    desk.inject(&json!({ "type": "locked" }));
    until("the notification to go", || {
        desk.others
            .closed_notifications()
            .contains(&before.id)
            .then_some(())
    });
    desk.inject(&mail(2, "Grace", 0));
    let after = desk.others.notification(2);
    assert_eq!(
        (after.title.as_str(), after.body.as_str()),
        ("New mail", "")
    );
}

#[test]
fn a_desktop_without_notifications_is_no_problem() {
    let Some(desk) = Desk::with(|c| c.notifications = false) else {
        return;
    };
    let mut app = desk.start(&["--background"]);
    desk.inject(&mail(1, "Ada", 0));
    desk.inject(&mail(2, "Ada", 0));
    app.signal("TERM");
    assert!(app.ended().success());
}
