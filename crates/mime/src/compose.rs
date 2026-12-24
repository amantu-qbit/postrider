//! HTML that is being written: drafts, quotes, signatures, templates, and what goes out.

use crate::headers::field::clean_line;
use crate::html::attrs::{Attributes, Purpose, Resolve};
use crate::html::document::{Document, Form, read};
use crate::html::tree::{Id, Tree};
use crate::html::urls::{self, ImageKey, Links, Picture, Pictures};
use crate::parse::{PART_SEPARATOR, is_web_image};
use crate::text::{QUOTE_STYLE, escape, text_to_html};
use html5ever::local_name;
use jiff::tz::TimeZone;
use pr_types::api::DraftAttachment;
use pr_types::{Address, DraftId, MessageId, RemotePart, Timestamp};
use std::borrow::Cow;
use url::Url;

/// Longest result, in bytes. Pictures can be part of it.
const MAX_OUTPUT: usize = 96 << 20;
/// Different pictures in one message. Each becomes a part of its own.
const MAX_PICTURES: usize = 1000;

/// For the block quote around the original in a reply. If something in there could stick out, it
/// could cover what the user has written with other words, or the line at the side that says whose
/// words they are. What is too wide for the window can be scrolled.
const QUOTE_LIMITS: &str = "overflow-x:auto;overflow-y:hidden";
/// The same for a forwarded original, which has no line at its side. Phones show a wide message
/// smaller, but not if it could be scrolled instead. The padding keeps margins inside. Programs that
/// do not know `clip` go by what is in front of it.
const FORWARD_LIMITS: &str = "padding:1px 0;overflow-y:hidden;overflow-y:clip";

/// What HTML that is being written may refer to. Everything else is removed from it.
#[derive(Clone, Copy, Default)]
pub struct ComposeContext<'a> {
    /// Prefix of the addresses under which the app serves pictures, without a trailing slash.
    pub resource_base: &'a str,
    /// The draft and its attachments. Pictures in the text are `cid:<content_id>`.
    pub draft_id: Option<DraftId>,
    /// Files of the draft. Those with a `content_id` can be shown in its text.
    pub attachments: &'a [DraftAttachment],
    /// The message being answered or forwarded, with its parts.
    pub related: Option<(MessageId, &'a [RemotePart])>,
    /// Set if pictures from the web may be shown in the composer. The recipient gets their
    /// original addresses either way.
    pub images: Option<ImageKey<'a>>,
    /// The original was encrypted: pictures from the web are removed from it for good, because
    /// their addresses could carry its text away (EFAIL).
    pub encrypted: bool,
}

/// Cleans HTML for the composer, which is part of the app's own page. For everything on its way
/// there or to the database: drafts, quotes, signatures, templates, pasted text.
///
/// Applying it to its own result changes nothing.
pub fn clean_html(html: &str, context: &ComposeContext<'_>) -> String {
    let mut pictures = Written::new(context, Purpose::Editor);
    clean(html, Purpose::Editor, &mut pictures)
}

/// HTML ready to be sent, and the pictures it needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutgoingHtml {
    /// For [`Content::html`](crate::Content::html).
    pub html: String,
    /// To be attached as inline parts, in this order.
    pub pictures: Vec<InlinePicture>,
}

/// A picture that the text refers to as `cid:<content_id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlinePicture {
    /// What the HTML calls it, without `cid:`.
    pub content_id: String,
    /// Where to get it.
    pub source: PictureSource,
}

/// Where a picture in the text comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PictureSource {
    /// A part of the message being answered or forwarded.
    Part {
        /// That message.
        message_id: MessageId,
        /// Its section number, for [`part_bytes`](crate::part_bytes).
        part: String,
    },
    /// An attachment of the draft, by its id.
    Attachment(String),
    /// Was part of the HTML itself, as a signature may have it.
    Data {
        /// A picture format, which the first bytes confirm.
        mime: String,
        /// The decoded picture.
        bytes: Vec<u8>,
    },
}

