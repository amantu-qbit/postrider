//! Writing, sending and leaving, with everything around it that a browser does not have.

use crate::files::drop_file;
use crate::harness::{Desk, Driven, Servers, a_moment, on_server, page_of, until};
use pr_testbed::User;
use pr_testbed::lag::Lag;
use serde_json::json;
use std::time::{Duration, Instant};

const LETTER: &str = "document.querySelector('[data-composer]')";
const NO_LETTER: &str = "!document.querySelector('[data-composer]')";
const TEXT: &str = "[data-composer] [role=textbox][aria-label=Message]";
const TYPED: &str = "document.querySelector('[data-composer] [role=textbox][aria-label=Message]').textContent.replaceAll('\\u00a0', ' ')";

/// A letter to somebody, written with the keyboard.
///
/// The keys go to the window and wait their turn there. A click of the script does not, so each field has to
/// be complete before the next one.
fn write(desk: &Desk, app: &Driven, to: &str, subject: &str, text: &str) {
    app.page.press("Compose");
    app.page.wait("the letter", LETTER);
    a_moment();
    desk.type_text(&format!("{to},"));
    app.page.wait("the recipient", &format!(
        "[...document.querySelectorAll('[data-composer] .chips button')].some((b) => (b.getAttribute('aria-label') ?? '').startsWith({to:?}))"
    ));
    app.page.click("[data-composer] input[aria-label=Subject]");
    desk.type_text(subject);
    app.page.wait("the subject", &format!("document.querySelector('[data-composer] input[aria-label=Subject]').value === {subject:?}"));
    app.page.click(TEXT);
    desk.type_text(text);
    app.page
        .wait("the text", &format!("{TYPED}.includes({text:?})"));
}

fn raw(servers: &Servers, user: &User, folder: &str) -> String {
    let mut imap = servers.0.imap(user);
    let uids = imap.uids(folder);
    assert_eq!(uids.len(), 1, "{folder}");
    String::from_utf8_lossy(&imap.raw(folder, uids[0])).into_owned()
}

#[test]
fn a_link_becomes_a_letter_with_a_file_and_arrives() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let (me, you) = (servers.user("writes"), servers.user("gets"));
    let app = desk.with_account(&servers, &me);
    app.page.change("undo_send_secs", &json!(0));
    // Somebody clicks an address on a web page, and the browser starts the program once more.
    let link = format!(
        "mailto:{}?subject=Harbour%20dues&body=Dear%20all%2C",
        you.name
    );
    assert!(desk.start(&[&link]).ended().success());
    app.page.wait("the letter", LETTER);
    let window = desk.window("Postrider");
    desk.tool("wmctrl", &["-i", "-r", &window, "-e", "0,400,20,800,700"]);
    app.page.wait("the subject", "document.querySelector('[data-composer] input[aria-label=Subject]').value === 'Harbour dues'");
    // The text of the link ends with an empty line to go on in.
    app.page.click(TEXT);
    desk.keys(&["ctrl+End"]);
    desk.type_text("they are due.");
    let file = desk.dir.join("home/plan of the pier.pdf");
    std::fs::write(&file, "%PDF-1.4 of the pier").unwrap();
    drop_file(&desk, &file, (900, 450));
    app.page.wait(
        "the file",
        "document.querySelector('[data-composer]').textContent.includes('plan of the pier')",
    );
    desk.screenshot("letter-with-file");
    app.page.click(TEXT);
    desk.keys(&["ctrl+Return"]);
    app.page.wait("the letter to go", NO_LETTER);
    on_server("the letter", || {
        servers.subjects(&you, "INBOX") == ["Harbour dues"]
    });
    let got = raw(&servers, &you, "INBOX");
    assert!(
        got.contains("Dear all,\r\nthey are due.") && got.contains("plan of the pier.pdf"),
        "{got}"
    );
    on_server("the copy", || {
        servers.subjects(&me, "Sent") == ["Harbour dues"]
    });
}

#[test]
fn what_was_typed_last_is_kept_when_the_window_closes() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let me = servers.user("closes");
    let app = desk.with_account(&servers, &me);
    desk.others.tray();
    let window = desk.window("Postrider");
    write(
        &desk,
        &app,
        &me.name,
        "Half a thought",
        "It should have been",
    );
    // There was no time to save it.
    desk.type_text(" longer");
    desk.close(&window);
    desk.no_window();
    on_server("the draft with its last word", || {
        servers.subjects(&me, "Drafts") == ["Half a thought"]
            && raw(&servers, &me, "Drafts").contains("It should have been longer")
    });
}

