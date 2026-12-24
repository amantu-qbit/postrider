//! From raw bytes to parts and readable text.

use crate::charset;
use crate::content_type::{ContentType, is_mime_type};
use crate::headers::field::{fields, text as field_text, unfold as unfold_field};
use crate::headers::parse_headers;
use crate::html::reader::without_class;
use crate::lines::unfold;
use crate::text;
use mail_parser::{Encoding, HeaderName, Message, MessageParser, MessagePart, PartKind};
use pr_types::api::CryptoScheme;
use pr_types::structure::{PartNode, classify};
use pr_types::transfer::TransferDecoder;
use pr_types::{EncodedPart, MessageHeaders, PartRole, RemotePart, TransferEncoding};
use std::borrow::Cow;
use std::collections::HashMap;

/// Longest text kept of each rendering, in bytes. Beyond it a message is a data dump that nobody
/// reads in a mail client.
const MAX_TEXT: usize = 2 << 20;
const MAX_HTML: usize = 4 << 20;
const MAX_CALENDAR: usize = 1 << 20;
/// Keys of other recipients that are read from one message.
const MAX_GOSSIP: usize = 200;
/// Class of the element that repeats encrypted header fields (RFC 9788, 4.5.3.3).
const REPEATED_HEADER: &str = "header-protection-legacy-display";

/// Separates the parts of [`Body::html`], so that a part with unclosed elements cannot swallow the
/// next one. The renderer treats each piece as a document of its own.
pub(crate) const PART_SEPARATOR: &str = "\n<!--pr-part-->\n";
/// Scheme of references to parts that are shown in the flow of the message but have no
/// Content-ID. Resolved by the renderer.
pub(crate) const PART_SCHEME: &str = "x-pr-part:";

/// A message taken apart.
#[derive(Debug, Clone, Default)]
pub struct Parsed {
    /// The same as from [`parse_headers`].
    pub headers: MessageHeaders,
    /// Every leaf part in document order. Ids are IMAP section numbers.
    pub parts: Vec<RemotePart>,
    /// What there is to read.
    pub body: Body,
    /// The outermost signature or encryption, if there is any.
    pub protection: Option<Protection>,
    /// The header as the sender repeated it inside of the signature or the encryption (RFC 9788),
    /// where nobody can change it on the way. `None` if there is none. It counts only if the
    /// signature is good or if this came out of a decryption.
    ///
    /// An answer goes only to those who are named in here. Whoever gets hold of an encrypted
    /// message can add an address to `Cc` outside, send it on and wait for the text to come back
    /// with "Reply all". The answer goes to `reply_to`, or else to `from`, and with "Reply all" also
    /// to `to` and `cc`; a list that is empty in here was empty when the sender wrote it. Only if
    /// all four are empty there is nothing better than those outside: some programs protect
    /// nothing but the subject.
    ///
    /// Who is shown as the sender is another question. That stays the `from` outside, which the
    /// user's server has checked: see [`auth_verdict`](crate::auth_verdict).
    pub protected: Option<Box<MessageHeaders>>,
    /// The subject in there. `None` if the sender wrote no such field, and empty if there was
    /// nothing in it.
    ///
    /// Many programs encrypt the subject this way and write `...` where everybody can read it.
    /// Only a decrypted one may take the place of the subject outside.
    pub protected_subject: Option<String>,
    /// Values of `Autocrypt-Gossip` in the same place: keys of the other recipients. They only
    /// count if this came out of a decryption.
    pub gossip: Vec<String>,
}

/// The readable content of a message. The HTML is as it was sent and must go through
/// [`render`](crate::render) before anyone sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Body {
    /// `None` if the message has no plain-text part. The renderer and the functions for snippets
    /// and search then work from the HTML.
    pub text: Option<String>,
    /// `None` if the message is only plain text.
    pub html: Option<String>,
    /// The invitation.
    pub calendar: Option<String>,
    /// Something was too long and has been cut, or was incomplete to begin with.
    pub truncated: bool,
}

