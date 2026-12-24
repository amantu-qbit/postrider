//! The message that goes out when a filter forwards one: the same that the user would send with
//! "Forward", but marked, so that no other program answers it or forwards it back.
//!
//! What came encrypted leaves encrypted, as an attachment. Nothing in here can decrypt anything.

use super::forward::Order;
use crate::compute::compute;
use crate::filters;
use crate::outbox::Letter;
use crate::session::Session;
use async_trait::async_trait;
use bytes::Bytes;
use pr_mime::{
    Attachment, Automatic, ComposeContext, Content, Message, Original, OutgoingHeaders, Parsed,
    PictureSource, Protection, forward_subject, outgoing_html, part_bytes, quote_forward,
    wire_address,
};
use pr_store::StoredFile;
use pr_types::{
    Address, Envelope, Error, Flags, MessageHeaders, MessageSource, PartRole, RemotePart, Result,
};
use std::collections::HashSet;
use std::io::Cursor;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt};

/// Written by nobody but Postrider, which never forwards a message that has it.
const MARK: &str = "Postrider-Forwarded";
/// Beyond this a header is no header any more.
const LONGEST_HEADER: usize = 256 << 10;
/// With more files or people than these, the original goes along as it is.
const MOST_PARTS: usize = 50;
const MOST_PEOPLE: usize = 100;

/// What is taken from the original.
struct Parts {
    /// Or why the original goes along as it is.
    content: std::result::Result<Content, &'static str>,
    subject: String,
    /// Who gets the answers.
    reply_to: Vec<Address>,
}

/// `None` if the message must not be forwarded, because it could go around in circles.
pub(super) async fn write(
    s: &Session,
    order: &Order,
    original: &StoredFile,
    limit: u64,
) -> Result<Option<Letter>> {
    let accounts = s.store.accounts().await?;
    let account = accounts.iter().find(|a| a.id == order.account);
    let account = account.ok_or_else(|| Error::not_found("This account no longer exists"))?;
    let identity = account
        .identities
        .iter()
        .find(|i| i.is_default)
        .or(account.identities.first());
    let (name, email) = identity.map_or(("", &account.email), |i| (&i.name, &i.email));
    let me = Address::new(Some(name), email);

    let own = super::own_addresses(&accounts);
    let (base, wanted) = (s.options.resource_base.clone(), order.clone());
    let raw: Bytes = original.read_all(limit).await?.into();
    let read = move || read(&raw, &wanted, &own, &base);
    let Some(Parts {
        content,
        subject,
        reply_to,
    }) = compute(read).await?
    else {
        return Ok(None);
    };
    let content = content.unwrap_or_else(|why| {
        let name: String = subject.chars().take(80).collect();
        let whole = Attachment {
            name: format!("{name}.eml"),
            mime: "message/rfc822".into(),
            content_id: None,
            source: Arc::new(original.clone()),
        };
        Content {
            text: Some(format!("{why} It is attached as it came.\n")),
            attachments: vec![whole],
            ..Content::default()
        }
    });

    let to = Address::new(None, &order.to);
    let mut headers = OutgoingHeaders::new(me.clone(), s.now());
    // The outbox recognises a second attempt by the whole Message-ID. The user can choose another identity between
    // the two, but not another address for the account.
    let account = OutgoingHeaders::new(Address::new(None, &account.email), s.now());
    let domain = account
        .message_id
        .rsplit_once('@')
        .map_or("mail.invalid", |(_, domain)| domain);
    headers.message_id = format!("{}@{domain}", order.id);
    headers.smtputf8 = wire_address(&to.email, false).is_err();
    headers.to = vec![to];
    headers.subject = subject;
    headers.reply_to = reply_to;
    headers.automatic = Automatic::Forwarded;
    let message = headers.message(&content.into_entity().await?)?;
    Ok(Some(Letter {
        account_id: order.account,
        envelope: Envelope {
            mail_from: me.email,
            rcpt_to: vec![order.to.clone()],
            require_tls: false,
        },
        message: Arc::new(Marked::new(message)),
        keep: false,
        // Where the server forwards mail, this is how it says that it has.
        related: (!filters::leaves_receipts(s, order.account))
            .then_some((order.message, Flags::FORWARDED)),
    }))
}

fn read(raw: &Bytes, order: &Order, own: &HashSet<String>, resource_base: &str) -> Option<Parts> {
    let mut p = pr_mime::parse_message(raw);
    if goes_in_circles(raw, &p.headers, own, &order.to) {
        return None;
    }
    let mut reply_to = std::mem::take(&mut p.headers.reply_to);
    if reply_to.is_empty() {
        reply_to.clone_from(&p.headers.from);
    }
    // An address that cannot be written into a header must not keep the message from going out.
    reply_to.retain(|a| wire_address(&a.email, false).is_ok());
    reply_to.truncate(10);
    let content = content(raw, &p, order, resource_base);
    Some(Parts {
        content,
        subject: forward_subject(&p.headers.subject),
        reply_to,
    })
}

