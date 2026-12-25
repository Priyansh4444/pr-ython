//! Read the grammar in `python.gram`.
//!
//! A rule is a list of alternatives that are tried in order. Before one is tried, the next token
//! must be among those it can start with: almost all alternatives are ruled out that way.

use super::build::{self, Helper};
use super::node::{Kind, named};
use super::scan::{self, kind};
use std::sync::LazyLock;

const TEXT: &str = include_str!("python.gram");

/// Kinds of tokens, a bit for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Set(u128);

impl Set {
    const NONE: Self = Self(0);
    const ALL: Self = Self(u128::MAX);

    fn of(kind: u8) -> Self {
        Self(1_u128.checked_shl(u32::from(kind)).unwrap_or(0))
    }

    const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn has(self, kind: u8) -> bool {
        self.0 & Self::of(kind).0 != 0
    }
}

/// Which results of a rule are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    No,
    Yes,
    /// The rule starts with itself, so that a result is the start of a longer one.
    Grows,
}

#[derive(Debug)]
pub struct Rule {
    pub choices: Choices,
    pub kept: Kept,
    /// What can come after a result if there is a longer one.
    pub grows: Set,
    /// Whether the rules for mistakes are off in here.
    pub quiet: bool,
}

#[derive(Debug)]
pub struct Choices {
    pub all: Vec<Choice>,
    pub first: Set,
}

#[derive(Debug)]
pub struct Choice {
    pub parts: Vec<Part>,
    pub action: Option<Action>,
    pub first: Set,
    /// Whether it is a rule for a mistake.
    pub invalid: bool,
}

#[derive(Debug)]
pub struct Part {
    pub want: Want,
    pub held: bool,
}

