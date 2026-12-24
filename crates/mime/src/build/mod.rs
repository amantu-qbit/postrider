//! Outgoing messages.
//!
//! [`Content`] becomes an [`Entity`]: a body with the fields that describe it. An entity can be
//! signed or encrypted, which gives another entity, and with [`OutgoingHeaders`] it becomes a
//! [`Message`]. None of these steps reads an attachment into memory; that happens piece by piece
//! while the message is sent.
//!
//! What is signed or encrypted gets a copy of the header first, with [`Entity::with_header`].

mod encode;
mod hidden;
mod receipt;
mod stream;

pub use encode::wire_address;
pub use receipt::{ReadReceipt, read_receipt};

use crate::content_type::is_mime_type;
use crate::names::safe_file_name;
use crate::text::{flow, html_to_text};
use async_trait::async_trait;
use bytes::Bytes;
use encode::{Field, MAX_LINE, long_field, message_id, text_body};
use hidden::without_hidden_recipients;
use jiff::tz::TimeZone;
use pr_types::{Address, MessageHeaders, MessageSource, Result, Timestamp};
use std::sync::Arc;
use stream::{Stream, read_all, unreadable};
use tokio::io::{AsyncRead, AsyncReadExt};

/// Ids kept in `References`: the first, which names the conversation, and the last ones.
const MAX_REFERENCES: usize = 30;
/// Stands where everybody can read it if the subject is encrypted (RFC 9788, 3.2.1). Some servers
/// treat a message without any subject as spam.
const HIDDEN_SUBJECT: &str = "[...]";

/// What the recipients read.
#[derive(Default)]
pub struct Content {
    /// Plain text with LF line ends. If missing, it is made from the HTML.
    pub text: Option<String>,
    /// From [`outgoing_html`](crate::outgoing_html).
    pub html: Option<String>,
    /// Pictures the HTML refers to.
    pub inline: Vec<Attachment>,
    /// Everything else that goes along, in this order.
    pub attachments: Vec<Attachment>,
    /// An invitation or an answer to one.
    pub calendar: Option<Calendar>,
}

/// A file that goes with a message.
///
/// A message (`message/rfc822` or `message/global`) goes along without its `Bcc` and `Resent-Bcc`
/// fields, which name the people who should stay hidden. Everything else arrives as it is.
#[derive(Clone)]
pub struct Attachment {
    /// Reduced to a safe file name, so a path does no harm.
    pub name: String,
    /// `application/octet-stream` is sent in place of anything that is not a type.
    pub mime: String,
    /// Without angle brackets. The HTML refers to it as `cid:<content_id>`.
    pub content_id: Option<String>,
    /// Must not change until the message has been sent.
    pub source: Arc<dyn MessageSource>,
}

/// `text/calendar` for programs that understand it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    /// `REQUEST`, `REPLY` or `CANCEL`, as in the text itself.
    pub method: String,
    /// The text, with any line breaks.
    pub ics: String,
}

impl Content {
    /// Puts the parts together: seven bits and short lines throughout, whatever the server can do,
    /// because signatures do not survive a server that has to convert something.
    pub async fn into_entity(self) -> Result<Entity> {
        let text = match (self.text, &self.html) {
            (Some(text), _) => text,
            (None, Some(html)) => html_to_text(html),
            (None, None) => String::new(),
        };
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut bodies = vec![Entity::text(
            "text/plain; charset=utf-8; format=flowed",
            &flow(&text),
        )];
        if let Some(html) = &self.html {
            let page = format!(
                "<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\"></head><body>{html}</body></html>\n"
            );
            bodies.push(Entity::text("text/html; charset=utf-8", &page));
        }
        if let Some(c) = self.calendar {
            let method: String = c.method.chars().filter(char::is_ascii_alphabetic).collect();
            let kind = format!(
                "text/calendar; charset=utf-8; method={}",
                method.to_ascii_uppercase()
            );
            bodies.push(Entity::text(&kind, &c.ics.replace("\r\n", "\n")));
        }
        let mut entity = Entity::multipart("alternative", &[], bodies);
        if !self.inline.is_empty() {
            let mut parts = vec![entity];
            for a in &self.inline {
                parts.push(Entity::file(a, "inline").await?);
            }
            let kind = if self.html.is_some() {
                "multipart/alternative"
            } else {
                "text/plain"
            };
            entity = Entity::multipart("related", &[("type", kind)], parts);
        }
        if !self.attachments.is_empty() {
            let mut parts = vec![entity];
            for a in &self.attachments {
                parts.push(Entity::file(a, "attachment").await?);
            }
            entity = Entity::multipart("mixed", &[], parts);
        }
        Ok(entity)
    }
}

