//! From nothing to the first screen, and back.

use crate::harness::{Desk, page_of, until};
use serde_json::{Value, json};

#[test]
fn starts_with_the_first_screen() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait(
        "the first screen",
        "document.querySelector('main, .gate, h1')",
    );
    desk.window("Postrider");
    app.page.screenshot("first-page");
    desk.screenshot("first-screen");
    let text = app.page.run("return document.body.innerText");
    println!("{text}");
}

#[test]
fn calls_reach_the_engine_and_errors_come_back() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    let all = app.page.rpc("app.bootstrap", &json!({}));
    assert_eq!(all["platform"], "linux");
    assert_eq!(all["resource_base"], "mail://localhost");
    let secret = "correct horse battery staple";
    let bad = app
        .page
        .rpc("app.unlock", &json!({ "passphrase": { "not a": secret } }));
    assert_eq!(bad["rejected"]["kind"], "invalid", "{bad}");
    let unknown = app.page.rpc("no.such_method", &Value::Null);
    assert_eq!(unknown["rejected"]["kind"], "invalid");
    assert!(!app.log().contains(secret), "{}", app.log());
}

#[test]
fn an_address_given_at_the_first_start_waits_for_the_interface() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&["mailto:ada@example.org"]);
    // Nothing else is told at the start, and the shell notes whether anybody was listening.
    until("the interface to be told", || {
        app.log().contains("told the interface").then_some(())
    });
    assert!(!app.log().contains("does not listen"), "{}", app.log());
}

#[test]
fn a_page_that_crashes_is_loaded_again() {
    let Some(desk) = Desk::new() else { return };
    let mut app = desk.start(&[]);
    let window = desk.window("Postrider");
    for _ in 0..2 {
        desk.painted(&window);
        let old = until("the page's process", || page_of(app.pid()));
        crate::harness::signal_to(old, "KILL");
        until("another process", || {
            page_of(app.pid()).filter(|new| *new != old)
        });
    }
    desk.painted(&window);
    assert!(app.is_running());
    assert_eq!(app.log().matches("has crashed").count(), 2);
}
