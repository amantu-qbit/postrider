//! Attacks on the renderer: known payloads and random damage. [`common::check`] reads every result
//! with another parser and fails on anything that is not on the allow-list.

mod common;

use common::busy::busy;
use common::{BASE, Place, Random, check, check_html, input};
use pr_mime::*;
use pr_types::api::InviteResponse;
use pr_types::{Address, MessageId};
use std::time::{Duration, Instant};

/// One payload per line. Most have worked against some sanitiser or mail client.
const PAYLOADS: &str = include_str!("fixtures/xss.txt");

const NEWSLETTER: &str = include_str!("fixtures/newsletter.html");

fn payloads() -> impl Iterator<Item = String> {
    PAYLOADS
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with("## "))
        .map(|l| {
            l.replace("\\n", "\n")
                .replace("\\t", "\t")
                .replace("\\0", "\0")
                .replace("\\x01", "\u{1}")
        })
}

fn try_everything(html: &str) {
    let shown = render(&input(html));
    check(&shown);
    check(&render(&RenderInput {
        images: Some(ImageKey(b"key")),
        ..input(html)
    }));
    check(&render(&RenderInput {
        html: None,
        text: Some(html),
        ..input("")
    }));

    let context = ComposeContext {
        resource_base: BASE,
        related: Some((MessageId(7), &[])),
        ..Default::default()
    };
    let clean = clean_html(html, &context);
    check_html(&clean, Place::Editor);
    assert_eq!(
        clean_html(&clean, &context),
        clean,
        "cleaning twice is the same as cleaning once"
    );
    let sent = outgoing_html(&clean, Some(html), &context);
    check_html(&sent.html, Place::Wire);
    // What somebody copies from a message into a draft.
    check_html(&clean_html(&shown.html, &context), Place::Editor);
    let from = Address::new(Some(html), "a@x.org");
    let original = Original {
        from: &from,
        to: &[],
        cc: &[],
        date: 0,
        subject: html,
        text: None,
        html: Some(html),
    };
    let quote = quote_reply(&original, &context);
    check_html(&quote, Place::Editor);
    assert_eq!(clean_html(&quote, &context), quote);
}

/// A payload in the places where its author hopes to find it.
fn placed(p: &str) -> [String; 12] {
    [
        p.to_owned(),
        format!("<table><tr><td>{p}</td></tr></table>"),
        format!("<table>{p}"),
        format!("<p>a</p><blockquote type=cite>{p}</blockquote>"),
        format!("<a href=\"{p}\">x</a>"),
        format!("<a href='{p}'>x</a>"),
        format!("<div style=\"{p}\" title='{p}' class={p}>x</div>"),
        format!("<style>{p}</style>x"),
        format!("<style>.a{{color:red;{p}}}</style><p class=a id=x>x"),
        format!("<img src=\"{p}\" alt='{p}'>"),
        format!("<svg>{p}</svg>{p}<math>{p}</math>"),
        format!("<!--{p}-->{p}"),
    ]
}

