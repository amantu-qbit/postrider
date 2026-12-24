//! IMAP keywords as labels.
//!
//! A keyword is an atom: no spaces, no brackets, only ASCII. The names of labels are free, so they
//! are encoded like words in mail headers: a space becomes `_`, and what is not allowed becomes
//! `=C3=A4`. Thunderbird writes `_` for spaces, too, and modified UTF-7 for everything outside of
//! ASCII, which is understood as well.
//!
//! Case makes no difference in keywords, and some servers change it, so the id of a label is in
//! lower case, while its name is written as the server does.

use crate::{facts::Facts, wire::names::display};
use pr_types::{Flags, MailboxKind, RemoteMailbox};

/// In front of the id of a keyword label.
pub(crate) const KEYWORD: &str = "kw:";
/// Servers accept much more, but this is no label any more.
const LONGEST: usize = 200;

/// The tags that Thunderbird starts with. Everybody who uses it sees them with these names and
/// colours.
const TAGS: [(&str, &str, &str); 5] = [
    ("$label1", "Important", "#FF0000"),
    ("$label2", "Work", "#FF9900"),
    ("$label3", "Personal", "#009900"),
    ("$label4", "To Do", "#3333FF"),
    ("$label5", "Later", "#993399"),
];

/// The id of the label a keyword stands for. `None` if programs use it among themselves.
pub(crate) fn id_of(keyword: &str) -> Option<String> {
    let key = keyword.to_ascii_lowercase();
    let is_tag = TAGS.iter().any(|(t, ..)| *t == key);
    let internal =
        key.is_empty() || key.starts_with(['$', '\\']) || Flags::from_keyword(&key).is_some();
    (is_tag || !internal).then(|| format!("{KEYWORD}{key}"))
}

/// Whether other programs know this label by its keyword, and have a name of their own for it.
pub(crate) fn is_tag(id: &str) -> bool {
    id.strip_prefix(KEYWORD)
        .is_some_and(|k| TAGS.iter().any(|(t, ..)| *t == k))
}

/// The keyword of a label, if it can be written in a command.
pub(crate) fn of_id(id: &str) -> Option<&str> {
    let is_atom = |b: u8| b.is_ascii_graphic() && !b"(){%*\"\\]".contains(&b);
    id.strip_prefix(KEYWORD)
        .filter(|k| !k.is_empty() && k.len() <= 900 && k.bytes().all(is_atom))
}

/// The label as a mailbox.
pub(crate) fn describe(keyword: &str) -> Option<RemoteMailbox> {
    let remote_id = id_of(keyword)?;
    let key = remote_id.strip_prefix(KEYWORD)?;
    let tag = TAGS.iter().find(|(t, ..)| *t == key);
    Some(RemoteMailbox {
        path: vec![tag.map_or_else(|| name_of(keyword), |(_, name, _)| (*name).to_owned())],
        parent: None,
        stable_id: None,
        role: None,
        kind: MailboxKind::Label,
        selectable: true,
        subscribed: true,
        // Other programs would not find their tags any more.
        can_rename: tag.is_none(),
        can_delete: true,
        total: None,
        unread: None,
        color: tag.map(|(.., color)| (*color).to_owned()),
        remote_id,
    })
}

/// Takes note of how labels are written that the store has from an earlier time, because some
/// servers only know them in lower case.
pub(crate) fn remember(mailboxes: &[RemoteMailbox], facts: &Facts) {
    for m in mailboxes
        .iter()
        .filter(|m| m.remote_id.starts_with(KEYWORD))
    {
        let keyword = m.path.last().and_then(|name| from_name(name));
        if let Some(k) = keyword.filter(|k| id_of(k).as_ref() == Some(&m.remote_id)) {
            facts.set_spelling(&m.remote_id, k);
        }
    }
}

