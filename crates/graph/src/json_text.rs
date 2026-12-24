//! One long string out of a JSON document while it comes in.
//!
//! The text of a message is a property of an object. Most are small and read with the whole object,
//! but some have many megabytes, of which only the beginning is wanted, or which go to a file.

use pr_types::{Error, Result};

/// Objects and lists inside of each other. The ones we read have three.
const MAX_DEPTH: usize = 100;
const MAX_KEY: usize = 200;

/// Finds the string at the end of a path of property names and decodes it.
pub(crate) struct TextReader {
    path: &'static [&'static str],
    halves: Halves,
    /// What we are in: `true` for an object, `false` for a list.
    inside: Vec<bool>,
    /// So many of the objects we are in belong to the path.
    on_path: usize,
    /// The last property name, if it can be one of the path.
    key: Vec<u8>,
    expects_key: bool,
    state: State,
    /// The wanted string has been read to its end.
    pub done: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Key,
    /// The one we are looking for.
    Wanted,
    Other,
}

enum State {
    Outside,
    Inside(Role),
    /// After a backslash.
    Escape(Role),
    /// Hex digits of `\u`: how many are still to come, and their value so far.
    Unicode(Role, u8, u16),
}

/// The first half of a character that JSON writes in two.
#[derive(Default)]
struct Halves(Option<u16>);

impl Halves {
    /// The other half did not come.
    fn flush(&mut self, out: &mut Vec<u8>) {
        if self.0.take().is_some() {
            out.extend_from_slice("\u{fffd}".as_bytes());
        }
    }

    fn unit(&mut self, unit: u16, out: &mut Vec<u8>) {
        let mut buffer = [0; 4];
        let c = match (self.0.take(), unit) {
            (Some(high), 0xdc00..=0xdfff) => {
                char::decode_utf16([high, unit]).next().and_then(|c| c.ok())
            }
            (before, _) => {
                if before.is_some() {
                    out.extend_from_slice("\u{fffd}".as_bytes());
                }
                if (0xd800..0xdc00).contains(&unit) {
                    self.0 = Some(unit);
                    return;
                }
                char::from_u32(unit.into())
            }
        };
        out.extend_from_slice(c.unwrap_or('\u{fffd}').encode_utf8(&mut buffer).as_bytes());
    }
}

impl TextReader {
    pub fn new(path: &'static [&'static str]) -> Self {
        Self {
            path,
            halves: Halves::default(),
            inside: Vec::new(),
            on_path: 0,
            key: Vec::new(),
            expects_key: false,
            state: State::Outside,
            done: false,
        }
    }

    /// Appends what this piece of the document has of the string to `out`.
    pub fn push(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let mut at = 0;
        while let Some(&b) = data.get(at) {
            if self.done {
                return Ok(());
            }
            at += 1;
            match self.state {
                State::Outside => self.token(b)?,
                State::Inside(role) => match b {
                    b'\\' => self.state = State::Escape(role),
                    b'"' => {
                        self.halves.flush(out);
                        self.state = State::Outside;
                        self.done = role == Role::Wanted;
                    }
                    _ => {
                        // As much as possible at once.
                        let rest = data.get(at - 1..).unwrap_or_default();
                        let n = rest
                            .iter()
                            .position(|b| matches!(b, b'"' | b'\\'))
                            .unwrap_or(rest.len());
                        self.take(role, rest.get(..n).unwrap_or_default(), out);
                        at += n.saturating_sub(1);
                    }
                },
                State::Escape(role) => {
                    let c: &[u8] = match b {
                        b'u' => {
                            self.state = State::Unicode(role, 4, 0);
                            continue;
                        }
                        b'n' => b"\n",
                        b'r' => b"\r",
                        b't' => b"\t",
                        b'b' => b"\x08",
                        b'f' => b"\x0c",
                        b'"' => b"\"",
                        b'\\' => b"\\",
                        b'/' => b"/",
                        _ => return Err(broken()),
                    };
                    self.take(role, c, out);
                    self.state = State::Inside(role);
                }
                State::Unicode(role, left, value) => {
                    let digit = (b as char).to_digit(16).ok_or_else(broken)?;
                    let value = value << 4 | digit as u16;
                    if left > 1 {
                        self.state = State::Unicode(role, left - 1, value);
                        continue;
                    }
                    if role == Role::Wanted {
                        self.halves.unit(value, out);
                    }
                    self.state = State::Inside(role);
                }
            }
        }
        Ok(())
    }

    fn take(&mut self, role: Role, text: &[u8], out: &mut Vec<u8>) {
        match role {
            Role::Wanted => {
                self.halves.flush(out);
                out.extend_from_slice(text);
            }
            Role::Key if self.key.len() < MAX_KEY => self.key.extend_from_slice(text),
            Role::Key | Role::Other => {}
        }
    }

    fn token(&mut self, b: u8) -> Result<()> {
        // The property we are at leads to the wanted one.
        let fits = |s: &Self| {
            let depth = s.inside.len();
            depth > 0
                && s.on_path == depth
                && s.path
                    .get(depth - 1)
                    .is_some_and(|p| p.as_bytes() == s.key.as_slice())
        };
        match b {
            b'"' if self.expects_key => {
                self.key.clear();
                self.expects_key = false;
                self.state = State::Inside(Role::Key);
            }
            b'"' => {
                let wanted = fits(self) && self.inside.len() == self.path.len();
                self.state = State::Inside(if wanted { Role::Wanted } else { Role::Other });
            }
            b'{' | b'[' => {
                if self.inside.len() >= MAX_DEPTH {
                    return Err(broken());
                }
                let leads = self.inside.is_empty() || fits(self);
                self.inside.push(b == b'{');
                if leads && b == b'{' {
                    self.on_path = self.inside.len();
                }
                self.expects_key = b == b'{';
            }
            b'}' | b']' => {
                self.inside.pop().ok_or_else(broken)?;
                self.on_path = self.on_path.min(self.inside.len());
                self.key.clear();
                self.expects_key = false;
            }
            b',' => self.expects_key = self.inside.last() == Some(&true),
            _ => {}
        }
        Ok(())
    }
}

