//! Files the user picks or drops.

use crate::harness::{Desk, a_moment, until};
use serde_json::json;

const MAIL: &str = "document.querySelector('.app')";

#[test]
fn a_picked_file_is_announced_before_the_page_hears_of_it() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    let file = desk.dir.join("home/plan ä.pdf");
    std::fs::write(&file, "x").unwrap();
    app.page.run("window.picked = undefined; window.__TAURI_INTERNALS__.invoke('pick_files', { title: 'Attach files', multiple: true, extensions: ['pdf'] }).then((p) => { window.picked = p }); return 0");
    desk.dialog("Attach files");
    desk.screenshot("pick-files");
    desk.keys_that_show(&["ctrl+l"]);
    desk.paste(file.to_str().unwrap());
    desk.settled();
    desk.screenshot("pick-files-typed");
    desk.keys(&["Return"]);
    app.page.wait("the answer", "window.picked");
    assert_eq!(
        app.page.run("return picked"),
        json!([file.to_str().unwrap()])
    );

    app.page.run("window.folder = undefined; window.__TAURI_INTERNALS__.invoke('pick_folder', { title: 'Where to' }).then((p) => { window.folder = p ?? 'none' }); return 0");
    desk.dialog("Where to");
    desk.keys(&["Escape"]);
    app.page.wait("the answer", "window.folder");
    assert_eq!(app.page.run("return folder"), "none");

    app.page.run("window.saved = undefined; window.__TAURI_INTERNALS__.invoke('pick_save', { title: 'Save as', name: '../plan.pdf' }).then((p) => { window.saved = p ?? 'none' }); return 0");
    desk.dialog("Save as");
    desk.screenshot("pick-save");
    desk.keys(&["Return"]);
    app.page.wait("the answer", "window.saved");
    let saved = app.page.run("return saved");
    assert!(saved.as_str().unwrap().ends_with("/_plan.pdf"), "{saved}");
}

#[test]
fn a_path_the_user_did_not_choose_is_refused() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    let source = json!({ "type": "path", "path": "/etc/passwd" });
    if app.is_stand_in() {
        return;
    }
    let answer = app.page.rpc(
        "drafts.attach",
        &json!({ "draft_id": 1, "source": source, "inline": false }),
    );
    assert_eq!(answer["rejected"]["kind"], "permission", "{answer}");
}

#[test]
fn copied_text_reaches_the_clipboard() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    app.page
        .eval("window.__TAURI_INTERNALS__.invoke('copy_text', { text: 'https://example.org/ä' })");
    let read = || desk.tool("xclip", &["-selection", "clipboard", "-o"]);
    assert_eq!(
        until("the clipboard", || Some(read()).filter(|t| !t.is_empty())),
        "https://example.org/ä"
    );
}

/// A window from which a file can be dragged. A program of its own, started by the test below.
#[test]
#[ignore = "started by the test below"]
fn drag_source() {
    use gtk::prelude::*;
    let Ok(uri) = std::env::var("DRAG_URI") else {
        return;
    };
    gtk::init().unwrap();
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("Source");
    let area = gtk::EventBox::new();
    area.set_size_request(200, 200);
    let targets = [gtk::TargetEntry::new(
        "text/uri-list",
        gtk::TargetFlags::empty(),
        0,
    )];
    area.drag_source_set(
        gtk::gdk::ModifierType::BUTTON1_MASK,
        &targets,
        gtk::gdk::DragAction::COPY,
    );
    area.connect_drag_data_get(move |_, _, data, _, _| {
        data.set_uris(&[&uri]);
    });
    window.add(&area);
    window.show_all();
    gtk::main();
}

/// Drags a file out of a window of another program, in the lower left corner, and lets go of it there.
pub fn drop_file(desk: &Desk, file: &std::path::Path, there: (i32, i32)) {
    let mut source = desk
        .command(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "files::drag_source"])
        .env("DRAG_URI", format!("file://{}", file.display()))
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let window = desk.window("Source");
    desk.tool("wmctrl", &["-i", "-r", &window, "-e", "0,20,300,200,200"]);
    a_moment();
    desk.drag((120, 420), there);
    a_moment();
    source.kill().unwrap();
    source.wait().unwrap();
}

#[test]
fn dropped_files_count_as_chosen_but_not_what_comes_from_the_page() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    app.page.listen();
    let page = desk.window("Postrider");
    desk.tool("wmctrl", &["-i", "-r", &page, "-e", "0,400,100,800,600"]);
    let file = desk.dir.join("home/plan.pdf");
    std::fs::write(&file, "x").unwrap();
    drop_file(&desk, &file, (800, 400));
    app.page.told(file.to_str().unwrap());

    // The same file, but it is the page that says so.
    app.page.run(&format!(
        "told.length = 0; const a = document.createElement('div'); a.textContent = 'drag me'; a.draggable = true;
         a.style = 'position:fixed;left:100px;top:300px;width:200px;height:60px;z-index:9999;background:#fc6;font-size:40px';
         window.dragged = 0; a.addEventListener('dragstart', (e) => {{ dragged += 1; e.dataTransfer.setData('text/uri-list', 'file://{}') }});
         a.addEventListener('dragend', () => {{ dragged += 1 }});
         document.addEventListener('dragover', (e) => e.preventDefault());
         document.body.append(a); return 0",
        file.display()
    ));
    a_moment();
    let [x, y, _, _] = desk.geometry(&page);
    desk.drag((x + 150, y + 330), (x + 500, y + 400));
    desk.screenshot("dragged-inside");
    app.page.wait("the end of the drag", "dragged === 2");
    a_moment();
    assert_eq!(
        app.page
            .run("return told.filter((t) => t.includes('plan.pdf'))"),
        json!([])
    );
}