/// How a message is protected, and which parts to hand to the crypto code.
///
/// Encryption is only reported as the outermost layer. Somebody else's encrypted mail further down
/// is an attachment: decrypting it in place would let its sender have it quoted back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protection {
    /// `multipart/signed`. The signature in `part_bytes(raw, signature)` covers exactly
    /// `part_raw(raw, signed)`.
    Signed {
        /// Which kind of signature.
        scheme: CryptoScheme,
        /// Id of the part that is signed.
        signed: String,
        /// Id of the part with the signature.
        signature: String,
        /// `micalg` as declared by the sender, lower-case.
        micalg: Option<String>,
        /// The signature covers the whole message. If not, somebody has added something around it,
        /// as mailing lists do with footers, and the reader cannot tell which part is signed.
        whole: bool,
    },
    /// PGP/MIME. `part_bytes(raw, data)` is an encrypted message; what comes out of it is a MIME
    /// entity for [`parse_message`].
    Encrypted {
        /// Id of the part with the encrypted data.
        data: String,
    },
    /// S/MIME in a single `application/pkcs7-mime` part, which can be signed or encrypted.
    Smime {
        /// Id of the part.
        data: String,
        /// `smime-type`, lower-case, e.g. `enveloped-data` or `signed-data`. Often missing.
        kind: Option<String>,
    },
    /// ASCII armor in the text of `part`.
    InlinePgp {
        /// Id of the text part.
        part: String,
        /// Encrypted rather than signed in clear text.
        encrypted: bool,
        /// There is nothing else in the message.
        whole: bool,
    },
}

/// Parses a complete message. Never fails: damaged structure is read the way the sender most
/// likely meant it, and something that is not a message at all becomes a text part.
///
/// For what came out of a decryption there is [`parse_decrypted`].
pub fn parse_message(raw: &[u8]) -> Parsed {
    parse(raw, false)
}

/// The same for a MIME entity that came out of a decryption.
///
/// Some programs repeat the encrypted subject in front of the text, for those that only show the
/// one outside (RFC 9788, 4.5.3, and what was usual before). That copy is left out here. Whether a
/// message was encrypted, it cannot say itself: if it was not, its first paragraph would be missing
/// here and nowhere else.
pub fn parse_decrypted(raw: &[u8]) -> Parsed {
    parse(raw, true)
}

fn parse(raw: &[u8], decrypted: bool) -> Parsed {
    with_message(raw, |message| match message {
        Some(message) => read(raw, message, decrypted),
        None => not_a_message(raw),
    })
}

fn read(raw: &[u8], message: &Message<'_>, decrypted: bool) -> Parsed {
    let headers = parse_headers(raw);
    let root = message.root_part();
    let mut parts = classify(&node(root, false));
    let inside = Inside::find(raw, root);
    if decrypted
        && inside.first_is_copy
        && let Some(first) = parts.first_mut()
    {
        first.role = PartRole::Plumbing;
        first.in_text = false;
        first.in_html = false;
    }
    let mut limits = Truncation(false);
    let body = build(&parts, &mut limits, |p, max| {
        let part = locate(message, &p.id)?;
        let ct = content_type(part);
        let body = raw_body(raw, part);
        // Quoted-printable triples the size at most.
        let cut = body
            .get(..max.saturating_mul(3))
            .filter(|c| c.len() < body.len());
        Some(Source {
            bytes: TransferDecoder::decode(p.encoding, cut.unwrap_or(body)),
            flowed: Some(
                ct.param("format")
                    .is_some_and(|f| f.eq_ignore_ascii_case("flowed")),
            ),
            delsp: ct
                .param("delsp")
                .is_some_and(|d| d.eq_ignore_ascii_case("yes")),
            repeats_header: decrypted
                && inside.encrypted
                && ct
                    .param("hp-legacy-display")
                    .is_some_and(|v| v.trim() == "1"),
            truncated: cut.is_some(),
        })
    });
    let protection = protection(root, &parts, &body);
    Parsed {
        headers,
        parts,
        body,
        protection,
        protected: inside.headers,
        protected_subject: inside.subject,
        gossip: inside.gossip,
    }
}

/// The header that a sender put where a signature or an encryption covers it.
#[derive(Default)]
struct Inside {
    headers: Option<Box<MessageHeaders>>,
    subject: Option<String>,
    gossip: Vec<String>,
    /// Says that it was encrypted. Whether that is true, only the caller can know.
    encrypted: bool,
    /// Before RFC 9788, the encrypted fields were repeated in a part of their own, in front of the
    /// message.
    first_is_copy: bool,
}

