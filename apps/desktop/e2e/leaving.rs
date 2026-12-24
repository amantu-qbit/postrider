//! Closing, quitting, and what is left afterwards.

use crate::harness::{Desk, Page, a_moment, page_of, until};
use serde_json::json;
use std::time::{Duration, Instant};

const MAIL: &str = "document.querySelector('.app')";

#[test]
fn closing_leaves_the_engine_and_nothing_of_the_webview() {
    let Some(desk) = Desk::new() else { return };
    let mut app = desk.start(&[]);
    let window = desk.window("Postrider");
    desk.others.tray();
    let before = app.processes();
    assert!(
        before.iter().any(|p| p.1.starts_with("WebKitWebProc")),
        "{before:?}"
    );
    desk.close(&window);
    desk.no_window();
    until("the webview's processes to end", || {
        (app.processes().len() == 1).then_some(())
    });
    assert!(app.is_running());

    // And back again, several times.
    for _ in 0..3 {
        desk.others.click_tray();
        let window = desk.window("Postrider");
        assert_eq!(desk.active_window(), window);
        desk.close(&window);
        desk.no_window();
        until("the webview's processes to end", || {
            (app.processes().len() == 1).then_some(())
        });
    }
    desk.others.choose_in_tray("Quit");
    assert!(app.ended().success());
}

#[test]
fn closing_quits_where_nobody_shows_an_icon() {
    let Some(desk) = Desk::with(|c| c.tray = false) else {
        return;
    };
    let mut app = desk.start(&[]);
    desk.close(&desk.window("Postrider"));
    assert!(app.ended().success());
}

#[test]
fn closing_quits_if_the_user_wants_that() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    desk.others.tray();
    set(&app.page, "close_to_tray", &json!(false));
    desk.close(&desk.window("Postrider"));
    app.ended();
}

#[test]
fn a_program_nobody_can_see_shows_its_window() {
    let Some(desk) = Desk::new() else { return };
    let mut app = desk.start(&["--background"]);
    desk.others.tray();
    a_moment();
    assert!(desk.windows().is_empty() && app.is_running());
    // The panel crashes and does not come back.
    desk.others.hide_trays();
    desk.window("Postrider");
}

#[test]
fn signals_end_it_without_questions() {
    let Some(desk) = Desk::new() else { return };
    for (args, signal) in [
        (&[][..], "TERM"),
        (&["--background"], "TERM"),
        (&[], "INT"),
        (&["--background"], "HUP"),
    ] {
        let icons = desk.others.icons();
        let mut app = desk.start(args);
        if args.is_empty() {
            desk.window("Postrider");
        }
        until("the icon", || (desk.others.icons() > icons).then_some(()));
        app.signal(signal);
        assert!(app.ended().success(), "{args:?} {signal}");
        desk.no_window();
    }
}

#[test]
fn ends_with_the_session() {
    let Some(desk) = Desk::with(|c| c.session_manager = true) else {
        return;
    };
    let mut app = desk.start(&[]);
    desk.window("Postrider");
    desk.others.ask_to_end_session();
    a_moment();
    assert!(app.is_running(), "the question alone does not end it");
    desk.others.end_session();
    assert!(app.ended().success());
}

/// The test plays the composer: this happens when it is asked to save.
fn on_closing(page: &Page, save: &str) {
    let answer = page.eval(&format!(
        "import(document.querySelector('script[type=module]').src).then((main) => {{
            Object.values(main).find((v) => v?.flush && v.open).flush = {save};
        }})"
    ));
    assert!(answer.is_null(), "{answer}");
}

#[test]
fn what_is_being_written_is_saved_first() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    desk.others.tray();
    // The page hangs, so it cannot say that it is ready.
    on_closing(
        &app.page,
        "() => { for (const end = Date.now() + 60_000; Date.now() < end; ); }",
    );
    let window = desk.window("Postrider");
    let start = Instant::now();
    desk.close(&window);
    desk.no_window();
    let took = start.elapsed().as_secs_f64();
    assert!((1.2..12.0).contains(&took), "closed after {took} s");
}

