//! Cleaning style sheets and `style` attributes.
//!
//! Everything is parsed with a real CSS parser and written again from its tokens. A declaration
//! with a single token that is not allowed disappears as a whole.

use super::color::{self, Look};
use super::quotes::FOLDED;
use super::style::to_px;
use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, ParseError, Parser, ParserState,
    QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, StyleSheetParser, ToCss, Token,
    serialize_identifier, serialize_string,
};
use std::collections::HashSet;
use std::ops::Range;

/// All style sheets of a message together.
const MAX_SHEET: usize = 512 * 1024;
const MAX_NESTING: usize = 8;
/// Longest length in CSS pixels, or in any other unit.
const MAX_LENGTH: f32 = 20_000.0;
/// How far a margin may pull something out of its place, in CSS pixels. Layouts need a little.
const MAX_PULL: f32 = 40.0;

type Error = ParseError<()>;
type Res<T> = Result<T, Error>;

fn reject<T>() -> Res<T> {
    Err(ParseError::custom(()))
}

/// Cleaned CSS.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Css {
    pub text: String,
    /// Declarations that only say what is the default on white paper: black text on white. They
    /// have to go when the message is shown on another background.
    neutral: Vec<Range<usize>>,
    /// Uses colours that need the background the sender had in mind.
    pub designed: bool,
}

impl Css {
    /// The text without neutral declarations.
    pub(crate) fn themed(&self) -> String {
        let mut out = String::with_capacity(self.text.len());
        let mut from = 0;
        for r in &self.neutral {
            out.push_str(self.text.get(from..r.start).unwrap_or_default());
            from = r.end;
        }
        out.push_str(self.text.get(from..).unwrap_or_default());
        out
    }
}

/// Maps the address of a picture to the one to use instead, `None` to leave it out.
pub(crate) type Image<'a> = &'a mut dyn FnMut(&str) -> Option<String>;

/// Cleans the value of a `style` attribute, which can be in a link.
pub(crate) fn declarations(css: &str, link: bool, image: Image<'_>) -> Css {
    let mut out = Css::default();
    let mut input = Parser::new(css);
    Declarations {
        image,
        out: &mut out,
        link,
    }
    .read(&mut input);
    // Not needed at the end, and attributes are repeated thousands of times.
    if out.text.ends_with(';') {
        out.text.pop();
        if let Some(last) = out.neutral.last_mut() {
            last.end = last.end.min(out.text.len());
        }
    }
    out
}

/// What selectors are matched against.
pub(crate) struct Scope<'a> {
    /// Class of the element around the message. No rule reaches beyond it.
    pub class: &'a str,
    /// Class of the element that stands for `<body>`.
    pub body: &'a str,
    /// Put in front of every id.
    pub id_prefix: &'a str,
    /// Classes that occur in the message. Rules for others are left out.
    pub used: &'a HashSet<String>,
}

/// Cleans a style sheet and appends it to `out`. `media` is the attribute of `<style>`.
pub(crate) fn sheet(
    css: &str,
    media: Option<&str>,
    scope: &Scope<'_>,
    image: Image<'_>,
    out: &mut Css,
) {
    let condition = match media.map(str::trim).filter(|m| !m.is_empty()) {
        None => String::new(),
        Some(m) => match media_query(&mut Parser::new(m)) {
            Ok(Some(m)) if m != "all" => m,
            Ok(Some(_)) => String::new(),
            _ => return,
        },
    };
    let start = out.text.len();
    if !condition.is_empty() {
        out.text.push_str("@media ");
        out.text.push_str(&condition);
        out.text.push('{');
    }
    let body = out.text.len();
    let mut rules = Rules {
        scope,
        image,
        out,
        depth: 0,
    };
    let mut input = Parser::new(css);
    for _ in StyleSheetParser::new(&mut input, &mut rules) {}
    if out.text.len() == body {
        out.text.truncate(start);
    } else if !condition.is_empty() {
        out.text.push('}');
    }
}

// ───────────────────────────── Declarations ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Keywords, numbers, colours and calculations.
    Simple,
    /// Strings as well.
    Text,
    /// Pictures as well.
    List,
    Background,
    Color,
    Margin,
}