impl Inside {
    /// It is at the top of what is signed, and of a decrypted entity.
    fn find(raw: &[u8], root: MessagePart<'_>) -> Self {
        let mut part = root;
        // Bounded by the depth limit of the parser.
        while is_container(part) && content_type(part).mime == "multipart/signed" {
            let Some(signed) = part.children().next() else {
                break;
            };
            part = signed;
        }
        let ct = content_type(part);
        let hp = ct.param("hp").map(str::trim);
        if !is_v1(&ct) && hp.is_none() {
            return Self::default();
        }
        let header = raw
            .get(part.offset_header() as usize..part.offset_body() as usize)
            .unwrap_or_default();
        let headers = Box::new(parse_headers(header));
        let has_subject = fields(header).any(|f| f.is("Subject"));
        Self {
            subject: has_subject.then(|| headers.subject.clone()),
            headers: Some(headers),
            gossip: fields(header)
                .filter(|f| f.is("Autocrypt-Gossip"))
                .take(MAX_GOSSIP)
                .map(|f| unfold_field(f.value, None))
                .collect(),
            encrypted: hp.is_some_and(|v| v.eq_ignore_ascii_case("cipher")),
            first_is_copy: is_v1(&ct) && is_container(part) && {
                let mut children = part.children();
                // Alone it is the message itself.
                children.next().is_some_and(is_copy_of_header) && children.next().is_some()
            },
        }
    }
}

/// The draft that became RFC 9788.
fn is_v1(ct: &ContentType) -> bool {
    ct.param("protected-headers")
        .is_some_and(|v| v.trim() == "v1")
}

fn is_copy_of_header(part: MessagePart<'_>) -> bool {
    let ct = content_type(part);
    !is_container(part)
        && matches!(ct.mime.as_str(), "text/plain" | "text/rfc822-headers")
        && is_v1(&ct)
}

fn not_a_message(raw: &[u8]) -> Parsed {
    let part = RemotePart {
        id: "1".into(),
        mime: "text/plain".into(),
        charset: None,
        encoding: TransferEncoding::Identity,
        name: None,
        size: raw.len() as u64,
        content_id: None,
        role: PartRole::Body,
        in_text: true,
        in_html: true,
    };
    let cut = raw.get(..MAX_TEXT).unwrap_or(raw);
    let body = Body {
        text: Some(charset::decode(cut, None, false)),
        truncated: cut.len() < raw.len(),
        ..Body::default()
    };
    Parsed {
        parts: vec![part],
        body,
        ..Parsed::default()
    }
}

/// Combines text parts that were fetched one by one. `parts` is the complete list from the
/// message's structure, which says where each part is shown. `data` holds whatever was fetched.
///
/// What the fetched parts say about their type, encoding and charset counts, not what the structure
/// says: a server can hand out text that it has decoded, or have corrected itself.
pub fn assemble(parts: &[RemotePart], data: &[EncodedPart]) -> Body {
    let mut fetched = HashMap::new();
    for d in data {
        fetched.entry(d.part.id.as_str()).or_insert(d);
    }
    let place = |p: &RemotePart| RemotePart {
        role: p.role,
        in_text: p.in_text,
        in_html: p.in_html,
        ..fetched.get(p.id.as_str()).map_or(p, |d| &d.part).clone()
    };
    let parts: Vec<RemotePart> = parts.iter().map(place).collect();
    build(&parts, &mut Truncation(false), |p, max| {
        let d = fetched.get(p.id.as_str())?;
        let cut = d
            .data
            .get(..max.saturating_mul(3))
            .filter(|c| c.len() < d.data.len());
        Some(Source {
            bytes: TransferDecoder::decode(p.encoding, cut.unwrap_or(&d.data)),
            // Nobody says so.
            flowed: None,
            delsp: false,
            // Nor whether it was encrypted. If it was, this is not the way to read it.
            repeats_header: false,
            truncated: d.truncated || cut.is_some(),
        })
    })
}

/// Decodes one text part from its transfer encoding and charset. The declared charset is used if
/// it is plausible; otherwise a byte order mark, a declaration inside the HTML, UTF-8 and finally
/// windows-1252 decide.
pub fn decode_text(part: &RemotePart, bytes: &[u8]) -> String {
    let decoded = TransferDecoder::decode(part.encoding, bytes);
    charset::decode(&decoded, part.charset.as_deref(), part.mime == "text/html")
}

