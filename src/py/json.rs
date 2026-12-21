//! json.loads / json.dumps with CPython-compatible output and errors.

use super::builtins::{Kw, call_method, no_kw, sort_values, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::Obj;
use super::shared::{Shared, Text};
use super::value::{ExcKind, ExcObj, Key, Map, Value, float_repr};
use smallvec::SmallVec;
use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write;
use std::rc::Rc;

// Each array owns its own bounded hint. Keep the original validated bytes
// through the colon, plus the already interned key. Values are always parsed.
type RowHint<'a> = Vec<(&'a [u8], Text)>;

struct Decoder<'a> {
    doc: &'a str,
    tail: &'a [u8],
    keys: KeyMemo,
}

// One memo per document, shared by nested objects. Short records need no
// separate hash table. Move the same string handles into a set on overflow.
enum KeyMemo {
    Inline(SmallVec<[Text; 8]>),
    Hashed(HashSet<Text, foldhash::fast::RandomState>),
}

impl KeyMemo {
    fn intern(&mut self, text: &str) -> Text {
        let existing = match self {
            Self::Inline(keys) => keys.iter().find(|&key| key.as_ref() == text),
            Self::Hashed(keys) => keys.get(text),
        };
        if let Some(key) = existing {
            return key.clone();
        }
        let key = Text::from(text);
        match self {
            Self::Inline(keys) if keys.len() < keys.inline_size() => keys.push(key.clone()),
            Self::Inline(keys) => *self = Self::Hashed(keys.drain(..).chain([key.clone()]).collect()),
            Self::Hashed(keys) => {
                keys.insert(key.clone());
            }
        }
        key
    }
}

fn skip_ascii(mut text: &[u8], matches: impl Fn(u8) -> bool) -> &[u8] {
    while let Some((&byte, tail)) = text.split_first() {
        if !matches(byte) {
            break;
        }
        text = tail;
    }
    text
}

impl<'a> Decoder<'a> {
    const fn offset(&self, tail: &[u8]) -> usize {
        self.doc.len().saturating_sub(tail.len())
    }