/// The original quoted, with its files. Or why it cannot be.
fn content(
    raw: &Bytes,
    p: &Parsed,
    order: &Order,
    resource_base: &str,
) -> std::result::Result<Content, &'static str> {
    if is_closed(p) {
        return Err("The forwarded message is encrypted.");
    }
    if p.body.truncated {
        return Err("The forwarded message is too long to be quoted.");
    }
    let context = ComposeContext {
        resource_base,
        related: Some((order.message, &p.parts)),
        ..ComposeContext::default()
    };
    let (nobody, few) = (Address::default(), |all: &[Address]| {
        all.iter().take(MOST_PEOPLE).cloned().collect::<Vec<_>>()
    });
    let original = Original {
        from: p
            .headers
            .from
            .first()
            .or(p.headers.sender.as_ref())
            .unwrap_or(&nobody),
        to: &few(&p.headers.to),
        cc: &few(&p.headers.cc),
        date: p.headers.date.unwrap_or(order.at),
        subject: &p.headers.subject,
        text: p.body.text.as_deref(),
        html: p.body.html.as_deref(),
    };
    let quote = quote_forward(&original, &context);
    let html = outgoing_html("", Some(&quote), &context);

    let is_shown = |part: &RemotePart| {
        html.pictures
            .iter()
            .any(|p| matches!(&p.source, PictureSource::Part { part: id, .. } if *id == part.id))
    };
    let goes_along = |part: &&RemotePart| match part.role {
        PartRole::Attachment | PartRole::Calendar => true,
        PartRole::Inline => !is_shown(part),
        PartRole::Body | PartRole::Plumbing => false,
    };
    let files: Vec<&RemotePart> = p.parts.iter().filter(goes_along).collect();
    // Each of them is looked for in the whole message.
    if files.len() + html.pictures.len() > MOST_PARTS {
        return Err("The forwarded message has too many attachments to be quoted.");
    }
    let mut inline = Vec::with_capacity(html.pictures.len());
    for picture in html.pictures {
        let (name, mime, bytes) = match picture.source {
            PictureSource::Part { part, .. } => {
                let known = p.parts.iter().find(|p| p.id == part);
                let mime = known.map(|p| p.mime.clone()).unwrap_or_default();
                (
                    known.and_then(|p| p.name.clone()),
                    mime,
                    part_bytes(raw, &part).unwrap_or_default(),
                )
            }
            PictureSource::Data { mime, bytes } => (None, mime, bytes),
            PictureSource::Attachment(_) => continue,
        };
        let name = name.unwrap_or_else(|| "picture".into());
        inline.push(Attachment {
            name,
            mime,
            content_id: Some(picture.content_id),
            source: Arc::new(Bytes::from(bytes)),
        });
    }
    let attachments = files.into_iter().map(|part| Attachment {
        name: part.name.clone().unwrap_or_else(|| unnamed(part).into()),
        mime: part.mime.clone(),
        content_id: None,
        source: Arc::new(Bytes::from(part_bytes(raw, &part.id).unwrap_or_default())),
    });
    Ok(Content {
        html: Some(html.html),
        attachments: attachments.collect(),
        inline,
        ..Content::default()
    })
}

fn unnamed(part: &RemotePart) -> &'static str {
    match part.mime.as_str() {
        "message/rfc822" => "message.eml",
        "text/calendar" => "invite.ics",
        _ => "attachment",
    }
}

/// Only its owner can read it, or somebody might have to be asked for that.
fn is_closed(p: &Parsed) -> bool {
    match &p.protection {
        // S/MIME often does not say whether it is only signed. Its text is inside either way.
        Some(Protection::Encrypted { .. } | Protection::Smime { .. }) => true,
        Some(Protection::InlinePgp { encrypted, .. }) => *encrypted,
        Some(Protection::Signed { .. }) | None => false,
    }
}

/// Whether sending this on could go on forever.
fn goes_in_circles(raw: &[u8], h: &MessageHeaders, own: &HashSet<String>, to: &str) -> bool {
    let mut authors = h
        .from
        .iter()
        .chain(&h.sender)
        .map(|a| a.email.to_lowercase());
    // The user's own mail, and what comes from where it would go.
    authors.any(|a| own.contains(&a) || a == to.to_lowercase())
        || field(raw, MARK).is_some()
        // Answers to what was forwarded: reports that it could not be delivered, and people on holiday.
        || h.content_type.as_deref() == Some("multipart/report")
        || field(raw, "Auto-Submitted").is_some_and(|v| {
            ["auto-forwarded", "auto-replied"].iter().any(|word| v.to_ascii_lowercase().starts_with(word))
        })
}