/// Nothing that takes an element out of the flow is on the list: a message has to stay in its place,
/// below the header that says who wrote it. `content` is missing because text that is not in the
/// document could disguise where a link goes. For the same reason a list has no text of its own as
/// marker.
fn property(name: &str) -> Option<Kind> {
    let kind = match name {
        "background" | "background-color" | "background-image" => Kind::Background,
        "color" => Kind::Color,
        "font" | "font-family" => Kind::Text,
        "list-style" | "list-style-image" => Kind::List,
        "margin" | "margin-bottom" | "margin-left" | "margin-right" | "margin-top" => Kind::Margin,
        "align-content"
        | "align-items"
        | "align-self"
        | "background-clip"
        | "background-origin"
        | "background-position"
        | "background-repeat"
        | "background-size"
        | "border"
        | "border-bottom"
        | "border-bottom-color"
        | "border-bottom-left-radius"
        | "border-bottom-right-radius"
        | "border-bottom-style"
        | "border-bottom-width"
        | "border-collapse"
        | "border-color"
        | "border-left"
        | "border-left-color"
        | "border-left-style"
        | "border-left-width"
        | "border-radius"
        | "border-right"
        | "border-right-color"
        | "border-right-style"
        | "border-right-width"
        | "border-spacing"
        | "border-style"
        | "border-top"
        | "border-top-color"
        | "border-top-left-radius"
        | "border-top-right-radius"
        | "border-top-style"
        | "border-top-width"
        | "border-width"
        | "box-shadow"
        | "box-sizing"
        | "break-after"
        | "break-before"
        | "break-inside"
        | "caption-side"
        | "clear"
        | "column-count"
        | "column-gap"
        | "column-width"
        | "columns"
        | "direction"
        | "display"
        | "empty-cells"
        | "flex"
        | "flex-basis"
        | "flex-direction"
        | "flex-flow"
        | "flex-grow"
        | "flex-shrink"
        | "flex-wrap"
        | "float"
        | "font-size"
        | "font-stretch"
        | "font-style"
        | "font-variant"
        | "font-weight"
        | "gap"
        | "grid-column"
        | "grid-gap"
        | "grid-row"
        | "grid-template-columns"
        | "grid-template-rows"
        | "height"
        | "hyphens"
        | "justify-content"
        | "justify-items"
        | "justify-self"
        | "letter-spacing"
        | "line-height"
        | "list-style-position"
        | "list-style-type"
        | "max-height"
        | "max-width"
        | "min-height"
        | "min-width"
        | "object-fit"
        | "object-position"
        | "opacity"
        | "order"
        | "overflow"
        | "overflow-wrap"
        | "overflow-x"
        | "overflow-y"
        | "padding"
        | "padding-bottom"
        | "padding-left"
        | "padding-right"
        | "padding-top"
        | "page-break-after"
        | "page-break-before"
        | "page-break-inside"
        | "row-gap"
        | "tab-size"
        | "table-layout"
        | "text-align"
        | "text-align-last"
        | "text-decoration"
        | "text-decoration-color"
        | "text-decoration-line"
        | "text-decoration-style"
        | "text-indent"
        | "text-overflow"
        | "text-shadow"
        | "text-transform"
        | "text-wrap-mode"
        | "vertical-align"
        | "visibility"
        | "white-space"
        | "white-space-collapse"
        | "width"
        | "word-break"
        | "word-spacing"
        | "word-wrap" => Kind::Simple,
        _ => return None,
    };
    Some(kind)
}

struct Declarations<'a> {
    image: Image<'a>,
    out: &'a mut Css,
    /// Within a rule for links, whose colour is the app's business.
    link: bool,
}

impl Declarations<'_> {
    fn read(&mut self, input: &mut Parser<'_>) {
        for _ in RuleBodyParser::new(input, self) {}
    }

    fn write(&mut self, name: &str, kind: Kind, input: &mut Parser<'_>) -> Res<()> {
        let start = self.out.text.len();
        self.out.text.push_str(name);
        self.out.text.push(':');
        let mut value = Value {
            kind,
            image: self.image,
            link: self.link,
            look: Look::Safe,
            numbers: Vec::new(),
        };
        value.write(input, &mut self.out.text, 0)?;
        self.out.text.push(';');
        match value.look {
            Look::Neutral => self.out.neutral.push(start..self.out.text.len()),
            Look::Designed if self.link && kind == Kind::Color => {
                self.out.neutral.push(start..self.out.text.len());
            }
            Look::Designed => self.out.designed = true,
            Look::Safe => {}
        }
        Ok(())
    }
}

impl<'i> DeclarationParser<'i> for Declarations<'_> {
    type Declaration = ();
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> Res<()> {
        let name = name.to_ascii_lowercase();
        let Some(kind) = property(&name) else {
            return reject();
        };
        let start = self.out.text.len();
        let result = self.write(&name, kind, input);
        if result.is_err() || self.out.text.len() > MAX_SHEET {
            self.out.text.truncate(start);
            self.out.neutral.retain(|r| r.end <= start);
        }
        result
    }
}

impl AtRuleParser<'_> for Declarations<'_> {
    type Prelude = ();
    type AtRule = ();
    type Error = ();
}

impl QualifiedRuleParser<'_> for Declarations<'_> {
    type Prelude = ();
    type QualifiedRule = ();
    type Error = ();
}

impl RuleBodyItemParser<'_, (), ()> for Declarations<'_> {
    fn parse_declarations(&self) -> bool {
        true
    }
    fn parse_qualified(&self) -> bool {
        false
    }
}

struct Value<'a> {
    kind: Kind,
    image: Image<'a>,
    link: bool,
    look: Look,
    /// Arguments of the colour function being read, and whether they are percentages.
    numbers: Vec<(f32, bool)>,
}