    fn text(&self, start: &[u8], end: &[u8]) -> R<&'a str> {
        self.doc
            .get(self.offset(start)..self.offset(end))
            .ok_or_else(|| Ex::Unsupported("invalid JSON scan boundary".into()))
    }

    #[cold]
    fn error_at(&self, message: &str, tail: &[u8]) -> Ex {
        decode_error(self.doc, message, self.offset(tail))
    }

    fn error(&self, message: &str) -> Ex {
        self.error_at(message, self.tail)
    }

    fn skip_space(&mut self) {
        self.tail = skip_ascii(self.tail, |byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'));
    }

    fn consume(&mut self, byte: u8) -> bool {
        if let Some(tail) = self.tail.strip_prefix(&[byte]) {
            self.tail = tail;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize, mut hint: Option<&mut RowHint<'a>>) -> R<Value> {
        let (literal, value) = match self.tail.first() {
            Some(b'"') => {
                return self.string().map(|text| match text {
                    Cow::Borrowed(s) => Value::str(s),
                    Cow::Owned(s) => Value::string(s),
                });
            }
            Some(b'{' | b'[') if depth >= 400 => return unsupported("deeply nested JSON"),
            Some(b'{') => {
                let map = self.collection::<b'}', _>(Map::default(), |decoder, map| {
                    let key = match hint.as_deref_mut() {
                        Some(row) => decoder.row_property(row, map)?,
                        None => decoder.property()?,
                    };
                    decoder.skip_space();
                    map.insert(Key(Value::Str(key)), decoder.value(depth.saturating_add(1), None)?);
                    Ok(())
                })?;
                if let Some(row) = hint {
                    row.truncate(map.len());
                }
                return Ok(Value::dict(map));
            }
            Some(b'[') => {
                let mut row = RowHint::new();
                return self
                    .collection::<b']', _>(Vec::new(), |decoder, array| {
                        array.push(decoder.value(depth.saturating_add(1), Some(&mut row))?);
                        Ok(())
                    })
                    .map(Value::list);
            }
            Some(b'n') => ("null", Value::None),
            Some(b't') => ("true", Value::Bool(true)),
            Some(b'f') => ("false", Value::Bool(false)),
            // json.loads reuses one NaN distinct from math.nan.
            Some(b'N') => ("NaN", Value::Float(f64::from_bits(f64::NAN.to_bits() | 1))),
            Some(b'I') => ("Infinity", Value::Float(f64::INFINITY)),
            Some(b'-') if self.tail.starts_with(b"-Infinity") => ("-Infinity", Value::Float(f64::NEG_INFINITY)),
            Some(b'-' | b'0'..=b'9') => return self.number(),
            _ => return Err(self.error("Expecting value")),
        };
        self.tail = self.tail.strip_prefix(literal.as_bytes()).ok_or_else(|| self.error("Expecting value"))?;
        Ok(value)
    }

    fn number(&mut self) -> R<Value> {
        let text = self.tail;
        let digits = text.strip_prefix(b"-").unwrap_or(text);
        let integral = digits.strip_prefix(b"0").unwrap_or_else(|| skip_ascii(digits, |b| b.is_ascii_digit()));
        if integral.len() == digits.len() {
            return Err(self.error_at("Expecting value", text));
        }
        let mut end = integral;
        if let [b'.', first, ..] = end
            && first.is_ascii_digit()
        {
            end = skip_ascii(end.get(1..).unwrap_or_default(), |b| b.is_ascii_digit());
        }
        if let [b'e' | b'E', exp @ ..] = end {
            let exp = match exp {
                [b'+' | b'-', digits @ ..] => digits,
                _ => exp,
            };
            let tail = skip_ascii(exp, |b| b.is_ascii_digit());
            if tail.len() != exp.len() {
                end = tail;
            }
        }
        self.tail = end;
        let token = self.text(text, end)?;
        if integral.len() == end.len() {
            token.parse::<i64>().map_or_else(|_| super::bigint::parse(token, 10, false), |n| Ok(Value::Int(n)))
        } else {
            fast_float2::parse::<f64, _>(token).map(Value::Float).map_err(|_| Ex::Unsupported("float literal".into()))
        }
    }

    /// Borrow unescaped strings. Scan quotes, backslashes, and control bytes in one 8-byte SWAR pass.
    fn string(&mut self) -> R<Cow<'a, str>> {
        let quoted = self.tail;
        self.consume(b'"');
        let mut out = None::<String>;
        loop {
            let text = self.tail;
            let end = next_escape(text, 0, false).unwrap_or(text.len());
            let (_, tail) =
                text.split_at_checked(end).ok_or_else(|| Ex::Unsupported("invalid JSON string boundary".into()))?;
            let span = self.text(text, tail)?;
            self.tail = tail;
            if let Some(&b) = tail.first() {
                if b == b'"' {
                    self.tail = tail.get(1..).unwrap_or_default();
                    return Ok(out.map_or(Cow::Borrowed(span), |mut decoded| {
                        decoded.push_str(span);
                        Cow::Owned(decoded)
                    }));
                }
                if b < 0x20 {
                    return Err(decode_error(self.doc, "Invalid control character at", self.offset(tail)));
                }
            } else {
                return Err(self.error_at("Unterminated string starting at", quoted));
            }
            let [b'\\', escape, ..] = tail else {
                return Err(self.error_at("Unterminated string starting at", quoted));
            };
            self.tail = tail.get(1..).unwrap_or_default();
            let escaped = if *escape == b'u' {
                self.unicode_escape()?
            } else {
                let index = b"\"\\/bfnrt".iter().position(|code| code == escape);
                let value = index
                    .and_then(|index| b"\"\\/\x08\x0c\n\r\t".get(index))
                    .ok_or_else(|| self.error_at("Invalid \\escape", tail))?;
                self.tail = tail.get(2..).unwrap_or_default();
                char::from(*value)
            };
            let decoded = out.get_or_insert_with(|| String::with_capacity(span.len().saturating_add(32)));
            decoded.push_str(span);
            decoded.push(escaped);
        }
    }

    fn unicode_escape(&mut self) -> R<char> {
        let high = self.hex4()?;
        let low = if (0xd800..0xdc00).contains(&high) && self.tail.starts_with(b"\\u") {
            self.consume(b'\\');
            Some(self.hex4()?)
        } else {
            None
        };
        char::decode_utf16(std::iter::once(high).chain(low))
            .next()
            .and_then(Result::ok)
            .ok_or_else(|| Ex::Unsupported("lone surrogate in JSON string".into()))
    }

    fn hex4(&mut self) -> R<u16> {
        let invalid = || self.error("Invalid \\uXXXX escape");
        let (prefix, tail) = self.tail.split_at_checked(5).ok_or_else(invalid)?;
        let [_, digits @ ..] = prefix else { return Err(invalid()) };
        let value = digits
            .iter()
            .try_fold(0_u16, |value, &b| {
                let digit = u16::try_from(char::from(b).to_digit(16)?).ok()?;
                Some(value.wrapping_shl(4) | digit)
            })
            .ok_or_else(invalid)?;
        self.tail = tail;
        Ok(value)
    }

    fn collection<const CLOSE: u8, T>(
        &mut self,
        mut items: T,
        mut add: impl FnMut(&mut Self, &mut T) -> R<()>,
    ) -> R<T> {
        self.tail = self.tail.get(1..).unwrap_or_default();
        self.skip_space();
        if self.consume(CLOSE) {
            return Ok(items);
        }
        loop {
            add(self, &mut items)?;
            self.skip_space();
            if self.consume(CLOSE) {
                return Ok(items);
            }
            let comma = self.tail;
            if !self.consume(b',') {
                return Err(self.error("Expecting ',' delimiter"));
            }
            self.skip_space();
            if self.tail.first() == Some(&CLOSE) {
                let message = if CLOSE == b'}' {
                    "Illegal trailing comma before end of object"
                } else {
                    "Illegal trailing comma before end of array"
                };
                return Err(self.error_at(message, comma));
            }
        }
    }

    fn row_property(&mut self, row: &mut RowHint<'a>, map: &mut Map) -> R<Text> {
        // A duplicate key can change the predicted column. The exact byte
        // check makes this only a miss, and map.insert keeps normal semantics.
        let column = map.len();
        if let Some((prefix, key)) = row.get(column)
            && let Some(rest) = self.tail.strip_prefix(*prefix)
        {
            if column == 0 {
                map.reserve(row.len());
            }
            self.tail = rest;
            return Ok(key.clone());
        }
        let start = self.tail;
        let key = self.property()?;
        if column < 64
            && let Some(prefix) = start.get(..start.len().saturating_sub(self.tail.len()))
        {
            let entry = (prefix, key.clone());
            if let Some(previous) = row.get_mut(column) {
                *previous = entry;
            } else {
                row.push(entry);
            }
        }
        Ok(key)
    }

    fn property(&mut self) -> R<Text> {
        if !self.tail.starts_with(b"\"") {
            return Err(self.error("Expecting property name enclosed in double quotes"));
        }
        let name = self.string()?;
        let name = self.keys.intern(&name);
        self.skip_space();
        if !self.consume(b':') {
            return Err(self.error("Expecting ':' delimiter"));
        }
        Ok(name)
    }
}

