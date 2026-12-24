//! Our script, as a file: a mark, what it was made from, and the script itself.
//!
//! The first line has a version and a checksum of everything that follows. If that is not right,
//! somebody has changed the script, for example in the webmail, and we do not overwrite it. The
//! lines after it hold the rules and the automatic reply as JSON. So they can be read again, also
//! by Postrider on another computer.

use crate::{Rule, generate::Generated};
use pr_types::{Error, Result, Vacation};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The name of our script. All others belong to somebody else.
pub(crate) const NAME: &str = "postrider";

const MARK: &str = "# Postrider filters, version ";
/// Of what the lines with the content mean. Whoever changes that counts on.
const VERSION: u32 = 1;
const EXPLANATION: &str = "\
# The mail program Postrider writes this script again whenever its filters or its automatic reply\r
# change. It does not touch it any more if something else changes it. Your own filters are better\r
# kept in a script of their own.\r
";
/// In front of the content.
const DATA: &str = "#: ";
/// Bytes per line, or a few more.
const WIDTH: usize = 160;

/// What our script was made from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Content {
    /// All of them, also those that this server cannot apply.
    pub rules: Vec<Rule>,
    /// Which of them the server did not take, although it should have been able to.
    pub refused: BTreeSet<usize>,
    pub vacation: Vacation,
    pub addresses: Vec<String>,
    /// The script that ours hands over to.
    pub then: Option<String>,
}

/// What stands under our name.
#[derive(Debug, PartialEq)]
pub(crate) enum Ours {
    Nothing,
    /// Written by us, with its checksum.
    Valid(Box<Content>, String),
    /// Somebody has changed it.
    Changed,
    /// Written by a version of Postrider that knows more.
    Newer,
}

/// Lines in front of the script itself.
pub(crate) struct File {
    pub text: String,
    pub checksum: String,
    before: usize,
}

impl File {
    pub fn new(content: &Content, script: &Generated) -> Result<Self> {
        let data = serde_json::to_string(content);
        let data = data.map_err(|_| Error::internal("The filters cannot be written down"))?;
        let mut text = EXPLANATION.to_owned();
        // JSON has no line breaks of its own, so nothing can leave the comment. A space at the end
        // of a line might get lost.
        let mut line = DATA.to_owned();
        for c in data.chars() {
            line.push(c);
            if line.len() >= WIDTH && !c.is_whitespace() {
                text.push_str(&line);
                text.push_str("\r\n");
                DATA.clone_into(&mut line);
            }
        }
        text.push_str(line.trim_end());
        text.push_str("\r\n");
        text.push_str(&script.text);
        let checksum = checksum(&text);
        let text = format!("{MARK}{VERSION}, {checksum}\r\n{text}");
        // Conditions can be nested deeper than JSON may be. What we cannot read again would look
        // as if somebody else had changed it.
        if !matches!(read(&text), Ours::Valid(read, _) if *read == *content) {
            return Err(Error::invalid(
                "One of the filters is too complicated to be stored on the server",
            ));
        }
        let lines = |text: &str| text.matches('\n').count();
        let before = lines(&text) - lines(&script.text);
        Ok(Self {
            text,
            checksum,
            before,
        })
    }

    /// The line of the script itself, which is a part of the file. The first one is 1.
    pub fn line(&self, line: usize) -> Option<usize> {
        line.checked_sub(self.before).filter(|line| *line > 0)
    }
}