/// A body and the fields that describe it. As a [`MessageSource`] it gives exactly the bytes that
/// are signed or encrypted.
#[derive(Debug, Clone)]
pub struct Entity {
    /// `Content-...` fields, each with its line break.
    header: String,
    body: Stream,
}

impl Entity {
    fn text(content_type: &str, text: &str) -> Self {
        let (encoding, body) = text_body(text);
        let mut header = String::new();
        content_type_field(&mut header, content_type).end();
        header.push_str(&format!("Content-Transfer-Encoding: {encoding}\r\n"));
        Self {
            header,
            body: body.into_stream(),
        }
    }

    async fn file(a: &Attachment, disposition: &str) -> Result<Self> {
        let name = safe_file_name(&a.name);
        let mime = a.mime.trim().to_ascii_lowercase();
        let kind = mime.split(';').next().unwrap_or_default().trim_end();
        let mut source = a.source.clone();
        if matches!(kind, "message/rfc822" | "message/global") {
            source = without_hidden_recipients(source).await?;
        }
        // The content of these types may not be encoded, so it has to be fit to be sent as it is.
        let is_message = kind == "message/rfc822" && is_sendable(&*source).await?;
        let is_composite = mime.starts_with("message/") || mime.starts_with("multipart/");
        let mime = match mime.as_str() {
            _ if is_message => kind,
            m if is_mime_type(m) && !is_composite => m,
            _ => "application/octet-stream",
        };
        let mut header = String::new();
        let mut field = content_type_field(&mut header, &format!("{mime};"));
        field.old_name(&name);
        field.end();
        let encoding = if is_message { "7bit" } else { "base64" };
        header.push_str(&format!("Content-Transfer-Encoding: {encoding}\r\n"));
        let mut field = Field::new(&mut header, "Content-Disposition");
        field
            .word(&format!("{disposition};"))
            .param("filename", &name);
        field.end();
        if let Some(id) = a.content_id.as_deref().and_then(message_id) {
            header.push_str(&format!("Content-ID: {id}\r\n"));
        }
        let mut body = Stream::default();
        if is_message {
            body.copy(source);
        } else {
            body.encode(source);
        }
        Ok(Self { header, body })
    }

    /// Joins the parts. A single one is left alone.
    fn multipart(subtype: &str, params: &[(&str, &str)], mut parts: Vec<Self>) -> Self {
        if parts.len() == 1
            && let Some(only) = parts.pop()
        {
            return only;
        }
        // Cannot occur in any encoding used here, not even by chance.
        let boundary = format!("=_{}", random());
        let mut header = String::new();
        let mut field = content_type_field(&mut header, &format!("multipart/{subtype};"));
        for (name, value) in params {
            field.word(&format!("{name}=\"{value}\";"));
        }
        field.param("boundary", &boundary);
        field.end();
        let mut body = Stream::default();
        for part in parts {
            body.text(format!("--{boundary}\r\n{}\r\n", part.header));
            body.append(part.body);
            body.text("\r\n");
        }
        body.text(format!("--{boundary}--\r\n"));
        Self { header, body }
    }