fn decode_error(text: &str, message: &str, byte: usize) -> Ex {
    let prefix = text.get(..byte).unwrap_or_default();
    let pos = prefix.chars().count();
    let lineno = memchr::memchr_iter(b'\n', prefix.as_bytes()).count().saturating_add(1);
    let colno = prefix.rsplit('\n').next().unwrap_or_default().chars().count().saturating_add(1);
    let full = format!("{message}: line {lineno} column {colno} (char {pos})");
    let mut obj = ExcObj::new(ExcKind::JSONDecodeError, vec![Value::string(full)], true);
    let int = |n| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
    obj.attrs = vec![
        ("msg", Value::str(message)),
        ("doc", Value::str(text)),
        ("pos", int(pos)),
        ("lineno", int(lineno)),
        ("colno", int(colno)),
    ];
    obj.library.set(super::library::json_decode(message, false));
    Ex::Py(Rc::new(obj))
}

pub fn loads_str(text: &str) -> R<Value> {
    if text.starts_with('\u{feff}') {
        return Err(decode_error(text, "Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    let mut decoder = Decoder { doc: text, tail: text.as_bytes(), keys: KeyMemo::Inline(SmallVec::new()) };
    decoder.skip_space();
    let value = decoder.value(0, None)?;
    decoder.skip_space();
    if decoder.tail.is_empty() { Ok(value) } else { Err(decoder.error("Extra data")) }
}

pub fn loads(args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > 1 {
        return unsupported("extra positional arguments for json.loads");
    }
    let s = args.into_iter().next().or_else(|| take_kw(&mut kw, "s"));
    for name in ["strict", "object_hook", "parse_float", "parse_int", "parse_constant", "object_pairs_hook", "cls"] {
        if let Some(v) = take_kw(&mut kw, name)
            && !matches!(v, Value::None)
            && !(name == "strict" && v.truthy())
        {
            return unsupported(format!("json.loads {name}"));
        }
    }
    no_kw(&kw, "loads")?;
    match s {
        Some(Value::Str(s)) => loads_str(&s),
        Some(value) if let Some(b) = super::bytearray::bytes_of(&value) => match std::str::from_utf8(&b) {
            Ok(s) if !s.starts_with('\u{feff}') && !matches!(&*b, [0, _, ..] | [_, 0, ..]) => loads_str(s),
            _ => unsupported("json.loads of non-UTF-8 bytes"),
        },
        Some(other) => Err(Interp::exc(
            ExcKind::TypeError,
            format!("the JSON object must be str, bytes or bytearray, not {}", other.short_type_name()),
        )),
        None => Err(Interp::exc_inexact(ExcKind::TypeError, "loads() missing 1 required positional argument: 's'")),
    }
}

enum InvalidKeys {
    Skip,
    Error,
}

pub struct Options {
    indent: Option<String>,
    item_sep: Text,
    key_sep: Text,
    sort_keys: bool,
    ensure_ascii: bool,
    allow_nan: bool,
    invalid_keys: InvalidKeys,
    default: Option<Value>,
}

pub fn options(interp: &mut Interp, kw: &mut Kw) -> R<Options> {
    let indent = match take_kw(kw, "indent") {
        None | Some(Value::None) => None,
        Some(Value::Int(n)) if n <= 1024 => Some(" ".repeat(usize::try_from(n.max(0)).unwrap_or(0))),
        Some(Value::Str(s)) => Some(s.to_string()),
        Some(_) => return unsupported("json indent type"),
    };
    let present = |value: &Value| !matches!(value, Value::None);
    let (item_sep, key_sep) = if let Some(sep) = take_kw(kw, "separators").filter(present) {
        let values = interp.collect_values(&sep)?;
        let [Value::Str(item), Value::Str(key)] = values.as_slice() else { return unsupported("json separators") };
        (item.clone(), key.clone())
    } else {
        (Text::from(if indent.is_some() { "," } else { ", " }), Text::from(": "))
    };
    let flag = |kw: &mut Kw, name: &str, default: bool| take_kw(kw, name).map_or(default, |v| v.truthy());
    let sort_keys = flag(kw, "sort_keys", false);
    let ensure_ascii = flag(kw, "ensure_ascii", true);
    let allow_nan = flag(kw, "allow_nan", true);
    let invalid_keys = if flag(kw, "skipkeys", false) { InvalidKeys::Skip } else { InvalidKeys::Error };
    if !flag(kw, "check_circular", true) {
        return unsupported("check_circular=False");
    }
    let default = take_kw(kw, "default").filter(present);
    if take_kw(kw, "cls").as_ref().is_some_and(present) {
        return unsupported("json cls");
    }
    Ok(Options { indent, item_sep, key_sep, sort_keys, ensure_ascii, allow_nan, invalid_keys, default })
}

const fn needs_escape(b: u8, ensure_ascii: bool) -> bool {
    b < 0x20 || b == b'"' || b == b'\\' || (ensure_ascii && b > 0x7e)
}

/// The index of the first byte at or after `from` that `encode_string` escapes. Eight bytes
/// are tested at once in a `u64`: a byte's flag is exact when no lower byte is flagged, which is
/// all the lowest set bit needs, so no byte is misjudged.
fn next_escape(bytes: &[u8], from: usize, ensure_ascii: bool) -> Option<usize> {
    const fn splat(byte: u8) -> u64 {
        u64::from_ne_bytes([byte; 8])
    }
    const ONES: u64 = splat(0x01);
    const HIGHS: u64 = splat(0x80);
    // Sets the high bit of each zero byte of `y`.
    let zero = |y: u64| y.wrapping_sub(ONES) & !y;
    let tail = bytes.get(from..)?;
    let (chunks, remainder) = tail.as_chunks::<8>();
    let mut offset = from;
    for &word in chunks {
        let x = u64::from_le_bytes(word);
        let below = x.wrapping_sub(splat(0x20)) & !x;
        let mut hits = (below | zero(x ^ splat(b'"')) | zero(x ^ splat(b'\\'))) & HIGHS;
        if ensure_ascii {
            // Non-ASCII bytes, and DEL.
            hits |= x & HIGHS | zero(x ^ splat(0x7f)) & HIGHS;
        }
        if hits != 0 {
            let index = usize::try_from(hits.trailing_zeros().checked_div(8)?).ok()?;
            return offset.checked_add(index);
        }
        offset = offset.checked_add(8)?;
    }
    let index = remainder.iter().position(|&b| needs_escape(b, ensure_ascii))?;
    offset.checked_add(index)
}

pub fn encode_string(s: &str, ensure_ascii: bool, out: &mut String) {
    out.push('"');
    let bytes = s.as_bytes();
    if let Some(first) = next_escape(bytes, 0, ensure_ascii) {
        let mut start = 0_usize;
        let mut i = first;
        while let Some(&b) = bytes.get(i) {
            if !needs_escape(b, ensure_ascii) {
                i = next_escape(bytes, i, ensure_ascii).unwrap_or(bytes.len());
                continue;
            }
            out.push_str(s.get(start..i).unwrap_or_default());
            let escape = match b {
                b'"' => "\\\"",
                b'\\' => "\\\\",
                b'\n' => "\\n",
                b'\r' => "\\r",
                b'\t' => "\\t",
                0x08 => "\\b",
                0x0c => "\\f",
                _ => {
                    let Some(c) = s.get(i..).and_then(|tail| tail.chars().next()) else {
                        break;
                    };
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        let _ = write!(out, "\\u{unit:04x}");
                    }
                    i = i.saturating_add(c.len_utf8());
                    start = i;
                    continue;
                }
            };
            out.push_str(escape);
            i = i.saturating_add(1);
            start = i;
        }
        out.push_str(s.get(start..).unwrap_or_default());
    } else {
        out.push_str(s);
    }
    out.push('"');
}

fn literal(value: &Value, allow_nan: bool, out: &mut String) -> R<bool> {
    match value {
        Value::None => out.push_str("null"),
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::Int(value) => {
            out.push_str(itoa::Buffer::new().format(*value));
        }
        Value::BigInt(value) => {
            let _ = write!(out, "{value}");
        }
        Value::Float(value) if value.is_finite() => float_repr(*value, out),
        Value::Float(value) if allow_nan => {
            out.push_str(if value.is_nan() {
                "NaN"
            } else if value.is_sign_negative() {
                "-Infinity"
            } else {
                "Infinity"
            });
        }
        Value::Float(value) => {
            let mut repr = String::new();
            float_repr(*value, &mut repr);
            return Err(Interp::exc(
                ExcKind::ValueError,
                format!("Out of range float values are not JSON compliant: {repr}"),
            ));
        }
        _ => return Ok(false),
    }
    Ok(true)
}

#[derive(Clone, Copy)]
enum Entries<'a> {
    Array(&'a [Value]),
    Object(&'a Map),
}

struct Encoder<'a> {
    interp: &'a mut Interp,
    opts: &'a Options,
    stack: Vec<*const ()>,
    out: String,
}

impl Encoder<'_> {
    fn newline(&mut self, level: usize) {
        if let Some(indent) = &self.opts.indent {
            self.out.push('\n');
            for _ in 0..level {
                self.out.push_str(indent);
            }
        }
    }

    fn enter(&mut self, id: *const ()) -> R<()> {
        if self.stack.contains(&id) {
            return Err(Interp::exc(ExcKind::ValueError, "Circular reference detected"));
        }
        if self.stack.len() > 400 {
            return unsupported("deeply nested structure");
        }
        self.stack.push(id);
        Ok(())
    }

    fn value(&mut self, value: &Value, level: usize) -> R<()> {
        match value {
            Value::Str(value) => encode_string(value, self.opts.ensure_ascii, &mut self.out),
            Value::Tuple(values) => self.collection(Shared::as_ptr(values).cast(), Entries::Array(values), level)?,
            Value::List(values) => {
                let id = Rc::as_ptr(values).cast();
                // A default callback can mutate a container while it is being encoded.
                if self.opts.default.is_some() {
                    let snapshot = values.borrow().clone();
                    self.collection(id, Entries::Array(&snapshot), level)?;
                } else {
                    self.collection(id, Entries::Array(&values.borrow()), level)?;
                }
            }
            Value::Dict(dict) => {
                let id = Rc::as_ptr(dict).cast();
                if self.opts.default.is_some() {
                    let snapshot = dict.borrow().map.clone();
                    self.collection(id, Entries::Object(&snapshot), level)?;
                } else {
                    self.collection(id, Entries::Object(&dict.borrow().map), level)?;
                }
            }
            other if let Some(plain) = super::enums::plain(other) => self.value(&plain, level)?,
            other if !literal(other, self.opts.allow_nan, &mut self.out)? => self.custom(other, level)?,
            _ => {}
        }
        Ok(())
    }

    fn custom(&mut self, value: &Value, level: usize) -> R<()> {
        if let Some(default) = &self.opts.default {
            let id = if let Value::Obj(obj) = value { Some(Rc::as_ptr(obj).cast()) } else { None };
            if let Some(id) = id {
                self.enter(id)?;
            }
            let converted = self.interp.call(default.clone(), vec![value.clone()], Vec::new())?;
            self.value(&converted, level)?;
            if id.is_some() {
                self.stack.pop();
            }
            return Ok(());
        }
        if level > 0 {
            // CPython attaches notes to nested serialization errors.
            return unsupported("unserializable nested JSON value");
        }
        if matches!(super::datetime::of(value), Some(super::datetime::Time::Struct(_))) {
            return unsupported("serializing a struct_time");
        }
        let type_name = if matches!(value, Value::Obj(obj) if matches!(&**obj, Obj::Path(_))) {
            "PosixPath"
        } else {
            value.type_name().rsplit('.').next().unwrap_or("object")
        };
        Err(Interp::exact(ExcKind::TypeError, format!("Object of type {type_name} is not JSON serializable")))
    }

    fn collection(&mut self, id: *const (), entries: Entries<'_>, level: usize) -> R<()> {
        let (open, close, empty) = match entries {
            Entries::Array(values) => ('[', ']', values.is_empty()),
            Entries::Object(map) => ('{', '}', map.is_empty()),
        };
        self.out.push(open);
        if !empty {
            self.enter(id)?;
            let inner = level.saturating_add(1);
            // With skipkeys every key may be dropped; CPython then writes `{}` with no newline.
            let wrote = match entries {
                Entries::Array(values) => self.items(values.iter().map(|value| (None::<&str>, value)), inner)?,
                Entries::Object(map) => self.object(map, inner)?,
            };
            if wrote {
                self.newline(level);
            }
            self.stack.pop();
        }
        self.out.push(close);
        Ok(())
    }

    fn items<'a>(
        &mut self,
        entries: impl IntoIterator<Item = (Option<impl AsRef<str>>, &'a Value)>,
        level: usize,
    ) -> R<bool> {
        let mut wrote = false;
        for (index, (key, value)) in entries.into_iter().enumerate() {
            wrote = true;
            if index > 0 {
                self.out.push_str(&self.opts.item_sep);
            }
            self.newline(level);
            if let Some(key) = key {
                encode_string(key.as_ref(), self.opts.ensure_ascii, &mut self.out);
                self.out.push_str(&self.opts.key_sep);
            }
            self.value(value, level)?;
        }
        Ok(wrote)
    }

    /// Writes the entries of `map`; returns whether any were written.
    fn object(&mut self, map: &Map, level: usize) -> R<bool> {
        if map.dense().is_none() {
            // Positions must count entries only.
            return self.object(&map.clone(), level);
        }
        let strings = || {
            map.iter().filter_map(|(key, value)| match &key.0 {
                Value::Str(text) => Some((Some(text.as_ref()), value)),
                _ => None,
            })
        };
        if map.keys().all(|key| matches!(key.0, Value::Str(_))) {
            if !self.opts.sort_keys {
                return self.items(strings(), level);
            }
            let mut entries: Vec<_> = strings().collect();
            entries.sort_unstable_by_key(|(key, _)| *key);
            return self.items(entries, level);
        }

        let mut keys = Vec::with_capacity(map.len());
        let mut encoded = Vec::with_capacity(map.len());
        for (key, value) in map {
            let text = self.key(&key.0)?;
            // CPython sorts every key, skipped or not, so mixed key types raise TypeError.
            if self.opts.sort_keys {
                keys.push(key.0.clone());
            }
            encoded.push((text, value));
        }

        if !self.opts.sort_keys {
            return self.items(encoded.into_iter().filter(|(key, _)| key.is_some()), level);
        }
        let sorted = sort_values(self.interp, keys, None, false, false)?;
        let mut entries = Vec::with_capacity(sorted.len());
        for key in sorted {
            let index = map.get_index_of(&Key(key)).ok_or_else(invalid_key_order)?;
            entries
                .push(encoded.get_mut(index).map(|(key, value)| (key.take(), *value)).ok_or_else(invalid_key_order)?);
        }
        self.items(entries.into_iter().filter(|(key, _)| key.is_some()), level)
    }

    fn key<'a>(&self, key: &'a Value) -> R<Option<Cow<'a, str>>> {
        if let Value::Str(text) = key {
            return Ok(Some(Cow::Borrowed(text)));
        }
        if let Some(plain) = super::enums::plain(key) {
            return Ok(self.key(&plain)?.map(|text| Cow::Owned(text.into_owned())));
        }
        let mut text = String::new();
        if literal(key, self.opts.allow_nan, &mut text)? {
            return Ok(Some(Cow::Owned(text)));
        }
        if matches!(self.opts.invalid_keys, InvalidKeys::Skip) {
            return Ok(None);
        }
        // Sorting the keys can fail before.
        let error = if self.opts.sort_keys { Interp::exc_inexact } else { Interp::exc };
        Err(error(ExcKind::TypeError, format!("keys must be str, int, float, bool or None, not {}", key.type_name())))
    }
}