#[test]
fn a_letter_still_goes_out_when_the_program_is_quit() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let (me, you) = (servers.user("quits"), servers.user("gets"));
    let app = desk.with_account(&servers, &me);
    desk.others.tray();
    app.page.change("undo_send_secs", &json!(30));
    write(
        &desk,
        &app,
        &you.name,
        "On the way out",
        "The key is under the mat.",
    );
    desk.keys(&["ctrl+Return"]);
    app.page.wait("the letter to go", NO_LETTER);
    desk.others.choose_in_tray("Quit");
    app.ended();
    // Nobody can take it back any more, so there was nothing to wait for.
    assert_eq!(servers.subjects(&you, "INBOX"), ["On the way out"]);
}

/// With the keyboard alone: the driver does not follow the page into the new process that it gets.
#[test]
fn a_letter_is_open_again_after_the_screen_was_locked() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let (me, you) = (servers.user("interrupted"), servers.user("gets"));
    let passphrase = "copper kettle on the north shore";
    servers.deliver(&me, "Tide tables", "High water at 9:14");
    let app = desk.with_account(&servers, &me);
    app.page.row("Tide tables");
    app.page.change("undo_send_secs", &json!(0));
    app.page.ask(
        "app.set_passphrase",
        &json!({ "current": null, "new": passphrase }),
    );
    app.page.change("auto_lock_minutes", &json!(60));
    desk.others.tray();
    desk.others.choose_in_tray("Quit");
    app.ended();

    let link = format!(
        "mailto:{}?subject=The%20ferry&body=It%20leaves%20at%20nine",
        you.name
    );
    let app = desk.start_with(&[&link], servers.trusted());
    let window = desk.window("Postrider");
    let unlock = || {
        desk.painted(&window);
        desk.settled();
        desk.type_text(passphrase);
        desk.keys(&["Return"]);
        until("the number of unread messages", || {
            desk.others.tray_text().contains('1').then_some(())
        });
        desk.settled();
    };
    unlock();
    desk.type_text("Do not be late");
    desk.settled();
    let old = page_of(app.pid()).unwrap();
    desk.others.lock_screen("org.gnome.ScreenSaver", true);
    until("another process", || {
        page_of(app.pid()).filter(|new| *new != old)
    });
    unlock();
    desk.screenshot("open-again");
    desk.keys(&["ctrl+Return"]);
    on_server("the letter", || {
        servers.subjects(&you, "INBOX") == ["The ferry"]
    });
    let letter = raw(&servers, &you, "INBOX");
    assert!(
        letter.contains("It leaves at nine") && letter.contains("Do not be late"),
        "{letter}"
    );
}

#[test]
fn without_a_network_quitting_is_quick_and_the_letter_goes_out_the_next_time() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let (me, you) = (servers.user("offline"), servers.user("gets"));
    let lines = [servers.0.full().imaps, servers.0.postfix().submissions]
        .map(|port| Lag::to((servers.0.host(), port)));
    let app = desk.driven_with(&[], servers.trusted());
    app.page
        .wait("the interface", "document.querySelector('.app')");
    app.page
        .add(&me, &servers.config(&me, Some(&lines[0]), Some(&lines[1])));
    app.page.change("undo_send_secs", &json!(0));
    desk.others.tray();
    lines.iter().for_each(|l| l.set_online(false));
    write(
        &desk,
        &app,
        &you.name,
        "From the ferry",
        "There is no network here.",
    );
    desk.keys(&["ctrl+Return"]);
    app.page.wait("the letter to go", NO_LETTER);
    let window = desk.window("Postrider");
    let start = Instant::now();
    desk.others.choose_in_tray("Quit");
    // Somebody may count on the letter, so they hear that it is still here.
    until("the question", || {
        (desk.active_window() != window).then_some(())
    });
    assert!(
        start.elapsed() < Duration::from_secs(15),
        "quitting took {:?}",
        start.elapsed()
    );
    desk.settled();
    desk.screenshot("quit-with-a-letter");
    // What happens without thinking is to stay.
    desk.keys(&["Left", "Return"]);
    app.ended();
    lines.iter().for_each(|l| l.set_online(true));
    let mut again = desk.start_with(&[], servers.trusted());
    on_server("the letter", || {
        servers.subjects(&you, "INBOX") == ["From the ferry"]
    });
    on_server("the copy", || {
        servers.subjects(&me, "Sent") == ["From the ferry"]
    });
    assert!(again.is_running());
    assert_eq!(servers.subjects(&you, "INBOX"), ["From the ferry"]);
}
