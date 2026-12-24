//! Where the window is, how it looks before the interface is there, and who may bring it forward.

use crate::harness::{Desk, a_moment, data_dir, until};
use serde_json::json;

#[test]
fn the_window_comes_back_where_it_was() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.start(&[]);
    desk.others.tray();
    let window = desk.window("Postrider");
    desk.tool("wmctrl", &["-i", "-r", &window, "-e", "0,150,90,900,600"]);
    until("the window to move", || {
        (desk.geometry(&window)[2] == 900).then_some(())
    });
    a_moment();
    let placed = desk.geometry(&window);
    // Three times, because an error of one frame's width would add up.
    let mut window = window;
    for _ in 0..3 {
        desk.close(&window);
        desk.no_window();
        desk.others.click_tray();
        window = desk.window("Postrider");
        a_moment();
        assert_eq!(desk.geometry(&window), placed);
    }
    // Maximised, it remembers the size it had before.
    desk.tool(
        "wmctrl",
        &[
            "-i",
            "-r",
            &window,
            "-b",
            "add,maximized_vert,maximized_horz",
        ],
    );
    until("the window to grow", || {
        (desk.geometry(&window)[2] > 1200).then_some(())
    });
    a_moment();
    desk.close(&window);
    desk.no_window();
    desk.others.click_tray();
    let window = desk.window("Postrider");
    until("the window to be large again", || {
        (desk.geometry(&window)[2] > 1200).then_some(())
    });
    desk.tool(
        "wmctrl",
        &[
            "-i",
            "-r",
            &window,
            "-b",
            "remove,maximized_vert,maximized_horz",
        ],
    );
    until("the window to shrink", || {
        (desk.geometry(&window)[2] == 900).then_some(())
    });
    drop(app);
    let kept = std::fs::read_to_string(data_dir(&desk).join("window.json")).unwrap();
    assert!(!kept.contains("path") && kept.len() < 200, "{kept}");
}

#[test]
fn everything_can_be_made_larger_and_stays_so() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    desk.window("Postrider");
    desk.settled();
    let width = |app: &crate::harness::Driven| app.page.eval("window.innerWidth").as_f64().unwrap();
    let before = width(&app);
    desk.keys(&["ctrl+plus"]);
    until("everything to be larger", || {
        (width(&app) < before * 0.95).then_some(())
    });
    let larger = width(&app);
    a_moment();
    drop(app);
    let app = desk.driven(&[]);
    desk.window("Postrider");
    until("it to be as large as before", || {
        ((width(&app) - larger).abs() < 3.0).then_some(())
    });
    desk.settled();
    desk.keys(&["ctrl+0"]);
    until("the usual size", || {
        ((width(&app) - before).abs() < 3.0).then_some(())
    });
}

/// What the user has chosen in the settings of the desktop.
fn prefer(desk: &Desk, scheme: &str) {
    let folder = desk.dir.join("config/glib-2.0/settings");
    std::fs::create_dir_all(&folder).unwrap();
    let text = format!("[org/gnome/desktop/interface]\ncolor-scheme='{scheme}'\n");
    std::fs::write(folder.join("keyfile"), text).unwrap();
}

#[test]
fn it_is_dark_from_the_first_moment() {
    colours_from_the_first_moment(&[]);
}

/// WebKit takes another way there, on which it is easily forgotten.
#[test]
fn it_is_also_dark_where_no_sandbox_can_be_made() {
    colours_from_the_first_moment(&[("WEBKIT_FORCE_SANDBOX", "0")]);
}

fn colours_from_the_first_moment(env: &[(&str, &str)]) {
    let Some(desk) = Desk::new() else { return };
    for (value, ground) in [("prefer-dark", "#0e1311"), ("prefer-light", "#eef2f0")] {
        prefer(&desk, value);
        let mut app = desk.start_with(&[], |c| {
            c.envs(env.iter().copied());
        });
        let window = desk.window("Postrider");
        let mut seen = Vec::new();
        for i in 0..6 {
            let shot = desk.screenshot(&format!("{value}-{i}"));
            let [x, y, w, _] = desk.geometry(&window);
            seen.push(desk.colour_at(&shot, x + w / 2, y + 8));
        }
        println!("{value}: {seen:?}");
        let light = |c: &String| u8::from_str_radix(&c[1..3], 16).unwrap() > 0x80;
        assert!(
            seen.iter().all(|c| light(c) == (value == "prefer-light")),
            "{seen:?} instead of {ground}"
        );
        app.signal("TERM");
        app.ended();
    }
}