fn invalid_key_order() -> Ex {
    Ex::Unsupported("invalid JSON key order".into())
}

pub fn dumps_value(interp: &mut Interp, value: &Value, opts: &Options) -> R<String> {
    let mut encoder = Encoder { interp, opts, stack: Vec::new(), out: String::new() };
    encoder.value(value, 0)?;
    Ok(encoder.out)
}

pub fn dumps(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    dump_impl(interp, args, kw, false)
}

pub fn dump(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    dump_impl(interp, args, kw, true)
}

fn dump_impl(interp: &mut Interp, args: Vec<Value>, mut kw: Kw, file: bool) -> R<Value> {
    let (name, max, missing) = if file {
        ("dump", 2, "dump() missing required argument")
    } else {
        ("dumps", 1, "dumps() missing 1 required positional argument: 'obj'")
    };
    if args.len() > max {
        return unsupported(format!("extra positional arguments for json.{name}"));
    }
    let mut args = args.into_iter();
    let obj = args.next().or_else(|| take_kw(&mut kw, "obj"));
    let fp = file.then(|| args.next().or_else(|| take_kw(&mut kw, "fp"))).flatten();
    let opts = options(interp, &mut kw)?;
    no_kw(&kw, name)?;
    let Some(obj) = obj.filter(|_| !file || fp.is_some()) else {
        return Err(Interp::exc_inexact(ExcKind::TypeError, missing));
    };
    let text = Value::string(dumps_value(interp, &obj, &opts)?);
    if let Some(fp) = fp {
        call_method(interp, fp, "write", vec![text], Vec::new())?;
        Ok(Value::None)
    } else {
        Ok(text)
    }
}

