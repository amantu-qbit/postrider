//! File names and types of attachments.

use crate::charset::truncate_str;
use crate::headers::field::is_reordering;

/// Longest file name in bytes. Most file systems allow 255; there has to be room for ` (12)`.
const MAX_NAME: usize = 200;

/// Reduces a name from a message to one that is safe to show and to use for a file: no
/// directories, control or bidirectional characters, no names that mean something else on Windows.
/// Never empty. The extension stays what it was, since programs are chosen by it.
pub fn safe_file_name(name: &str) -> String {
    // What stands before the last separator is a directory, also on Windows.
    let last = name
        .rsplit(['/', '\\'])
        .find(|p| !p.trim_matches(['.', ' ']).is_empty())
        .unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|c| !c.is_control() && !is_reordering(*c) && !is_invisible(*c))
        .map(|c| match c {
            '"' => '\'',
            // An alternative stream on Windows, or a character that cannot be in a name there.
            ':' | '<' | '>' | '|' | '?' | '*' => '_',
            c if c.is_whitespace() => ' ',
            c => c,
        })
        .collect();
    let mut words = clean
        .split(' ')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // Windows drops these, so that `a.exe.` would become a program.
    words.truncate(words.trim_end_matches(['.', ' ']).len());
    let mut name = words.trim_start().to_owned();
    if name.trim_matches('.').is_empty() {
        return "attachment".to_owned();
    }
    if is_device(&name) {
        name.insert(0, '_');
    }
    if name.len() <= MAX_NAME {
        return name;
    }
    let extension = extension_of(&name)
        .filter(|e| e.len() <= 20)
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let stem = truncate_str(&name, MAX_NAME - extension.len()).trim_end_matches(['.', ' ']);
    format!("{stem}{extension}")
}

/// Characters without a width of their own, which can make two names look the same or hide an
/// extension. Joiners stay, because some scripts and emoji need them.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}' | '\u{2060}'..='\u{2064}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// Names that open a device on Windows, with any extension.
fn is_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let Some(number) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    else {
        return false;
    };
    let mut chars = number.chars();
    let digit = chars
        .next()
        .is_some_and(|c| c.is_ascii_digit() || matches!(c, '\u{b9}' | '\u{b2}' | '\u{b3}'));
    digit && chars.next().is_none()
}

fn extension_of(name: &str) -> Option<&str> {
    name.rsplit_once('.').map(|(_, e)| e)
}

/// Files that run something when they are opened, or tell another program to, by extension.
/// Pages and vector graphics are among them because they can contain scripts.
const DANGEROUS: &[&str] = &[
    // Windows
    "exe",
    "com",
    "scr",
    "pif",
    "bat",
    "cmd",
    "msi",
    "msp",
    "mst",
    "msu",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "appref-ms",
    "cpl",
    "dll",
    "ocx",
    "sys",
    "drv",
    "vb",
    "vbs",
    "vbe",
    "vbscript",
    "js",
    "jse",
    "mjs",
    "ws",
    "wsc",
    "wsf",
    "wsh",
    "sct",
    "shb",
    "shs",
    "ps1",
    "ps1xml",
    "ps2",
    "ps2xml",
    "psc1",
    "psc2",
    "psd1",
    "psm1",
    "msc",
    "msh",
    "msh1",
    "msh2",
    "hta",
    "lnk",
    "url",
    "website",
    "inf",
    "ins",
    "isp",
    "reg",
    "scf",
    "gadget",
    "chm",
    "hlp",
    "job",
    "jnlp",
    "jar",
    "xbap",
    "xll",
    "wll",
    "diagcab",
    "diagcfg",
    "diagpkg",
    "library-ms",
    "search-ms",
    "searchconnector-ms",
    "settingcontent-ms",
    "theme",
    "themepack",
    "desktopthemepack",
    "rdp",
    "iqy",
    "slk",
    "one",
    "onepkg",
    // Pictures of disks hide where the files in them came from.
    "iso",
    "img",
    "vhd",
    "vhdx",
    "udf",
    // Documents with macros, and databases with code
    "docm",
    "dotm",
    "xlsm",
    "xltm",
    "xlam",
    "xlsb",
    "pptm",
    "potm",
    "ppam",
    "ppsm",
    "sldm",
    "accdb",
    "accde",
    "accda",
    "ade",
    "adp",
    "mda",
    "mdb",
    "mde",
    "mdt",
    "mdw",
    "mdz",
    // macOS
    "app",
    "command",
    "tool",
    "dmg",
    "pkg",
    "mpkg",
    "scpt",
    "scptd",
    "applescript",
    "workflow",
    "action",
    "terminal",
    "webloc",
    "fileloc",
    "inetloc",
    "mobileconfig",
    "prefpane",
    "osax",
    // Linux and Android
    "sh",
    "bash",
    "zsh",
    "csh",
    "ksh",
    "fish",
    "run",
    "bin",
    "elf",
    "out",
    "so",
    "ko",
    "appimage",
    "deb",
    "rpm",
    "flatpak",
    "flatpakref",
    "snap",
    "desktop",
    "apk",
    "xapk",
    "ipa",
    // Anywhere
    "py",
    "pyc",
    "pyo",
    "pyw",
    "pyz",
    "pyzw",
    "wsb",
    "appcontent-ms",
    "ppkg",
    "oqy",
    "dqy",
    "rqy",
    "udl",
    "ftploc",
    "xla",
    "pl",
    "rb",
    "php",
    "phar",
    "lua",
    "tcl",
    "class",
    "crx",
    "xpi",
    "vsix",
    "html",
    "htm",
    "xhtml",
    "xht",
    "shtml",
    "mht",
    "mhtml",
    "svg",
    "svgz",
    "xml",
    "xsl",
    "xslt",
    "swf",
];

