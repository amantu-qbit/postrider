//! Finding the copy of earlier messages at the end of a reply, and folding it away.
//!
//! The rule above all others is not to hide what the sender wrote. When in doubt, nothing is
//! folded.

use super::attrs::Marks;
use super::document::Document;
use super::reader::is_inline;
use super::style::{Seen, Sight};
use super::tree::{Id, Step, Tree};
use crate::charset::truncate_str;
use crate::text::{
    attribution_lines, attribution_start, header_block, is_attribution, is_forward_marker,
    is_original_marker, is_padding,
};
use html5ever::local_name;

/// A quote above the reply is only folded if it is longer than this, in characters.
const LONG: u32 = 600;
/// What may follow a quote without the reply being one between the lines: a signature, the footer
/// of a mailing list.
const FOOTER: u32 = 300;
/// How far to look for the header of an original.
const MAX_STEPS: usize = 500;
const MAX_BYTES: usize = 4096;
/// How far to look for "On ... wrote:".
const MAX_SIBLINGS: usize = 40;

/// Class of the elements around what is folded. Nothing in a message can have it.
pub(super) const FOLDED: &str = "pr-quote";

/// Where a node is.
#[derive(Clone, Copy, Default)]
struct Place {
    /// How much visible content comes before its start and before its end.
    start: u32,
    end: u32,
    /// Numbers of the steps that enter and leave it.
    enter: u32,
    leave: u32,
}

/// Where visible content is.
struct Content {
    places: Vec<Place>,
    total: u32,
}

impl Content {
    fn new(doc: &Document) -> Self {
        let tree = &doc.tree;
        let mut places = vec![Place::default(); tree.len()];
        let mut total = 0u32;
        // What the elements around say about whether something can be seen, each with what those
        // around it say. Most say nothing and are not in here.
        let mut around: Vec<Seen> = Vec::new();
        for (step, number) in tree.walk(tree.root).zip(0u32..) {
            let (Step::Enter(id) | Step::Leave(id)) = step;
            let says = doc.set(id).map(|s| s.marks.sight).unwrap_or_default();
            let place = places.get_mut(id as usize);
            if matches!(step, Step::Leave(_)) {
                if let Some(place) = place {
                    (place.end, place.leave) = (total, number);
                }
                if says != Sight::default() {
                    around.pop();
                }
                continue;
            }
            if let Some(place) = place {
                (place.start, place.enter) = (total, number);
            }
            if says != Sight::default() {
                around.push(around.last().copied().unwrap_or_default().and(says));
            }
            let seen = around.last().copied().unwrap_or_default();
            let n = match tree.text(id) {
                Some(text) if seen.text() => {
                    let visible = |c: &char| !c.is_whitespace() && !is_padding(*c);
                    text.chars().filter(visible).count()
                }
                None if seen.pictures() => usize::from(tree.name(id) == "img"),
                _ => 0,
            };
            total = total.saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
        }
        Self { places, total }
    }

    fn place(&self, id: Id) -> Place {
        self.places.get(id as usize).copied().unwrap_or_default()
    }

    fn before(&self, id: Id) -> u32 {
        self.place(id).start
    }

    fn until(&self, id: Id) -> u32 {
        self.place(id).end
    }

    fn inside(&self, id: Id) -> u32 {
        self.until(id).saturating_sub(self.before(id))
    }
}

/// Siblings that contain an earlier message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Range {
    first: Id,
    last: Id,
    /// Everything that follows in the document belongs to it, too.
    tail: bool,
}

struct Finder<'a> {
    doc: &'a Document,
    tree: &'a Tree,
    content: Content,
}

/// Folds quoted history into `<details class="pr-quote">`. `forwarded`: the subject says that the
/// message was passed on, so the original is what it is about.
pub(crate) fn fold(doc: &mut Document, forwarded: bool) {
    let finder = Finder {
        doc,
        tree: &doc.tree,
        content: Content::new(doc),
    };
    let ranges = finder.ranges(forwarded);
    if ranges.is_empty() {
        return;
    }
    for range in ranges {
        wrap(doc, range);
    }
    // What has moved may not fit in its new place.
    doc.tree = std::mem::take(&mut doc.tree).stabilise();
}

fn wrap(doc: &mut Document, range: Range) {
    let details = doc.add_set(&format!(" class=\"{FOLDED}\""));
    let summary = doc.add_set(" title=\"Show trimmed content\"");
    let tree = &mut doc.tree;
    // What has to follow the range is decided before anything moves.
    let mut moved = vec![range.first];
    while let Some(next) = moved
        .last()
        .filter(|id| **id != range.last)
        .and_then(|id| tree.next(*id))
    {
        moved.push(next);
    }
    if range.tail {
        for ancestor in tree.ancestors(range.first).take_while(|a| *a != tree.root) {
            moved.extend(std::iter::successors(tree.next(ancestor), |id| {
                tree.next(*id)
            }));
        }
    }
    let details = tree.new_element(local_name!("details"), details);
    let summary = tree.new_element(local_name!("summary"), summary);
    tree.insert_before(range.first, details);
    tree.append(details, summary);
    if let Some(dots) = tree.new_text("•••") {
        tree.append(summary, dots);
    }
    for id in moved {
        tree.detach(id);
        tree.append(details, id);
    }
}

