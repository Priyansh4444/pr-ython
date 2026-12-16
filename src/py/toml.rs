//! `tomllib`: the rules of `CPython`'s parser in their order, so that a broken document gets the
//! same error at the same place.

use super::builtins::{Kw, decode_bytes, no_kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::library::Trace;
use super::modules::exact_args;
use super::objects::Obj;
use super::shared::{Shared, Text};
use super::value::{ExcKind, ExcObj, Hasher64, Key, Map, TypeKind, Value, str_repr};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Deeper values are left to `CPython`, which has a limit of its own.
const DEPTH: usize = 100;
const KEY_PARTS: usize = 1000;

/// What was declared about the part of a key, and its parts.
#[derive(Default)]
struct Flags {
    explicit: bool,
    /// An inline array or table, in which nothing can be added.
    frozen: bool,
    nested: HashMap<Text, Self, Hasher64>,
}

impl Flags {
    fn get(&self, key: &[Text]) -> Option<&Self> {
        key.iter().try_fold(self, |flags, part| flags.nested.get(part))
    }

    fn explicit(&self, key: &[Text]) -> bool {
        !key.is_empty() && self.get(key).is_some_and(|flags| flags.explicit)
    }

    fn frozen(&self, key: &[Text]) -> bool {
        let mut flags = self;
        for part in key {
            match flags.nested.get(part) {
                Some(next) if !next.frozen => flags = next,
                found => return found.is_some(),
            }
        }
        false
    }

    fn at(&mut self, key: &[Text]) -> &mut Self {
        key.iter().fold(self, |flags, part| flags.nested.entry(part.clone()).or_default())
    }

    fn forget(&mut self, key: &[Text]) {
        if let Some((last, parents)) = key.split_last() {
            let found = parents.iter().try_fold(self, |flags, part| flags.nested.get_mut(part));
            if let Some(flags) = found {
                flags.nested.remove(last);
            }
        }
    }
}

type Table = Rc<RefCell<super::value::Dict>>;

/// The table that `key` names from `root` on, which is created if it is missing. `None` if
/// another value is in the way.
fn nest(root: &Table, key: &[Text], lists: bool) -> Option<Table> {
    let mut table = root.clone();
    for part in key {
        let name = Key(Value::Str(part.clone()));
        let found = table.borrow().map.get(&name).cloned();
        let mut next = found.unwrap_or_else(|| {
            let new = Value::dict(Map::default());
            table.borrow_mut().map.insert(name, new.clone());
            new
        });
        if lists && let Value::List(items) = &next {
            let last = items.borrow().last().cloned()?;
            next = last;
        }
        let Value::Dict(inner) = next else { return None };
        table = inner;
    }
    Some(table)
}

fn new_table() -> Table {
    Rc::new(RefCell::new(super::value::Dict { map: Map::default(), kind: super::value::DictKind::Plain }))
}

const fn bare(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

const fn blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

const fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n')
}

const fn illegal(byte: u8) -> bool {
    byte.is_ascii_control() && byte != b'\t'
}

const fn illegal_in_lines(byte: u8) -> bool {
    illegal(byte) && byte != b'\n'
}

fn key_repr(key: &[Text]) -> String {
    Value::tuple(key.iter().cloned().map(Value::Str).collect()).repr_string()
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        self.text.get(self.at..).unwrap_or_default()
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    const fn step(&mut self, bytes: usize) {
        self.at = self.at.saturating_add(bytes);
    }

    fn take(&mut self, expected: &str) -> bool {
        let found = self.rest().starts_with(expected);
        if found {
            self.step(expected.len());
        }
        found
    }

    fn skip(&mut self, accept: impl Fn(u8) -> bool) -> &'a str {
        let rest = self.rest();
        let len = rest.bytes().take_while(|&byte| accept(byte)).count();
        self.step(len);
        rest.get(..len).unwrap_or_default()
    }

    /// The error `message` at the current position.
    fn error(&self, message: impl Into<String>) -> Ex {
        let message = message.into();
        let before = self.text.get(..self.at).unwrap_or(self.text);
        let line = memchr::memchr_iter(b'\n', before.as_bytes()).count().saturating_add(1);
        let pos = before.chars().count();
        let column = before.rsplit('\n').next().unwrap_or_default().chars().count().saturating_add(1);
        let full = if self.at >= self.text.len() {
            format!("{message} (at end of document)")
        } else {
            format!("{message} (at line {line}, column {column})")
        };
        let mut error = ExcObj::new(ExcKind::TomlDecodeError, vec![Value::string(full)], true);
        let int = |n| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
        error.attrs = vec![
            ("msg", Value::string(message)),
            ("doc", Value::str(self.text)),
            ("pos", int(pos)),
            ("lineno", int(line)),
            ("colno", int(column)),
        ];
        error.library.set(Trace::Unknown);
        Ex::Py(Rc::new(error))
    }

    /// The text up to `end`, after which the parser then is.
    fn until(&mut self, end: &str, illegal: fn(u8) -> bool) -> R<&'a str> {
        let rest = self.rest();
        let Some(len) = memchr::memmem::find(rest.as_bytes(), end.as_bytes()) else {
            self.at = self.text.len();
            let mut expected = String::new();
            str_repr(end, &mut expected);
            return Err(self.error(format!("Expected {expected}")));
        };
        let found = rest.get(..len).unwrap_or_default();
        self.check(found, illegal)?;
        self.step(len.saturating_add(end.len()));
        Ok(found)
    }

    fn check(&mut self, text: &str, illegal: fn(u8) -> bool) -> R<()> {
        let Some((at, byte)) = text.bytes().enumerate().find(|&(_, byte)| illegal(byte)) else { return Ok(()) };
        self.step(at);
        Err(self.error(format!("Found invalid character {}", Value::string(char::from(byte).into()).repr_string())))
    }

    fn comment(&mut self) -> R<()> {
        if self.peek() == Some(b'#') {
            self.step(1);
            let rest = self.rest();
            let text = rest.split('\n').next().unwrap_or_default();
            self.check(text, illegal)?;
            self.step(text.len());
        }
        Ok(())
    }

    fn comments_and_space(&mut self) -> R<()> {
        loop {
            let before = self.at;
            self.skip(space);
            self.comment()?;
            if self.at == before {
                return Ok(());
            }
        }
    }

    fn document(&mut self) -> R<Value> {
        let root = new_table();
        let mut flags = Flags::default();
        let mut pending = Vec::new();
        let mut header = Vec::new();
        loop {
            self.skip(blank);
            match self.peek() {
                None => break,
                Some(b'\n') => {
                    self.step(1);
                    continue;
                }
                Some(byte) if bare(byte) || matches!(byte, b'"' | b'\'') => {
                    self.statement(&root, &mut flags, &mut pending, &header)?;
                }
                Some(b'[') => {
                    for key in std::mem::take(&mut pending) {
                        let key: Vec<Text> = key;
                        flags.at(&key).explicit = true;
                    }
                    header = self.header(&root, &mut flags)?;
                }
                Some(b'#') => {}
                Some(_) => return Err(self.error("Invalid statement")),
            }
            self.skip(blank);
            self.comment()?;
            match self.peek() {
                None => break,
                Some(b'\n') => self.step(1),
                Some(_) => return Err(self.error("Expected newline or end of document after a statement")),
            }
        }
        Ok(Value::Dict(root))
    }

    /// `[table]` or `[[array of tables]]`.
    fn header(&mut self, root: &Table, flags: &mut Flags) -> R<Vec<Text>> {
        self.step(1);
        let list = self.take("[");
        self.skip(blank);
        let key = self.key()?;
        if !list && (flags.explicit(&key) || flags.frozen(&key)) {
            return Err(self.error(format!("Cannot declare {} twice", key_repr(&key))));
        }
        if list && flags.frozen(&key) {
            return Err(self.error(format!("Cannot mutate immutable namespace {}", key_repr(&key))));
        }
        if list {
            flags.forget(&key);
        }
        flags.at(&key).explicit = true;
        let placed = if list { append_table(root, &key) } else { nest(root, &key, true).map(|_| ()) };
        if placed.is_none() {
            return Err(self.error("Cannot overwrite a value"));
        }
        if !self.take(if list { "]]" } else { "]" }) {
            return Err(self.error(if list {
                "Expected ']]' at the end of an array declaration"
            } else {
                "Expected ']' at the end of a table declaration"
            }));
        }
        Ok(key)
    }

    /// `key = value` below `header`.
    fn statement(&mut self, root: &Table, flags: &mut Flags, pending: &mut Vec<Vec<Text>>, header: &[Text]) -> R<()> {
        let (key, value) = self.pair(0)?;
        let full = [header, &key].concat();
        for end in header.len().saturating_add(1)..full.len() {
            let table = full.get(..end).unwrap_or_default();
            if flags.explicit(table) {
                return Err(self.error(format!("Cannot redefine namespace {}", key_repr(table))));
            }
            pending.push(table.to_vec());
        }
        let Some((last, parent)) = full.split_last() else { return unsupported("a TOML pair without a key") };
        if flags.frozen(parent) {
            return Err(self.error(format!("Cannot mutate immutable namespace {}", key_repr(parent))));
        }
        let name = Key(Value::Str(last.clone()));
        let table = nest(root, parent, true).filter(|table| !table.borrow().map.contains_key(&name));
        let Some(table) = table else { return Err(self.error("Cannot overwrite a value")) };
        if matches!(value, Value::Dict(_) | Value::List(_)) {
            flags.at(&full).frozen = true;
        }
        table.borrow_mut().map.insert(name, value);
        Ok(())
    }

    fn pair(&mut self, depth: usize) -> R<(Vec<Text>, Value)> {
        let key = self.key()?;
        if !self.take("=") {
            return Err(self.error("Expected '=' after a key in a key/value pair"));
        }
        self.skip(blank);
        Ok((key, self.value(depth)?))
    }

    fn key(&mut self) -> R<Vec<Text>> {
        let mut key = Vec::new();
        loop {
            key.push(match self.peek() {
                Some(byte) if bare(byte) => Text::from(self.skip(bare)),
                Some(b'\'') => {
                    self.step(1);
                    Text::from(self.until("'", illegal)?)
                }
                Some(b'"') => {
                    self.step(1);
                    Text::from(self.basic(false)?)
                }
                _ => return Err(self.error("Invalid initial character for a key part")),
            });
            if key.len() > KEY_PARTS {
                return unsupported("a TOML key of so many parts");
            }
            self.skip(blank);
            if !self.take(".") {
                return Ok(key);
            }
            self.skip(blank);
        }
    }

    fn value(&mut self, depth: usize) -> R<Value> {
        match self.peek() {
            Some(quote @ (b'"' | b'\'')) => return self.string(quote == b'\''),
            Some(b't') if self.take("true") => return Ok(Value::Bool(true)),
            Some(b'f') if self.take("false") => return Ok(Value::Bool(false)),
            Some(b'[' | b'{') if depth >= DEPTH => return unsupported("deeply nested TOML"),
            Some(b'[') => return self.array(depth.saturating_add(1)),
            Some(b'{') => return self.inline_table(depth.saturating_add(1)),
            _ => {}
        }
        if let Some(value) = self.date()? {
            return Ok(value);
        }
        if clock(self.rest()).is_some() {
            return unsupported("a TOML time without a date");
        }
        if let Some(value) = self.number()? {
            return Ok(value);
        }
        for (name, value) in [("inf", f64::INFINITY), ("nan", f64::NAN)] {
            let rest = self.rest();
            let (sign, body) = rest.strip_prefix(['+', '-']).map_or((0, rest), |body| (1, body));
            if body.starts_with(name) {
                self.step(name.len().saturating_add(sign));
                return Ok(Value::new_float(if rest.starts_with('-') { -value } else { value }));
            }
        }
        Err(self.error("Invalid value"))
    }

    fn array(&mut self, depth: usize) -> R<Value> {
        self.step(1);
        let mut items = Vec::new();
        loop {
            self.comments_and_space()?;
            if self.take("]") {
                return Ok(Value::list(items));
            }
            items.push(self.value(depth)?);
            self.comments_and_space()?;
            if self.take("]") {
                return Ok(Value::list(items));
            }
            if !self.take(",") {
                return Err(self.error("Unclosed array"));
            }
        }
    }

    fn inline_table(&mut self, depth: usize) -> R<Value> {
        self.step(1);
        let root = new_table();
        let mut flags = Flags::default();
        loop {
            self.comments_and_space()?;
            if self.take("}") {
                return Ok(Value::Dict(root));
            }
            let (key, value) = self.pair(depth)?;
            if flags.frozen(&key) {
                return Err(self.error(format!("Cannot mutate immutable namespace {}", key_repr(&key))));
            }
            let Some((last, parent)) = key.split_last() else { return unsupported("a TOML pair without a key") };
            let Some(table) = nest(&root, parent, false) else { return Err(self.error("Cannot overwrite a value")) };
            let name = Key(Value::Str(last.clone()));
            if table.borrow().map.contains_key(&name) {
                return Err(self.error(format!("Duplicate inline table key {}", name.0.repr_string())));
            }
            let container = matches!(value, Value::Dict(_) | Value::List(_));
            table.borrow_mut().map.insert(name, value);
            self.comments_and_space()?;
            if self.take("}") {
                return Ok(Value::Dict(root));
            }
            if !self.take(",") {
                return Err(self.error("Unclosed inline table"));
            }
            if container {
                flags.at(&key).frozen = true;
            }
        }
    }

    fn string(&mut self, literal: bool) -> R<Value> {
        let (quote, triple) = if literal { ("'", "'''") } else { ("\"", "\"\"\"") };
        if !self.take(triple) {
            self.step(1);
            return if literal {
                self.until("'", illegal).map(Value::str)
            } else {
                self.basic(false).map(Value::string)
            };
        }
        self.take("\n");
        let mut text = if literal { self.until(triple, illegal_in_lines)?.to_owned() } else { self.basic(true)? };
        // Up to two more quotes belong to the text.
        for _ in 0..2 {
            if !self.take(quote) {
                break;
            }
            text.push_str(quote);
        }
        Ok(Value::string(text))
    }

    /// The rest of a string with escapes, up to its closing quotes.
    fn basic(&mut self, lines: bool) -> R<String> {
        let mut out = String::new();
        let illegal = if lines { illegal_in_lines } else { illegal };
        loop {
            out.push_str(self.skip(|byte| !illegal(byte) && !matches!(byte, b'"' | b'\\')));
            match self.peek() {
                None => return Err(self.error("Unterminated string")),
                Some(b'"') if !lines || self.rest().starts_with("\"\"\"") => {
                    self.step(if lines { 3 } else { 1 });
                    return Ok(out);
                }
                Some(b'"') => {
                    out.push('"');
                    self.step(1);
                }
                Some(b'\\') => {
                    if let Some(c) = self.escape(lines)? {
                        out.push(c);
                    }
                }
                Some(byte) => {
                    let shown = Value::string(char::from(byte).into()).repr_string();
                    return Err(self.error(format!("Illegal character {shown}")));
                }
            }
        }
    }

    fn escape(&mut self, lines: bool) -> R<Option<char>> {
        self.step(1);
        let Some(c) = self.rest().chars().next() else {
            return Err(self.error("Unescaped '\\' in a string"));
        };
        self.step(c.len_utf8());
        Ok(Some(match c {
            ' ' | '\t' | '\n' if lines => {
                if c != '\n' {
                    self.skip(blank);
                    match self.peek() {
                        None => return Ok(None),
                        Some(b'\n') => self.step(1),
                        Some(_) => return Err(self.error("Unescaped '\\' in a string")),
                    }
                }
                self.skip(space);
                return Ok(None);
            }
            'x' => self.hex(2)?,
            'u' => self.hex(4)?,
            'U' => self.hex(8)?,
            'b' => '\x08',
            't' => '\t',
            'n' => '\n',
            'f' => '\x0c',
            'r' => '\r',
            'e' => '\x1b',
            '"' | '\\' => c,
            _ => return Err(self.error("Unescaped '\\' in a string")),
        }))
    }

    fn hex(&mut self, len: usize) -> R<char> {
        let digits = self.rest().get(..len).filter(|text| text.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let Some(code) = digits.and_then(|digits| u32::from_str_radix(digits, 16).ok()) else {
            return Err(self.error("Invalid hex value"));
        };
        self.step(len);
        char::from_u32(code).ok_or_else(|| self.error("Escaped character is not a Unicode scalar value"))
    }

    fn date(&mut self) -> R<Option<Value>> {
        let bytes = self.rest().as_bytes();
        let Some([y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2]) = bytes.first_chunk().copied() else { return Ok(None) };
        let (Some(century), Some(year)) = (pair([y1, y2]), pair([y3, y4])) else { return Ok(None) };
        let Some(month) = pair([m1, m2]).filter(|month| (1..=12).contains(month)) else { return Ok(None) };
        let Some(day) = pair([d1, d2]).filter(|day| (1..=31).contains(day)) else { return Ok(None) };
        let date = [century.saturating_mul(100).saturating_add(year), month, day];
        let start = self.at;
        self.step(10);
        let rest = self.rest();
        let time = rest.strip_prefix(['T', 't', ' ']).and_then(clock);
        let value = if let Some((time, len)) = time {
            self.step(len.saturating_add(1));
            let rest = self.rest().as_bytes();
            let offset = match rest {
                [b'Z' | b'z', ..] => Some((0, 1)),
                [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2, ..] => pair([*h1, *h2])
                    .filter(|&hours| hours < 24)
                    .zip(pair([*m1, *m2]).filter(|&minutes| minutes < 60))
                    .map(|(hours, minutes)| hours.saturating_mul(60).saturating_add(minutes))
                    .map(|minutes| (if *sign == b'-' { minutes.saturating_neg() } else { minutes }, 6)),
                _ => None,
            };
            self.step(offset.map_or(0, |(_, len)| len));
            super::datetime::moment_at(date, time, offset.map(|(minutes, _)| minutes))
        } else {
            super::datetime::date_at(date)
        };
        match value {
            Err(Ex::Py(_)) => {
                self.at = start;
                Err(self.error("Invalid date or datetime"))
            }
            value => value.map(Some),
        }
    }

    fn number(&mut self) -> R<Option<Value>> {
        let rest = self.rest();
        let bytes = rest.as_bytes();
        // Digits with single underscores between them.
        let digits = |from: usize, radix: u32| {
            let mut end = from;
            loop {
                let at = |index: usize| bytes.get(index).copied();
                let next = if end > from && at(end) == Some(b'_') { end.saturating_add(1) } else { end };
                match at(next) {
                    Some(byte) if char::from(byte).is_digit(radix) => end = next.saturating_add(1),
                    _ => return end,
                }
            }
        };
        let clean = |range: std::ops::Range<usize>| rest.get(range).unwrap_or_default().replace('_', "");
        let based = match bytes {
            [b'0', b'x', ..] => Some(16),
            [b'0', b'b', ..] => Some(2),
            [b'0', b'o', ..] => Some(8),
            _ => None,
        };
        let big = || Ex::Unsupported("a TOML integer beyond 64 bits".into());
        if let Some(radix) = based {
            let end = digits(2, radix);
            if end > 2 {
                self.step(end);
                return i64::from_str_radix(&clean(2..end), radix).map(|n| Some(Value::Int(n))).map_err(|_| big());
            }
        }
        let start = usize::from(rest.starts_with(['+', '-']));
        let whole = if bytes.get(start) == Some(&b'0') { start.saturating_add(1) } else { digits(start, 10) };
        if whole == start {
            return Ok(None);
        }
        let mut end = whole;
        if bytes.get(end) == Some(&b'.') {
            let from = end.saturating_add(1);
            let fraction = digits(from, 10);
            end = if fraction > from { fraction } else { end };
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            let mut from = end.saturating_add(1);
            from = from.saturating_add(usize::from(matches!(bytes.get(from), Some(b'+' | b'-'))));
            let exponent = digits(from, 10);
            end = if exponent > from { exponent } else { end };
        }
        self.step(end);
        let text = clean(0..end);
        if end == whole {
            return text.parse().map(|n| Some(Value::Int(n))).map_err(|_| big());
        }
        text.parse().map(|n| Some(Value::Float(n))).map_err(|_| Ex::Unsupported("a TOML float".into()))
    }
}

