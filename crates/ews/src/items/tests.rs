//! What the properties of an item come to.

use super::headers::{from_properties, lines, original};
use super::parts::{Kind, list};
use super::*;
use crate::xml::Tree;
use pr_types::{PartRole, RemotePart};

fn property(tag: u16, value: &str) -> String {
    format!(
        "<t:ExtendedProperty><t:ExtendedFieldURI PropertyTag=\"0x{tag:x}\" PropertyType=\"String\"/>\
         <t:Value>{value}</t:Value></t:ExtendedProperty>"
    )
}

fn with<R>(element: &str, content: &str, look: impl FnOnce(Element<'_>) -> R) -> R {
    let tree = Tree::of(&format!("<t:{element}>{content}</t:{element}>"), 1 << 20).unwrap();
    look(tree.root().unwrap())
}

fn parts(element: &str, content: &str, size: u64) -> (Kind, Vec<RemotePart>) {
    with(element, content, |item| {
        let kind = Kind::of(item, original(item).as_deref());
        (kind, list(item, kind, size))
    })
}

fn file(id: &str, name: &str, mime: &str, size: u64, more: &str) -> String {
    format!(
        "<t:FileAttachment><t:AttachmentId Id=\"{id}\"/><t:Name>{name}</t:Name>\
         <t:ContentType>{mime}</t:ContentType>{more}<t:Size>{size}</t:Size></t:FileAttachment>"
    )
}

fn attached(files: &[String]) -> String {
    format!(
        "<t:Attachments>{}</t:Attachments><t:HasAttachments>true</t:HasAttachments>",
        files.concat()
    )
}

fn short(parts: &[RemotePart]) -> Vec<(&str, &str, PartRole, u64)> {
    parts
        .iter()
        .map(|p| (p.id.as_str(), p.mime.as_str(), p.role, p.size))
        .collect()
}

#[test]
fn a_text_and_nothing_else() {
    let plain = "<t:HasAttachments>false</t:HasAttachments>".to_owned() + &property(0x1016, "1");
    let (kind, all) = parts("Message", &plain, 700);
    assert_eq!(kind, Kind::Plain);
    assert_eq!(
        short(&all),
        [("body:text", "text/plain", PartRole::Body, 700)]
    );
    assert!(all[0].in_text && all[0].in_html);
    // Without that property the server makes HTML of whatever there is.
    let (_, all) = parts("Message", "<t:HasAttachments>false</t:HasAttachments>", 700);
    assert_eq!(all[0].id, "body:html");
}

#[test]
fn pictures_and_files() {
    let picture = "<t:ContentId>&lt;logo@x&gt;</t:ContentId><t:IsInline>true</t:IsInline>";
    let trap = "../..\\trap:\u{202e}gpj.exe";
    let item = attached(&[
        file("1", "paper.pdf", "application/pdf; name=paper.pdf", 5000, ""),
        file("2", "logo.png", "image/png", 300, picture),
        file("3", trap, "multipart/mixed", 10, ""),
        file("4", "", "", 10, ""),
        // Said to be shown somewhere, but there is nothing to refer to it with.
        file("5", "photo.jpg", "image/jpeg", 20, "<t:IsInline>true</t:IsInline>"),
        "<t:ItemAttachment><t:AttachmentId Id=\"6\"/><t:Name>A talk</t:Name></t:ItemAttachment>".into(),
        "<t:ReferenceAttachment><t:AttachmentId Id=\"7\"/><t:Name>Big.zip</t:Name></t:ReferenceAttachment>".into(),
        "<t:FileAttachment><t:Name>without an id</t:Name></t:FileAttachment>".into(),
    ]);
    let (_, all) = parts("Message", &item, 6000);
    let shown = PartRole::Attachment;
    assert_eq!(
        short(&all),
        [
            ("body:html", "text/html", PartRole::Body, 660),
            ("2", "image/png", PartRole::Inline, 300),
            ("1", "application/pdf", shown, 5000),
            ("3", "application/octet-stream", shown, 10),
            ("4", "application/octet-stream", shown, 10),
            ("5", "image/jpeg", shown, 20),
            ("6", "message/rfc822", shown, 0),
            ("7", "message/external-body", shown, 0),
        ]
    );
    assert_eq!(all[1].content_id.as_deref(), Some("logo@x"));
    assert_eq!(all[6].name.as_deref(), Some("A talk.eml"));
    // Whoever saves the file makes a harmless name of it, and needs to know the original.
    assert_eq!(all[3].name.as_deref(), Some(trap));
    // The server says that there is something, but not what: then nothing is claimed.
    for unclear in ["<t:HasAttachments>true</t:HasAttachments>", ""] {
        assert!(parts("Message", unclear, 10).1.is_empty());
    }
    let many: Vec<String> = (1..5000)
        .map(|n| file(&n.to_string(), "x", "a/b", 1, ""))
        .collect();
    assert!((900..1001).contains(&parts("Message", &attached(&many), 10).1.len()));
}

#[test]
fn what_is_signed_or_encrypted_is_recognised() {
    let class = |class: &str| format!("<t:ItemClass>{class}</t:ItemClass>");
    let sealed = class("IPM.Note.SMIME")
        + &attached(&[file("1", "smime.p7m", "application/pkcs7-mime", 900, "")]);
    let (kind, all) = parts("Message", &sealed, 1000);
    assert_eq!(kind, Kind::Sealed);
    assert_eq!((all.len(), all[0].id.as_str()), (1, "1"));
    assert_eq!(all[0].mime, "application/pkcs7-mime");

    let signed = class("IPM.Note.SMIME.MultipartSigned")
        + &attached(&[file(
            "1",
            "smime.p7s",
            "application/pkcs7-signature",
            90,
            "",
        )]);
    let (kind, all) = parts("Message", &signed, 1000);
    assert_eq!(kind, Kind::Signed { pgp: false });
    assert_eq!(
        (all[0].role, all[1].role),
        (PartRole::Body, PartRole::Plumbing)
    );

    // Exchange has no class for these.
    let encrypted = class("IPM.Note")
        + &attached(&[
            file("1", "", "application/pgp-encrypted", 9, ""),
            file("2", "encrypted.asc", "application/octet-stream", 900, ""),
        ]);
    assert_eq!(parts("Message", &encrypted, 1000).0, Kind::Encrypted);
    let head = |content_type: &str| {
        property(
            0x7d,
            &format!("From: a@x\r\nDate: now\r\nContent-Type: {content_type}\r\nX: y\r\n"),
        )
    };
    for (content_type, expected) in [
        (
            "Multipart/Signed; micalg=pgp-sha512;\r\n\tprotocol=\"application/PGP-Signature\"",
            Kind::Signed { pgp: true },
        ),
        ("multipart/signed; protocol=x", Kind::Signed { pgp: false }),
        ("\r\n multipart/encrypted; boundary=x", Kind::Encrypted),
        (
            "application/x-pkcs7-mime; smime-type=enveloped-data",
            Kind::Sealed,
        ),
        ("multipart/mixed; x=\"multipart/signed\"", Kind::Plain),
    ] {
        assert_eq!(
            parts("Message", &head(content_type), 10).0,
            expected,
            "{content_type}"
        );
    }
}

#[test]
fn invitations_have_one_more_part() {
    let none = "<t:HasAttachments>false</t:HasAttachments>";
    for (element, class, method) in [
        ("MeetingRequest", "", "REQUEST"),
        ("MeetingCancellation", "", "CANCEL"),
        ("MeetingResponse", "", "REPLY"),
        ("Message", "IPM.Schedule.Meeting.Resp.Pos", "REPLY"),
    ] {
        let item = format!("<t:ItemClass>{class}</t:ItemClass>{none}");
        let (kind, all) = parts(element, &item, 100);
        assert_eq!(kind, Kind::Meeting(method));
        let calendar = all.iter().find(|p| p.role == PartRole::Calendar);
        assert_eq!(calendar.map(|p| p.id.as_str()), Some("body:calendar"));
    }
}

#[test]
fn header_lines_as_they_came() {
    let look = |value: &str| {
        with("Message", &property(0x7d, value), |item| {
            original(item).map(|lines| lines.into_owned())
        })
    };
    let real = "From: a@x.org\r\nSubject: s\r\nDate: today\r\n";
    assert_eq!(look(real).as_deref(), Some(real));
    let old = format!("Microsoft Mail Internet Headers Version 2.0\r\n{real}");
    assert_eq!(look(&old).as_deref(), Some(real));
    let more = format!("{real}\r\n--part\r\nContent-Type: text/plain\r\n");
    assert_eq!(
        look(&more).as_deref().map(str::trim_end),
        Some(real.trim_end())
    );
    // A few lines of a draft do not make a header.
    assert_eq!(look("X-Mailer: Outlook\r\nSubject: s\r\n"), None);
    assert_eq!(look(""), None);
    assert!(with("Message", "", |item| original(item).is_none()));
    let endless = format!("{real}X: {}", "\u{e4}".repeat(400_000));
    assert!(look(&endless).is_some_and(|lines| lines.len() <= 256 * 1024));
}

#[test]
fn header_lines_for_the_parser() {
    let bcc = |name: &str, address: &str| {
        format!(
            "<t:BccRecipients><t:Mailbox><t:Name>{name}</t:Name><t:EmailAddress>{address}</t:EmailAddress>\
             <t:RoutingType>SMTP</t:RoutingType></t:Mailbox></t:BccRecipients>"
        )
    };
    let look = |from: &str, item: &str, kind| {
        let out = with("Message", item, |item| lines(from, item, kind));
        String::from_utf8(out.to_vec()).unwrap()
    };
    assert_eq!(
        look("From: a@x\nTo: b@x,\n c@x\n", "", Kind::Plain),
        "From: a@x\r\nTo: b@x,\r\n c@x\r\n"
    );
    // Exchange has taken the message apart and declares something else.
    let sealed = look(
        "Content-Type: multipart/mixed;\r\n boundary=x\r\nFrom: a@x\r\n",
        "",
        Kind::Sealed,
    );
    assert_eq!(
        sealed,
        "From: a@x\r\nContent-Type: application/pkcs7-mime\r\n"
    );
    // Who got a hidden copy is known only in the sender's own mailbox.
    let sent = look("From: a@x\r\n", &bcc("Doe, \"J\"", "j@x.org"), Kind::Plain);
    assert_eq!(sent, "From: a@x\r\nBcc: \"Doe, \\\"J\\\"\" <j@x.org>\r\n");
    let evil = look(
        "From: a@x\r\n",
        &bcc("J&#13;&#10;X-Evil: 1", "j@x.org"),
        Kind::Plain,
    );
    assert_eq!(evil.lines().count(), 2, "{evil}");
    assert!(!look("Bcc: k@x\r\n", &bcc("J", "j@x.org"), Kind::Plain).contains("j@x.org"));
}

#[test]
fn headers_from_properties() {
    let one = |field: &str, name: &str, address: &str, kind: &str| {
        format!(
            "<t:{field}><t:Mailbox><t:Name>{name}</t:Name><t:EmailAddress>{address}</t:EmailAddress>\
             <t:RoutingType>{kind}</t:RoutingType></t:Mailbox></t:{field}>"
        )
    };
    let item = [
        "<t:Subject>Hi &amp; bye</t:Subject><t:DateTimeSent>2026-12-01T10:00:00Z</t:DateTimeSent>",
        "<t:Importance>High</t:Importance><t:InReplyTo>&lt;1@x&gt;</t:InReplyTo>",
        "<t:InternetMessageId>&lt;3@x&gt;</t:InternetMessageId>",
        "<t:References>&lt;0@x&gt;\r\n &lt;1@x&gt;&lt;0@x&gt;</t:References>",
        &one("From", "Anna", "anna@x.org", "SMTP"),
        &one("Sender", "Office", "office@x.org", "SMTP"),
        &one("ReplyTo", "Anna", "anna@x.org", "SMTP"),
        &one("ToRecipients", "bert@x.org", "bert@x.org", "smtp"),
        &one("CcRecipients", "Carl", "/O=ORG/OU=X/CN=CARL", "EX"),
    ]
    .concat();
    let headers = with("Message", &item, |item| from_properties(item, Kind::Plain));
    assert_eq!(headers.subject, "Hi & bye");
    assert_eq!(headers.message_id.as_deref(), Some("3@x"));
    assert_eq!(headers.references, ["0@x", "1@x"]);
    assert_eq!(headers.in_reply_to, ["1@x"]);
    assert_eq!(headers.date, Some(1_796_119_200));
    assert!(headers.high_priority);
    let written = |all: &[pr_types::Address]| -> Vec<(Option<String>, String)> {
        all.iter()
            .map(|a| (a.name.clone(), a.email.clone()))
            .collect()
    };
    let anna = (Some("Anna".to_owned()), "anna@x.org".to_owned());
    assert_eq!(written(&headers.from), [anna]);
    assert_eq!(
        headers.sender.map(|s| s.email).as_deref(),
        Some("office@x.org")
    );
    // It says no more than "From" does.
    assert!(headers.reply_to.is_empty());
    assert_eq!(written(&headers.to), [(None, "bert@x.org".to_owned())]);
    assert!(headers.cc.is_empty(), "nobody outside can write to that");
}

#[test]
fn flags() {
    let look = |content: &str| with("Message", content, super::flags);
    let all = look(
        "<t:IsRead>true</t:IsRead><t:IsDraft>0</t:IsDraft><t:Flag><t:FlagStatus>Flagged</t:FlagStatus></t:Flag>",
    );
    assert_eq!(all.known, Flags::SEEN | Flags::DRAFT | Flags::FLAGGED);
    assert_eq!(all.set, Flags::SEEN | Flags::FLAGGED);
    for (verb, flag) in [
        ("102", Flags::ANSWERED),
        ("103", Flags::ANSWERED),
        ("104", Flags::FORWARDED),
    ] {
        let some = look(&property(0x1081, verb));
        assert_eq!((some.known, some.set), (flag, flag));
    }
    assert_eq!(look(&property(0x1081, "108")).known, Flags::empty());
    // What the server does not say is not known.
    assert_eq!(look("").known, Flags::empty());
}