/// X11 shows a new part of a window before the program has drawn it, normally for a few milliseconds.
/// A program that stands still lets us look at it.
#[test]
fn what_is_not_drawn_yet_is_no_flash() {
    let Some(desk) = Desk::new() else { return };
    prefer(&desk, "prefer-dark");
    let app = desk.start(&[]);
    let window = desk.window("Postrider");
    desk.painted(&window);
    let resize = |size: &str, width: i32| {
        let place = format!("0,20,20,{size}");
        desk.tool("wmctrl", &["-i", "-r", &window, "-e", &place]);
        until("the window to have its new size", || {
            (desk.geometry(&window)[2] == width).then_some(())
        });
    };
    resize("800,600", 800);
    desk.settled();
    app.signal("STOP");
    resize("1200,800", 1200);
    let shot = desk.screenshot("not-drawn-yet");
    let [x, y, w, h] = desk.geometry(&window);
    assert_eq!(desk.colour_at(&shot, x + w - 100, y + h - 100), "#0e1311");
    app.signal("CONT");
}

/// The interface sets the colours only when it has its settings, and the window may appear before.
#[test]
fn a_page_without_settings_has_the_right_colours_already() {
    let Some(desk) = Desk::new() else { return };
    prefer(&desk, "prefer-dark");
    let app = desk.driven(&[]);
    app.page
        .wait("the interface", "document.querySelector('.app')");
    // Our own page without any script of the interface.
    app.page
        .run("location.href = document.querySelector('link[rel=stylesheet]').href; return 0");
    app.page.wait(
        "the other page",
        "document.readyState === 'complete' && !document.querySelector('#app')",
    );
    let theme = app
        .page
        .run("return document.documentElement.dataset.theme");
    assert_eq!(theme, "dark");
}

#[test]
fn a_second_start_passes_on_what_it_was_for() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page
        .wait("the interface", "document.querySelector('.app')");
    let window = desk.window("Postrider");
    // Another folder is another program. Its window takes the keyboard and covers ours.
    let mut other = desk.start_with(&[], |c| {
        c.arg("--data-dir").arg(desk.dir.join("other"));
    });
    until("the other window in front", || {
        (desk.windows().len() == 2 && desk.active_window() != window).then_some(())
    });
    desk.settled();
    app.page.listen();
    let mut second = desk.start(&["mailto:ada@example.org?subject=Hello"]);
    assert!(second.ended().success());
    app.page.told("mailto:ada@example.org?subject=Hello");
    until("the window to come forward", || {
        (desk.active_window() == window).then_some(())
    });
    // Started by the desktop at login although it runs already: nothing to see.
    assert!(desk.start(&["--background"]).ended().success());
    assert!(other.is_running());
}

#[test]
fn the_desktop_learns_about_login_and_unread_mail() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page
        .wait("the interface", "document.querySelector('.app')");
    let entry = || {
        std::fs::read_dir(desk.dir.join("config/autostart"))
            .ok()?
            .flatten()
            .next()
            .map(|e| e.path())
    };
    assert_eq!(entry(), None);
    super::leaving::set(&app.page, "launch_at_login", &json!(true));
    let file = until("the entry for the login", entry);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("--background") && text.contains("--data-dir"),
        "{text}"
    );
    super::leaving::set(&app.page, "launch_at_login", &json!(false));
    until("the entry to go", || entry().is_none().then_some(()));
    app.page
        .eval("window.__TAURI_INTERNALS__.invoke('set_badge', { count: 3 })");
    assert_eq!(desk.others.tray_text(), "3 unread conversations");
}

#[test]
fn waking_up_and_the_network_are_noticed() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.start(&["--background"]);
    until("the program to listen", || {
        app.log().contains("listens to the computer").then_some(())
    });
    let count = || app.log().matches("the computer is awake").count();
    let logind = |before: bool| {
        desk.others.system_signal(
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            before,
        )
    };
    logind(true);
    a_moment();
    assert_eq!(count(), 0);
    logind(false);
    until("the first time", || (count() == 1).then_some(()));
    let network = |state: u32| {
        desk.others.system_signal(
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager",
            "org.freedesktop.NetworkManager",
            "StateChanged",
            state,
        )
    };
    network(20);
    network(70);
    until("the second time", || (count() == 2).then_some(()));
}
