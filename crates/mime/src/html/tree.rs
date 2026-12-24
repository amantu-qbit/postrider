//! The document as a tree, built with the tree construction rules of the HTML standard so that
//! nesting errors are repaired the way browsers do it.

use super::reader::is_void;
use html5ever::interface::{
    Attribute, ElemName, ElementFlags, NodeOrText, QuirksMode, Tracer, TreeSink,
};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{Tag, TagKind, Token, TokenSink};
use html5ever::tree_builder::{TreeBuilder, TreeBuilderOpts};
use html5ever::{LocalName, Namespace, QualName, local_name, ns};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};

/// Index of a node.
pub(crate) type Id = u32;
const NONE: Id = u32::MAX;

/// Nesting beyond this is flattened. Browsers do the same at 512, and would then see another tree
/// than we do. A thread of a hundred nested replies stays below.
const MAX_DEPTH: usize = 400;
/// The rest of a document with more nodes than this is dropped.
const MAX_NODES: usize = 300_000;
/// End tags of one kind beyond the start tags seen. Each can make the tree builder search
/// everything that is open.
const MAX_STRAY_ENDS: i32 = 200;

#[derive(Debug, Clone)]
pub(crate) enum Data {
    /// `attrs` is a number of the caller's choice.
    Element { name: LocalName, attrs: u32 },
    /// A range of [`Tree::text`].
    Text { start: u32, end: u32 },
}

#[derive(Debug, Clone)]
struct Node {
    parent: Id,
    prev: Id,
    next: Id,
    first: Id,
    last: Id,
    data: Data,
}

impl Node {
    const fn new(data: Data) -> Self {
        Self {
            parent: NONE,
            prev: NONE,
            next: NONE,
            first: NONE,
            last: NONE,
            data,
        }
    }
}

/// Stands in for nodes that do not exist.
static NOTHING: Node = Node::new(Data::Text { start: 0, end: 0 });

fn some(id: Id) -> Option<Id> {
    (id != NONE).then_some(id)
}

#[derive(Debug, Default, Clone)]
pub(crate) struct Tree {
    nodes: Vec<Node>,
    text: String,
    pub root: Id,
}

/// A step of a depth-first walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Enter(Id),
    Leave(Id),
}

impl Tree {
    fn node(&self, id: Id) -> &Node {
        self.nodes.get(id as usize).unwrap_or(&NOTHING)
    }

