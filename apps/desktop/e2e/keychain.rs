//! The key of the mail store in a real GNOME Keyring: open, locked, missing, and one that hangs.

use crate::harness::{Desk, Driven, data_dir, until};
use crate::kept::Keychain;
use serde_json::json;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const KEY: &[u8] = &[7; 32];

/// Runs in a process of its own, because the address of the message bus belongs to the process.
#[test]
#[ignore = "started by the tests below"]
fn probe() {
    let Ok(order) = std::env::var("PROBE") else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let keychain = Keychain::new(std::env::var("PROBE_DATA").unwrap().as_ref());
    let answer = runtime.block_on(async {
        match order.as_str() {
            "write" => keychain.write(KEY).await.map(|()| "done".to_owned()),
            "delete" => keychain.delete().await.map(|()| "done".to_owned()),
            _ => keychain
                .read()
                .await
                .map(|k| k.map_or("nothing".to_owned(), |k| format!("found {}", *k == KEY))),
        }
    });
    println!("<{}>", answer.unwrap_or_else(|e| format!("{:?}", e.kind)));
}

/// `read`, `write` or `delete` with the program's own code.
fn begin(desk: &Desk, order: &str) -> Child {
    let mut c = desk.command(std::env::current_exe().unwrap());
    c.args(["--ignored", "--exact", "keychain::probe", "--nocapture"])
        .env("PROBE", order)
        .env("PROBE_DATA", desk.dir.join("home"));
    c.stdout(Stdio::piped()).spawn().unwrap()
}

fn end(child: Child) -> String {
    let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    out.split_once('<')
        .and_then(|(_, rest)| rest.split_once('>'))
        .unwrap_or_else(|| panic!("{out}"))
        .0
        .to_owned()
}

fn ask(desk: &Desk, order: &str) -> String {
    end(begin(desk, order))
}

#[test]
fn an_open_keychain_keeps_the_key() {
    let Some(desk) = Desk::new() else { return };
    assert_eq!(ask(&desk, "read"), "nothing");
    assert_eq!(ask(&desk, "delete"), "done", "nothing to delete is fine");
    assert_eq!(ask(&desk, "write"), "done");
    assert_eq!(ask(&desk, "write"), "done", "replaces");
    assert_eq!(ask(&desk, "read"), "found true");
    let entries = desk.entries();
    assert_eq!(entries.matches("secret = ").count(), 1, "{entries}");
    assert!(
        entries.contains(&format!("secret = {}", "07".repeat(32)))
            && entries.contains("Postrider mail store"),
        "{entries}"
    );
    assert_eq!(ask(&desk, "delete"), "done");
    assert_eq!(ask(&desk, "read"), "nothing");
}

#[test]
fn a_locked_keychain_waits_for_the_user() {
    let Some(mut desk) = Desk::new() else { return };
    assert_eq!(ask(&desk, "write"), "done");
    desk.stop_keyring();
    desk.start_locked_keyring();
    let mut reading = begin(&desk, "read");
    // Longer than the limit for things that answer at once.
    std::thread::sleep(Duration::from_secs(13));
    desk.screenshot("keyring-asks");
    assert!(
        reading.try_wait().unwrap().is_none(),
        "gave up although the question is on the screen"
    );
    desk.answer_keyring();
    assert_eq!(end(reading), "found true");
    // The user does not want to.
    desk.stop_keyring();
    desk.start_locked_keyring();
    let reading = begin(&desk, "read");
    desk.refuse_keyring();
    assert_eq!(end(reading), "Locked");
}

#[test]
fn a_keychain_that_dies_while_it_asks_is_not_waited_for() {
    let Some(mut desk) = Desk::new() else { return };
    assert_eq!(ask(&desk, "write"), "done");
    desk.stop_keyring();
    desk.start_locked_keyring();
    let reading = begin(&desk, "read");
    desk.wait_for_keyring_question();
    desk.stop_keyring();
    let start = Instant::now();
    assert_ne!(end(reading), "found true");
    assert!(start.elapsed() < Duration::from_secs(30));
}

#[test]
fn no_keychain_at_all_is_told_apart() {
    let Some(desk) = Desk::with(|c| c.keychain = false) else {
        return;
    };
    assert_eq!(ask(&desk, "read"), "Unsupported");
    assert_eq!(ask(&desk, "write"), "Unsupported");
    let mut c = desk.command(std::env::current_exe().unwrap());
    c.args(["--ignored", "--exact", "keychain::probe", "--nocapture"])
        .env("PROBE", "read")
        .env("PROBE_DATA", &desk.dir);
    let without_session = c
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nowhere")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    assert_eq!(end(without_session), "Unsupported");
}

#[test]
fn a_keychain_that_hangs_does_not_block_the_start() {
    let Some(mut desk) = Desk::new() else { return };
    assert_eq!(ask(&desk, "write"), "done");
    desk.stop_keyring();
    desk.others.pretend_to_be_a_keychain();
    let start = Instant::now();
    assert_eq!(ask(&desk, "read"), "Timeout");
    assert!(start.elapsed() < Duration::from_secs(35));
}

fn state(app: &Driven) -> String {
    app.page.rpc("app.bootstrap", &json!({}))["store"]
        .as_str()
        .unwrap_or("none")
        .to_owned()
}

#[test]
fn the_program_finds_its_key_again() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    if app.is_stand_in() {
        return;
    }
    assert_eq!(state(&app), "open");
    let secret = |text: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix("secret = "))
            .unwrap()
            .to_owned()
    };
    let key = secret(&desk.entries());
    assert_eq!(key.len(), 64);
    assert!(!app.log().contains(&key));
    app.signal("TERM");
    app.ended();
    drop(app);
    // The folder has moved, and the key is still found.
    let moved = desk.dir.join("moved");
    std::fs::rename(data_dir(&desk), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, data_dir(&desk)).unwrap();
    let app = desk.driven(&[]);
    assert_eq!(state(&app), "open");
    assert_eq!(secret(&desk.entries()), key);
    // Another folder has a key of its own.
    let mut other = desk.start_with(&["--background"], |c| {
        c.arg("--data-dir").arg(desk.dir.join("other"));
    });
    until("a second entry", || {
        (desk.entries().matches("secret = ").count() == 2).then_some(())
    });
    other.signal("TERM");
    other.ended();
}

#[test]
fn the_program_shows_itself_while_the_keychain_asks() {
    let Some(mut desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    if app.is_stand_in() {
        return;
    }
    app.signal("TERM");
    app.ended();
    drop(app);
    desk.stop_keyring();
    desk.start_locked_keyring();
    let app = desk.start(&[]);
    desk.window("Postrider");
    desk.wait_for_keyring_question();
    desk.screenshot("program-while-keyring-asks");
    desk.answer_keyring();
    until("the store to open", || {
        app.log().contains("the engine has started").then_some(())
    });
}

#[test]
fn without_a_keychain_the_user_chooses_a_passphrase() {
    let Some(desk) = Desk::with(|c| c.keychain = false) else {
        return;
    };
    let app = desk.driven(&[]);
    if app.is_stand_in() {
        return;
    }
    assert_eq!(state(&app), "needs_passphrase");
    app.page.screenshot("no-keychain");
}