pub fn load(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > 1 {
        return unsupported("extra positional arguments for json.load");
    }
    let fp = args.into_iter().next().or_else(|| take_kw(&mut kw, "fp"));
    let Some(fp) = fp else {
        return Err(Interp::exc_inexact(ExcKind::TypeError, "load() missing 1 required positional argument: 'fp'"));
    };
    let text = call_method(interp, fp, "read", Vec::new(), Vec::new())?;
    let result = loads(vec![text], kw);
    if let Err(Ex::Py(exc)) = &result
        && let Some(Value::Str(message)) = exc.attr("msg")
    {
        exc.library.set(super::library::json_decode(&message, true));
    }
    result
}

#[cfg(test)]
mod escape_scan_tests {
    use super::{needs_escape, next_escape};

    #[test]
    fn eight_byte_scan_finds_the_same_byte_as_a_plain_scan() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20_000 {
            let length = usize::try_from(next() % 40).unwrap_or(0);
            // Mostly plain letters, so the escapes land at every offset in a word.
            let bytes: Vec<u8> = (0..length)
                .map(|_| match next() % 16 {
                    0 => u8::try_from(next() % 256).unwrap_or(0),
                    1 => b'"',
                    2 => b'\\',
                    3 => 0x7f,
                    _ => b'a',
                })
                .collect();
            for ensure_ascii in [false, true] {
                for from in 0..=length {
                    let plain = bytes
                        .get(from..)
                        .and_then(|tail| tail.iter().position(|&b| needs_escape(b, ensure_ascii)))
                        .and_then(|index| from.checked_add(index));
                    assert_eq!(next_escape(&bytes, from, ensure_ascii), plain, "{bytes:?} {from} {ensure_ascii}");
                }
            }
        }
    }
}
