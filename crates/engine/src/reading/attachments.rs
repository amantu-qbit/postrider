//! What the user can save from a message, and under which name.

use super::decoded::Decoded;
use super::resource::MAX_PICTURE;
use pr_types::api::Attachment;
use pr_types::{MessageId, PartRole, RemotePart};

/// Formats that every webview displays, as far as the message says.
pub(super) fn is_web_picture(part: &RemotePart) -> bool {
    let known = [
        "png", "jpeg", "jpg", "pjpeg", "gif", "webp", "avif", "bmp", "x-ms-bmp",
    ];
    part.mime
        .strip_prefix("image/")
        .is_some_and(|sub| known.contains(&sub))
}

/// The name under which a part is shown and saved. It never has a directory in it, and is never empty.
pub(crate) fn file_name(part: &RemotePart) -> String {
    name_of(part.name.as_deref().unwrap_or_default(), &part.mime)
}

/// The same for whoever knows only this much of the part.
pub(crate) fn name_of(given: &str, mime: &str) -> String {
    if mime == "message/rfc822" || mime == "message/global" {
        return message_name(given);
    }
    let given = if given.trim().is_empty() {
        what_it_is(mime)
    } else {
        given
    };
    let name = pr_mime::safe_file_name(given);
    match ending(mime) {
        Some(ending) if !name.contains('.') => format!("{name}.{ending}"),
        _ => name,
    }
}

/// The name of a file with a message in it, from its subject. What follows a dot in there says nothing.
pub(super) fn message_name(subject: &str) -> String {
    let end = subject
        .len()
        .checked_sub(4)
        .and_then(|at| subject.get(at..));
    let name = if end.is_some_and(|end| end.eq_ignore_ascii_case(".eml")) {
        pr_mime::safe_file_name(subject)
    } else {
        // `10/12` is a date or a price, not a file in a folder.
        let subject = subject.trim_start_matches(['.', '/', '\\', ' ']);
        pr_mime::safe_file_name(&format!("{}.eml", subject.replace(['/', '\\'], "_")))
    };
    // There is no subject, or none that can be seen. With this name the file could not be seen either.
    if name.starts_with('.') {
        "message.eml".to_owned()
    } else {
        name
    }
}

/// For what programs attach without a name. `attachment` says nothing in a list of attachments.
fn what_it_is(mime: &str) -> &'static str {
    match mime {
        "message/delivery-status" | "message/global-delivery-status" => "delivery report",
        "message/disposition-notification" | "message/global-disposition-notification" => "receipt",
        "text/rfc822-headers" | "message/global-headers" => "message headers",
        "text/calendar" | "application/ics" => "invite",
        "text/vcard" | "text/x-vcard" => "contact",
        _ => "attachment",
    }
}

/// For files that came without a name, so that the right program opens them. Only types that cannot
/// do anything.
fn ending(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" | "image/pjpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/avif" => "avif",
        "image/bmp" | "image/x-ms-bmp" => "bmp",
        "image/heic" | "image/heif" => "heic",
        "image/tiff" => "tif",
        "application/pdf" => "pdf",
        "application/pgp-encrypted" => "asc",
        "application/pkcs7-mime" | "application/x-pkcs7-mime" => "p7m",
        "text/plain"
        | "text/rfc822-headers"
        | "message/global-headers"
        | "message/delivery-status"
        | "message/global-delivery-status"
        | "message/disposition-notification"
        | "message/global-disposition-notification" => "txt",
        "text/csv" => "csv",
        "text/calendar" | "application/ics" => "ics",
        "text/vcard" | "text/x-vcard" => "vcf",
        "application/zip" => "zip",
        "audio/mpeg" => "mp3",
        "audio/ogg" => "ogg",
        "video/mp4" => "mp4",
        _ => return None,
    })
}

