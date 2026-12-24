//! What kind of file it is, as the recipient is told.

/// By extension. What the system thinks a file is depends on what is installed there.
const KNOWN: &[(&str, &str)] = &[
    ("7z", "application/x-7z-compressed"),
    ("aac", "audio/aac"),
    ("avi", "video/x-msvideo"),
    ("csv", "text/csv"),
    ("doc", "application/msword"),
    ("docm", "application/vnd.ms-word.document.macroEnabled.12"),
    (
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    ("eml", "message/rfc822"),
    ("epub", "application/epub+zip"),
    ("flac", "audio/flac"),
    ("gz", "application/gzip"),
    ("heic", "image/heic"),
    ("heif", "image/heif"),
    ("htm", "text/html"),
    ("html", "text/html"),
    ("ics", "text/calendar"),
    ("json", "application/json"),
    ("key", "application/vnd.apple.keynote"),
    ("log", "text/plain"),
    ("m4a", "audio/mp4"),
    ("md", "text/markdown"),
    ("mkv", "video/x-matroska"),
    ("mov", "video/quicktime"),
    ("mp3", "audio/mpeg"),
    ("mp4", "video/mp4"),
    ("msg", "application/vnd.ms-outlook"),
    ("numbers", "application/vnd.apple.numbers"),
    ("odg", "application/vnd.oasis.opendocument.graphics"),
    ("odp", "application/vnd.oasis.opendocument.presentation"),
    ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("oga", "audio/ogg"),
    ("ogg", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("pages", "application/vnd.apple.pages"),
    ("pdf", "application/pdf"),
    ("ppt", "application/vnd.ms-powerpoint"),
    (
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
    ("ps", "application/postscript"),
    ("psd", "image/vnd.adobe.photoshop"),
    ("rar", "application/vnd.rar"),
    ("rtf", "application/rtf"),
    ("svg", "image/svg+xml"),
    ("tar", "application/x-tar"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("txt", "text/plain"),
    ("vcf", "text/vcard"),
    ("wav", "audio/wav"),
    ("webm", "video/webm"),
    ("xls", "application/vnd.ms-excel"),
    ("xlsm", "application/vnd.ms-excel.sheet.macroEnabled.12"),
    (
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    ("xml", "application/xml"),
    ("zip", "application/zip"),
];
const UNKNOWN: &str = "application/octet-stream";
/// They are shown in a text, so whoever says that a file is one of them has to be right.
const SHOWN: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "image/bmp",
];

/// `picture`: what its first bytes say, which nobody can argue with. `said`: what its source calls it.
pub(super) fn of(name: &str, said: &str, picture: Option<&'static str>) -> String {
    if let Some(p) = picture {
        return p.to_owned();
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if let Ok(n) = KNOWN.binary_search_by(|(e, _)| (*e).cmp(&extension))
        && let Some((_, mime)) = KNOWN.get(n)
    {
        return (*mime).to_owned();
    }
    let said = said
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if is_plausible(&said) {
        said
    } else {
        UNKNOWN.to_owned()
    }
}

/// Whether a webview shows it. Files of a draft are only called that if they are.
pub(super) fn is_shown(mime: &str) -> bool {
    SHOWN.contains(&mime)
}

/// A type that a single file can have, and none that would make another program take the message apart.
fn is_plausible(mime: &str) -> bool {
    let Some((top, sub)) = mime.split_once('/') else {
        return false;
    };
    let token = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    let single = matches!(
        top,
        "application" | "audio" | "font" | "image" | "model" | "text" | "video"
    );
    single && token(sub) && !is_shown(mime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_what_its_name_says_unless_it_is_a_picture() {
        assert!(KNOWN.is_sorted(), "it is searched by halves");
        for (name, said, picture, want) in [
            ("a.pdf", "", None, "application/pdf"),
            ("A.PDF", "text/html", None, "application/pdf"),
            ("a.pdf", "", Some("image/png"), "image/png"),
            ("a.png", "image/png", None, UNKNOWN),
            ("a.xyz", "chemical/x-pdb", None, UNKNOWN),
            (
                "a.xyz",
                "application/x-thing; charset=utf-8",
                None,
                "application/x-thing",
            ),
            ("a.xyz", "Application/X-Thing", None, "application/x-thing"),
            ("mail", "message/rfc822", None, UNKNOWN),
            ("mail.eml", "", None, "message/rfc822"),
            ("a", "multipart/mixed; boundary=x", None, UNKNOWN),
            ("a", "text/plain\r\nBcc: x@y.z", None, UNKNOWN),
            ("a", "text/", None, UNKNOWN),
            ("a.", "", None, UNKNOWN),
            ("", "", None, UNKNOWN),
        ] {
            assert_eq!(of(name, said, picture), want, "{name} {said}");
        }
    }
}
