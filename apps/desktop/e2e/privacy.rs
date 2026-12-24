//! What others can learn about the mail: whoever listens on the network, or looks at the disk and into the memory.

use crate::harness::{
    Contacts, Desk, Listener, Servers, a_moment, find_in_files, find_in_memory, page_of, until,
};
use serde_json::json;
use std::collections::BTreeSet;
use std::time::Duration;

/// Everything that makes a mail client call home, for a computer that is there and for one that has to be
/// looked up first.
fn newsletter(port: u16) -> String {
    let near = format!("http://127.0.0.1:{port}");
    let far = "https://tracker.postrider.invalid";
    format!(
        r#"<html><head><title>x</title><meta http-equiv="refresh" content="0; url={near}/refresh">
<base href="{near}/"><link rel="stylesheet" href="{near}/style.css"><link rel="preconnect" href="{far}">
<link rel="dns-prefetch" href="//lookup.postrider.invalid"><link rel="prefetch" href="{near}/next"><link rel="icon" href="{near}/icon">
<style>@import url("{near}/import.css"); @font-face {{ font-family: spy; src: url("{near}/font.woff2") }}
body {{ font-family: spy; background: url({near}/background) }} p {{ list-style-image: url({far}/list) }} #a::after {{ content: url({near}/after) }}</style></head>
<body background="{near}/attribute" onload="fetch('{near}/script')"><p id="a" style="background-image: url({near}/style)">Harbour festival on Saturday</p>
<img src="{near}/pixel.gif" width="1" height="1"><img srcset="{near}/set 1x, {far}/set 2x"><picture><source srcset="{near}/source"><img src="{far}/picture"></picture>
<video src="{near}/video" poster="{near}/poster" autoplay></video><audio src="{near}/audio" autoplay></audio><object data="{near}/object"></object>
<embed src="{near}/embed"><iframe src="{near}/frame"></iframe><svg><image href="{near}/svg"/><use href="{near}/use#x"/></svg><input type="image" src="{near}/input">
<table background="{near}/table"><tr><td background="{near}/cell">x</td></tr></table><script src="{near}/script.js"></script>
<form action="{near}/form"><button autofocus>Go</button></form><a href="{far}/read" ping="{near}/ping">Read on</a></body></html>"#
    )
}

/// Reading, looking for something and doing nothing are nobody's business.
#[test]
fn only_the_mail_servers_hear_from_it() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let Some(contacts) = Contacts::of(&desk) else {
        return;
    };
    let tracker = Listener::new();
    let user = servers.user("watched");
    servers.deliver(&user, "Tide tables", "High water at 9:14");
    servers.deliver_html(&user, "Festival", &newsletter(tracker.port));
    let app = desk.with_account_as(&contacts.program, &servers, &user);
    app.page.open("Festival");
    app.page.enter(Some("article iframe"));
    app.page.wait(
        "the text",
        "document.body.textContent.includes('Harbour festival')",
    );
    app.page.enter(None);
    a_moment();
    app.page.ask("threads.list", &json!({ "view": { "type": "search", "query": "tide", "account_id": null }, "offset": 0, "limit": 10 }));
    for page in [
        "search/tide",
        "settings/accounts",
        "settings/about",
        "add-account",
        "inbox",
    ] {
        app.page
            .run(&format!("location.hash = '#/{page}'; return 0"));
        a_moment();
    }
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(tracker.heard(), [""; 0]);
    // Whether the one for sending takes the password as well is asked once, when the account is added.
    let own = [servers.0.full().imaps, servers.0.postfix().submissions]
        .map(|port| format!("{}:{port}", servers.0.host()));
    assert_eq!(contacts.addresses(), BTreeSet::from(own));
}

/// The disk of a computer that was lost, and other programs of the same user, tell nothing.
#[test]
fn nothing_readable_is_left_behind() {
    let (Some(desk), Some(servers)) = (Desk::new(), Servers::get()) else {
        return;
    };
    let user = servers.user("secretive");
    let passphrase = "copper kettle on the north shore";
    servers.deliver(&user, "Rendezvous", "Meet me behind the lighthouse");
    let app = desk.with_account(&servers, &user);
    app.page.open("Rendezvous");
    app.page.enter(Some("article iframe"));
    app.page.wait(
        "the text",
        "document.body.textContent.includes('behind the lighthouse')",
    );
    app.page.enter(None);
    app.page.ask(
        "app.set_passphrase",
        &json!({ "current": null, "new": passphrase }),
    );
    let words = [
        "Rendezvous",
        "behind the lighthouse",
        "ada@example.org",
        user.name.as_str(),
        user.password.as_str(),
        passphrase,
    ];
    let on_disk = || find_in_files(&desk.dir, &words);
    assert_eq!(on_disk(), [""; 0], "while it runs");

    // The test itself asks with script, whose text the page has to have. So the lock comes from outside.
    app.page.change("auto_lock_minutes", &json!(60));
    let others = || -> Vec<(u32, String)> {
        let all = app.processes();
        all.into_iter().filter(|p| p.0 != app.pid()).collect()
    };
    let read = |who: &[(u32, String)]| -> Vec<String> {
        who.iter()
            .flat_map(|(pid, name)| {
                find_in_memory(*pid, &words)
                    .into_iter()
                    .map(move |w| format!("{w} in {name}"))
            })
            .collect()
    };
    let before = others();
    assert!(!read(&before).is_empty(), "this test finds nothing at all");
    // The page starts in a new process then, and the driver does not follow it there.
    let old = page_of(app.pid()).unwrap();
    desk.others.lock_screen("org.gnome.ScreenSaver", true);
    until("another process", || {
        page_of(app.pid()).filter(|new| *new != old)
    });
    desk.painted(&desk.window("Postrider"));
    assert_eq!(read(&others()), [""; 0], "while it is locked");
    assert_eq!(on_disk(), [""; 0], "while it is locked");
}
