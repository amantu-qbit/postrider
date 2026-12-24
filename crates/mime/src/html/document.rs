//! A cleaned document as a tree, and the way back to HTML.

use super::attrs::{AttrSet, Attributes, Purpose, write_attr};
use super::css::{self, Css, Scope};
use super::reader::{Reader, is_inline, is_void};
use super::style::{Seen, Sight, Space};
use super::token::Token;
use super::tree::{Builder, Id, Step, Tree, needs_table_content};
use super::urls;
use crate::charset::truncate_str;
use crate::text::{escape_into, is_padding};
use html5ever::LocalName;
use pr_types::MessageId;
use pr_types::api::BodyLink;
use unicode_normalization::UnicodeNormalization;
use url::Url;

/// Text kept of a link, in bytes. Of what follows, only words that show another address are kept.
const MAX_LINK_TEXT: usize = 300;
/// The same with those words.
const MAX_LINK_WORDS: usize = 8 << 10;
/// As long as there are not more words than this, they are kept however long they are. In a short
/// text, `bank.example` alone is an address.
const FEW_WORDS: usize = 10;
/// Of a longer word, the beginning is kept, and an address in the rest of it.
const MAX_WORD: usize = 500;
/// The name of a server is not longer.
const MAX_HOST: usize = 255;
/// Characters like this one turn around the text that follows them.
const BACKWARDS: char = '\u{202e}';
/// More links than this are shown but lead nowhere.
const MAX_LINKS: usize = 20_000;

/// How a document is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    Full,
    /// Without neutral colours, so that it follows the app's theme.
    Themed,
    /// For other programs. Line breaks and spaces that only `white-space` keeps are written so that
    /// they stay in those that do not know it, such as Outlook.
    Mail,
}

#[derive(Debug, Default)]
pub(crate) struct Document {
    pub tree: Tree,
    /// Element attributes by number.
    pub sets: Vec<AttrSet>,
    /// Attributes of the element that stands for `<body>`.
    pub body: AttrSet,
    pub css: Css,
    /// It was made for a white background.
    pub designed: bool,
    pub truncated: bool,
}

/// Reads and cleans one document. `scope` is the class of the element that will surround it.
pub(crate) fn read<'a>(html: &'a str, mut attributes: Attributes<'a, '_>, scope: &str) -> Document {
    let mut reader = Reader::new(html);
    let mut builder = Builder::new();
    let mut body = None;
    while let Some(token) = reader.next() {
        if attributes.base.is_none()
            && let Some(base) = &reader.base
        {
            attributes.base = urls::base(base);
        }
        match token {
            Token::Text(text) => builder.text(&text),
            Token::Start(name) => match name.as_str() {
                // A `<div>` around everything takes the place of both.
                "body" if body.is_none() => body = attributes.clean("body", reader.attrs()),
                "body" => {}
                "html" => attributes.direction(reader.attr("dir").as_deref()),
                tag => {
                    if tag == "a" {
                        // Word puts whole texts into anchors that are only names.
                        attributes.in_link = reader.attr("href").is_some();
                    }
                    let number = attributes.number(name, reader.raw_attrs(), reader.attrs());
                    if let Some(number) = number {
                        builder.start(&LocalName::from(tag), number);
                    }
                }
            },
            Token::End(name) => match name.as_str() {
                // Browsers put whatever follows them into the body.
                "body" | "html" => {}
                tag => {
                    attributes.in_link &= tag != "a";
                    builder.end(&LocalName::from(tag));
                }
            },
        }
        if builder.is_full() {
            break;
        }
    }
    let truncated = builder.is_full() || attributes.is_full();
    let tree = builder.finish().stabilise();
    let body = body
        .or_else(|| attributes.clean("body", &[]))
        .unwrap_or_default();

    let mut css = Css::default();
    if attributes.purpose == Purpose::Display {
        let Attributes {
            classes,
            id_prefix,
            pictures,
            base,
            ..
        } = &mut attributes;
        let scope = Scope {
            class: scope,
            body: "pr-body",
            id_prefix,
            used: classes,
        };
        let image = &mut |url: &str| pictures.resolve(url, base.as_ref(), false).shown();
        for sheet in &reader.sheets {
            css::sheet(sheet.css, sheet.media.as_deref(), &scope, image, &mut css);
        }
    }
    let designed = attributes.designed || css.designed || has_layout(&tree);
    Document {
        tree,
        sets: attributes.sets,
        body,
        css,
        designed,
        truncated,
    }
}

