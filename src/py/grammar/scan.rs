//! Tokens as `CPython`'s tokenizer makes them, one at a time and only when they are asked for, so
//! that its errors come in the order in which it finds them.

use super::{Failure, Pos, Stop, Trouble, unsure};
use unicode_normalization::char::is_combining_mark;

/// The names of the kinds of tokens, then the operators and the keywords. A kind is a number that
/// stands for its place here.
#[rustfmt::skip]
pub const KINDS: &[&str] = &[
    "ENDMARKER", "NAME", "NUMBER", "STRING", "FSTRING_START", "FSTRING_MIDDLE", "FSTRING_END", "NEWLINE", "INDENT",
    "DEDENT", "OP",
    "**=", "//=", "<<=", ">>=", "...", "**", "//", "<<", ">>", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "@=",
    "==", "!=", "<=", ">=", "->", ":=", "+", "-", "*", "/", "%", "&", "|", "^", "~", "@", "<", ">", "=", "(", ")", "[",
    "]", "{", "}", ",", ":", ".", ";", "!",
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
    "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal",
    "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

pub const END: u8 = 0;
pub const NAME: u8 = 1;
pub const NUMBER: u8 = 2;
pub const STRING: u8 = 3;
pub const FSTRING_START: u8 = 4;
pub const FSTRING_MIDDLE: u8 = 5;
const FSTRING_END: u8 = 6;
pub const NEWLINE: u8 = 7;
pub const INDENT: u8 = 8;
pub const DEDENT: u8 = 9;
const OP: u8 = 10;
/// Where the keywords start.
const KEYWORDS: usize = 59;

const TAB: u32 = 8;
const NESTED: usize = 200;
const INDENTS: usize = 100;
const NESTED_STRINGS: usize = 150;
const NESTED_FIELDS: i32 = 3;

/// The kind with this name.
pub fn kind(name: &str) -> Option<u8> {
    KINDS.iter().position(|known| *known == name).and_then(|kind| u8::try_from(kind).ok())
}

#[derive(Debug, Clone)]
pub struct Token<'a> {
    pub kind: u8,
    pub text: &'a str,
    pub start: Pos,
    pub end: Pos,
    /// How many brackets are open after it.
    pub level: usize,
    /// The source of the expression in a replacement field that this token ends.
    pub field: Option<String>,
}

impl Token<'_> {
    pub const END: Self = {
        let pos = Pos { line: 0, column: None };
        Self { kind: END, text: "", start: pos, end: pos, level: 0, field: None }
    };
}

/// What the tokenizer is reading: the program, or an f-string.
#[derive(Debug, Clone)]
struct Mode {
    /// Whether it is between the replacement fields of an f-string.
    literal: bool,
    quote: u8,
    quotes: usize,
    raw: bool,
    /// Where the string starts, and the line it starts on.
    start: usize,
    line_start: usize,
    line: u32,
    /// How many brackets are open in the string, and how many of them around the replacement
    /// field, starting at -1.
    depth: i32,
    field_depth: i32,
    field: Field,
    in_spec: bool,
}

/// A replacement field.
#[derive(Debug, Clone, Default)]
struct Field {
    start: usize,
    /// Whether there is an `=` after the expression.
    debug: bool,
}

/// Where in a line the tokenizer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Start,
    Between,
    Token,
}

struct Bracket {
    kind: u8,
    line: u32,
    column: usize,
}

pub struct Scanner<'a> {
    source: &'a str,
    bytes: &'a [u8],
    at: usize,
    /// The current line, and where it starts and ends.
    line: u32,
    line_start: usize,
    line_end: usize,
    place: Place,
    /// The start of the line on which the current token starts.
    buffer: usize,
    /// Columns with tabs to the next multiple of eight, and with tabs as single characters.
    indents: Vec<(u32, u32)>,
    pending: i32,
    brackets: Vec<Bracket>,
    modes: Vec<Mode>,
    /// Whether it gives a warning about the source.
    pub warned: bool,
    /// Whether it came to the end.
    pub ended: bool,
    /// Whether the source is read line by line.
    streams: bool,
}

const fn starts_name(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 128
}

const fn in_name(byte: u8) -> bool {
    starts_name(byte) || byte.is_ascii_digit()
}