/// Adds a table to the list that `key` names.
fn append_table(root: &Table, key: &[Text]) -> Option<()> {
    let (last, parent) = key.split_last()?;
    let table = nest(root, parent, true)?;
    let name = Key(Value::Str(last.clone()));
    let new = Value::dict(Map::default());
    let mut table = table.borrow_mut();
    match table.map.get(&name) {
        Some(Value::List(items)) => items.borrow_mut().push(new),
        Some(_) => return None,
        None => {
            table.map.insert(name, Value::list(vec![new]));
        }
    }
    Some(())
}

fn pair([a, b]: [u8; 2]) -> Option<i64> {
    let digit = |byte: u8| char::from(byte).to_digit(10).map(i64::from);
    Some(digit(a)?.saturating_mul(10).saturating_add(digit(b)?))
}

/// The hour, minute, second and microsecond at the start of `text`, and its length.
fn clock(text: &str) -> Option<([i64; 4], usize)> {
    let bytes = text.as_bytes();
    let [h1, h2, b':', m1, m2] = *bytes.first_chunk()? else { return None };
    let hour = pair([h1, h2]).filter(|&hour| hour < 24)?;
    let minute = pair([m1, m2]).filter(|&minute| minute < 60)?;
    let second = match bytes.get(5..8) {
        Some(&[b':', s1, s2]) => pair([s1, s2]).filter(|&second| second < 60),
        _ => None,
    };
    let Some(second) = second else { return Some(([hour, minute, 0, 0], 5)) };
    let fraction = text.get(8..).and_then(|rest| rest.strip_prefix('.')).unwrap_or_default();
    let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return Some(([hour, minute, second, 0], 8));
    }
    let micros = format!("{:0<6}", fraction.get(..digits.min(6))?).parse().ok()?;
    Some(([hour, minute, second, micros], digits.saturating_add(9)))
}