/// Several tables and pictures without any background colour are most likely a newsletter whose
/// pictures expect white paper.
fn has_layout(tree: &Tree) -> bool {
    let (mut tables, mut pictures) = (0, 0);
    for step in tree.walk(tree.root) {
        if let Step::Enter(id) = step {
            match tree.name(id) {
                "table" => tables += 1,
                "img" => pictures += 1,
                _ => {}
            }
        }
    }
    tables >= 3 && pictures >= 2
}

impl Document {
    pub(crate) fn set(&self, id: Id) -> Option<&AttrSet> {
        self.sets.get(self.tree.attrs(id)? as usize)
    }

    /// Adds attributes for elements of our own.
    pub(crate) fn add_set(&mut self, html: &str) -> u32 {
        self.sets.push(AttrSet {
            html: html.to_owned(),
            ..AttrSet::default()
        });
        u32::try_from(self.sets.len() - 1).unwrap_or(0)
    }

    /// Adds declarations to the style of an element, unless they are there.
    pub(crate) fn add_style(&mut self, id: Id, css: &str) {
        let Some(set) = self.set(id).filter(|set| !set.html.contains(css)) else {
            return;
        };
        let mut set = set.clone();
        // The style is always written last.
        let styled = set.html.strip_suffix('"');
        set.html = match styled.filter(|html| html.contains(" style=\"")) {
            Some(html) => format!("{html};{css}\""),
            None => format!("{} style=\"{css}\"", set.html),
        };
        self.sets.push(set);
        let number = u32::try_from(self.sets.len() - 1).unwrap_or(0);
        self.tree.set_attrs(id, number);
    }

    /// Appends the content as HTML. Stops at `limit` bytes and returns whether that happened.
    pub(crate) fn write(
        &self,
        out: &mut String,
        form: Form,
        mut links: Option<&mut Links>,
        limit: usize,
    ) -> bool {
        // Names, and what becomes of the white space inside.
        let mut open: Vec<(&str, Space)> = Vec::new();
        let outside = ("", self.body.marks.space.unwrap_or_default());
        // Links around the current position, usually one. A table in a link can contain others.
        let mut within = 0usize;
        let mut cut = false;
        for step in self.tree.walk(self.tree.root) {
            match step {
                Step::Enter(id) => {
                    if out.len() > limit {
                        cut = true;
                        break;
                    }
                    let (parent, space) = open.last().copied().unwrap_or(outside);
                    let Some(set) = self.set(id) else {
                        let text = self.tree.text(id).unwrap_or_default();
                        if form == Form::Mail
                            && space != Space::Joined
                            && !needs_table_content(parent)
                        {
                            write_lines(out, text, space);
                        } else {
                            escape_into(out, text);
                        }
                        if let Some(links) = &mut links {
                            links.show(text);
                        }
                        continue;
                    };
                    let name = self.tree.name(id);
                    out.push('<');
                    out.push_str(name);
                    match (&mut links, &set.link) {
                        (Some(links), _) => links.enter(out, name, set),
                        (None, Some(url)) => write_attr(out, "href", url),
                        (None, None) => {}
                    }
                    within += usize::from(set.link.is_some());
                    let themed = set.themed.as_deref().filter(|_| form == Form::Themed);
                    out.push_str(themed.unwrap_or(&set.html));
                    if within == 0 {
                        out.push_str(&set.labels);
                    }
                    out.push('>');
                    if self.tree.starts_with_newline(id) {
                        out.push('\n');
                    }
                    if !is_void(name) {
                        // Everybody knows this element.
                        let is_pre = name == "pre";
                        let says = set.marks.space.filter(|_| !is_pre);
                        let otherwise = if is_pre { Space::Joined } else { space };
                        open.push((name, says.unwrap_or(otherwise)));
                    }
                }
                Step::Leave(id) => {
                    let Some(set) = self.set(id) else { continue };
                    let name = self.tree.name(id);
                    if !is_void(name) {
                        close(out, name);
                        open.pop();
                    }
                    if let Some(links) = &mut links {
                        links.leave(name, set);
                    }
                    within -= usize::from(set.link.is_some()).min(within);
                }
            }
        }
        while let Some((name, _)) = open.pop() {
            close(out, name);
        }
        while let Some(links) = links.as_mut().filter(|links| !links.open.is_empty()) {
            links.close();
        }
        cut
    }
}