impl Value<'_> {
    fn write(&mut self, input: &mut Parser<'_>, out: &mut String, depth: usize) -> Res<()> {
        let start = out.len();
        let mut gap = false;
        loop {
            let token = match input.next_including_whitespace_and_comments() {
                Ok(Token::WhiteSpace(_) | Token::Comment(_)) => {
                    gap = true;
                    continue;
                }
                Ok(token) => token.clone(),
                Err(_) => break,
            };
            if gap && out.len() > start {
                out.push(' ');
            }
            gap = false;
            match token {
                Token::Delim('!') if depth == 0 && out.len() > start => {
                    input.expect_ident_matching("important")?;
                    if !input.is_exhausted() {
                        return reject();
                    }
                    out.truncate(out.trim_end().len());
                    out.push_str("!important");
                    return Ok(());
                }
                token => self.token(&token, input, out, depth)?,
            }
        }
        if out.len() == start { reject() } else { Ok(()) }
    }

    fn token(
        &mut self,
        token: &Token<'_>,
        input: &mut Parser<'_>,
        out: &mut String,
        depth: usize,
    ) -> Res<()> {
        match token {
            Token::Ident(name) => self.ident(name, out),
            Token::Hash(hex) | Token::IDHash(hex) => {
                let Ok(rgba) = cssparser::color::parse_hash_color(hex.as_bytes()) else {
                    return reject();
                };
                self.see_color(rgba);
                out.push('#');
                out.push_str(hex);
                Ok(())
            }
            Token::QuotedString(s) if self.kind == Kind::Text && s.len() <= 500 => {
                write_string(s, out);
                Ok(())
            }
            _ if self.kind == Kind::Margin && pulls(token) => reject(),
            Token::Number { value, .. } if value.abs() <= 1e7 => {
                self.numbers.push((*value, false));
                write_token(token, out)
            }
            Token::Percentage { unit_value, .. } if unit_value.abs() <= 1e4 => {
                self.numbers.push((*unit_value, true));
                write_token(token, out)
            }
            Token::Dimension { value, unit, .. } if is_unit(unit) && value.abs() <= MAX_LENGTH => {
                self.numbers.push((*value, false));
                write_token(token, out)
            }
            Token::Comma => {
                out.push(',');
                Ok(())
            }
            Token::Delim(c @ ('/' | '+' | '-' | '*')) => {
                out.push(*c);
                Ok(())
            }
            Token::UnquotedUrl(url) => self.url(url, out),
            Token::Function(name) => self.function(&name.to_ascii_lowercase(), input, out, depth),
            Token::ParenthesisBlock if depth > 0 && depth < MAX_NESTING => {
                out.push('(');
                input.parse_nested_block(|i| self.write(i, out, depth + 1))?;
                out.push(')');
                Ok(())
            }
            _ => reject(),
        }
    }

    fn ident(&mut self, name: &str, out: &mut String) -> Res<()> {
        let simple = name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        let text = self.kind == Kind::Text && !name.chars().any(char::is_control);
        if name.len() > 100 || !(simple || text) {
            return reject();
        }
        let lower = name.to_ascii_lowercase();
        match (self.kind, lower.as_str()) {
            (Kind::Color, "windowtext" | "canvastext")
            | (Kind::Background, "window" | "canvas") => self.see(Look::Neutral),
            (Kind::Color | Kind::Background, _) => {
                if let Ok((r, g, b)) = cssparser::color::parse_named_color(name) {
                    self.see_color((r, g, b, 1.0));
                }
            }
            _ => {}
        }
        serialize_identifier(name, out).or_else(|_| reject())
    }

    fn see(&mut self, look: Look) {
        // One declaration can name several colours; the most demanding one counts.
        self.look = match (self.look, look) {
            (Look::Designed, _) | (_, Look::Designed) => Look::Designed,
            (Look::Neutral, _) | (_, Look::Neutral) => Look::Neutral,
            _ => Look::Safe,
        };
    }

    fn see_color(&mut self, rgba: (u8, u8, u8, f32)) {
        match self.kind {
            Kind::Color => self.see(color::of_text(rgba, self.link)),
            Kind::Background => self.see(color::of_background(rgba)),
            _ => {}
        }
    }

    fn url(&mut self, url: &str, out: &mut String) -> Res<()> {
        if !matches!(self.kind, Kind::Background | Kind::List) {
            return reject();
        }
        match (self.image)(url) {
            Some(new) => {
                out.push_str("url(");
                write_string(&new, out);
                out.push(')');
            }
            None => out.push_str("none"),
        }
        if self.kind == Kind::Background {
            self.see(Look::Designed);
        }
        Ok(())
    }

    fn function(
        &mut self,
        name: &str,
        input: &mut Parser<'_>,
        out: &mut String,
        depth: usize,
    ) -> Res<()> {
        if depth >= MAX_NESTING {
            return reject();
        }
        match name {
            "url" => {
                let url = input.parse_nested_block(|i| Ok(i.expect_string()?.to_string()))?;
                return self.url(&url, out);
            }
            "calc" | "clamp" | "color" | "fit-content" | "hsl" | "hsla" | "hwb" | "lab" | "lch"
            | "max" | "min" | "minmax" | "oklab" | "oklch" | "repeat" | "rgb" | "rgba" => {}
            "conic-gradient"
            | "linear-gradient"
            | "radial-gradient"
            | "repeating-linear-gradient"
            | "repeating-radial-gradient"
                if self.kind == Kind::Background =>
            {
                self.see(Look::Designed);
            }
            _ => return reject(),
        }
        out.push_str(name);
        out.push('(');
        self.numbers.clear();
        input.parse_nested_block(|i| self.write(i, out, depth + 1))?;
        out.push(')');
        match name {
            "rgb" | "rgba" => match color::from_rgb(&self.numbers) {
                Some(rgba) => self.see_color(rgba),
                None => self.see(Look::Designed),
            },
            "hsl" | "hsla" => match color::from_hsl(&self.numbers) {
                Some(rgba) => self.see_color(rgba),
                None => self.see(Look::Designed),
            },
            "color" | "hwb" | "lab" | "lch" | "oklab" | "oklch"
                if matches!(self.kind, Kind::Color | Kind::Background) =>
            {
                self.see(Look::Designed);
            }
            _ => {}
        }
        Ok(())
    }
}

/// Whether this is a part of a margin that can move something far outside of its place, like
/// `position`. A length that depends on something else can be any length, and so can the result of
/// a calculation that has a minus in it.
fn pulls(token: &Token<'_>) -> bool {
    match token {
        Token::Dimension { value, unit, .. } => {
            *value < 0.0 && to_px(*value, unit).is_none_or(|px| px < -MAX_PULL)
        }
        Token::Percentage { unit_value, .. } => *unit_value < 0.0,
        Token::Number { value, .. } => *value < 0.0,
        Token::Delim('-') => true,
        _ => false,
    }
}

/// Units that do not depend on the height of the window: the frame of a message is as high as the
/// message, so the two would push each other up.
fn is_unit(unit: &str) -> bool {
    matches!(
        &*unit.to_ascii_lowercase(),
        "px" | "pt"
            | "em"
            | "rem"
            | "ex"
            | "ch"
            | "in"
            | "cm"
            | "mm"
            | "pc"
            | "q"
            | "vw"
            | "fr"
            | "deg"
            | "grad"
            | "rad"
            | "turn"
    )
}

fn write_token(token: &Token<'_>, out: &mut String) -> Res<()> {
    token.to_css(out).or_else(|_| reject())
}