/// The value of the first header field with this name.
fn field(raw: &[u8], name: &str) -> Option<String> {
    let mut found: Option<Vec<u8>> = None;
    for line in raw
        .get(..LONGEST_HEADER)
        .unwrap_or(raw)
        .split(|b| *b == b'\n')
    {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let goes_on = matches!(line.first(), Some(b' ' | b'\t'));
        match &mut found {
            Some(value) if goes_on => value.extend_from_slice(line),
            Some(_) => break,
            None if line.is_empty() => break,
            None => {
                let mut halves = line.splitn(2, |b| *b == b':');
                let is_it = halves
                    .next()
                    .is_some_and(|n| n.trim_ascii_end().eq_ignore_ascii_case(name.as_bytes()));
                found = halves
                    .next()
                    .filter(|_| is_it && !goes_on)
                    .map(<[u8]>::to_vec);
            }
        }
    }
    found.map(|v| String::from_utf8_lossy(&v).trim().to_owned())
}

/// A message with the lines that keep programs from answering it and from sending it back.
struct Marked {
    lines: String,
    message: Message,
}

impl Marked {
    fn new(message: Message) -> Self {
        // Its header says `Auto-Submitted`, which is for everybody (RFC 3834). The first of these is for
        // Exchange, and the second for ourselves in case a server on the way removes the others. Reports of
        // failed delivery are welcome.
        let lines = format!("X-Auto-Response-Suppress: OOF, AutoReply\r\n{MARK}: by a filter\r\n");
        Self { lines, message }
    }
}

#[async_trait]
impl MessageSource for Marked {
    fn len(&self) -> u64 {
        self.lines.len() as u64 + self.message.len()
    }

    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        let lines = Cursor::new(self.lines.clone().into_bytes());
        Ok(Box::new(lines.chain(self.message.open().await?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Whether a message with this head would not be sent on to Bob.
    fn circles(head: &str) -> bool {
        let raw = format!("{head}\r\n\r\nHi\r\n");
        let own = HashSet::from(["me@example.com".to_owned()]);
        let headers = pr_mime::parse_message(raw.as_bytes()).headers;
        goes_in_circles(raw.as_bytes(), &headers, &own, "Bob@Example.org")
    }

    #[test]
    fn only_what_could_come_back_is_not_sent_on() {
        let ann = "From: Ann <ann@example.net>\r\nSubject: Hi";
        assert!(
            !circles(ann)
                && circles("From: me@example.com")
                && circles("From: B <BOB@example.org>")
        );
        for line in [
            "Auto-Submitted: auto-forwarded",
            "auto-submitted:AUTO-REPLIED; owner-email=\"x@example.net\"",
            "Auto-Submitted:\r\n auto-replied (vacation)",
            "Postrider-Forwarded: by a filter",
            "POSTRIDER-FORWARDED:",
            "Sender: ME@example.com",
            "Sender: bob@example.org",
            "Content-Type: multipart/report; report-type=delivery-status; boundary=x",
        ] {
            assert!(circles(&format!("{line}\r\n{ann}")), "{line}");
        }
        // What programs tell the user about is what people have forwarded.
        for line in [
            "Auto-Submitted: no",
            "Auto-Submitted: auto-generated",
            "Precedence: bulk",
            "X-Auto-Submitted: auto-replied",
            "Comments: Auto-Submitted: auto-replied",
        ] {
            assert!(!circles(&format!("{line}\r\n{ann}")), "{line}");
        }
        assert!(
            !circles(&format!("{ann}\r\n\r\nAuto-Submitted: auto-replied")),
            "this is text"
        );
    }

    #[test]
    fn a_header_field_is_found_in_whatever_strangers_write() {
        let raw = b"A: 1\nB : 2\r\n\t3\r\nb: 4\r\n\r\nC: 5";
        assert_eq!(field(raw, "b").as_deref(), Some("2\t3"));
        assert_eq!(
            (field(raw, "C"), field(raw, "a").as_deref()),
            (None, Some("1"))
        );
        assert_eq!(
            (
                field(b"", "a"),
                field(b"\r\n", "a"),
                field(b"a", "a"),
                field(b":", "a")
            ),
            Default::default()
        );
        // A line that continues nothing, and bytes that are no text.
        assert_eq!(
            field(b" a: 1\r\na: \xff\xfe", "a").as_deref(),
            Some("\u{fffd}\u{fffd}")
        );
        // Where a header has no end, there is no point in looking for it.
        let start = Instant::now();
        let endless = [&b"x: ".repeat(8 << 20)[..], b"\r\na: 1"].concat();
        assert_eq!(field(&endless, "a"), None);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }
}
