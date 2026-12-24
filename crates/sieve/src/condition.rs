//! Conditions as tests of a script.

use crate::{
    AddressPart, Capabilities, Condition, Text,
    text::{clean, compared, glob, is_plain, pattern, string, strings, words},
};
use std::collections::BTreeSet;

/// Dovecot takes 32 tests within each other, Stalwart 15.
const MAX_DEPTH: usize = 10;
/// No message is larger, and numbers beyond this need not work (RFC 5228, 2.4.1).
const MAX_SIZE: u64 = 0x7fff_ffff;

/// Whatever the search makes of this, it can go on doing so.
const EMPTY: &str = "This filter looks for a text without any letters";

/// Header fields that say where a message was delivered.
const DELIVERED: [&str; 3] = ["Delivered-To", "X-Original-To", "X-Delivered-To"];

/// A test, simplified as far as possible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Test {
    Always,
    Never,
    All(Vec<Test>),
    Any(Vec<Test>),
    Not(Box<Test>),
    /// Something that is compared with texts, one of which has to fit.
    Keys(String, Vec<String>),
    Plain(String),
}

/// Translates for one server, and notes what the result needs and where it differs.
pub(crate) struct Translator<'a> {
    pub caps: &'a Capabilities,
    /// The server knows `variables`, so that `${…}` has a meaning in strings. Stalwart does not
    /// even wait for a script to require them.
    pub variables: bool,
    /// Extensions that are used.
    pub uses: BTreeSet<&'static str>,
    /// What the user should know about a rule that works a little differently.
    pub differences: BTreeSet<&'static str>,
}

/// Why something cannot be done, for the user.
pub(crate) type Reason = String;

/// Fields with nothing but names and addresses.
const PEOPLE: [&str; 9] = [
    "From",
    "Sender",
    "Reply-To",
    "To",
    "Cc",
    "Bcc",
    "Return-Path",
    "Delivered-To",
    "X-Original-To",
];

/// What a text is compared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum With {
    People,
    Files,
    Other,
}