impl Finder<'_> {
    fn marks(&self, id: Id) -> Marks {
        self.doc.set(id).map(|s| s.marks).unwrap_or_default()
    }

    /// What to fold, if anything.
    fn ranges(&self, forwarded: bool) -> Vec<Range> {
        let found = self.find();
        let Some(first) = found.first() else {
            return Vec::new();
        };
        if found.iter().any(|r| r.tail && forwarded) {
            return Vec::new();
        }
        let before = self.content.before(first.first);
        let mut end = before;
        let mut quoted = 0u32;
        for range in &found {
            let start = self.content.before(range.first);
            if start > end {
                // Somebody wrote between the quotes.
                return Vec::new();
            }
            end = self.end_of(range);
            quoted = quoted.saturating_add(end.saturating_sub(start));
        }
        let after = self.content.total.saturating_sub(end);
        let fold = match (before, after) {
            (0, 0) => false,
            (_, 0) => true,
            (0, _) => quoted >= LONG,
            _ => after <= FOOTER && quoted >= FOOTER,
        };
        if fold { found } else { Vec::new() }
    }

    /// How much visible content there is until the end of a range.
    fn end_of(&self, range: &Range) -> u32 {
        if range.tail {
            self.content.total
        } else {
            self.content.until(range.last)
        }
    }

    fn find(&self) -> Vec<Range> {
        let mut found: Vec<Range> = Vec::new();
        let mut inside: Option<Id> = None;
        for step in self.tree.walk(self.tree.root) {
            let id = match step {
                Step::Enter(id) if inside.is_none() => id,
                Step::Leave(id) if inside == Some(id) => {
                    inside = None;
                    continue;
                }
                _ => continue,
            };
            if let Some(range) = self.tail(id) {
                if !self.add(&mut found, range) {
                    return Vec::new();
                }
                break;
            }
            let marks = self.marks(id);
            let is_quote = if self.tree.name(id) == "blockquote" {
                marks.quote || self.attribution_before(id).is_some()
            } else {
                marks.quote && !self.has_own_text(id)
            };
            if !is_quote || self.content.inside(id) == 0 {
                continue;
            }
            let Some(range) = self.widen(id) else {
                return Vec::new();
            };
            if self.is_forward(range.first) || !self.add(&mut found, range) {
                // The original is what this message is about.
                return Vec::new();
            }
            inside = Some(id);
        }
        found
    }

    /// Adds a range that was found behind the others. Those that have nothing between them become
    /// one: an iPhone puts the line that says who wrote it into a quote of its own. Returns whether
    /// all of them can still be moved, each as a whole.
    fn add(&self, found: &mut Vec<Range>, range: Range) -> bool {
        let steps = |r: &Range| {
            (
                self.content.place(r.first).enter,
                self.content.place(r.last).leave,
            )
        };
        let mut range = range;
        while let Some(last) = found.last().copied() {
            let ((enter, leave), (last_enter, last_leave)) = (steps(&range), steps(&last));
            if enter <= last_enter && last_leave <= leave {
                // It contains the other one.
                found.pop();
                continue;
            }
            let is_next = self.end_of(&last) >= self.content.before(range.first);
            let are_siblings = self.tree.parent(range.first) == self.tree.parent(last.first);
            if is_next && are_siblings && leave >= last_leave {
                if last_enter < enter {
                    range.first = last.first;
                }
                found.pop();
                continue;
            }
            if is_next && range.tail && self.can_take_rest(last.first) {
                // It starts in the last element of the other one, behind what can be seen there.
                range.first = last.first;
                range.last = self.last_sibling(last.first);
                found.pop();
                continue;
            }
            if last_leave >= enter {
                return false;
            }
            break;
        }
        found.push(range);
        true
    }

    /// Whether somebody wrote between the quotes in this container, as Google lets them do.
    fn has_own_text(&self, container: Id) -> bool {
        let mut quoted = 0;
        let mut quotes = 0;
        let mut inside: Option<Id> = None;
        for step in self.tree.walk(container) {
            match step {
                Step::Enter(id) if inside.is_none() => {
                    let is_quote = self.tree.name(id) == "blockquote";
                    if is_quote || self.marks(id).attribution {
                        quotes += usize::from(is_quote);
                        quoted += self.content.inside(id);
                        inside = Some(id);
                    }
                }
                Step::Leave(id) if inside == Some(id) => inside = None,
                _ => {}
            }
        }
        let rest = self.content.inside(container).saturating_sub(quoted);
        // Without a quote inside, the container itself is the quote. A line of introduction that
        // nobody marked is no reply either.
        quotes > 0 && rest > 0 && !(quotes == 1 && self.starts_with_attribution(container, rest))
    }

    /// Whether the only text outside the quotes is "On ... wrote:".
    fn starts_with_attribution(&self, container: Id, rest: u32) -> bool {
        let lines = self.full_lines(container, false);
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        (1..=lines.len().min(4)).any(|n| {
            let start = lines.get(..n).unwrap_or_default();
            let visible = |c: &char| !c.is_whitespace() && !is_padding(*c);
            let len = start.iter().flat_map(|l| l.chars()).filter(visible).count();
            attribution_lines(start) == n && u32::try_from(len).is_ok_and(|len| len == rest)
        })
    }

    /// The range that starts here if this is where Outlook and others put the original: under a
    /// line, with its header, and without any end.
    fn tail(&self, id: Id) -> Option<Range> {
        let marks = self.marks(id);
        let is_start = match self.tree.text(id) {
            Some(t) => {
                let t = t.trim_start();
                t.starts_with("--") && is_original_marker(t.lines().next().unwrap_or_default())
            }
            None if marks.separator => true,
            None if self.tree.name(id) == "hr" => self.has_header(self.tree.next(id)?, true),
            None => marks.ruled && self.has_header(id, false),
        };
        if !is_start || self.content.total == self.content.before(id) {
            return None;
        }
        let mut first = id;
        while let Some(parent) = self.tree.parent(first).filter(|p| *p != self.tree.root) {
            if self.content.before(parent) != self.content.before(first) {
                break;
            }
            first = parent;
        }
        self.can_take_rest(first).then(|| Range {
            first,
            last: self.last_sibling(first),
            tail: true,
        })
    }

    /// Whether everything from this node on can move into one place. That does not work out of a
    /// table.
    fn can_take_rest(&self, first: Id) -> bool {
        let mut ancestors = self.tree.ancestors(first);
        self.can_hold(first) && !ancestors.any(|a| self.tree.name(a) == "table")
    }

    fn last_sibling(&self, id: Id) -> Id {
        std::iter::successors(Some(id), |id| self.tree.next(*id))
            .last()
            .unwrap_or(id)
    }

    fn has_header(&self, from: Id, and_siblings: bool) -> bool {
        let lines = self.full_lines(from, and_siblings);
        header_block(lines.iter().map(String::as_str)).is_some()
    }

    /// Whether a line at the start of the quote or right above it says "Forwarded message".
    fn is_forward(&self, first: Id) -> bool {
        let previous = std::iter::successors(self.tree.prev(first), |id| self.tree.prev(*id))
            .take(MAX_SIBLINGS)
            .find(|id| self.content.inside(*id) > 0);
        let above = previous.map(|id| self.full_lines(id, false));
        let above = above.unwrap_or_default();
        let inside = self.full_lines(first, true);
        above
            .last()
            .into_iter()
            .chain(inside.iter().take(3))
            .any(|l| is_forward_marker(l))
    }

    /// The largest range around a quote that has no other content, including the line that says
    /// who wrote it. `None` if there is no place for a `<details>`.
    fn widen(&self, quote: Id) -> Option<Range> {
        let mut range = Range {
            first: quote,
            last: quote,
            tail: false,
        };
        let mut introduced = false;
        let mut best = None;
        loop {
            if !introduced && let Some(first) = self.attribution_before(range.first) {
                range.first = first;
                introduced = true;
            }
            if self.can_hold(range.first) {
                best = Some(range);
            }
            let Some(parent) = self
                .tree
                .parent(range.first)
                .filter(|p| *p != self.tree.root)
            else {
                break;
            };
            if self.content.before(parent) != self.content.before(range.first)
                || self.content.until(parent) != self.content.until(range.last)
            {
                break;
            }
            range = Range {
                first: parent,
                last: parent,
                tail: false,
            };
        }
        best
    }

    /// Whether a `<details>` can stand in front of this node without a parser moving it elsewhere.
    fn can_hold(&self, id: Id) -> bool {
        let Some(parent) = self.tree.parent(id) else {
            return false;
        };
        let is_part = matches!(
            self.tree.name(parent),
            "colgroup"
                | "dl"
                | "ol"
                | "ruby"
                | "summary"
                | "table"
                | "tbody"
                | "tfoot"
                | "thead"
                | "tr"
                | "ul"
        );
        if is_part {
            return false;
        }
        for a in std::iter::once(parent).chain(self.tree.ancestors(parent)) {
            match self.tree.name(a) {
                "a" | "p" => return false,
                "caption" | "td" | "th" => return true,
                _ => {}
            }
        }
        true
    }

    /// The node where the line "On ... wrote:" directly above starts.
    fn attribution_before(&self, quote: Id) -> Option<Id> {
        // The lines above, the last one first, each with the nodes in it, also the last one first.
        let mut lines: Vec<Vec<Piece>> = vec![Vec::new()];
        let mut len = 0;
        let previous = std::iter::successors(self.tree.prev(quote), |id| self.tree.prev(*id));
        for id in previous.take(MAX_SIBLINGS) {
            let name = self.tree.name(id);
            let is_empty = lines
                .last()
                .is_none_or(|line| line.iter().all(Piece::is_blank));
            let is_first = is_empty && lines.len() == 1;
            if name == "br" {
                if is_first {
                    continue;
                }
                if is_empty || lines.len() > 3 {
                    // What is above an empty line does not belong to it.
                    break;
                }
                lines.push(Vec::new());
                continue;
            }
            if self.content.inside(id) == 0 {
                continue;
            }
            if self.marks(id).attribution {
                if is_first {
                    return Some(id);
                }
                break;
            }
            let text = self.tree.text(id);
            if text.is_none() && !is_inline(name) {
                // A block is a line of its own, and only counts if nothing came after it. Nothing
                // but the attribution may be in it.
                let lines = self.lines(id, false);
                let lines = lines.iter().map(String::as_str);
                let lines: Vec<&str> = lines.skip_while(|l| l.trim().is_empty()).collect();
                let all = !lines.is_empty() && attribution_lines(&lines) == lines.len();
                if is_first {
                    return all.then_some(id);
                }
                break;
            }
            let inside = match text {
                // Text from a plain-text message brings its own line breaks.
                Some(t) if t.contains('\n') => return None,
                Some(t) => vec![t.to_owned()],
                None => self.lines(id, false),
            };
            let start = inside.iter().position(|l| !l.trim().is_empty());
            for (i, text) in inside.into_iter().enumerate().rev() {
                len += text.len();
                let is_start = Some(i) == start;
                if let Some(line) = lines.last_mut() {
                    line.push(Piece { id, text, is_start });
                }
                if i > 0 {
                    lines.push(Vec::new());
                }
            }
            if len > 700 {
                return None;
            }
        }
        start_of_attribution(&lines)
    }

    /// The first lines of text in this node and, if asked for, in those that follow it. Some can be
    /// empty, also the last one, after a line break.
    fn lines(&self, from: Id, and_siblings: bool) -> Vec<String> {
        let siblings = std::iter::successors(Some(from), |id| {
            self.tree.next(*id).filter(|_| and_siblings)
        });
        let steps = siblings.flat_map(|id| {
            let edge = |step| std::iter::once(step);
            edge(Step::Enter(id))
                .chain(self.tree.walk(id))
                .chain(edge(Step::Leave(id)))
        });
        let mut lines = Vec::new();
        let mut line = String::new();
        let mut is_after_break = false;
        let mut room = MAX_BYTES;
        for step in steps.take(MAX_STEPS) {
            let (Step::Enter(id) | Step::Leave(id)) = step;
            let is_enter = step == Step::Enter(id);
            let name = self.tree.name(id);
            if let Some(text) = self.tree.text(id) {
                if is_enter {
                    let text = truncate_str(text, room);
                    room -= text.len();
                    line.push_str(&text.replace(['\n', '\r'], " "));
                }
            } else if name == "br" {
                if is_enter {
                    lines.push(std::mem::take(&mut line));
                    is_after_break = true;
                }
            } else if !is_inline(name) {
                if !line.trim().is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                is_after_break = false;
            }
            if room == 0 || lines.len() > 20 {
                break;
            }
        }
        if is_after_break || !line.trim().is_empty() {
            lines.push(line);
        }
        lines
    }

    /// Only those that are not empty.
    fn full_lines(&self, from: Id, and_siblings: bool) -> Vec<String> {
        let mut lines = self.lines(from, and_siblings);
        lines.retain(|l| !l.trim().is_empty());
        lines
    }
}

