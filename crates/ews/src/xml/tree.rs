//! One element, complete and small enough to look things up in.

use super::local;
use super::scan::{StartTag, damaged, resolve};
use pr_types::{Error, Result};
use std::ops::Range;

/// Most elements in one tree. A page of 1000 messages with four properties each has 6000.
const MAX_ELEMENTS: usize = 500_000;

/// An element with everything in it: one allocation for the text and one for the structure.
///
/// A mailbox of 20 000 messages means a few million elements, so they are not separate objects.
/// The same tree can be [cleared](Self::clear) and filled again.
#[derive(Debug)]
pub(crate) struct Tree {
    text: String,
    elements: Vec<Record>,
    attributes: Vec<(Range<usize>, Range<usize>)>,
    /// The elements that have not ended.
    open: Vec<usize>,
    limit: usize,
}

#[derive(Debug)]
struct Record {
    name: Range<usize>,
    /// Up to the first child. No element of the protocol has both text and children.
    text: Range<usize>,
    attributes: Range<usize>,
    /// The index after the last element inside this one.
    end: usize,
}

impl Tree {
    /// An empty tree that takes at most `limit` bytes of names and text.
    pub fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            elements: Vec::new(),
            attributes: Vec::new(),
            open: Vec::new(),
            limit,
        }
    }

    /// Forgets the content and, if it was unusually large, the memory for it.
    pub fn clear(&mut self) {
        if self.text.capacity() > 1 << 20 {
            *self = Self::new(self.limit);
            return;
        }
        self.text.clear();
        self.elements.clear();
        self.attributes.clear();
        self.open.clear();
    }

    /// The outermost element. `None` until one has begun.
    pub fn root(&self) -> Option<Element<'_>> {
        (!self.elements.is_empty()).then_some(Element {
            tree: self,
            index: 0,
        })
    }

    /// An element begins.
    pub fn start(&mut self, tag: &StartTag<'_>) -> Result<()> {
        if self.elements.len() >= MAX_ELEMENTS {
            return Err(self.too_large());
        }
        let name = self.push(tag.name())?;
        let first = self.attributes.len();
        tag.each(|key, value| {
            if self.text.len() + key.len() + value.len() > self.limit {
                return Err(self.too_large());
            }
            let key = self.push(key)?;
            let start = self.text.len();
            resolve(value, &mut self.text)?;
            self.attributes.push((key, start..self.text.len()));
            Ok(())
        })?;
        self.open.push(self.elements.len());
        self.elements.push(Record {
            name,
            text: self.text.len()..self.text.len(),
            attributes: first..self.attributes.len(),
            end: self.elements.len() + 1,
        });
        Ok(())
    }

    /// Text inside the innermost open element.
    pub fn text(&mut self, piece: &str) -> Result<()> {
        let innermost = self.open.last().copied();
        let last = self.elements.len().checked_sub(1);
        // Between children there are only line ends.
        if innermost == last && innermost.is_some() {
            let added = self.push(piece)?;
            if let Some(record) = self.elements.last_mut() {
                record.text.end = added.end;
            }
        }
        Ok(())
    }

    /// The innermost open element ends. True if it was the outermost.
    pub fn end(&mut self) -> Result<bool> {
        let index = self.open.pop().ok_or_else(damaged)?;
        let end = self.elements.len();
        if let Some(record) = self.elements.get_mut(index) {
            record.end = end;
        }
        Ok(self.open.is_empty())
    }

    fn push(&mut self, piece: &str) -> Result<Range<usize>> {
        if self.text.len() + piece.len() > self.limit {
            return Err(self.too_large());
        }
        let start = self.text.len();
        self.text.push_str(piece);
        Ok(start..self.text.len())
    }

    fn too_large(&self) -> Error {
        Error::protocol("The server sent an answer that is too large")
    }
}

/// An element of a [`Tree`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Element<'a> {
    tree: &'a Tree,
    index: usize,
}

