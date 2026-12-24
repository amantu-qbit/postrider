//! What a message looks like after rendering.

mod common;

use common::{BASE, Place, Random, check, check_html, input, show};
use pr_mime::{
    ComposeContext, ImageKey, Original, RenderInput, clean_html, html_to_text, outgoing_html,
    quote_reply, render, text_to_html,
};
use pr_types::Address;

/// The content without the elements around it.
fn inner(html: &str) -> String {
    let r = show(html).html;
    let start = r
        .find("<div class=\"pr-body")
        .and_then(|i| r[i..].find('>').map(|j| i + j + 1));
    r[start.unwrap()..]
        .strip_suffix("</div></div>")
        .unwrap()
        .to_owned()
}

#[test]
fn simple_messages_come_out_as_they_went_in() {
    for html in [
        "Hello <b>world</b> &amp; all",
        "<p>One</p><p>Two<br>Three</p>",
        "<table border=\"0\"><tbody><tr><td align=\"center\">x</td></tr></tbody></table>",
        "<pre>\n\n  two empty lines</pre>",
        "<ul><li>a</li><li>b<ol start=\"3\"><li>c</li></ol></li></ul>",
    ] {
        let want = html.replace("<pre>\n\n", "<pre>\n");
        assert_eq!(inner(html).replace("<pre>\n\n", "<pre>\n"), want);
    }
}

#[test]
fn links() {
    let r = show(
        "<a href='https://x.org/?a=1&amp;b=2'>See <b> x.org </b>now</a> <a href='mailto:a@x.org'>\
         <img src=cid:x alt='Write to us'></a> <a href='javascript:alert(1)'>no</a> <a href='#top'>up</a>\
         <a href=https://evil.example/><span style='display:none'>evil.example</span>bank.example</a>",
    );
    let links: Vec<_> = r
        .links
        .iter()
        .map(|l| (l.url.as_str(), l.text.as_str()))
        .collect();
    assert_eq!(
        links,
        [
            ("https://x.org/?a=1&b=2", "See x.org now"),
            ("mailto:a@x.org", "Write to us"),
            ("https://evil.example/", "bank.example"),
        ]
    );
    assert!(r.html.contains(
        r#"<a href="pr-link:7/0" title="https://x.org/?a=1&amp;b=2" target="_blank" rel="noopener noreferrer nofollow">"#
    ));
    assert!(r.html.contains("<a>no</a> <a>up</a>"));
}

/// On most systems, the tooltip is the only sign of where a link leads.
#[test]
fn a_link_shows_no_other_address_than_its_own() {
    let evil = "href=\"https://evil.example/\"";
    let title = "title=\"https://www.bank.example/\"";
    for html in [
        format!("<a {evil}><b {title}>Your account</b></a>"),
        format!("<a {evil}><img src=\"cid:x\" alt=\"Your account\" {title}></a>"),
        format!("<a {evil} aria-label=\"https://www.bank.example/\">Your account</a>"),
        format!("<a {evil} {title}>Your account</a>"),
        format!("<a {evil}><table><tr><td></a><b {title}>Your account</b></td></tr></table></a>"),
        format!("<a {evil}><p {title}>Your account"),
        format!("<a {evil}><details {title}><summary {title}>Your account"),
        format!("<map name=m><area {evil} {title} shape=default></map><img usemap=#m src=cid:x>"),
    ] {
        let r = show(&html);
        assert!(!r.html.contains("bank.example"), "{}", r.html);
        assert_eq!(r.links.len(), 1);
    }
    let html = "<abbr title=\"Post scriptum\">PS</abbr><a href=\"https://x.org/\">x</a><p title=\"y\">z</p>";
    let shown = inner(html);
    assert!(shown.starts_with("<abbr title=\"Post scriptum\">"));
    assert!(shown.ends_with("</a><p title=\"y\">z</p>"), "{shown}");
}

