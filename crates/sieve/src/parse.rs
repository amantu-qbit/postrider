//! Reads scripts of other programs, as far as their structure goes (RFC 5228, 2 and 8).

/// More is not written by a program for a person's filters.
const MAX_COMMANDS: usize = 20_000;
/// Deeper than any server allows.
const MAX_DEPTH: usize = 40;

/// A command or a test, which look the same.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Command {
    /// In lower case.
    pub name: String,
    pub arguments: Vec<Argument>,
    pub tests: Vec<Command>,
    pub block: Vec<Command>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Argument {
    /// Without the colon, in lower case.
    Tag(String),
    Number(u64),
    Strings(Vec<String>),
}

/// `None` if this is no script, or if it is a very odd one.
pub(crate) fn parse(script: &str) -> Option<Vec<Command>> {
    let mut parser = Parser {
        rest: script.strip_prefix('\u{feff}').unwrap_or(script),
        next: Token::End,
        left: MAX_COMMANDS,
    };
    parser.advance()?;
    let commands = parser.commands(0)?;
    (parser.next == Token::End).then_some(commands)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Name(String),
    Tag(String),
    Number(u64),
    String(String),
    Sign(char),
    End,
}

struct Parser<'a> {
    rest: &'a str,
    next: Token,
    /// Commands and tests that may still come.
    left: usize,
}

impl Parser<'_> {
    fn commands(&mut self, depth: usize) -> Option<Vec<Command>> {
        let mut commands = Vec::new();
        while let Token::Name(_) = self.next {
            let mut command = self.command(depth)?;
            match self.next {
                Token::Sign(';') => self.advance()?,
                Token::Sign('{') => {
                    self.advance()?;
                    command.block = self.commands(depth + 1)?;
                    self.expect('}')?;
                }
                _ => return None,
            }
            commands.push(command);
        }
        Some(commands)
    }

    /// The part that commands and tests have in common.
    fn command(&mut self, depth: usize) -> Option<Command> {
        self.left = self.left.checked_sub(1)?;
        if depth > MAX_DEPTH {
            return None;
        }
        let Token::Name(name) = std::mem::replace(&mut self.next, Token::End) else {
            return None;
        };
        let mut command = Command {
            name,
            ..Command::default()
        };
        self.advance()?;
        loop {
            let argument = match std::mem::replace(&mut self.next, Token::End) {
                Token::Tag(tag) => Argument::Tag(tag),
                Token::Number(number) => Argument::Number(number),
                Token::String(string) => Argument::Strings(vec![string]),
                Token::Sign('[') => {
                    let mut strings = Vec::new();
                    self.advance()?;
                    while let Token::String(string) = &mut self.next {
                        strings.push(std::mem::take(string));
                        self.advance()?;
                        if self.next != Token::Sign(',') {
                            break;
                        }
                        self.advance()?;
                    }
                    if self.next != Token::Sign(']') {
                        return None;
                    }
                    Argument::Strings(strings)
                }
                other => {
                    self.next = other;
                    break;
                }
            };
            command.arguments.push(argument);
            self.advance()?;
        }
        match self.next {
            Token::Name(_) => command.tests.push(self.command(depth + 1)?),
            Token::Sign('(') => {
                while self.next != Token::Sign(')') {
                    self.advance()?;
                    command.tests.push(self.command(depth + 1)?);
                    if !matches!(self.next, Token::Sign(',' | ')')) {
                        return None;
                    }
                }
                self.advance()?;
            }
            _ => {}
        }
        Some(command)
    }

    fn expect(&mut self, sign: char) -> Option<()> {
        if self.next != Token::Sign(sign) {
            return None;
        }
        self.advance()
    }

    fn advance(&mut self) -> Option<()> {
        self.next = self.token()?;
        Some(())
    }

    fn token(&mut self) -> Option<Token> {
        self.skip_space()?;
        let rest = self.rest;
        let Some(first) = rest.chars().next() else {
            return Some(Token::End);
        };
        let (token, rest) = match first {
            '"' => {
                let (string, rest) = quoted(&rest[1..])?;
                (Token::String(string), rest)
            }
            ':' => {
                let (name, rest) = name(&rest[1..]);
                (Token::Tag(name), rest)
            }
            '0'..='9' => {
                let end = rest
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(rest.len());
                let (digits, mut rest) = rest.split_at(end);
                let mut number: u64 = digits.parse().ok()?;
                for (unit, shift) in [('K', 10), ('M', 20), ('G', 30)] {
                    let small = unit.to_ascii_lowercase();
                    if let Some(after) = rest.strip_prefix([unit, small]) {
                        number = number.checked_mul(1 << shift)?;
                        rest = after;
                        break;
                    }
                }
                (Token::Number(number), rest)
            }
            'a'..='z' | 'A'..='Z' | '_' => {
                let (name, rest) = name(rest);
                match rest.strip_prefix(':').filter(|_| name == "text") {
                    Some(rest) => {
                        let (text, rest) = multi_line(rest)?;
                        (Token::String(text), rest)
                    }
                    None => (Token::Name(name), rest),
                }
            }
            ';' | '{' | '}' | '[' | ']' | '(' | ')' | ',' => (Token::Sign(first), &rest[1..]),
            _ => return None,
        };
        self.rest = rest;
        Some(token)
    }

    /// Skips white space and comments.
    fn skip_space(&mut self) -> Option<()> {
        loop {
            self.rest = self.rest.trim_start();
            if self.rest.starts_with('#') {
                let end = self.rest.find('\n').unwrap_or(self.rest.len());
                self.rest = &self.rest[end..];
            } else if let Some(comment) = self.rest.strip_prefix("/*") {
                self.rest = comment.split_once("*/")?.1;
            } else {
                return Some(());
            }
        }
    }
}