/// As the interface gets it. Whether it is on this device already is for the caller to say.
pub(super) fn describe(
    base: &str,
    message_id: MessageId,
    part: &RemotePart,
    inline: bool,
) -> Attachment {
    let name = file_name(part);
    let is_picture = is_web_picture(part) && part.size <= MAX_PICTURE;
    Attachment {
        message_id,
        part: part.id.clone(),
        dangerous: pr_mime::is_dangerous(&name, &part.mime, &[]),
        name,
        mime: part.mime.clone(),
        size: part.size,
        local: false,
        inline,
        preview_url: is_picture.then(|| pr_mime::part_url(base, message_id, &part.id)),
    }
}

/// What the user can save: the attachments, and pictures that belong to the text without being shown
/// in it.
pub(super) fn of<'a>(
    d: &'a Decoded,
    used: &'a [String],
) -> impl Iterator<Item = (&'a RemotePart, bool)> {
    d.parts.iter().filter_map(|p| {
        let shown = used.contains(&p.id);
        match p.role {
            PartRole::Attachment => Some((p, shown)),
            PartRole::Inline if !shown => Some((p, false)),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(mime: &str, name: Option<&str>) -> RemotePart {
        RemotePart {
            id: "2".into(),
            mime: mime.into(),
            charset: None,
            encoding: pr_types::TransferEncoding::Base64,
            name: name.map(Into::into),
            size: 0,
            content_id: None,
            role: PartRole::Attachment,
            in_text: false,
            in_html: false,
        }
    }

    #[test]
    fn a_name_fits_what_is_in_the_file() {
        for (mime, name, expected) in [
            (
                "application/pdf",
                Some("Rechnung 12.pdf"),
                "Rechnung 12.pdf",
            ),
            ("application/pdf", None, "attachment.pdf"),
            ("image/jpeg", Some("photo"), "photo.jpg"),
            ("application/octet-stream", None, "attachment"),
            ("application/x-msdownload", Some("setup"), "setup"),
            ("message/rfc822", None, "message.eml"),
            ("message/delivery-status", None, "delivery report.txt"),
            ("text/rfc822-headers", Some(""), "message headers.txt"),
            ("text/calendar", None, "invite.ics"),
            (
                "message/rfc822",
                Some("Re: Offer of 3.4"),
                "Re_ Offer of 3.4.eml",
            ),
            (
                "message/rfc822",
                Some("Offer of 10/12"),
                "Offer of 10_12.eml",
            ),
            ("message/rfc822", Some("... and so on"), "and so on.eml"),
            ("message/rfc822", Some("\u{200b}"), "message.eml"),
            ("message/rfc822", Some("/.eml"), "message.eml"),
            ("message/rfc822", Some("kept.EML"), "kept.EML"),
            ("message/rfc822", Some("C:\\mail\\kept.eml"), "kept.eml"),
            (
                "text/plain",
                Some("../../.ssh/authorized_keys"),
                "authorized_keys.txt",
            ),
            ("image/png", Some("a/b\\c.png"), "c.png"),
        ] {
            assert_eq!(file_name(&part(mime, name)), expected, "{mime} {name:?}");
        }
    }

    #[test]
    fn hostile_names_stay_in_their_folder() {
        for name in [
            "..",
            ".",
            "/",
            "C:\\Windows\\system32\\evil.dll",
            "a\0b.txt",
            "invoice\u{202e}fdp.exe",
            "CON",
            "nul.txt",
            " . ",
        ] {
            let name = file_name(&part("application/octet-stream", Some(name)));
            assert!(!name.is_empty() && name != "." && name != "..", "{name:?}");
            assert!(
                !name.contains(['/', '\\', '\0', ':', '\u{202e}']),
                "{name:?}"
            );
            assert_eq!(
                std::path::Path::new(&name).components().count(),
                1,
                "{name:?}"
            );
        }
        let long = file_name(&part("image/png", Some(&"ü".repeat(4000))));
        assert!(long.len() <= 210, "{}", long.len());
    }
}