fn is_digit(byte: Option<u8>) -> bool {
    byte.is_some_and(|byte| byte.is_ascii_digit())
}

fn shown(byte: u8) -> char {
    char::from(byte)
}

impl<'a> Scanner<'a> {
    /// `source` ends with a line break.
    pub fn new(source: &'a str, streams: bool) -> Self {
        let program = Mode {
            literal: false,
            quote: 0,
            quotes: 0,
            raw: false,
            start: 0,
            line_start: 0,
            line: 0,
            depth: 0,
            field_depth: -1,
            field: Field::default(),
            in_spec: false,
        };
        Self {
            source,
            bytes: source.as_bytes(),
            at: 0,
            line: 0,
            line_start: 0,
            line_end: 0,
            place: Place::Start,
            buffer: 0,
            indents: vec![(0, 0)],
            pending: 0,
            brackets: Vec::new(),
            modes: vec![program],
            warned: false,
            ended: false,
            streams,
        }
    }

    // -------------------------------------------------------------- characters

    fn next(&mut self) -> Option<u8> {
        if self.at == self.line_end {
            let Some(rest) = self.bytes.get(self.line_end..).filter(|rest| !rest.is_empty()) else {
                self.ended = true;
                return None;
            };
            let len = memchr::memchr(b'\n', rest).map_or(rest.len(), |end| end.saturating_add(1));
            self.line = self.line.saturating_add(1);
            self.line_start = self.at;
            if self.place != Place::Token {
                self.buffer = self.at;
            }
            self.line_end = self.line_end.saturating_add(len);
        }
        let byte = self.bytes.get(self.at).copied();
        self.at = self.at.saturating_add(1);
        byte
    }

    /// Goes back before `byte`, which was read last.
    const fn back(&mut self, byte: Option<u8>) {
        if byte.is_some() {
            self.at = self.at.saturating_sub(1);
        }
    }

    fn peek(&mut self) -> Option<u8> {
        let byte = self.next();
        self.back(byte);
        byte
    }

    const fn column(&self) -> usize {
        self.at.saturating_sub(self.line_start)
    }

    pub const fn pos(&self) -> Pos {
        Pos::new(self.line, self.column())
    }

    /// The column of an error at a token that has none.
    pub const fn reached(&self) -> usize {
        if self.ended && self.streams { 0 } else { self.column() }
    }