    fn edit(&mut self, id: Id, f: impl FnOnce(&mut Node)) {
        if let Some(n) = self.nodes.get_mut(id as usize) {
            f(n);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn parent(&self, id: Id) -> Option<Id> {
        some(self.node(id).parent)
    }

    pub(crate) fn first(&self, id: Id) -> Option<Id> {
        some(self.node(id).first)
    }

    pub(crate) fn next(&self, id: Id) -> Option<Id> {
        some(self.node(id).next)
    }

    pub(crate) fn prev(&self, id: Id) -> Option<Id> {
        some(self.node(id).prev)
    }

    pub(crate) fn data(&self, id: Id) -> &Data {
        &self.node(id).data
    }

    /// The element's name, empty for text.
    pub(crate) fn name(&self, id: Id) -> &str {
        match self.data(id) {
            Data::Element { name, .. } => name,
            Data::Text { .. } => "",
        }
    }

    pub(crate) fn attrs(&self, id: Id) -> Option<u32> {
        match self.data(id) {
            Data::Element { attrs, .. } => Some(*attrs),
            Data::Text { .. } => None,
        }
    }

    pub(crate) fn set_attrs(&mut self, id: Id, number: u32) {
        self.edit(id, |n| {
            if let Data::Element { attrs, .. } = &mut n.data {
                *attrs = number;
            }
        });
    }

    pub(crate) fn text(&self, id: Id) -> Option<&str> {
        match self.data(id) {
            Data::Text { start, end } => self.text.get(*start as usize..*end as usize),
            Data::Element { .. } => None,
        }
    }

    pub(crate) fn children(&self, id: Id) -> impl Iterator<Item = Id> {
        std::iter::successors(self.first(id), |id| self.next(*id))
    }

    pub(crate) fn ancestors(&self, id: Id) -> impl Iterator<Item = Id> {
        std::iter::successors(self.parent(id), |id| self.parent(*id))
    }

    /// Everything below `root`, in document order.
    pub(crate) fn walk(&self, root: Id) -> impl Iterator<Item = Step> {
        let mut next = self.first(root).map(Step::Enter);
        std::iter::from_fn(move || {
            let step = next?;
            let after = |id: Id| match (self.next(id), self.parent(id)) {
                (Some(n), _) => Some(Step::Enter(n)),
                (None, Some(p)) if p != root => Some(Step::Leave(p)),
                _ => None,
            };
            next = match step {
                Step::Enter(id) => match self.first(id) {
                    Some(child) => Some(Step::Enter(child)),
                    None => Some(Step::Leave(id)),
                },
                Step::Leave(id) => after(id),
            };
            Some(step)
        })
    }

    fn add(&mut self, data: Data) -> Id {
        let id = Id::try_from(self.nodes.len()).unwrap_or(NONE);
        self.nodes.push(Node::new(data));
        id
    }

    pub(crate) fn new_element(&mut self, name: LocalName, attrs: u32) -> Id {
        self.add(Data::Element { name, attrs })
    }

    pub(crate) fn detach(&mut self, id: Id) {
        let Node {
            parent, prev, next, ..
        } = *self.node(id);
        match some(prev) {
            Some(p) => self.edit(p, |n| n.next = next),
            None => self.edit(parent, |n| n.first = next),
        }
        match some(next) {
            Some(x) => self.edit(x, |n| n.prev = prev),
            None => self.edit(parent, |n| n.last = prev),
        }
        self.edit(id, |n| {
            n.parent = NONE;
            n.prev = NONE;
            n.next = NONE;
        });
    }

    /// Inserts a node without a parent as the last child of `parent`.
    pub(crate) fn append(&mut self, parent: Id, child: Id) {
        let last = self.node(parent).last;
        self.edit(child, |n| {
            n.parent = parent;
            n.prev = last;
        });
        match some(last) {
            Some(l) => self.edit(l, |n| n.next = child),
            None => self.edit(parent, |n| n.first = child),
        }
        self.edit(parent, |n| n.last = child);
    }

    /// Inserts a node without a parent in front of `sibling`.
    pub(crate) fn insert_before(&mut self, sibling: Id, child: Id) {
        let Node { parent, prev, .. } = *self.node(sibling);
        self.edit(child, |n| {
            n.parent = parent;
            n.prev = prev;
            n.next = sibling;
        });
        match some(prev) {
            Some(p) => self.edit(p, |n| n.next = child),
            None => self.edit(parent, |n| n.first = child),
        }
        self.edit(sibling, |n| n.prev = child);
    }

    fn move_children(&mut self, from: Id, to: Id) {
        while let Some(child) = self.first(from) {
            self.detach(child);
            self.append(to, child);
        }
    }

    /// Extends `node` if it is the text written last, else returns a new node.
    fn add_text(&mut self, node: Option<Id>, text: &str) -> Option<Id> {
        let start = u32::try_from(self.text.len()).ok()?;
        let end = start.checked_add(u32::try_from(text.len()).ok()?)?;
        self.text.push_str(text);
        if let Some(id) = node
            && let Some(Node {
                data: Data::Text { end: e, .. },
                ..
            }) = self.nodes.get_mut(id as usize)
            && *e == start
        {
            *e = end;
            return None;
        }
        Some(self.add(Data::Text { start, end }))
    }

    pub(crate) fn new_text(&mut self, text: &str) -> Option<Id> {
        self.add_text(None, text)
    }

    /// Whether a browser that reads the serialised tree gets this same tree. The rules are a
    /// little too strict, which costs a second look at a document that is fine.
    fn is_stable(&self) -> bool {
        /// What is open, and visible from the current position under the scoping rules.
        #[derive(Clone, Copy, Default)]
        struct Open {
            p: bool,
            a: bool,
            nobr: bool,
            li: bool,
            dd: bool,
        }
        let mut open = Open::default();
        let mut outer: Vec<Open> = Vec::new();
        for step in self.walk(self.root) {
            let id = match step {
                Step::Enter(id) => id,
                Step::Leave(id) => {
                    if self.attrs(id).is_some() {
                        open = outer.pop().unwrap_or_default();
                    }
                    continue;
                }
            };
            let parent = self.node(id).parent;
            let parent = if parent == self.root {
                ""
            } else {
                self.name(parent)
            };
            if let Some(text) = self.text(id) {
                if needs_table_content(parent) && !text.bytes().all(|b| b.is_ascii_whitespace()) {
                    return false;
                }
                continue;
            }
            let name = self.name(id);
            let bad = !is_allowed_in(name, parent)
                || (open.p && closes_p(name))
                || (is_heading(name) && is_heading(parent))
                || match name {
                    "a" => open.a,
                    "nobr" => open.nobr,
                    "li" => open.li,
                    "dd" | "dt" => open.dd,
                    "rp" | "rt" => matches!(parent, "dd" | "dt" | "li" | "p" | "rp" | "rt"),
                    _ => false,
                };
            if bad || outer.len() >= MAX_DEPTH {
                return false;
            }
            outer.push(open);
            match name {
                "p" => open.p = true,
                "a" => open.a = true,
                "nobr" => open.nobr = true,
                "caption" | "td" | "th" => open = Open::default(),
                "table" => {
                    open = Open {
                        a: open.a,
                        ..Open::default()
                    }
                }
                "li" => {
                    open = Open {
                        li: true,
                        dd: false,
                        ..open
                    }
                }
                "dd" | "dt" => {
                    open = Open {
                        li: false,
                        dd: true,
                        ..open
                    }
                }
                "address" | "div" => {}
                _ if is_special(name) => {
                    open = Open {
                        li: false,
                        dd: false,
                        ..open
                    }
                }
                _ => {}
            }
        }
        true
    }

    /// Makes sure that reading the serialised tree again gives the same tree.
    pub(crate) fn stabilise(mut self) -> Self {
        for _ in 0..4 {
            if self.is_stable() {
                break;
            }
            self = self.rebuild();
        }
        self
    }

    /// The tree a browser would build from the serialised form of this one.
    fn rebuild(&self) -> Self {
        let mut b = Builder::new();
        for step in self.walk(self.root) {
            match step {
                Step::Enter(id) => match self.data(id) {
                    Data::Text { .. } => b.text(self.text(id).unwrap_or_default()),
                    Data::Element { name, attrs } => {
                        b.start(name, *attrs);
                        if self.starts_with_newline(id) {
                            b.text("\n");
                        }
                    }
                },
                Step::Leave(id) => {
                    if let Data::Element { name, .. } = self.data(id)
                        && !is_void(name)
                    {
                        b.end(name);
                    }
                }
            }
        }
        b.finish()
    }

    /// A newline directly after `<pre>` is ignored by parsers and has to be written twice.
    pub(crate) fn starts_with_newline(&self, id: Id) -> bool {
        self.name(id) == "pre"
            && self
                .first(id)
                .and_then(|c| self.text(c))
                .is_some_and(|t| t.starts_with('\n'))
    }
}

fn is_heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Whether nothing but parts of a table can be in it.
pub(crate) fn needs_table_content(parent: &str) -> bool {
    matches!(
        parent,
        "table" | "tbody" | "thead" | "tfoot" | "tr" | "colgroup"
    )
}

fn is_allowed_in(name: &str, parent: &str) -> bool {
    match name {
        "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => parent == "table",
        "tr" => matches!(parent, "tbody" | "tfoot" | "thead"),
        "td" | "th" => parent == "tr",
        "col" => parent == "colgroup",
        _ => !needs_table_content(parent),
    }
}

/// Start tags that end an open paragraph.
fn closes_p(name: &str) -> bool {
    is_heading(name)
        || matches!(
            name,
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "center"
                | "dd"
                | "details"
                | "dir"
                | "div"
                | "dl"
                | "dt"
                | "figcaption"
                | "figure"
                | "footer"
                | "header"
                | "hgroup"
                | "hr"
                | "li"
                | "main"
                | "menu"
                | "nav"
                | "ol"
                | "p"
                | "pre"
                | "section"
                | "summary"
                | "table"
                | "ul"
        )
}

/// Elements that end the search for an open list item.
fn is_special(name: &str) -> bool {
    closes_p(name)
        || matches!(
            name,
            "area"
                | "br"
                | "caption"
                | "col"
                | "colgroup"
                | "img"
                | "tbody"
                | "td"
                | "tfoot"
                | "th"
                | "thead"
                | "tr"
                | "wbr"
        )
}

// ───────────────────────────── Building ─────────────────────────────

/// The owned name that the tree builder wants to see of an element.
#[derive(Debug)]
pub(crate) struct Named(Namespace, LocalName);

impl ElemName for Named {
    fn ns(&self) -> &Namespace {
        &self.0
    }
    fn local_name(&self) -> &LocalName {
        &self.1
    }
}

#[derive(Default)]
struct Sink {
    tree: RefCell<Tree>,
}

impl Sink {
    fn insert(
        &self,
        child: NodeOrText<Id>,
        previous: Option<Id>,
        place: impl FnOnce(&mut Tree, Id),
    ) {
        let mut tree = self.tree.borrow_mut();
        let id = match child {
            NodeOrText::AppendNode(id) => Some(id),
            NodeOrText::AppendText(text) => tree.add_text(previous, &text),
        };
        if let Some(id) = id {
            place(&mut tree, id);
        }
    }
}

impl TreeSink for Sink {
    type Handle = Id;
    type Output = Tree;
    type ElemName<'a> = Named;

    fn finish(self) -> Tree {
        self.tree.into_inner()
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Id {
        let mut tree = self.tree.borrow_mut();
        if tree.nodes.is_empty() {
            tree.new_element(LocalName::from(""), 0);
        }
        0
    }

    fn elem_name<'a>(&'a self, target: &'a Id) -> Named {
        match self.tree.borrow().data(*target) {
            Data::Element { name, .. } => Named(ns!(html), name.clone()),
            Data::Text { .. } => Named(ns!(), LocalName::from("")),
        }
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _: ElementFlags) -> Id {
        // The only attribute we pass in is the number of the attribute set.
        let number = attrs
            .first()
            .and_then(|a| a.value.parse().ok())
            .unwrap_or(0);
        self.tree.borrow_mut().new_element(name.local, number)
    }

    fn create_comment(&self, _: StrTendril) -> Id {
        self.tree.borrow_mut().add(Data::Text { start: 0, end: 0 })
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> Id {
        self.tree.borrow_mut().add(Data::Text { start: 0, end: 0 })
    }

    fn append(&self, parent: &Id, child: NodeOrText<Id>) {
        let last = some(self.tree.borrow().node(*parent).last);
        self.insert(child, last, |tree, id| tree.append(*parent, id));
    }

    fn append_based_on_parent_node(&self, element: &Id, prev: &Id, child: NodeOrText<Id>) {
        let has_parent = self.tree.borrow().parent(*element).is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev, child);
        }
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_template_contents(&self, target: &Id) -> Id {
        *target
    }

    fn same_node(&self, x: &Id, y: &Id) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Id, child: NodeOrText<Id>) {
        let previous = self.tree.borrow().prev(*sibling);
        self.insert(child, previous, |tree, id| tree.insert_before(*sibling, id));
    }

    fn add_attrs_if_missing(&self, _: &Id, _: Vec<Attribute>) {}

    fn remove_from_parent(&self, target: &Id) {
        self.tree.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &Id, new_parent: &Id) {
        self.tree.borrow_mut().move_children(*node, *new_parent);
    }
}

/// Counts what the tree builder keeps open.
struct Count(Cell<usize>);

impl Tracer for Count {
    type Handle = Id;
    fn trace_handle(&self, _: &Id) {
        self.0.set(self.0.get() + 1);
    }
}

/// Turns tags and text into a [`Tree`]. Only elements that the reader keeps may be passed in.
pub(crate) struct Builder {
    inner: TreeBuilder<Id, Sink>,
    /// Start tags dropped because of the depth limit. Their end tags have to go, too.
    dropped: Vec<(LocalName, u32)>,
    /// Start tags minus end tags.
    balance: Vec<(LocalName, i32)>,
    /// Tags until the depth is measured again.
    unchecked: usize,
    full: bool,
}

impl Builder {
    pub(crate) fn new() -> Self {
        let opts = TreeBuilderOpts {
            scripting_enabled: false,
            // Without this a missing doctype would mean quirks mode. The result is shown in a
            // document that has one.
            iframe_srcdoc: true,
            drop_doctype: true,
            ..TreeBuilderOpts::default()
        };
        let inner = TreeBuilder::new(Sink::default(), opts);
        let mut b = Self {
            inner,
            dropped: Vec::new(),
            balance: Vec::new(),
            unchecked: 0,
            full: false,
        };
        b.start(&local_name!("body"), 0);
        b
    }

