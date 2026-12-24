//! Answers of a WebDAV server, one `response` at a time.

use pr_types::{Error, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, XmlVersion};

const MAX_DEPTH: usize = 30;
/// Elements in one `response`. Those of a calendar with all of its properties have some hundred.
const MAX_NODES: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Space {
    Dav,
    CalDav,
    /// Of the server that began it.
    CalendarServer,
    Apple,
    #[default]
    Other,
}

impl Space {
    fn of(name: &str) -> Self {
        match name {
            "DAV:" => Self::Dav,
            "urn:ietf:params:xml:ns:caldav" => Self::CalDav,
            "http://calendarserver.org/ns/" => Self::CalendarServer,
            "http://apple.com/ns/ical/" => Self::Apple,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Node {
    pub space: Space,
    pub name: String,
    /// Only `name`, which is all that anybody needs.
    pub name_attribute: Option<String>,
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub fn is(&self, space: Space, name: &str) -> bool {
        self.space == space && self.name == name
    }
    pub fn child(&self, space: Space, name: &str) -> Option<&Self> {
        self.children.iter().find(|c| c.is(space, name))
    }
    pub fn all<'a>(&'a self, space: Space, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.children.iter().filter(move |c| c.is(space, name))
    }
    /// The addresses in it.
    pub fn hrefs(&self) -> impl Iterator<Item = &str> {
        self.all(Space::Dav, "href").map(|h| h.text.trim())
    }
}

/// What a server says about one resource.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Response {
    pub href: String,
    /// Of the resource as a whole. Usually only if something is wrong with it.
    pub status: Option<u16>,
    /// Those that it has.
    pub props: Vec<Node>,
}

impl Response {
    fn from(node: Node) -> Option<Self> {
        let mut out = Self {
            href: node.hrefs().next()?.to_owned(),
            status: node.child(Space::Dav, "status").and_then(status),
            props: Vec::new(),
        };
        for part in node.children {
            if !part.is(Space::Dav, "propstat") {
                continue;
            }
            let is_there = part
                .child(Space::Dav, "status")
                .and_then(status)
                .is_none_or(|s| (200..300).contains(&s));
            if is_there {
                for props in part.children {
                    if props.is(Space::Dav, "prop") {
                        out.props.extend(props.children);
                    }
                }
            }
        }
        Some(out)
    }