/// Text of one node in one line.
struct Piece {
    id: Id,
    text: String,
    /// The node starts here.
    is_start: bool,
}

impl Piece {
    fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// The node where the attribution starts that these lines end with. The last line comes first, and
/// so does the last piece of each. `None` if there is no attribution, or if what the sender wrote
/// cannot be told apart from it.
fn start_of_attribution(pieces: &[Vec<Piece>]) -> Option<Id> {
    let line = |pieces: &Vec<Piece>| pieces.iter().rev().map(|p| p.text.as_str()).collect();
    let lines: Vec<String> = pieces.iter().rev().map(line).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let start_of = |piece: &Piece| piece.is_start.then_some(piece.id);
    let n = attribution_lines(&lines);
    if n > 0 {
        let mut line = pieces.get(n - 1)?.iter().rev();
        return line.find(|p| !p.is_blank()).and_then(start_of);
    }
    // "<b>Yes.</b> On ... wrote:". What the sender wrote stays where it is.
    for (n, first) in pieces.iter().enumerate().take(3) {
        let text = lines
            .get(lines.len() - 1 - n..)
            .unwrap_or_default()
            .join(" ");
        let Some(start) = attribution_start(&text) else {
            continue;
        };
        if !text.get(start..).is_some_and(is_attribution) {
            continue;
        }
        let mut at = 0;
        for piece in first.iter().rev() {
            let gap = text.get(at..start);
            if !piece.is_blank() && gap.is_some_and(|gap| gap.trim().is_empty()) {
                return start_of(piece);
            }
            at += piece.text.len();
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::attrs::{Attributes, Purpose};
    use super::super::document::{Form, read};
    use super::super::urls::Pictures;
    use super::*;
    use pr_types::MessageId;

    fn document(html: &str) -> Document {
        let mut pictures = Pictures::new(MessageId(1), "app://r", &[], None);
        let attributes = Attributes::new(Purpose::Display, &mut pictures, "m-".into());
        read(html, attributes, "m")
    }

    /// The folded message with `[...]` around what is hidden, as text.
    fn fold_text(html: &str, forwarded: bool) -> String {
        let mut doc = document(html);
        fold(&mut doc, forwarded);
        let mut out = String::new();
        doc.write(&mut out, Form::Full, None, usize::MAX);
        let stable = doc.tree.clone().stabilise();
        let mut again = String::new();
        Document {
            tree: stable,
            ..doc
        }
        .write(&mut again, Form::Full, None, usize::MAX);
        assert_eq!(out, again, "{html}");
        let mut text = String::new();
        let mut depth = Vec::new();
        for part in out.split_inclusive('>') {
            let (t, tag) = part.split_once('<').unwrap_or((part, ""));
            text += t;
            if tag.starts_with("details") {
                depth.push(tag.contains("pr-quote"));
                text += if tag.contains("pr-quote") { "[" } else { "" };
            } else if tag == "/details>" && depth.pop() == Some(true) {
                text += "]";
            }
        }
        text.replace("•••", "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn folded(html: &str) -> String {
        fold_text(html, false)
    }

    const GOOGLE: &str = r#"<div class="gmail_quote"><div dir="ltr" class="gmail_attr">On Tue, Jul 1, 2003 at 10:52 AM Ann &lt;<a href="mailto:a@x.org">a@x.org</a>&gt; wrote:<br></div><blockquote class="gmail_quote" style="margin:0"><div>Old</div></blockquote></div>"#;
    const GOOGLE_TEXT: &str = "[On Tue, Jul 1, 2003 at 10:52 AM Ann &lt;a@x.org&gt; wrote:Old]";

    #[test]
    fn google() {
        assert_eq!(
            folded(&format!("<div dir=ltr>New</div><br>{GOOGLE}")),
            format!("New{GOOGLE_TEXT}")
        );
        // The container is all there is in the wrapper.
        assert_eq!(
            folded(&format!("<div>New</div><div><div>{GOOGLE}</div><br></div>")),
            format!("New{GOOGLE_TEXT}")
        );
    }

    #[test]
    fn folding_keeps_the_tree_that_a_browser_would_build() {
        // An open <nobr> goes on in the next item, and the quote took its place in the tree.
        let html = "<nobr>Mine<dd>a<div id=divRplyFwdMsg>From: a@x.org</div><dd><nobr>Old";
        assert!(folded(html).starts_with("Mine"));
        assert!(folded(&format!("<p>{html}<p>b")).starts_with("Mine"));
    }

    #[test]
    fn thunderbird_apple_and_yahoo() {
        for quote in [
            r#"<div class="moz-cite-prefix">On 01.07.2003 10:52, Ann wrote:<br></div><blockquote type="cite" cite="mid:x">Old</blockquote>"#,
            r#"<div><br><blockquote type="cite"><div>On 1 Jul 2003, at 10:52, Ann &lt;a@x.org&gt; wrote:</div><br class="Apple-interchange-newline"><div>Old</div></blockquote></div>"#,
            r#"<div id="yahoo_quoted_1" class="yahoo_quoted"><div>On Tuesday, July 1, 2003 at 10:52, Ann wrote:</div><div>Old</div></div>"#,
            r#"<div class="protonmail_quote">On 1 Jul 2003 10:52, Ann wrote:<br><blockquote class="protonmail_quote" type="cite">Old</blockquote></div>"#,
            "On 1 Jul 2003 10:52, <b>Ann</b> wrote:<br><blockquote>Old</blockquote>",
            "<p>Am 1. Juli 2003 um 10:52 schrieb Ann:</p>\n<blockquote>Old</blockquote>",
        ] {
            let text = folded(&format!("<p>New</p>{quote}"));
            assert!(
                text.starts_with("New[") && text.ends_with("Old]"),
                "{quote}\n{text}"
            );
            assert!(text.contains("[On") || text.contains("[Am"), "{text}");
        }
    }

    #[test]
    fn outlook() {
        let header = "<b>From:</b> Ann &lt;a@x.org&gt;<br><b>Sent:</b> Tuesday, July 1, 2003 10:52 AM<br><b>To:</b> Bob<br><b>Subject:</b> Hi";
        for original in [
            format!(
                "<div><div style='border:none;border-top:solid #E1E1E1 1.0pt;padding:3.0pt 0in 0in 0in'><p class=MsoNormal>{header}</p></div></div><p>Old</p><p>Older</p>"
            ),
            format!(
                "<div id=appendonsend></div><hr style='display:inline-block;width:98%'><div id=divRplyFwdMsg dir=ltr><font>{header}</font><div>&nbsp;</div></div><div>Old</div><div>Older</div>"
            ),
            format!("<hr><div>{header}</div><div>Old</div><div>Older</div>"),
            format!(
                "<div>-----Original Message-----<br>{header}</div><div>Old</div><div>Older</div>"
            ),
        ] {
            let html = format!(
                "<html><body><div class=WordSection1><p>New</p>{original}</div></body></html>"
            );
            let text = folded(&html);
            assert!(
                text.starts_with("New[") && text.ends_with("OldOlder]"),
                "{html}\n{text}"
            );
            // The original is not always in the same place as its header.
            let html = format!(
                "<div><p>New</p><div>{}</div></div><p>End</p>",
                original.replace("<p>Older", "</div></div><p>Older")
            );
            let text = folded(&html);
            assert!(
                text.starts_with("New[")
                    && text.ends_with("Older End]") | text.ends_with("OlderEnd]"),
                "{html}\n{text}"
            );
            assert!(!fold_text(&html, true).contains('['), "forwarded");
        }
        assert_eq!(
            folded(&format!("<p>New</p><hr><p>Rest</p>{}", "x")),
            "NewRestx"
        );
    }

    #[test]
    fn what_the_sender_wrote_stays_visible() {
        for html in [
            // Between the lines.
            r#"<p>Hi</p><blockquote type="cite">One?</blockquote><p>Yes.</p><blockquote type="cite">Two?</blockquote><p>No.</p>"#.to_owned(),
            r#"<div class="gmail_quote"><div class="gmail_attr">On 1 Jul 2003 10:52, Ann wrote:</div><blockquote class="gmail_quote">One?</blockquote><div>Yes.</div><blockquote class="gmail_quote">Two?</blockquote></div>"#.to_owned(),
            // A short quote above the answer.
            r#"<blockquote type="cite">One?</blockquote><p>Yes.</p>"#.to_owned(),
            // Nothing of their own.
            GOOGLE.to_owned(),
            format!("<div>&nbsp;<br>\u{200b}</div>{GOOGLE}"),
            // Quoting is what the message is about.
            "<p>As he wrote:</p><blockquote>To be or not to be</blockquote>".to_owned(),
            "<p>Text</p><blockquote>Indented</blockquote>".to_owned(),
            // Forwarded.
            r#"<p>FYI</p><div class="gmail_quote"><div class="gmail_attr">---------- Forwarded message ---------<br>From: Ann</div><br>Old</div>"#.to_owned(),
            "<div>FYI</div><div>Begin forwarded message:</div><br><blockquote type=cite><div>From: Ann</div>Old</blockquote>".to_owned(),
            format!("<p>Text</p>{GOOGLE}<p>{}</p>", "Long answer. ".repeat(40)),
        ] {
            let text = folded(&html);
            assert!(!text.contains('['), "{html}\n{text}");
        }
    }

    #[test]
    fn long_quotes_above_and_footers_below() {
        let long = format!(
            "<blockquote type=cite>{}</blockquote>",
            "Old text. ".repeat(100)
        );
        assert!(folded(&format!("{long}<p>New</p>")).starts_with("[Old"));
        let text = folded(&format!("<p>New</p>{long}<p>-- <br>Bob</p>"));
        assert!(
            text.starts_with("New[Old") && text.ends_with("]-- Bob"),
            "{text}"
        );
        assert!(
            folded("<p>New</p><blockquote type=cite>Old</blockquote><p>More</p>")
                .ends_with("OldMore")
        );
    }

    #[test]
    fn places_where_folding_would_break_the_layout() {
        // A paragraph cannot contain a block, so parsers move it out.
        let html =
            "<p>New<br>On 1 Jul 2003 10:52, Ann wrote:</p><blockquote type=cite>Old</blockquote>";
        assert_eq!(folded(html), "NewOn 1 Jul 2003 10:52, Ann wrote:[Old]");
        let table = format!("<table><tr><td>New</td></tr><tr><td>{GOOGLE}</td></tr></table>");
        assert_eq!(folded(&table), format!("New{GOOGLE_TEXT}"));
        let list = "<ul><li>New</li><blockquote type=cite>Old</blockquote></ul>";
        assert_eq!(folded(list), "NewOld");
        let table = "<table><tr><td>New<div id=divRplyFwdMsg>x</div>Old</td></tr></table>";
        assert_eq!(folded(table), "NewxOld");
    }

    #[test]
    fn quotes_that_belong_together() {
        let cite = |inside: &str| format!("<blockquote type=\"cite\">{inside}</blockquote>");
        let said = "On Nov 3, 2026, at 5:45\u{202f}PM, Ann &lt;a@x.org&gt; wrote:<br><br>";
        for html in [
            // An iPhone, in three versions.
            format!(
                "<div dir=\"ltr\">New</div><div dir=\"ltr\"><br>{}</div>{}",
                cite(said),
                cite("<div dir=\"ltr\">Old</div>")
            ),
            format!("New<div><br>{}{}</div>", cite(said), cite("Old")),
            format!("New<div>{}</div><div>{}</div>", cite(said), cite("Old")),
            // A picture without words, and an original behind a quote.
            format!("New{}{}", cite("<img src=x>"), cite("Old")),
            format!(
                "New<div>{}<div id=appendonsend></div></div><p>Old</p>",
                cite("Older")
            ),
            format!(
                "New<div>{}</div><div id=appendonsend></div>Old",
                cite("Older")
            ),
        ] {
            let text = folded(&html);
            assert!(text.starts_with("New["), "{html}\n{text}");
            assert!(text.ends_with("Old]"), "{html}\n{text}");
            assert_eq!(
                text.replace("][", "").matches('[').count(),
                1,
                "{html}\n{text}"
            );
        }
        // Not if there is something in between.
        for html in [
            format!(
                "New{}<p>Yes.</p><div id=appendonsend></div>Old",
                cite("Older")
            ),
            format!(
                "New<div>{}<p>Yes.</p></div><hr><div>From: a@x.org<br>To: b@x.org</div>Old",
                cite("Older")
            ),
        ] {
            let text = folded(&html);
            assert!(
                text.find("Yes.") < text.find('[') || !text.contains('['),
                "{html}\n{text}"
            );
        }
    }

    #[test]
    fn names_that_others_have_changed() {
        let mail = |class: &str| {
            folded(&format!(
                "<div>New</div><div class=\"{class}\"><div>On Tuesday Ann wrote something</div><div>Old</div></div>"
            ))
        };
        let wanted = "New[On Tuesday Ann wrote somethingOld]";
        for class in [
            "yahoo_quoted",
            "ydp1a2b3c4dyahoo_quoted",
            "x_x_yahoo_quoted",
        ] {
            assert_eq!(mail(class), wanted, "{class}");
        }
        assert!(!mail("my_yahoo_quoted").contains('['));
        let outlook = "<p>New</p><div id=\"x_x_divRplyFwdMsg\">From: Ann</div><p>Old</p>";
        assert_eq!(folded(outlook), "New[From: AnnOld]");
    }

    #[test]
    fn small_type_can_be_read() {
        let mail = |style: &str| {
            folded(&format!(
                "<p>Hi</p><div><p style=\"{style}\">Answer</p><blockquote type=\"cite\">Old</blockquote></div>"
            ))
        };
        for style in [
            "font-size:9px",
            "font-size:0.9em",
            "font-size:.8em",
            "font-size:0.875rem",
        ] {
            assert_eq!(mail(style), "HiAnswer[Old]", "{style}");
        }
        // What nobody sees is no answer.
        for style in [
            "font-size:0",
            "font:0/0 a",
            "display:none",
            "visibility:hidden",
        ] {
            assert_eq!(mail(style), "Hi[AnswerOld]", "{style}");
        }
        // Newsletters set the size to nothing outside and to something inside.
        let html = format!(
            "<div style=\"font-size:0\"><p style=\"font-size:14px\">New</p>{}</div>",
            GOOGLE.replace("<div>Old", "<div style=\"font-size:14px\">Old")
        );
        assert!(folded(&html).starts_with("New["), "{}", folded(&html));
        let html = "<div style=\"visibility:hidden\">x<b style=\"visibility:visible\">Yes</b><blockquote type=cite style=\"visibility:visible\">Old</blockquote></div>";
        assert_eq!(folded(html), "xYes[Old]");
        let html = "<div style=\"font-size:0\"><font size=2>Yes</font><blockquote type=cite style=\"font-size:1rem\">Old</blockquote></div>";
        assert_eq!(folded(html), "Yes[Old]");
    }

    #[test]
    fn words_in_front_of_the_attribution_stay() {
        let said = "On 1 Jul 2003 10:52, Ann wrote:";
        let quote = "<blockquote>Old</blockquote>";
        for (html, wanted) in [
            (
                format!("<b>Yes.</b> {said}<br>{quote}"),
                format!("Yes. [{said}Old]"),
            ),
            (
                format!("<b>Yes</b> <i>{said}</i>{quote}"),
                format!("Yes [{said}Old]"),
            ),
            (
                format!("Hi<br><b>Yes, on Friday</b> {said}<br>{quote}"),
                format!("HiYes, on Friday [{said}Old]"),
            ),
            // The same in several lines.
            (
                format!("12 of them<br>On 1 Jul 2003 at 10:52<br>Ann wrote:<br>{quote}"),
                "12 of them[On 1 Jul 2003 at 10:52Ann wrote:Old]".into(),
            ),
            (
                format!("<span>See you at 10:30<br></span>Ann &lt;a@x.org&gt; wrote:{quote}"),
                "See you at 10:30[Ann &lt;a@x.org&gt; wrote:Old]".into(),
            ),
            (
                format!("<div>Call 555-1234</div>{said}<br>{quote}"),
                format!("Call 555-1234[{said}Old]"),
            ),
            // In one piece it cannot be divided.
            (
                format!("<span>Call 555-1234<br>{said}</span>{quote}"),
                format!("Call 555-1234{said}Old"),
            ),
            (
                format!("<div>Call 555-1234<br>{said}</div>{quote}"),
                format!("Call 555-1234{said}Old"),
            ),
            (
                format!("My address: b@x.org<br><br>Ann wrote:<br>{quote}"),
                "My address: b@x.orgAnn wrote:Old".into(),
            ),
            (format!("Yes. {said}<br>{quote}"), format!("Yes. {said}Old")),
            (
                format!(
                    "<div>Yes. {said}</div>{}",
                    quote.replace(">Old", " type=cite>Old")
                ),
                format!("Yes. {said}[Old]"),
            ),
            // The name of the writer can be bold, too.
            (
                format!("New<br>On 1 Jul 2003 10:52, <b>Ann</b> wrote:<br>{quote}"),
                format!("New[{said}Old]"),
            ),
            (
                format!("New<br>--{said}<br>{quote}"),
                format!("New[--{said}Old]"),
            ),
        ] {
            assert_eq!(folded(&html).replace("[ ", " ["), wanted, "{html}");
        }
        // Between two of them.
        let html = format!("New<div class=gmail_attr>{said}</div><b>Yes</b> {said}<br>{quote}");
        assert_eq!(folded(&html), format!("New{said}Yes[ {said}Old]"));
    }

    /// Random messages in which `NEWn` is what the sender wrote.
    #[test]
    fn nothing_new_is_ever_folded() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut random = move |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % n as u64).unwrap()
        };
        let (mut some, mut words) = (0, 0);
        let rounds = if cfg!(debug_assertions) {
            6_000
        } else {
            100_000
        };
        for _ in 0..rounds {
            let mut open: Vec<&str> = Vec::new();
            let mut html = String::new();
            let kinds = [
                "On 1 Jul 2003 10:52, Ann &lt;a@x.org&gt; wrote:",
                "On Tuesday, July 1, 2003 at 10:52 AM<br>Ann &lt;a@x.org&gt; wrote:",
                "<i>Ann</i> &lt;a@x.org&gt; wrote:",
            ];
            let said = kinds[random(kinds.len())];
            // In front of the others, on the same line, nothing tells what the sender wrote.
            let dated = kinds[random(2)];
            // Behind this mark there is no end to the original.
            let mut old = false;
            for _ in 0..1 + random(9) {
                let mut word = |new: bool| {
                    words += 1;
                    let more = ["", "", " 555-1234", " b@x.org", " in 2026"][words % 5];
                    format!("{}{words}{more}", if new { "NEW" } else { "OLD" })
                };
                let piece = match random(18) {
                    0 | 1 => format!("<p>{}</p>", word(!old)),
                    2 => format!("<div><div>{}</div><br></div>", word(!old)),
                    3 => format!("{}<br>", word(!old)),
                    4 => format!(
                        "<b>{}</b> {dated}<br><blockquote>{}</blockquote>",
                        word(!old),
                        word(false)
                    ),
                    5 | 6 => format!("<blockquote type=cite>{}</blockquote>", word(false)),
                    7 => format!("{said}<br><blockquote>{}</blockquote>", word(false)),
                    8 => format!("<div class=gmail_attr>{said}</div>"),
                    9 => format!("<blockquote type=cite>{said}<br><br></blockquote>"),
                    10 => format!(
                        "<div class=gmail_quote><div class=gmail_attr>{said}</div><blockquote class=gmail_quote>{}</blockquote>{}</div>",
                        word(false),
                        if random(3) == 0 {
                            word(!old)
                        } else {
                            String::new()
                        }
                    ),
                    11 => format!(
                        "<blockquote type=cite>{}</blockquote>",
                        "<img src=x>".repeat(random(3))
                    ),
                    12 => format!(
                        "<blockquote type=cite>{}</blockquote>",
                        "Old text. ".repeat(70)
                    ),
                    13 => format!("<div style=\"font-size:0\">{}</div>", word(false)),
                    14 => "<div><br></div>&nbsp;".into(),
                    15 if random(3) == 0 => {
                        old = true;
                        let marks = [
                            "<div id=divRplyFwdMsg></div>",
                            "<hr><div>From: Ann<br>Sent: 1 Jul 2003<br>To: Bob</div>",
                            "<div style=\"border-top:1px solid\">From: Ann<br>Sent: 1 Jul 2003<br>To: Bob</div>",
                            "<div>-----Original Message-----</div>",
                        ];
                        marks[random(marks.len())].into()
                    }
                    16 if !open.is_empty() => format!("</{}>", open.pop().unwrap()),
                    _ => {
                        let tags = ["div", "div", "center", "span", "p", "td", "li", "b"];
                        let tag = tags[random(tags.len())];
                        let around = match tag {
                            "td" => "<table><tr>",
                            "li" => "<ul>",
                            _ => "",
                        };
                        open.push(tag);
                        format!("{around}<{tag}>")
                    }
                };
                html.push_str(&piece);
            }
            let text = folded(&html);
            let mut inside = 0;
            for part in text.split_inclusive(['[', ']']) {
                assert!(inside == 0 || !part.contains("NEW"), "{html}\n{text}");
                inside += usize::from(part.ends_with('['));
                inside -= usize::from(part.ends_with(']'));
            }
            some += usize::from(text.contains('['));
            // Nothing is lost, and everything stays in its order.
            let mut before = String::new();
            document(&html).write(&mut before, Form::Full, None, usize::MAX);
            let before: String = before
                .split_inclusive('>')
                .filter_map(|part| part.split('<').next())
                .collect();
            let words = |text: &str| -> String {
                let text = text.chars().filter(|c| !matches!(c, '[' | ']'));
                text.filter(|c| !c.is_whitespace()).collect()
            };
            assert_eq!(words(&text), words(&before), "{html}");
        }
        assert!(some > rounds / 10, "{some}");
    }

    #[test]
    fn many_quotes_are_cheap() {
        for html in [
            "x<hr>".repeat(40_000),
            "x<br>".repeat(20_000) + &"<blockquote>y</blockquote>".repeat(20_000),
            "<blockquote type=cite>".repeat(50_000) + "x",
            "<div style='border-top:1px solid'>From: x</div>".repeat(20_000),
            "<div class=gmail_quote>x".repeat(20_000),
            "<div class=gmail_quote><blockquote>a</blockquote>x</div>".repeat(20_000),
            "<div><blockquote type=cite>y</blockquote></div>".repeat(20_000),
            "<i style='font-size:0'>".repeat(400)
                + &"<b style='font-size:1px'>x</b>".repeat(50_000),
        ] {
            let took = crate::busy::busy(|| drop(folded(&html)));
            assert!(took.as_secs() < 8, "{took:?}");
        }
    }
}
