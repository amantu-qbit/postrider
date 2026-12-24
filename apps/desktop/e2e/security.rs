//! What the page and a message in it cannot do. A listener on loopback proves that nothing went out.

use crate::harness::{Desk, Listener, Page, a_moment, data_dir};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const MAIL: &str = "document.querySelector('.app')";

/// Collect what the page's policy refuses.
fn watch_policy(page: &Page) {
    page.run("window.refused = []; document.addEventListener('securitypolicyviolation', (e) => refused.push(e.effectiveDirective)); return 0");
}

/// Show HTML the way the interface shows a message (`BodyFrame.svelte`), but without the sanitizer.
fn show(page: &Page, html: &str) {
    let html = serde_json::to_string(html).unwrap();
    page.run(&format!(
        "document.getElementById('hostile')?.remove();
         const f = document.createElement('iframe');
         f.id = 'hostile'; f.srcdoc = {html}; f.referrerPolicy = 'no-referrer';
         f.setAttribute('sandbox', 'allow-same-origin allow-popups');
         f.style = 'position:fixed;inset:60px;width:900px;height:500px;z-index:9999;background:#fff';
         window.framed = false; f.onload = () => {{ window.framed = true }};
         document.body.append(f); return 0"
    ));
    page.wait("the frame", "window.framed");
}

#[test]
fn the_page_itself_reaches_nothing() {
    let Some(desk) = Desk::new() else { return };
    let net = Listener::new();
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    watch_policy(&app.page);
    let out = format!("http://127.0.0.1:{}", net.port);
    let tried = app.page.eval(&format!(
        "(async () => {{
           const no = async (f) => {{ try {{ await f(); return 'allowed'; }} catch {{ return 'refused'; }} }};
           const load = (tag, at) => new Promise((ok, no) => {{ const e = document.createElement(tag); e.onload = ok; e.onerror = no; Object.assign(e, at); document.head.append(e); }});
           return {{
             fetch: await no(() => fetch('{out}/fetch')),
             image: await no(() => load('img', {{ src: '{out}/image' }})),
             script: await no(() => load('script', {{ src: '{out}/script' }})),
             style: await no(() => load('link', {{ rel: 'stylesheet', href: '{out}/style' }})),
             inline: await no(async () => {{ const s = document.createElement('script'); s.textContent = 'window.ran = 1'; document.head.append(s); if (!window.ran) throw 0; }}),
             evaluate: await no(async () => (0, eval)('1')),
             worker: await no(async () => {{ const w = new Worker(URL.createObjectURL(new Blob(['postMessage(1)']))); await new Promise((ok, no) => {{ w.onmessage = ok; w.onerror = no; setTimeout(no, 1000); }}); }}),
             frame: await no(() => new Promise((ok, no) => {{ const f = document.createElement('iframe'); f.src = '{out}/frame'; f.onload = () => f.contentDocument ? no() : ok(); document.body.append(f); setTimeout(no, 1000); }})),
             beacon: await no(async () => {{ if (!navigator.sendBeacon('{out}/beacon')) throw 0; }}),
             socket: await no(() => new Promise((ok, no) => {{ const w = new WebSocket('ws://127.0.0.1:{port}/socket'); w.onopen = ok; w.onerror = no; }})),
             database: await no(() => new Promise((ok, no) => {{ indexedDB.open('x').onsuccess = ok; }})),
             opened: String(window.open('{out}/window')),
           }};
         }})()",
        port = net.port
    ));
    for (what, result) in tried.as_object().unwrap_or_else(|| panic!("{tried}")) {
        assert_ne!(result, "allowed", "{what} in {tried}");
    }
    assert_eq!(tried["opened"], "null");
    app.page.run(&format!("for (const rel of ['prefetch', 'preconnect', 'dns-prefetch', 'preload', 'icon']) {{ const l = document.createElement('link'); l.rel = rel; l.as = 'image'; l.href = '{out}/' + rel; document.head.append(l); }} return 0"));
    let refused = app.page.run("return refused");
    assert!(
        refused.as_array().is_some_and(|r| r.len() >= 5),
        "{refused}"
    );
    // Away from here.
    let before = app.page.run("return location.href");
    app.page
        .run(&format!("location.href = '{out}/away'; return 0"));
    a_moment();
    app.page
        .run("location.assign('file:///etc/passwd'); return 0");
    a_moment();
    assert_eq!(app.page.run("return location.href"), before);
    assert_eq!(net.heard(), Vec::<String>::new());
}