    pub fn prop(&self, space: Space, name: &str) -> Option<&Node> {
        self.props.iter().find(|p| p.is(space, name))
    }
    /// The text of a property, if there is any.
    pub fn text(&self, space: Space, name: &str) -> Option<&str> {
        self.prop(space, name)
            .map(|p| p.text.trim())
            .filter(|t| !t.is_empty())
    }
}

/// `HTTP/1.1 200 OK`
fn status(node: &Node) -> Option<u16> {
    node.text.split_whitespace().nth(1)?.parse().ok()
}

/// Reads a `multistatus` and hands over every `response`. Returns the text of `sync-token`.
pub(crate) fn multistatus(
    document: &str,
    mut each: impl FnMut(Response),
) -> Result<Option<String>> {
    let mut token = None;
    let mut is_it = false;
    walk(document, |root, node| {
        is_it |= root.is(Space::Dav, "multistatus");
        if !is_it {
            return;
        }
        if node.is(Space::Dav, "sync-token") {
            token = Some(node.text.trim().to_owned()).filter(|t| !t.is_empty());
        } else if node.is(Space::Dav, "response")
            && let Some(response) = Response::from(node)
        {
            each(response);
        }
    })?;
    if is_it { Ok(token) } else { Err(damaged()) }
}

/// The names of what is wrong, in an `error` (RFC 4918, 16).
pub(crate) fn problems(document: &str) -> Vec<String> {
    let mut out = Vec::new();
    let _ = walk(document, |root, node| {
        if root.is(Space::Dav, "error") && !node.name.is_empty() {
            out.push(node.name);
        }
    });
    out
}

/// Hands over every child of the root element. An empty root counts as a child of itself.
fn walk(document: &str, mut each: impl FnMut(&Node, Node)) -> Result<()> {
    let mut reader = NsReader::from_str(document.trim_start_matches('\u{feff}').trim_start());
    let mut open: Vec<Node> = Vec::new();
    let mut nodes = 0;
    let mut has_root = false;
    let version = XmlVersion::Explicit1_0;
    let mut close = |open: &mut Vec<Node>, node: Node, nodes: &mut usize| match open.as_mut_slice()
    {
        [] => each(&node, Node::default()),
        [root] => {
            *nodes = 0;
            each(root, node);
        }
        [.., outer] => outer.children.push(node),
    };
    loop {
        match reader.read_event().map_err(|_| damaged())? {
            Event::Start(tag) => {
                nodes += 1;
                if open.len() >= MAX_DEPTH || nodes > MAX_NODES || (has_root && open.is_empty()) {
                    return Err(damaged());
                }
                has_root = true;
                open.push(begin(&reader, &tag)?);
            }
            Event::Empty(tag) => {
                nodes += 1;
                if nodes > MAX_NODES || (has_root && open.is_empty()) {
                    return Err(damaged());
                }
                has_root = true;
                let node = begin(&reader, &tag)?;
                close(&mut open, node, &mut nodes);
            }
            Event::End(_) => {
                let node = open.pop().ok_or_else(damaged)?;
                close(&mut open, node, &mut nodes);
            }
            Event::Text(text) => add(&mut open, &text.xml_content(version)),
            Event::CData(text) => add(&mut open, &text.xml_content(version)),
            Event::GeneralRef(name) => {
                let c = match name.resolve_char_ref().map_err(|_| damaged())? {
                    Some(c) => c,
                    None => match &*name.xml_content(version) {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => return Err(damaged()),
                    },
                };
                if let Some(node) = open.last_mut() {
                    node.text.push(c);
                }
            }
            // It could define entities that grow without an end.
            Event::DocType(_) => return Err(damaged()),
            Event::Decl(_) | Event::Comment(_) | Event::PI(_) => {}
            Event::Eof => break,
        }
    }
    if has_root && open.is_empty() {
        Ok(())
    } else {
        Err(damaged())
    }
}

fn begin(reader: &NsReader<&[u8]>, tag: &BytesStart<'_>) -> Result<Node> {
    let (space, local) = reader.resolver().resolve_element(tag.name());
    let space = match space {
        ResolveResult::Bound(space) => Space::of(space.0),
        _ => Space::Other,
    };
    let mut name_attribute = None;
    for attribute in tag.attributes().flatten().take(20) {
        if attribute.key.0 == "name" {
            let value = attribute
                .normalized_value(XmlVersion::Explicit1_0)
                .map_err(|_| damaged())?;
            name_attribute = Some(value.into_owned());
        }
    }
    Ok(Node {
        space,
        name: local.as_ref().to_owned(),
        name_attribute,
        ..Node::default()
    })
}

fn add(open: &mut [Node], text: &str) {
    if let Some(node) = open.last_mut() {
        // Between elements there is only space.
        if !(node.text.is_empty() && text.trim().is_empty()) {
            node.text.push_str(text);
        }
    }
}

fn damaged() -> Error {
    Error::protocol("The calendar server sent an answer that makes no sense")
}

/// Text inside of an element.
pub(crate) fn escape(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).fold(
        String::with_capacity(text.len()),
        |mut out, c| {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                c => out.push(c),
            }
            out
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_with_what_is_there_and_what_is_not() {
        let text = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
            <d:response><d:href>/a/1.ics</d:href>
              <d:propstat><d:prop><d:getetag>"1"</d:getetag>
                <C:calendar-data>BEGIN:VCALENDAR&#13;
A&amp;B<![CDATA[<c>]]></C:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
              <d:propstat><d:prop><d:owner/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>
            </d:response>
            <d:response><d:href>/a/2.ics</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>
            <d:sync-token>http://x/7</d:sync-token></d:multistatus>"#;
        let mut all = Vec::new();
        let token = multistatus(text, |r| all.push(r)).unwrap();
        assert_eq!(token.as_deref(), Some("http://x/7"));
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].text(Space::Dav, "getetag"), Some("\"1\""));
        let data = all[0].text(Space::CalDav, "calendar-data");
        assert_eq!(data, Some("BEGIN:VCALENDAR\r\nA&B<c>"));
        assert!(all[0].prop(Space::Dav, "owner").is_none());
        assert_eq!(all[1].status, Some(404));
        assert_eq!(
            multistatus(r#"<multistatus xmlns="DAV:"/>"#, |_| ()).unwrap(),
            None
        );
    }

    #[test]
    fn hostile_answers_are_errors() {
        let bomb =
            r#"<!DOCTYPE x [<!ENTITY a "aaaa">]><multistatus xmlns="DAV:">&a;</multistatus>"#;
        let deep = format!("<multistatus xmlns=\"DAV:\">{}", "<a>".repeat(100_000));
        let wide = format!(
            "<multistatus xmlns=\"DAV:\"><response>{}</response></multistatus>",
            "<a/>".repeat(100_000)
        );
        for text in [
            "",
            "<html><body>Hello</body></html>",
            "<multistatus xmlns=\"DAV:\">",
            "<multistatus/>",
            bomb,
            &deep,
            &wide,
        ] {
            assert!(multistatus(text, |_| ()).is_err());
        }
    }

    #[test]
    fn what_is_wrong_has_a_name() {
        let text = r#"<error xmlns="DAV:"><valid-sync-token/></error>"#;
        assert_eq!(problems(text), ["valid-sync-token"]);
        assert!(problems("not found").is_empty());
    }
}