/// Cleans what goes out: what the user wrote, followed by the quoted original. Addresses that
/// only mean something inside the app are replaced, and line breaks that only a style keeps become
/// elements, because Outlook does not know that style.
pub fn outgoing_html(
    html: &str,
    quote: Option<&str>,
    context: &ComposeContext<'_>,
) -> OutgoingHtml {
    let mut pictures = Written::new(context, Purpose::Wire);
    let mut out = clean(html, Purpose::Wire, &mut pictures);
    if let Some(quote) = quote.filter(|q| !q.trim().is_empty()) {
        out.push_str("<br>");
        out.push_str(&clean(quote, Purpose::Wire, &mut pictures));
    }
    OutgoingHtml {
        html: out,
        pictures: pictures.used,
    }
}

fn clean(html: &str, purpose: Purpose, pictures: &mut Written<'_>) -> String {
    let document = read(html, Attributes::new(purpose, pictures, String::new()), "");
    let form = match purpose {
        Purpose::Wire => Form::Mail,
        _ => Form::Full,
    };
    write(&document, form)
}

fn write(document: &Document, form: Form) -> String {
    let mut out = String::new();
    // Colours and margins of `<body>`, if there are any.
    let body = &document.body.html;
    if !body.is_empty() {
        out.push_str("<div");
        out.push_str(body);
        out.push('>');
    }
    document.write(&mut out, form, None, MAX_OUTPUT);
    if !body.is_empty() {
        out.push_str("</div>");
    }
    out
}

/// Pictures in what is being written.
struct Written<'a> {
    context: &'a ComposeContext<'a>,
    purpose: Purpose,
    used: Vec<InlinePicture>,
    /// How many names have been tried for pictures that had none.
    names: usize,
}

impl<'a> Written<'a> {
    fn new(context: &'a ComposeContext<'a>, purpose: Purpose) -> Self {
        Self {
            context,
            purpose,
            used: Vec::new(),
            names: 0,
        }
    }

    /// Refers to a picture that goes along, attaching it if that has not happened yet.
    fn attach(&mut self, source: PictureSource, content_id: Option<&str>) -> Picture {
        if let Some(known) = self.used.iter().find(|p| p.source == source) {
            return Picture::Show(format!("cid:{}", known.content_id));
        }
        if self.used.len() >= MAX_PICTURES {
            return Picture::Missing;
        }
        let content_id = match content_id {
            Some(id) if !self.is_used(id) => id.to_owned(),
            _ => self.new_name(),
        };
        let url = format!("cid:{content_id}");
        self.used.push(InlinePicture { content_id, source });
        Picture::Show(url)
    }

    fn is_used(&self, id: &str) -> bool {
        self.used.iter().any(|p| p.content_id == id)
    }

    /// A name that nothing else in the message has. That includes the files of the draft: one that
    /// was read back from a server has pictures with names from here.
    fn new_name(&mut self) -> String {
        loop {
            self.names += 1;
            let id = format!("image{}@inline", self.names);
            let mut files = self.context.attachments.iter();
            let is_free = files.all(|a| a.content_id.as_deref() != Some(&id));
            if is_free && !self.is_used(&id) {
                return id;
            }
        }
    }