/// Before a link is opened, its text is compared with where it leads.
#[test]
fn an_address_in_a_link_is_found_wherever_it_is() {
    let lie = "https://www.bank.example/login";
    let evil = "<a href='https://evil.example/'";
    let mut all = vec![
        format!("{evil}>{}{lie}</a>", "Dear customer, ".repeat(25)),
        format!("{evil}>{}{lie}</a>", "&#8203;".repeat(500)),
        format!("<div style='display:none;display:inline'>{evil}>{lie}</a></div>"),
        format!("<div style='visibility:hidden'>{evil} style='visibility:visible'>{lie}</a></div>"),
        // A style sheet can show it again.
        format!(
            "<style>b{{display:inline!important}}</style>{evil}><b style=display:none>{lie}</b></a>"
        ),
        format!("{evil}>https://www.ba<b>nk.exam</b>ple/lo&shy;gin</a>"),
        format!("{evil}>x<b style='display:none'>y</b>{lie}</a>"),
        format!("{evil}><img alt='{lie}' src=cid:x></a>"),
        format!("{evil}><table><tr><td></a>{lie}</table>"),
        format!("<table><tr><td>{evil}><p>x<tr><td>x</table><p>{evil}>x<p>y<p>{lie}"),
    ];
    for size in ["0.9em", ".9em", "0.875rem", ".8em", "9px"] {
        all.push(format!("<p style='font-size:{size}'>{evil}>{lie}</a></p>"));
    }
    for html in all {
        let r = show(&html);
        let found = r.links.iter().any(|l| l.text.contains(lie));
        assert!(found, "{html}\n{:?}", r.links);
    }
    let r = show(&format!(
        "<style>b{{display:inline!important}}</style>{evil}><b style=display:none>bank.example</b></a>"
    ));
    assert_eq!(r.links[0].text, "bank.example");
    // The address of the bank alone is what can be seen here.
    let r = show(&format!(
        "<style>.x{{display:none}}</style>{evil}><b class=x>evil.example/</b>bank.example</a>"
    ));
    assert_eq!(r.links[0].text, "evil.example/bank.example bank.example");
    // Text of a style sheet does not appear in the message, so it cannot be compared.
    let r = show(&format!(
        "{evil}><span style='display:list-item;list-style-position:inside;list-style-type:\"{lie}\"'>\
         </span></a><style>span{{list-style:\"{lie}\" inside}} li{{list-style-type:square}}</style><li>x"
    ));
    assert!(!r.html.contains("bank.example"), "{}", r.html);
    assert!(r.html.contains("list-style-type:square"), "{}", r.html);
}