    /// The document was longer than allowed, and its end is missing.
    pub(crate) fn is_full(&self) -> bool {
        self.full
    }

    fn feed(&mut self, token: Token) {
        self.full |= self.inner.sink.tree.borrow().len() >= MAX_NODES;
        if !self.full {
            let _ = self.inner.process_token(token, 1);
        }
    }

    /// Adds to the balance of a name and returns it.
    fn count(&mut self, name: &LocalName, n: i32) -> i32 {
        match self.balance.iter_mut().find(|(x, _)| x == name) {
            Some((_, balance)) => {
                *balance = balance.saturating_add(n);
                *balance
            }
            None => {
                self.balance.push((name.clone(), n));
                n
            }
        }
    }

    pub(crate) fn start(&mut self, name: &LocalName, attrs: u32) {
        self.count(name, 1);
        if !is_void(name) && self.is_too_deep() {
            match self.dropped.iter_mut().find(|(n, _)| n == name) {
                Some((_, count)) => *count += 1,
                None => self.dropped.push((name.clone(), 1)),
            }
            return;
        }
        let attrs = match attrs {
            0 => Vec::new(),
            n => vec![Attribute {
                name: QualName::new(None, ns!(), local_name!("id")),
                value: StrTendril::from(n.to_string()),
            }],
        };
        self.feed(tag(TagKind::StartTag, name, attrs));
    }