    fn attachment(&mut self, found: impl Fn(&DraftAttachment) -> bool) -> Picture {
        let found = self.context.attachments.iter().find(|a| found(a));
        let Some((a, content_id)) = found.and_then(|a| Some((a, a.content_id.as_deref()?))) else {
            return Picture::Missing;
        };
        // It ends up in a header and in an attribute.
        if !content_id
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"<>\"'()%".contains(&b))
        {
            return Picture::Missing;
        }
        match self.purpose {
            Purpose::Wire => self.attach(PictureSource::Attachment(a.id.clone()), Some(content_id)),
            _ => Picture::Show(format!("cid:{content_id}")),
        }
    }

    /// An address under the resource base.
    fn own(&mut self, path: &str, invisible: bool) -> Picture {
        if let Some(original) = urls::original_image(path) {
            return self.remote(&original, None, invisible);
        }
        if let Some((message_id, part)) = urls::parse_part_path(path) {
            let related = self.context.related.filter(|(id, _)| *id == message_id);
            let parts = related.map_or(&[][..], |(_, parts)| parts);
            if !parts.iter().any(|p| p.id == part && is_shown(p)) {
                return Picture::Missing;
            }
            if self.purpose == Purpose::Wire {
                return self.attach(PictureSource::Part { message_id, part }, None);
            }
            return Picture::Show(urls::part_url(
                self.context.resource_base,
                message_id,
                &part,
            ));
        }
        let draft = self.context.draft_id.map(|id| format!("/draft/{id}/"));
        match draft.and_then(|prefix| path.strip_prefix(&prefix)) {
            Some(id) => self.attachment(|a| a.id == id),
            None => Picture::Missing,
        }
    }

    fn remote(&mut self, src: &str, base: Option<&Url>, invisible: bool) -> Picture {
        let c = self.context;
        let Some((url, tracker)) = urls::remote(src, base, invisible) else {
            return Picture::Missing;
        };
        if tracker {
            return Picture::Tracker;
        }
        if c.encrypted {
            return Picture::Missing;
        }
        if self.purpose == Purpose::Wire {
            return Picture::Show(url);
        }
        // Pictures in a signature belong to no message.
        let id = c.related.map_or(MessageId(0), |(id, _)| id);
        match c.images.and_then(|k| k.sign(c.resource_base, id, &url)) {
            Some(shown) => Picture::Proxied {
                shown,
                original: url,
            },
            None => Picture::Blocked(url),
        }
    }
}

/// The message that is answered or forwarded.
#[derive(Clone, Copy)]
pub struct Original<'a> {
    /// Its author, named in both replies and forwarded messages.
    pub from: &'a Address,
    /// Only shown in forwarded messages, like `cc` and `subject`.
    pub to: &'a [Address],
    /// See `to`.
    pub cc: &'a [Address],
    /// Shown in the time zone of this computer.
    pub date: Timestamp,
    /// See `to`.
    pub subject: &'a str,
    /// From [`Body`](crate::Body). Used if there is no HTML.
    pub text: Option<&'a str>,
    /// From [`Body`](crate::Body), not cleaned yet.
    pub html: Option<&'a str>,
}

/// The original for a reply: "On ... wrote:" and a block quote. `context.related` has to be the
/// original, so that its pictures are found.
pub fn quote_reply(original: &Original<'_>, context: &ComposeContext<'_>) -> String {
    let date = long_date(original.date, &TimeZone::system());
    let who = person(original.from);
    let content = original_content(original, context);
    format!(
        "<div class=\"gmail_quote\"><div dir=\"ltr\" class=\"gmail_attr\">On {date} {who} wrote:<br></div>\
         <blockquote class=\"gmail_quote\" style=\"{QUOTE_STYLE};{QUOTE_LIMITS}\">{content}</blockquote></div>"
    )
}

/// The original for a forward: its most important header fields and its content.
pub fn quote_forward(original: &Original<'_>, context: &ComposeContext<'_>) -> String {
    let date = long_date(original.date, &TimeZone::system());
    let people = |list: &[Address]| list.iter().map(person).collect::<Vec<_>>().join(", ");
    let mut header = format!(
        "---------- Forwarded message ---------<br>From: {}<br>Date: {date}<br>Subject: {}<br>To: {}<br>",
        person(original.from),
        escape(&clean_line(original.subject)),
        people(original.to)
    );
    if !original.cc.is_empty() {
        header.push_str(&format!("Cc: {}<br>", people(original.cc)));
    }
    let content = original_content(original, context);
    format!(
        "<div class=\"gmail_quote\"><div dir=\"ltr\" class=\"gmail_attr\">{header}</div><br>\
         <div style=\"{FORWARD_LIMITS}\">{content}</div></div>"
    )
}

/// `Tue, Jul 1, 2003 at 10:52 AM`
fn long_date(date: Timestamp, zone: &TimeZone) -> String {
    let time = jiff::Timestamp::from_second(date)
        .unwrap_or_default()
        .to_zoned_datetime(zone.clone());
    time.strftime("%a, %b %-d, %Y at %-I:%M %p").to_string()
}

