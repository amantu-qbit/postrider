//! Cuts a query into brackets, operators, words and phrases.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    From,
    To,
    Cc,
    Bcc,
    DeliveredTo,
    List,
    Subject,
    Filename,
    MessageId,
    Label,
    In,
    Is,
    Has,
    Category,
    Larger,
    Smaller,
    After,
    Before,
    NewerThan,
    OlderThan,
}

const OPERATORS: &[(&str, Op)] = &[
    ("from", Op::From),
    ("to", Op::To),
    ("cc", Op::Cc),
    ("bcc", Op::Bcc),
    ("deliveredto", Op::DeliveredTo),
    ("list", Op::List),
    ("subject", Op::Subject),
    ("filename", Op::Filename),
    ("rfc822msgid", Op::MessageId),
    ("label", Op::Label),
    ("in", Op::In),
    ("is", Op::Is),
    ("has", Op::Has),
    ("category", Op::Category),
    ("size", Op::Larger),
    ("larger", Op::Larger),
    ("larger_than", Op::Larger),
    ("smaller", Op::Smaller),
    ("smaller_than", Op::Smaller),
    ("after", Op::After),
    ("newer", Op::After),
    ("before", Op::Before),
    ("older", Op::Before),
    ("newer_than", Op::NewerThan),
    ("older_than", Op::OlderThan),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Operator<'a> {
    pub op: Op,
    /// As it was typed, without the colon.
    pub name: &'a str,
}

impl<'a> Operator<'a> {
    fn named(name: &'a str) -> Option<Self> {
        let (_, op) = OPERATORS
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        Some(Self { op: *op, name })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part<'a> {
    /// `any`: a brace, between which one of several things has to be true.
    Open {
        any: bool,
    },
    Close,
    Or,
    And,
    /// `-` directly in front of something.
    Not,
    /// With its colon. Its value is the next piece.
    Operator(Operator<'a>),
    /// `exact`: with a sign in front, so it is meant as it is.
    Word {
        text: &'a str,
        exact: bool,
    },
    Quoted {
        text: &'a str,
        closed: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Piece<'a> {
    pub part: Part<'a>,
    /// Where it starts and ends, in bytes.
    pub at: usize,
    pub end: usize,
}

fn is_blank(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

fn is_bracket(c: char) -> bool {
    matches!(c, '(' | ')' | '{' | '}')
}

/// All that keyboards and word processors make of a quotation mark. Any of them ends what another
/// one has begun.
pub(crate) fn is_quote(c: char) -> bool {
    matches!(c, '"' | '“' | '”' | '„' | '‟' | '«' | '»' | '＂')
}

struct Lexer<'a> {
    text: &'a str,
    rest: &'a str,
    out: Vec<Piece<'a>>,
}

pub(super) fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut lexer = Lexer {
        text,
        rest: text,
        out: Vec::new(),
    };
    while let Some(c) = lexer.rest.chars().next() {
        lexer.piece(c);
    }
    lexer.out
}

impl<'a> Lexer<'a> {
    fn at(&self) -> usize {
        self.text.len() - self.rest.len()
    }

    /// The next `length` bytes, which end at a character.
    fn take(&mut self, length: usize) -> &'a str {
        let (taken, rest) = self.rest.split_at(length);
        self.rest = rest;
        taken
    }

    /// Everything up to a character of this kind.
    fn until(&mut self, stop: impl Fn(char) -> bool) -> &'a str {
        let length = self.rest.find(stop).unwrap_or(self.rest.len());
        self.take(length)
    }

    fn push(&mut self, part: Part<'a>, at: usize) {
        let end = self.at();
        self.out.push(Piece { part, at, end });
    }

    /// `c` is the next character.
    fn piece(&mut self, c: char) {
        let at = self.at();
        let mark = match c {
            '(' => Part::Open { any: false },
            '{' => Part::Open { any: true },
            ')' | '}' => Part::Close,
            '|' => Part::Or,
            _ if is_blank(c) => {
                self.until(|c| !is_blank(c));
                return;
            }
            _ if is_quote(c) => return self.quoted(at),
            '-' | '+' => return self.sign(c, at),
            _ => return self.word(at, false),
        };
        self.take(c.len_utf8());
        self.push(mark, at);
    }

    /// Several in a row count as one. On its own it is only a dash or a plus.
    fn sign(&mut self, c: char, at: usize) {
        self.until(|c| !matches!(c, '-' | '+'));
        let Some(next) = self
            .rest
            .chars()
            .next()
            .filter(|n| !is_blank(*n) && !matches!(n, ')' | '}' | '|'))
        else {
            return;
        };
        if c == '-' {
            self.push(Part::Not, at);
        }
        if !is_bracket(next) && !is_quote(next) {
            self.word(self.at(), true);
        }
    }

    fn quoted(&mut self, at: usize) {
        let quote = self.rest.chars().next().map_or(0, char::len_utf8);
        self.take(quote);
        let text = self.until(is_quote);
        let quote = self.rest.chars().next().map_or(0, char::len_utf8);
        self.take(quote);
        self.push(
            Part::Quoted {
                text,
                closed: quote > 0,
            },
            at,
        );
    }

    /// `signed`: a `-` or `+` is directly in front of it.
    fn word(&mut self, at: usize, signed: bool) {
        let start = self.rest;
        let text = self.until(|c| is_blank(c) || is_bracket(c) || is_quote(c) || c == '|');
        // Chinese and Japanese keyboards make a wide colon.
        let operator = text
            .split_once([':', '：'])
            .and_then(|(name, value)| Some((Operator::named(name)?, value)));
        if let Some((operator, value)) = operator {
            self.rest = start;
            self.take(text.len() - value.len());
            self.push(Part::Operator(operator), at);
            return self.value(operator.op);
        }
        let part = match text {
            "OR" if !signed => Part::Or,
            "AND" if !signed => Part::And,
            _ => Part::Word {
                text,
                exact: signed,
            },
        };
        self.push(part, at);
    }

    /// What is directly behind a colon. Brackets and quotation marks there are cut like anywhere.
    fn value(&mut self, op: Op) {
        let at = self.at();
        let text = match op {
            Op::MessageId if self.rest.starts_with('<') => {
                let text = self.until(|c| is_blank(c) || c == '>');
                self.until(|c| c != '>');
                text
            }
            // These may contain brackets, but not begin with one.
            Op::MessageId | Op::Filename if !self.rest.starts_with(is_bracket) => {
                self.balanced(|c| is_quote(c) || c == '|' && op == Op::Filename)
            }
            _ => self.until(|c| is_blank(c) || is_bracket(c) || is_quote(c) || c == '|'),
        };
        if !text.is_empty() {
            self.push(Part::Word { text, exact: false }, at);
        }
    }

    /// Up to a blank, `stop`, or a bracket that was not opened in here.
    fn balanced(&mut self, stop: impl Fn(char) -> bool) -> &'a str {
        let mut open = 0usize;
        let end = self.rest.find(|c| {
            match c {
                '(' | '{' => open += 1,
                ')' | '}' if open == 0 => return true,
                ')' | '}' => open -= 1,
                _ => {}
            }
            is_blank(c) || stop(c)
        });
        self.take(end.unwrap_or(self.rest.len()))
    }
}