/// Writes a quoted string that contains nothing an HTML parser could take for a tag.
fn write_string(s: &str, out: &mut String) {
    let start = out.len();
    let _ = serialize_string(s, out);
    if out.get(start..).is_some_and(|w| w.contains('<')) {
        let written = out.split_off(start).replace('<', "\\3c ");
        out.push_str(&written);
    }
}

// ───────────────────────────── Rules ─────────────────────────────

struct Rules<'a> {
    scope: &'a Scope<'a>,
    image: Image<'a>,
    out: &'a mut Css,
    depth: usize,
}

struct Selectors {
    text: String,
    /// All of them are about links.
    link: bool,
}

impl<'i> QualifiedRuleParser<'i> for Rules<'_> {
    type Prelude = Option<Selectors>;
    type QualifiedRule = ();
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Res<Self::Prelude> {
        self.selectors(input)
    }

    fn parse_block(
        &mut self,
        selectors: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Res<()> {
        let Some(selectors) = selectors else {
            return Ok(());
        };
        let start = self.out.text.len();
        if start + selectors.text.len() > MAX_SHEET {
            return Ok(());
        }
        self.out.text.push_str(&selectors.text);
        self.out.text.push('{');
        let body = self.out.text.len();
        let link = selectors.link;
        Declarations {
            image: self.image,
            out: self.out,
            link,
        }
        .read(input);
        let end = self.out.text.len();
        if end == body {
            self.out.text.truncate(start);
            return Ok(());
        }
        self.out.text.push('}');
        // A rule with nothing else in it goes as a whole.
        let from = self.out.neutral.partition_point(|r| r.start < body);
        let neutral = self.out.neutral.get(from..).unwrap_or_default();
        if neutral.iter().map(ExactSizeIterator::len).sum::<usize>() == end - body {
            self.out.neutral.truncate(from);
            self.out.neutral.push(start..end + 1);
        }
        Ok(())
    }
}

impl<'i> AtRuleParser<'i> for Rules<'_> {
    type Prelude = Option<String>;
    type AtRule = ();
    type Error = ();

    fn parse_prelude(&mut self, name: CowRcStr<'i>, input: &mut Parser<'i>) -> Res<Self::Prelude> {
        // No other at-rule is needed. Fonts and imports would load from the network.
        if !name.eq_ignore_ascii_case("media") || self.depth >= 3 {
            return reject();
        }
        media_query(input)
    }

    fn parse_block(
        &mut self,
        condition: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Res<()> {
        let Some(condition) = condition else {
            return Ok(());
        };
        let start = self.out.text.len();
        self.out.text.push_str("@media ");
        self.out.text.push_str(&condition);
        self.out.text.push('{');
        let body = self.out.text.len();
        let depth = self.depth + 1;
        let mut inner = Rules {
            scope: self.scope,
            image: self.image,
            out: self.out,
            depth,
        };
        for _ in StyleSheetParser::new(input, &mut inner) {}
        if self.out.text.len() == body {
            self.out.text.truncate(start);
        } else {
            self.out.text.push('}');
        }
        Ok(())
    }
}

/// Cleans a media query list. `None` if it can never apply here.
fn media_query(input: &mut Parser<'_>) -> Res<Option<String>> {
    let mut out = String::new();
    let mut gap = false;
    let mut never = false;
    loop {
        let token = match input.next_including_whitespace_and_comments() {
            Ok(Token::WhiteSpace(_) | Token::Comment(_)) => {
                gap = true;
                continue;
            }
            Ok(token) => token.clone(),
            Err(_) => break,
        };
        if gap && !out.is_empty() {
            out.push(' ');
        }
        gap = false;
        match token {
            Token::Ident(name) if is_word(&name) => out.push_str(&name.to_ascii_lowercase()),
            Token::Comma => out.push(','),
            Token::ParenthesisBlock => {
                out.push('(');
                never |= input.parse_nested_block(|i| media_feature(i, &mut out))?;
                out.push(')');
            }
            _ => return reject(),
        }
        if out.len() > 2000 {
            return reject();
        }
    }
    if out.is_empty() {
        out.push_str("all");
    }
    Ok((!never).then_some(out))
}

/// Writes one feature. Returns whether the rules inside must not apply: the app decides about dark
/// colours, and the height of the frame is that of the message.
fn media_feature(input: &mut Parser<'_>, out: &mut String) -> Res<bool> {
    let name = input.expect_ident()?.to_ascii_lowercase();
    if !is_word(&name) {
        return reject();
    }
    if input.is_exhausted() {
        out.push_str(&name);
        return Ok(false);
    }
    input.expect_colon()?;
    if name == "prefers-color-scheme" {
        let light = input.expect_ident()?.eq_ignore_ascii_case("light");
        out.push_str("min-width:0");
        return Ok(!light);
    }
    out.push_str(&name);
    out.push(':');
    loop {
        match input.next().cloned() {
            Ok(Token::Ident(v)) if is_word(&v) => out.push_str(&v),
            Ok(Token::Delim('/')) => out.push('/'),
            Ok(t @ Token::Number { .. }) => write_token(&t, out)?,
            Ok(ref t @ Token::Dimension { ref unit, .. }) if is_word(unit) => write_token(t, out)?,
            Ok(_) => return reject(),
            Err(_) => break,
        }
    }
    let tall = name.contains("height") || name.contains("aspect-ratio") || name == "orientation";
    Ok(tall)
}