/// `Name &lt;<a href="mailto:...">address</a>&gt;`
fn person(address: &Address) -> String {
    let email = escape(&clean_line(&address.email));
    let link = match urls::link(&format!("mailto:{}", address.email), None, Links::Received) {
        Some(url) => format!("<a href=\"{}\">{email}</a>", escape(&url)),
        None => email,
    };
    match &address.name {
        Some(name) => format!("{} &lt;{link}&gt;", escape(&clean_line(name))),
        None => link,
    }
}

fn original_content(original: &Original<'_>, context: &ComposeContext<'_>) -> String {
    let html = match (original.html, original.text) {
        (Some(html), _) => Cow::Borrowed(html),
        (None, Some(text)) => Cow::Owned(text_to_html(text)),
        (None, None) => return String::new(),
    };
    let (id, parts) = context.related.unwrap_or((MessageId(0), &[]));
    let mut pictures = Received {
        pictures: Pictures::new(id, context.resource_base, parts, None),
        written: Written::new(context, Purpose::Editor),
    };
    let mut out = String::new();
    for piece in html.split(PART_SEPARATOR) {
        let attributes = Attributes::new(Purpose::Editor, &mut pictures, String::new());
        out.push_str(&write(&read(piece, attributes, ""), Form::Full));
    }
    out
}

/// Pictures in the original, whose `cid:` addresses refer to its own parts.
struct Received<'a> {
    pictures: Pictures<'a>,
    written: Written<'a>,
}

impl Resolve for Received<'_> {
    fn resolve(&mut self, src: &str, base: Option<&Url>, invisible: bool) -> Picture {
        match self.pictures.resolve(src, base, invisible) {
            Picture::Blocked(url) => self.written.remote(&url, None, invisible),
            other => other,
        }
    }
}

/// Takes a draft apart that was read back from a server: what the user wrote, and the quoted
/// original if it is still at the end. Both are cleaned.
pub fn split_draft(html: &str, context: &ComposeContext<'_>) -> (String, Option<String>) {
    let mut pictures = Written::new(context, Purpose::Editor);
    let attributes = Attributes::new(Purpose::Editor, &mut pictures, String::new());
    let mut document = read(html, attributes, "");
    let tree = &document.tree;
    let last = tree
        .children(tree.root)
        .filter(|id| !is_blank(tree, *id))
        .last();
    let quote = last.filter(|id| {
        tree.name(*id) == "div"
            && document
                .set(*id)
                .is_some_and(|s| s.html.contains("gmail_quote"))
    });
    let quote = quote.map(|id| {
        let tree = &mut document.tree;
        let own = tree.root;
        // The line break that `outgoing_html` puts in between.
        if let Some(br) = tree.prev(id).filter(|p| tree.name(*p) == "br") {
            tree.detach(br);
        }
        tree.detach(id);
        tree.root = tree.new_element(local_name!("div"), 0);
        tree.append(tree.root, id);
        // Another program may have quoted it, without any limits.
        document.add_style(id, FORWARD_LIMITS);
        let mut out = String::new();
        document.write(&mut out, Form::Full, None, MAX_OUTPUT);
        document.tree.root = own;
        out
    });
    // The name under which signatures travel. It cannot occur in text, where quotes are escaped.
    let own =
        write(&document, Form::Full).replace("class=\"gmail_signature\"", "class=\"pr-signature\"");
    (own, quote)
}

fn is_blank(tree: &Tree, id: Id) -> bool {
    tree.text(id).is_some_and(|t| t.trim().is_empty())
}

/// Like the renderer, which also shows pictures that only say so by their name.
fn is_shown(part: &RemotePart) -> bool {
    is_web_image(&part.mime) || (part.mime == "application/octet-stream" && part.name.is_some())
}

