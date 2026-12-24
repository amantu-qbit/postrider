//! Showing a message.

use crate::html::attrs::{Attributes, Purpose};
use crate::html::document::{Form, Links, read};
use crate::html::quotes;
use crate::html::urls::{ImageKey, Pictures};
use crate::parse::PART_SEPARATOR;
use crate::text::{is_forward_subject, text_to_html};
use pr_types::api::BodyLink;
use pr_types::{MessageId, RemotePart};
use std::borrow::Cow;

/// Longest result, in bytes. Markup can grow a little by being cleaned, but not without limit.
const MAX_OUTPUT: usize = 12 << 20;

/// What to show, and how.
#[derive(Clone, Copy)]
pub struct RenderInput<'a> {
    /// Becomes part of links, pictures and class names, so that messages do not disturb each other.
    pub message_id: MessageId,
    /// Tells whether the message was forwarded, in which case the original is not folded away.
    pub subject: &'a str,
    /// From [`Body`](crate::Body). The HTML is shown if there is any, otherwise the text.
    pub text: Option<&'a str>,
    /// From [`Body`](crate::Body), not cleaned yet.
    pub html: Option<&'a str>,
    /// All parts of the message, for the pictures it refers to.
    pub parts: &'a [RemotePart],
    /// Prefix of the addresses under which the app serves pictures, without a trailing slash.
    pub resource_base: &'a str,
    /// Set if pictures may be loaded from the web.
    pub images: Option<ImageKey<'a>>,
    /// The message was encrypted. Then nothing is ever loaded from the web, whatever `images`
    /// says: the address of a picture is how decrypted text leaks (EFAIL).
    pub encrypted: bool,
}

/// A message that is safe to show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rendered {
    /// A fragment to be placed in `<body>`. Links have the form
    /// `pr-link:<message_id>/<index into links>`.
    pub html: String,
    /// The address and the visible text of every link, in the order of their numbers.
    pub links: Vec<BodyLink>,
    /// The message has no design of its own and can follow the app's theme.
    pub plain: bool,
    /// Different pictures from the web that were left out, trackers not included.
    pub blocked_images: u32,
    /// Pictures whose only purpose is to report that the message was opened. They are never
    /// loaded.
    pub blocked_trackers: u32,
    /// Pictures from the web are part of the result, if there are any.
    pub images_loaded: bool,
    /// Something was too long and is missing.
    pub truncated: bool,
    /// Ids of the parts that are shown as pictures inside the message.
    pub used_parts: Vec<String>,
}

/// Turns the content of a message into HTML that is safe to show in the app's sandboxed frame.
///
/// The result only contains elements, attributes and CSS from an allow-list, is confined to its
/// own element, and loads nothing except through the app. This holds for any input.
pub fn render(input: &RenderInput<'_>) -> Rendered {
    let id = input.message_id;
    let key = input.images.filter(|_| !input.encrypted);
    let html = match (input.html, input.text) {
        (Some(html), _) => Cow::Borrowed(html),
        // Empty lines at the end would only be a gap below the message.
        (None, Some(text)) => Cow::Owned(text_to_html(text.trim_end())),
        (None, None) => Cow::Borrowed(""),
    };
    let forwarded = is_forward_subject(input.subject);

    let mut pictures = Pictures::new(id, input.resource_base, input.parts, key);
    let mut documents = Vec::new();
    for (i, piece) in html.split(PART_SEPARATOR).enumerate() {
        // Several messages can end up in one document, for printing.
        let scope = if i == 0 {
            format!("pr-m{id}")
        } else {
            format!("pr-m{id}x{i}")
        };
        let attributes = Attributes::new(Purpose::Display, &mut pictures, format!("{scope}-"));
        let mut document = read(piece, attributes, &scope);
        quotes::fold(&mut document, forwarded);
        documents.push((scope, document));
    }

    let plain = documents.iter().all(|(_, d)| !d.designed);
    let mut links = Links::new(id);
    let mut out = String::with_capacity(html.len() + html.len() / 4 + 256);
    let mut truncated = false;
    for (scope, document) in documents {
        if out.len() > MAX_OUTPUT {
            truncated = true;
            break;
        }
        out.push_str("<div class=\"pr-msg ");
        out.push_str(&scope);
        out.push_str("\">");
        let css = if plain {
            document.css.themed()
        } else {
            document.css.text.clone()
        };
        if !css.is_empty() {
            out.push_str("<style>");
            out.push_str(&css);
            out.push_str("</style>");
        }
        let body = document
            .body
            .themed
            .as_ref()
            .filter(|_| plain)
            .unwrap_or(&document.body.html);
        out.push_str("<div");
        out.push_str(body);
        out.push('>');
        let form = if plain { Form::Themed } else { Form::Full };
        truncated |= document.write(&mut out, form, Some(&mut links), MAX_OUTPUT);
        truncated |= document.truncated;
        out.push_str("</div></div>");
    }

    Rendered {
        html: out,
        links: links.list,
        plain,
        blocked_images: pictures.blocked(),
        blocked_trackers: pictures.trackers(),
        images_loaded: key.is_some(),
        truncated,
        used_parts: pictures.used_parts,
    }
}