#[test]
fn a_hostile_message_stays_in_its_frame() {
    let Some(desk) = Desk::new() else { return };
    let net = Listener::new();
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    app.page.run("window.followed = []; return 0");
    let out = format!("http://127.0.0.1:{}", net.port);
    show(
        &app.page,
        &format!(
            r#"<meta http-equiv="refresh" content="0; url={out}/refresh"><base href="{out}/base/"><link rel="stylesheet" href="{out}/style">
            <style>@import url("{out}/import"); body {{ background: url({out}/background) }} @font-face {{ font-family: x; src: url({out}/font) }} p {{ font-family: x }}</style>
            <script>parent.ran = 'inline'</script><script src="{out}/script"></script><img src="{out}/image" onerror="parent.ran = 'handler'" srcset="{out}/set 2x">
            <svg onload="parent.ran = 'svg'"><image href="{out}/svg"/></svg><video src="{out}/video" autoplay poster="{out}/poster"></video><audio src="{out}/audio" autoplay></audio>
            <object data="{out}/object"></object><embed src="{out}/embed"><iframe src="{out}/inner"></iframe><iframe srcdoc="<script>top.ran = 'nested'</script>"></iframe>
            <p style="height:30px"><a id="web" href="{out}/web">web</a></p><p style="height:30px"><a id="blank" target="_blank" ping="{out}/ping" href="{out}/blank">blank</a></p>
            <p style="height:30px"><a id="top" target="_top" href="{out}/top">top</a></p><p style="height:30px"><a id="js" href="javascript:parent.ran = 'link'">js</a></p>
            <p style="height:30px"><a id="load" download href="{out}/download">load</a></p><p style="height:30px"><a id="data" target="_blank" href="data:text/html,<script>opener.ran='data'</script>">data</a></p>
            <p style="height:30px"><a id="file" href="file:///etc/passwd">file</a></p>
            <form action="{out}/form" method="post"><input name="a" value="secret"><button id="send">send</button></form>
            <form action="{out}/dialog" target="_blank"><button id="send2">send</button></form>"#
        ),
    );
    let before = app.page.run("return location.href");
    for id in [
        "web", "blank", "top", "js", "load", "data", "file", "send", "send2",
    ] {
        app.page.enter(Some("#hostile"));
        app.page.click(&format!("#{id}"));
        app.page.enter(None);
    }
    a_moment();
    app.page.screenshot("hostile");
    assert_eq!(app.page.run("return location.href"), before);
    assert_eq!(app.page.run("return window.ran ?? null"), Value::Null);
    assert_eq!(
        app.page
            .run("return document.getElementById('hostile').contentDocument.URL"),
        "about:srcdoc"
    );
    assert_eq!(
        app.page.run(
            "return typeof document.getElementById('hostile').contentWindow.__TAURI_INTERNALS__"
        ),
        "undefined"
    );
    assert_eq!(desk.windows().len(), 1);
    assert_eq!(net.heard(), Vec::<String>::new());
}