fn loads(value: &Value) -> R<Value> {
    let text = match value {
        Value::Str(text) => text,
        Value::Instance(_) => return unsupported("tomllib.loads() of this object"),
        other => {
            return Err(Interp::type_error(format!("Expected str object, not '{}'", other.type_name())));
        }
    };
    let text = if text.contains("\r\n") { text.replace("\r\n", "\n") } else { text.to_string() };
    Parser { text: &text, at: 0 }.document()
}

pub fn function(name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    if take_kw(&mut kw, "parse_float").is_some_and(|value| !matches!(value, Value::Type(TypeKind::Float))) {
        return unsupported("parse_float");
    }
    no_kw(&kw, name)?;
    let [value] = exact_args(args, name)?;
    if name == "loads" {
        return loads(value);
    }
    let Value::Obj(object) = value else { return unsupported("tomllib.load() of this object") };
    let Obj::File(file) = &**object else { return unsupported("tomllib.load() of this object") };
    if file.borrow().reading && !file.borrow().closed && !file.borrow().binary {
        return Err(Interp::type_error("File must be opened in binary mode, e.g. use `open('foo.toml', 'rb')`"));
    }
    let Value::Bytes(data) = super::fs::read_bytes(object)? else { return unsupported("tomllib.load()") };
    let data: Shared<u8> = data;
    loads(&decode_bytes(&data, None, None, "decode")?)
}
