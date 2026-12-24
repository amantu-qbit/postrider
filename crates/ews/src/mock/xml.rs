//! Reading requests and writing answers. This shares nothing with what the client does, so a
//! misunderstanding would show.

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{NamespaceResolver, ResolveResult};
use quick_xml::{NsReader, XmlVersion};
use std::fmt::Write;

const SOAP: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const MESSAGES: &str = "http://schemas.microsoft.com/exchange/services/2006/messages";
const TYPES: &str = "http://schemas.microsoft.com/exchange/services/2006/types";

/// An element of a request.
#[derive(Debug, Clone, Default)]
pub(super) struct Node {
    /// With `soap:`, `m:` or `t:`, whatever the request calls these namespaces.
    pub name: String,
    pub attributes: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    /// Reads a document.
    pub fn parse(document: &str) -> Result<Self, String> {
        let mut reader = NsReader::from_str(document);
        let mut open = vec![Self::default()];
        loop {
            let event = reader.read_event().map_err(|e| e.to_string())?;
            let version = XmlVersion::Explicit1_0;
            match event {
                Event::Start(tag) => open.push(Self::begin(&tag, reader.resolver())?),
                Event::Empty(tag) => {
                    let node = Self::begin(&tag, reader.resolver())?;
                    last(&mut open)?.children.push(node);
                }
                Event::End(_) => {
                    let node = open.pop().ok_or("too many ends")?;
                    last(&mut open)?.children.push(node);
                }
                Event::Text(text) => last(&mut open)?.text.push_str(&text.xml_content(version)),
                Event::CData(text) => last(&mut open)?.text.push_str(&text.xml_content(version)),
                Event::GeneralRef(name) => {
                    let c = match name.resolve_char_ref().map_err(|e| e.to_string())? {
                        Some(c) => c,
                        None => match &*name.xml_content(version) {
                            "amp" => '&',
                            "lt" => '<',
                            "gt" => '>',
                            "quot" => '"',
                            "apos" => '\'',
                            other => return Err(format!("unknown entity {other}")),
                        },
                    };
                    last(&mut open)?.text.push(c);
                }
                Event::DocType(_) => return Err("a document type is not allowed".into()),
                Event::Decl(_) | Event::Comment(_) | Event::PI(_) => {}
                Event::Eof => break,
            }
        }
        let mut document = open
            .pop()
            .filter(|_| open.is_empty())
            .ok_or("the document is not complete")?;
        match document.children.len() {
            1 => Ok(document.children.remove(0)),
            _ => Err("a document has one root".into()),
        }
    }

    fn begin(tag: &BytesStart<'_>, resolver: &NamespaceResolver) -> Result<Self, String> {
        let (space, local) = resolver.resolve_element(tag.name());
        let prefix = match space {
            ResolveResult::Bound(space) => match space.0 {
                SOAP => "soap:",
                MESSAGES => "m:",
                TYPES => "t:",
                other => return Err(format!("unknown namespace {other}")),
            },
            _ => "",
        };
        let mut node = Self {
            name: format!("{prefix}{}", local.as_ref()),
            ..Self::default()
        };
        for attribute in tag.attributes() {
            let attribute = attribute.map_err(|e| e.to_string())?;
            let key = attribute.key.0;
            if key == "xmlns" || key.starts_with("xmlns:") {
                continue;
            }
            let value = attribute
                .normalized_value(XmlVersion::Explicit1_0)
                .map_err(|e| e.to_string())?;
            node.attributes.push((key.to_owned(), value.into_owned()));
        }
        Ok(node)
    }

    /// Without the prefix.
    pub fn local(&self) -> &str {
        self.name
            .split_once(':')
            .map_or(&self.name, |(_, local)| local)
    }

    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The first child with this name, which is given without the prefix.
    pub fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|child| child.local() == name)
    }

    /// The text of a child, without white space around it.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.child(name).map(|child| child.text.trim())
    }

    /// The children of a child.
    pub fn list(&self, name: &str) -> impl Iterator<Item = &Self> {
        self.child(name)
            .into_iter()
            .flat_map(|child| &child.children)
    }
}

fn last(open: &mut [Node]) -> Result<&mut Node, String> {
    open.last_mut().ok_or_else(|| "too many ends".to_owned())
}

/// Text for an element or an attribute. Exchange writes characters that XML does not allow as
/// references, which are not allowed either.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' => out.push(c),
            c if c < ' ' => {
                let _ = write!(out, "&#x{:X};", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

/// `<t:name>text</t:name>`
pub(super) fn element(name: &str, text: &str) -> String {
    format!("<t:{name}>{}</t:{name}>", escape(text))
}

/// Begins an envelope. `version` goes into its header.
pub(super) fn envelope(version: [u32; 4], body: &str) -> String {
    let [major, minor, build, revision] = version;
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"{SOAP}\"><s:Header>\
         <h:ServerVersionInfo MajorVersion=\"{major}\" MinorVersion=\"{minor}\" \
         MajorBuildNumber=\"{build}\" MinorBuildNumber=\"{revision}\" xmlns:h=\"{TYPES}\" \
         xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\"/></s:Header>\
         <s:Body xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">{body}</s:Body></s:Envelope>"
    )
}

/// An answer in the messages namespace.
pub(super) fn answer(name: &str, content: &str) -> String {
    format!("<m:{name} xmlns:m=\"{MESSAGES}\" xmlns:t=\"{TYPES}\">{content}</m:{name}>")
}

/// A fault, with values for a program to read.
pub(super) fn fault(code: &str, text: &str, values: &[(&str, &str)]) -> String {
    let mut more = String::new();
    if !values.is_empty() {
        let values: String = values
            .iter()
            .map(|(name, value)| format!("<t:Value Name=\"{name}\">{}</t:Value>", escape(value)))
            .collect();
        more = format!("<t:MessageXml xmlns:t=\"{TYPES}\">{values}</t:MessageXml>");
    }
    let text = escape(text);
    format!(
        "<s:Fault><faultcode xmlns:a=\"{TYPES}\">a:{code}</faultcode>\
         <faultstring xml:lang=\"en-US\">{text}</faultstring><detail>\
         <e:ResponseCode xmlns:e=\"http://schemas.microsoft.com/exchange/services/2006/errors\">{code}</e:ResponseCode>\
         <e:Message xmlns:e=\"http://schemas.microsoft.com/exchange/services/2006/errors\">{text}</e:Message>\
         {more}</detail></s:Fault>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_do_not_matter_but_namespaces_do() {
        let text = format!(
            "<?xml version=\"1.0\"?><E xmlns=\"{SOAP}\"><Body><x:GetItem xmlns:x=\"{MESSAGES}\" a='1 &amp; \"2\"'>\
             <Id xmlns=\"{TYPES}\"> a&lt;b&#x41; </Id><x:Empty/></x:GetItem></Body></E>"
        );
        let root = Node::parse(&text).unwrap();
        assert_eq!(root.name, "soap:E");
        let get = &root.children[0].children[0];
        assert_eq!(
            (get.name.as_str(), get.attribute("a")),
            ("m:GetItem", Some("1 & \"2\""))
        );
        assert_eq!(get.value("Id"), Some("a<bA"));
        assert_eq!(get.children[1].name, "m:Empty");
        for bad in [
            "",
            "<a>",
            "<a/><b/>",
            "<a></b>",
            "<a>&x;</a>",
            "<!DOCTYPE a><a/>",
            "<a xmlns='x'/>",
        ] {
            assert!(Node::parse(bad).is_err(), "{bad}");
        }
    }
}