/// The decoded content of the part with this section number. Sections inside attached messages,
/// such as `2.1`, work too. `None` if there is no such part.
pub fn part_bytes(raw: &[u8], id: &str) -> Option<Vec<u8>> {
    with_message(raw, |message| {
        let Some(message) = message else {
            return (id == "1").then(|| raw.to_vec());
        };
        let part = locate(message, id)?;
        Some(TransferDecoder::decode(encoding(part), raw_body(raw, part)))
    })
}

/// The part exactly as it is in the message, with its own headers and without the line break that
/// belongs to the following boundary. This is what a `multipart/signed` signature covers.
pub fn part_raw<'a>(raw: &'a [u8], id: &str) -> Option<&'a [u8]> {
    with_message(raw, |message| {
        let Some(message) = message else {
            return (id == "1").then_some(raw);
        };
        let part = locate(message, id)?;
        raw.get(part.offset_header() as usize..part.offset_end() as usize)
    })
}

/// The content of a part as it was sent, from the original rather than from what the parser saw.
fn raw_body<'a>(raw: &'a [u8], part: MessagePart<'_>) -> &'a [u8] {
    raw.get(part.offset_body() as usize..part.offset_end() as usize)
        .unwrap_or_default()
}

/// Converts line endings to CRLF where necessary. Signatures are made over that form, but a
/// message read from a file may have lost it.
pub fn canonical_line_endings(data: &[u8]) -> Cow<'_, [u8]> {
    let mut bare = false;
    let mut previous = 0u8;
    for &b in data {
        if (b == b'\n' && previous != b'\r') || (previous == b'\r' && b != b'\n') {
            bare = true;
            break;
        }
        previous = b;
    }
    if !bare && previous != b'\r' {
        return Cow::Borrowed(data);
    }
    let mut out = Vec::with_capacity(data.len() + data.len() / 32);
    let mut bytes = data.iter().copied().peekable();
    while let Some(b) = bytes.next() {
        match b {
            b'\r' => {
                bytes.next_if_eq(&b'\n');
                out.extend_from_slice(b"\r\n");
            }
            b'\n' => out.extend_from_slice(b"\r\n"),
            _ => out.push(b),
        }
    }
    Cow::Owned(out)
}

fn parser() -> MessageParser {
    // Encoded nested messages stay leaves: the standard forbids them, IMAP servers do not look
    // inside, and this way every offset refers to the raw message.
    MessageParser::new()
        .max_depth(40)
        .max_parts(4000)
        .max_encoded_nesting(0)
}