/// Text whose line breaks, and maybe spaces, are kept by a style.
fn write_lines(out: &mut String, text: &str, space: Space) {
    let mut lines = text.split('\n').peekable();
    let mut indents = false;
    while let Some(line) = lines.next() {
        // The next element can be on the last one.
        let is_complete = lines.peek().is_some();
        let mut rest = line;
        while let Some(at) = rest.find(' ').filter(|_| space == Space::Kept) {
            let (words, tail) = rest.split_at_checked(at).unwrap_or((rest, ""));
            escape_into(out, words);
            rest = tail.trim_start_matches(' ');
            let spaces = tail.len() - rest.len();
            let kept = if is_complete && rest.is_empty() {
                // Nobody sees them at the end of a line.
                0
            } else if indents && words.is_empty() {
                spaces
            } else {
                // One of them can stay, so that the line can still be wrapped there.
                spaces.saturating_sub(1)
            };
            out.extend(std::iter::repeat_n("&nbsp;", kept));
            out.extend(std::iter::repeat_n(' ', spaces - kept));
            indents = false;
        }
        escape_into(out, rest);
        if is_complete {
            out.push_str("<br>");
            indents = true;
        }
    }
}

fn close(out: &mut String, name: &str) {
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// The links of a message, numbered in order of appearance, with the text that they show.
///
/// The text is compared with where the link leads before it is opened. So whatever looks like an
/// address must not be missing, even if there is a page of text in front of it.
///
/// Style sheets are not looked up here. They can hide a part of a word, or show one again that
/// hides itself. Each of them is looked at alone, too, which is enough for `evil.example/` in
/// front of `bank.example`, but not for everything that style sheets can do.
pub(crate) struct Links {
    message_id: MessageId,
    pub list: Vec<BodyLink>,
    /// Those around the current position. A click goes to the innermost.
    open: Vec<Open>,
    /// The word being read, as far as the elements themselves let it be seen. It can go on in the
    /// next one.
    seen: String,
    /// The same with what they hide.
    all: String,
    /// Where elements with attributes start and end in `all`.
    seams: Vec<usize>,
    /// What the elements around say about whether text can be seen, for those that say something.
    around: Vec<Seen>,
    /// Something has turned text around, and that can still be so. It is read in both directions
    /// then, and [`BACKWARDS`] in the text of a link says so.
    backwards: bool,
}

struct Open {
    /// Its number, if it has one.
    number: Option<usize>,
    /// The server that it leads to.
    host: String,
    /// Words of its text so far.
    words: usize,
    /// The text says that it has to be read in both directions.
    is_marked: bool,
}

impl Links {
    pub(crate) fn new(message_id: MessageId) -> Self {
        Self {
            message_id,
            list: Vec::new(),
            open: Vec::new(),
            seen: String::new(),
            all: String::new(),
            seams: Vec::new(),
            around: Vec::new(),
            backwards: false,
        }
    }

    /// An element starts. If it is a link, its attributes are written.
    fn enter(&mut self, out: &mut String, name: &str, set: &AttrSet) {
        self.backwards |= name == "bdo";
        if set.marks.sight != Sight::default() {
            self.around.push(self.seen().and(set.marks.sight));
        }
        self.edge(name, set);
        if let Some(url) = &set.link {
            self.open(out, url);
        }
        if let Some(alt) = &set.alt {
            self.show(alt);
        }
    }

    fn leave(&mut self, name: &str, set: &AttrSet) {
        self.edge(name, set);
        if set.link.is_some() {
            self.close();
        }
        if set.marks.sight != Sight::default() {
            self.around.pop();
        }
    }

    fn seen(&self) -> Seen {
        self.around.last().copied().unwrap_or_default()
    }

    /// The start or the end of an element.
    fn edge(&mut self, name: &str, set: &AttrSet) {
        if !is_inline(name) {
            self.end_word(!self.seen().is_gone());
        } else if !set.html.is_empty() {
            self.seam();
        }
    }

    fn seam(&mut self) {
        if self.seams.last().copied().unwrap_or(0) != self.all.len() {
            self.seams.push(self.all.len());
        }
    }

    /// The frame only learns the number of the link.
    fn open(&mut self, out: &mut String, url: &str) {
        self.end_word(true);
        let n = self.list.len();
        let number = (n < MAX_LINKS).then_some(n);
        self.open.push(Open {
            number,
            host: host(url),
            words: 0,
            is_marked: false,
        });
        if number.is_none() {
            return;
        }
        out.push_str(&format!(
            " href=\"pr-link:{}/{n}\" title=\"",
            self.message_id
        ));
        escape_into(out, url);
        out.push_str("\" target=\"_blank\" rel=\"noopener noreferrer nofollow\"");
        self.list.push(BodyLink {
            url: url.to_owned(),
            text: String::new(),
        });
    }

    fn close(&mut self) {
        self.end_word(true);
        self.open.pop();
    }

    /// Adds to what the innermost link shows, without padding, which could fill it up.
    fn show(&mut self, text: &str) {
        if self.open.is_empty() {
            self.backwards |= text.contains(BACKWARDS);
            return;
        }
        let is_seen = self.seen().text();
        for c in text.chars() {
            if c.is_whitespace() || c == '\u{2800}' {
                self.end_word(is_seen);
            } else if c == BACKWARDS {
                self.backwards = true;
                self.seam();
            } else if !c.is_control() && !is_padding(c) {
                self.all.push(c);
                if is_seen {
                    self.seen.push(c);
                }
            }
        }
    }

    /// The word is complete. If something hidden divides it, it goes on for whoever reads it.
    fn end_word(&mut self, is_seen: bool) {
        if let Some(open) = self.open.last_mut()
            && let Some(link) = open.number.and_then(|n| self.list.get_mut(n))
        {
            let mut shown = "";
            if is_seen {
                shown = truncate_str(&self.seen, MAX_WORD);
                open.add(link, shown, self.backwards);
            }
            let mut look = |text: &str| {
                if text != shown
                    && let Some(other) = other_name(text, &open.host, self.backwards)
                    && !other.eq_ignore_ascii_case(shown)
                {
                    open.add(link, &other, self.backwards);
                }
            };
            if is_seen {
                look(&self.seen);
            }
            let mut start = 0;
            for end in self.seams.iter().copied().chain([self.all.len()]) {
                look(self.all.get(start..end).unwrap_or_default());
                start = end;
            }
        }
        if is_seen {
            self.seen.clear();
        }
        self.all.clear();
        self.seams.clear();
    }
}

impl Open {
    fn add(&mut self, link: &mut BodyLink, word: &str, backwards: bool) {
        let len = link.text.len();
        let mut word = word;
        let mut keep = self.words < FEW_WORDS
            || len < MAX_LINK_TEXT
            || len < MAX_LINK_WORDS && shows_other(word, &self.host, backwards);
        if !word.contains(char::is_alphanumeric) {
            // Lines and rows of dots say nothing, but they take the room of what does.
            keep = len == 0;
            word = truncate_str(word, 20);
        }
        if keep && !word.is_empty() {
            if len > 0 {
                link.text.push(' ');
            }
            if backwards && !self.is_marked {
                link.text.push(BACKWARDS);
                self.is_marked = true;
            }
            link.text.push_str(word);
            self.words += 1;
        }
    }
}

fn host(url: &str) -> String {
    let url = Url::parse(url).ok();
    let host = url.as_ref().and_then(Url::host_str).unwrap_or_default();
    host.trim_start_matches("www.").to_owned()
}

/// A word the way it looks, in small letters: `HTTPS\u{ff1a}//bank\u{3002}example` is an address, too.
fn plain(word: &str) -> String {
    if word.is_ascii() {
        return word.to_ascii_lowercase();
    }
    let same = |c| match c {
        '\u{3002}' => '.',
        '\u{2044}' | '\u{2215}' | '\u{2571}' | '\u{29f8}' => '/',
        c => c,
    };
    word.nfkc().map(same).flat_map(char::to_lowercase).collect()
}

/// Everything in a word that looks like a web address: where it starts, and its server.
fn addresses(word: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut schemes = word.match_indices("://").peekable();
    let mut names = word.match_indices("www.").peekable();
    let mut at = 0;
    std::iter::from_fn(move || {
        // Nothing starts in the name of a server.
        while schemes.next_if(|(i, _)| *i < at).is_some() {}
        while names.next_if(|(i, _)| *i < at).is_some() {}
        let scheme = schemes.peek().map(|(i, _)| {
            let before = word.get(..*i).unwrap_or_default().bytes().rev();
            let letters = before.take(5).take_while(u8::is_ascii_alphabetic);
            (i - letters.count(), i + 3)
        });
        let name = names.peek().map(|(i, _)| (*i, *i));
        let (start, host) = scheme.into_iter().chain(name).min()?;
        let rest = truncate_str(word.get(host..)?, MAX_HOST);
        let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
        at = host + end;
        Some((start, rest.get(..end)?))
    })
}

/// Whether a word contains a web address, but not one of the link's own server. Those would only
/// take the room of the others.
fn shows_other(word: &str, own: &str, backwards: bool) -> bool {
    let is_other = |word: &str| addresses(word).any(|(_, host)| is_other(host, own));
    let word = plain(word);
    is_other(&word) || backwards && is_other(&reversed(&word))
}

/// The address that a word shows, also `bank.example` alone, if it is not one of the link's own
/// server. What follows an address is its path.
fn other_name(word: &str, own: &str, backwards: bool) -> Option<String> {
    let word = plain(word);
    let back = backwards.then(|| reversed(&word));
    let ways = || [Some(&word), back.as_ref()].into_iter().flatten();
    let cut = |address: &str| truncate_str(address, MAX_WORD).to_owned();
    let mut is_address = false;
    for way in ways() {
        if let Some((start, host)) = addresses(way).next() {
            is_address = true;
            if is_other(host, own) {
                return way.get(start..).map(cut);
            }
        }
    }
    let name = |way: &String| {
        let name = way.trim_matches(|c: char| !c.is_alphanumeric());
        let end = name.find(['/', '\\', '?', '#']).unwrap_or(name.len());
        let host = name.get(..end).filter(|host| host.len() <= MAX_HOST)?;
        (host.contains('.') && is_other(host, own)).then(|| cut(name))
    };
    ways().filter(|_| !is_address).find_map(name)
}

fn reversed(word: &str) -> String {
    word.chars().rev().collect()
}

fn is_other(host: &str, own: &str) -> bool {
    let host = host.trim_start_matches("www.");
    host.starts_with(char::is_alphanumeric) && !is_below(host, own) && !is_below(own, host)
}

fn is_below(host: &str, domain: &str) -> bool {
    let rest = host.strip_suffix(domain).filter(|_| !domain.is_empty());
    rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a link to this address shows, whatever is in it.
    fn shown(url: &str, texts: &[&str]) -> String {
        let mut links = Links::new(MessageId(1));
        links.open(&mut String::new(), url);
        for text in texts {
            links.show(text);
        }
        links.close();
        links.list.remove(0).text
    }

    #[test]
    fn an_address_is_found_behind_anything() {
        let lie = "https://www.bank.example/login";
        for before in [
            "Dear customer, ".repeat(25),
            "\u{200b}".repeat(5000),
            "x".repeat(700),
            format!("{} ", "x".repeat(700)),
            format!("{} ", "\u{2500}".repeat(5000)),
            "\u{2500} ".repeat(5000),
            "https://evil.example/ ".repeat(500),
            format!("https://evil.example/{} ", "x".repeat(20_000)),
            "e.g. www www. :// x://. ".repeat(100),
        ] {
            let text = shown("https://evil.example/", &[&before, lie]);
            assert!(text.contains(lie), "{:.80}: {text}", before);
            assert!(text.len() < 9000, "{:.80}: {}", before, text.len());
            // Written from right to left, and the first thing to be seen there.
            let back = reversed(lie);
            for texts in [
                ["\u{202e}", &before, " ", &back],
                [&before, "\u{202e}", &back, ""],
                [&before, "a \u{202e} b ", &back, " c"],
            ] {
                let text = shown("https://evil.example/", &texts);
                let is_there = text.contains(&back) || text.contains(lie);
                assert!(
                    is_there && text.contains(BACKWARDS),
                    "{:.80}: {text}",
                    before
                );
                assert!(text.len() < 9000, "{:.80}: {}", before, text.len());
            }
        }
    }

    #[test]
    fn a_link_says_once_that_text_is_turned_around() {
        let text = shown("https://x.org/", &["a \u{202e}b\u{202e} c", "\u{202e} d"]);
        assert_eq!(text, "a \u{202e}b c d");
        // Also if that has happened long before it.
        let mut links = Links::new(MessageId(1));
        links.show("a \u{202e} b");
        for _ in 0..2 {
            links.open(&mut String::new(), "https://x.org/");
            links.show("c d");
            links.close();
        }
        for link in &links.list {
            assert_eq!(link.text, "\u{202e}c d");
        }
        // Without end it is still one mark.
        assert_eq!(shown("https://x.org/", &[&"\u{202e}".repeat(5000)]), "");
    }

    #[test]
    fn a_short_text_is_complete() {
        // Lines and dots do not count, or `bank.example` would be a word among many.
        for before in [
            "\u{2500}".repeat(500),
            "\u{b7} ".repeat(300),
            format!("{} \u{2192}", "\u{2500}".repeat(5)),
        ] {
            let text = shown("https://evil.example/", &[&before, " bank.example"]);
            assert!(text.ends_with(" bank.example"), "{text}");
            assert!(text.split(' ').count() == 2 && text.len() < 40, "{text}");
        }
        assert_eq!(
            shown("https://x.org/", &[" a\u{a0}", "b\u{ad}c\n", " \t d "]),
            "a bc d"
        );
        assert_eq!(shown("https://x.org/", &["\u{2192}"]), "\u{2192}");
        assert_eq!(
            shown("https://x.org/", &["a", "\u{2192}", "b \u{2192}"]),
            "a\u{2192}b"
        );
        assert_eq!(shown("https://x.org/", &["\u{200b} \u{feff}"]), "");
    }

    #[test]
    fn long_texts_are_cut() {
        let text = shown("https://x.org/", &[&"word ".repeat(100_000)]);
        assert!((300..310).contains(&text.len()), "{}", text.len());
        // A long address is not read again for each word.
        let took = crate::busy::busy(|| {
            let url = format!("https://x.org/{}", "a/".repeat(4000));
            assert!(shown(&url, &["a. "; 300_000]).len() < 310);
        });
        assert!(took.as_secs() < 3, "{took:?}");
        // Of addresses there can be more, but not without end.
        let many: String = (0..100_000)
            .map(|i| format!("https://a{i}.example/ "))
            .collect();
        let took = crate::busy::busy(|| {
            let text = shown("https://x.org/", &[&many]);
            assert!(text.len() < 9000, "{}", text.len());
        });
        assert!(took.as_secs() < 5, "{took:?}");
        // Words without an end.
        for piece in [
            "x", "www.", "://", "x.www.", "a://", ":/", "\u{ff0e}", "\u{301}", "\u{fdfa}", ".",
        ] {
            let long = piece.repeat(400_000 / piece.len());
            let took = crate::busy::busy(|| {
                let text = shown("https://x.org/", &["\u{202e}", &long, " www.y.example"]);
                assert!(text.contains("www.y.example"), "{piece}");
                assert!(text.len() < 9000, "{piece}: {}", text.len());
            });
            assert!(took.as_secs() < 5, "{piece}: {took:?}");
        }
    }

    #[test]
    fn what_hides_in_a_word_does_not_divide_it() {
        let show = |parts: &[(&str, bool)]| {
            let mut links = Links::new(MessageId(1));
            links.open(&mut String::new(), "https://evil.example/");
            for (text, is_seen) in parts {
                let sight = Sight {
                    visible: Some(*is_seen),
                    ..Sight::default()
                };
                links.seam();
                links.around.push(links.seen().and(sight));
                links.show(text);
                links.seam();
                links.around.pop();
            }
            links.close();
            links.list.remove(0).text
        };
        let long = format!("https://evil.example/{}", "x".repeat(600));
        assert_eq!(
            show(&[("your bank", true), (" ", false), (".example", true)]),
            "your bank.example"
        );
        assert_eq!(
            show(&[(&long, false), ("https://bank.example", true)]),
            "https://bank.example"
        );
        // A style sheet can show what hides, and hide what is shown.
        assert_eq!(
            show(&[("evil.example/", false), ("bank.example", false)]),
            "bank.example"
        );
        let text = show(&[(&long, true), ("https://bank.example", true)]);
        assert!(text.ends_with(" https://bank.example"), "{text}");
        let text = show(&[
            (&"x".repeat(600), true),
            ("https:", true),
            ("//bank.example", true),
        ]);
        assert!(text.contains(" https://bank.example"), "{text}");
        // Hidden words that name nobody else are not in the text, and neither are names that only
        // come from what hides next to something else.
        assert_eq!(
            show(&[("a b. evil.example", false), ("c", true), ("d", false)]),
            "c"
        );
    }

    #[test]
    fn addresses_of_others() {
        let own = host("https://news.shop.example/a?b");
        let other = |word| shows_other(word, &own, true);
        for word in [
            "https://bank.example",
            "HTTP://BANK.EXAMPLE/x",
            "(www.bank.example)",
            "WWW.bank.example",
            "https://news.shop.example.evil.example/",
            "https://notshop.example/",
            "https://bank.example@news.shop.example",
            "(https://shop.example)https://bank.example",
            "elpmaxe.knab//:sptth",
            "https\u{ff1a}//bank.example",
            "\u{ff57}\u{ff57}\u{ff57}\u{ff0e}bank.example",
            "https:\u{2215}\u{2215}bank\u{3002}example",
        ] {
            assert!(other(word), "{word}");
            assert!(other_name(word, &own, true).is_some(), "{word}");
        }
        assert!(!shows_other("elpmaxe.knab//:sptth", &own, false));
        for word in [
            "https://news.shop.example",
            "https://www.shop.example/a",
            "www.shop.example",
            "https://a.news.shop.example?x",
            "https://",
            "www.",
            "://",
            "text",
            "",
        ] {
            assert!(!other(word), "{word}");
            assert_eq!(other_name(word, &own, true), None, "{word}");
        }
        // The path of an address is not another one, and nobody has a name that long.
        for (word, name) in [
            ("bank.example", Some("bank.example")),
            ("(Bank.example/A).", Some("bank.example/a")),
            ("elpmaxe.knab", Some("elpmaxe.knab")),
            (
                "xhttps://bank.example/https://shop.example",
                Some("https://bank.example/https://shop.example"),
            ),
            ("www.shop.example/https://bank.example", None),
            ("shop.example/bank.example", None),
            ("bank", None),
        ] {
            assert_eq!(other_name(word, &own, false).as_deref(), name, "{word}");
        }
        let long = format!("{}.example", "x".repeat(300));
        assert_eq!(other_name(&long, &own, true), None);
    }
}