    fn is_too_deep(&mut self) -> bool {
        if self.unchecked > 0 {
            self.unchecked -= 1;
            return false;
        }
        let count = Count(Cell::new(0));
        self.inner.trace_handles(&count);
        let room = MAX_DEPTH.saturating_sub(count.0.get());
        // A start tag can add itself to both the open and the formatting elements.
        self.unchecked = room / 4;
        room == 0
    }

    pub(crate) fn end(&mut self, name: &LocalName) {
        if self.count(name, -1) < -MAX_STRAY_ENDS {
            return;
        }
        if let Some((_, count)) = self.dropped.iter_mut().find(|(n, c)| n == name && *c > 0) {
            *count -= 1;
            return;
        }
        self.feed(tag(TagKind::EndTag, name, Vec::new()));
    }

    pub(crate) fn text(&mut self, text: &str) {
        if !text.is_empty() {
            self.feed(Token::CharacterTokens(StrTendril::from(text)));
        }
    }

    pub(crate) fn finish(self) -> Tree {
        let _ = self.inner.process_token(Token::EOFToken, 1);
        let mut tree = self.inner.sink.finish();
        let html = tree.first(0).unwrap_or_default();
        let body = tree.children(html).find(|id| tree.name(*id) == "body");
        tree.root = body.unwrap_or(html);
        tree
    }
}

fn tag(kind: TagKind, name: &LocalName, attrs: Vec<Attribute>) -> Token {
    Token::TagToken(Tag {
        kind,
        name: name.clone(),
        self_closing: false,
        attrs,
        had_duplicate_attributes: false,
    })
}

#[cfg(test)]
mod tests {
    use super::super::reader::Reader;
    use super::super::token::Token as T;
    use super::*;