/// The address of somebody else is in the text of a link if it can be seen there as one word,
/// whatever else is around it, and also if hidden text divides it.
#[test]
fn nothing_covers_an_address_in_a_link() {
    const LIES: [&str; 7] = [
        "https://www.bank.example/login",
        "https://bank.example",
        "HTTP://BANK.EXAMPLE/a?b=1",
        "(www.bank.example)",
        "\u{2192}https://bank.example",
        "https\u{ff1a}//bank.example/x",
        "https:\u{2215}\u{2215}bank\u{3002}example",
    ];
    let around = |r: &mut Random| {
        let n = r.below(700);
        let own = |path: &str| format!("https://evil.example/{path}");
        let text = match r.below(10) {
            0 => "x".repeat(n),
            1 => own(&"y".repeat(n)),
            2 => format!("{} ", own(&"z".repeat(n))),
            3 => "word ".repeat(n / 20),
            4 => "\u{2500}".repeat(n),
            5 => "&#8203;".repeat(n / 10),
            6 => ["www.", "://", "https:", "/", "."][n % 5].into(),
            7 => ["evil.example/", ".evil.example", "evil.example"][n % 3].into(),
            8 => [" ", "&nbsp;", "\n", "&shy;"][n % 4].into(),
            _ => String::new(),
        };
        match r.below(6) {
            0 => format!("<b class=x>{text}</b>"),
            1 => format!("<b style='display:none'>{text}</b>"),
            2 => format!("<div style='display:none'>{text}</div>"),
            3 => format!("<b style='font-size:0'>{text}</b>"),
            4 => format!("<b>{text}</b>"),
            _ => text,
        }
    };
    let mut r = Random(3);
    for round in 0..4000 {
        let mut some = |max| -> String {
            let n = r.below(max);
            (0..n).map(|_| around(&mut r)).collect()
        };
        let (before, turned, after) = (some(4), some(3), some(3));
        let is_turned = r.below(3) == 0;
        let mut lie = LIES[r.below(LIES.len())].to_owned();
        if is_turned {
            lie = lie.chars().rev().collect();
        }
        // Either alone between spaces, and then with something hidden in it, or in an element of
        // its own, without the style sheet hiding or showing anything else in there.
        let lie = if r.below(2) == 0 {
            let at = lie.char_indices().nth(r.below(lie.chars().count()));
            let (a, b) = lie.split_at(at.unwrap().0);
            let inside = [
                "a",
                " ",
                "a b c",
                "evil.example/ ",
                "<div>a</div>",
                "<p> </p>",
            ][r.below(6)];
            let hide = ["b style='display:none'", "div style='display:none'"][r.below(2)];
            let end = &hide[..hide.find(' ').unwrap()];
            format!(" {a}<{hide}>{inside}</{end}>{b} ")
        } else {
            format!("<b class=y>{lie}</b>")
        };
        let turn = if is_turned { "\u{202e}" } else { "" };
        let html = format!(
            "<style>.x{{display:none}}</style><a href='https://evil.example/'>{before}{turn}{turned}{lie}{after}</a>"
        );
        let shown = show(&html);
        let found = shown.links.iter().any(|link| {
            let text = link.text.to_lowercase().replace('\u{3002}', ".");
            let back: String = text.chars().rev().collect();
            let is_marked = text.contains('\u{202e}');
            text.contains("bank.example") || is_marked && back.contains("bank.example")
        });
        assert!(found, "round {round}: {html}\n{:?}", shown.links);
        assert!(shown.links.iter().all(|link| link.text.len() < 9000));
    }
}

/// Outlook renames the classes in quoted mail, and with them the rules.
#[test]
fn renamed_classes_find_their_rules() {
    let html = show(
        "<style>p.x_MsoNormal{margin:0} .ydp1a2b3c4dbox{color:red}</style>\
         <p class=\"x_MsoNormal\">a</p><p class=ydp1a2b3c4dbox>b</p>",
    )
    .html;
    assert!(html.contains(" p.x_MsoNormal{margin:0;}"), "{html}");
    assert!(html.contains("<p class=\"x_MsoNormal\">"), "{html}");
    assert!(html.contains(" .ydp1a2b3c4dbox{color:red;}"), "{html}");
}

/// When a conversation is printed, all messages are in one document. None may cover what the app
/// says about its sender.
#[test]
fn nothing_is_pulled_out_of_the_message() {
    for margin in [
        "-41px",
        "-39in",
        "-30em",
        "-3e1em",
        "-100%",
        "-50vh",
        "-2000q",
        "calc(0px - 5000px)",
        "calc(-1*5000px)",
        "calc(5000px*-1)",
        "min(0px,-39in)",
    ] {
        for html in [
            format!("<div style='margin-top:{margin}'>x</div>"),
            format!("<div style='margin:{margin} 0 0'>x</div>"),
            format!("<div style='margin-block:{margin}'>x</div>"),
            format!("<style>div{{margin-top:{margin}}}</style><div>x</div>"),
        ] {
            let r = show(&html);
            assert!(!r.html.contains("margin"), "{}", r.html);
        }
    }
    // Small ones are common, for columns next to each other.
    for margin in ["-15px", "-0.25in", "0 -10px 0 -10px"] {
        let r = show(&format!("<div style='margin:{margin}'>x</div>"));
        assert!(r.html.contains("margin:"), "{margin}");
    }
}