/// Spaces at the end of lines, line ends and what follows the last line do not count: servers and
/// editors may have an opinion on them.
fn checksum(text: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    for line in text.trim_end().lines() {
        hasher.update(line.trim_end().as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize().to_hex().chars().take(16).collect()
}

pub(crate) fn read(text: &str) -> Ours {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let mark = first
        .strip_prefix(MARK)
        .and_then(|m| m.trim_end().split_once(", "));
    let Some((Ok(version), noted)) = mark.map(|(v, c)| (v.parse::<u32>(), c)) else {
        return Ours::Changed;
    };
    if checksum(rest) != noted {
        return Ours::Changed;
    }
    if version > VERSION {
        return Ours::Newer;
    }
    let data = rest.lines().filter_map(|l| l.strip_prefix(DATA));
    let data: String = data.map(str::trim_end).collect();
    match serde_json::from_str(&data) {
        Ok(content) => Ours::Valid(Box::new(content), noted.to_owned()),
        // The checksum is no signature, so it may still be something else.
        Err(_) => Ours::Changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Action, Capabilities, Condition,
        generate::{Wishes, generate},
    };
    use pr_types::ErrorKind;

    fn file(content: &Content) -> File {
        let extensions = ["fileinto", "variables", "regex", "body", "mime", "vacation"];
        let caps = Capabilities {
            extensions: extensions.map(Into::into).into(),
            ..Capabilities::default()
        };
        let wishes = Wishes {
            rules: &content.rules,
            vacation: &content.vacation,
            addresses: &content.addresses,
            then: None,
        };
        let script = generate(&wishes, &BTreeSet::new(), &caps).unwrap();
        File::new(content, &script).unwrap()
    }

    fn content() -> Content {
        let nasty = "*/ \"; \r\n discard; # \u{2028} ü \0 }";
        Content {
            rules: vec![Rule {
                id: "1".into(),
                name: nasty.into(),
                condition: Condition::anywhere(&nasty.repeat(5)),
                actions: vec![Action::File("a \"b\"\\".into())],
                stop: true,
                source: nasty.repeat(20),
            }],
            vacation: Vacation {
                message: nasty.into(),
                ..Vacation::default()
            },
            addresses: vec!["a@example.org".into()],
            refused: [3].into(),
            then: Some("roundcube".into()),
        }
    }

    #[test]
    fn what_was_written_is_read() {
        for content in [Content::default(), content()] {
            let file = file(&content);
            let valid = Ours::Valid(Box::new(content), file.checksum.clone());
            assert_eq!(read(&file.text), valid);
            // Everything before the script is a comment.
            let comments = file.text.lines().take(file.before);
            assert!(comments.into_iter().all(|l| l.starts_with('#')));
            assert_eq!(file.line(file.before), None);
            assert_eq!(file.line(file.before + 1), Some(1));
            // What servers do to scripts.
            for text in [
                file.text.replace("\r\n", "\n"),
                file.text.replace("\r\n", "  \r\n"),
                format!("{}\r\n\r\n", file.text),
                file.text.trim_end().to_owned(),
                format!("\u{feff}{}", file.text),
            ] {
                assert_eq!(read(&text), valid);
            }
        }
    }

    #[test]
    fn nothing_is_written_that_cannot_be_read() {
        let nested = |depth| Content {
            rules: vec![Rule {
                condition: (0..depth).fold(Condition::All(Vec::new()), |c, _| {
                    Condition::Not(Box::new(c))
                }),
                ..content().rules.remove(0)
            }],
            ..Content::default()
        };
        let script = |content: &Content| {
            let wishes = Wishes {
                rules: &content.rules,
                vacation: &content.vacation,
                addresses: &[],
                then: None,
            };
            generate(&wishes, &BTreeSet::new(), &Capabilities::default()).unwrap()
        };
        let outcomes = [50, 200].map(|depth| {
            let content = nested(depth);
            File::new(&content, &script(&content))
                .map(drop)
                .map_err(|e| e.kind)
        });
        assert_eq!(outcomes, [Ok(()), Err(ErrorKind::Invalid)]);
    }

    #[test]
    fn changes_are_seen() {
        let text = file(&content()).text;
        for changed in [
            String::new(),
            "keep;".into(),
            text.replacen("version 1", "version x", 1),
            format!("{text}keep;"),
            text.replacen("fileinto", "discard", 1),
            text.replacen("roundcube", "roundcubf", 1),
            text.lines().skip(1).collect(),
            text.lines().take(5).collect(),
        ] {
            assert_eq!(read(&changed), Ours::Changed, "{changed}");
        }
        assert_eq!(
            read(&text.replacen("version 1", "version 2", 1)),
            Ours::Newer
        );
    }

    #[test]
    fn a_checksum_is_no_signature() {
        let rest = format!("{DATA}{}\r\n", "[".repeat(100_000));
        let text = format!("{MARK}1, {}\r\n{rest}", checksum(&rest));
        assert_eq!(read(&text), Ours::Changed);
    }
}
