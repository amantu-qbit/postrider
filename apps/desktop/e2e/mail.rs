//! The whole program with a real account, on a real mail server.

use crate::harness::{Desk, MAIL, Servers, a_moment, on_server, until};
use serde_json::json;

/// Everything a day consists of, in the webview of the system instead of a browser.
#[test]
fn mail_is_read_sorted_and_put_back() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let user = servers.user("reads");
    servers.deliver(&user, "Tide tables", "High water at 9:14");
    let app = desk.with_account(&servers, &user);
    app.page.row("Tide tables");
    // By itself, and at once.
    servers.deliver(&user, "Harbour dues", "Paid until May");
    app.page.row("Harbour dues");
    desk.screenshot("mail-list");
    app.page.open("Tide tables");
    app.page.enter(Some("article iframe"));
    app.page.wait(
        "the text",
        "document.body.textContent.includes('High water at 9:14')",
    );
    app.page.enter(None);
    desk.settled();
    desk.screenshot("mail-message");
    // Whoever only reads keeps no processor busy.
    app.page.run(
        "const ask = window.requestAnimationFrame; window.frames_asked = 0; \
         window.requestAnimationFrame = (f) => { window.frames_asked++; return ask.call(window, f); };",
    );
    std::thread::sleep(std::time::Duration::from_secs(1));
    let asked = app.page.eval("window.frames_asked").as_u64().unwrap();
    assert!(asked < 10, "{asked} pictures were asked for in a second");
    on_server("the message to be read", || {
        servers
            .0
            .imap(&user)
            .messages("INBOX")
            .iter()
            .any(|m| m.has_flag("\\Seen"))
    });
    let window = desk.window("Postrider");
    desk.click_at(&window, 700, 300, 1);
    desk.keys(&["e"]);
    on_server("it to be archived", || {
        servers.subjects(&user, "Archive") == ["Tide tables"]
    });
    desk.keys(&["z"]);
    on_server("it to come back", || {
        servers.subjects(&user, "INBOX").len() == 2
    });
    app.page.row("Tide tables");
}

#[test]
fn mail_that_arrives_while_the_window_is_closed_is_announced_and_dealt_with() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let user = servers.user("away");
    let app = desk.with_account(&servers, &user);
    desk.others.tray();
    let pid = app.pid();
    desk.close(&desk.window("Postrider"));
    desk.no_window();
    let (inbox, archive) = (
        || servers.subjects(&user, "INBOX"),
        || servers.subjects(&user, "Archive"),
    );

    servers.deliver(&user, "First", "One");
    let shown = desk.others.notification(1);
    assert_eq!(
        (shown.title.as_str(), shown.body.as_str()),
        ("Ada Lovelace", "First\nOne")
    );
    until("the number below the icon", || {
        desk.others.tray_text().contains('1').then_some(())
    });
    desk.others.click_notification(shown.id, "read");
    on_server("the first to be read", || {
        servers.0.imap(&user).status("INBOX").unseen == 0
    });

    servers.deliver(&user, "Second", "Two");
    let shown = desk.others.notification(2);
    assert_eq!(shown.body, "Second\nTwo");
    desk.others.click_notification(shown.id, "archive");
    on_server("the second to be archived", || {
        archive() == ["Second"] && inbox() == ["First"]
    });

    servers.deliver(&user, "Third", "Three");
    let shown = desk.others.notification(3);
    desk.others.click_notification(shown.id, "default");
    let window = desk.window("Postrider");
    desk.painted(&window);
    desk.settled();
    desk.screenshot("opened-from-notification");
    // Not in a frame of the driver any more: the window is a new one. What was opened is read, though.
    on_server("the third to be read", || {
        servers.0.imap(&user).status("INBOX").unseen == 0
    });
    assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
}