    fn build(html: &str) -> Tree {
        let mut b = Builder::new();
        let mut r = Reader::new(html);
        while let Some(t) = r.next() {
            match t {
                T::Text(t) => b.text(&t),
                T::Start(n) => b.start(&LocalName::from(n.as_str()), 0),
                T::End(n) => b.end(&LocalName::from(n.as_str())),
            }
        }
        b.finish()
    }

    fn show(tree: &Tree) -> String {
        let mut out = String::new();
        for step in tree.walk(tree.root) {
            match step {
                Step::Enter(id) => match tree.text(id) {
                    Some(t) => out += t,
                    None => out += &format!("<{}>", tree.name(id)),
                },
                Step::Leave(id) if tree.text(id).is_none() && !is_void(tree.name(id)) => {
                    out += &format!("</{}>", tree.name(id));
                }
                Step::Leave(_) => {}
            }
        }
        out
    }

    #[test]
    fn nesting_errors_are_repaired_like_in_a_browser() {
        for (html, tree) in [
            ("<p>a<p>b", "<p>a</p><p>b</p>"),
            ("<b>a<i>b</b>c</i>", "<b>a<i>b</i></b><i>c</i>"),
            (
                "<table><td>a<td>b",
                "<table><tbody><tr><td>a</td><td>b</td></tr></tbody></table>",
            ),
            (
                "<table>x<tr><td>a</table>",
                "x<table><tbody><tr><td>a</td></tr></tbody></table>",
            ),
            ("<ul><li>a<li>b</ul>", "<ul><li>a</li><li>b</li></ul>"),
            ("a</div></td></p>b", "a<p></p>b"),
            (
                "<a>x<div><a>y</a></div>",
                "<a>x</a><div><a></a><a>y</a></div>",
            ),
        ] {
            assert_eq!(show(&build(html)), tree, "{html}");
        }
    }