    /// Copies the header of the message into the content, where signature and encryption cover it
    /// (RFC 9788). To be called before either is made. `outside` is the header the finished
    /// message gets if it will be encrypted, and `None` if it will only be signed.
    ///
    /// The older mark is set as well, since many programs only know that one. This is why the
    /// text does not repeat an encrypted subject, which the standard suggests for programs that
    /// know neither: most readers would then see it twice.
    pub fn with_header(
        mut self,
        inside: &OutgoingHeaders,
        outside: Option<&OutgoingHeaders>,
    ) -> Result<Self> {
        let zone = TimeZone::system();
        let mark = if outside.is_some() { "cipher" } else { "clear" };
        // The type comes first in every entity.
        let first = first_field(&self.header);
        let (kind, others) = self.header.split_at_checked(first).unwrap_or_default();
        let mut header = format!(
            "{};\r\n hp=\"{mark}\"; protected-headers=\"v1\"\r\n{others}",
            kind.trim_end()
        );
        inside.write(&mut header, None, &zone)?;
        if let Some(outside) = outside {
            let mut fields = String::new();
            outside.write(&mut fields, None, &zone)?;
            for line in fields.split_inclusive("\r\n") {
                if !line.starts_with(' ') {
                    header.push_str("HP-Outer: ");
                }
                header.push_str(line);
            }
        }
        self.header = header;
        Ok(self)
    }

    /// Adds the keys of the recipients, each as the value of an `Autocrypt-Gossip` field, so that
    /// everybody can answer to all. Only for content that is going to be encrypted: elsewhere it
    /// would show to everybody who has whose key.
    pub fn with_gossip(mut self, keys: &[String]) -> Result<Self> {
        for key in keys {
            let value = autocrypt(key, true)?;
            long_field(&mut self.header, "Autocrypt-Gossip", &value);
        }
        Ok(self)
    }

    /// The bytes to be signed. They have to be in memory for that; larger ones than `limit` are an
    /// error.
    pub async fn to_bytes(&self, limit: u64) -> Result<Bytes> {
        read_all(self, limit).await
    }

    /// `multipart/signed` with an armored OpenPGP signature over the bytes of this entity
    /// (RFC 3156). `micalg` is the name of the hash, such as `pgp-sha256`.
    #[must_use]
    pub fn signed_pgp(self, signature: &str, micalg: &str) -> Self {
        let signature = Self {
            header: "Content-Type: application/pgp-signature; name=\"signature.asc\"\r\n\
                     Content-Description: OpenPGP digital signature\r\n\
                     Content-Disposition: attachment; filename=\"signature.asc\"\r\n"
                .to_owned(),
            body: armor(signature).into_stream(),
        };
        self.signed("application/pgp-signature", signature, micalg)
    }

    /// `multipart/signed` with a detached CMS signature in DER (RFC 8551, 3.5.3). `micalg` is the
    /// name of the hash, such as `sha-256`.
    #[must_use]
    pub fn signed_smime(self, signature: impl Into<Bytes>, micalg: &str) -> Self {
        let signature = Self::cms(
            "application/pkcs7-signature;",
            "smime.p7s",
            Arc::new(signature.into()),
        );
        self.signed("application/pkcs7-signature", signature, micalg)
    }

    fn signed(self, protocol: &str, signature: Self, micalg: &str) -> Self {
        let micalg: String = micalg
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        let params = [("protocol", protocol), ("micalg", micalg.as_str())];
        Self::multipart("signed", &params, vec![self, signature])
    }

