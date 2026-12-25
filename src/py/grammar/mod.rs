//! The parser of `CPython`: its grammar, run rule by rule, with its tokenizer. It gives the tree that
//! `ast.parse` gives and reports the error that `CPython` reports.
//!
//! Programs are parsed by `parser.rs`, which is faster and keeps no columns. This one is for the
//! sources that it rejects and for programs that look at a tree.

mod build;
pub mod node;
mod rules;
mod scan;

use node::{Item, Node};
use rules::{Action, Choice, Choices, GRAMMAR, Grammar, Kept, Want};
use scan::{Scanner, Token};
use smallvec::SmallVec;
use std::rc::Rc;

/// Rules inside rules. `CPython` has its own limit, which is higher.
const DEPTH: usize = 3000;

/// A place in the source. Columns count bytes; there is none at a change of indentation and at
/// the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub line: u32,
    pub column: Option<usize>,
}

impl Pos {
    const fn new(line: u32, column: usize) -> Self {
        Self { line, column: Some(column) }
    }

    fn column(self) -> usize {
        self.column.unwrap_or(0)
    }

    /// The column counted from one, as an error has it.
    fn offset(self) -> Self {
        Self::new(self.line, self.column.map_or(0, |column| column.saturating_add(1)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    Syntax,
    Indentation,
    Tab,
}

/// A `SyntaxError`. Its columns count characters from one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: Trouble,
    pub message: String,
    pub start: Pos,
    pub end: Pos,
    /// The line it is in.
    pub text: String,
}

/// Why there is no tree.
#[derive(Debug)]
pub enum Stop {
    /// The tokenizer found an error, or gave a reason that the parser reports.
    Token(Box<Failure>),
    Reader(Box<Failure>),
    /// The source ends inside a bracket.
    End(Box<Failure>),
    /// A rule reports a mistake.
    Rule(Box<Failure>),
    /// `CPython` may do something else here.
    Unsure(&'static str),
}

const fn unsure<T>(what: &'static str) -> Result<T, Stop> {
    Err(Stop::Unsure(what))
}

/// What a rule gives: `None` if it does not match.
type Found = Result<Option<Item>, Stop>;

#[derive(Debug, Clone, Copy)]
pub struct Span {
    start: Pos,
    end: Pos,
}

struct Slot<'a> {
    token: Token<'a>,
    /// The node for a name or a number.
    leaf: Option<Item>,
    /// The results of rules that start here, and where they end.
    kept: SmallVec<[(usize, Option<Item>, usize); 4]>,
}

/// Where a source comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A file and the standard input are read line by line.
    File,
    Stdin,
    /// A string that is there as a whole.
    Text,
}

/// The error in a source.
#[derive(Debug)]
pub struct Mistake {
    pub failure: Failure,
    /// Whether more lines could make the source valid.
    pub unfinished: bool,
    /// Where the last complete statement starts.
    pub statement: Pos,
}

struct Parser<'a> {
    grammar: &'static Grammar,
    scanner: Scanner<'a>,
    tokens: Vec<Slot<'a>>,
    at: usize,
    /// Whether the rules for mistakes are on.
    invalid: bool,
    depth: usize,
    statement: Pos,
    unfinished: bool,
    warnings: Vec<(u32, char)>,
}

/// What a source gives.
#[derive(Debug)]
pub struct Parsed {
    pub tree: Result<Rc<Node>, Mistake>,
    /// The invalid escape sequences, as line and character.
    pub warnings: Vec<(u32, char)>,
}

/// Parses a program or an expression. It fails with a reason if `CPython` may find something else.
pub fn parse(source: &str, expression: bool, origin: Origin) -> Result<Parsed, &'static str> {
    if source.contains(['\r', '\0']) || source.starts_with('\u{feff}') {
        return Err("a source with unusual characters");
    }
    let grammar = GRAMMAR.as_ref().ok_or("the grammar")?;
    let mut text = std::borrow::Cow::Borrowed(source);
    if !expression && !text.ends_with('\n') {
        text.to_mut().push('\n');
    }
    let mut parser = Parser {
        grammar,
        scanner: Scanner::new(&text, origin != Origin::Text),
        tokens: Vec::with_capacity(text.len().checked_div(4).unwrap_or(0)),
        at: 0,
        invalid: false,
        depth: 0,
        statement: Pos::new(0, 0),
        unfinished: false,
        warnings: Vec::new(),
    };
    let start = if expression { grammar.expression } else { grammar.file };
    let result = parser.run(start);
    // `CPython` may find those that only the second pass found in the first.
    let more = super::lexer::take_warnings().iter().any(|warning| !parser.warnings.contains(warning));
    if parser.scanner.warned || more {
        return Err("a source with a warning");
    }
    let tree = match result {
        Ok(item) => Ok(item.node().cloned().ok_or("the grammar")?),
        Err(Stop::Unsure(what)) => return Err(what),
        Err(Stop::Token(failure) | Stop::Reader(failure) | Stop::End(failure) | Stop::Rule(failure)) => {
            Err(Mistake { failure: *failure, unfinished: parser.unfinished, statement: parser.statement })
        }
    };
    Ok(Parsed { tree, warnings: parser.warnings })
}

