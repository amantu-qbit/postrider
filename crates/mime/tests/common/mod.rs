//! Checks what reaches the screen with a parser that is not the one that produced it.
#![allow(dead_code)]

pub mod busy;

use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use pr_mime::{ImageKey, RenderInput, Rendered, render};
use pr_types::MessageId;
use pr_types::api::BodyLink;

pub const BASE: &str = "app://localhost";

/// Small and fast, and the same everywhere, so that a failure can be repeated.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize
    }

    pub fn below(&mut self, n: usize) -> usize {
        self.next() % n.max(1)
    }
}

pub fn input(html: &str) -> RenderInput<'_> {
    RenderInput {
        message_id: MessageId(7),
        subject: "",
        text: None,
        html: Some(html),
        parts: &[],
        resource_base: BASE,
        images: None,
        encrypted: false,
    }
}

pub fn show(html: &str) -> Rendered {
    let r = render(&input(html));
    check(&r);
    let loaded = render(&RenderInput {
        images: Some(ImageKey(b"key")),
        ..input(html)
    });
    check(&loaded);
    r
}

/// Where the HTML is going.
#[derive(Clone, Copy)]
pub enum Place<'a> {
    /// A frame, next to these links.
    Frame(&'a [BodyLink]),
    /// The page of the app itself.
    Editor,
    /// Another person.
    Wire,
}

/// Reads the result like the frame does and checks everything in it against the allow-list.
pub fn check(r: &Rendered) {
    assert_eq!(check_html(&r.html, Place::Frame(&r.links)), r.links.len());
    for link in &r.links {
        let url = url::Url::parse(&link.url).unwrap();
        assert!(matches!(url.scheme(), "http" | "https" | "mailto"), "{url}");
    }
}

/// Returns the number of links.
pub fn check_html(html: &str, place: Place<'_>) -> usize {
    let page = format!("<!doctype html><html><head></head><body>{html}</body></html>");
    let dom = html5ever::parse_document(RcDom::default(), Default::default()).one(page.as_str());
    let root = dom
        .document
        .children
        .borrow()
        .iter()
        .find(|n| name(n) == "html")
        .cloned()
        .unwrap();
    let body = root
        .children
        .borrow()
        .iter()
        .find(|n| name(n) == "body")
        .cloned()
        .unwrap();
    let mut again = String::new();
    let mut links = 0;
    for child in body.children.borrow().iter() {
        visit(child, &mut again, &mut links, place, false);
    }
    // A browser sees the same tree that we wrote.
    assert_eq!(again, html);
    links
}

fn name(node: &Handle) -> String {
    match &node.data {
        NodeData::Element { name, .. } => name.local.to_string(),
        _ => String::new(),
    }
}

const ELEMENTS: &str = " a abbr acronym address area article aside b bdi bdo big blockquote br \
    caption center cite code col colgroup dd del details dfn dir div dl dt em figcaption figure \
    font footer h1 h2 h3 h4 h5 h6 header hgroup hr i img ins kbd li main map mark menu nav nobr ol \
    p pre q rp rt ruby s samp section small span strike strong style sub summary sup table tbody \
    td tfoot th thead time tr tt u ul var wbr ";
const ATTRIBUTES: &str = " align alt aria-hidden aria-label bgcolor border cellpadding cellspacing \
    class clear color colspan coords dir face frame height href hspace id lang name noshade nowrap \
    open rel reversed role rowspan rules scope shape size span src start style target title type \
    usemap valign value vspace width ";