/// The other tests are worth as much as the check they rely on.
#[test]
fn the_check_notices_what_must_not_be_there() {
    let link = pr_types::api::BodyLink {
        url: "https://x.org/".into(),
        text: String::new(),
    };
    let links = [link];
    let frame = Place::Frame(&links);
    for (place, html) in [
        (
            frame,
            "<a href=\"pr-link:7/0\" title=\"https://x.org/\" target=\"_blank\" id=\"pr-m7-x\">x</a>\
             <style>.pr-m7 a,.pr-m7 p{color:rgb(1 2 3);margin:0 -40px -1cm;}</style><b title=\"x\">x</b>\
             <p style=\"background:url(&quot;app://localhost/part/7/2&quot;)\">x</p>\
             <img src=\"data:image/png;base64,eA==\">",
        ),
        (
            Place::Editor,
            "<a href=\"https://x.org/\">x</a><img data-src=\"https://x.org/\"><p class=\"gmail_quote\">x</p>",
        ),
        (Place::Wire, "<a href=\"tel:1\">x</a><img src=\"cid:x\">"),
    ] {
        check_html(html, place);
    }
    for (place, html) in [
        (frame, "<script>x</script>"),
        (frame, "<iframe></iframe>"),
        (frame, "<svg></svg>"),
        (frame, "<math></math>"),
        (frame, "<!--x-->"),
        (frame, "<p>x<p>y"),
        (frame, "<table><b>x</b></table>"),
        (frame, "<p>&lt</p>"),
        (frame, "<p onclick=\"x\">x</p>"),
        (frame, "<p id=\"x\">x</p>"),
        (frame, "<a href=\"https://x.org/\">x</a>"),
        (frame, "<a href=\"pr-link:8/0\">x</a>"),
        (frame, "<a href=\"pr-link:7/1\">x</a>"),
        (frame, "<a href=\"pr-link:7/0\" target=\"_top\">x</a>"),
        (
            frame,
            "<a href=\"pr-link:7/0\" title=\"https://y.org/\">x</a>",
        ),
        (
            frame,
            "<a href=\"pr-link:7/0\"><b title=\"https://x.org/\">x</b></a>",
        ),
        (
            frame,
            "<a href=\"pr-link:7/0\" aria-label=\"https://x.org/\">x</a>",
        ),
        (frame, "<p style=\"margin-top:-39in\">x</p>"),
        (frame, "<p style=\"margin:0 0 -100%\">x</p>"),
        (frame, "<p style=\"margin-top:calc(0px - 5000px)\">x</p>"),
        (frame, "<p style=\"margin-top:calc(5000px*-1)\">x</p>"),
        (
            frame,
            "<style>.pr-m7 a{color:red;margin-left:-41px;}</style>",
        ),
        (frame, "<img src=\"https://x.org/a.png\">"),
        (frame, "<img src=\"app://localhost/part/8/2\">"),
        (frame, "<img src=\"data:image/svg+xml;base64,eA==\">"),
        (frame, "<p style=\"position:fixed\">x</p>"),
        (frame, "<p style=\"width:expression(1)\">x</p>"),
        (frame, "<p style=\"background:url(https://x.org/)\">x</p>"),
        (
            frame,
            "<p style=\"background:url(&quot;https://x.org/&quot;)\">x</p>",
        ),
        (
            frame,
            "<p style=\"background:image-set(&quot;https://x.org/&quot; 1x)\">x</p>",
        ),
        (frame, "<style>@import \"https://x.org/a.css\";</style>"),
        (frame, "<style>p{color:red;}</style>"),
        (frame, "<style>.pr-m7 a,p{color:red;}</style>"),
        (
            frame,
            "<style>@media print{.pr-m7 a{color:red;}p{color:red;}}</style>",
        ),
        (
            frame,
            "<style>.pr-m7 a{color:red;}}.pr-m7 p{color:red;}</style>",
        ),
        (Place::Editor, "<style>.pr-m7 a{color:red;}</style>"),
        (Place::Editor, "<p class=\"x\">x</p>"),
        (Place::Editor, "<p id=\"pr-m7-x\">x</p>"),
        (Place::Editor, "<a href=\"javascript:x\">x</a>"),
        (
            Place::Editor,
            "<a href=\"https://x.org/\" title=\"https://x.org/\">x</a>",
        ),
        (Place::Editor, "<img src=\"https://x.org/a.png\">"),
        (Place::Wire, "<img data-src=\"https://x.org/a.png\">"),
        (Place::Wire, "<img src=\"app://localhost/part/7/2\">"),
        (Place::Wire, "<p class=\"pr-signature\">x</p>"),
        (
            Place::Wire,
            "<a href=\"https://x.org/\"><img title=\"x\" src=\"cid:x\"></a>",
        ),
    ] {
        let noticed = std::panic::catch_unwind(|| check_html(html, place)).is_err();
        assert!(noticed, "{html}");
    }
}

#[test]
fn known_payloads_are_harmless() {
    let mut n = 0;
    for p in payloads() {
        n += 1;
        for html in placed(&p) {
            let result = std::panic::catch_unwind(|| try_everything(&html));
            assert!(result.is_ok(), "{html}");
        }
    }
    assert!(n > 150, "{n}");
}