#[derive(Debug)]
pub enum Want {
    Kind(u8),
    /// A name that is a keyword only here.
    Word(&'static str),
    AnyWord,
    Rule(usize),
    Group(Choices),
    Maybe(Box<Self>),
    Many {
        item: Box<Self>,
        between: Option<u8>,
        some: bool,
    },
    Ahead(Box<Self>, bool),
    Forced(u8),
    Cut,
}

#[derive(Debug)]
pub enum Action {
    Nothing,
    Slot(usize),
    /// A field of the node in a slot, or the line on which it is.
    Field(usize, usize),
    Line(usize),
    Truth(bool),
    Ellipsis,
    Number(i64),
    Text(String),
    Mark(Kind),
    Node(Kind, Vec<Self>),
    Call(Helper, Vec<Self>),
}

pub struct Grammar {
    pub rules: Vec<Rule>,
    pub file: usize,
    pub expression: usize,
}

/// The grammar, or `None` if it cannot be read, which only a mistake in it causes.
pub static GRAMMAR: LazyLock<Option<Grammar>> = LazyLock::new(|| read(TEXT));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece {
    Word(&'static str),
    /// In single and in double quotes.
    Token(&'static str),
    Text(&'static str),
    Mark(char),
}

fn pieces(text: &'static str) -> Option<Vec<Piece>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.trim_start().chars().next() {
        rest = rest.trim_start();
        let (piece, len) = if c == '\'' || c == '"' {
            let body = rest.get(1..)?;
            let mut escaped = false;
            let end = body.find(|other| {
                let ends = other == c && !escaped;
                escaped = other == '\\' && !escaped;
                ends
            })?;
            let body = body.get(..end)?;
            (if c == '"' { Piece::Text(body) } else { Piece::Token(body) }, end.checked_add(2)?)
        } else if c.is_alphanumeric() || c == '_' {
            let len = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
            (Piece::Word(rest.get(..len)?), len)
        } else {
            (Piece::Mark(c), c.len_utf8())
        };
        out.push(piece);
        rest = rest.get(len..)?;
    }
    Some(out)
}

/// Splits the text into a name and a body for each rule.
fn split(text: &'static str) -> Vec<&'static str> {
    let mut rules = Vec::new();
    let (mut start, mut at) = (0, 0_usize);
    for line in text.split_inclusive('\n') {
        if line.starts_with(|c: char| c.is_alphabetic()) {
            rules.extend(text.get(start..at));
            start = at;
        } else if line.starts_with('#') {
            start = at.saturating_add(line.len());
        }
        at = at.saturating_add(line.len());
    }
    rules.extend(text.get(start..));
    rules.retain(|rule| !rule.is_empty());
    rules
}

fn read(text: &'static str) -> Option<Grammar> {
    let texts = split(text);
    let names: Vec<&str> = texts.iter().filter_map(|rule| rule.split([':', ' ']).next()).collect();
    let mut rules = Vec::with_capacity(texts.len());
    for (name, text) in names.iter().zip(texts) {
        let mut reader = Reader { pieces: pieces(text)?, at: 1, names: &names, slots: Vec::new() };
        let kept = reader.take(Piece::Mark('('));
        if kept {
            reader.at = reader.at.checked_add(2)?;
        }
        reader.expect(Piece::Mark(':'))?;
        let choices = reader.choices()?;
        rules.push(Rule {
            choices,
            kept: if kept { Kept::Yes } else { Kept::No },
            grows: Set::NONE,
            quiet: name.ends_with("_without_invalid"),
        });
        if reader.at != reader.pieces.len() {
            return None;
        }
    }
    find_first(&mut rules);
    find_loops(&mut rules);
    let place = |name| names.iter().position(|rule| *rule == name);
    Some(Grammar { file: place("file")?, expression: place("eval")?, rules })
}

struct Reader<'a> {
    pieces: Vec<Piece>,
    at: usize,
    names: &'a [&'static str],
    slots: Vec<&'static str>,
}

impl Reader<'_> {
    fn peek(&self, ahead: usize) -> Option<Piece> {
        self.pieces.get(self.at.saturating_add(ahead)).copied()
    }

    fn next(&mut self) -> Option<Piece> {
        let piece = self.peek(0);
        self.at = self.at.saturating_add(1);
        piece
    }

    fn take(&mut self, piece: Piece) -> bool {
        let found = self.peek(0) == Some(piece);
        self.at = self.at.saturating_add(usize::from(found));
        found
    }

    fn expect(&mut self, piece: Piece) -> Option<()> {
        self.take(piece).then_some(())
    }

    fn choices(&mut self) -> Option<Choices> {
        self.take(Piece::Mark('|'));
        let mut all = vec![self.choice()?];
        while self.take(Piece::Mark('|')) {
            all.push(self.choice()?);
        }
        Some(Choices { all, first: Set::NONE })
    }

    fn choice(&mut self) -> Option<Choice> {
        let outer = std::mem::take(&mut self.slots);
        let mut parts = Vec::new();
        while !matches!(self.peek(0), None | Some(Piece::Mark('|' | ')' | ']' | '{'))) {
            let named = match (self.peek(0), self.peek(1)) {
                (Some(Piece::Word(name)), Some(Piece::Mark('='))) => Some(name),
                _ => None,
            };
            if let Some(name) = named {
                self.at = self.at.saturating_add(2);
                self.slots.push(name);
            }
            let want = self.want()?;
            parts.push(Part { want, held: named.is_some() });
        }
        let action = if self.take(Piece::Mark('{')) {
            let action = self.action()?;
            self.expect(Piece::Mark('}'))?;
            Some(action)
        } else {
            None
        };
        if self.slots.is_empty() && action.is_none() {
            let quiet = |part: &Part| matches!(part.want, Want::Ahead(..) | Want::Cut);
            if parts.iter().filter(|part| !quiet(part)).count() == 1 {
                for part in &mut parts {
                    part.held = !quiet(part);
                }
            }
        }
        self.slots = outer;
        let invalid = matches!(parts.as_slice(), [Part { want: Want::Rule(rule), .. }]
            if self.names.get(*rule).is_some_and(|name| name.starts_with("invalid_")));
        Some(Choice { parts, action, first: Set::NONE, invalid })
    }

    fn want(&mut self) -> Option<Want> {
        if self.take(Piece::Mark('~')) {
            return Some(Want::Cut);
        }
        if self.take(Piece::Mark('&')) {
            if self.take(Piece::Mark('&')) {
                let Piece::Token(text) = self.next()? else { return None };
                return kind(text).map(Want::Forced);
            }
            return Some(Want::Ahead(Box::new(self.want()?), true));
        }
        if self.take(Piece::Mark('!')) {
            return Some(Want::Ahead(Box::new(self.want()?), false));
        }
        let want = self.atom()?;
        Some(match self.peek(0) {
            Some(Piece::Mark('?')) => {
                self.at = self.at.saturating_add(1);
                Want::Maybe(Box::new(want))
            }
            Some(Piece::Mark(mark @ ('*' | '+'))) => {
                self.at = self.at.saturating_add(1);
                Want::Many { item: Box::new(want), between: None, some: mark == '+' }
            }
            Some(Piece::Mark('.')) => {
                self.at = self.at.saturating_add(1);
                let Want::Kind(between) = want else { return None };
                let item = Box::new(self.atom()?);
                self.expect(Piece::Mark('+'))?;
                Want::Many { item, between: Some(between), some: true }
            }
            _ => want,
        })
    }

    fn atom(&mut self) -> Option<Want> {
        match self.next()? {
            Piece::Word("SOFT_KEYWORD") => Some(Want::AnyWord),
            Piece::Word(name) => {
                let rule = self.names.iter().position(|rule| *rule == name).map(Want::Rule);
                rule.or_else(|| kind(name).map(Want::Kind))
            }
            Piece::Text(text) if text.starts_with(|c: char| c.is_alphabetic() || c == '_') => Some(Want::Word(text)),
            Piece::Token(text) | Piece::Text(text) => kind(text).map(Want::Kind),
            Piece::Mark('(') => {
                let choices = self.choices()?;
                self.expect(Piece::Mark(')'))?;
                Some(Want::Group(choices))
            }
            Piece::Mark('[') => {
                let choices = self.choices()?;
                self.expect(Piece::Mark(']'))?;
                Some(Want::Maybe(Box::new(Want::Group(choices))))
            }
            Piece::Mark(_) => None,
        }
    }

    fn action(&mut self) -> Option<Action> {
        let word = match self.next()? {
            Piece::Text(text) => return Some(Action::Text(text.replace("\\\"", "\""))),
            Piece::Word(word) => word,
            _ => return None,
        };
        if let Some(slot) = self.slots.iter().position(|slot| *slot == word) {
            if !self.take(Piece::Mark('.')) {
                return Some(Action::Slot(slot));
            }
            return match self.next()? {
                Piece::Word("id") => Some(Action::Field(slot, 0)),
                Piece::Word("args") => Some(Action::Field(slot, 1)),
                Piece::Word("keywords") => Some(Action::Field(slot, 2)),
                Piece::Word("line") => Some(Action::Line(slot)),
                _ => None,
            };
        }
        if self.take(Piece::Mark('(')) {
            let mut args = Vec::new();
            while !self.take(Piece::Mark(')')) {
                args.push(self.action()?);
                self.take(Piece::Mark(','));
            }
            let helper = build::HELPERS.iter().find(|(name, _)| *name == word);
            return match helper {
                Some((_, helper)) => Some(Action::Call(*helper, args)),
                None => named(word).map(|kind| Action::Node(kind, args)),
            };
        }
        Some(match word {
            "_" | "None" => Action::Nothing,
            "True" => Action::Truth(true),
            "False" => Action::Truth(false),
            "Ellipsis" => Action::Ellipsis,
            _ if word.ends_with("_TARGETS") => Action::Text(word.to_owned()),
            _ => match word.parse() {
                Ok(number) => Action::Number(number),
                Err(_) => Action::Mark(named(word)?),
            },
        })
    }
}

// ------------------------------------------------------------------ the first tokens

/// Finds the tokens with which each rule and alternative can start. One that can match nothing
/// has all of them.
fn find_first(rules: &mut [Rule]) {
    loop {
        let known: Vec<Set> = rules.iter().map(|rule| rule.choices.first).collect();
        for rule in rules.iter_mut() {
            start_choices(&mut rule.choices, &known);
        }
        if rules.iter().zip(known).all(|(rule, known)| rule.choices.first == known) {
            return;
        }
    }
}

fn start_choices(choices: &mut Choices, known: &[Set]) {
    for choice in &mut choices.all {
        choice.first = Set::NONE;
        let mut open = true;
        for part in &mut choice.parts {
            let (first, passes) = start_want(&mut part.want, known);
            if open {
                choice.first = choice.first.or(first);
                open = passes;
            }
        }
        if open {
            choice.first = Set::ALL;
        }
        choices.first = choices.first.or(choice.first);
    }
}

/// The tokens with which it starts, and whether it can match nothing.
fn start_want(want: &mut Want, known: &[Set]) -> (Set, bool) {
    match want {
        Want::Kind(kind) => (Set::of(*kind), false),
        Want::Word(_) | Want::AnyWord => (Set::of(scan::NAME), false),
        Want::Rule(rule) => (known.get(*rule).copied().unwrap_or(Set::ALL), false),
        Want::Group(choices) => {
            start_choices(choices, known);
            (choices.first, false)
        }
        Want::Maybe(item) => (start_want(item, known).0, true),
        Want::Many { item, some, .. } => (start_want(item, known).0, !*some),
        Want::Ahead(item, _) => {
            start_want(item, known);
            (Set::NONE, true)
        }
        Want::Forced(_) => (Set::ALL, false),
        Want::Cut => (Set::NONE, true),
    }
}

/// Finds the rules that start with themselves. Of several that start with each other, the first
/// one grows.
fn find_loops(rules: &mut [Rule]) {
    let after = |want: &Want| match want {
        Want::Kind(kind) => Set::of(*kind),
        Want::Rule(rule) => rules.get(*rule).map_or(Set::ALL, |rule| rule.choices.first),
        _ => Set::ALL,
    };
    let starts = |rule: &Rule| -> Vec<(usize, Set)> {
        let pairs = rule.choices.all.iter().filter_map(|choice| match choice.parts.as_slice() {
            [Part { want: Want::Rule(rule), .. }, rest @ ..] => {
                Some((*rule, rest.first().map_or(Set::NONE, |part| after(&part.want))))
            }
            _ => None,
        });
        pairs.collect()
    };
    let starts: Vec<Vec<(usize, Set)>> = rules.iter().map(starts).collect();
    for (index, rule) in rules.iter_mut().enumerate() {
        let direct = starts.get(index).into_iter().flatten();
        for (next, after) in direct {
            // `attr` starts with `name_or_attr`, which starts with `attr`.
            let back = starts.get(*next).into_iter().flatten().any(|(other, _)| *other == index && *next > index);
            if *next == index || back {
                rule.kept = Kept::Grows;
                rule.grows = rule.grows.or(*after);
            }
        }
    }
}
