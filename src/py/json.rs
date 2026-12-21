//! json.loads / json.dumps with CPython-compatible output and errors.

use super::builtins::{Kw, call_method, no_kw, sort_values, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::Obj;
use super::shared::{Shared, Text};
use super::value::{ExcKind, ExcObj, Key, Map, Value, float_repr};
use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;

// Each array owns its own bounded hint. Keep the original validated bytes
// through the colon, plus the already interned key and its cache id. Values are always parsed.
type RowHint<'a> = Vec<(&'a [u8], Text, u8)>;

struct Decoder<'a, 'k> {
    doc: &'a str,
    tail: &'a [u8],
    last_dict_cap: usize,
    keys: &'k mut KeyCache,
}

const KEY_CACHE_BUCKETS: usize = 512;
const KEY_CACHE_MASK: u64 = 511;
const NO_KEY_ID: u8 = u8::MAX;

#[derive(Clone)]
struct CachedKey {
    text: Text,
    hash: u64,
    /// Globally unique id in `0..128` assigned monotonically and never reused (or `NO_KEY_ID`).
    id: u8,
}

/// Bounded 2-way set-associative cache of recently decoded JSON object keys shared across
/// `json.loads` calls (greatly accelerates JSONL workloads that repeat the same schema per line).
struct KeyCache {
    buckets: Box<[(Option<CachedKey>, Option<CachedKey>)]>,
    next_id: u8,
}

impl Default for KeyCache {
    fn default() -> Self {
        Self { buckets: vec![(None, None); KEY_CACHE_BUCKETS].into_boxed_slice(), next_id: 0 }
    }
}

#[inline]
fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[inline]
fn bucket_of(hash: u64) -> usize {
    usize::try_from((hash ^ (hash >> 32)) & KEY_CACHE_MASK).unwrap_or(0)
}

impl KeyCache {
    #[inline]
    const fn alloc_id(&mut self) -> u8 {
        if self.next_id < 128 {
            let id = self.next_id;
            self.next_id = self.next_id.saturating_add(1);
            id
        } else {
            NO_KEY_ID
        }
    }

    #[inline]
    fn get_or_insert_hashed(&mut self, raw: &[u8], hash: u64) -> Option<(Text, u8)> {
        let idx = bucket_of(hash);
        let bucket = self.buckets.get_mut(idx)?;
        if let Some(first) = &bucket.0
            && first.hash == hash
            && first.text.as_bytes() == raw
        {
            return Some((first.text.clone(), first.id));
        }
        if let Some(second) = &bucket.1
            && second.hash == hash
            && second.text.as_bytes() == raw
        {
            let hit = (second.text.clone(), second.id);
            std::mem::swap(&mut bucket.0, &mut bucket.1);
            return Some(hit);
        }
        let text = std::str::from_utf8(raw).ok()?;
        let id = self.alloc_id();
        let entry = CachedKey { text: Text::from(text), hash, id };
        let out = (entry.text.clone(), id);
        let bucket = self.buckets.get_mut(idx)?;
        bucket.1 = bucket.0.replace(entry);
        Some(out)
    }

    #[inline]
    fn intern(&mut self, text: &str) -> (Text, u8) {
        if text.len() > 64 {
            return (Text::from(text), NO_KEY_ID);
        }
        let hash = hash_bytes(text.as_bytes());
        self.get_or_insert_hashed(text.as_bytes(), hash).unwrap_or_else(|| (Text::from(text), NO_KEY_ID))
    }
}