/// The engines that will show it have the last word. Takes some minutes and needs Chromium or
/// WebKitGTK with its driver: `cargo test -p pr-mime --test hostile -- --ignored --nocapture`
#[test]
#[ignore = "needs a browser"]
fn browsers_run_nothing_and_see_the_same_tree() {
    if !cfg!(target_os = "linux") {
        return eprintln!("skipped: only on Linux");
    }
    let mut inputs: Vec<String> = payloads().flat_map(|p| placed(&p)).collect();
    inputs.push(NEWSLETTER.to_owned());
    // Style sheets that would hide what the app adds: the button that unfolds a quote.
    let quote = "<p>Yes.</p><div class=gmail_quote><div class=gmail_attr>On Tue, 1 Jul 2003, Ann wrote:</div>\
                 <blockquote class=gmail_quote>Really?</blockquote></div>";
    for selector in [
        "summary",
        "*",
        "details",
        "details>*",
        "details *",
        "[title]",
        ":first-child",
        "div>:nth-child(2)",
        ":not(p)",
        ":not(.x)",
        ":is(summary,details)",
        "body summary:first-child",
        "[open]",
        "p+*",
        "p~*>*",
    ] {
        let rule = format!(
            "{selector}{{display:none;opacity:0;max-height:0;overflow:hidden;margin:-20px;padding:9em;\
             background:#fff;float:left;border:9px solid}}"
        );
        inputs.push(format!("<style>{rule}</style>{quote}"));
        inputs.push(format!("<style>@media screen{{{rule}}}</style>{quote}"));
    }
    let mut r = Random(5);
    for _ in 0..2500 {
        let (base, other) = (r.below(inputs.len()), r.below(inputs.len()));
        let damaged = damage(&mut r, &inputs[base], &inputs[other]);
        inputs.push(damaged);
    }
    let context = ComposeContext {
        resource_base: BASE,
        ..Default::default()
    };
    let mut documents = std::collections::BTreeSet::new();
    for html in &inputs {
        documents.insert(render(&input(html)).html);
        documents.insert(clean_html(html, &context));
        let images = Some(ImageKey(b"key"));
        documents.insert(
            render(&RenderInput {
                images,
                ..input(html)
            })
            .html,
        );
    }
    let name = format!("browsers-{}", std::process::id());
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("documents.json"),
        serde_json::to_vec(&documents).unwrap(),
    )
    .unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/peer/browsers.py");
    let output = std::process::Command::new("python3")
        .args(["-I", script])
        .arg(&directory)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&directory).unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    eprintln!("{said}");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const PIECES: &[&str] = &[
    "<",
    ">",
    "\"",
    "'",
    "&",
    "=",
    "/",
    " ",
    "\n",
    "-->",
    "<!--",
    "]]>",
    "<![CDATA[",
    "</",
    "<a ",
    "<a href=x>",
    "</a>",
    "<table>",
    "</table>",
    "<tr>",
    "<td>",
    "</td>",
    "<p>",
    "</p>",
    "<b>",
    "</b>",
    "<i>",
    "</i>",
    "<div>",
    "</div>",
    "<svg>",
    "</svg>",
    "<math>",
    "<mi>",
    "<style>",
    "</style>",
    "<title>",
    "<template>",
    "<select>",
    "<option>",
    "<form>",
    "</form>",
    "<li>",
    "<ul>",
    "</ul>",
    "<h1>",
    "<nobr>",
    "<font color=red>",
    "</font>",
    "<caption>",
    "<col>",
    "<pre>\n",
    "<br>",
    "</br>",
    "<image src=x>",
    "<button>",
    "<dd>",
    "<ruby><rt>",
    "<details>",
    "<summary>",
    "<center>",
    "<body bgcolor=red>",
    "<html dir=rtl>",
    "</body>",
    "</html>",
    "<hr>",
    "style=",
    "color:red",
    "url(",
    ")",
    "{",
    "}",
    "(",
    ";",
    ":",
    "@media ",
    "\\",
    "/*",
    "*/",
    "\0",
    "&#",
    "&lt;",
    "&#x3c;",
    "&NotEqualTilde;",
    "\u{a0}",
    "\u{2028}",
    "\u{202e}",
    "\u{feff}",
    "é",
    "<blockquote type=cite>",
    "<div class=gmail_quote>",
    "-----Original Message-----",
    "<div id=divRplyFwdMsg>",
    "On 1 Jul 2003 10:52, Ann wrote:",
    "<blockquote>",
    "<div style=font-size:0>",
    "<b style='visibility:visible'>",
    "<b title=https://bank.example/ aria-label=x>",
    "<bdo dir=rtl>",
    "margin:-39in;",
    "calc(0px - ",
    "<!--pr-part-->",
    "pr-link:7/0",
];

fn damage(r: &mut Random, base: &str, other: &str) -> String {
    let mut chars: Vec<char> = base.chars().collect();
    for _ in 0..=r.below(8) {
        let at = r.below(chars.len() + 1);
        let len = r.below(40).min(chars.len() - at);
        match r.below(6) {
            0 => drop(chars.drain(at..at + len)),
            1 => {
                let copy: Vec<char> = chars[at..at + len].to_vec();
                let to = r.below(chars.len() + 1);
                chars.splice(to..to, copy);
            }
            2 => {
                let start = r.below(other.len());
                let start = other.floor_char_boundary(start);
                let end = other.floor_char_boundary((start + r.below(200)).min(other.len()));
                chars.splice(at..at, other[start..end].chars());
            }
            3 if at < chars.len() => chars[at] = char::from(r.below(128) as u8),
            _ => drop(chars.splice(at..at, PIECES[r.below(PIECES.len())].chars())),
        }
    }
    chars.into_iter().collect()
}

