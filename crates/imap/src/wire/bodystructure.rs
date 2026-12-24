//! BODYSTRUCTURE, the description of a message's parts.
//!
//! No other response is wrong in so many ways. Exchange leaves out the envelope of attached
//! messages and writes `NIL` for parts it cannot read, Google describes attached messages like
//! files, Domino and old versions of Dovecot give a disposition without parameters or without its
//! list. So nothing is taken by its position once the size has been read: what follows is searched
//! for something that looks like a disposition. What must not go wrong is the number of children,
//! since parts are fetched by counting them.

use super::{
    cursor::{Cursor, Value, lossy},
    params::{Params, header_text},
};
use pr_types::{TransferEncoding, structure::PartNode};

/// Deeper parts are not shown. `classify` stops even earlier.
const MAX_DEPTH: usize = 40;
const MAX_NODES: usize = 2000;

/// Reads the value of a BODYSTRUCTURE item. `None` if it is no list.
pub(crate) fn parse(c: &mut Cursor<'_>) -> Option<PartNode> {
    match c.value()? {
        Value::List => Some(body(c, 0, &mut 0)),
        _ => None,
    }
}

/// Reads to the end of a list that has been opened.
fn body(c: &mut Cursor<'_>, depth: usize, nodes: &mut usize) -> PartNode {
    *nodes = nodes.saturating_add(1);
    if depth > MAX_DEPTH || *nodes > MAX_NODES {
        c.skip_to_close();
        return unknown();
    }
    let mut children = Vec::new();
    let mut first = None;
    while c.more() {
        match c.value() {
            Some(Value::List) => children.push(body(c, depth.saturating_add(1), nodes)),
            // A part the server could not read still counts.
            Some(Value::Nil) if starts_body(*c) => children.push(unknown()),
            Some(Value::Text(s)) => {
                first = Some(lossy(&s));
                break;
            }
            _ => break,
        }
    }
    if children.is_empty() {
        return leaf(c, first);
    }
    let subtype = first
        .map(|s| word(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "mixed".into());
    c.skip_to_close();
    PartNode {
        mime: format!("multipart/{subtype}"),
        children,
        ..PartNode::default()
    }
}

/// Whether the next value is a list that describes a part, not a list of parameters.
fn starts_body(mut c: Cursor<'_>) -> bool {
    if c.value() != Some(Value::List) {
        return false;
    }
    match c.value() {
        Some(Value::List) => true,
        Some(Value::Text(t)) => {
            const TYPES: [&[u8]; 8] = [
                b"text",
                b"image",
                b"application",
                b"audio",
                b"video",
                b"message",
                b"multipart",
                b"font",
            ];
            TYPES.iter().any(|k| k.eq_ignore_ascii_case(&t))
        }
        _ => false,
    }
}

/// A part without children, of which the type has been read.
fn leaf(c: &mut Cursor<'_>, kind: Option<String>) -> PartNode {
    const MULTIPART: [&str; 9] = [
        "mixed",
        "alternative",
        "related",
        "signed",
        "encrypted",
        "report",
        "digest",
        "parallel",
        "form-data",
    ];
    let subtype = c
        .nstring()
        .map(|s| word(&lossy(&s)))
        .filter(|s| !s.is_empty());
    let kind = kind.map(|k| word(&k)).filter(|k| !k.is_empty());
    let mime = match (kind.as_deref(), subtype.as_deref()) {
        (Some(k), Some(s)) => format!("{k}/{s}"),
        // A multipart without parts.
        (None, Some(s)) if MULTIPART.contains(&s) => format!("multipart/{s}"),
        // What RFC 2045 says about a message without a type.
        (Some("text") | None, None) => "text/plain".into(),
        (None, Some(s)) => format!("text/{s}"),
        (Some(_), None) => "application/octet-stream".into(),
    };
    let params = Params::parse(c);
    let content_id = c.nstring().map(|s| lossy(&s));
    c.nstring();
    let encoding = c
        .nstring()
        .map(|s| TransferEncoding::parse(&lossy(&s)))
        .unwrap_or_default();
    let size = c.number().unwrap_or(0);
    let subject = if mime == "message/rfc822" {
        subject_of(*c)
    } else {
        None
    };

    let mut disposition: Option<String> = None;
    let mut file_name = None;
    while c.more() {
        match c.value() {
            Some(Value::Text(s)) => disposition = disposition.or_else(|| known_disposition(&s)),
            Some(Value::List) => {
                let name = match c.value() {
                    Some(Value::Text(s)) => s,
                    Some(Value::List) => {
                        c.skip_to_close();
                        c.skip_to_close();
                        continue;
                    }
                    _ => {
                        c.skip_to_close();
                        continue;
                    }
                };
                // An envelope has no list in second place, a body and a list of languages neither.
                let params = Params::parse(c);
                let file = params.text("filename").or_else(|| params.text("name"));
                c.skip_to_close();
                if disposition.is_none() {
                    // Other dispositions are to be treated like attachments (RFC 2183, 2.8).
                    disposition = known_disposition(&name)
                        .or_else(|| file.is_some().then(|| "attachment".to_owned()));
                    file_name = file;
                }
            }
            _ => {}
        }
    }

    PartNode {
        charset: params.word("charset"),
        calendar_method: if mime == "text/calendar" {
            params.word("method")
        } else {
            None
        },
        name: file_name
            .or_else(|| params.text("name"))
            .or_else(|| params.text("filename"))
            .or(subject),
        mime,
        encoding,
        size,
        content_id: content_id
            .map(|s| s.trim_matches(['<', '>', ' ']).to_owned())
            .filter(|s| !s.is_empty()),
        disposition,
        children: Vec::new(),
    }
}

/// Of an attached message, if its envelope comes next. That is what people call it, if it has no name of a
/// file. A disposition can stand there as well, but has no text in second place.
fn subject_of(mut c: Cursor<'_>) -> Option<String> {
    if c.value() != Some(Value::List) {
        return None;
    }
    c.nstring();
    header_text(&c.nstring()?)
}

fn known_disposition(s: &[u8]) -> Option<String> {
    let s = lossy(s).to_ascii_lowercase();
    matches!(s.as_str(), "attachment" | "inline" | "form-data").then_some(s)
}

/// Stands for a part of which nothing is known but that it exists.
fn unknown() -> PartNode {
    PartNode {
        mime: "application/octet-stream".into(),
        disposition: Some("attachment".into()),
        ..PartNode::default()
    }
}

/// One half of a media type.
fn word(s: &str) -> String {
    let token = |c: &char| {
        c.is_ascii_graphic() && !matches!(c, '/' | ';' | '"' | '(' | ')' | ',' | '<' | '>')
    };
    s.trim()
        .chars()
        .take_while(token)
        .take(100)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{PartRole, structure::classify};

    fn read(s: &str) -> PartNode {
        let mut c = Cursor::new(s.as_bytes());
        let node = parse(&mut c).expect("a structure");
        assert!(c.is_done(), "left over: {}", lossy(c.rest()));
        node
    }

    /// `id mime role name` of each part.
    fn parts(s: &str) -> Vec<String> {
        classify(&read(s))
            .iter()
            .map(|p| {
                let role = match p.role {
                    PartRole::Body => "body",
                    PartRole::Inline => "inline",
                    PartRole::Attachment => "attachment",
                    PartRole::Calendar => "calendar",
                    PartRole::Plumbing => "plumbing",
                };
                format!(
                    "{} {} {role} {}",
                    p.id,
                    p.mime,
                    p.name.as_deref().unwrap_or("-")
                )
            })
            .collect()
    }

    #[test]
    fn single_part() {
        let n = read(
            r#"("TEXT" "PLAIN" ("CHARSET" "ISO-8859-1") NIL NIL "QUOTED-PRINTABLE" 2279 48 NIL NIL NIL NIL)"#,
        );
        assert_eq!(
            (n.mime.as_str(), n.charset.as_deref(), n.size),
            ("text/plain", Some("ISO-8859-1"), 2279)
        );
        assert_eq!(n.encoding, TransferEncoding::QuotedPrintable);
        assert!(n.children.is_empty());
    }

    #[test]
    fn a_nested_message_with_attachments() {
        let s = r#"((("text" "plain" ("charset" "utf-8") NIL NIL "7bit" 10 1 NIL NIL NIL NIL)("text" "html" ("charset" "utf-8") NIL NIL "base64" 100 2 NIL NIL NIL NIL) "alternative" ("boundary" "b2") NIL NIL NIL)("image" "png" ("name" "logo.png") "<logo@x>" NIL "base64" 5000 NIL ("inline" ("filename" "logo.png")) NIL NIL) "related" ("boundary" "b1") NIL NIL NIL)"#;
        assert_eq!(
            parts(s),
            [
                "1.1 text/plain body -",
                "1.2 text/html body -",
                "2 image/png inline logo.png"
            ]
        );
        let n = read(s);
        assert_eq!(n.children[1].content_id.as_deref(), Some("logo@x"));
    }

    #[test]
    fn attached_messages_as_different_servers_describe_them() {
        let text = r#"("text" "plain" NIL NIL NIL "7bit" 5 1 NIL NIL NIL NIL)"#;
        let envelope = r#"("Wed, 17 Jul 1996 02:23:25 -0700 (PDT)" NIL (("Terry" NIL "gray" "cac")) NIL NIL NIL NIL NIL NIL "<B27397-0100000@cac>")"#;
        let inner = r#"(("text" "plain" NIL NIL NIL "7bit" 5 1)("text" "html" NIL NIL NIL "7bit" 5 1) "alternative")"#;
        let dsp = r#"("attachment" ("filename" "fwd.eml"))"#;
        for message in [
            // By the book.
            format!(
                r#"("message" "rfc822" NIL NIL NIL "7bit" 1000 {envelope} {inner} 30 NIL {dsp} NIL NIL)"#
            ),
            // Google: like a file.
            format!(r#"("MESSAGE" "RFC822" ("NAME" "fwd.eml") NIL NIL "7BIT" 1000 NIL {dsp} NIL)"#),
            // Exchange: no envelope, or no body.
            format!(
                r#"("message" "rfc822" NIL NIL NIL "7bit" 1000 NIL {inner} 30 NIL {dsp} NIL NIL)"#
            ),
            format!(
                r#"("message" "rfc822" NIL NIL NIL "7bit" 1000 {envelope} NIL 30 NIL {dsp} NIL NIL)"#
            ),
            format!(
                r#"("message" "rfc822" ("name" "fwd.eml") NIL NIL "7bit" -1 {envelope} NIL -1)"#
            ),
        ] {
            assert_eq!(
                parts(&format!(
                    r#"({text}{message}{text} "mixed" ("boundary" "x") NIL NIL)"#
                )),
                [
                    "1 text/plain body -",
                    "2 message/rfc822 attachment fwd.eml",
                    "3 text/plain body -"
                ],
                "{message}"
            );
        }
    }

    #[test]
    fn an_attached_message_without_a_name_is_called_by_its_subject() {
        let inner = r#"("text" "plain" NIL NIL NIL "7bit" 5 1 NIL NIL NIL NIL)"#;
        let of = |rest: &str| {
            parts(&format!(
                r#"("message" "rfc822" NIL NIL NIL "7bit" 1000 {rest})"#
            ))
        };
        let envelope = |subject: &str| {
            format!(
                r#"("Wed, 17 Jul 1996 02:23:25 -0700" {subject} NIL NIL NIL NIL NIL NIL NIL NIL)"#
            )
        };
        for (rest, name) in [
            (
                format!(
                    "{} {inner} 30 NIL NIL NIL NIL",
                    envelope(r#""=?utf-8?Q?Gr=C3=BC=C3=9Fe?=""#)
                ),
                "Grüße",
            ),
            (
                format!(
                    r#"{} {inner} 30 NIL ("attachment" ("filename" "a.eml")) NIL NIL"#,
                    envelope(r#""Hello""#)
                ),
                "a.eml",
            ),
            (format!("{} {inner} 30", envelope("NIL")), "-"),
            (format!("NIL {inner} 30 NIL NIL"), "-"),
            // Google: like a file, without an envelope.
            (r#"NIL ("attachment" NIL) NIL"#.to_owned(), "-"),
            (r#"("attachment" NIL) NIL"#.to_owned(), "-"),
        ] {
            assert_eq!(
                of(&rest),
                [format!("1 message/rfc822 attachment {name}")],
                "{rest}"
            );
        }
    }

    #[test]
    fn dispositions_in_every_shape() {
        for (dsp, want) in [
            (
                r#"("attachment" ("filename" "a.pdf"))"#,
                "1 application/pdf attachment a.pdf",
            ),
            (
                r#"("ATTACHMENT" NIL)"#,
                "1 application/pdf attachment b.pdf",
            ),
            (r#"("attachment")"#, "1 application/pdf attachment b.pdf"),
            (r#""attachment""#, "1 application/pdf attachment b.pdf"),
            (
                r#"("strange" ("filename" "a.pdf"))"#,
                "1 application/pdf attachment a.pdf",
            ),
            ("NIL", "1 application/pdf attachment b.pdf"),
            (
                r#"NIL ("en" "de") "http://x""#,
                "1 application/pdf attachment b.pdf",
            ),
            ("", "1 application/pdf attachment b.pdf"),
        ] {
            let s =
                format!(r#"("application" "pdf" ("name" "b.pdf") NIL NIL "base64" 400 NIL {dsp})"#);
            assert_eq!(parts(&s), [want], "{dsp}");
        }
        let text = |dsp: &str| {
            parts(&format!(
                r#"("text" "plain" NIL NIL NIL "7bit" 4 1 NIL {dsp} NIL NIL)"#
            ))
        };
        assert_eq!(text(r#"("attachment" NIL)"#), ["1 text/plain attachment -"]);
        assert_eq!(text(r#"("inline" NIL)"#), ["1 text/plain body -"]);
    }

    #[test]
    fn missing_and_misplaced_fields() {
        // No parameters at all, a size in quotes, no line count.
        let n = read(r#"("text" "plain" "id" NIL "8bit" "12")"#);
        assert_eq!(
            (n.mime.as_str(), n.size, n.content_id.as_deref()),
            ("text/plain", 12, Some("id"))
        );
        assert_eq!(read(r#"(NIL NIL NIL NIL NIL NIL NIL)"#).mime, "text/plain");
        assert_eq!(read(r#"("text" NIL)"#).mime, "text/plain");
        assert_eq!(read(r#"("application")"#).mime, "application/octet-stream");
        assert_eq!(read("()").mime, "text/plain");
        // Multiparts without parts: Exchange, and one that is honest about it.
        assert!(classify(&read(r#"(NIL "mixed" ("boundary" "x") NIL NIL)"#)).is_empty());
        assert!(
            classify(&read(
                r#"("multipart" "mixed" ("boundary" "x") NIL NIL "7bit" 0)"#
            ))
            .is_empty()
        );
        // A media type with a parameter in it.
        assert_eq!(
            read(r#"("text" "plain; charset=utf-8" NIL NIL NIL "7bit" 4 1)"#).mime,
            "text/plain"
        );
    }

    #[test]
    fn unreadable_parts_are_counted() {
        let t = r#"("text" "plain" NIL NIL NIL "7bit" 4 1)"#;
        assert_eq!(
            parts(&format!(r#"({t} NIL {t} "mixed" NIL NIL)"#)),
            [
                "1 text/plain body -",
                "2 application/octet-stream attachment -",
                "3 text/plain body -"
            ]
        );
        // Here the subtype is missing, and the list belongs to the multipart.
        assert_eq!(
            parts(&format!(r#"({t} NIL ("boundary" "x") NIL)"#)),
            ["1 text/plain body -"]
        );
    }

    #[test]
    fn invitations() {
        let s = r#"("text" "calendar" ("charset" "utf-8" "method" "REQUEST") NIL NIL "7bit" 900 20 NIL NIL NIL)"#;
        assert_eq!(parts(s), ["1 text/calendar calendar -"]);
        assert_eq!(read(s).calendar_method.as_deref(), Some("REQUEST"));
    }

    #[test]
    fn hostile_structures_are_cut_short() {
        // Run on a thread with the stack that tokio gives its workers.
        let run = |s: String| {
            std::thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn(move || {
                    let mut c = Cursor::new(s.as_bytes());
                    let node = parse(&mut c).unwrap();
                    assert!(c.is_done());
                    classify(&node).len()
                })
                .unwrap()
                .join()
                .unwrap()
        };
        assert_eq!(run("(".repeat(3_000_000)), 0);
        let deep = format!(
            "{}(\"text\" \"plain\"){}",
            "(".repeat(100_000),
            "\"mixed\")".repeat(100_000)
        );
        run(deep);
        let t = r#"("text" "plain" NIL NIL NIL "7bit" 4 1)"#;
        assert!(run(format!("({} \"mixed\")", t.repeat(100_000))) <= 2000);
    }
}
