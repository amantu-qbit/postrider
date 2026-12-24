//! The menu of the right mouse button, chosen from with the keyboard like a user would.

use crate::harness::{Desk, Driven, until};
use serde_json::json;

const MAIL: &str = "document.querySelector('.app')";

/// Put something in front of the interface, at a known place.
fn show(app: &Driven, element: &str, content: &str) {
    app.page.run(&format!(
        "const e = document.createElement({element:?}); e.id = 'probe';
         e.style = 'position:fixed;left:100px;top:100px;width:600px;height:300px;z-index:9999;background:#fff;font:20px/30px sans-serif';
         {content}; document.body.append(e); return 0"
    ));
}

/// The place of a word in it, relative to the window.
fn place(app: &Driven, css: &str) -> (i32, i32) {
    let at = app.page.run(&format!(
        "let r = document.querySelector({css:?}).getBoundingClientRect(); return [r.x + 20, r.y + 12]"
    ));
    let n = |i: usize| at[i].as_f64().unwrap() as i32;
    (n(0), n(1))
}

#[test]
fn a_wrong_word_can_be_corrected() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    let window = desk.window("Postrider");
    show(&app, "textarea", "e.spellcheck = true; e.lang = 'en'");
    app.page.click("#probe");
    app.page.type_into("#probe", "wrold and more ");
    desk.settled();
    let (x, y) = place(&app, "#probe");
    let before = desk.windows().len();
    // WebKit looks for mistakes when there is time, and offers words only then.
    desk.click_at(&window, x, y, 3);
    until("the menu", || (desk.windows().len() > before).then_some(()));
    desk.settled();
    desk.screenshot("menu-spelling");
    desk.keys(&["Down", "Return"]);
    app.page.wait(
        "a word",
        "!document.getElementById('probe').value.startsWith('wrold')",
    );
    let value = app
        .page
        .run("return document.getElementById('probe').value");
    assert_eq!(value, "world and more ");
}

#[test]
fn a_link_in_a_message_can_be_opened_and_copied() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    app.page.listen();
    let window = desk.window("Postrider");
    show(
        &app,
        "iframe",
        r#"e.setAttribute('sandbox', 'allow-same-origin allow-popups');
           e.srcdoc = '<base target="_blank"><body style="margin:0;font:20px/30px sans-serif"><a href="pr-link:5/0">first link</a><p>words</p>'"#,
    );
    desk.settled();
    let (x, y) = place(&app, "#probe");
    let choose = |keys: &[&str]| {
        let before = desk.windows().len();
        desk.click_at(&window, x, y, 3);
        until("the menu", || (desk.windows().len() > before).then_some(()));
        desk.settled();
        desk.screenshot("menu-link");
        desk.keys(keys);
        until("the menu to go", || {
            (desk.windows().len() == before).then_some(())
        });
    };
    // The interface knows the real address and answers with `copy_text`.
    choose(&["Down", "Down", "Return"]);
    app.page.told(r#"{"href":"pr-link:5/0"}"#);
    choose(&["Down", "Return"]);
    app.page
        .told(r#""type":"follow_link","href":"pr-link:5/0""#);
}

#[test]
fn there_is_none_where_the_interface_has_its_own() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    let window = desk.window("Postrider");
    show(&app, "div", "e.textContent = 'some words'");
    app.page.run("window.asked = 0; document.addEventListener('contextmenu', () => { asked += 1 }, true); return 0");
    desk.settled();
    let before = desk.windows();
    let (x, y) = place(&app, "#probe");
    desk.click_at(&window, x, y, 3);
    app.page.wait("the click", "asked === 1");
    crate::harness::a_moment();
    assert_eq!(desk.windows(), before);
    assert_eq!(app.page.run("return asked"), json!(1));
}