/// From the button to the file, through the dialogs of the desktop.
#[test]
fn an_attachment_becomes_a_file() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let user = servers.user("files");
    servers.deliver_file(
        &user,
        "Tide tables",
        "High water at 9:14",
        "tides ä.pdf",
        "%PDF-1.4 of the harbour",
    );
    let app = desk.with_account(&servers, &user);
    app.page.open("Tide tables");
    let folder = desk.dir.join("home/Papers");
    std::fs::create_dir_all(&folder).unwrap();
    let saved = |path: std::path::PathBuf| {
        until("the file", || {
            std::fs::read_to_string(&path)
                .ok()
                .filter(|text| text == "%PDF-1.4 of the harbour")
        });
    };
    app.page.press("Save tides");
    desk.dialog("Save attachment");
    desk.screenshot("save-attachment");
    // The folder for downloads, which is the home of somebody who has none.
    desk.keys(&["Return"]);
    saved(desk.dir.join("home/tides ä.pdf"));
    app.page.wait(
        "the confirmation",
        "document.body.textContent.includes('Saved tides')",
    );
    desk.settled();
    desk.screenshot("attachment-saved");
    // Another folder, and the next file goes there as well.
    app.page.press("Save tides");
    desk.dialog("Save attachment");
    desk.keys_that_show(&["ctrl+l"]);
    desk.paste(folder.to_str().unwrap());
    desk.settled();
    desk.keys(&["End", "Return"]);
    saved(folder.join("tides ä.pdf"));
    std::fs::remove_file(folder.join("tides ä.pdf")).unwrap();
    app.page.press("Save tides");
    desk.dialog("Save attachment");
    desk.keys(&["Return"]);
    saved(folder.join("tides ä.pdf"));
}

/// The driver of the tests keeps dialogs for printing away from the desktop, so this goes without it.
#[test]
fn a_message_becomes_a_sheet_of_paper() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let user = servers.user("prints");
    servers.deliver(&user, "Tide tables", "High water at 9:14");
    let app = desk.with_account(&servers, &user);
    app.page.row("Tide tables");
    desk.others.tray();
    desk.others.choose_in_tray("Quit");
    app.ended();
    // Without a printer, the dialog offers a file where the program was started, which is this folder for whoever
    // takes it from a menu.
    let home = desk.dir.join("home");
    let mut again = desk.start_with(&[], |command| {
        servers.trusted()(command);
        command.current_dir(&home);
    });
    let window = desk.window("Postrider");
    desk.painted(&window);
    desk.settled();
    desk.click_at(&window, 700, 160, 1);
    desk.settled();
    desk.click_at(&window, 1189, 141, 1);
    let dialog = desk.dialog("Print");
    desk.click_at(&dialog, 82, 106, 1);
    desk.settled();
    desk.screenshot("print");
    desk.keys(&["alt+p"]);
    let pdf = until("the printed page", || {
        std::fs::read(home.join("output.pdf"))
            .ok()
            .filter(|pdf| pdf.ends_with(b"%%EOF\n"))
    });
    assert!(pdf.starts_with(b"%PDF"));
    assert!(again.is_running());
}

/// Pictures of every page, to be looked at: WebKitGTK is another engine than Chromium.
#[test]
fn every_page_looks_as_it_should() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let user = servers.user("pages");
    for (subject, text) in [
        ("Tide tables", "High water at 9:14"),
        ("Harbour dues", "Paid until May"),
        ("Crew list", "Six of us"),
    ] {
        servers.deliver(&user, subject, text);
    }
    let app = desk.with_account(&servers, &user);
    app.page.row("Crew list");
    let pages = [
        "inbox",
        "drafts",
        "search/tide",
        "settings/general",
        "settings/accounts",
        "settings/compose",
        "settings/filters",
        "settings/labels",
        "settings/contacts",
        "settings/security",
        "settings/notifications",
        "settings/shortcuts",
        "settings/about",
        "add-account",
    ];
    for page in pages {
        app.page
            .run(&format!("location.hash = '#/{page}'; return 0"));
        a_moment();
        desk.settled();
        desk.screenshot(&format!("page-{}", page.replace('/', "-")));
    }
    app.page.run("location.hash = '#/inbox'; return 0");
    app.page.wait("the inbox", MAIL);
    app.page.change("theme", &json!("dark"));
    desk.settled();
    desk.screenshot("page-dark");
}