impl<'a> Parser<'a> {
    fn run(&mut self, start: usize) -> Result<Item, Stop> {
        let found = self.rule(start);
        // Those that the second pass finds are the same.
        self.warnings = super::lexer::take_warnings();
        self.unfinished = self.scanner.ended;
        let stop = match found {
            Ok(Some(item)) => return Ok(item),
            Ok(None) => {
                let last = self.tokens.len().saturating_sub(1);
                match self.find_mistake(start) {
                    Ok(()) => return self.unknown_mistake(last),
                    Err(stop) => stop,
                }
            }
            Err(stop) => stop,
        };
        Err(if matches!(stop, Stop::Rule(_)) { self.read_on().unwrap_or(stop) } else { stop })
    }

    /// Parses again with the rules for mistakes, and fails if one of them applies.
    fn find_mistake(&mut self, start: usize) -> Result<(), Stop> {
        for slot in &mut self.tokens {
            slot.kept.clear();
        }
        self.at = 0;
        self.invalid = true;
        match self.rule(start)? {
            Some(_) => unsure("a mistake that is none"),
            None => Ok(()),
        }
    }

    /// Reports a mistake that no rule knows, at the last token that the first pass read.
    fn unknown_mistake(&mut self, last: usize) -> Result<Item, Stop> {
        let token = self.token(last);
        let (kind, start, end) = (token.kind, token.start, token.end);
        if matches!(kind, scan::INDENT | scan::DEDENT) {
            let what = if kind == scan::INDENT { "unexpected indent" } else { "unexpected unindent" };
            return self.fail_at_token(Trouble::Indentation, self.tokens.len().saturating_sub(1), what);
        }
        let failed = self.fail(start, end, "invalid syntax");
        self.read_on().map_or_else(|| failed.map(|()| Item::Nothing), Err)
    }

    /// Reads the tokens after a mistake that a rule reports. An error of the tokenizer comes
    /// before it, and a bracket without an end that is on an earlier line.
    fn read_on(&mut self) -> Option<Stop> {
        let line = self.tokens.last().map_or(0, |slot| slot.token.start.line);
        loop {
            let stop = match self.scanner.read() {
                Ok(token) if token.kind == scan::END => return None,
                Ok(_) => continue,
                Err(stop) => stop,
            };
            return match stop {
                // That an f-string ends too early follows from the mistake.
                Stop::Token(_) | Stop::Reader(_) | Stop::End(_) if self.scanner.in_string() => None,
                Stop::Reader(_) | Stop::End(_) => {
                    let failure = self.scanner.unclosed()?;
                    (line > failure.start.line).then(|| Stop::End(Box::new(failure)))
                }
                stop => Some(stop),
            };
        }
    }

    // -------------------------------------------------------------- tokens