/// `PR_FUZZ_SECS` sets the time, the default is short.
fn time_limit() -> Duration {
    let secs = std::env::var("PR_FUZZ_SECS")
        .ok()
        .and_then(|s| s.parse().ok());
    Duration::from_secs(secs.unwrap_or(4))
}

#[test]
fn damaged_html_is_harmless() {
    let mut corpus: Vec<String> = payloads().collect();
    corpus.push(NEWSLETTER.to_owned());
    corpus.extend(
        [
            "<table><tr><td>a<td>b</table>",
            "<ul><li>a<li><p>b</ul>x<b><i>c</b>d</i>",
        ]
        .map(String::from),
    );
    let seed = std::env::var("PR_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1u64);
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let start = Instant::now();
    let mut n = 0;
    while start.elapsed() < time_limit() {
        let (base, other) = (r.below(corpus.len()), r.below(corpus.len()));
        let html = damage(&mut r, &corpus[base], &corpus[other]);
        let result = std::panic::catch_unwind(|| try_everything(&html));
        assert!(result.is_ok(), "after {n}: {html:?}");
        if html.len() < 5000 && r.below(10) == 0 {
            corpus.push(html);
        }
        n += 1;
    }
    eprintln!("{n} documents");
}

#[test]
fn hostile_sizes_are_cheap() {
    // Without optimisation a quarter is enough to notice what grows faster than its input.
    let n = if cfg!(debug_assertions) {
        1 << 18
    } else {
        1 << 20
    };
    let limit = Duration::from_secs(if cfg!(debug_assertions) { 25 } else { 3 });
    for (name, html) in [
        ("depth", "<div>".repeat(n / 5)),
        ("formatting", "<b><i>".repeat(n / 6)),
        ("adoption", "<a><b><div>".repeat(n / 11)),
        ("misnested", "<b><p></b>".repeat(n / 10)),
        ("ends", "<b>".repeat(500) + &"</i>".repeat(n / 4)),
        (
            "ends after start",
            "<b>".repeat(390) + &"<i></i></i>".repeat(n / 11),
        ),
        ("scope", "<b>".repeat(390) + &"<div></div>".repeat(n / 11)),
        (
            "list scope",
            "<b>".repeat(390) + &"<li></li></p>".repeat(n / 13),
        ),
        (
            "fonts",
            (0..n / 16)
                .map(|i| format!("<font size={}>", i % 100))
                .collect(),
        ),
        ("tables", "<table>".repeat(n / 7)),
        ("table text", "<table>x".repeat(n / 8)),
        ("cells", "<table>".to_owned() + &"<tr><td>".repeat(n / 8)),
        ("attributes", format!("<p {}>", "a=b ".repeat(n / 4))),
        ("same attributes", format!("<p {}>", "a ".repeat(n / 2))),
        ("quotes", "\"'".repeat(n / 2)),
        ("unclosed", "<a href=\"".to_owned() + &"x".repeat(n)),
        ("less than", "<".repeat(n)),
        ("ampersands", "&".repeat(n)),
        ("entities", "&lt".repeat(n / 3)),
        ("svg", "<svg>".repeat(n / 5)),
        ("svg pairs", "<svg></svg>".repeat(n / 11)),
        ("comments", "<!--".repeat(n / 4)),
        ("styles", "<style>a{b:c}</style>".repeat(n / 21)),
        (
            "urls",
            (0..n / 30)
                .map(|i| format!("<img src=https://x.org/{i}>"))
                .collect(),
        ),
        (
            "base",
            format!(
                "<base href='https://x.org/{}/'>{}",
                "a".repeat(8000),
                (0..n / 16)
                    .map(|i| format!("<a href={i}>x</a>"))
                    .collect::<String>()
            ),
        ),
        ("links", "<a href=https://x.org>x</a>".repeat(n / 27)),
        (
            "nested quotes",
            "<blockquote type=cite>On 1 Jul 2003 10:52, Ann wrote:".repeat(n / 60),
        ),
        (
            "srcset",
            format!("<img srcset='{}'>", "https://x.org/a 1x,".repeat(n / 19)),
        ),
        ("class", format!("<p class='{}'>", "a ".repeat(n / 2))),
        ("lists", "<ul><li>".repeat(n / 8)),
        (
            "white space",
            "<i style=white-space:pre>\n x</b>".repeat(n / 31),
        ),
        (
            "in white space",
            "<i style=white-space:pre>".repeat(100) + &"<b> </b>\n".repeat(n / 9),
        ),
        ("headings", "<h1>".repeat(n / 4)),
        ("nobr", "<nobr>".repeat(n / 6)),
        ("select", "<select><option>".repeat(n / 16)),
        ("ruby", "<ruby><rt>".repeat(n / 10)),
        (
            "sizes",
            "<i style=font-size:0>".repeat(300) + &"<b style=font-size:1px>x</b>".repeat(n / 30),
        ),
        (
            "words of a link",
            format!(
                "<a href='https://x.org/{}'>{}",
                "a/".repeat(4000),
                "a. ".repeat(n / 3)
            ),
        ),
        (
            "addresses in a link",
            format!("<a href=https://x.org/>{}", "www.a ".repeat(n / 6)),
        ),
        (
            "pieces of a word",
            format!(
                "<a href=https://x.org/>{}",
                "<b class=x>a.b</b>".repeat(n / 18)
            ),
        ),
        (
            "turned around",
            "<bdo><a href=https://x.org>".repeat(n / 27),
        ),
        (
            "quotes in quotes",
            "<div><blockquote type=cite>x<br></blockquote>".repeat(n / 46),
        ),
        (
            "attributions",
            "On 1 Jul 2003 10:52, Ann wrote:<br><blockquote>x</blockquote>".repeat(n / 61),
        ),
        (
            "lines above quotes",
            "<span>1<br>2<br></span><blockquote>x</blockquote>".repeat(n / 48),
        ),
    ] {
        let mut r = Rendered::default();
        let took = busy(|| r = render(&input(&html)));
        if std::env::var_os("PR_TIMES").is_some() {
            eprintln!(
                "{name:>16} {:>7.1} ms, {:>9} bytes",
                took.as_secs_f64() * 1e3,
                r.html.len()
            );
        }
        assert!(took < limit, "{name}: {took:?}");
        assert!(r.html.len() < 40 << 20, "{name}: {} bytes", r.html.len());
        check(&r);
        let mut text = String::new();
        timed(&format!("text of {name}"), limit, || {
            text = html_to_text(&html);
        });
        let size = text.len();
        assert!(size < 4 * html.len() + 1500, "{name}: {size} bytes of text");
    }
}

#[test]
fn hostile_messages_are_cheap() {
    let n = if cfg!(debug_assertions) {
        1 << 18
    } else {
        1 << 20
    };
    let limit = Duration::from_secs(if cfg!(debug_assertions) { 20 } else { 2 });
    let head = "From: a@example.org\r\nMIME-Version: 1.0\r\n";
    let count = |f: &dyn Fn(usize) -> String, size: usize| (0..n / size).map(f).collect::<String>();
    let field = |name: &str, value: String| format!("{head}{name}: {value}\r\n\r\nx");
    let nested =
        |i: usize| format!("Content-Type: multipart/mixed; boundary=b{i}\r\n\r\n--b{i}\r\n");
    for (name, raw) in [
        ("nested multiparts", format!("{head}{}", count(&nested, 56))),
        (
            "same boundary",
            format!(
                "{head}{}",
                "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n".repeat(n / 50)
            ),
        ),
        (
            "attached messages",
            format!(
                "{head}{}",
                "Content-Type: message/rfc822\r\n\r\n".repeat(n / 32)
            ),
        ),
        (
            "parts",
            format!(
                "{head}Content-Type: multipart/mixed; boundary=b\r\n\r\n{}",
                "--b\r\n\r\n\r\n".repeat(n / 9)
            ),
        ),
        (
            "html parts",
            format!(
                "{head}Content-Type: multipart/mixed; boundary=b\r\n\r\n{}",
                "--b\r\nContent-Type: text/html\r\n\r\n<b>\r\n".repeat(n / 39)
            ),
        ),
        (
            "repeated fields",
            format!(
                "{head}{}\r\nx",
                "Content-Type: text/html\r\n".repeat(n / 25)
            ),
        ),
        (
            "boundaries",
            format!(
                "{head}Content-Type: multipart/mixed; boundary=b\r\n\r\n{}",
                "--bx\r\n".repeat(n / 6)
            ),
        ),
        (
            "fields",
            format!("{head}{}\r\nx", count(&|i| format!("X-{i}: y\r\n"), 12)),
        ),
        ("folding", field("Subject", "\r\n ".repeat(n / 3))),
        ("no colon", format!("{head}{}", "x\r\n".repeat(n / 3))),
        (
            "encoded words",
            field("Subject", "=?utf-8?Q?a?= ".repeat(n / 14)),
        ),
        (
            "broken words",
            field("Subject", "=?utf-8?Q?a".repeat(n / 11)),
        ),
        ("addresses", field("To", "Ann <a@x.org>, ".repeat(n / 15))),
        ("groups", field("To", "a:b;".repeat(n / 4))),
        ("comments", field("To", "(".repeat(n))),
        ("quoted names", field("To", "\"".repeat(n))),
        ("brackets", field("To", "<".repeat(n))),
        ("routes", field("To", "@a,".repeat(n / 3))),
        ("backslashes", field("To", "\\".repeat(n))),
        (
            "references",
            field("References", count(&|i| format!("<{i}@x> "), 11)),
        ),
        ("reference", field("References", "<".repeat(n))),
        (
            "unsubscribe",
            field("List-Unsubscribe", "<https://x.org/>, ".repeat(n / 18)),
        ),
        (
            "results",
            field(
                "Authentication-Results",
                "mx.google.com; dkim=pass header.d=x.org".repeat(n / 39),
            ),
        ),
        (
            "results in comments",
            field("Authentication-Results", "mx.google.com;(".repeat(n / 15)),
        ),
        (
            "many results",
            format!(
                "{head}{}\r\nx",
                "Authentication-Results: mx.google.com; spf=pass\r\n".repeat(n / 48)
            ),
        ),
        (
            "parameters",
            field(
                "Content-Type",
                format!("text/plain{}", count(&|i| format!("; a{i}=b"), 9)),
            ),
        ),
        (
            "name in pieces",
            field(
                "Content-Disposition",
                format!(
                    "attachment{}",
                    count(&|i| format!("; filename*{i}*=%41"), 20)
                ),
            ),
        ),
        ("date", field("Date", "1 ".repeat(n / 2))),
        (
            "quoted-printable",
            format!(
                "{head}Content-Transfer-Encoding: quoted-printable\r\n\r\n{}",
                "=".repeat(n)
            ),
        ),
        (
            "base64",
            format!(
                "{head}Content-Transfer-Encoding: base64\r\n\r\n{}",
                "=\r\n".repeat(n / 3)
            ),
        ),
        ("quoted text", format!("{head}\r\n{}", ">".repeat(n))),
        ("quoted lines", format!("{head}\r\n{}", ">\n".repeat(n / 2))),
        (
            "deeper quotes",
            format!(
                "{head}\r\n{}",
                (0..n / 100)
                    .map(|i| ">".repeat(i % 200) + "\n")
                    .collect::<String>()
            ),
        ),
        (
            "flowed",
            format!(
                "{head}Content-Type: text/plain; format=flowed\r\n\r\n{}",
                "x \r\n".repeat(n / 4)
            ),
        ),
        (
            "addresses in text",
            format!("{head}\r\n{}", "http://x.org/(".repeat(n / 14)),
        ),
        ("at signs", format!("{head}\r\n{}", "a@".repeat(n / 2))),
        ("dots", format!("{head}\r\n{}", "a.".repeat(n / 2))),
        ("one word", format!("{head}\r\n{}", "a".repeat(n))),
        (
            "armor",
            format!(
                "{head}\r\n{}",
                "-----BEGIN PGP MESSAGE-----\r\n".repeat(n / 29)
            ),
        ),
        (
            "escape sequences",
            format!(
                "{head}Content-Type: text/plain; charset=iso-2022-jp\r\n\r\n{}",
                "\u{1b}$B\u{1b}(B".repeat(n / 6)
            ),
        ),
    ] {
        timed(name, limit, || exercise(raw.as_bytes()));
    }

    let calendar =
        |lines: String| format!("BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\n{lines}END:VCALENDAR\r\n");
    let event =
        "BEGIN:VEVENT\r\nUID:1\r\nDTSTART;TZID=Z:20250707T100000\r\nORGANIZER:mailto:a@x.org\r\n";
    let rule = "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nRRULE:FREQ=YEARLY;BYDAY=1SU;BYMONTH=1\r\nEND:STANDARD\r\n";
    for (name, text) in [
        (
            "events",
            calendar(format!("{event}END:VEVENT\r\n").repeat(n / 88)),
        ),
        ("open blocks", calendar("BEGIN:VEVENT\r\n".repeat(n / 14))),
        (
            "attendees",
            calendar(format!(
                "{event}{}END:VEVENT\r\n",
                count(&|i| format!("ATTENDEE:mailto:a{i}@x.org\r\n"), 30)
            )),
        ),
        (
            "zones",
            calendar(
                count(
                    &|i| format!("BEGIN:VTIMEZONE\r\nTZID:{i}\r\nEND:VTIMEZONE\r\n"),
                    45,
                ) + event,
            ),
        ),
        (
            "rules of a zone",
            calendar(format!(
                "BEGIN:VTIMEZONE\r\nTZID:Z\r\n{}END:VTIMEZONE\r\n{event}END:VEVENT\r\n",
                rule.repeat(n / 140)
            )),
        ),
        (
            "dates of a zone",
            calendar(format!(
                "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETTO:+0100\r\n{}END:STANDARD\r\nEND:VTIMEZONE\r\n{event}END:VEVENT\r\n",
                "RDATE:19800101T000000\r\n".repeat(n / 23)
            )),
        ),
        (
            "rule",
            calendar(format!(
                "{event}RRULE:FREQ=MONTHLY;BYDAY={}\r\nEND:VEVENT\r\n",
                "1MO,".repeat(n / 4)
            )),
        ),
        (
            "dates",
            calendar(format!(
                "{event}{}END:VEVENT\r\n",
                "RDATE:20250101T000000\r\n".repeat(n / 23)
            )),
        ),
        (
            "folds",
            calendar(format!(
                "{event}SUMMARY:{}\r\nEND:VEVENT\r\n",
                "a\r\n ".repeat(n / 4)
            )),
        ),
        (
            "parameters",
            calendar(format!(
                "{event}ATTENDEE{}:mailto:a@x.org\r\nEND:VEVENT\r\n",
                ";CN=\"a\"".repeat(n / 7)
            )),
        ),
        (
            "cards",
            "BEGIN:VCARD\r\nEMAIL:a@x.org\r\nEND:VCARD\r\n".repeat(n / 38),
        ),
        ("open cards", "BEGIN:VCARD\r\n".repeat(n / 13)),
        (
            "addresses of a card",
            format!(
                "BEGIN:VCARD\r\n{}END:VCARD\r\n",
                count(&|i| format!("EMAIL:{i}@x.org\r\n"), 20)
            ),
        ),
        (
            "quoted-printable card",
            format!(
                "BEGIN:VCARD\r\nFN;ENCODING=QUOTED-PRINTABLE:{}\r\nEND:VCARD\r\n",
                "=\r\n".repeat(n / 3)
            ),
        ),
        (
            "mailto",
            format!("mailto:a@x.org?{}", "to=b@x.org&".repeat(n / 11)),
        ),
        ("percent signs", format!("mailto:{}", "%2C".repeat(n / 3))),
    ] {
        timed(name, limit, || other_formats(&text));
    }
}

fn timed(name: &str, limit: Duration, f: impl FnOnce()) {
    let took = busy(f);
    if std::env::var_os("PR_TIMES").is_some() {
        eprintln!("{name:>24} {:>7.1} ms", took.as_secs_f64() * 1e3);
    }
    // To see all of them, not only the first that is too slow.
    if std::env::var_os("PR_TIMES").is_none() {
        assert!(took < limit, "{name}: {took:?}");
    }
}

/// Everything that is read apart from messages.
fn other_formats(text: &str) {
    let me = Address::new(Some("Me"), "b@x.org");
    let own = ["b@x.org".to_owned()];
    let invite = parse_invite(text, &own);
    let answer = InviteAnswer {
        response: InviteResponse::Accepted,
        comment: None,
        own: &own,
        me: &me,
        now: 0,
    };
    reply_to_invite(text, &answer);
    // An invitation is stored with the message and sent to the interface as a whole.
    if let Some(i) = invite {
        let text = i.title.len() + i.description.map_or(0, |d| d.len());
        assert!(i.attendees.len() <= 2000 && text < 1 << 20);
    }
    write_vcards(&parse_vcards(text.as_bytes()));
    parse_mailto(text);
}

#[test]
fn damaged_messages_do_not_panic() {
    let corpus: Vec<Vec<u8>> =
        std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/mail"))
            .unwrap()
            .map(|f| std::fs::read(f.unwrap().path()).unwrap())
            .collect();
    assert!(corpus.len() > 10);
    let mut r = Random(7);
    let start = Instant::now();
    let mut n = 0;
    while start.elapsed() < time_limit() {
        let mut raw = corpus[r.below(corpus.len())].clone();
        let other = &corpus[r.below(corpus.len())];
        for _ in 0..=r.below(10) {
            let at = r.below(raw.len() + 1);
            let len = r.below(80).min(raw.len() - at);
            match r.below(5) {
                0 => drop(raw.drain(at..at + len)),
                1 => {
                    let from = r.below(other.len());
                    let to = (from + r.below(300)).min(other.len());
                    raw.splice(at..at, other[from..to].iter().copied());
                }
                2 if at < raw.len() => raw[at] = r.below(256) as u8,
                3 => raw.truncate(at),
                _ => drop(raw.splice(at..at, PIECES[r.below(PIECES.len())].bytes())),
            }
        }
        let result = std::panic::catch_unwind(|| exercise(&raw));
        assert!(
            result.is_ok(),
            "after {n}: {:?}",
            String::from_utf8_lossy(&raw)
        );
        n += 1;
    }
    eprintln!("{n} messages");
}

const TEXTS: &[&str] = &[
    "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VTIMEZONE\r\nTZID:Mine\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10;UNTIL=20301231T000000Z\r\nRDATE:20200101T000000\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nRRULE:FREQ=YEARLY;BYDAY=SU;BYMONTHDAY=8,9,10;BYMONTH=3\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART;TZID=Mine:20250707T100000\r\nDURATION:P1DT2H\r\nRRULE:FREQ=MONTHLY;BYDAY=3FR;COUNT=5\r\nORGANIZER;CN=\"A, B\":mailto:a@x.org\r\nATTENDEE;PARTSTAT=ACCEPTED;CN=Bob:mailto:b@x.org\r\nSUMMARY:a\\, b\\nc\r\n d\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART;VALUE=DATE:20240229\nDTEND;VALUE=DATE:20240302\nRRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE\nRECURRENCE-ID;TZID=W. Europe Standard Time:20240229T000000\nORGANIZER:MAILTO:a@x.org\nEND:VEVENT\n",
    "BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:M=FCller;J=FCr=\r\ngen;;Dr.\r\nitem1.EMAIL;INTERNET;PREF:j@x.org\r\nEND:VCARD\r\nBEGIN:VCARD\r\nFN:x\\, y\r\nEMAIL;PREF=1:a@x.org\r\nEND:VCARD\r\n",
    "mailto:a%2Cb@x.org,c@x.org?cc=d@x.org&subject=H%C3%A4llo&body=line%0D%0Atwo&attach=/etc/passwd",
    "mx.google.com; dkim=pass header.i=@example.org header.s=sel header.b=\"abc\"; spf=pass (google.com: domain of (x) y) smtp.mailfrom=a@example.org; dmarc=pass (p=REJECT) header.from=example.org",
];

#[test]
fn damaged_calendars_cards_links_and_results_do_not_panic() {
    let me = Address::new(Some("Me"), "b@x.org");
    let own = ["b@x.org".to_owned()];
    let answer = InviteAnswer {
        response: InviteResponse::Declined,
        comment: Some("a;b,c"),
        own: &own,
        me: &me,
        now: 0,
    };
    let mut r = Random(11);
    let start = Instant::now();
    let mut n = 0;
    while start.elapsed() < time_limit() / 2 {
        let (base, other) = (r.below(TEXTS.len()), r.below(TEXTS.len()));
        let text = damage(&mut r, TEXTS[base], TEXTS[other]);
        let result = std::panic::catch_unwind(|| {
            if let Some(i) = parse_invite(&text, &own) {
                assert!(i.end.is_none_or(|end| end >= i.start));
                assert!(!i.all_day || i.start % 86400 == 0);
            }
            if let Some(reply) = reply_to_invite(&text, &answer) {
                let back = parse_invite(&reply.calendar.ics, &own).unwrap();
                assert_eq!(back.method, "REPLY");
                let ics = format!("\n{}", reply.calendar.ics);
                for block in ["VCALENDAR", "VEVENT"] {
                    assert_eq!(ics.matches(&format!("\nBEGIN:{block}\r\n")).count(), 1);
                    assert_eq!(ics.matches(&format!("\nEND:{block}\r\n")).count(), 1);
                }
                assert_eq!(
                    ics.matches("\nBEGIN:").count(),
                    ics.matches("\nEND:").count()
                );
            }
            let cards = parse_vcards(text.as_bytes());
            let mut again = parse_vcards(write_vcards(&cards).as_bytes());
            again.iter_mut().zip(&cards).for_each(|(a, b)| {
                // Without a name, the address is written in its place.
                if b.name.is_empty() {
                    a.name.clear();
                }
            });
            assert_eq!(again, cards);
            if let Some(m) = parse_mailto(&text) {
                assert!(!m.subject.contains(['\r', '\n']));
            }
            let headers = parse_headers(
                format!("From: a@example.org\r\nAuthentication-Results: {text}\r\n\r\n").as_bytes(),
            );
            auth_verdict(&headers, Some(&AuthServer::Id("mx.google.com".into())));
            classify(&headers);
        });
        assert!(result.is_ok(), "after {n}: {text:?}");
        n += 1;
    }
    eprintln!("{n} texts");
}

/// Everything that is ever done with a received message.
fn exercise(raw: &[u8]) {
    let p = parse_message(raw);
    // Each of these reads the message again.
    for part in p.parts.iter().take(30) {
        assert!(part_raw(raw, &part.id).is_some(), "{}", part.id);
        assert!(part_bytes(raw, &part.id).is_some(), "{}", part.id);
    }
    let (text, html) = (p.body.text.as_deref(), p.body.html.as_deref());
    assert!(snippet(text, html).chars().count() <= 200);
    search_text(text, html);
    let r = render(&RenderInput {
        text,
        html,
        parts: &p.parts,
        subject: &p.headers.subject,
        ..input("")
    });
    check(&r);
}