fn is_word(s: &str) -> bool {
    s.len() <= 60 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A compound selector such as `a.big:hover`.
#[derive(Default)]
struct Compound {
    tag: Option<String>,
    rest: String,
    /// There is a class or an id in it.
    named: bool,
    /// Stands for the element around the message.
    root: bool,
    /// Requires something the message does not have.
    never: bool,
    link: bool,
}

impl Rules<'_> {
    /// Reads a selector list. `None` if none of them can match anything. An error, which drops the
    /// rule as browsers would, if there is something unknown in it.
    fn selectors(&self, input: &mut Parser<'_>) -> Res<Option<Selectors>> {
        let mut text = String::new();
        let mut link = true;
        // The combinator that follows each compound.
        let mut complex: Vec<(Compound, char)> = Vec::new();
        let mut done = false;
        while !done {
            input.skip_whitespace();
            let compound = self.compound(input, true)?;
            let mut combinator = '\0';
            loop {
                let state = input.state();
                match input.next_including_whitespace() {
                    Ok(Token::WhiteSpace(_)) if combinator == '\0' => combinator = ' ',
                    Ok(Token::WhiteSpace(_)) => {}
                    Ok(Token::Delim(c @ ('>' | '+' | '~'))) if matches!(combinator, '\0' | ' ') => {
                        combinator = *c;
                        input.skip_whitespace();
                        break;
                    }
                    Ok(Token::Comma) if matches!(combinator, '\0' | ' ') => {
                        combinator = ',';
                        break;
                    }
                    Err(_) => {
                        done = true;
                        combinator = ',';
                        break;
                    }
                    // The start of the next compound.
                    Ok(_) if combinator == ' ' => {
                        input.reset(&state);
                        break;
                    }
                    Ok(_) => return reject(),
                }
            }
            complex.push((compound, combinator));
            if complex.len() > 30 {
                return reject();
            }
            if combinator == ',' {
                let selector = std::mem::take(&mut complex);
                if !selector.iter().any(|(c, _)| c.never) {
                    link &= selector.last().is_some_and(|(c, _)| c.link);
                    if !text.is_empty() {
                        text.push(',');
                    }
                    self.write(&selector, &mut text);
                }
            }
        }
        Ok((!text.is_empty()).then_some(Selectors { text, link }))
    }

    /// Confines a selector to the message.
    fn write(&self, selector: &[(Compound, char)], out: &mut String) {
        out.push('.');
        out.push_str(self.scope.class);
        // Whatever comes before the body or the root says something about the page around it.
        let is_body = |c: &Compound| c.tag.as_deref() == Some("body");
        let start = selector.iter().rposition(|(c, _)| c.root || is_body(c));
        let mut rest = selector.get(start.unwrap_or(0)..).unwrap_or_default();
        if let (Some(_), Some(((first, combinator), more))) = (start, rest.split_first()) {
            if !first.root {
                // Weighs as much as the type selector it replaces.
                out.push_str(" div:where(.");
                out.push_str(self.scope.body);
                out.push(')');
            }
            out.push_str(&first.rest);
            if more.is_empty() {
                return;
            }
            // The body is not a child of the root here, but close enough for `html > body`, which
            // has been reduced to `body` already.
            out.push(if first.root { ' ' } else { *combinator });
            rest = more;
        } else {
            out.push(' ');
        }
        for (i, (c, combinator)) in rest.iter().enumerate() {
            let tag = c.tag.as_deref().unwrap_or_default();
            out.push_str(tag);
            if tag == "div" {
                // The one that takes the place of the body was none to the sender.
                out.push_str(":where(:not(.");
                out.push_str(self.scope.body);
                out.push_str("))");
            }
            if !c.named && matches!(tag, "" | "*" | "details" | "summary") {
                // Nor did they know the button that unfolds a quote, and must not hide it.
                out.push_str(&format!(":where(:not(.{FOLDED},.{FOLDED}>summary))"));
            }
            out.push_str(&c.rest);
            if i + 1 < rest.len() {
                out.push(*combinator);
            }
        }
    }

    fn compound(&self, input: &mut Parser<'_>, check_classes: bool) -> Res<Compound> {
        let mut c = Compound::default();
        let mut empty = true;
        loop {
            let state = input.state();
            let token = match input.next_including_whitespace() {
                Ok(token) => token.clone(),
                Err(_) => break,
            };
            match token {
                Token::Ident(tag) if empty => {
                    let tag = tag.to_ascii_lowercase();
                    if !tag.bytes().all(|b| b.is_ascii_alphanumeric()) {
                        return reject();
                    }
                    c.root = tag == "html";
                    c.link = tag == "a";
                    c.tag = Some(tag);
                }
                Token::Delim('*') if empty => c.tag = Some("*".into()),
                Token::Delim('.') => {
                    let class = input.expect_ident_including_whitespace()?;
                    c.named = true;
                    c.never |= check_classes && !self.scope.used.contains(&*class);
                    c.link |= class.to_ascii_lowercase().contains("hyperlink");
                    c.rest.push('.');
                    write_ident(&class, &mut c.rest)?;
                }
                Token::IDHash(id) => {
                    c.named = true;
                    c.rest.push('#');
                    write_ident(&format!("{}{id}", self.scope.id_prefix), &mut c.rest)?;
                }
                Token::SquareBracketBlock => {
                    c.never |= input.parse_nested_block(|i| attribute(i, &mut c.rest))?;
                }
                Token::Colon => self.pseudo(input, &mut c)?,
                _ => {
                    input.reset(&state);
                    break;
                }
            }
            empty = false;
            if c.rest.len() > 1000 {
                return reject();
            }
        }
        if empty { reject() } else { Ok(c) }
    }

    fn pseudo(&self, input: &mut Parser<'_>, c: &mut Compound) -> Res<()> {
        let mut element = false;
        let mut token = input.next_including_whitespace()?.clone();
        if token == Token::Colon {
            element = true;
            token = input.next_including_whitespace()?.clone();
        }
        match token {
            Token::Ident(name) => {
                let name = name.to_ascii_lowercase();
                match (name.as_str(), element) {
                    ("first-line" | "first-letter", _) => c.rest.push_str("::"),
                    ("link" | "visited" | "any-link" | "hover" | "active", false) => {
                        c.link |= name != "hover" && name != "active";
                        c.rest.push(':');
                    }
                    (
                        "focus" | "first-child" | "last-child" | "only-child" | "first-of-type"
                        | "last-of-type" | "only-of-type" | "empty",
                        false,
                    ) => c.rest.push(':'),
                    ("root", false) => {
                        c.root = true;
                        return Ok(());
                    }
                    // Known to browsers, but there is nothing like it in a message.
                    (
                        "checked" | "disabled" | "enabled" | "target" | "focus-within"
                        | "focus-visible" | "read-only" | "required" | "invalid",
                        false,
                    )
                    | ("before" | "after", _)
                    | ("marker" | "selection" | "placeholder" | "backdrop", true) => {
                        c.never = true;
                        return Ok(());
                    }
                    (n, true) if n.starts_with("-webkit-") => {
                        c.never = true;
                        return Ok(());
                    }
                    _ => return reject(),
                }
                c.rest.push_str(&name);
                Ok(())
            }
            Token::Function(name) if !element => {
                let name = name.to_ascii_lowercase();
                match name.as_str() {
                    "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                        let (a, b) = input.parse_nested_block(|i| Ok(cssparser::parse_nth(i)?))?;
                        c.rest.push_str(&format!(":{name}({a}n{b:+})"));
                        Ok(())
                    }
                    "not" => {
                        let inner = input.parse_nested_block(|i| {
                            i.skip_whitespace();
                            let inner = self.compound(i, false)?;
                            i.skip_whitespace();
                            Ok(inner)
                        })?;
                        if inner.root {
                            return reject();
                        }
                        c.rest.push_str(":not(");
                        c.rest.push_str(inner.tag.as_deref().unwrap_or_default());
                        c.rest.push_str(&inner.rest);
                        c.rest.push(')');
                        Ok(())
                    }
                    _ => reject(),
                }
            }
            _ => reject(),
        }
    }
}