thread_local! {
    static JSON_KEYS: RefCell<KeyCache> = RefCell::new(KeyCache::default());
    static JSON_SCRATCH: RefCell<String> = RefCell::new(String::with_capacity(256));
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

impl<'a> Decoder<'a, '_> {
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
            Some(b'"') => return self.string_value(),
            Some(b'{' | b'[') if depth >= 400 => return unsupported("deeply nested JSON"),
            Some(b'{') => {
                let cap = self.last_dict_cap;
                let mut seen_lo = 0_u64;
                let mut seen_hi = 0_u64;
                let map = self.collection::<b'}', _>(Map::with_capacity(cap), |decoder, map| {
                    let (key, id) = match hint.as_deref_mut() {
                        Some(row) => decoder.row_property(row, map)?,
                        None => decoder.property_with_id()?,
                    };
                    decoder.skip_space();
                    let val = decoder.value(depth.saturating_add(1), None)?;
                    if id < 128 {
                        let slot = if id < 64 { &mut seen_lo } else { &mut seen_hi };
                        let mask = 1_u64 << (id & 63);
                        if (*slot & mask) == 0 {
                            *slot |= mask;
                            map.push_unique_small(Key(Value::Str(key)), val);
                            return Ok(());
                        }
                    }
                    map.insert(Key(Value::Str(key)), val);
                    Ok(())
                })?;
                if !map.is_empty() {
                    self.last_dict_cap = map.len().clamp(4, 8);
                }
                if let Some(row) = hint {
                    row.truncate(map.len());
                }
                return Ok(Value::dict(map));
            }
            Some(b'[') => {
                let mut row = RowHint::new();
                let cap = if self.tail.starts_with(b"[]") { 0 } else { 4 };
                return self
                    .collection::<b']', _>(Vec::with_capacity(cap), |decoder, array| {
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
            if let Some(n) = parse_small_i64(token.as_bytes()) {
                return Ok(Value::Int(n));
            }
            token.parse::<i64>().map_or_else(|_| super::bigint::parse(token, 10, false), |n| Ok(Value::Int(n)))
        } else {
            fast_float2::parse::<f64, _>(token).map(Value::Float).map_err(|_| Ex::Unsupported("float literal".into()))
        }
    }

    /// Fast path for decoding a JSON string value directly into `Value::Str` without `Cow`
    /// or re-scanning the prefix when an escape is encountered.
    #[inline]
    fn string_value(&mut self) -> R<Value> {
        let Some(after_quote) = self.tail.strip_prefix(b"\"") else {
            return Err(self.error("Expecting value"));
        };
        let end = next_escape(after_quote, 0, false).unwrap_or(after_quote.len());
        if after_quote.get(end) == Some(&b'"') {
            let (_, tail) = after_quote
                .split_at_checked(end)
                .ok_or_else(|| Ex::Unsupported("invalid JSON string boundary".into()))?;
            let span = self.text(after_quote, tail)?;
            self.tail = tail.get(1..).unwrap_or_default();
            return Ok(Value::str(span));
        }
        let quoted = self.tail;
        self.tail = after_quote;
        JSON_SCRATCH.with_borrow_mut(|decoded| {
            decoded.clear();
            self.decode_escaped_into(quoted, end, decoded)?;
            Ok(Value::str(decoded))
        })
    }

    /// Decodes a string that has at least one escape/control/EOF at `first_end` into `decoded`.
    fn decode_escaped_into(&mut self, quoted: &[u8], mut end: usize, decoded: &mut String) -> R<()> {
        loop {
            let text = self.tail;
            let (_, tail) =
                text.split_at_checked(end).ok_or_else(|| Ex::Unsupported("invalid JSON string boundary".into()))?;
            let span = self.text(text, tail)?;
            self.tail = tail;
            if let Some(&b) = tail.first() {
                if b == b'"' {
                    self.tail = tail.get(1..).unwrap_or_default();
                    decoded.push_str(span);
                    return Ok(());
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
                let ch = match *escape {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\x08',
                    b'f' => '\x0c',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    _ => return Err(self.error_at("Invalid \\escape", tail)),
                };
                self.tail = tail.get(2..).unwrap_or_default();
                ch
            };
            decoded.push_str(span);
            decoded.push(escaped);
            end = next_escape(self.tail, 0, false).unwrap_or(self.tail.len());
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

    fn row_property(&mut self, row: &mut RowHint<'a>, map: &mut Map) -> R<(Text, u8)> {
        // A duplicate key can change the predicted column. The exact byte
        // check makes this only a miss, and map.insert keeps normal semantics.
        let column = map.len();
        if let Some((prefix, key, id)) = row.get(column)
            && let Some(rest) = self.tail.strip_prefix(*prefix)
        {
            if column == 0 && row.len() > 8 {
                map.reserve(row.len());
            }
            self.tail = rest;
            return Ok((key.clone(), *id));
        }
        let start = self.tail;
        let (key, id) = self.property_with_id()?;
        if column < 64
            && let Some(prefix) = start.get(..start.len().saturating_sub(self.tail.len()))
        {
            let entry = (prefix, key.clone(), id);
            if let Some(previous) = row.get_mut(column) {
                *previous = entry;
            } else {
                row.push(entry);
            }
        }
        Ok((key, id))
    }

    #[inline]
    fn property_with_id(&mut self) -> R<(Text, u8)> {
        let Some(after_quote) = self.tail.strip_prefix(b"\"") else {
            return Err(self.error("Expecting property name enclosed in double quotes"));
        };
        // Single-pass scan + FNV hash for unescaped keys immediately followed by `:`.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut i = 0_usize;
        while let Some(&b) = after_quote.get(i) {
            if b == b'"' {
                if let Some(rest) = after_quote.get(i.saturating_add(1)..).and_then(|t| t.strip_prefix(b":"))
                    && let Some(raw) = after_quote.get(..i)
                    && let Some(hit) = self.keys.get_or_insert_hashed(raw, hash)
                {
                    self.tail = rest;
                    return Ok(hit);
                }
                break;
            }
            if b == b'\\' || b < 0x20 || i >= 64 {
                break;
            }
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            i = i.saturating_add(1);
        }
        let name = self.string()?;
        let hit = self.keys.intern(&name);
        self.skip_space();
        if !self.consume(b':') {
            return Err(self.error("Expecting ':' delimiter"));
        }
        Ok(hit)
    }
}

fn parse_small_i64(bytes: &[u8]) -> Option<i64> {
    let (neg, digits) = bytes.strip_prefix(b"-").map_or((false, bytes), |rest| (true, rest));
    if digits.is_empty() || digits.len() > 18 {
        return None;
    }
    let mut acc = 0_i64;
    for &b in digits {
        acc = acc.wrapping_mul(10).wrapping_add(i64::from(b.wrapping_sub(b'0')));
    }
    Some(if neg { acc.wrapping_neg() } else { acc })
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
    if text.as_bytes().starts_with(b"\xef\xbb\xbf") {
        return Err(decode_error(text, "Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    JSON_KEYS.with_borrow_mut(|keys| {
        let mut decoder = Decoder { doc: text, tail: text.as_bytes(), last_dict_cap: 6, keys };
        decoder.skip_space();
        let value = decoder.value(0, None)?;
        decoder.skip_space();
        if decoder.tail.is_empty() { Ok(value) } else { Err(decoder.error("Extra data")) }
    })
}

/// Fast path for `json.loads(s)` when static analysis proved only the listed top-level literal
/// keys are ever read from the returned dict. Skips unrequested subtrees in place with zero heap
/// allocations while validating JSON syntax, falling back to full [`loads_str`] on any error.
pub fn loads_subset(text: &str, wanted: &[Text]) -> R<Value> {
    if text.as_bytes().starts_with(b"\xef\xbb\xbf") {
        return loads_str(text);
    }
    let decoded = JSON_KEYS.with_borrow_mut(|keys| {
        let mut decoder = Decoder { doc: text, tail: text.as_bytes(), last_dict_cap: wanted.len().min(8), keys };
        decoder.skip_space();
        if !decoder.consume(b'{') {
            return None;
        }
        let mut map = Map::with_capacity(wanted.len().min(8));
        decoder.skip_space();
        if decoder.consume(b'}') {
            decoder.skip_space();
            return decoder.tail.is_empty().then(|| Value::dict(map));
        }
        loop {
            let Ok((key, _)) = decoder.property_with_id() else { return None };
            decoder.skip_space();
            if wanted.contains(&key) {
                let Ok(val) = decoder.value(1, None) else { return None };
                map.insert(Key(Value::Str(key)), val);
            } else if !decoder.skip_value(1) {
                return None;
            }
            decoder.skip_space();
            if decoder.consume(b'}') {
                decoder.skip_space();
                return decoder.tail.is_empty().then(|| Value::dict(map));
            }
            if !decoder.consume(b',') {
                return None;
            }
            decoder.skip_space();
            if decoder.tail.first() == Some(&b'}') {
                return None;
            }
        }
    });
    decoded.map_or_else(|| loads_str(text), Ok)
}

pub fn loads_subset_args(args: Vec<Value>, kw: Kw, wanted: &[Text]) -> R<Value> {
    if kw.is_empty()
        && let [Value::Str(s)] = args.as_slice()
    {
        return loads_subset(s, wanted);
    }
    loads(args, kw)
}

impl Decoder<'_, '_> {
    /// Validates and skips one JSON value without allocating. Returns `false` on any syntax
    /// error, excessive depth, or unsupported token so callers fall back to full `loads_str`.
    fn skip_value(&mut self, depth: usize) -> bool {
        match self.tail.first() {
            Some(b'"') => self.skip_string(),
            Some(b'{' | b'[') if depth >= 400 => false,
            Some(b'{') => self.skip_object(depth.saturating_add(1)),
            Some(b'[') => self.skip_array(depth.saturating_add(1)),
            Some(b'n') => self.skip_literal(b"null"),
            Some(b't') => self.skip_literal(b"true"),
            Some(b'f') => self.skip_literal(b"false"),
            Some(b'N') => self.skip_literal(b"NaN"),
            Some(b'I') => self.skip_literal(b"Infinity"),
            Some(b'-') if self.tail.starts_with(b"-Infinity") => self.skip_literal(b"-Infinity"),
            Some(b'-' | b'0'..=b'9') => self.skip_number(),
            _ => false,
        }
    }

    #[inline]
    fn skip_literal(&mut self, lit: &[u8]) -> bool {
        if let Some(rest) = self.tail.strip_prefix(lit) {
            self.tail = rest;
            true
        } else {
            false
        }
    }

    #[inline]
    fn skip_string(&mut self) -> bool {
        let Some(mut cur) = self.tail.strip_prefix(b"\"") else { return false };
        loop {
            let end = next_escape(cur, 0, false).unwrap_or(cur.len());
            let Some(tail) = cur.get(end..) else { return false };
            let Some((&b, rest)) = tail.split_first() else { return false };
            if b == b'"' {
                self.tail = rest;
                return true;
            }
            if b != b'\\' {
                return false;
            }
            let Some((&esc, after_esc)) = rest.split_first() else { return false };
            cur = if esc == b'u' {
                self.tail = tail;
                if self.unicode_escape().is_err() {
                    return false;
                }
                self.tail
            } else if matches!(esc, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') {
                after_esc
            } else {
                return false;
            };
        }
    }

    #[inline]
    fn skip_number(&mut self) -> bool {
        let text = self.tail;
        let digits = text.strip_prefix(b"-").unwrap_or(text);
        let integral = digits.strip_prefix(b"0").unwrap_or_else(|| skip_ascii(digits, |b| b.is_ascii_digit()));
        if integral.len() == digits.len() {
            return false;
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
        true
    }

    fn skip_object(&mut self, depth: usize) -> bool {
        self.tail = self.tail.get(1..).unwrap_or_default();
        self.skip_space();
        if self.consume(b'}') {
            return true;
        }
        loop {
            if !self.skip_string() {
                return false;
            }
            self.skip_space();
            if !self.consume(b':') {
                return false;
            }
            self.skip_space();
            if !self.skip_value(depth) {
                return false;
            }
            self.skip_space();
            if self.consume(b'}') {
                return true;
            }
            if !self.consume(b',') {
                return false;
            }
            self.skip_space();
            if self.tail.first() == Some(&b'}') {
                return false;
            }
        }
    }

    fn skip_array(&mut self, depth: usize) -> bool {
        self.tail = self.tail.get(1..).unwrap_or_default();
        self.skip_space();
        if self.consume(b']') {
            return true;
        }
        loop {
            if !self.skip_value(depth) {
                return false;
            }
            self.skip_space();
            if self.consume(b']') {
                return true;
            }
            if !self.consume(b',') {
                return false;
            }
            self.skip_space();
            if self.tail.first() == Some(&b']') {
                return false;
            }
        }
    }
}

/// Finds `target = <mod>.loads(arg)` assignments inside `for` loops where every other reference
/// to `target` in the entire module is strictly `target["lit"]` or `target.get("lit"[, default])`
/// (never mutated, aliased, passed out, iterated, or captured).
pub fn find_subset_loads(
    body: &[super::ast::Stmt],
) -> std::collections::HashMap<usize, Rc<[Text]>, super::value::Hasher64> {
    let mut out = std::collections::HashMap::default();
    let mut candidates: Vec<(usize, &Text)> = Vec::new();
    collect_for_json_assigns(body, false, &mut candidates);
    for (stmt_addr, var_name) in candidates {
        let mut keys = Vec::<Text>::new();
        if check_stmts_only_key_reads(body, var_name, stmt_addr, &mut keys) && !keys.is_empty() && keys.len() <= 16 {
            out.insert(stmt_addr, Rc::from(keys));
        }
    }
    out
}

fn collect_for_json_assigns<'a>(stmts: &'a [super::ast::Stmt], in_for: bool, out: &mut Vec<(usize, &'a Text)>) {
    use super::ast::{Arg, Expr, StmtKind};
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::For(_, _, body, _) => {
                collect_for_json_assigns(body, true, out);
            }
            StmtKind::Try { body, .. } if in_for => {
                collect_for_json_assigns(body, true, out);
            }
            StmtKind::Assign(targets, value) if in_for => {
                if let [Expr::Name(target)] = targets.as_slice()
                    && let Expr::Call(callee, args, _) = value
                    && let [Arg::Pos(_)] = args.as_slice()
                    && let Expr::Attr(_, attr) = callee.as_ref()
                    && attr.id.as_ref() == "loads"
                {
                    out.push((std::ptr::from_ref(stmt).addr(), &target.id));
                }
            }
            _ => {}
        }
    }
}

fn check_stmts_only_key_reads(
    stmts: &[super::ast::Stmt],
    target: &Text,
    assign_addr: usize,
    keys: &mut Vec<Text>,
) -> bool {
    stmts.iter().all(|stmt| check_stmt_only_key_reads(stmt, target, assign_addr, keys))
}

fn check_stmt_only_key_reads(stmt: &super::ast::Stmt, target: &Text, assign_addr: usize, keys: &mut Vec<Text>) -> bool {
    use super::ast::StmtKind;
    let is_the_assign = std::ptr::from_ref(stmt).addr() == assign_addr;
    match &stmt.kind {
        StmtKind::Assign(targets, value) => {
            (is_the_assign || targets.iter().all(|t| check_target_not_name(t, target, keys)))
                && check_expr_only_key_reads(value, target, keys)
        }
        StmtKind::AugAssign(lhs, _, rhs) => {
            check_target_not_name(lhs, target, keys) && check_expr_only_key_reads(rhs, target, keys)
        }
        StmtKind::AnnAssign(lhs, value, _) => {
            check_target_not_name(lhs, target, keys)
                && value.as_ref().is_none_or(|v| check_expr_only_key_reads(v, target, keys))
        }
        StmtKind::Expr(e) => check_expr_only_key_reads(e, target, keys),
        StmtKind::If(cond, body, orelse) | StmtKind::While(cond, body, orelse) => {
            check_expr_only_key_reads(cond, target, keys)
                && check_stmts_only_key_reads(body, target, assign_addr, keys)
                && check_stmts_only_key_reads(orelse, target, assign_addr, keys)
        }
        StmtKind::For(lhs, iter, body, orelse) => {
            check_target_not_name(lhs, target, keys)
                && check_expr_only_key_reads(iter, target, keys)
                && check_stmts_only_key_reads(body, target, assign_addr, keys)
                && check_stmts_only_key_reads(orelse, target, assign_addr, keys)
        }
        StmtKind::Try { body, handlers, orelse, finally } => {
            check_stmts_only_key_reads(body, target, assign_addr, keys)
                && check_stmts_only_key_reads(orelse, target, assign_addr, keys)
                && check_stmts_only_key_reads(finally, target, assign_addr, keys)
                && handlers.iter().all(|h| {
                    h.name.as_ref().is_none_or(|n| n.id != *target)
                        && h.kind.as_ref().is_none_or(|k| check_expr_only_key_reads(k, target, keys))
                        && check_stmts_only_key_reads(&h.body, target, assign_addr, keys)
                })
        }
        StmtKind::With(items, body) => {
            items.iter().all(|(ctx, as_name)| {
                check_expr_only_key_reads(ctx, target, keys)
                    && as_name.as_ref().is_none_or(|t| check_target_not_name(t, target, keys))
            }) && check_stmts_only_key_reads(body, target, assign_addr, keys)
        }
        StmtKind::Return(v) => v.as_ref().is_none_or(|e| check_expr_only_key_reads(e, target, keys)),
        StmtKind::Raise(e, c) => {
            e.as_ref().is_none_or(|x| check_expr_only_key_reads(x, target, keys))
                && c.as_ref().is_none_or(|x| check_expr_only_key_reads(x, target, keys))
        }
        StmtKind::Assert(cond, msg, _) => {
            check_expr_only_key_reads(cond, target, keys)
                && msg.as_ref().is_none_or(|m| check_expr_only_key_reads(m, target, keys))
        }
        StmtKind::Del(targets) => targets.iter().all(|t| check_target_not_name(t, target, keys)),
        StmtKind::Pass
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Import(..)
        | StmtKind::ImportFrom(..)
        | StmtKind::Global(_)
        | StmtKind::Nonlocal(_) => true,
        StmtKind::Def(..) | StmtKind::Class(..) | StmtKind::Match(..) | StmtKind::Yield { .. } => false,
    }
}

fn check_target_not_name(lhs: &super::ast::Expr, target: &Text, keys: &mut Vec<Text>) -> bool {
    use super::ast::Expr;
    match lhs {
        Expr::Name(n) => n.id != *target,
        Expr::Tuple(items) | Expr::List(items) => items.iter().all(|e| check_target_not_name(e, target, keys)),
        Expr::Starred(inner) => check_target_not_name(inner, target, keys),
        Expr::Sub(recv, idx) => {
            if matches!(recv.as_ref(), Expr::Name(n) if n.id == *target) {
                return false;
            }
            check_expr_only_key_reads(recv, target, keys) && check_expr_only_key_reads(idx, target, keys)
        }
        Expr::Attr(recv, _) => {
            if matches!(recv.as_ref(), Expr::Name(n) if n.id == *target) {
                return false;
            }
            check_expr_only_key_reads(recv, target, keys)
        }
        _ => false,
    }
}

fn push_unique_key(keys: &mut Vec<Text>, key: &Text) {
    if !keys.iter().any(|k| k == key) {
        keys.push(key.clone());
    }
}

fn check_expr_only_key_reads(expr: &super::ast::Expr, target: &Text, keys: &mut Vec<Text>) -> bool {
    use super::ast::{Arg, Expr, FPart};
    match expr {
        Expr::Const(_) => true,
        Expr::Name(n) => n.id != *target,
        Expr::Sub(recv, idx) => {
            if let Expr::Name(n) = recv.as_ref()
                && n.id == *target
            {
                if let Expr::Const(Value::Str(lit)) = idx.as_ref() {
                    push_unique_key(keys, lit);
                    return true;
                }
                return false;
            }
            check_expr_only_key_reads(recv, target, keys) && check_expr_only_key_reads(idx, target, keys)
        }
        Expr::Call(callee, args, _) => {
            if let Expr::Attr(recv, attr) = callee.as_ref()
                && let Expr::Name(n) = recv.as_ref()
                && n.id == *target
            {
                if attr.id.as_ref() == "get"
                    && let Some(Arg::Pos(Expr::Const(Value::Str(lit)))) = args.first()
                    && args.len() <= 2
                    && args
                        .iter()
                        .skip(1)
                        .all(|a| matches!(a, Arg::Pos(e) if check_expr_only_key_reads(e, target, keys)))
                {
                    push_unique_key(keys, lit);
                    return true;
                }
                return false;
            }
            check_expr_only_key_reads(callee, target, keys)
                && args.iter().all(|a| match a {
                    Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => {
                        check_expr_only_key_reads(e, target, keys)
                    }
                })
        }
        Expr::Attr(recv, _) => check_expr_only_key_reads(recv, target, keys),
        Expr::Slice(a, b, c) => [a, b, c].into_iter().flatten().all(|e| check_expr_only_key_reads(e, target, keys)),
        Expr::Bin(_, l, r) | Expr::And(l, r) | Expr::Or(l, r) => {
            check_expr_only_key_reads(l, target, keys) && check_expr_only_key_reads(r, target, keys)
        }
        Expr::Unary(_, e) | Expr::Starred(e) => check_expr_only_key_reads(e, target, keys),
        Expr::Compare(l, ops) => {
            check_expr_only_key_reads(l, target, keys)
                && ops.iter().all(|(_, r)| check_expr_only_key_reads(r, target, keys))
        }
        Expr::IfExp(c, t, e) => {
            check_expr_only_key_reads(c, target, keys)
                && check_expr_only_key_reads(t, target, keys)
                && check_expr_only_key_reads(e, target, keys)
        }
        Expr::Tuple(xs) | Expr::List(xs) | Expr::Set(xs) => {
            xs.iter().all(|e| check_expr_only_key_reads(e, target, keys))
        }
        Expr::Dict(pairs) => pairs.iter().all(|(k, v)| {
            k.as_ref().is_none_or(|x| check_expr_only_key_reads(x, target, keys))
                && check_expr_only_key_reads(v, target, keys)
        }),
        Expr::FStr(parts) => parts.iter().all(|part| match part {
            FPart::Lit(_) => true,
            FPart::Field { expr, spec, .. } => {
                check_expr_only_key_reads(expr, target, keys)
                    && spec.as_ref().is_none_or(|sp| {
                        sp.iter().all(|p| match p {
                            FPart::Lit(_) => true,
                            FPart::Field { expr, .. } => check_expr_only_key_reads(expr, target, keys),
                        })
                    })
            }
        }),
        Expr::Walrus(n, e) => n.id != *target && check_expr_only_key_reads(e, target, keys),
        Expr::Lambda(..) | Expr::Comp(..) => false,
    }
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