const DANGEROUS_TYPES: &[&str] = &[
    "application/x-msdownload",
    "application/x-msdos-program",
    "application/x-dosexec",
    "application/x-ms-installer",
    "application/x-msi",
    "application/x-executable",
    "application/x-elf",
    "application/x-sharedlib",
    "application/x-mach-binary",
    "application/x-sh",
    "application/x-shellscript",
    "text/x-sh",
    "text/x-shellscript",
    "application/x-csh",
    "application/x-perl",
    "application/x-python-code",
    "text/x-python",
    "application/x-bat",
    "application/bat",
    "application/hta",
    "application/x-java-archive",
    "application/java-archive",
    "application/x-java-jnlp-file",
    "application/javascript",
    "text/javascript",
    "application/x-javascript",
    "text/vbscript",
    "application/x-ms-shortcut",
    "application/x-desktop",
    "application/x-apple-diskimage",
    "application/vnd.android.package-archive",
    "application/x-debian-package",
    "application/vnd.debian.binary-package",
    "application/x-rpm",
    "text/html",
    "application/xhtml+xml",
    "image/svg+xml",
];

/// Whether opening a file can do more than show its content. `start` is the beginning of the file,
/// of which 64 bytes are enough. The name is the one from [`safe_file_name`].
pub fn is_dangerous(name: &str, mime: &str, start: &[u8]) -> bool {
    let extension = extension_of(name).unwrap_or_default().trim().to_lowercase();
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    DANGEROUS.contains(&extension.as_str())
        || DANGEROUS_TYPES.contains(&mime.as_str())
        || is_program(start)
}

fn is_program(start: &[u8]) -> bool {
    const MAGIC: &[&[u8]] = &[
        b"MZ",
        b"\x7fELF",
        b"#!",
        b"\xfe\xed\xfa\xce",
        b"\xfe\xed\xfa\xcf",
        b"\xce\xfa\xed\xfe",
        b"\xcf\xfa\xed\xfe",
        b"\xca\xfe\xba\xbe",
        b"!<arch>\ndebian",
        b"\xed\xab\xee\xdb",
        // A shortcut of Windows.
        b"\x4c\x00\x00\x00\x01\x14\x02\x00",
        b"[Desktop Entry]",
        b"[InternetShortcut]",
    ];
    let text = start
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(start)
        .trim_ascii_start();
    MAGIC
        .iter()
        .any(|m| start.starts_with(m) || text.starts_with(m))
}