    /// `multipart/encrypted` around an armored OpenPGP message with CRLF line ends (RFC 3156).
    pub fn encrypted_pgp(armored: Arc<dyn MessageSource>) -> Self {
        let version = Self {
            header: "Content-Type: application/pgp-encrypted\r\n\
                     Content-Description: PGP/MIME version identification\r\n"
                .to_owned(),
            body: "Version: 1\r\n".to_owned().into_stream(),
        };
        let mut data = Self {
            header: "Content-Type: application/octet-stream; name=\"encrypted.asc\"\r\n\
                     Content-Description: OpenPGP encrypted message\r\n\
                     Content-Disposition: inline; filename=\"encrypted.asc\"\r\n"
                .to_owned(),
            body: Stream::default(),
        };
        data.body.copy(armored);
        let params = [("protocol", "application/pgp-encrypted")];
        Self::multipart("encrypted", &params, vec![version, data])
    }

    /// `application/pkcs7-mime` around a CMS message in DER.
    pub fn smime(kind: SmimeKind, der: Arc<dyn MessageSource>) -> Self {
        let kind = match kind {
            SmimeKind::Signed => "signed-data",
            SmimeKind::Enveloped => "enveloped-data",
            SmimeKind::AuthEnveloped => "authEnveloped-data",
        };
        Self::cms(
            &format!("application/pkcs7-mime; smime-type={kind};"),
            "smime.p7m",
            der,
        )
    }

    fn cms(content_type: &str, name: &str, der: Arc<dyn MessageSource>) -> Self {
        let mut header = String::new();
        let mut field = content_type_field(&mut header, content_type);
        field.param("name", name);
        field.end();
        header.push_str(&format!(
            "Content-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n"
        ));
        let mut body = Stream::default();
        body.encode(der);
        Self { header, body }
    }
}

#[async_trait]
impl MessageSource for Entity {
    fn len(&self) -> u64 {
        self.header.len() as u64 + 2 + self.body.len()
    }

    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        let mut all = Stream::default();
        all.text(format!("{}\r\n", self.header));
        all.append(self.body.clone());
        all.open().await
    }
}

/// What an S/MIME part contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmimeKind {
    /// Signature and content in one.
    Signed,
    /// Encrypted.
    Enveloped,
    /// Encrypted with a cipher that also protects against changes.
    AuthEnveloped,
}

/// Why a message is sent. Programs do not answer one that no person has written (RFC 3834), so two of
/// them never write to each other without end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Automatic {
    /// Somebody wrote it.
    #[default]
    No,
    /// The program answers a message, for example with a read receipt.
    Replied,
    /// A filter passes a message on.
    Forwarded,
    /// The program has something to say, and no message caused it.
    Generated,
}

impl Automatic {
    /// What `Auto-Submitted` says about it.
    fn keyword(self) -> Option<&'static str> {
        match self {
            Self::No => None,
            Self::Replied => Some("auto-replied"),
            Self::Forwarded => Some("auto-forwarded"),
            Self::Generated => Some("auto-generated"),
        }
    }
}

/// The header of an outgoing message. There is no place for hidden recipients, on purpose: they
/// belong into the envelope, and into the user's [own copy](Self::own_copy).
#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingHeaders {
    /// The Message-ID is made with its domain.
    pub from: Address,
    /// Only written if there is one.
    pub reply_to: Vec<Address>,
    /// If this and `cc` are empty, the message says that its recipients are not disclosed.
    pub to: Vec<Address>,
    /// Recipients of a copy that everybody can see.
    pub cc: Vec<Address>,
    /// One line; control characters are taken out.
    pub subject: String,
    /// Written with the offset of this computer at that time.
    pub date: Timestamp,
    /// Without angle brackets, as everywhere.
    pub message_id: String,
    /// The message that is answered. [`answer`](Self::answer) sets this and `references`.
    pub in_reply_to: Option<String>,
    /// The conversation so far, oldest first.
    pub references: Vec<String>,
    /// Marks the message as important in the ways Outlook and others know.
    pub high_priority: bool,
    /// Where to send a read receipt.
    pub receipt_to: Option<Address>,
    /// Value of the `Autocrypt` field.
    pub autocrypt: Option<String>,
    /// Whether the program sends it by itself.
    pub automatic: Automatic,
    /// The server knows SMTPUTF8. Only used for addresses that cannot be written otherwise.
    pub smtputf8: bool,
}