    fn text(&self, start: usize, end: usize) -> &'a str {
        self.source.get(start..end).unwrap_or_default()
    }

    fn mode(&mut self) -> Result<&mut Mode, Stop> {
        self.modes.last_mut().ok_or(Stop::Unsure("the state of the tokenizer"))
    }

    pub const fn in_string(&self) -> bool {
        self.modes.len() > 1
    }

    /// Whether the f-string around here is raw.
    pub fn is_raw(&self) -> bool {
        self.modes.last().is_some_and(|mode| mode.raw)
    }

    // -------------------------------------------------------------- errors

    /// An error in the current line, up to where the tokenizer is.
    fn error<T>(&self, message: impl Into<String>) -> Result<T, Stop> {
        let column = self.text(self.line_start, self.at).chars().count();
        self.error_between(column, column, message)
    }

    /// An error between two columns, which count characters from one.
    fn error_at<T>(&self, column: usize, end: usize, message: impl Into<String>) -> Result<T, Stop> {
        self.error_between(column, end, message)
    }

    fn error_between<T>(&self, column: usize, end: usize, message: impl Into<String>) -> Result<T, Stop> {
        let text = self.text(self.line_start, self.bytes.len()).split('\n').next().unwrap_or_default();
        Err(Stop::Token(Box::new(Failure {
            kind: Trouble::Syntax,
            message: message.into(),
            start: Pos::new(self.line, column),
            end: Pos::new(self.line, end),
            text: text.to_owned(),
        })))
    }

    /// An error that is reported for the whole of the current line.
    fn error_on_line<T>(&self, kind: Trouble, column: usize, end: Option<usize>, message: &str) -> Result<T, Stop> {
        let text = self.text(self.line_start, self.line_end);
        let inside = text.bytes().take(column).filter(|byte| byte & 0xc0 != 0x80).count();
        let column = inside.saturating_add(usize::from(column > text.len()));
        Err(Stop::Reader(Box::new(Failure {
            kind,
            message: message.to_owned(),
            start: Pos::new(self.line, column),
            end: Pos { line: self.line, column: end },
            text: text.to_owned(),
        })))
    }

    /// The source ends inside a bracket.
    pub fn unclosed(&self) -> Option<Failure> {
        let bracket = self.brackets.last()?;
        let text = self.error_text(bracket.line);
        let column = text.bytes().take(bracket.column.saturating_add(1)).filter(|byte| byte & 0xc0 != 0x80).count();
        let failure = Failure {
            kind: Trouble::Syntax,
            message: format!("'{}' was never closed", shown(bracket.kind)),
            start: Pos::new(bracket.line, column),
            end: Pos::new(bracket.line, 0),
            text,
        };
        Some(failure)
    }

    /// The line as an error shows it.
    pub fn error_text(&self, line: u32) -> String {
        if self.line <= line {
            return self.text(self.line_start, self.line_end).to_owned();
        }
        let index = usize::try_from(line).unwrap_or(0).saturating_sub(1);
        self.source.split('\n').nth(index).unwrap_or_default().to_owned()
    }

    fn at_end<T>(&self) -> Result<T, Stop> {
        self.unclosed().map_or_else(
            || self.error_on_line(Trouble::Syntax, self.column(), None, "unexpected EOF while parsing"),
            |failure| Err(Stop::End(Box::new(failure))),
        )
    }

    // -------------------------------------------------------------- tokens

    fn token(&self, kind: u8, start: usize, from: Pos) -> Token<'a> {
        Token {
            kind,
            text: self.text(start, self.at),
            start: from,
            end: self.pos(),
            level: self.brackets.len(),
            field: None,
        }
    }

    /// A token without text or columns.
    const fn mark(&self, kind: u8) -> Token<'a> {
        let pos = Pos { line: self.line, column: None };
        Token { kind, text: "", start: pos, end: pos, level: self.brackets.len(), field: None }
    }

    pub fn read(&mut self) -> Result<Token<'a>, Stop> {
        if self.mode()?.literal { self.read_literal() } else { self.read_program() }
    }

    fn read_program(&mut self) -> Result<Token<'a>, Stop> {
        loop {
            let starts = std::mem::replace(&mut self.place, Place::Between) == Place::Start;
            let blank = starts && self.indentation()?;
            if self.pending != 0 {
                let kind = if self.pending < 0 { DEDENT } else { INDENT };
                self.pending = self.pending.saturating_sub(self.pending.signum());
                return Ok(self.mark(kind));
            }
            let c = loop {
                match self.next() {
                    Some(b' ' | b'\t' | 0x0c) => {}
                    // The next line goes on with this one.
                    Some(b'\\') => {
                        self.place = Place::Token;
                        self.continued()?;
                    }
                    c => break c,
                }
            };
            let start = self.at.saturating_sub(usize::from(c.is_some()));
            let from = Pos::new(self.line, start.saturating_sub(self.line_start));
            let c = if c == Some(b'#') { self.comment() } else { c };
            let Some(c) = c else {
                return if self.brackets.is_empty() { Ok(self.mark(END)) } else { self.at_end() };
            };
            if c != b'\n' {
                self.place = Place::Token;
                return self.read_token(c, start, from);
            }
            self.place = Place::Start;
            if !blank && self.brackets.is_empty() {
                let mut token = self.token(NEWLINE, start, from);
                token.end = Pos::new(self.line, self.column());
                return Ok(token);
            }
        }
    }

    /// Passes a comment and gives what follows it.
    fn comment(&mut self) -> Option<u8> {
        loop {
            match self.next() {
                None | Some(b'\n') => break (self.at > 0).then_some(b'\n'),
                Some(_) => {}
            }
        }
    }

    /// Reads the line break after a backslash.
    fn continued(&mut self) -> Result<(), Stop> {
        if self.next() != Some(b'\n') {
            const MESSAGE: &str = "unexpected character after line continuation character";
            let column = self.at.saturating_sub(self.buffer);
            return self.error_on_line(Trouble::Syntax, column, Some(0), MESSAGE);
        }
        if self.peek().is_none() { self.at_end() } else { Ok(()) }
    }

    /// Reads the indentation of a line and tells whether there is nothing else on it.
    fn indentation(&mut self) -> Result<bool, Stop> {
        let (mut column, mut other) = (0_u32, 0_u32);
        let mut first = 0;
        let c = loop {
            match self.next() {
                Some(b' ') => {
                    column = column.saturating_add(1);
                    other = other.saturating_add(1);
                }
                Some(b'\t') => {
                    column = column.checked_div(TAB).unwrap_or(0).saturating_add(1).saturating_mul(TAB);
                    other = other.saturating_add(1);
                }
                Some(0x0c) => (column, other) = (0, 0),
                Some(b'\\') => {
                    first = if first == 0 { column } else { first };
                    self.continued()?;
                }
                c => break c,
            }
        };
        self.back(c);
        if matches!(c, Some(b'#' | b'\n')) {
            return Ok(true);
        }
        if !self.brackets.is_empty() {
            return Ok(false);
        }
        if first != 0 {
            (column, other) = (first, first);
        }
        let (known, known_other) = self.indents.last().copied().unwrap_or_default();
        if column > known {
            if self.indents.len() >= INDENTS {
                return unsure("indentation with many levels");
            }
            if other <= known_other {
                return self.mixed_tabs();
            }
            self.pending = self.pending.saturating_add(1);
            self.indents.push((column, other));
            return Ok(false);
        }
        while self.indents.len() > 1 && self.indents.last().is_some_and(|(known, _)| column < *known) {
            self.pending = self.pending.saturating_sub(1);
            self.indents.pop();
        }
        let (known, known_other) = self.indents.last().copied().unwrap_or_default();
        if column != known {
            self.at = self.line_end;
            let column = self.column();
            let message = "unindent does not match any outer indentation level";
            return self.error_on_line(Trouble::Indentation, column, None, message);
        }
        if other == known_other { Ok(false) } else { self.mixed_tabs() }
    }

    fn mixed_tabs<T>(&self) -> Result<T, Stop> {
        self.error_on_line(Trouble::Tab, 1, Some(0), "inconsistent use of tabs and spaces in indentation")
    }

    /// Reads the token that starts with `c`.
    fn read_token(&mut self, c: u8, start: usize, from: Pos) -> Result<Token<'a>, Stop> {
        if starts_name(c) {
            return self.name(c, start, from);
        }
        if c.is_ascii_digit() || c == b'.' && is_digit(self.peek()) {
            self.number(c, start)?;
            return Ok(self.token(NUMBER, start, from));
        }
        if matches!(c, b'"' | b'\'') {
            self.string(c, start)?;
            return Ok(self.token(STRING, start, from));
        }
        self.operator(c, start, from)
    }

    fn name(&mut self, first: u8, start: usize, from: Pos) -> Result<Token<'a>, Stop> {
        let mut c = Some(first);
        let mut seen: Vec<u8> = Vec::new();
        while let Some(letter @ (b'b' | b'u' | b'r' | b'f' | b't')) = c.map(|c| c.to_ascii_lowercase()) {
            if seen.contains(&letter) {
                break;
            }
            seen.push(letter);
            c = self.next();
            let Some(quote @ (b'"' | b'\'')) = c else { continue };
            for (one, other) in
                [(b'u', b'b'), (b'u', b'r'), (b'u', b'f'), (b'u', b't'), (b'b', b'f'), (b'b', b't'), (b'f', b't')]
            {
                if seen.contains(&one) && seen.contains(&other) {
                    let message = format!("'{}' and '{}' prefixes are incompatible", shown(one), shown(other));
                    return self.error_at(from.column().saturating_add(1), self.column(), message);
                }
            }
            if seen.contains(&b't') {
                return unsure("template strings");
            }
            if seen.contains(&b'f') {
                return self.open_string(quote, seen.contains(&b'r'), start, from);
            }
            self.string(quote, start)?;
            return Ok(self.token(STRING, start, from));
        }
        while c.is_some_and(in_name) {
            c = self.next();
        }
        self.back(c);
        let text = self.text(start, self.at);
        if !text.is_ascii() {
            self.check_name(text, start)?;
        }
        let kind = KINDS.iter().skip(KEYWORDS).position(|keyword| *keyword == text);
        let kind = kind.and_then(|kind| u8::try_from(kind.saturating_add(KEYWORDS)).ok()).unwrap_or(NAME);
        Ok(self.token(kind, start, from))
    }

    /// Fails for a name with a character that no name has.
    fn check_name(&mut self, name: &str, start: usize) -> Result<(), Stop> {
        for (at, c) in name.char_indices().filter(|(_, c)| !c.is_ascii()) {
            if c.is_alphabetic() {
                continue;
            }
            if c.is_numeric() || is_combining_mark(c) || "··\u{2118}\u{212e}゛゜・･".contains(c) {
                return unsure("a name with an unusual character");
            }
            self.at = start.saturating_add(at).saturating_add(c.len_utf8());
            let code = u32::from(c);
            let message = if super::super::printable::is_printable(c) {
                format!("invalid character '{c}' (U+{code:04X})")
            } else {
                format!("invalid non-printable character U+{code:04X}")
            };
            return self.error(message);
        }
        Ok(())
    }

    // -------------------------------------------------------------- numbers

    /// Reads digits and gives what follows them.
    fn digits(&mut self) -> Result<Option<u8>, Stop> {
        loop {
            let mut c = self.next();
            while is_digit(c) {
                c = self.next();
            }
            if c != Some(b'_') {
                return Ok(c);
            }
            let c = self.next();
            self.back(c);
            if !is_digit(c) {
                return self.error("invalid decimal literal");
            }
        }
    }

    fn number(&mut self, first: u8, start: usize) -> Result<(), Stop> {
        let mut c;
        let mut leading = None;
        if first == b'.' {
            return self.fraction();
        }
        if first == b'0' {
            c = self.next();
            match c.map(|c| c.to_ascii_lowercase()) {
                Some(b'x') => return self.radix(16, "hexadecimal"),
                Some(b'o') => return self.radix(8, "octal"),
                Some(b'b') => return self.radix(2, "binary"),
                _ => {}
            }
            while matches!(c, Some(b'0' | b'_')) {
                let blank = c == Some(b'_');
                c = self.next();
                if blank && !is_digit(c) {
                    self.back(c);
                    return self.error("invalid decimal literal");
                }
            }
            if is_digit(c) {
                leading = Some(self.at);
                self.back(c);
                c = self.digits()?;
            }
        } else {
            c = self.digits()?;
        }
        match c.map(|c| c.to_ascii_lowercase()) {
            Some(b'.') => return self.fraction(),
            Some(b'e') => return self.exponent(c),
            Some(b'j') => return self.imaginary(),
            _ => {}
        }
        if let Some(end) = leading {
            const MESSAGE: &str = "leading zeros in decimal integer literals are not permitted; use an 0o prefix for octal \
                                   integers";
            self.back(c);
            let column = |at: usize| at.saturating_sub(self.line_start);
            return self.error_at(
                self.characters(column(start).saturating_add(1)),
                self.characters(column(end)),
                MESSAGE,
            );
        }
        self.end_of_number(c, "decimal")
    }

    /// The column in characters, from one, for one in bytes.
    fn characters(&self, column: usize) -> usize {
        let before = self.bytes.get(self.line_start..).unwrap_or_default().iter().take(column.saturating_sub(1));
        before.filter(|byte| **byte & 0xc0 != 0x80).count().saturating_add(1)
    }

    /// Reads what follows the point of a number.
    fn fraction(&mut self) -> Result<(), Stop> {
        let mut c = self.next();
        if is_digit(c) {
            c = self.digits()?;
        }
        match c {
            Some(b'e' | b'E') => self.exponent(c),
            Some(b'j' | b'J') => self.imaginary(),
            _ => self.end_of_number(c, "decimal"),
        }
    }

    fn exponent(&mut self, letter: Option<u8>) -> Result<(), Stop> {
        let mut c = self.next();
        if matches!(c, Some(b'+' | b'-')) {
            c = self.next();
            if !is_digit(c) {
                self.back(c);
                return self.error("invalid decimal literal");
            }
        } else if !is_digit(c) {
            self.back(c);
            return self.end_of_number(letter, "decimal");
        }
        c = self.digits()?;
        if matches!(c, Some(b'j' | b'J')) { self.imaginary() } else { self.end_of_number(c, "decimal") }
    }

    fn imaginary(&mut self) -> Result<(), Stop> {
        let c = self.next();
        self.end_of_number(c, "imaginary")
    }

    fn radix(&mut self, radix: u32, name: &str) -> Result<(), Stop> {
        let is = |c: Option<u8>| c.is_some_and(|c| shown(c).is_digit(radix));
        let mut c = self.next();
        loop {
            if c == Some(b'_') {
                c = self.next();
            }
            if !is(c) {
                break;
            }
            while is(c) {
                c = self.next();
            }
            if c != Some(b'_') {
                if !is_digit(c) {
                    return self.end_of_number(c, name);
                }
                break;
            }
        }
        if let Some(digit) = c.filter(u8::is_ascii_digit) {
            return self.error(format!("invalid digit '{}' in {name} literal", shown(digit)));
        }
        self.back(c);
        self.error(format!("invalid {name} literal"))
    }

    /// Goes back before `c`, which follows a number and must not continue it.
    fn end_of_number(&mut self, c: Option<u8>, name: &str) -> Result<(), Stop> {
        self.back(c);
        let rest = self.bytes.get(self.at..).unwrap_or_default();
        let len = rest.iter().take_while(|byte| in_name(**byte)).count();
        let word = rest.get(..len).unwrap_or_default();
        if matches!(word, b"and" | b"else" | b"for" | b"or" | b"not") || matches!(rest, [b'i', b'f' | b'n' | b's', ..])
        {
            self.warned = true;
        } else if c.is_some_and(|c| c < 128 && in_name(c)) {
            return self.error(format!("invalid {name} literal"));
        }
        Ok(())
    }

    // -------------------------------------------------------------- strings

    /// Reads the two quotes that follow the first if there are three, and tells how many there
    /// are: none at all follow in an empty literal.
    fn quotes(&mut self, quote: u8) -> usize {
        let rest = self.bytes.get(self.at..).unwrap_or_default();
        let more = rest.iter().take(2).take_while(|byte| **byte == quote).count();
        if more == 2 {
            self.next();
            self.next();
            3
        } else {
            1
        }
    }

    /// Reads a literal behind its first quote.
    fn string(&mut self, quote: u8, start: usize) -> Result<(), Stop> {
        let (line, line_start) = (self.line, self.line_start);
        let quotes = self.quotes(quote);
        let (mut closing, mut escaped) = (0_usize, false);
        while closing != quotes {
            let c = self.next();
            match c {
                None => {}
                Some(b'\n') if quotes == 1 => {}
                Some(b'\\') => {
                    closing = 0;
                    escaped |= self.next() == Some(quote);
                    continue;
                }
                Some(c) => {
                    closing = if c == quote { closing.saturating_add(1) } else { 0 };
                    continue;
                }
            }
            let found = self.line;
            self.at = start.saturating_add(1);
            (self.line, self.line_start) = (line, line_start);
            if self.in_string() {
                let mode = self.mode()?;
                if mode.quote == quote && mode.quotes == quotes {
                    return self.unfinished_field();
                }
            }
            let hint = if escaped { "; perhaps you escaped the end quote?" } else { "" };
            return if quotes == 3 {
                self.error(format!("unterminated triple-quoted string literal (detected at line {found})"))
            } else {
                self.error(format!("unterminated string literal (detected at line {found}){hint}"))
            };
        }
        Ok(())
    }

    /// The quote that ends the f-string comes before the end of a replacement field.
    fn unfinished_field(&mut self) -> Result<(), Stop> {
        let mode = self.mode()?;
        let inner = usize::try_from(mode.depth.saturating_sub(mode.field_depth)).unwrap_or(0);
        let line = self.brackets.iter().rev().nth(inner.saturating_sub(1)).map_or(self.line, |bracket| bracket.line);
        if line == self.line {
            self.error("f-string: expecting '}'")
        } else {
            self.error(format!("f-string: expecting '}}' to close '{{' on line {line}"))
        }
    }

    fn open_string(&mut self, quote: u8, raw: bool, start: usize, from: Pos) -> Result<Token<'a>, Stop> {
        let quotes = self.quotes(quote);
        if self.modes.len() >= NESTED_STRINGS {
            return unsure("f-strings in many f-strings");
        }
        self.modes.push(Mode {
            literal: true,
            quote,
            quotes,
            raw,
            start,
            line_start: self.line_start,
            line: self.line,
            depth: 0,
            field_depth: -1,
            field: Field::default(),
            in_spec: false,
        });
        Ok(self.token(FSTRING_START, start, from))
    }

    /// Starts a replacement field at the bracket that comes next.
    fn enter_field(&mut self) -> Result<(), Stop> {
        let field_start = self.at.saturating_add(1);
        let mode = self.mode()?;
        mode.field.start = field_start;
        mode.field_depth = mode.field_depth.saturating_add(1);
        mode.literal = false;
        if mode.field_depth >= NESTED_FIELDS {
            return unsure("fields in many fields");
        }
        Ok(())
    }

    /// Reads a piece of an f-string that is no replacement field, or its end.
    fn read_literal(&mut self) -> Result<Token<'a>, Stop> {
        let c = self.peek();
        let (start, from) = (self.at, self.pos());
        let rest = self.bytes.get(start..).unwrap_or_default();
        if c == Some(b'{') && rest.get(1) != Some(&b'{') {
            self.enter_field()?;
            return self.read_program();
        }
        let mode = self.mode()?.clone();
        if rest.iter().take(mode.quotes).filter(|byte| **byte == mode.quote).count() == mode.quotes {
            self.at = start.saturating_add(mode.quotes);
            self.modes.pop();
            return Ok(self.token(FSTRING_END, start, from));
        }
        let in_spec = mode.in_spec && mode.field_depth >= 0;
        let (mut closing, mut named) = (0_usize, false);
        while closing != mode.quotes {
            let c = self.next();
            if c == Some(mode.quote) {
                closing = closing.saturating_add(1);
                continue;
            }
            closing = 0;
            match c {
                Some(b'\n') if mode.quotes == 1 || in_spec => return self.broken_line(&mode, in_spec, start, from),
                None => return self.unterminated(&mode),
                Some(bracket @ (b'{' | b'}')) => {
                    if bracket == b'}' && named {
                        return Ok(self.token(FSTRING_MIDDLE, start, from));
                    }
                    let double = self.peek() == Some(bracket) && !in_spec && (bracket == b'{' || mode.depth == 0);
                    if double {
                        let token = self.token(FSTRING_MIDDLE, start, from);
                        self.next();
                        // The second bracket is left out of the text and part of the range.
                        return Ok(Token { end: self.pos(), ..token });
                    }
                    self.back(c);
                    let token = self.token(FSTRING_MIDDLE, start, from);
                    if bracket == b'{' {
                        self.enter_field()?;
                    }
                    let mode = self.mode()?;
                    mode.literal = false;
                    mode.in_spec = false;
                    return Ok(token);
                }
                Some(b'\\') => {
                    let after = self.next();
                    if matches!(after, Some(b'{' | b'}')) {
                        self.warned |= !mode.raw;
                        self.back(after);
                    } else if after == Some(b'N') && !mode.raw && self.peek() == Some(b'{') {
                        self.next();
                        named = true;
                    }
                }
                Some(_) => {}
            }
        }
        self.at = self.at.saturating_sub(mode.quotes);
        Ok(self.token(FSTRING_MIDDLE, start, from))
    }

    /// The line ends before the f-string or its format specification does.
    fn broken_line(&mut self, mode: &Mode, in_spec: bool, start: usize, from: Pos) -> Result<Token<'a>, Stop> {
        if !in_spec {
            return self.unterminated(mode);
        }
        if mode.quotes == 1 {
            return self.error("f-string: newlines are not allowed in format specifiers for single quoted f-strings");
        }
        self.back(Some(b'\n'));
        let mode = self.mode()?;
        mode.literal = false;
        mode.in_spec = false;
        Ok(self.token(FSTRING_MIDDLE, start, from))
    }

    fn unterminated(&mut self, mode: &Mode) -> Result<Token<'a>, Stop> {
        let found = self.line;
        self.at = mode.start.saturating_add(1);
        (self.line, self.line_start) = (mode.line, mode.line_start);
        let quoted = if mode.quotes == 3 { "triple-quoted " } else { "" };
        self.error(format!("unterminated {quoted}f-string literal (detected at line {found})"))
    }

    // -------------------------------------------------------------- operators

    fn operator(&mut self, c: u8, start: usize, from: Pos) -> Result<Token<'a>, Stop> {
        let mut field = None;
        if self.in_string() && matches!(c, b':' | b'}' | b'!' | b'{') {
            let mode = self.mode()?.clone();
            let depth = mode.depth.saturating_sub(i32::from(c != b'{'));
            let ends = mode.field_depth >= 0 && (depth == 0 || depth == 1 && (mode.field.debug || mode.in_spec));
            if ends && c != b'{' && mode.field.debug {
                field = Some(without_comments(self.text(mode.field.start, start)));
            }
            if c == b':' && mode.field_depth >= 0 && depth == mode.field_depth {
                let mode = self.mode()?;
                mode.literal = true;
                mode.in_spec = true;
                let kind = kind(":").unwrap_or(OP);
                return Ok(Token { field, ..self.token(kind, start, from) });
            }
        }
        let rest = self.bytes.get(start..).unwrap_or_default();
        let found = KINDS.iter().take(KEYWORDS).skip(usize::from(OP).saturating_add(1));
        let found = found.enumerate().find(|(_, operator)| rest.starts_with(operator.as_bytes()));
        let Some((index, operator)) = found else {
            if c.is_ascii_control() {
                return self.error(format!("invalid non-printable character U+{c:04X}"));
            }
            return Ok(self.token(OP, start, from));
        };
        self.at = start.saturating_add(operator.len());
        match c {
            b'(' | b'[' | b'{' => {
                if self.brackets.len() >= NESTED {
                    return self.error("too many nested parentheses");
                }
                let column = from.column();
                self.brackets.push(Bracket { kind: c, line: self.line, column });
                if self.in_string() {
                    let mode = self.mode()?;
                    mode.depth = mode.depth.saturating_add(1);
                }
            }
            b')' | b']' | b'}' => self.close(c)?,
            b'=' if operator.len() == 1 => {
                let mode = self.mode()?;
                mode.field.debug |= mode.depth.saturating_sub(mode.field_depth) == 1;
            }
            _ => {}
        }
        let kind = u8::try_from(index).unwrap_or(0).saturating_add(OP).saturating_add(1);
        Ok(Token { field, ..self.token(kind, start, from) })
    }

    fn close(&mut self, c: u8) -> Result<(), Stop> {
        let inside = self.in_string();
        let mode = self.mode()?.clone();
        if inside && mode.depth == 0 && c == b'}' {
            return self.error("f-string: single '}' is not allowed");
        }
        let Some(open) = self.brackets.pop() else {
            return self.error(format!("unmatched '{}'", shown(c)));
        };
        if !matches!((open.kind, c), (b'(', b')') | (b'[', b']') | (b'{', b'}')) {
            let (c, kind) = (shown(c), shown(open.kind));
            if inside && open.kind == b'{' && mode.depth.saturating_sub(1) == mode.field_depth {
                return self.error(format!("f-string: unmatched '{c}'"));
            }
            let place = if open.line == self.line { String::new() } else { format!(" on line {}", open.line) };
            return self.error(format!("closing parenthesis '{c}' does not match opening parenthesis '{kind}'{place}"));
        }
        if inside {
            let mode = self.mode()?;
            mode.depth = mode.depth.saturating_sub(1);
            if mode.depth < 0 {
                return self.error(format!("f-string: unmatched '{}'", shown(c)));
            }
            if c == b'}' && mode.depth == mode.field_depth {
                mode.field_depth = mode.field_depth.saturating_sub(1);
                mode.literal = true;
                mode.in_spec = false;
                mode.field.debug = false;
            }
        }
        Ok(())
    }
}

/// The text of an expression without the comments in it.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut quote = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '#' && quote.is_none() {
            if chars.any(|c| c == '\n') {
                out.push('\n');
            }
            continue;
        }
        out.push(c);
        match c {
            '\\' => out.extend(chars.next()),
            '"' | '\'' if quote.is_none() => quote = Some(c),
            _ if quote == Some(c) => quote = None,
            _ => {}
        }
    }
    out
}