fn broken() -> Error {
    Error::protocol("Microsoft sent an answer we do not understand")
}

/// JSON may contain halves of characters, which happens when a service cuts off a text after so
/// many units. They are replaced here, so that the rest of the text can be read.
pub(crate) fn mend(json: &str) -> String {
    let unit = |s: &str| {
        s.strip_prefix("\\u")
            .and_then(|s| s.get(..4))
            .and_then(|s| u16::from_str_radix(s, 16).ok())
    };
    let mut out = String::with_capacity(json.len());
    let mut rest = json;
    while let Some(at) = rest.find('\\') {
        let (before, escape) = rest.split_at(at);
        out.push_str(before);
        let low = || {
            escape
                .get(6..)
                .and_then(unit)
                .is_some_and(|u| (0xdc00..0xe000).contains(&u))
        };
        let (len, whole) = match unit(escape) {
            Some(0xd800..=0xdbff) if low() => (12, true),
            Some(0xd800..=0xdfff) => (6, false),
            Some(_) => (6, true),
            // With the character that is escaped, so that the second of two backslashes begins
            // nothing.
            None => (1 + escape.chars().nth(1).map_or(0, char::len_utf8), true),
        };
        let (escape, after) = escape.split_at_checked(len).unwrap_or((escape, ""));
        out.push_str(if whole { escape } else { "\\ufffd" });
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(json: &str, chunk: usize) -> (String, bool) {
        let mut reader = TextReader::new(&["body", "content"]);
        let mut out = Vec::new();
        json.as_bytes()
            .chunks(chunk)
            .for_each(|c| reader.push(c, &mut out).unwrap());
        (String::from_utf8(out).unwrap(), reader.done)
    }

    #[test]
    fn finds_the_right_string() {
        let json = r#"{"@odata.context":"x","content":"no","list":[{"body":{"content":"no"}},"body",["content"]],
            "other":{"body":{"content":"no"}},"body":{"contentType":"html","x":{"content":"no"},
            "content":"yes \"\\\/\n\u00e4\ud83d\ude00\ud83dx\ude00 ü"},"content":"no"}"#;
        for chunk in [1, 2, 3, 10, 1000] {
            let expected = "yes \"\\/\n\u{e4}\u{1f600}\u{fffd}x\u{fffd} \u{fc}";
            assert_eq!(read(json, chunk), (expected.to_owned(), true), "{chunk}");
        }
        for nothing in [
            "",
            "[]",
            r#"{"body":"content"}"#,
            r#"{"body":{"content":null}}"#,
            r#"{"body":[{"content":"x"}]}"#,
        ] {
            assert_eq!(read(nothing, 7), (String::new(), false), "{nothing}");
        }
        assert_eq!(
            read(r#"{"body":{"content":"cut off\u00"#, 5),
            ("cut off".to_owned(), false)
        );
    }

    #[test]
    fn agrees_with_a_real_parser() {
        let mut x = 5u32;
        let mut next = |n: usize| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 16) as usize % n
        };
        for _ in 0..500 {
            let text: String = (0..next(50))
                .map(|_| ['a', '"', '\\', '\n', 'ä', '😀', '\u{1}', '/', '{', ','][next(10)])
                .collect();
            let value = serde_json::json!({"a": [{"b": text}], "body": {"a": {"content": 1}, "content": text}});
            assert_eq!(read(&value.to_string(), 1 + next(20)), (text, true));
        }
    }

    #[test]
    fn hostile_documents() {
        let mut reader = TextReader::new(&["body", "content"]);
        assert!(
            reader
                .push("[".repeat(1000).as_bytes(), &mut Vec::new())
                .is_err()
        );
        for bad in ["}", r#"{"\x"#, r#"{"\uzzzz"#] {
            assert!(
                TextReader::new(&["a"])
                    .push(bad.as_bytes(), &mut Vec::new())
                    .is_err(),
                "{bad}"
            );
        }
        let mut reader = TextReader::new(&["a"]);
        reader
            .push(
                format!("{{\"{}", "k".repeat(100_000)).as_bytes(),
                &mut Vec::new(),
            )
            .unwrap();
        assert!(reader.key.len() <= 100_000);
    }

    #[test]
    fn halves_of_characters() {
        for (json, expected) in [
            (r#""a\ud83d""#, "a\u{fffd}"),
            (r#""\ude00b""#, "\u{fffd}b"),
            (r#""\ud83d\ude00""#, "\u{1f600}"),
            (r#""\\ud83d""#, "\\ud83d"),
            (r#""\u00e4\\\"""#, "\u{e4}\\\""),
        ] {
            assert_eq!(
                serde_json::from_str::<String>(&mend(json)).unwrap(),
                expected,
                "{json}"
            );
        }
    }
}