impl OutgoingHeaders {
    /// With a new Message-ID and everything else empty.
    pub fn new(from: Address, date: Timestamp) -> Self {
        Self {
            message_id: new_message_id(&from.email),
            from,
            reply_to: Vec::new(),
            to: Vec::new(),
            cc: Vec::new(),
            subject: String::new(),
            date,
            in_reply_to: None,
            references: Vec::new(),
            high_priority: false,
            receipt_to: None,
            autocrypt: None,
            automatic: Automatic::No,
            smtputf8: false,
        }
    }

    /// Makes this an answer to `parent`: recipients and subject are not touched.
    pub fn answer(&mut self, parent: &MessageHeaders) {
        self.in_reply_to = parent.message_id.clone();
        self.references = reply_references(parent);
    }

    /// The header outside of an encrypted message: the same without what only the recipients
    /// should read.
    #[must_use]
    pub fn without_subject(&self) -> Self {
        Self {
            subject: HIDDEN_SUBJECT.into(),
            ..self.clone()
        }
    }

    /// The complete message. Can be called several times with different content, for copies that
    /// are encrypted to different people.
    pub fn message(&self, content: &Entity) -> Result<Message> {
        self.finish(None, content)
    }

    /// The message for the user's own mailbox, as a draft or in Sent. It names the hidden
    /// recipients, so it must never be the one that is sent.
    ///
    /// A draft can have recipients that are not addresses yet. They are left out.
    pub fn own_copy(&self, bcc: &[Address], content: &Entity) -> Result<Message> {
        let addresses = |list: &[Address]| -> Vec<Address> {
            let is_address = |a: &&Address| wire_address(&a.email, true).is_ok();
            list.iter().filter(is_address).cloned().collect()
        };
        let own = Self {
            reply_to: addresses(&self.reply_to),
            to: addresses(&self.to),
            cc: addresses(&self.cc),
            smtputf8: true,
            ..self.clone()
        };
        own.finish(Some(&addresses(bcc)), content)
    }

    fn finish(&self, bcc: Option<&[Address]>, content: &Entity) -> Result<Message> {
        let mut out = String::new();
        self.write(&mut out, bcc, &TimeZone::system())?;
        out.push_str("MIME-Version: 1.0\r\n");
        out.push_str(&content.header);
        out.push_str("\r\n");
        let mut all = Stream::default();
        all.text(out);
        all.append(content.body.clone());
        Ok(Message(all))
    }

    /// All fields that do not describe the content. `bcc` is `None` unless this is for the user's
    /// own copy.
    fn write(&self, out: &mut String, bcc: Option<&[Address]>, zone: &TimeZone) -> Result<()> {
        out.push_str(&format!("Date: {}\r\n", rfc5322_date(self.date, zone)));
        let mut people = |name: &str, list: &[Address]| -> Result<()> {
            if !list.is_empty() {
                let mut field = Field::new(out, name);
                field.addresses(list, self.smtputf8)?;
                field.end();
            }
            Ok(())
        };
        people("From", std::slice::from_ref(&self.from))?;
        people("Reply-To", &self.reply_to)?;
        people("To", &self.to)?;
        people("Cc", &self.cc)?;
        people("Bcc", bcc.unwrap_or_default())?;
        people("Disposition-Notification-To", self.receipt_to.as_slice())?;
        if bcc.is_none() && self.to.is_empty() && self.cc.is_empty() {
            // Some servers refuse a message without any recipient in the header.
            out.push_str("To: undisclosed-recipients:;\r\n");
        }
        let mut subject = Field::new(out, "Subject");
        subject.text(&self.subject);
        subject.end();
        // Ids of others can contain anything. One that does not fit is no use to anybody.
        let own =
            message_id(&self.message_id).unwrap_or_else(|| format!("<{}>", new_message_id("")));
        out.push_str(&format!("Message-ID: {own}\r\n"));
        if let Some(id) = self.in_reply_to.as_deref().and_then(message_id) {
            out.push_str(&format!("In-Reply-To: {id}\r\n"));
        }
        let references: Vec<String> = self
            .references
            .iter()
            .filter_map(|id| message_id(id))
            .collect();
        if !references.is_empty() {
            let mut field = Field::new(out, "References");
            for id in &references {
                field.word(id);
            }
            field.end();
        }
        if self.high_priority {
            out.push_str("Importance: high\r\nX-Priority: 1\r\n");
        }
        if let Some(why) = self.automatic.keyword() {
            out.push_str(&format!("Auto-Submitted: {why}\r\n"));
        }
        if let Some(value) = &self.autocrypt {
            long_field(out, "Autocrypt", &autocrypt(value, self.smtputf8)?);
        }
        Ok(())
    }
}