impl Translator<'_> {
    /// Uses an extension if the server has it.
    pub fn need(&mut self, extension: &'static str, otherwise: &str) -> Result<(), Reason> {
        if !self.caps.has(extension) {
            return Err(otherwise.into());
        }
        self.uses.insert(extension);
        Ok(())
    }

    pub fn string(&self, text: &str) -> String {
        string(text, self.variables)
    }

    pub fn condition(&mut self, condition: &Condition) -> Result<Test, Reason> {
        self.translate(condition, 0)
    }

    fn translate(&mut self, condition: &Condition, depth: usize) -> Result<Test, Reason> {
        if depth > MAX_DEPTH {
            return Err("This filter is too complicated for the server".into());
        }
        match condition {
            Condition::All(parts) => {
                let tests = parts.iter().map(|c| self.translate(c, depth + 1));
                Ok(all(tests.collect::<Result<_, _>>()?))
            }
            Condition::Any(parts) => {
                let tests = parts.iter().map(|c| self.translate(c, depth + 1));
                Ok(any(tests.collect::<Result<_, _>>()?))
            }
            Condition::Not(part) => Ok(not(self.translate(part, depth + 1)?)),
            Condition::Header { fields, text } => {
                let is_person = |f: &String| PEOPLE.iter().any(|p| p.eq_ignore_ascii_case(f));
                let with = if fields.iter().all(is_person) {
                    With::People
                } else {
                    With::Other
                };
                let fields = self.fields(fields)?;
                self.compare("header", &fields, text, with)
            }
            Condition::Address { fields, part, text } => {
                let command = match part {
                    AddressPart::All => "address :all",
                    AddressPart::Local => "address :localpart",
                    AddressPart::Domain => "address :domain",
                };
                let fields = self.fields(fields)?;
                self.compare(command, &fields, text, With::People)
            }
            Condition::DeliveredTo(text) => {
                let text = Text::Part(text.clone());
                let fields = strings(&DELIVERED, false);
                let mut tests = vec![self.compare("header", &fields, &text, With::People)?];
                // Some servers note the address in the message only after the filters.
                if self.caps.has("envelope") {
                    self.uses.insert("envelope");
                    tests.push(self.compare("envelope", "\"to\"", &text, With::People)?);
                }
                Ok(any(tests))
            }
            Condition::List(text) => self.list(text),
            Condition::Body(text) => {
                self.need("body", "This server cannot look into the text of a message")?;
                self.differences
                    .insert("On the server, texts and messages that are attached count as well");
                self.compare("body :text", "", text, With::Other)
            }
            Condition::HasAttachment => self.attachment(),
            Condition::Filename(text) => {
                self.need("mime", "This server cannot look at attachments")?;
                let text = Text::Part(text.clone());
                let mut name = |field, parameter| {
                    let command = format!("header :mime :anychild :param {parameter}");
                    self.compare(&command, field, &text, With::Files)
                };
                Ok(any(vec![
                    name("\"Content-Disposition\"", "\"filename\"")?,
                    name("\"Content-Type\"", "\"name\"")?,
                ]))
            }
            Condition::Larger(size) if *size >= MAX_SIZE => Ok(Test::Never),
            Condition::Larger(size) => Ok(Test::Plain(format!("size :over {size}"))),
            Condition::Smaller(size) if *size > MAX_SIZE => Ok(Test::Always),
            Condition::Smaller(size) => Ok(Test::Plain(format!("size :under {size}"))),
            Condition::OnlyHere(what) => Err(format!("The server does not know {}", clean(what))),
        }
    }

    fn fields(&self, fields: &[String]) -> Result<String, Reason> {
        let is_name = |f: &String| {
            !f.is_empty() && f.len() <= 100 && f.bytes().all(|b| b.is_ascii_graphic() && b != b':')
        };
        if fields.is_empty() || !fields.iter().all(is_name) {
            return Err("This filter names a header field that cannot exist".into());
        }
        Ok(strings(fields, self.variables))
    }

    /// `command [match type] of ["text"]`
    fn compare(
        &mut self,
        command: &str,
        of: &str,
        text: &Text,
        with: With,
    ) -> Result<Test, Reason> {
        let of = if of.is_empty() {
            String::new()
        } else {
            format!(" {of}")
        };
        let (own, kind) = match text {
            Text::Words(text) => (text, None),
            Text::Part(text) => (text, Some(":contains")),
            Text::Is(text) => (text, Some(":is")),
        };
        let own = compared(own);
        if own.is_empty() || kind.is_none() && words(&own).is_some_and(|w| w.is_empty()) {
            return Err(EMPTY.into());
        }
        if let Some(kind) = kind.filter(|_| is_plain(&own, with == With::People)) {
            return Ok(Test::Keys(format!("{command} {kind}{of}"), vec![own]));
        }
        if self.caps.has("regex") {
            self.uses.insert("regex");
            let classes = self.caps.knows_characters();
            let (pattern, is_exact) = pattern(text, with == With::Files, classes)?;
            if !is_exact {
                self.differences.insert(
                    "On the server, not all letters with accents are the same as those without, \
                     because the text is so long",
                );
            }
            return Ok(Test::Keys(format!("{command} :regex{of}"), vec![pattern]));
        }
        let Some(kind) = kind else {
            return Err("This server can only look for parts of words, not for whole ones".into());
        };
        if !own.is_ascii() {
            return Err("This server cannot compare letters with accents".into());
        }
        self.differences
            .insert("On the server, a letter with an accent is not the same as the one without");
        Ok(Test::Keys(format!("{command} {kind}{of}"), vec![own]))
    }

    /// The identifier is in angle brackets, after a description that does not count.
    fn list(&mut self, text: &str) -> Result<Test, Reason> {
        let text = clean(text);
        if text.is_empty() {
            return Err(EMPTY.into());
        }
        if !text.is_ascii() {
            return Err("This server cannot compare letters with accents".into());
        }
        let is_there = |key: String| Test::Keys("header :matches \"List-Id\"".into(), vec![key]);
        let without = Test::Keys("header :contains \"List-Id\"".into(), vec![text.clone()]);
        Ok(any(vec![
            is_there(format!("*<*{}*>*", glob(&text))),
            all(vec![not(is_there("*<*>*".into())), without]),
        ]))
    }

    fn attachment(&mut self) -> Result<Test, Reason> {
        self.need("mime", "This server cannot look at attachments")?;
        self.differences.insert(
            "On the server, only files count that the sender has marked as attachments, and documents",
        );
        let documents = [
            "application/pdf",
            "application/zip",
            "application/msword",
            "application/rtf",
            "application/octet-stream",
            "application/vnd.*",
            "application/x-zip*",
        ];
        let marked = "header :mime :anychild :type :is \"Content-Disposition\"";
        let document = "header :mime :anychild :contenttype :matches \"Content-Type\"";
        Ok(any(vec![
            Test::Keys(marked.into(), vec!["attachment".into()]),
            Test::Keys(document.into(), documents.map(Into::into).into()),
        ]))
    }
}