    #[test]
    fn trees_that_would_not_survive_a_parser_are_changed_until_they_do() {
        // Foster parenting puts the second link into the first one, which no markup can express.
        let tree = build("<a>1<table><a>2</table>3</a>");
        assert_eq!(show(&tree), "<a>1<a>2</a><table></table></a><a>3</a>");
        assert!(!tree.is_stable());
        let tree = tree.stabilise();
        assert!(tree.is_stable());
        assert_eq!(show(&tree), show(&build(&show(&tree))));
    }

    #[test]
    fn depth_is_limited_without_losing_text() {
        let n = 5000;
        let html = format!("{}x{}y", "<div>".repeat(n), "</div>".repeat(n));
        let tree = build(&html).stabilise();
        let got = show(&tree);
        assert!(
            got.matches("<div>").count() <= MAX_DEPTH,
            "{}",
            got.matches("<div>").count()
        );
        assert!(
            got.ends_with("</div>y"),
            "{}",
            got.get(got.len() - 20..).unwrap()
        );
        let html = "<b><font><div>x".repeat(3000);
        assert_eq!(show(&build(&html)).matches('x').count(), 3000);
    }

    #[test]
    fn size_is_limited() {
        let mut b = Builder::new();
        for _ in 0..MAX_NODES + 10 {
            b.start(&local_name!("br"), 0);
        }
        assert!(b.is_full());
        assert!(b.finish().len() <= MAX_NODES + 2);
    }
}