/// Writes an attribute selector. Returns whether it can never match, because the attribute does
/// not survive cleaning.
fn attribute(input: &mut Parser<'_>, out: &mut String) -> Res<bool> {
    let name = input.expect_ident()?.to_ascii_lowercase();
    let kept = matches!(
        &*name,
        "align"
            | "alt"
            | "bgcolor"
            | "border"
            | "cellpadding"
            | "cellspacing"
            | "class"
            | "colspan"
            | "dir"
            | "height"
            | "lang"
            | "role"
            | "rowspan"
            | "style"
            | "title"
            | "valign"
            | "width"
    );
    out.push('[');
    write_ident(&name, out)?;
    if !input.is_exhausted() {
        let operator = match input.next()? {
            Token::Delim('=') => "=",
            Token::IncludeMatch => "~=",
            Token::DashMatch => "|=",
            Token::PrefixMatch => "^=",
            Token::SuffixMatch => "$=",
            Token::SubstringMatch => "*=",
            _ => return reject(),
        };
        out.push_str(operator);
        let value = input.expect_ident_or_string()?.clone();
        write_string(&value, out);
        if !input.is_exhausted() {
            let flag = input.expect_ident()?.to_ascii_lowercase();
            if flag != "i" && flag != "s" {
                return reject();
            }
            out.push(' ');
            out.push_str(&flag);
        }
    }
    out.push(']');
    Ok(!kept)
}

fn write_ident(name: &str, out: &mut String) -> Res<()> {
    if name.is_empty() || name.contains('<') || name.chars().any(char::is_control) {
        return reject();
    }
    serialize_identifier(name, out).or_else(|_| reject())
}

/// `.` and a class name must not have a space between them.
trait ExpectIdent {
    fn expect_ident_including_whitespace(&mut self) -> Res<String>;
}