/// `in_link`: a click on this would open something.
fn visit(node: &Handle, out: &mut String, links: &mut usize, place: Place<'_>, in_link: bool) {
    let (name, attrs) = match &node.data {
        NodeData::Text { contents } => {
            escape(&contents.borrow(), out);
            return;
        }
        NodeData::Element { name, attrs, .. } => (name, attrs.borrow()),
        other => panic!("{other:?}"),
    };
    let tag = &*name.local;
    assert_eq!(&*name.ns, "http://www.w3.org/1999/xhtml");
    assert!(ELEMENTS.contains(&format!(" {tag} ")), "element {tag}");
    out.push_str(&format!("<{tag}"));
    let is_link = attrs.iter().any(|a| &*a.name.local == "href");
    let in_link = in_link || is_link;
    for a in attrs.iter() {
        let (attr, value) = (&*a.name.local, &*a.value);
        let known = ATTRIBUTES.contains(&format!(" {attr} ")) || attr == "data-src";
        assert!(known, "attribute {attr}={value}");
        match attr {
            "href" if !matches!(place, Place::Frame(_)) => {
                let url = url::Url::parse(value).unwrap();
                assert!(
                    matches!(url.scheme(), "http" | "https" | "mailto" | "tel"),
                    "{url}"
                );
            }
            "data-src" => {
                assert!(
                    matches!(place, Place::Editor) && value.starts_with("http"),
                    "{value}"
                );
            }
            // What a browser shows of a link before it is opened.
            "title" if is_link => {
                let Place::Frame(all) = place else {
                    panic!("{value}")
                };
                assert_eq!(value, all[links.max(&mut 1).saturating_sub(1)].url);
            }
            "title" | "aria-label" => assert!(!in_link, "{value}"),
            "class" if !matches!(place, Place::Frame(_)) => {
                let names = [
                    " gmail_quote gmail_attr gmail_signature ",
                    " pr-signature pr-blocked ",
                ];
                let names = if matches!(place, Place::Editor) {
                    names.concat()
                } else {
                    names[0].to_owned()
                };
                for class in value.split(' ') {
                    assert!(names.contains(&format!(" {class} ")), "{class}");
                }
            }
            "href" => {
                let Place::Frame(all) = place else {
                    unreachable!()
                };
                let n = value
                    .strip_prefix("pr-link:7/")
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                assert_eq!(n, *links, "links are numbered in order");
                assert!(n < all.len());
                *links += 1;
            }
            "src" => check_picture(value, place),
            "style" => check_css(value, place),
            "id" | "name" | "usemap" => {
                let own = value.trim_start_matches('#').starts_with("pr-m7");
                match place {
                    Place::Frame(_) => assert!(own, "{value}"),
                    // Anything else with a name could hide a variable of the page.
                    _ => assert!(attr == "usemap" || (tag, attr) == ("map", "name"), "{tag}"),
                }
            }
            "target" => assert_eq!(value, "_blank"),
            _ => {}
        }
        out.push_str(&format!(" {attr}=\""));
        escape(value, out);
        out.push('"');
    }
    out.push('>');
    let children = node.children.borrow();
    if tag == "style" {
        assert!(matches!(place, Place::Frame(_)));
        for child in children.iter() {
            let NodeData::Text { contents } = &child.data else {
                panic!()
            };
            check_css(&contents.borrow(), place);
            check_scope(&contents.borrow());
            out.push_str(&contents.borrow());
        }
    } else {
        let first_line_is_empty = tag == "pre"
            && matches!(children.first().map(|c| &c.data), Some(NodeData::Text { contents }) if contents.borrow().starts_with('\n'));
        if first_line_is_empty {
            out.push('\n');
        }
        for child in children.iter() {
            visit(child, out, links, place, in_link);
        }
    }
    if !matches!(tag, "area" | "br" | "col" | "hr" | "img" | "wbr") {
        out.push_str(&format!("</{tag}>"));
    }
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            c => out.push(c),
        }
    }
}

fn check_picture(src: &str, place: Place<'_>) {
    let own = match place {
        Place::Frame(_) => false,
        Place::Editor => src.starts_with("cid:"),
        Place::Wire => src.starts_with("cid:") || src.starts_with("http"),
    };
    let ok = own
        || src.starts_with("app://localhost/part/7/")
        || src.starts_with("app://localhost/img/7/")
        || ["png", "jpeg", "gif", "webp", "bmp", "avif"]
            .iter()
            .any(|t| src.starts_with(&format!("data:image/{t};base64,")));
    assert!(ok, "{src}");
    assert!(!matches!(place, Place::Wire) || own, "{src}");
    assert!(!src.contains(['"', '<', '>', ' ']), "{src}");
}