fn name(text: &str) -> (String, &str) {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let end = text.find(|c| !is_part(c)).unwrap_or(text.len());
    let (name, rest) = text.split_at(end);
    (name.to_ascii_lowercase(), rest)
}

/// Up to the closing quote.
fn quoted(text: &str) -> Option<(String, &str)> {
    let mut string = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((string, &text[at + 1..])),
            '\\' => string.push(chars.next()?.1),
            c => string.push(c),
        }
    }
    None
}

/// After `text:`, up to a line with a single dot.
fn multi_line(text: &str) -> Option<(String, &str)> {
    let (first, mut rest) = text.split_once('\n')?;
    let first = first.trim();
    if !(first.is_empty() || first.starts_with('#')) {
        return None;
    }
    let mut string = String::new();
    loop {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let content = line.strip_suffix('\r').unwrap_or(line);
        if content == "." {
            return Some((string, after));
        }
        if after.is_empty() && !rest.contains('\n') {
            return None;
        }
        let content = content
            .strip_prefix('.')
            .filter(|c| c.starts_with('.'))
            .unwrap_or(content);
        string.push_str(content);
        string.push('\n');
        rest = after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As a script again, without anything that does not count.
    fn show(commands: &[Command]) -> String {
        fn one(command: &Command) -> String {
            let mut out = command.name.clone();
            for argument in &command.arguments {
                out += &match argument {
                    Argument::Tag(tag) => format!(" :{tag}"),
                    Argument::Number(number) => format!(" {number}"),
                    Argument::Strings(strings) => format!(" {strings:?}"),
                };
            }
            let tests: Vec<String> = command.tests.iter().map(one).collect();
            match &tests[..] {
                [] => out,
                tests => format!("{out} ({})", tests.join(", ")),
            }
        }
        let mut out = String::new();
        for command in commands {
            out += &one(command);
            out += &match &command.block[..] {
                [] => ";".into(),
                block => format!("{{{}}}", show(block)),
            };
        }
        out
    }

    #[test]
    fn everything_that_scripts_consist_of() {
        for (script, expected) in [
            ("", ""),
            ("# only\r\n/* comments\n # */", ""),
            ("KEEP ;", "keep;"),
            (
                "require [\"a\", \"b\"];if true{stop;}",
                r#"require ["a", "b"];if (true){stop;}"#,
            ),
            (
                "if anyof(not size :over 2M, header :is [\"a\"] \"b\\\"\\\\\") { } else {keep;}",
                r#"if (anyof (not (size :over 2097152), header :is ["a"] ["b\"\\"]));else{keep;}"#,
            ),
            (
                "vacation text: # comment\r\nHello\r\n..dot\r\n.x\r\n\r\n.\r\n;",
                "vacation [\"Hello\\n.dot\\n.x\\n\\n\"];",
            ),
            (
                "redirect \"two\r\nlines\";",
                "redirect [\"two\\r\\nlines\"];",
            ),
            ("a [];", "a [];"),
        ] {
            let commands = parse(script);
            assert_eq!(
                commands.map(|c| show(&c)).as_deref(),
                Some(expected),
                "{script}"
            );
        }
    }

    #[test]
    fn what_is_no_script() {
        for script in [
            "keep",
            "\"x\";",
            "if (true",
            "if true {",
            "}",
            "keep;}",
            "a [\"x\" \"y\"];",
            "a \"x",
            "/* never",
            "vacation text:\r\nnever",
            "vacation text: x\r\n.\r\n;",
            "a (b,);",
            "a (,b);",
            "a 99999999999999999999;",
            "a 99999999999999999G;",
            "a \"\\",
            "é;",
            "a ();",
        ] {
            assert_eq!(parse(script), None, "{script}");
        }
        for (open, close) in [
            ("if not ", "true;"),
            ("if true {", "}"),
            ("a (", ")"),
            ("a [", "]"),
        ] {
            let deep = |n: usize| open.repeat(n) + &close.repeat(n);
            assert_eq!(parse(&deep(100_000)), None);
        }
        assert_eq!(parse(&"a;".repeat(MAX_COMMANDS + 1)), None);
    }

    /// Whatever stands in a script, reading it ends without a panic.
    #[test]
    fn broken_scripts() {
        let script =
            "require [\"a\"]; if allof(header :is \"é\" \"b\", size :over 1K) { text:\r\n.\r\n; }";
        for cut in script.char_indices().map(|(at, _)| at) {
            let _ = parse(&script[..cut]);
            let _ = parse(&script[cut..]);
            for odd in ["\"", "\\", "(", "text:", "/*", "[", "{", "é", ":", "9"] {
                let _ = parse(&format!("{}{odd}{}", &script[..cut], &script[cut..]));
            }
        }
    }
}