pub(crate) fn all(tests: Vec<Test>) -> Test {
    let mut out = Vec::new();
    for test in tests {
        match test {
            Test::Always => {}
            Test::Never => return Test::Never,
            Test::All(inner) => out.extend(inner),
            test => out.push(test),
        }
    }
    match out.len() {
        0 => Test::Always,
        1 => out.remove(0),
        _ => Test::All(out),
    }
}

pub(crate) fn any(tests: Vec<Test>) -> Test {
    let mut out: Vec<Test> = Vec::new();
    let mut add = |test: Test| {
        // `from:a OR from:b` is one comparison with two texts.
        if let Test::Keys(command, keys) = &test {
            let same = out.iter_mut().find_map(|t| match t {
                Test::Keys(c, k) if c == command => Some(k),
                _ => None,
            });
            if let Some(old) = same {
                old.extend(
                    keys.iter()
                        .filter(|k| !old.contains(k))
                        .cloned()
                        .collect::<Vec<_>>(),
                );
                return;
            }
        }
        out.push(test);
    };
    for test in tests {
        match test {
            Test::Never => {}
            Test::Always => return Test::Always,
            Test::Any(inner) => inner.into_iter().for_each(&mut add),
            test => add(test),
        }
    }
    match out.len() {
        0 => Test::Never,
        1 => out.remove(0),
        _ => Test::Any(out),
    }
}

pub(crate) fn not(test: Test) -> Test {
    match test {
        Test::Always => Test::Never,
        Test::Never => Test::Always,
        Test::Not(inner) => *inner,
        test => Test::Not(Box::new(test)),
    }
}

impl Test {
    /// How many things are looked at.
    pub fn leaves(&self) -> usize {
        match self {
            Self::All(tests) | Self::Any(tests) => tests.iter().map(Self::leaves).sum(),
            Self::Not(test) => test.leaves(),
            _ => 1,
        }
    }

    pub fn write(&self, variables: bool) -> String {
        let list = |tests: &[Self]| {
            let tests: Vec<String> = tests.iter().map(|t| t.write(variables)).collect();
            tests.join(",\r\n    ")
        };
        match self {
            Self::Always => "true".into(),
            Self::Never => "false".into(),
            Self::All(tests) => format!("allof ({})", list(tests)),
            Self::Any(tests) => format!("anyof ({})", list(tests)),
            Self::Not(test) => format!("not {}", test.write(variables)),
            Self::Keys(command, keys) => format!("{command} {}", strings(keys, variables)),
            Self::Plain(test) => test.clone(),
        }
    }
}