impl Resolve for Written<'_> {
    fn resolve(&mut self, src: &str, base: Option<&Url>, invisible: bool) -> Picture {
        let src = src.trim();
        let context = self.context;
        if let Some(id) = src.strip_prefix("cid:") {
            return self.attachment(|a| a.content_id.as_deref() == Some(id));
        }
        let own = src
            .strip_prefix(context.resource_base)
            .filter(|p| p.starts_with('/'));
        if let Some(path) = own.filter(|_| !context.resource_base.is_empty()) {
            return self.own(path, invisible);
        }
        if src
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
        {
            let Some(url) = urls::data(src) else {
                return Picture::Missing;
            };
            if self.purpose != Purpose::Wire {
                return Picture::Show(url.into_owned());
            }
            return match urls::decode_data(&url) {
                Some((mime, bytes)) => self.attach(PictureSource::Data { mime, bytes }, None),
                None => Picture::Missing,
            };
        }
        self.remote(src, base, invisible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{PartRole, TransferEncoding};

    const BASE: &str = "app://localhost";

    fn part(id: &str, mime: &str, cid: &str) -> RemotePart {
        RemotePart {
            id: id.into(),
            mime: mime.into(),
            charset: None,
            encoding: TransferEncoding::Base64,
            name: None,
            size: 1,
            content_id: Some(cid.into()),
            role: PartRole::Inline,
            in_text: false,
            in_html: false,
        }
    }

    fn attachment(id: &str, content_id: Option<&str>) -> DraftAttachment {
        DraftAttachment {
            id: id.into(),
            name: "a.png".into(),
            mime: "image/png".into(),
            size: 1,
            content_id: content_id.map(str::to_owned),
            preview_url: None,
            was_encrypted: false,
        }
    }

    fn with_context<T>(f: impl FnOnce(&ComposeContext<'_>) -> T) -> T {
        let parts = [
            part("2", "image/png", "logo@x"),
            part("3", "text/html", "page@x"),
        ];
        let attachments = [attachment("a1", Some("pic1@draft")), attachment("a2", None)];
        f(&ComposeContext {
            resource_base: BASE,
            draft_id: Some(DraftId(5)),
            attachments: &attachments,
            related: Some((MessageId(7), &parts)),
            images: None,
            encrypted: false,
        })
    }
    fn editor(html: &str) -> String {
        with_context(|c| {
            let once = clean_html(html, c);
            assert_eq!(clean_html(&once, c), once, "{html}");
            once
        })
    }
    fn wire(html: &str) -> OutgoingHtml {
        with_context(|c| outgoing_html(html, None, c))
    }

    #[test]
    fn what_people_write_survives() {
        for html in [
            "<div>Hi <b>Bob</b>,</div><div><br></div><div>see <a href=\"https://x.org/\">x</a> or call <a href=\"tel:+123\">+123</a></div>",
            "<ul><li>a</li><li>b</li></ul><font face=\"Arial\" color=\"#ff0000\" size=\"5\">c</font>",
            "<div class=\"pr-signature\">-- <br>Ann</div>",
            "<div style=\"color:black;background-color:white\">pasted</div>",
            "<table border=\"1\"><tbody><tr><td>x</td></tr></tbody></table><p align=\"center\">y</p>",
        ] {
            assert_eq!(editor(html), html);
        }
    }

    #[test]
    fn nothing_dangerous_gets_into_the_page_of_the_app() {
        for (html, want) in [
            ("<img src=x onerror=alert(1)>", "<img>"),
            (
                "<style>*{display:none}</style><p class=\"menu open\" id=app>x",
                "<p>x</p>",
            ),
            (
                "<div style=\"position:fixed;inset:0;color:red\">x</div>",
                "<div style=\"color:red\">x</div>",
            ),
            (
                "<a href=\"javascript:alert(1)\" target=_top>x</a>",
                "<a>x</a>",
            ),
            (
                "<form action=//evil.example><input><button>x</button></form>",
                "x",
            ),
            (
                "<body style=\"margin:0\" onload=x>y",
                "<div style=\"margin:0\">y</div>",
            ),
        ] {
            assert_eq!(editor(html), want, "{html}");
        }
    }

    #[test]
    fn copied_links_lead_where_they_did() {
        let html = "<a href=\"pr-link:7/3\" title=\"https://x.org/a\" target=\"_blank\">x</a>";
        assert_eq!(editor(html), "<a href=\"https://x.org/a\">x</a>");
    }

    #[test]
    fn pictures_in_a_draft() {
        for (src, want) in [
            ("cid:pic1@draft", Some("cid:pic1@draft")),
            ("app://localhost/draft/5/a1", Some("cid:pic1@draft")),
            ("app://localhost/part/7/2", Some("app://localhost/part/7/2")),
            (
                "data:image/png;base64,AAAA",
                Some("data:image/png;base64,AAAA"),
            ),
            // Somebody else's.
            ("app://localhost/draft/6/a1", None),
            ("app://localhost/part/8/2", None),
            // No picture, or not placed in the text.
            ("app://localhost/part/7/3", None),
            ("app://localhost/draft/5/a2", None),
            ("app://localhost/part/7/2/../../8/2", None),
            ("cid:other", None),
            ("file:///etc/passwd", None),
        ] {
            let got = editor(&format!("<img src=\"{src}\">"));
            let want = want.map_or("<img>".to_owned(), |w| format!("<img src=\"{w}\">"));
            assert_eq!(got, want, "{src}");
        }
    }

    #[test]
    fn pictures_from_the_web_are_not_loaded_but_sent() {
        let html = "<img src=\"https://x.org/a.png\" alt=\"A\">";
        let blocked = editor(html);
        assert_eq!(
            blocked,
            "<img data-src=\"https://x.org/a.png\" alt=\"A\" class=\"pr-blocked\">"
        );
        assert_eq!(wire(&blocked).html, html);
        with_context(|c| {
            let c = ComposeContext {
                images: Some(ImageKey(b"key")),
                ..*c
            };
            let shown = clean_html(&blocked, &c);
            assert!(
                shown.starts_with("<img src=\"app://localhost/img/7/"),
                "{shown}"
            );
            assert_eq!(clean_html(&shown, &c), shown);
            assert_eq!(outgoing_html(&shown, None, &c).html, html);
            // Pasted from a message on the screen, which only has our address.
            let src = shown.split('"').nth(1).unwrap();
            assert_eq!(
                outgoing_html(&format!("<img src=\"{src}\">"), None, &c).html,
                "<img src=\"https://x.org/a.png\">"
            );
            let secret = ComposeContext {
                encrypted: true,
                ..c
            };
            assert_eq!(clean_html(&shown, &secret), "<img alt=\"A\">");
            assert_eq!(outgoing_html(&shown, None, &secret).html, "<img alt=\"A\">");
        });
        assert_eq!(
            wire("x<img src=\"https://x.org/open.gif\" width=1 height=1>").html,
            "x"
        );
    }

    #[test]
    fn sending_turns_local_pictures_into_parts() {
        let out = with_context(|c| {
            outgoing_html(
                "<img src=\"cid:pic1@draft\"><img src=\"app://localhost/draft/5/a1\"><img src=\"data:image/png;base64,aGk\">",
                Some(
                    "<div class=\"gmail_quote\"><img src=\"app://localhost/part/7/2\"><img src=\"app://localhost/part/8/2\"></div>",
                ),
                c,
            )
        });
        assert_eq!(
            out.html,
            "<img src=\"cid:pic1@draft\"><img src=\"cid:pic1@draft\"><img src=\"cid:image1@inline\"><br>\
             <div class=\"gmail_quote\"><img src=\"cid:image2@inline\"><img></div>"
        );
        let sources: Vec<_> = out.pictures.into_iter().map(|p| p.source).collect();
        assert_eq!(
            sources,
            [
                PictureSource::Attachment("a1".into()),
                PictureSource::Data {
                    mime: "image/png".into(),
                    bytes: b"hi".to_vec()
                },
                PictureSource::Part {
                    message_id: MessageId(7),
                    part: "2".into()
                },
            ]
        );
    }

    #[test]
    fn names_of_our_own_do_not_go_out() {
        let html = wire("<div class=\"pr-signature x\">Ann</div><details class=\"pr-quote\" open><summary>s</summary></details>").html;
        assert_eq!(
            html,
            "<div class=\"gmail_signature\">Ann</div><details open=\"\"><summary>s</summary></details>"
        );
    }

    fn original<'a>(
        from: &'a Address,
        text: Option<&'a str>,
        html: Option<&'a str>,
    ) -> Original<'a> {
        Original {
            from,
            to: &[],
            cc: &[],
            date: 1_057_049_557,
            subject: "A & B",
            text,
            html,
        }
    }

    #[test]
    fn line_breaks_are_elements_in_what_goes_out() {
        let sent = |html: &str| with_context(|c| outgoing_html(html, None, c).html);
        let inside = |html: &str| format!("<div style=\"white-space:pre-wrap\">{html}</div>e\n  f");
        for (html, want) in [
            (
                "a \n\n  b  c d \n x",
                "a <br><br>&nbsp;&nbsp;b&nbsp; c d <br>&nbsp;x",
            ),
            (
                "<b>a</b> b \n   <i>  c</i>\n",
                "<b>a</b> b <br>&nbsp;&nbsp;&nbsp;<i>&nbsp; c</i><br>",
            ),
            // Every program knows this element, and nothing else can be between parts of a table.
            ("<pre>a\n  b</pre>", "<pre>a\n  b</pre>"),
            (
                "<table>\n<tbody>\n<tr>\n<td>a\nb</td></tr></tbody></table>",
                "<table>\n<tbody>\n<tr>\n<td>a<br>b</td></tr></tbody></table>",
            ),
            (
                "<p style=\"white-space:pre-line\">a\n  b</p>",
                "<p style=\"white-space:pre-line\">a<br>  b</p>",
            ),
            (
                "<p style=\"white-space:nowrap\">a\n  b</p>c\nd",
                "<p style=\"white-space:nowrap\">a\n  b</p>c<br>d",
            ),
        ] {
            let (html, want) = (inside(html), inside(want));
            assert_eq!(sent(&html), want);
            assert_eq!(sent(&want), want);
            // In the composer the style is enough.
            assert_eq!(with_context(|c| clean_html(&html, c)), html);
        }
        assert_eq!(sent("a\nb  c"), "a\nb  c");
        assert_eq!(
            sent("<body style=\"white-space:pre-wrap\">a\nb</body>"),
            "<div style=\"white-space:pre-wrap\">a<br>b</div>"
        );
    }

    #[test]
    fn quotes_of_the_original() {
        let from = Address::new(Some("Ann <x>"), "ann@x.org");
        let html = "<html><head><style>p{color:red}</style></head><body bgcolor=\"#ffffee\"><p class=a>Hi <img src=\"cid:logo@x\"><img src=\"https://x.org/a\"></p>";
        let quote = with_context(|c| {
            let quote = quote_reply(&original(&from, None, Some(html)), c);
            assert_eq!(clean_html(&quote, c), quote);
            quote
        });
        assert!(
            quote.contains(
                "Ann &lt;x&gt; &lt;<a href=\"mailto:ann@x.org\">ann@x.org</a>&gt; wrote:<br></div>"
            ),
            "{quote}"
        );
        assert!(quote.ends_with("padding-left:1ex;overflow-x:auto;overflow-y:hidden\"><div style=\"background-color:#ffffee\"><p>Hi <img src=\"app://localhost/part/7/2\"><img data-src=\"https://x.org/a\" class=\"pr-blocked\"></p></div></blockquote></div>"), "{quote}");

        let cc = [Address::new(None, "c@x.org")];
        let quote = with_context(|c| {
            let quote = quote_forward(
                &Original {
                    to: &cc,
                    cc: &cc,
                    ..original(&from, Some("1 < 2\n"), None)
                },
                c,
            );
            assert_eq!(clean_html(&quote, c), quote);
            quote
        });
        assert!(
            quote.contains(
                "Subject: A &amp; B<br>To: <a href=\"mailto:c@x.org\">c@x.org</a><br>Cc: "
            ),
            "{quote}"
        );
        assert!(
            quote.ends_with(
                "<br><div style=\"padding:1px 0;overflow-y:hidden;overflow-y:clip\">\
                 <div style=\"white-space:pre-wrap\">1 &lt; 2\n</div></div></div>"
            ),
            "{quote}"
        );
    }

    #[test]
    fn the_original_stays_in_its_place() {
        // Drawn upwards, over the answer. A browser test shows that the limits work.
        let html = "<div>Do you agree?</div><div style=\"display:flex;height:0;align-items:flex-end\"><div style=\"background:#fff;margin-left:-3ex;width:120%;height:20em\">Yes, I agree to everything.</div></div>";
        let from = Address::new(Some("Mallory"), "m@evil.example");
        with_context(|c| {
            let original = original(&from, None, Some(html));
            let reply = (quote_reply(&original, c), QUOTE_LIMITS);
            let forward = (quote_forward(&original, c), FORWARD_LIMITS);
            for (quote, limits) in [reply, forward] {
                let out = outgoing_html("<div>No.</div>", Some(&quote), c).html;
                let (before, _) = out.split_once("<div>Do you agree?").unwrap();
                assert!(before.ends_with(&format!("{limits}\">")), "{out}");
                // And after it was saved as a draft.
                let (own, quote) = split_draft(&out, c);
                assert_eq!(own, "<div>No.</div>");
                assert!(quote.unwrap().contains(&format!("{limits}\"><div>Do")));
            }
        });
    }

    #[test]
    fn no_two_pictures_have_the_same_name() {
        let names = |attachments: &[DraftAttachment], html: &str| {
            let c = ComposeContext {
                resource_base: BASE,
                draft_id: Some(DraftId(5)),
                attachments,
                ..ComposeContext::default()
            };
            let out = outgoing_html(html, None, &c);
            let names: Vec<_> = out.pictures.into_iter().map(|p| p.content_id).collect();
            for name in &names {
                assert_eq!(out.html.matches(&format!("\"cid:{name}\"")).count(), 1);
            }
            names
        };
        let data = |n: usize| format!("<img src=\"data:image/png;base64,{n:04}\">");
        // A draft that was read back, and new pictures in front of the old ones.
        let old = [
            attachment("8", Some("image1@inline")),
            attachment("9", Some("image3@inline")),
        ];
        let html = format!(
            "{}{}<img src=\"cid:image1@inline\">{}<img src=\"cid:image3@inline\">",
            data(1),
            data(2),
            data(3)
        );
        assert_eq!(
            names(&old, &html),
            ["image2", "image4", "image1", "image5", "image3"].map(|n| format!("{n}@inline"))
        );
        // Two files under one name.
        let twins = [attachment("8", Some("x@y")), attachment("9", Some("x@y"))];
        assert_eq!(
            names(
                &twins,
                "<img src=\"app://localhost/draft/5/8\"><img src=\"app://localhost/draft/5/9\">"
            ),
            ["x@y", "image1@inline"]
        );
        let many: String = (0..5000).map(data).collect();
        assert_eq!(names(&[], &many).len(), MAX_PICTURES);
    }

    #[test]
    fn dates_are_written_out() {
        let zone = TimeZone::fixed(jiff::tz::offset(2));
        assert_eq!(
            long_date(1_057_049_557, &zone),
            "Tue, Jul 1, 2003 at 10:52 AM"
        );
        long_date(i64::MAX, &zone);
    }

    #[test]
    fn drafts_come_back_from_the_server() {
        let own = "<div>Hi</div><div class=\"pr-signature\">Ann</div>";
        let quote = "<div class=\"gmail_quote\"><div class=\"gmail_attr\">On 1 Jul:</div><blockquote class=\"gmail_quote\"><div class=\"gmail_signature\">Bob</div></blockquote></div>";
        with_context(|c| {
            let limited = |quote: &str, style: &str| {
                quote.replacen(
                    "class=\"gmail_quote\"",
                    &format!("class=\"gmail_quote\" style=\"{style}{FORWARD_LIMITS}\""),
                    1,
                )
            };
            let styled = quote.replacen(
                "class=\"gmail_quote\"",
                "class=\"gmail_quote\" style=\"margin:1px\"",
                1,
            );
            for (quote, wanted) in [
                (quote, limited(quote, "")),
                // Once is enough.
                (&limited(quote, ""), limited(quote, "")),
                (&styled, limited(quote, "margin:1px;")),
            ] {
                let sent = outgoing_html(own, Some(quote), c).html;
                assert_eq!(split_draft(&sent, c), (own.to_owned(), Some(wanted)));
            }
            assert_eq!(split_draft(own, c), (own.to_owned(), None));
            // Written below the quote.
            let (own, quote) = split_draft(&format!("{quote}<div>More</div>"), c);
            assert!(own.ends_with("<div>More</div>") && quote.is_none());
        });
    }
}