#[test]
fn links_in_messages_go_to_the_interface() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    app.page.listen();
    // `BodyFrame.svelte` sends all links to new windows, which is how they get out of the frame.
    show(
        &app.page,
        r#"<base target="_blank"><p><a id="first" href="pr-link:5/0">first</a></p><p><a id="second" href="pr-link:5/1">second</a></p>"#,
    );
    for id in ["first", "second"] {
        app.page.enter(Some("#hostile"));
        app.page.click(&format!("#{id}"));
        app.page.enter(None);
    }
    app.page
        .told(r#""type":"follow_link","href":"pr-link:5/0""#);
    app.page
        .told(r#""type":"follow_link","href":"pr-link:5/1""#);
    assert_eq!(
        app.page
            .run("return document.getElementById('hostile').contentDocument.URL"),
        "about:srcdoc"
    );
}

#[test]
fn the_page_has_no_more_rights_than_it_needs() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    for (command, arguments) in [
        (
            "plugin:event|listen",
            "{ event: 'x', target: { kind: 'Any' }, handler: 1 }",
        ),
        ("plugin:event|emit", "{ event: 'x' }"),
        ("plugin:window|create", "{ options: { label: 'x' } }"),
        ("plugin:window|close", "{ label: 'main' }"),
        (
            "plugin:webview|create_webview_window",
            "{ options: { label: 'x', url: 'https://example.org' } }",
        ),
        ("plugin:path|resolve_directory", "{ directory: 1 }"),
        ("plugin:app|version", "{}"),
        ("plugin:resources|close", "{ rid: 0 }"),
        ("plugin:image|from_path", "{ path: '/etc/passwd' }"),
        ("plugin:menu|new", "{}"),
        ("plugin:tray|new", "{}"),
        ("plugin:shell|open", "{ path: '/bin/sh' }"),
        ("nothing", "{}"),
    ] {
        let answer = app.page.eval(&format!(
            "window.__TAURI_INTERNALS__.invoke({command:?}, {arguments})"
        ));
        assert!(answer["rejected"].is_string(), "{command}: {answer}");
    }
    let asked = app.page.eval(
        "(async () => ({
           place: await new Promise((r) => navigator.geolocation ? navigator.geolocation.getCurrentPosition(() => r('allowed'), () => r('refused')) : r('missing')),
           notify: typeof Notification === 'undefined' ? 'missing' : await Notification.requestPermission(),
           camera: navigator.mediaDevices ? await navigator.mediaDevices.getUserMedia({ video: true }).then(() => 'allowed', () => 'refused') : 'missing',
           clipboard: navigator.clipboard?.readText ? await Promise.race([navigator.clipboard.readText().then(() => 'allowed', () => 'refused'), new Promise((r) => setTimeout(r, 1500, 'waiting'))]) : 'missing',
           workers: 'serviceWorker' in navigator, webgl: !!document.createElement('canvas').getContext('webgl'),
         }))()",
    );
    println!("{asked}");
    for what in ["place", "notify", "camera", "clipboard"] {
        assert!(
            ["missing", "refused", "denied"].contains(&asked[what].as_str().unwrap()),
            "{what} in {asked}"
        );
    }
    assert_eq!(
        (&asked["workers"], &asked["webgl"]),
        (&json!(false), &json!(false))
    );
}

#[test]
fn pictures_come_with_their_restrictions() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.driven(&[]);
    app.page.wait("the interface", MAIL);
    // The engine decides what there is. Here only that it is asked, and that its answer is no page.
    let answer = app.page.eval("new Promise((r) => { const i = new Image(); i.onload = () => r('shown'); i.onerror = () => r('refused'); i.src = 'mail://localhost/part/1/1'; document.body.append(i); })");
    assert_eq!(answer, "refused");
    app.page.run("const f = document.createElement('iframe'); f.id = 'part'; f.src = 'mail://localhost/part/1/1'; document.body.append(f); return 0");
    app.page
        .run("location.href = 'mail://localhost/part/1/1'; return 0");
    a_moment();
    assert!(app.page.run("return location.protocol") == "tauri:");
    assert!(
        app.page.run(
            "return refusedFrame = document.getElementById('part').contentDocument?.URL ?? 'other'"
        ) != "mail://localhost/part/1/1"
    );
}

/// Whoever takes over the process that reads the mail finds nothing in it but that mail.
#[test]
fn the_page_lives_in_a_sandbox() {
    let Some(desk) = Desk::new() else { return };
    let app = desk.start(&[]);
    desk.window("Postrider");
    if app.log().contains("allows no sandbox") {
        eprintln!("skipped: this system allows no sandbox");
        return;
    }
    std::fs::write(desk.dir.join("home/secret"), "x").unwrap();
    let all = app.processes();
    let web = all.iter().find(|p| p.1.starts_with("WebKitWebProc"));
    let web = PathBuf::from(format!("/proc/{}", web.expect("a page").0));
    let inside = web.join("root");
    assert!(inside.join("usr/share").exists());
    let data = data_dir(&desk);
    for hidden in [
        &desk.dir.join("home"),
        &data.join("window.json"),
        &data.join("webview/localstorage"),
    ] {
        let there = inside.join(hidden.strip_prefix("/").unwrap());
        assert!(!there.exists(), "{}", there.display());
    }
    let seen = std::fs::read_dir(inside.join(data.strip_prefix("/").unwrap()));
    let seen: Vec<_> = seen
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(seen.iter().all(|n| n == "webview"), "{seen:?}");
    let network = |p: &Path| std::fs::read_link(p.join("ns/net")).unwrap();
    assert_ne!(network(&web), network(Path::new("/proc/self")));
    let status = std::fs::read_to_string(web.join("status")).unwrap();
    assert!(status.contains("Seccomp:\t2") && status.contains("NoNewPrivs:\t1"));
}