/// The type of a picture that a browser engine shows and that cannot contain anything else, by its
/// first bytes (64 are enough). What a message claims about a picture does not matter.
pub fn image_type(start: &[u8]) -> Option<&'static str> {
    let at = |from: usize, what: &[u8]| start.get(from..).is_some_and(|s| s.starts_with(what));
    if at(0, b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if at(0, b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if at(0, b"GIF87a") || at(0, b"GIF89a") {
        return Some("image/gif");
    }
    if at(0, b"RIFF") && at(8, b"WEBP") {
        return Some("image/webp");
    }
    if at(4, b"ftyp") {
        // The brand comes first or among the compatible ones.
        let (brands, _) = start.get(8..).unwrap_or_default().as_chunks::<4>();
        return brands
            .iter()
            .take(12)
            .any(|b| matches!(b, b"avif" | b"avis"))
            .then_some("image/avif");
    }
    // `BM` alone could be the beginning of a text; the size of the next header is a fixed number.
    let header = start
        .get(14..18)
        .map(|b| b.iter().rev().fold(0u32, |n, b| n << 8 | u32::from(*b)));
    if at(0, b"BM") && matches!(header, Some(12 | 40 | 52 | 56 | 64 | 108 | 124)) {
        return Some("image/bmp");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe() {
        for (name, want) in [
            ("report.pdf", "report.pdf"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\ann\\a b.doc", "a b.doc"),
            ("dir/", "dir"),
            ("..", "attachment"),
            ("", "attachment"),
            (" . ", "attachment"),
            ("a.exe. . ", "a.exe"),
            ("a.txt:evil.exe", "a.txt_evil.exe"),
            ("invoice\u{202e}fdp.exe", "invoicefdp.exe"),
            ("a\u{200b}b\u{feff}.txt", "ab.txt"),
            ("line\r\nbreak\0.txt", "linebreak.txt"),
            ("con", "_con"),
            ("NUL.txt", "_NUL.txt"),
            ("com1.log", "_com1.log"),
            ("com10.log", "com10.log"),
            ("console.log", "console.log"),
            (".profile", ".profile"),
            (
                "Gr\u{fc}\u{df}e \u{1f468}\u{200d}\u{1f469}.txt",
                "Gr\u{fc}\u{df}e \u{1f468}\u{200d}\u{1f469}.txt",
            ),
            ("a<b>\"c\"|d?.txt", "a_b_'c'_d_.txt"),
        ] {
            assert_eq!(safe_file_name(name), want, "{name:?}");
            assert_eq!(safe_file_name(want), want);
        }
    }

    #[test]
    fn long_names_keep_their_extension() {
        let name = safe_file_name(&format!("{}.pdf", "\u{e4}".repeat(300)));
        assert!(
            name.len() <= MAX_NAME && name.ends_with("\u{e4}.pdf"),
            "{name}"
        );
        let name = safe_file_name(&"x.".repeat(300));
        assert!(name.len() <= MAX_NAME && !name.ends_with('.'), "{name}");
        let name = safe_file_name(&format!("a.{}", "x".repeat(300)));
        assert_eq!(name.len(), MAX_NAME);
    }
    #[test]
    fn dangerous_files() {
        for (name, mime, start) in [
            ("a.exe", "application/pdf", &b""[..]),
            ("invoice.pdf.EXE", "", b""),
            ("invoice.pdf", "application/pdf", b"MZ\x90\0"),
            ("script", "text/plain", b"#!/bin/sh"),
            ("x", "text/html; charset=utf-8", b""),
            ("x.docm", "", b""),
            ("invoice.pyzw", "application/octet-stream", b"PK\x03\x04"),
            (
                "link.txt",
                "",
                b"\xef\xbb\xbf\r\n[InternetShortcut]\r\nURL=file://x",
            ),
        ] {
            assert!(is_dangerous(name, mime, start), "{name}");
        }
        for (name, mime, start) in [
            ("a.pdf", "application/pdf", &b"%PDF-1.7"[..]),
            ("a.docx", "application/vnd.openxmlformats", b"PK\x03\x04"),
            ("exe", "application/octet-stream", b"plain"),
            ("notes.txt", "text/plain", b"M"),
            ("photo.jpg", "image/jpeg", b"\xff\xd8\xff"),
        ] {
            assert!(!is_dangerous(name, mime, start), "{name}");
        }
        assert!(
            DANGEROUS
                .iter()
                .all(|e| e.to_lowercase() == **e && !e.starts_with('.'))
        );
    }

    #[test]
    fn pictures_by_their_content() {
        for (start, want) in [
            (&b"\x89PNG\r\n\x1a\n\0\0"[..], Some("image/png")),
            (b"\xff\xd8\xff\xe0", Some("image/jpeg")),
            (b"GIF89a\x01", Some("image/gif")),
            (b"RIFF\x10\0\0\0WEBPVP8 ", Some("image/webp")),
            (b"RIFF\x10\0\0\0WAVE", None),
            (b"\0\0\0\x1cftypavif\0\0\0\0avifmif1", Some("image/avif")),
            (b"\0\0\0\x1cftypmif1\0\0\0\0mif1avif", Some("image/avif")),
            (b"\0\0\0\x1cftypmp42\0\0\0\0mp42isom", None),
            (
                b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0",
                Some("image/bmp"),
            ),
            (b"BMW is a company", None),
            (b"<svg xmlns=", None),
            (b"", None),
        ] {
            assert_eq!(image_type(start), want, "{start:?}");
        }
    }
}