/// Parses the message. `None` if there is nothing in it.
///
/// If a part has two fields of the same name, IMAP servers and most programs go by the first one,
/// but this parser by the last. Seeing other parts than everybody else is how attachments slip past
/// a scanner, so the names of the later fields are overwritten in a copy, which leaves every
/// position as it is, and that is parsed again.
fn with_message<T>(raw: &[u8], read: impl FnOnce(Option<&Message<'_>>) -> T) -> T {
    let mut data = Cow::Borrowed(raw);
    // Another structure can bring up more such fields, but nobody does this by accident.
    let mut rounds = 5;
    loop {
        let message = parser().parse(&data);
        let repeated = message
            .as_ref()
            .filter(|_| rounds > 0)
            .map(repeated_fields)
            .unwrap_or_default();
        if repeated.is_empty() {
            return read(message.as_ref());
        }
        drop(message);
        let copy = data.to_mut();
        for at in repeated {
            if let Some(b) = copy.get_mut(at) {
                *b = b'x';
            }
        }
        rounds -= 1;
    }
}

/// Where the names of fields start that decide about the structure and have appeared before.
fn repeated_fields(message: &Message<'_>) -> Vec<usize> {
    let mut out = Vec::new();
    for part in message.parts() {
        let headers = part.headers();
        for name in [
            HeaderName::ContentType,
            HeaderName::ContentTransferEncoding,
            HeaderName::ContentDisposition,
            HeaderName::ContentId,
        ] {
            out.extend(headers.all(name).skip(1).map(|h| h.offset_field() as usize));
        }
    }
    out
}

/// Finds a part by IMAP section number.
fn locate<'m>(message: &'m Message<'_>, id: &str) -> Option<MessagePart<'m>> {
    let mut part = message.root_part();
    // The numbers count the parts of a multipart. Anything else, a message without parts or an
    // attached one, has its body as number 1.
    let mut entered = false;
    for number in id.split('.') {
        let number: usize = number.parse().ok()?;
        let index = number.checked_sub(1)?;
        if entered && let Some(nested) = part.nested() {
            part = nested.root_part();
            entered = false;
        }
        if is_container(part) {
            part = part.children().nth(index)?;
        } else if index != 0 || entered {
            return None;
        }
        entered = true;
    }
    entered.then_some(part)
}

/// A multipart with something in it. One without is shown as the text it consists of.
fn is_container(part: MessagePart<'_>) -> bool {
    part.is_multipart() && part.children().len() > 0
}

fn encoding(part: MessagePart<'_>) -> TransferEncoding {
    match part.encoding() {
        Encoding::Base64 => TransferEncoding::Base64,
        Encoding::QuotedPrintable => TransferEncoding::QuotedPrintable,
        Encoding::None => TransferEncoding::Identity,
    }
}

fn header_value(part: MessagePart<'_>, name: HeaderName<'_>) -> Option<ContentType> {
    ContentType::parse(part.headers().get(name)?.raw_value(), None)
}

/// The part's `Content-Type`, `text/plain` if it has none or an unusable one (RFC 2045, 5.2).
fn content_type(part: MessagePart<'_>) -> ContentType {
    let mut ct = header_value(part, HeaderName::ContentType).unwrap_or_default();
    if !is_mime_type(&ct.mime) {
        ct.mime = "text/plain".into();
    }
    ct
}

fn node(part: MessagePart<'_>, in_digest: bool) -> PartNode {
    let mut ct = content_type(part);
    if is_container(part) {
        if !ct.mime.starts_with("multipart/") {
            // The subtype is damaged, but there was a boundary and it occurs.
            ct.mime = "multipart/mixed".into();
        }
        let digest = ct.mime == "multipart/digest";
        // Bounded by the depth limit of the parser.
        let children = part.children().map(|c| node(c, digest)).collect();
        return PartNode {
            mime: ct.mime,
            children,
            ..PartNode::default()
        };
    }
    let disposition = header_value(part, HeaderName::ContentDisposition);
    let mime = match part.kind() {
        PartKind::Message(_) if !ct.mime.starts_with("message/") => "message/rfc822".into(),
        _ if in_digest && part.content_type().is_none() => "message/rfc822".into(),
        // A multipart without a boundary, or none of whose boundaries occur: show what is there.
        _ if ct.mime.starts_with("multipart/") => "text/plain".into(),
        _ => ct.mime.clone(),
    };
    let name = disposition.as_ref().and_then(|d| d.file_name("filename"));
    let subject = || subject_of(part).filter(|_| mime == "message/rfc822");
    PartNode {
        charset: ct.param("charset").map(str::to_owned),
        encoding: encoding(part),
        name: name.or_else(|| ct.file_name("name")).or_else(subject),
        size: part.raw_body().len() as u64,
        content_id: part.content_id().map(clean_id).filter(|c| !c.is_empty()),
        calendar_method: ct
            .param("method")
            .filter(|_| mime == "text/calendar")
            .map(|m| m.trim().to_ascii_uppercase()),
        disposition: disposition.map(|d| d.mime),
        children: Vec::new(),
        mime,
    }
}

/// Of an attached message. That is what people call it, if it has no name of a file.
fn subject_of(part: MessagePart<'_>) -> Option<String> {
    let raw = part.raw_body();
    let field = fields(raw).find(|f| f.is("Subject"))?;
    Some(field_text(field.value, None)).filter(|s| !s.is_empty())
}

fn clean_id(id: &str) -> String {
    id.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_owned()
}

/// Transfer-decoded text of a part, still in its original charset.
struct Source {
    bytes: Vec<u8>,
    /// `None` if unknown.
    flowed: Option<bool>,
    delsp: bool,
    /// Starts with a copy of encrypted header fields, for programs that show only what is outside
    /// (RFC 9788, 4.5.3).
    repeats_header: bool,
    truncated: bool,
}

struct Truncation(bool);

impl Truncation {
    /// Appends as much of `s` as fits below `max` in total.
    fn push(&mut self, out: &mut String, s: &str, max: usize) {
        let room = max.saturating_sub(out.len());
        if s.len() > room {
            self.0 = true;
        }
        out.push_str(charset::truncate_str(s, room));
    }
}

fn build(
    parts: &[RemotePart],
    cut: &mut Truncation,
    mut source: impl FnMut(&RemotePart, usize) -> Option<Source>,
) -> Body {
    let mut text = String::new();
    let mut html = String::new();
    let mut calendar = None;
    let mut has_text = false;
    let mut has_html = false;
    // Without any plain text the HTML speaks for itself.
    let is_plain = |p: &RemotePart| p.mime.starts_with("text/") && p.mime != "text/html";
    let wants_text = parts.iter().any(|p| p.in_text && is_plain(p));
    let mut text_cut = Truncation(false);

    for p in parts {
        if p.role == PartRole::Calendar && calendar.is_none() {
            if let Some(s) = source(p, MAX_CALENDAR) {
                cut.0 |= s.truncated;
                let decoded = charset::decode(&unfold(&s.bytes), p.charset.as_deref(), false);
                let mut c = String::new();
                cut.push(&mut c, &decoded, MAX_CALENDAR);
                calendar = Some(c);
            }
            continue;
        }
        if !p.in_text && !p.in_html {
            continue;
        }
        if p.mime.starts_with("image/") {
            if p.in_html && is_web_image(&p.mime) {
                has_html = true;
                let alt = text::escape(p.name.as_deref().unwrap_or_default());
                let img = format!(
                    "<div><img src=\"{PART_SCHEME}{}\" alt=\"{alt}\"></div>",
                    p.id
                );
                push_piece(&mut html, &img, cut);
            }
            continue;
        }
        if !p.mime.starts_with("text/") {
            continue;
        }
        let is_html = p.mime == "text/html";
        if is_html && !p.in_html && !wants_text {
            continue;
        }
        let max = if is_html { MAX_HTML } else { MAX_TEXT };
        let Some(s) = source(p, max) else { continue };
        cut.0 |= s.truncated;
        let mut decoded = charset::decode(&s.bytes, p.charset.as_deref(), is_html);
        if s.repeats_header {
            decoded = if is_html {
                without_class(&decoded, "div", REPEATED_HEADER).into_owned()
            } else {
                after_empty_line(&decoded).to_owned()
            };
        }
        if is_html {
            if p.in_text && wants_text {
                separate(&mut text);
                let room = MAX_TEXT.saturating_sub(text.len());
                let converted = text::html_to_text_within(&decoded, room);
                text_cut.push(&mut text, &converted, MAX_TEXT);
            }
            if p.in_html {
                has_html = true;
                push_piece(&mut html, &decoded, cut);
            }
        } else {
            if s.flowed.unwrap_or_else(|| text::looks_flowed(&decoded)) {
                decoded = text::unflow(&decoded, s.delsp);
            }
            if p.in_text {
                has_text = true;
                separate(&mut text);
                text_cut.push(&mut text, &decoded, MAX_TEXT);
            }
            if p.in_html && !decoded.trim().is_empty() {
                push_piece(&mut html, &text::text_to_html(&decoded), cut);
            }
        }
    }

    Body {
        text: has_text.then_some(text),
        html: has_html.then_some(html),
        calendar,
        // What is not handed over is not missing in it.
        truncated: cut.0 || has_text && text_cut.0,
    }
}

/// What follows the first empty line. If there is none, everything: rather a line too many than
/// no text at all.
fn after_empty_line(text: &str) -> &str {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        at += line.len();
        if line.trim_end_matches(['\r', '\n']).is_empty() {
            return text.get(at..).unwrap_or_default();
        }
    }
    text
}