impl<'a> Element<'a> {
    fn record(&self) -> Option<&'a Record> {
        self.tree.elements.get(self.index)
    }

    fn slice(&self, range: Option<&Range<usize>>) -> &'a str {
        range
            .and_then(|r| self.tree.text.get(r.clone()))
            .unwrap_or_default()
    }

    /// Without the prefix.
    pub fn name(&self) -> &'a str {
        local(self.slice(self.record().map(|r| &r.name)))
    }

    /// The text of an element without children.
    pub fn text(&self) -> &'a str {
        self.slice(self.record().map(|r| &r.text))
    }

    /// The value of an attribute.
    pub fn attribute(&self, name: &str) -> Option<&'a str> {
        let range = self.record()?.attributes.clone();
        let (_, value) = self
            .tree
            .attributes
            .get(range)?
            .iter()
            .find(|(key, _)| self.slice(Some(key)) == name)?;
        Some(self.slice(Some(value)))
    }

    /// The elements directly inside this one.
    pub fn children(&self) -> impl Iterator<Item = Element<'a>> + use<'a> {
        let tree = self.tree;
        let end = self.record().map_or(0, |r| r.end);
        let mut next = self.index + 1;
        std::iter::from_fn(move || {
            if next >= end {
                return None;
            }
            let found = Element { tree, index: next };
            // Never backwards, so this ends.
            next = found.record()?.end.max(next + 1);
            Some(found)
        })
    }

    /// The first element of this name directly inside this one.
    pub fn child(&self, name: &str) -> Option<Element<'a>> {
        self.children().find(|child| child.name() == name)
    }

    /// The text of [`child`](Self::child), `None` if there is no such element.
    pub fn child_text(&self, name: &str) -> Option<&'a str> {
        self.child(name).map(|child| child.text())
    }

    /// The first element of this name anywhere inside this one, in document order.
    pub fn descendant(&self, name: &str) -> Option<Element<'a>> {
        let end = self.record()?.end;
        (self.index + 1..end)
            .map(|index| Element {
                tree: self.tree,
                index,
            })
            .find(|element| element.name() == name)
    }
}

#[cfg(test)]
impl Tree {
    /// The tree of a document at hand.
    pub fn of(document: &str, limit: usize) -> Result<Self> {
        use super::{Scanner, Token};
        let (mut scanner, mut tree) = (Scanner::new(), Self::new(limit));
        scanner.feed(document.as_bytes());
        while let Some(token) = scanner.next()? {
            match token {
                Token::Start(tag) => tree.start(&tag)?,
                Token::Text(text) => tree.text(text)?,
                Token::End | Token::EndOfDocument => {
                    tree.end()?;
                }
            }
        }
        Ok(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_elements_by_name_and_level() {
        let tree = Tree::of(
            "<m:R X='1'>\n <t:A Id='a&amp;b' ChangeKey='k'/>\n <t:B><t:A Id='inner'>text</t:A></t:B>\n <t:C>last &lt;</t:C></m:R>",
            1000,
        )
        .unwrap();
        let root = tree.root().unwrap();
        assert_eq!(
            (root.name(), root.attribute("X"), root.text()),
            ("R", Some("1"), "\n ")
        );
        let names: Vec<_> = root.children().map(|c| c.name()).collect();
        assert_eq!(names, ["A", "B", "C"]);
        let a = root.child("A").unwrap();
        assert_eq!(
            (a.attribute("Id"), a.attribute("ChangeKey")),
            (Some("a&b"), Some("k"))
        );
        assert_eq!(a.attribute("id"), None);
        assert_eq!(a.children().count(), 0);
        let inner = root.child("B").and_then(|b| b.child("A")).unwrap();
        assert_eq!(
            (inner.attribute("Id"), inner.text()),
            (Some("inner"), "text")
        );
        assert_eq!(root.child_text("C"), Some("last <"));
        assert_eq!(root.child_text("D"), None);
        assert!(
            root.descendant("B")
                .is_some_and(|b| b.descendant("A").is_some())
        );
        assert!(root.child("C").is_some_and(|c| c.descendant("A").is_none()));
    }

    #[test]
    fn has_a_limit() {
        assert!(Tree::of(&format!("<a>{}</a>", "x".repeat(999)), 1000).is_ok());
        assert!(Tree::of(&format!("<a>{}</a>", "x".repeat(1000)), 1000).is_err());
        assert!(Tree::of(&format!("<a b='{}'/>", "x".repeat(1000)), 1000).is_err());
    }
}