/// The value of an Autocrypt field with its address as it has to be in a header.
fn autocrypt(value: &str, smtputf8: bool) -> Result<String> {
    let ascii = |attribute: &str| match attribute.split_once('=') {
        Some((name, email)) if name.trim() == "addr" => {
            Ok(format!("addr={}", wire_address(email, smtputf8)?))
        }
        // It may come in lines of its own. Ours are shorter, and every other one would be almost empty.
        Some((name, key)) if name.trim() == "keydata" => {
            let key: String = key.split_ascii_whitespace().collect();
            Ok(format!("keydata={key}"))
        }
        _ => Ok(attribute.trim().to_owned()),
    };
    let attributes: Vec<String> = value.split(';').map(ascii).collect::<Result<_>>()?;
    Ok(attributes.join("; "))
}

/// Length of the first field with its line break.
fn first_field(header: &str) -> usize {
    let mut lines = header.split_inclusive("\r\n");
    let first = lines.next().map_or(0, str::len);
    let folded = lines.take_while(|l| l.starts_with([' ', '\t']));
    first + folded.map(str::len).sum::<usize>()
}

/// A complete message, ready to be sent or stored on a server.
#[derive(Debug, Clone)]
pub struct Message(Stream);

impl Message {
    /// The message in memory. Larger ones than `limit` are an error.
    pub async fn to_bytes(&self, limit: u64) -> Result<Bytes> {
        read_all(self, limit).await
    }
}

#[async_trait]
impl MessageSource for Message {
    fn len(&self) -> u64 {
        self.0.len()
    }

    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        self.0.open().await
    }
}

/// A unique id for a message from this address. It has the domain of the sender, since that of the
/// computer would tell the recipients something about it.
pub fn new_message_id(from: &str) -> String {
    let address = wire_address(from, true).unwrap_or_default();
    let domain = address.rsplit_once('@').map_or("", |(_, d)| d);
    let is_name = domain.contains('.') && domain.is_ascii() && !domain.contains('[');
    format!(
        "{}@{}",
        random(),
        if is_name { domain } else { "mail.invalid" }
    )
}

/// `References` for an answer to `parent` (RFC 5322, 3.6.4).
pub fn reply_references(parent: &MessageHeaders) -> Vec<String> {
    let mut ids = parent.references.clone();
    if ids.is_empty() && parent.in_reply_to.len() == 1 {
        ids.clone_from(&parent.in_reply_to);
    }
    if let Some(id) = &parent.message_id {
        ids.retain(|i| i != id);
        ids.push(id.clone());
    }
    if ids.len() > MAX_REFERENCES {
        ids.drain(1..=ids.len() - MAX_REFERENCES);
    }
    ids
}

/// The subject of an answer: one `Re: `, also after the abbreviations of other languages.
pub fn reply_subject(subject: &str) -> String {
    format!("Re: {}", without_prefixes(subject, REPLY_PREFIXES))
        .trim_end()
        .to_owned()
}