#[test]
fn a_newsletter_keeps_its_looks() {
    let html = r##"<!DOCTYPE html><html dir="ltr"><head><title>News</title>
        <style type="text/css">
          @import url("https://x.org/a.css"); @font-face { font-family: X; src: url(https://x.org/x.woff) }
          body, #outer { margin: 0; background-color: #f4f4f4 } .btn a { color: #fff !important; padding: 10px 20px }
          .unused { color: red } .hero { background: #eee url('https://x.org/hero.jpg') no-repeat center / cover }
          @media only screen and (max-width: 600px) { .btn { width: 100% !important } }
        </style></head>
        <body bgcolor="#f4f4f4" style="margin:0"><table id="outer" width="100%" cellpadding="0"><tr><td class="hero btn">
        <a href="https://x.org/buy">Buy</a><img src="https://x.org/logo.png" width="200" alt="Logo">
        <img src="https://x.org/open.gif?u=1" width="1" height="1"></td></tr></table></body></html>"##;
    let r = render(&input(html));
    check(&r);
    assert!(!r.plain && !r.images_loaded && !r.truncated);
    assert_eq!((r.blocked_images, r.blocked_trackers), (2, 1));
    let style = r
        .html
        .split("<style>")
        .nth(1)
        .unwrap()
        .split("</style>")
        .next()
        .unwrap();
    assert_eq!(
        style,
        ".pr-m7 div:where(.pr-body),.pr-m7 #pr-m7-outer{margin:0;background-color:#f4f4f4;}\
         .pr-m7 .btn a{color:#fff!important;padding:10px 20px;}\
         .pr-m7 .hero{background:#eee none no-repeat center / cover;}\
         @media only screen and (max-width:600px){.pr-m7 .btn{width:100%!important;}}"
    );
    assert!(
        r.html.contains(
            r##"<div class="pr-body" dir="ltr" style="background-color:#f4f4f4;margin:0">"##
        ),
        "{}",
        r.html
    );
    assert!(
        r.html
            .contains(r#"<img width="200" alt="Logo" class="pr-blocked">"#),
        "{}",
        r.html
    );
    assert!(!r.html.contains("open.gif") && !r.html.contains("News"));

    let loaded = render(&RenderInput {
        images: Some(ImageKey(b"key")),
        ..input(html)
    });
    check(&loaded);
    assert_eq!((loaded.blocked_images, loaded.blocked_trackers), (0, 1));
    assert!(loaded.images_loaded);
    assert_eq!(loaded.html.matches("app://localhost/img/7/").count(), 2);
    let secret = render(&RenderInput {
        images: Some(ImageKey(b"key")),
        encrypted: true,
        ..input(html)
    });
    assert_eq!((secret.blocked_images, secret.images_loaded), (2, false));
    assert!(!secret.html.contains("/img/"));
}

#[test]
fn messages_without_design_follow_the_theme() {
    let outlook = r##"<html><head><style><!-- p.MsoNormal{margin:0in;font-size:11.0pt;font-family:"Calibri",sans-serif} a:link{color:#0563C1} --></style></head>
        <body lang=EN-US link="#0563C1"><div class=WordSection1><p class=MsoNormal><span style='color:black'>Hi <a href="https://x.org">x</a></span></p></div></body></html>"##;
    let r = show(outlook);
    assert!(r.plain, "{}", r.html);
    assert!(
        !r.html.contains("black") && !r.html.contains("0563"),
        "{}",
        r.html
    );
    assert!(
        r.html.contains(
            r#".pr-m7 p.MsoNormal{margin:0in;font-size:11.0pt;font-family:"Calibri",sans-serif;}"#
        ),
        "{}",
        r.html
    );
    assert!(show("<p>Hi</p>").plain);
    assert!(!show("<p style='background:#ff0'>Hi</p>").plain);
    assert!(!show("<font color=#1f497d>Hi</font>").plain);
}

#[test]
fn colours_that_mean_something_are_kept() {
    for html in [
        "<p>What about <b>x</b>?</p><p style='color:blue'>My answer in blue</p>",
        "<p>Question</p><font color=#0000ff>My answer in blue</font>",
        "<style>.a{color:#00f}</style><p>Question</p><p class=a>My answer in blue</p>",
        // Word puts what people write into anchors without an address.
        "<a name=_MailOriginal><span style='color:blue'>My answer in blue</span></a>",
        "<a href=https://x.org>x</a><span style='color:blue'>My answer in blue</span>",
        "<p>Question</p><p style='color:red'>My answer in red</p>",
    ] {
        let r = show(html);
        assert!(
            r.html.contains("color:") || r.html.contains("color=\"#0000ff\""),
            "{}",
            r.html
        );
    }
    for html in [
        "<a href=https://x.org style='color:rgb(17,85,204)'>x</a>",
        "<a href=https://x.org><span style='color:#0563C1'>x</span></a>",
        "<a href=https://x.org><font color=blue><u>x</u></font></a>",
    ] {
        let r = show(html);
        assert!(r.plain && !r.html.contains("color"), "{}", r.html);
    }
}

#[test]
fn image_maps_lead_somewhere() {
    let html = r##"<img src="https://x.org/menu.png" usemap="#Menu Bar"><img src="https://x.org/menu.png" usemap="#menu">
        <map name="menu"><area shape="RECT" coords="0,0, 82.5,126" href="https://x.org/shop" alt="Shop">
        <area shape="circle" coords="90,58,3;x" href="javascript:alert(1)"></map>"##;
    let r = show(html);
    assert!(
        r.html
            .contains("<img usemap=\"#pr-m7-menu\" class=\"pr-blocked\">"),
        "{}",
        r.html
    );
    assert!(r.html.contains("<map name=\"pr-m7-menu\"><area href=\"pr-link:7/0\" title=\"https://x.org/shop\" target=\"_blank\" rel=\"noopener noreferrer nofollow\" shape=\"rect\" coords=\"0,0, 82.5,126\" alt=\"Shop\">"), "{}", r.html);
    assert!(r.html.contains("<area shape=\"circle\">"), "{}", r.html);
    assert_eq!((r.links.len(), r.links[0].text.as_str()), (1, "Shop"));

    let context = ComposeContext {
        resource_base: BASE,
        ..ComposeContext::default()
    };
    let edited = clean_html(html, &context);
    check_html(&edited, Place::Editor);
    let sent = outgoing_html(&edited, None, &context).html;
    check_html(&sent, Place::Wire);
    assert!(
        sent.contains("usemap=\"#menu\"") && sent.contains("<map name=\"menu\"><area"),
        "{sent}"
    );
}

#[test]
fn text_messages() {
    let text = "Hi <b>,\n\nsee https://x.org/?a&b\n\nOn 1 Jul 2003 10:52, Ann wrote:\n> Old\n\n";
    let r = render(&RenderInput {
        html: None,
        text: Some(text),
        ..input("")
    });
    check(&r);
    assert!(r.plain);
    assert_eq!(r.links.len(), 1);
    assert_eq!(
        (r.links[0].url.as_str(), r.links[0].text.as_str()),
        ("https://x.org/?a&b", "https://x.org/?a&b")
    );
    assert!(r.html.contains("Hi &lt;b&gt;,\n\nsee "));
    assert!(r.html.contains("<details class=\"pr-quote\"><summary title=\"Show trimmed content\">•••</summary><div class=\"gmail_attr\">On 1 Jul"), "{}", r.html);
    // Below it is no gap.
    assert!(
        r.html.ends_with("</details></div></div></div>"),
        "{}",
        r.html
    );
    let empty = render(&RenderInput {
        html: None,
        text: None,
        ..input("")
    });
    assert_eq!(
        empty.html,
        "<div class=\"pr-msg pr-m7\"><div class=\"pr-body\"></div></div>"
    );
}

#[test]
fn parts_of_a_message_cannot_influence_each_other() {
    let r = show(
        "<style>p{color:#0a0}</style><div><b>a\n<!--pr-part-->\n<style>p{margin:0}</style><p id=x>b",
    );
    assert_eq!(r.html.matches("<div class=\"pr-msg ").count(), 2);
    assert!(r.html.contains(".pr-m7 p{color:#0a0;}") && r.html.contains(".pr-m7x1 p{margin:0;}"));
    assert!(
        r.html
            .contains("<b>a</b></div></div></div><div class=\"pr-msg pr-m7x1\">"),
        "{}",
        r.html
    );
    assert!(r.html.contains("id=\"pr-m7x1-x\""));
}

/// Whoever answers a plain text gets it as HTML, and what is sent says it in plain text again.
#[test]
fn the_lines_of_a_plain_text_stay() {
    let contents = [
        "Hello Bob,",
        "  indented,  with  gaps",
        "tab\there",
        "* one",
        "--",
        "1 < 2 & 3 > 2, &amp; <b>no tag</b>",
        "https://example.org/a?b=c&d=%20#e",
        "See <https://example.org/> or www.example.org.",
        "Write to ann@example.org",
        "On Tue, Jul 1, 2003 at 10:52 AM Ann <ann@example.org> wrote:",
        "-----Original Message-----",
        "From: Ann",
        "\u{fc}n\u{ef}c\u{f6}de \u{2014} \u{65e5}\u{672c}\u{8a9e}",
    ];
    let line = |depth: usize, content: &str| {
        let space = if depth == 0 || content.is_empty() {
            ""
        } else {
            " "
        };
        format!("{}{space}{content}\n", ">".repeat(depth))
    };
    let ann = Address::new(None, "ann@example.org");
    let context = ComposeContext {
        resource_base: BASE,
        draft_id: None,
        attachments: &[],
        related: None,
        images: None,
        encrypted: false,
    };
    let mut random = Random(0x5eed);
    for _ in 0..3000 {
        let (mut text, mut quoted) = (String::new(), String::new());
        let mut add = |depth, content| {
            text.push_str(&line(depth, content));
            quoted.push_str(&line(depth + 1, content));
        };
        let (mut depth, mut content) = (random.below(3), "");
        for i in 0..1 + random.below(8) {
            if i > 0 {
                let next = [0, 0, 1, 1, 2, 3][random.below(6)];
                // An empty line belongs to what is around both of its neighbours.
                let gap = random.below(1 + depth.min(next));
                // A quote follows directly on what introduces it.
                let is_introduced = next > depth && content.ends_with("wrote:");
                for _ in 0..[0, 0, 1, 1, 2, 3][random.below(6)] {
                    if !is_introduced {
                        add(gap, "");
                    }
                }
                depth = next;
            }
            content = contents[random.below(contents.len())];
            add(depth, content);
        }
        assert_eq!(html_to_text(&text_to_html(&text)), text);

        let quote = quote_reply(
            &Original {
                from: &ann,
                to: &[],
                cc: &[],
                date: 1_057_049_520,
                subject: "",
                text: Some(&text),
                html: None,
            },
            &context,
        );
        let sent = outgoing_html("<div>Yes.</div>", Some(&quote), &context).html;
        let sent = html_to_text(&sent);
        let (own, original) = sent.split_once(" wrote:\n\n").unwrap();
        assert!(
            own.starts_with("Yes.\n\nOn ") && own.lines().count() == 3,
            "{own}"
        );
        assert_eq!(original, quoted, "{text}");
    }
}