/// It cannot save, and asks. [`reply`] is the answer.
const CANNOT_SAVE: &str = "(_, stay = () => __TAURI_INTERNALS__.invoke('window_stay')) => {
    stay();
    return new Promise((resolve) => (window.answer = resolve));
}";
const QUESTION: &str = "window.answer";
/// The user takes longer than the interface may.
const THINKING: Duration = Duration::from_millis(2500);

/// Not at once, because the page has to get back to the driver before it goes away.
fn reply(page: &Page, answer: bool) {
    page.run(&format!(
        "setTimeout(answer, 50, {answer}); answer = null; return 0"
    ));
}

#[test]
fn what_cannot_be_saved_keeps_the_window() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    desk.others.tray();
    on_closing(&app.page, CANNOT_SAVE);
    let window = desk.window("Postrider");
    desk.close(&window);
    app.page.wait("the question", QUESTION);
    std::thread::sleep(THINKING);
    reply(&app.page, false);
    std::thread::sleep(THINKING);
    assert_eq!(desk.window("Postrider"), window);
    desk.close(&window);
    app.page.wait("the question again", QUESTION);
    reply(&app.page, true);
    desk.no_window();
    a_moment();
    app.pid();
}

#[test]
fn quitting_waits_for_that_question_too() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    desk.others.tray();
    on_closing(&app.page, CANNOT_SAVE);
    // Nobody can answer what they do not see.
    let window = desk.window("Postrider");
    desk.tool("xdotool", &["windowminimize", "--sync", &window]);
    desk.others.choose_in_tray("Quit");
    app.page.wait("the question", QUESTION);
    until("the window in front", || {
        (desk.active_window() == window).then_some(())
    });
    std::thread::sleep(THINKING);
    reply(&app.page, true);
    app.ended();
}

#[test]
fn the_session_does_not_wait_for_an_answer() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    on_closing(&app.page, CANNOT_SAVE);
    desk.close(&desk.window("Postrider"));
    app.page.wait("the question", QUESTION);
    app.signal("TERM");
    app.ended();
}

#[test]
fn the_mail_is_locked_together_with_the_screen() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    let passphrase = "copper kettle on the north shore";
    let is_locked =
        || app.page.rpc("mailboxes.list", &json!({}))["rejected"]["kind"] == json!("locked");
    let lock_screen = |name: &str, locked: bool| {
        desk.others.lock_screen(name, locked);
        std::thread::sleep(Duration::from_millis(1800));
    };
    lock_screen("org.gnome.ScreenSaver", true);
    assert!(!is_locked(), "there is nothing to unlock it with");
    let answer = app.page.rpc(
        "app.set_passphrase",
        &json!({ "current": null, "new": passphrase }),
    );
    assert!(answer.get("rejected").is_none(), "{answer}");
    lock_screen("org.gnome.ScreenSaver", true);
    assert!(!is_locked(), "nobody has asked for that");
    set(&app.page, "auto_lock_minutes", &json!(60));
    lock_screen("org.gnome.ScreenSaver", false);
    assert!(!is_locked(), "the user has come back");
    // The page starts in a new process then, and the driver does not follow it there.
    let old = page_of(app.pid()).unwrap();
    lock_screen("org.freedesktop.ScreenSaver", true);
    until("another process", || {
        page_of(app.pid()).filter(|new| *new != old)
    });
    assert!(
        app.log()
            .contains("whether the mail can be read locked=true"),
        "{}",
        app.log()
    );
    desk.painted(&desk.window("Postrider"));
    desk.settled();
    desk.screenshot("locked-with-the-screen");
}

pub fn set(page: &Page, name: &str, value: &serde_json::Value) {
    let mut settings = page.rpc("app.bootstrap", &json!({}))["settings"].take();
    assert!(settings.is_object(), "{settings}");
    settings[name] = value.clone();
    let answer = page.rpc("settings.set", &settings);
    assert!(answer.get("rejected").is_none(), "{answer}");
}