impl ExpectIdent for Parser<'_> {
    fn expect_ident_including_whitespace(&mut self) -> Res<String> {
        match self.next_including_whitespace()? {
            Token::Ident(name) => Ok(name.to_string()),
            _ => reject(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_images(css: &str, f: impl Fn(&str) -> Option<String>) -> Css {
        declarations(css, false, &mut |u| f(u))
    }
    fn style(css: &str) -> String {
        with_images(css, |_| None).text
    }
    fn rules(css: &str) -> String {
        let used = ["a", "b", "big", "MsoHyperlink"].map(String::from).into();
        let scope = Scope {
            class: "m",
            body: "body",
            id_prefix: "m-",
            used: &used,
        };
        let mut out = Css::default();
        let mut image = |u: &str| (u == "ok").then(|| "OK".to_owned());
        sheet(css, None, &scope, &mut image, &mut out);
        assert!(!out.text.contains('<'), "{}", out.text);
        out.text
    }

    #[test]
    fn ordinary_declarations_survive() {
        for css in [
            "color:#ff0000;font:bold 12px/1.5 Arial,\"Open Sans\",sans-serif",
            "margin:0 auto;padding:10px 5% 0 1.5em;width:calc(100% - (2*10px))",
            "border:1px solid rgba(0,0,0,0.1);display:inline-block!important",
            "background:linear-gradient(to right,#ffffff 0%,red 100%)",
            "font-family:\\5b8b\\4f53 ,serif",
        ] {
            let once = style(css);
            assert_eq!(
                once.matches(':').count(),
                css.matches(':').count(),
                "{css} -> {once}"
            );
            assert_eq!(style(&once), once, "{css}");
        }
        assert_eq!(
            style(" COLOR : Red ; ; width:10PX ;"),
            "color:Red;width:10PX"
        );
        assert_eq!(style("margin:0/**/auto"), "margin:0 auto");
        assert_eq!(
            style("font:1px \"</style><b>\""),
            "font:1px \"\\3c /style>\\3c b>\""
        );
    }

    #[test]
    fn margins_pull_nothing_out_of_its_place() {
        for css in [
            "margin:0 -8px",
            "margin-top:-40px",
            "margin-top:-30pt",
            "margin-left:-0.4in",
            "margin:-0% -0em",
            "margin:calc(50% + 10px) 5em",
        ] {
            assert_eq!(style(css), css);
        }
        for value in [
            "-41px",
            "-31pt",
            "-3pc",
            "-0.5in",
            "-2cm",
            "-11mm",
            "-50Q",
            "-39in",
            // These can be any length.
            "-30em",
            "-0.1em",
            "-1rem",
            "-1ex",
            "-1ch",
            "-100%",
            "-1%",
            "-1vw",
            "-41",
            "calc(0px - 5000px)",
            "calc(-1 * 5000px)",
            "calc(5000px*-1)",
            "calc(1px + (2px - 3px))",
            "min(1px,-5000px)",
            "clamp(-9em,1px,2px)",
            "0 0 -41px",
            "auto -1em",
        ] {
            for name in ["margin", "margin-top", "MARGIN-LEFT"] {
                assert_eq!(style(&format!("{name}:{value}")), "", "{name} {value}");
            }
        }
    }

    #[test]
    fn dangerous_or_useless_declarations_go() {
        for css in [
            "position:fixed",
            "position:absolute",
            "top:0",
            "margin-top:-500px",
            "z-index:9",
            "margin:calc(1px - (1*900px)) -99em",
            "content:\"x\"",
            "behavior:url(x)",
            "-moz-binding:url(x)",
            "width:expression(alert(1))",
            "color:expression(1)",
            "background:javascript:x",
            "height:100vh",
            "width:99999px",
            "color:var(--x)",
            "--x:1",
            "filter:progid:X(y=1)",
            "color:red\\9",
            "color:red;}body{",
            "font-family:a{b",
            "margin:[1px]",
            "color:env(x)",
            "cursor:url(x),auto",
            "animation:x 1s",
            "src:url(x)",
            "color:",
            "width:1px 2px <b>",
            "color:url(x)",
            "mso-hide:all",
            "x\\65 pression:1",
            "width:calc(((((((((1px)))))))))",
        ] {
            let css = css.replace(";}body{", "}body{");
            assert_eq!(style(&css), "", "{css}");
        }
        assert_eq!(
            style("color:red;position:fixed;width:0"),
            "color:red;width:0"
        );
        assert_eq!(style("a:b;color:red;x"), "color:red");
    }

    #[test]
    fn pictures_go_through_the_policy() {
        let map = |u: &str| (u == "ok").then(|| "new\"<x".to_owned());
        let got = |css| with_images(css, map).text;
        assert_eq!(
            got("background:url(ok) no-repeat"),
            "background:url(\"new\\\"\\3c x\") no-repeat"
        );
        assert_eq!(
            got("background-image:url('bad'),url( \"ok\" )"),
            "background-image:none,url(\"new\\\"\\3c x\")"
        );
        assert_eq!(got("list-style:URL(bad) disc"), "list-style:none disc");
        assert_eq!(got("background:url(\"a\" b)"), "");
        assert_eq!(got("background:u\\72 l(bad)"), "background:none");
        assert_eq!(got("background:image-set(\"x\" 1x)"), "");
    }

    #[test]
    fn colours_tell_whether_a_message_can_follow_the_theme() {
        let c = |css| with_images(css, |_| None);
        let neutral = c("color:#222;width:1px;background-color:rgb(255, 255, 255)");
        assert!(!neutral.designed);
        assert_eq!(neutral.themed(), "width:1px;");
        assert!(!c("color:red").designed);
        assert_eq!(c("color:red").themed(), c("color:red").text);
        for css in [
            "color:#1f497d",
            "background:#eee",
            "color:white",
            "background:url(x)",
            "background-color:lab(1 2 3)",
        ] {
            assert!(c(css).designed, "{css}");
        }
        for css in [
            "color:inherit",
            "background:transparent",
            "background:none",
            "border:1px solid black",
        ] {
            assert!(!c(css).designed, "{css}");
        }
    }

    #[test]
    fn rules_are_confined_to_the_message() {
        for (css, want) in [
            (".a{color:red}", ".m .a{color:red;}"),
            (
                "p>.a+b , td .b{width:1px}",
                ".m p>.a+b,.m td .b{width:1px;}",
            ),
            ("body{margin:0}", ".m div:where(.body){margin:0;}"),
            (
                "html body.a p{margin:0}",
                ".m div:where(.body).a p{margin:0;}",
            ),
            ("body>p{margin:0}", ".m div:where(.body)>p{margin:0;}"),
            // To the sender, the body was not a `<div>`.
            ("div{margin:0}", ".m div:where(:not(.body)){margin:0;}"),
            (
                "body div.a>b{margin:0}",
                ".m div:where(.body) div:where(:not(.body)).a>b{margin:0;}",
            ),
            (":root,html{margin:0}", ".m,.m{margin:0;}"),
            ("html p{margin:0}", ".m p{margin:0;}"),
            (
                "*{margin:0}",
                ".m *:where(:not(.pr-quote,.pr-quote>summary)){margin:0;}",
            ),
            (
                "#x .a:hover::first-line{width:0}",
                ".m #m-x .a:hover::first-line{width:0;}",
            ),
            (
                "td:nth-child( 2N + 1 ):not( .zz ){width:1px}",
                ".m td:nth-child(2n+1):not(.zz){width:1px;}",
            ),
            (
                "p[class~=a][width='1' i]{width:1px}",
                ".m p[class~=\"a\"][width=\"1\" i]{width:1px;}",
            ),
            ("<!-- .a{width:1px} -->", ".m .a{width:1px;}"),
        ] {
            assert_eq!(rules(css), want, "{css}");
        }
    }

    #[test]
    fn the_button_of_a_quote_is_not_theirs() {
        const OURS: &str = ":where(:not(.pr-quote,.pr-quote>summary))";
        for (selector, want) in [
            ("summary", format!(".m summary{OURS}")),
            ("DETAILS>*", format!(".m details{OURS}>*{OURS}")),
            ("div>:first-child", {
                format!(".m div:where(:not(.body))>{OURS}:first-child")
            }),
            ("[class]", format!(".m {OURS}[class]")),
            ("*:not(.a)", format!(".m *{OURS}:not(.a)")),
            (":not(div)", format!(".m {OURS}:not(div)")),
            // Ours have no class that anybody else can use.
            ("summary.a", ".m summary.a".into()),
            ("p", ".m p".into()),
        ] {
            let css = format!("{selector}{{display:none}}");
            assert_eq!(rules(&css), format!("{want}{{display:none;}}"));
        }
    }

    #[test]
    fn rules_that_match_nothing_or_are_not_understood_go() {
        for css in [
            ".unused{color:red}",
            ".a .unused{color:red}",
            ".a::before{color:red}",
            ".a:after{color:red}",
            "[x-apple-data-detectors]{color:red}",
            ".a,_:-ms-fullscreen{color:red}",
            ".a,.b::-moz-x{color:red}",
            ".a{}",
            ". a{color:red}",
            "a:has(b){color:red}",
            "a|b{color:red}",
            "&.a{color:red}",
            ".a:visited(x){color:red}",
            "@import url(x);",
            "@font-face{font-family:x;src:url(y)}",
            "@charset \"x\";",
            "@supports (a:b){.a{color:red}}",
            "@keyframes x{from{color:red}}",
            ",.a{color:red}",
            ".a,{color:red}",
            ".a>{color:red}",
            "> .a{color:red}",
            ".a{.b{color:red}}",
        ] {
            assert_eq!(rules(css), "", "{css}");
        }
        assert_eq!(rules(".unused,.a{color:red}"), ".m .a{color:red;}");
        assert_eq!(
            rules("@import 'x'; .a{color:red} }} .b{color:red}"),
            ".m .a{color:red;}"
        );
    }

    #[test]
    fn media_queries() {
        for (css, want) in [
            (
                "@media only screen and (max-width:480px){.a{width:1px}}",
                "@media only screen and (max-width:480px){.m .a{width:1px;}}",
            ),
            (
                "@media (min-width:1px) and (-webkit-min-device-pixel-ratio:1.5),print{.a{width:1px}}",
                "@media (min-width:1px) and (-webkit-min-device-pixel-ratio:1.5),print{.m .a{width:1px;}}",
            ),
            ("@media{.a{width:1px}}", "@media all{.m .a{width:1px;}}"),
            (
                "@media (prefers-color-scheme:light){.a{width:1px}}",
                "@media (min-width:0){.m .a{width:1px;}}",
            ),
            ("@media (prefers-color-scheme: dark){.a{width:1px}}", ""),
            ("@media (min-height:1px){.a{width:1px}}", ""),
            ("@media screen{.unused{width:1px}}", ""),
            ("@media (400px<width){.a{width:1px}}", ""),
            (
                "@media screen{@media print{.a{width:1px}}}",
                "@media screen{@media print{.m .a{width:1px;}}}",
            ),
            (
                "@media </style>{.a{width:1px}} .b{width:1px}",
                ".m .b{width:1px;}",
            ),
        ] {
            assert_eq!(rules(css), want, "{css}");
        }
    }

    #[test]
    fn the_media_attribute_becomes_a_query() {
        let used = ["a".to_owned()].into();
        let scope = Scope {
            class: "m",
            body: "body",
            id_prefix: "m-",
            used: &used,
        };
        let get = |media| {
            let mut out = Css::default();
            sheet(
                ".a{width:1px}",
                Some(media),
                &scope,
                &mut |_| None,
                &mut out,
            );
            out.text
        };
        assert_eq!(get(" "), ".m .a{width:1px;}");
        assert_eq!(get("ALL"), ".m .a{width:1px;}");
        assert_eq!(get("print"), "@media print{.m .a{width:1px;}}");
        assert_eq!(get("print{}"), "");
    }

    #[test]
    fn link_colours_do_not_make_a_design() {
        let css = "a:link, span.MsoHyperlink {color:#0563C1; text-decoration:underline}";
        let used = ["MsoHyperlink".to_owned()].into();
        let scope = Scope {
            class: "m",
            body: "body",
            id_prefix: "m-",
            used: &used,
        };
        let mut out = Css::default();
        sheet(css, None, &scope, &mut |_| None, &mut out);
        assert!(!out.designed);
        assert_eq!(
            out.themed(),
            ".m a:link,.m span.MsoHyperlink{text-decoration:underline;}"
        );

        let mut out = Css::default();
        sheet(
            "p{width:1px}p{color:black;background:white}p{width:2px}",
            None,
            &scope,
            &mut |_| None,
            &mut out,
        );
        assert_eq!(out.themed(), ".m p{width:1px;}.m p{width:2px;}");
    }

    #[test]
    fn hostile_sheets_are_cheap() {
        for css in [
            "(".repeat(300_000),
            "a{".repeat(150_000),
            "@media a{".repeat(50_000),
            ".a{width:calc(".repeat(30_000),
            ":not(".repeat(60_000),
            "\\".repeat(300_000),
            ".a{color:red}".repeat(100_000),
            format!(".a{{width:{}}}", "calc(".repeat(60_000)),
            "a,".repeat(150_000),
            "/*".repeat(150_000),
            "\"".repeat(300_000),
        ] {
            let took = crate::busy::busy(|| {
                assert!(rules(&css).len() <= MAX_SHEET * 2);
                style(&css);
            });
            assert!(took.as_secs() < 3, "{took:?}");
        }
    }
}