/// The subject of a forwarded message.
pub fn forward_subject(subject: &str) -> String {
    format!("Fwd: {}", without_prefixes(subject, FORWARD_PREFIXES))
        .trim_end()
        .to_owned()
}

const REPLY_PREFIXES: &[&str] = &[
    "re", "aw", "antw", "sv", "vs", "odp", "ynt", "r\u{e9}", "res", "回复", "答复", "回覆",
];
const FORWARD_PREFIXES: &[&str] = &[
    "fwd", "fw", "wg", "tr", "vb", "enc", "doorst", "vl", "pd", "ilt", "i", "rv", "转发", "轉寄",
];

/// Only what stands at the very beginning: `Re: Fwd: x` is an answer to a forwarded message, and
/// stays recognisable as one.
fn without_prefixes<'a>(subject: &'a str, prefixes: &[&str]) -> &'a str {
    let mut rest = subject.trim();
    while let Some((prefix, after)) = rest.split_once([':', '\u{ff1a}']) {
        // `Re[2]:`
        let word = prefix
            .split_once('[')
            .map_or(prefix, |(w, _)| w)
            .trim()
            .to_lowercase();
        if !prefixes.contains(&word.as_str()) {
            break;
        }
        rest = after.trim_start();
    }
    rest
}

fn content_type_field<'a>(out: &'a mut String, value: &str) -> Field<'a> {
    let mut field = Field::new(out, "Content-Type");
    for word in value.split(' ') {
        field.word(word);
    }
    field
}

/// Armored text with the right line ends, whoever wrote it.
fn armor(text: &str) -> String {
    let mut out = text.replace("\r\n", "\n").trim().replace('\n', "\r\n");
    out.push_str("\r\n");
    out
}

trait IntoStream {
    fn into_stream(self) -> Stream;
}

impl IntoStream for String {
    fn into_stream(self) -> Stream {
        let mut stream = Stream::default();
        stream.text(self);
        stream
    }
}

/// 128 bits.
fn random() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `Tue, 1 Jul 2003 10:52:37 +0200`
fn rfc5322_date(date: Timestamp, zone: &TimeZone) -> String {
    let time = jiff::Timestamp::from_second(date)
        .unwrap_or_default()
        .to_zoned_datetime(zone.clone());
    time.strftime("%a, %-d %b %Y %H:%M:%S %z").to_string()
}

/// Whether a stored message can be sent as it is: seven bits, CRLF, no long lines, and nothing a
/// server might change on the way.
async fn is_sendable(source: &dyn MessageSource) -> Result<bool> {
    let mut reader = source.open().await?;
    let mut buf = vec![0; 16 << 10];
    let mut scan = Scan::default();
    loop {
        let n = reader.read(&mut buf).await.map_err(|e| unreadable(&e))?;
        if n == 0 {
            return Ok(scan.line_is_empty() && scan.any);
        }
        if !buf
            .get(..n)
            .unwrap_or_default()
            .iter()
            .all(|b| scan.accepts(*b))
        {
            return Ok(false);
        }
    }
}

#[derive(Default)]
struct Scan {
    column: usize,
    cr: bool,
    from: usize,
    any: bool,
}

impl Scan {
    fn line_is_empty(&self) -> bool {
        self.column == 0 && !self.cr
    }

    fn accepts(&mut self, b: u8) -> bool {
        self.any = true;
        if self.cr {
            self.cr = false;
            self.column = 0;
            self.from = 0;
            return b == b'\n';
        }
        if b == b'\r' {
            self.cr = true;
            return true;
        }
        if self.from == self.column && b"From ".get(self.column) == Some(&b) {
            self.from += 1;
        }
        self.column += 1;
        let fine = b.is_ascii() && b != b'\n' && b != 0;
        fine && self.column < MAX_LINE && self.from < 5
    }
}