/// Ends the text so far with an empty line, so that parts do not run into each other.
fn separate(text: &mut String) {
    if !text.is_empty() {
        text.truncate(text.trim_end().len());
        text.push_str("\n\n");
    }
}

fn push_piece(html: &mut String, piece: &str, cut: &mut Truncation) {
    if !html.is_empty() {
        html.push_str(PART_SEPARATOR);
    }
    cut.push(html, piece, MAX_HTML);
}

/// Formats that every webview displays and the resource protocol serves.
pub(crate) fn is_web_image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/pjpeg"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "image/bmp"
            | "image/x-ms-bmp"
    )
}

fn protection(root: MessagePart<'_>, parts: &[RemotePart], body: &Body) -> Option<Protection> {
    encryption(root, parts, body)
        .or_else(|| signature(root, String::new(), true))
        .or_else(|| inline_pgp(parts, body))
}

fn encryption(root: MessagePart<'_>, parts: &[RemotePart], body: &Body) -> Option<Protection> {
    let ct = content_type(root);
    if !is_container(root) {
        let smime = matches!(
            ct.mime.as_str(),
            "application/pkcs7-mime" | "application/x-pkcs7-mime"
        ) || (ct.mime == "application/octet-stream" && has_name(root, "smime.p7m"));
        let kind = ct.param("smime-type").map(str::to_ascii_lowercase);
        return smime.then(|| Protection::Smime {
            data: "1".into(),
            kind,
        });
    }
    let types: Vec<String> = root.children().map(|c| content_type(c).mime).collect();
    let control = types
        .iter()
        .position(|t| t == "application/pgp-encrypted")?;
    if types
        .get(control + 1)
        .is_none_or(|t| t != "application/octet-stream")
    {
        return None;
    }
    // Exchange turns multipart/encrypted into multipart/mixed and puts an empty text in front.
    let empty = body.html.is_none() && body.text.as_deref().is_none_or(|t| t.trim().is_empty());
    let alone = empty && parts.len() <= 3 && types.len() <= 3;
    (ct.mime == "multipart/encrypted" || alone).then(|| Protection::Encrypted {
        data: format!("{}", control + 2),
    })
}

