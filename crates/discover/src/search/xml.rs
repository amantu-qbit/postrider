//! A small XML reader for files of a few kilobytes that anybody may have written.
//!
//! It reads the whole file into a tree, with limits for size, depth and number of elements. Entities
//! that a document defines itself are not supported, so none can grow. Namespaces are ignored.

use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};

pub(crate) const MAX_SIZE: usize = 256 * 1024;
/// The files in question have five levels.
const MAX_DEPTH: usize = 20;
const MAX_ELEMENTS: usize = 10_000;

#[derive(Debug, Default)]
pub(crate) struct Element {
    pub name: String,
    attributes: Vec<(String, String)>,
    /// All text directly in this element, trimmed.
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    pub(crate) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn all(&self, name: &str) -> impl Iterator<Item = &Element> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The text of the first child with this name, unless it is empty.
    pub(crate) fn text_of(&self, name: &str) -> Option<&str> {
        self.children
            .iter()
            .filter(|c| c.name == name)
            .map(|c| c.text.as_str())
            .find(|t| !t.is_empty())
    }
}

/// The root element. `None` for anything that is not well-formed or exceeds a limit.
pub(crate) fn parse(input: &[u8]) -> Option<Element> {
    if input.len() > MAX_SIZE {
        return None;
    }
    let text = String::from_utf8_lossy(input);
    let mut reader = Reader::from_str(text.trim_start_matches('\u{feff}'));
    // The first one collects the root.
    let mut open = vec![Element::default()];
    let mut elements = 0;
    loop {
        match reader.read_event().ok()? {
            Event::Start(tag) => {
                elements += 1;
                if open.len() > MAX_DEPTH || elements > MAX_ELEMENTS {
                    return None;
                }
                open.push(element(&tag)?);
            }
            Event::Empty(tag) => {
                elements += 1;
                if elements > MAX_ELEMENTS {
                    return None;
                }
                open.last_mut()?.children.push(element(&tag)?);
            }
            // The reader has checked that the names match.
            Event::End(_) => {
                let mut done = open.pop()?;
                done.text = done.text.trim().to_owned();
                open.last_mut()?.children.push(done);
            }
            Event::Text(text) => open.last_mut()?.text.push_str(&text.xml10_content()),
            Event::CData(text) => open.last_mut()?.text.push_str(&text.xml10_content()),
            Event::GeneralRef(entity) => {
                let c = match entity.resolve_char_ref().ok()? {
                    Some(c) => c,
                    None => match entity.xml10_content().as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => return None,
                    },
                };
                open.last_mut()?.text.push(c);
            }
            Event::DocType(_) | Event::Decl(_) | Event::PI(_) | Event::Comment(_) => {}
            Event::Eof => break,
        }
    }
    let top = open.pop()?;
    // Anything still open means that the end is missing.
    let mut roots = top.children.into_iter().filter(|_| open.is_empty());
    roots.next().filter(|_| roots.next().is_none())
}

fn element(tag: &BytesStart<'_>) -> Option<Element> {
    let mut attributes = Vec::new();
    for attribute in tag.attributes() {
        let attribute = attribute.ok()?;
        let value = attribute.normalized_value(XmlVersion::Explicit1_0).ok()?;
        attributes.push((
            attribute.key.local_name().as_ref().to_owned(),
            value.into_owned(),
        ));
    }
    Some(Element {
        name: tag.local_name().as_ref().to_owned(),
        attributes,
        ..Element::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_attributes_and_text_are_read() {
        let root = parse(
            b"\xef\xbb\xbf<?xml version=\"1.0\"?><!-- x --><a:r xmlns:a='u' v=\"1 &amp; 2\">\n <b> x &lt;&#x41; <![CDATA[<y>]]> </b><b/><c>z</c></a:r>\n",
        )
        .unwrap();
        assert_eq!(
            (root.name.as_str(), root.attribute("v")),
            ("r", Some("1 & 2"))
        );
        assert_eq!(root.text_of("b"), Some("x <A <y>"));
        assert_eq!(root.all("b").count(), 2);
        assert_eq!((root.text_of("c"), root.text_of("d")), (Some("z"), None));
    }

    #[test]
    fn what_is_not_well_formed_is_refused() {
        for bad in [
            "",
            "text",
            "<a>",
            "<a></b>",
            "<a/><b/>",
            "<a><b></a></b>",
            "<a b=1/>",
            "</a>",
            "<a>&unknown;</a>",
            "<!DOCTYPE html><html><br></html>",
        ] {
            assert!(parse(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn entities_of_the_document_are_not_expanded() {
        let bomb =
            "<!DOCTYPE r [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;&a;&a;\">]><r>&b;</r>";
        assert!(parse(bomb.as_bytes()).is_none());
        let attribute = "<!DOCTYPE r [<!ENTITY a \"aaaaaaaaaa\">]><r x=\"&a;\"/>";
        assert!(parse(attribute.as_bytes()).is_none());
        let outside = "<!DOCTYPE r [<!ENTITY a SYSTEM \"file:///etc/passwd\">]><r>&a;</r>";
        assert!(parse(outside.as_bytes()).is_none());
    }

    #[test]
    fn size_depth_and_number_are_limited() {
        let nested = |n: usize| format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
        assert!(parse(nested(MAX_DEPTH).as_bytes()).is_some());
        assert!(parse(nested(MAX_DEPTH + 1).as_bytes()).is_none());
        // Never closed, and far deeper than any stack.
        assert!(parse("<a>".repeat(80_000).as_bytes()).is_none());
        let many = |n: usize| format!("<r>{}</r>", "<a/>".repeat(n));
        assert!(parse(many(MAX_ELEMENTS - 1).as_bytes()).is_some());
        assert!(parse(many(MAX_ELEMENTS).as_bytes()).is_none());
        assert!(parse(format!("<r>{}</r>", " ".repeat(MAX_SIZE)).as_bytes()).is_none());
    }

    #[test]
    fn invalid_utf8_does_not_hide_the_rest() {
        assert_eq!(
            parse(b"<r><n>caf\xe9</n><h>x</h></r>")
                .unwrap()
                .text_of("h"),
            Some("x")
        );
    }
}