    fn token(&self, index: usize) -> &Token<'a> {
        const NONE: &Token<'static> = &Token::END;
        self.tokens.get(index).map_or(NONE, |slot| &slot.token)
    }

    /// The kind of the next token.
    fn kind(&mut self) -> Result<u8, Stop> {
        if self.at >= self.tokens.len() {
            let token = self.scanner.read()?;
            self.tokens.push(Slot { token, leaf: None, kept: SmallVec::new() });
        }
        Ok(self.token(self.at).kind)
    }

    fn take(&mut self, kind: u8) -> Found {
        if self.kind()? != kind {
            return Ok(None);
        }
        let index = self.at;
        self.at = index.saturating_add(1);
        if kind != scan::NAME && kind != scan::NUMBER {
            return Ok(Some(Item::Token(index)));
        }
        if let Some(leaf) = self.tokens.get(index).and_then(|slot| slot.leaf.clone()) {
            return Ok(Some(leaf));
        }
        let leaf = self.leaf(index)?;
        if let Some(slot) = self.tokens.get_mut(index) {
            slot.leaf = Some(leaf.clone());
        }
        Ok(Some(leaf))
    }

    fn take_word(&mut self, accepts: impl Fn(&str) -> bool) -> Found {
        if self.kind()? == scan::NAME && accepts(self.token(self.at).text) { self.take(scan::NAME) } else { Ok(None) }
    }

    fn end(&self) -> Pos {
        let before = self.tokens.get(..self.at).unwrap_or_default();
        let blank = |kind| matches!(kind, scan::NEWLINE | scan::INDENT | scan::DEDENT | scan::END);
        let last = before.iter().rev().find(|slot| !blank(slot.token.kind)).or_else(|| before.first());
        last.map_or(Pos::new(0, 0), |slot| slot.token.end)
    }

    // -------------------------------------------------------------- rules

    fn rule(&mut self, index: usize) -> Found {
        let Some(rule) = self.grammar.rules.get(index) else { return unsure("the grammar") };
        if !rule.choices.first.has(self.kind()?) {
            return Ok(None);
        }
        let start = self.at;
        if rule.kept != Kept::No
            && let Some((_, item, end)) =
                self.tokens.get(start).and_then(|slot| slot.kept.iter().find(|(kept, ..)| *kept == index))
        {
            self.at = *end;
            return Ok(item.clone());
        }
        self.depth = self.depth.saturating_add(1);
        if self.depth > DEPTH {
            return unsure("a deeply nested source");
        }
        let invalid = self.invalid;
        self.invalid &= !rule.quiet;
        let found = if rule.kept == Kept::Grows { self.grow(index, rule) } else { self.choose(&rule.choices) };
        self.invalid = invalid;
        self.depth = self.depth.saturating_sub(1);
        let found = found?;
        if rule.kept == Kept::Yes {
            self.keep(start, index, found.clone(), self.at);
        }
        Ok(found)
    }

    fn keep(&mut self, start: usize, rule: usize, item: Option<Item>, end: usize) {
        let Some(slot) = self.tokens.get_mut(start) else { return };
        match slot.kept.iter_mut().find(|(kept, ..)| *kept == rule) {
            Some(kept) => *kept = (rule, item, end),
            None => slot.kept.push((rule, item, end)),
        }
    }

    /// The result of a rule that starts with itself: first one that does not, then longer ones.
    fn grow(&mut self, index: usize, rule: &'static rules::Rule) -> Found {
        let start = self.at;
        let (mut best, mut end) = (None, start);
        loop {
            self.keep(start, index, best.clone(), end);
            self.at = start;
            let found = self.choose(&rule.choices)?;
            if found.is_none() || self.at <= end {
                break;
            }
            (best, end) = (found, self.at);
            if !rule.grows.has(self.kind()?) {
                self.keep(start, index, best.clone(), end);
                break;
            }
        }
        self.at = end;
        Ok(best)
    }

    fn choose(&mut self, choices: &'static Choices) -> Found {
        let start = self.at;
        let kind = self.kind()?;
        for choice in &choices.all {
            if !choice.first.has(kind) || choice.invalid && !self.invalid {
                continue;
            }
            let mut held = SmallVec::<[Item; 4]>::new();
            match self.parts(choice, &mut held)? {
                Matched::Yes => {
                    let item = match &choice.action {
                        Some(action) => self.act(action, &held, start)?,
                        None => held.pop().unwrap_or(Item::Matched),
                    };
                    return Ok(Some(item).filter(|item| !item.is_nothing()));
                }
                Matched::No => self.at = start,
                Matched::Never => {
                    self.at = start;
                    return Ok(None);
                }
            }
        }
        Ok(None)
    }

    fn parts(&mut self, choice: &'static Choice, held: &mut SmallVec<[Item; 4]>) -> Result<Matched, Stop> {
        let mut otherwise = Matched::No;
        for part in &choice.parts {
            if matches!(part.want, Want::Cut) {
                otherwise = Matched::Never;
                continue;
            }
            let Some(item) = self.want(&part.want)? else { return Ok(otherwise) };
            if part.held {
                held.push(item);
            }
        }
        Ok(Matched::Yes)
    }

    fn want(&mut self, want: &'static Want) -> Found {
        match want {
            Want::Kind(kind) => self.take(*kind),
            Want::Word(word) => self.take_word(|name| name == *word),
            Want::AnyWord => self.take_word(|name| matches!(name, "_" | "case" | "lazy" | "match" | "type")),
            Want::Rule(rule) => self.rule(*rule),
            Want::Group(choices) => self.choose(choices),
            Want::Maybe(item) => {
                let start = self.at;
                let found = self.want(item)?;
                if found.is_none() {
                    self.at = start;
                }
                Ok(Some(found.unwrap_or(Item::Nothing)))
            }
            Want::Many { item, between, some } => {
                let mut items = Vec::new();
                loop {
                    let start = self.at;
                    if let Some(kind) = between
                        && !items.is_empty()
                        && self.take(*kind)?.is_none()
                    {
                        break;
                    }
                    let Some(item) = self.want(item)? else {
                        self.at = start;
                        break;
                    };
                    items.push(item);
                }
                Ok((!*some || !items.is_empty()).then(|| Item::list(items)))
            }
            Want::Ahead(item, wanted) => {
                let start = self.at;
                let found = self.want(item)?;
                self.at = start;
                Ok((found.is_some() == *wanted).then_some(Item::Matched))
            }
            Want::Forced(kind) => {
                let found = self.take(*kind)?;
                if found.is_none() {
                    let token = self.token(self.at);
                    let (start, end) = (token.start, token.end);
                    let name = scan::KINDS.get(usize::from(*kind)).unwrap_or(&"");
                    self.fail(start, end, &format!("expected '{name}'"))?;
                }
                Ok(found)
            }
            Want::Cut => Ok(Some(Item::Matched)),
        }
    }

    fn act(&mut self, action: &'static Action, held: &[Item], start: usize) -> Result<Item, Stop> {
        let slot = |slot: &usize| held.get(*slot).cloned().unwrap_or(Item::Nothing);
        Ok(match action {
            Action::Nothing => Item::Nothing,
            Action::Slot(index) => slot(index),
            Action::Field(index, field) => slot(index).node().map_or(Item::Nothing, |node| node.field(*field).clone()),
            Action::Line(index) => {
                let line = self.span(&slot(index)).map_or(0, |span| span.start.line);
                Item::Value(super::value::Value::Int(line.into()))
            }
            Action::Truth(truth) => Item::Value(super::value::Value::Bool(*truth)),
            Action::Ellipsis => Item::Value(super::value::Value::Ellipsis),
            Action::Number(number) => Item::Value(super::value::Value::Int(*number)),
            Action::Text(text) => Item::text(text),
            Action::Mark(kind) => Item::Mark(*kind),
            Action::Node(kind, args) => {
                let fields = args.iter().map(|arg| self.act(arg, held, start)).collect::<Result<_, _>>()?;
                Item::make(*kind, fields, self.around(start))
            }
            Action::Call(helper, args) => {
                let args: SmallVec<[Item; 6]> =
                    args.iter().map(|arg| self.act(arg, held, start)).collect::<Result<_, _>>()?;
                let around = self.around(start);
                helper(self, &args, around)?
            }
        })
    }

    /// From the token at `start` to the last one before here.
    fn around(&self, start: usize) -> Span {
        Span { start: self.token(start).start, end: self.end() }
    }

    /// Where a token or a node is.
    fn span(&self, item: &Item) -> Option<Span> {
        match item {
            Item::Token(index) => {
                let token = self.token(*index);
                Some(Span { start: token.start, end: token.end })
            }
            Item::Node(node) => Some(Span { start: node.start, end: node.end }),
            _ => None,
        }
    }

    // -------------------------------------------------------------- mistakes

    /// Reports a mistake between two places.
    fn fail(&self, start: Pos, end: Pos, message: &str) -> Result<(), Stop> {
        self.report(Trouble::Syntax, start.offset(), end.offset(), message)
    }

    /// Reports a mistake at a token, which may have no column.
    fn fail_at_token<T>(&self, kind: Trouble, index: usize, message: &str) -> Result<T, Stop> {
        let token = self.token(index);
        let start = if token.start.column.is_some() {
            token.start.offset()
        } else {
            Pos::new(token.start.line, self.scanner.reached())
        };
        let end = Pos { line: token.end.line, column: token.end.column.map(|column| column.saturating_add(1)) };
        self.report(kind, start, end, message)?;
        unsure("an error")
    }

    fn report(&self, kind: Trouble, start: Pos, end: Pos, message: &str) -> Result<(), Stop> {
        let text = self.scanner.error_text(start.line);
        // Both columns count the characters of the first line.
        let characters = |pos: Pos| {
            let column = pos.column.map(|column| {
                let inside = text.bytes().take(column).filter(|byte| byte & 0xc0 != 0x80).count();
                inside.saturating_add(usize::from(column > text.len()))
            });
            Pos { line: pos.line, column }
        };
        let (start, end) = (characters(start), characters(end));
        Err(Stop::Rule(Box::new(Failure { kind, message: message.to_owned(), start, end, text })))
    }
}

enum Matched {
    Yes,
    No,
    /// Nor does any later alternative.
    Never,
}

/// The names in a source and where they are, up to its first error; `None` if `tokenize` may not
/// stop there.
pub fn names(source: &str) -> Option<Vec<(String, Pos)>> {
    let mut scanner = Scanner::new(source, false);
    let mut names = Vec::new();
    loop {
        match scanner.read() {
            Ok(token) if token.kind == scan::END => return Some(names),
            Ok(token) if token.kind == scan::NAME => names.push((token.text.to_owned(), token.start)),
            Ok(_) => {}
            // It lets some numbers and brackets pass that are errors here.
            Err(Stop::Token(failure)) if !failure.message.starts_with("unterminated") => return None,
            Err(Stop::Unsure(_)) => return None,
            Err(_) => return Some(names),
        }
    }
}