/// Searches outside in. `id` is the section number of `part`, empty for the root; `whole` tells
/// whether nothing but this part has been seen so far.
fn signature(part: MessagePart<'_>, id: String, whole: bool) -> Option<Protection> {
    if !is_container(part) {
        return None;
    }
    let ct = content_type(part);
    let child = |i: usize| {
        if id.is_empty() {
            format!("{i}")
        } else {
            format!("{id}.{i}")
        }
    };
    if ct.mime == "multipart/signed"
        && let Some(second) = part.children().nth(1)
    {
        let scheme = match content_type(second).mime.as_str() {
            "application/pgp-signature" => Some(CryptoScheme::OpenPgp),
            "application/pkcs7-signature" | "application/x-pkcs7-signature" => {
                Some(CryptoScheme::Smime)
            }
            _ => None,
        };
        if let Some(scheme) = scheme {
            return Some(Protection::Signed {
                scheme,
                signed: child(1),
                signature: child(2),
                micalg: ct.param("micalg").map(|m| m.trim().to_ascii_lowercase()),
                // Anybody can add more parts behind the signature.
                whole: whole && part.children().len() == 2,
            });
        }
    }
    if ct.mime == "multipart/encrypted" {
        return None;
    }
    let whole = whole && part.children().len() == 1;
    part.children()
        .enumerate()
        .find_map(|(i, c)| signature(c, child(i + 1), whole))
}

/// Armor from before PGP/MIME. It has to be in the text the reader sees, not in an attachment.
fn inline_pgp(parts: &[RemotePart], body: &Body) -> Option<Protection> {
    let part = parts.iter().find(|p| p.in_text && p.mime == "text/plain")?;
    let text = body.text.as_deref()?.trim();
    let starts = |mark: &str| text.lines().any(|l| l.trim_end() == mark);
    let encrypted = starts("-----BEGIN PGP MESSAGE-----");
    if !encrypted && !starts("-----BEGIN PGP SIGNED MESSAGE-----") {
        return None;
    }
    let end = if encrypted {
        "-----END PGP MESSAGE-----"
    } else {
        "-----END PGP SIGNATURE-----"
    };
    let whole = text.starts_with("-----BEGIN PGP ")
        && text.ends_with(end)
        && text.matches("-----END PGP ").count() == 1
        && parts.iter().filter(|p| p.in_text || p.in_html).count() == 1;
    Some(Protection::InlinePgp {
        part: part.id.clone(),
        encrypted,
        whole,
    })
}

fn has_name(part: MessagePart<'_>, name: &str) -> bool {
    let found = header_value(part, HeaderName::ContentDisposition)
        .and_then(|d| d.file_name("filename"))
        .or_else(|| content_type(part).file_name("name"));
    found.is_some_and(|n| n.eq_ignore_ascii_case(name))
}