/// Reads CSS as tokens and looks for anything that could load or run something, and for margins that
/// pull something out of its place.
fn check_css(css: &str, place: Place<'_>) {
    fn tokens(input: &mut cssparser::Parser<'_>, depth: usize, place: Place<'_>, margin: bool) {
        let mut name = String::new();
        let mut margin = margin;
        while let Ok(token) = input.next().cloned() {
            use cssparser::Token as T;
            match &token {
                T::Colon => margin = name.contains("margin"),
                T::Semicolon => margin = false,
                T::Delim('-') => assert!(!margin, "{name}"),
                T::Number { value, .. }
                | T::Percentage {
                    unit_value: value, ..
                } => assert!(!margin || *value >= 0.0, "{name}: {value}"),
                T::Dimension { value, unit, .. } if margin && *value < 0.0 => {
                    let pixels = match unit.to_ascii_lowercase().as_str() {
                        "px" => 1.0,
                        "pt" => 96.0 / 72.0,
                        "pc" => 16.0,
                        "in" => 96.0,
                        "cm" => 96.0 / 2.54,
                        "mm" => 96.0 / 25.4,
                        "q" => 96.0 / 101.6,
                        _ => f32::INFINITY,
                    };
                    assert!(value * pixels > -40.1, "{name}: {value}{unit}");
                }
                T::UnquotedUrl(u) => panic!("url({u})"),
                T::Function(f) => {
                    let f = f.to_ascii_lowercase();
                    let allowed = " calc clamp color conic-gradient fit-content hsl hsla hwb lab \
                        lch linear-gradient max min minmax not nth-child nth-last-child \
                        nth-last-of-type nth-of-type oklab oklch radial-gradient repeat \
                        repeating-linear-gradient repeating-radial-gradient rgb rgba url where ";
                    assert!(allowed.contains(&format!(" {f} ")), "{f}()");
                    if f == "url" {
                        let url = input
                            .parse_nested_block(|i| {
                                let url = i.expect_string()?.to_string();
                                i.expect_exhausted()?;
                                Ok::<_, cssparser::ParseError<()>>(url)
                            })
                            .unwrap();
                        check_picture(&url, place);
                        continue;
                    }
                }
                T::AtKeyword(k) => assert_eq!(k.as_ref(), "media"),
                T::Ident(i) => {
                    let i = i.to_ascii_lowercase();
                    let bad = ["position", "behavior", "-moz-binding", "content", "z-index"];
                    assert!(!bad.contains(&i.as_str()), "{i}");
                    name = i;
                }
                T::BadUrl(_) | T::BadString(_) | T::CDO | T::CDC => panic!("{token:?}"),
                T::CloseCurlyBracket | T::CloseParenthesis | T::CloseSquareBracket => {
                    panic!("unbalanced")
                }
                _ => {}
            }
            if matches!(
                token,
                T::Function(_) | T::ParenthesisBlock | T::SquareBracketBlock | T::CurlyBracketBlock
            ) {
                assert!(depth < 20);
                let margin = margin && token != T::CurlyBracketBlock;
                let _: Result<(), cssparser::ParseError<()>> = input.parse_nested_block(|i| {
                    tokens(i, depth + 1, place, margin);
                    Ok(())
                });
            }
        }
    }
    assert!(!css.contains('<'), "{css}");
    tokens(&mut cssparser::Parser::new(css), 0, place, false);
}

/// Every selector starts with the class of the message.
fn check_scope(css: &str) {
    let mut depth = 0;
    let mut prelude = String::new();
    let mut quoted = None;
    let mut escaped = false;
    for c in css.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quoted, c) {
            (_, '\\') => escaped = true,
            (Some(q), c) if c == q => quoted = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quoted = Some(c),
            (None, '{') => {
                if !prelude.starts_with("@media") {
                    let mut nesting = 0;
                    let parts = prelude.split(|c| {
                        nesting += i32::from(c == '(') - i32::from(c == ')');
                        c == ',' && nesting == 0
                    });
                    for selector in parts {
                        assert!(selector.starts_with(".pr-m7"), "{selector} in {css}");
                    }
                }
                prelude.clear();
                depth += 1;
            }
            (None, '}') => {
                prelude.clear();
                depth -= 1;
                assert!(depth >= 0);
            }
            (None, c) => prelude.push(c),
        }
    }
    assert_eq!(depth, 0, "{css}");
}