/// The name of a label, from its keyword.
fn name_of(keyword: &str) -> String {
    let mut bytes = Vec::with_capacity(keyword.len());
    let mut rest = keyword.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        let encoded = match after {
            [a, b, after @ ..] if *first == b'=' => hex(*a, *b).map(|byte| (byte, after)),
            _ => None,
        };
        bytes.push(match encoded {
            Some((byte, after)) => {
                rest = after;
                byte
            }
            None if *first == b'_' => b' ',
            None => *first,
        });
    }
    match String::from_utf8(bytes) {
        Ok(name) if !name.trim().is_empty() && !name.contains(char::is_control) => display(&name),
        // Something else that looks similar.
        _ => keyword.to_owned(),
    }
}

fn hex(a: u8, b: u8) -> Option<u8> {
    let digit = |c: u8| char::from(c).to_digit(16);
    u8::try_from(digit(a)?.checked_mul(16)?.checked_add(digit(b)?)?).ok()
}

/// The keyword for a new label. `None` if the name cannot be one.
pub(crate) fn from_name(name: &str) -> Option<String> {
    let name = name.trim();
    let mut out = String::with_capacity(name.len());
    for (i, b) in name.bytes().enumerate() {
        match b {
            b' ' => out.push('_'),
            // `$` in front would make it an internal one, `&` would begin modified UTF-7.
            b'$' if i > 0 => out.push('$'),
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(char::from(b)),
            b'!' | b'\'' | b'+' | b',' | b'-' | b'.' | b'/' | b':' | b';' | b'<' | b'>' | b'?'
            | b'@' | b'^' | b'`' | b'|' | b'~' | b'#' => out.push(char::from(b)),
            _ => out.push_str(&format!("={b:02X}")),
        }
    }
    // The name of a label must not become a flag: a label "junk" would hide its messages.
    if Flags::from_keyword(&out).is_some() {
        out = format!("={:02X}{}", out.bytes().next()?, out.get(1..)?);
    }
    (!out.is_empty() && out.len() <= LONGEST).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(keyword: &str) -> String {
        describe(keyword).unwrap().path.remove(0)
    }

    #[test]
    fn labels_and_other_keywords() {
        assert_eq!(id_of("Work").as_deref(), Some("kw:work"));
        assert_eq!(id_of("$Label1").as_deref(), Some("kw:$label1"));
        for k in [
            "$Junk",
            "junk",
            "NonJunk",
            "$MDNSent",
            "$has_cal",
            "\\Flagged",
            "",
            "$label6",
            "$hasNoAttachment",
        ] {
            assert_eq!(id_of(k), None, "{k}");
        }
        let tag = describe("$LABEL4").unwrap();
        assert_eq!(
            (tag.path, tag.color.as_deref()),
            (vec!["To Do".to_owned()], Some("#3333FF"))
        );
        assert_eq!(of_id("kw:$label1"), Some("$label1"));
        for id in [
            "INBOX",
            "kw:",
            "kw:a b",
            "kw:a\r\nb",
            "kw:(a",
            "kw:ä",
            "kw:\\Deleted",
        ] {
            assert_eq!(of_id(id), None, "{id}");
        }
        assert_eq!(name("Follow_up"), "Follow up");
        assert_eq!(name("&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-"), "Отправленные");
        assert_eq!(name("a=b"), "a=b");
        assert_eq!(name("x=FF"), "x=FF");
        assert_eq!(name("___"), "___");
    }

    #[test]
    fn every_name_comes_back() {
        for n in [
            "Work",
            "To do",
            "Entwürfe & Co.",
            "日本語",
            "a_b",
            "50%",
            "(x) \"y\" \\ {z} * ]",
            "$1000",
            "=C3",
            "&AA-",
            "a=20b",
            "junk",
        ] {
            let keyword = from_name(n).unwrap();
            assert!(
                keyword
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && !b"(){%*\"\\]".contains(&b)),
                "{keyword}"
            );
            assert_eq!(name(&keyword), n, "{keyword}");
            // A server may change the case of all of it.
            assert_eq!(name(&keyword.to_lowercase()), n.to_lowercase(), "{keyword}");
            assert!(id_of(&keyword).is_some());
        }
        assert_eq!(from_name("  "), None);
        assert_eq!(from_name(&"語".repeat(100)), None);
    }
}
