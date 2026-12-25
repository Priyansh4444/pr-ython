//! json.loads / json.dumps with CPython-compatible output and errors.

use super::builtins::{Kw, call_method, no_kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::library::JsonEntry;
use super::objects::Obj;
use super::shared::{Shared, Text};
use super::sort::sort_values;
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
    obj.library.set(super::library::json_decode(message, JsonEntry::Loads));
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldMode {
    Full,
    /// Value is only ever passed directly to builtin `type(...)`; validate and skip its contents
    /// in place and emit a zero-allocation placeholder of the exact Python runtime type.
    TypeOnly,
}

#[derive(Debug)]
pub enum NestedPlan {
    /// Dict where only the listed literal keys are kept and recursively projected.
    Dict(Box<[(Text, Self)]>),
    /// List of dicts where only the listed literal keys are kept (with `Full` or `TypeOnly`).
    ListOfDicts(Box<[(Text, FieldMode)]>),
}

/// Plan describing which top-level JSON keys a `json.loads` call must materialize.
#[derive(Debug)]
pub struct SubsetPlan {
    pub wanted: Box<[Text]>,
    /// Optional per-key nested projection aligned with `wanted`.
    pub nested: Box<[Option<NestedPlan>]>,
    /// When true, unrequested keys are still inserted with `Value::None` so `for k in obj:`,
    /// `k in obj`, `len(obj)`, and `obj.keys()` observe the exact key set and insertion order
    /// while unrequested *values* are skipped in place without allocating.
    pub keep_other_keys: bool,
}

impl SubsetPlan {
    fn nested_for(&self, key: &Text) -> Option<&NestedPlan> {
        let idx = self.wanted.iter().position(|w| w == key)?;
        self.nested.get(idx)?.as_ref()
    }
}

/// Fast path for `json.loads(s)` when static analysis proved only the listed top-level literal
/// keys' values are ever read from the returned dict. Skips unrequested subtrees in place with
/// zero heap allocations while validating JSON syntax, falling back to full [`loads_str`] on error.
pub fn loads_subset(text: &str, plan: &SubsetPlan) -> R<Value> {
    if text.as_bytes().starts_with(b"\xef\xbb\xbf") {
        return loads_str(text);
    }
    let decoded = JSON_KEYS.with_borrow_mut(|keys| {
        let cap = if plan.keep_other_keys { 8 } else { plan.wanted.len().min(8) };
        let mut decoder = Decoder { doc: text, tail: text.as_bytes(), last_dict_cap: cap, keys };
        decoder.skip_space();
        if !decoder.consume(b'{') {
            return None;
        }
        let mut map = Map::with_capacity(cap);
        let mut seen_lo = 0_u64;
        let mut seen_hi = 0_u64;
        decoder.skip_space();
        if decoder.consume(b'}') {
            decoder.skip_space();
            return decoder.tail.is_empty().then(|| Value::dict(map));
        }
        loop {
            let Ok((key, id)) = decoder.property_with_id() else { return None };
            decoder.skip_space();
            let val = if let Some(pos) = plan.wanted.iter().position(|w| w == &key) {
                let nested = plan.nested.get(pos).and_then(Option::as_ref);
                let val = match nested {
                    Some(sub) => decoder.decode_nested(1, sub, false).or_else(|| decoder.value(1, None).ok())?,
                    None => decoder.value(1, None).ok()?,
                };
                Some(val)
            } else if decoder.skip_value(1) {
                plan.keep_other_keys.then_some(Value::None)
            } else {
                return None;
            };
            if let Some(val) = val {
                if id < 128 {
                    let slot = if id < 64 { &mut seen_lo } else { &mut seen_hi };
                    let mask = 1_u64 << (id & 63);
                    if (*slot & mask) == 0 {
                        *slot |= mask;
                        map.push_unique_small(Key(Value::Str(key)), val);
                    } else {
                        map.insert(Key(Value::Str(key)), val);
                    }
                } else {
                    map.insert(Key(Value::Str(key)), val);
                }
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

pub fn loads_subset_args(args: Vec<Value>, kw: Kw, plan: &SubsetPlan) -> R<Value> {
    if kw.is_empty()
        && let [Value::Str(s)] = args.as_slice()
    {
        return loads_subset(s, plan);
    }
    loads(args, kw)
}

const FALLBACK_FIELDS: u32 = u32::MAX;

#[derive(Clone, Copy)]
pub struct FieldSpan {
    key_start: u32,
    val_start: u32,
    val_end: u32,
    key_len: u16,
    wanted: bool,
}

#[derive(Clone, Copy)]
pub struct LineSpan {
    pub line_start: u32,
    pub line_end: u32,
    fields_start: u32,
    fields_len: u32,
}

pub struct JsonlChunk {
    pub lines: Vec<LineSpan>,
    pub fields: Vec<FieldSpan>,
}

/// Active state for zero-copy, parallel pre-scanned JSONL iteration (`for line in f: obj = json.loads(line)`).
pub struct ActiveJsonl {
    pub data: super::fs::ScanBuf,
    pub chunks: Vec<JsonlChunk>,
    pub chunk_idx: usize,
    pub line_idx: usize,
    pub plan: Rc<SubsetPlan>,
    pub last_dict_cap: std::cell::Cell<usize>,
}

impl ActiveJsonl {
    /// Safety invariant: `self.data` must come from a validated UTF-8 text file (`fs::take_text_data_for_scan`).
    const fn as_str(&self) -> &str {
        // SAFETY: `ActiveJsonl` is only built from text `FileObj` buffers already UTF-8 validated on open.
        unsafe { std::str::from_utf8_unchecked(self.data.as_slice()) }
    }

    pub fn current_line(&self) -> Option<&LineSpan> {
        self.chunks.get(self.chunk_idx)?.lines.get(self.line_idx)
    }

    pub fn advance(&mut self) -> bool {
        while let Some(chunk) = self.chunks.get(self.chunk_idx) {
            if self.line_idx < chunk.lines.len() {
                return true;
            }
            self.chunk_idx = self.chunk_idx.saturating_add(1);
            self.line_idx = 0;
        }
        false
    }

    pub fn decode_current(&self) -> R<Value> {
        let Some(chunk) = self.chunks.get(self.chunk_idx) else {
            return unsupported("missing JSONL chunk");
        };
        let Some(line) = chunk.lines.get(self.line_idx) else {
            return unsupported("missing JSONL line");
        };
        let all_str = self.as_str();
        if line.fields_len == FALLBACK_FIELDS {
            let ls = usize::try_from(line.line_start).unwrap_or(0);
            let le = usize::try_from(line.line_end).unwrap_or(0);
            let text = all_str.get(ls..le).unwrap_or_default();
            return loads_str(text);
        }
        let fs = usize::try_from(line.fields_start).unwrap_or(0);
        let fl = usize::try_from(line.fields_len).unwrap_or(0);
        let fields = chunk.fields.get(fs..fs.saturating_add(fl)).unwrap_or_default();
        loads_prescanned(all_str, fields, &self.plan, &self.last_dict_cap)
    }

    pub fn current_line_is_fallback(&self) -> bool {
        self.current_line().is_some_and(|l| l.fields_len == FALLBACK_FIELDS)
    }

    pub fn current_line_str(&self) -> Option<&str> {
        let line = self.current_line()?;
        let ls = usize::try_from(line.line_start).unwrap_or(0);
        let le = usize::try_from(line.line_end).unwrap_or(0);
        self.as_str().get(ls..le)
    }
}

fn loads_prescanned(
    doc: &str,
    fields: &[FieldSpan],
    plan: &SubsetPlan,
    last_dict_cap: &std::cell::Cell<usize>,
) -> R<Value> {
    let bytes = doc.as_bytes();
    let cap = if plan.keep_other_keys { fields.len() } else { plan.wanted.len().min(fields.len()) };
    JSON_KEYS.with_borrow_mut(|keys| {
        let mut map = Map::with_capacity(cap);
        let mut seen_lo = 0_u64;
        let mut seen_hi = 0_u64;
        let mut decoder = Decoder { doc, tail: &[], last_dict_cap: last_dict_cap.get(), keys };
        for field in fields {
            let ks = usize::try_from(field.key_start).unwrap_or(0);
            let kl = usize::from(field.key_len);
            let Some(raw_key) = bytes.get(ks..ks.saturating_add(kl)) else {
                return Err(Ex::Unsupported("invalid JSONL key span".into()));
            };
            let hash = hash_bytes(raw_key);
            let Some((key, id)) = decoder.keys.get_or_insert_hashed(raw_key, hash) else {
                return Err(Ex::Unsupported("invalid JSONL key UTF-8".into()));
            };
            let val = if field.wanted {
                let vs = usize::try_from(field.val_start).unwrap_or(0);
                let ve = usize::try_from(field.val_end).unwrap_or(0);
                // The decoder finds token boundaries by how much of `doc` is left, so its tail must
                // run to the end of `doc`. A tail cut at `ve` made a number read the file's last
                // bytes instead of its own digits.
                let Some(rest) = bytes.get(vs..).filter(|_| vs <= ve && ve <= bytes.len()) else {
                    return Err(Ex::Unsupported("invalid JSONL value span".into()));
                };
                decoder.tail = rest;
                let val = match plan.nested_for(&key) {
                    Some(sub) => {
                        if let Some(projected) = decoder.decode_nested(1, sub, true) {
                            projected
                        } else {
                            decoder.tail = rest;
                            decoder.value(1, None)?
                        }
                    }
                    None => decoder.value(1, None)?,
                };
                if decoder.offset(decoder.tail) != ve {
                    return Err(Ex::Unsupported("invalid JSONL value span".into()));
                }
                val
            } else {
                Value::None
            };
            if id < 128 {
                let slot = if id < 64 { &mut seen_lo } else { &mut seen_hi };
                let mask = 1_u64 << (id & 63);
                if (*slot & mask) == 0 {
                    *slot |= mask;
                    map.push_unique_small(Key(Value::Str(key)), val);
                    continue;
                }
            }
            map.insert(Key(Value::Str(key)), val);
        }
        last_dict_cap.set(decoder.last_dict_cap);
        Ok(Value::dict(map))
    })
}

fn prescan_object_line(
    data: &[u8],
    line_start: usize,
    line_end: usize,
    wanted: &[&[u8]],
    keep_other_keys: bool,
    fields: &mut Vec<FieldSpan>,
) -> Option<u32> {
    let base_ptr = data.as_ptr().addr();
    let mut p = data.get(line_start..line_end)?;
    skip_ws(&mut p);
    p = p.strip_prefix(b"{")?;
    skip_ws(&mut p);
    let start_len = fields.len();
    if let Some(rest) = p.strip_prefix(b"}") {
        let mut tail = rest;
        skip_ws(&mut tail);
        return tail.is_empty().then_some(0);
    }
    loop {
        let after_quote = p.strip_prefix(b"\"")?;
        let mut i = 0_usize;
        let key_len = loop {
            let &b = after_quote.get(i)?;
            if b == b'"' {
                break i;
            }
            if b == b'\\' || b < 0x20 || i >= 64 {
                fields.truncate(start_len);
                return None;
            }
            i = i.saturating_add(1);
        };
        let after_close = after_quote.get(key_len.saturating_add(1)..)?;
        let rest_after_colon = after_close.strip_prefix(b":")?;
        let raw_key = after_quote.get(..key_len)?;
        let is_wanted = wanted.contains(&raw_key);
        p = rest_after_colon;
        skip_ws(&mut p);
        let val_start = p.as_ptr().addr().saturating_sub(base_ptr);
        if !skip_val(&mut p, 1) {
            fields.truncate(start_len);
            return None;
        }
        let val_end = p.as_ptr().addr().saturating_sub(base_ptr);
        if is_wanted || keep_other_keys {
            let ks = after_quote.as_ptr().addr().saturating_sub(base_ptr);
            let (Ok(key_start), Ok(klen), Ok(vs), Ok(ve)) =
                (u32::try_from(ks), u16::try_from(key_len), u32::try_from(val_start), u32::try_from(val_end))
            else {
                fields.truncate(start_len);
                return None;
            };
            fields.push(FieldSpan { key_start, val_start: vs, val_end: ve, key_len: klen, wanted: is_wanted });
        }
        skip_ws(&mut p);
        if let Some(rest) = p.strip_prefix(b"}") {
            let mut tail = rest;
            skip_ws(&mut tail);
            if tail.is_empty() {
                return u32::try_from(fields.len().saturating_sub(start_len)).ok();
            }
            fields.truncate(start_len);
            return None;
        }
        let Some(rest) = p.strip_prefix(b",") else {
            fields.truncate(start_len);
            return None;
        };
        p = rest;
        skip_ws(&mut p);
        if p.first() == Some(&b'}') {
            fields.truncate(start_len);
            return None;
        }
    }
}

fn prescan_chunk(
    data: &[u8],
    chunk_start: usize,
    chunk_end: usize,
    wanted: &[&[u8]],
    keep_other_keys: bool,
) -> JsonlChunk {
    let mut lines = Vec::new();
    let mut fields = Vec::new();
    let mut pos = chunk_start;
    while pos < chunk_end {
        let rest = data.get(pos..chunk_end).unwrap_or_default();
        let next = memchr::memchr(b'\n', rest).map_or(chunk_end, |off| pos.saturating_add(off).saturating_add(1));
        let fields_start = u32::try_from(fields.len()).unwrap_or(u32::MAX);
        let fields_len = if fields_start == u32::MAX {
            FALLBACK_FIELDS
        } else {
            prescan_object_line(data, pos, next, wanted, keep_other_keys, &mut fields).unwrap_or(FALLBACK_FIELDS)
        };
        let (Ok(ls), Ok(le)) = (u32::try_from(pos), u32::try_from(next)) else {
            lines.push(LineSpan { line_start: 0, line_end: 0, fields_start: 0, fields_len: FALLBACK_FIELDS });
            break;
        };
        lines.push(LineSpan { line_start: ls, line_end: le, fields_start, fields_len });
        pos = next;
    }
    JsonlChunk { lines, fields }
}

/// Splits `data[start..]` at `\n` boundaries and pre-scans JSONL lines across the persistent
/// worker pool, validating skipped subtrees with AVX2 `skip_str` + iterative `skip_val` and
/// capturing compact key/wanted-value byte spans.
///
/// When `validate_utf8` is true (for freshly `mmap`'d buffers), validates UTF-8 and rejects `\r`
/// inside the exact same parallel chunk pass so each cache line is streamed from RAM once.
pub fn prescan_jsonl(
    data: &[u8],
    start: usize,
    plan: &SubsetPlan,
    validate_utf8: bool,
    reject_cr: bool,
) -> Option<Vec<JsonlChunk>> {
    const PAR_THRESHOLD: usize = 128 << 10;
    if data.len() > usize::try_from(u32::MAX).unwrap_or(usize::MAX) || start >= data.len() {
        return None;
    }
    let remaining = data.len().saturating_sub(start);
    let wanted_bytes: Vec<&[u8]> = plan.wanted.iter().map(|t| t.as_bytes()).collect();
    let keep_other_keys = plan.keep_other_keys;
    let threads = super::pool::max_threads();
    let scan_one = |s: usize, e: usize| -> Option<JsonlChunk> {
        if validate_utf8 {
            let slice = data.get(s..e)?;
            if simdutf8::basic::from_utf8(slice).is_err() || (reject_cr && memchr::memchr(b'\r', slice).is_some()) {
                return None;
            }
        }
        Some(prescan_chunk(data, s, e, &wanted_bytes, keep_other_keys))
    };
    if remaining < PAR_THRESHOLD || threads <= 1 {
        return Some(vec![scan_one(start, data.len())?]);
    }
    let mut ranges = smallvec::SmallVec::<[(usize, usize); 8]>::new();
    let chunk_target = remaining.checked_div(threads.saturating_mul(2)).unwrap_or(remaining).clamp(64 << 10, 512 << 10);
    let mut cur = start;
    while cur < data.len() {
        let probe = cur.saturating_add(chunk_target);
        if probe >= data.len() {
            ranges.push((cur, data.len()));
            break;
        }
        let tail = data.get(probe..).unwrap_or_default();
        let end = memchr::memchr(b'\n', tail).map_or(data.len(), |off| probe.saturating_add(off).saturating_add(1));
        ranges.push((cur, end));
        cur = end;
    }
    super::pool::parallel_map(&ranges, |&(s, e)| scan_one(s, e)).into_iter().collect()
}

pub struct MatchedJsonlLoop<'a> {
    pub mod_name: &'a super::ast::Name,
    pub obj_target: &'a super::ast::Expr,
    pub load_line: u32,
    pub plan: Rc<SubsetPlan>,
    pub rest: &'a [super::ast::Stmt],
    pub safe_builtins: Vec<&'a super::ast::Name>,
}

/// Checks whether a `for line_var in <file_call>:` loop body only uses `line_var` as the sole
/// argument to the first `json_subsets` assignment `target = json.loads(line_var)` and has no
/// calls that could observe the unmaterialized `line_var` or rebind `json`.
pub fn match_jsonl_loop<'a>(
    body: &'a [super::ast::Stmt],
    line_var: &Text,
    subsets: &std::collections::HashMap<usize, Rc<SubsetPlan>, super::value::Hasher64>,
) -> Option<MatchedJsonlLoop<'a>> {
    use super::ast::{Arg, Expr, StmtKind};
    if subsets.is_empty() {
        return None;
    }
    let first = body.first()?;
    let StmtKind::Assign(targets, Expr::Call(callee, args, _)) = &first.kind else {
        return None;
    };
    let [obj_target @ Expr::Name(_)] = targets.as_slice() else {
        return None;
    };
    let Expr::Attr(mod_expr, attr) = callee.as_ref() else { return None };
    let Expr::Name(mod_name) = mod_expr.as_ref() else { return None };
    if attr.id.as_ref() != "loads" {
        return None;
    }
    if !matches!(args.as_slice(), [Arg::Pos(Expr::Name(arg))] if arg.id == *line_var) {
        return None;
    }
    let assign_addr = std::ptr::from_ref(first).addr();
    let plan = subsets.get(&assign_addr)?.clone();
    // Ensure remaining statements never read/overwrite `line_var`, never overwrite `mod_name`,
    // and never call arbitrary functions that could inspect globals.
    let rest = body.get(1..)?;
    let mut dummy = Vec::new();
    let mut dummy_keep = false;
    if !check_stmts_only_key_reads(rest, line_var, usize::MAX, &mut dummy, &mut dummy_keep)
        || !dummy.is_empty()
        || dummy_keep
    {
        return None;
    }
    if !check_stmts_only_key_reads(rest, &mod_name.id, usize::MAX, &mut dummy, &mut dummy_keep)
        || !dummy.is_empty()
        || dummy_keep
    {
        return None;
    }
    let mut safe_builtins = Vec::new();
    if !stmts_safe_calls(rest, &mut safe_builtins) {
        return None;
    }
    for b in &safe_builtins {
        if !check_stmts_assign_free(rest, &b.id) {
            return None;
        }
    }
    Some(MatchedJsonlLoop { mod_name, obj_target, load_line: first.line, plan, rest, safe_builtins })
}

/// Returns `true` if `stmts` contains any user-defined function or class definitions.
pub fn has_user_defs(stmts: &[super::ast::Stmt]) -> bool {
    use super::ast::StmtKind;
    stmts.iter().any(|s| match &s.kind {
        StmtKind::Def(..) | StmtKind::Class(..) => true,
        StmtKind::If(_, b, o) | StmtKind::While(_, b, o) | StmtKind::For(_, _, b, o) => {
            has_user_defs(b) || has_user_defs(o)
        }
        StmtKind::With(_, b) => has_user_defs(b),
        StmtKind::Try { body, handlers, orelse, finally } => {
            has_user_defs(body)
                || has_user_defs(orelse)
                || has_user_defs(finally)
                || handlers.iter().any(|h| has_user_defs(&h.body))
        }
        _ => false,
    })
}

fn target_binds_name(lhs: &super::ast::Expr, target: &Text) -> bool {
    use super::ast::Expr;
    match lhs {
        Expr::Name(n) => n.id == *target,
        Expr::Tuple(items) | Expr::List(items) => items.iter().any(|e| target_binds_name(e, target)),
        Expr::Starred(inner) => target_binds_name(inner, target),
        _ => false,
    }
}

fn check_stmts_assign_free(stmts: &[super::ast::Stmt], target: &Text) -> bool {
    use super::ast::StmtKind;
    stmts.iter().all(|stmt| match &stmt.kind {
        StmtKind::Assign(ts, _) => ts.iter().all(|t| !target_binds_name(t, target)),
        StmtKind::AugAssign(t, _, _) => !target_binds_name(t, target),
        StmtKind::For(t, _, b, o) => {
            !target_binds_name(t, target) && check_stmts_assign_free(b, target) && check_stmts_assign_free(o, target)
        }
        StmtKind::If(_, b, o) | StmtKind::While(_, b, o) => {
            check_stmts_assign_free(b, target) && check_stmts_assign_free(o, target)
        }
        StmtKind::Expr(_) | StmtKind::Pass | StmtKind::Break | StmtKind::Continue => true,
        _ => false,
    })
}

fn is_pure_builtin_name(name: &str) -> bool {
    matches!(
        name,
        "abs"
            | "bool"
            | "chr"
            | "dict"
            | "enumerate"
            | "float"
            | "frozenset"
            | "hash"
            | "int"
            | "isinstance"
            | "len"
            | "list"
            | "max"
            | "min"
            | "ord"
            | "range"
            | "repr"
            | "round"
            | "set"
            | "sorted"
            | "str"
            | "sum"
            | "tuple"
            | "type"
            | "zip"
    )
}

fn stmts_safe_calls<'a>(stmts: &'a [super::ast::Stmt], out: &mut Vec<&'a super::ast::Name>) -> bool {
    stmts.iter().all(|s| stmt_safe_calls(s, out))
}

fn stmt_safe_calls<'a>(stmt: &'a super::ast::Stmt, out: &mut Vec<&'a super::ast::Name>) -> bool {
    use super::ast::StmtKind;
    match &stmt.kind {
        StmtKind::Assign(ts, v) => ts.iter().all(|t| expr_safe_calls(t, out)) && expr_safe_calls(v, out),
        StmtKind::AugAssign(t, _, v) => expr_safe_calls(t, out) && expr_safe_calls(v, out),
        StmtKind::Expr(e) => expr_safe_calls(e, out),
        StmtKind::If(c, b, o) | StmtKind::While(c, b, o) => {
            expr_safe_calls(c, out) && stmts_safe_calls(b, out) && stmts_safe_calls(o, out)
        }
        StmtKind::For(t, it, b, o) => {
            expr_safe_calls(t, out) && expr_safe_calls(it, out) && stmts_safe_calls(b, out) && stmts_safe_calls(o, out)
        }
        StmtKind::Pass | StmtKind::Break | StmtKind::Continue => true,
        _ => false,
    }
}

fn expr_safe_calls<'a>(expr: &'a super::ast::Expr, out: &mut Vec<&'a super::ast::Name>) -> bool {
    use super::ast::{Arg, Expr};
    match expr {
        Expr::Const(_) | Expr::Name(_) => true,
        Expr::Sub(a, b) | Expr::Bin(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            expr_safe_calls(a, out) && expr_safe_calls(b, out)
        }
        Expr::Attr(a, _) | Expr::Unary(_, a) | Expr::Starred(a) => expr_safe_calls(a, out),
        Expr::Compare(l, ops) => expr_safe_calls(l, out) && ops.iter().all(|(_, r)| expr_safe_calls(r, out)),
        Expr::IfExp(c, t, e) => expr_safe_calls(c, out) && expr_safe_calls(t, out) && expr_safe_calls(e, out),
        Expr::Tuple(xs) | Expr::List(xs) | Expr::Set(xs) => xs.iter().all(|x| expr_safe_calls(x, out)),
        Expr::Dict(pairs) => {
            pairs.iter().all(|(k, v)| k.as_ref().is_none_or(|x| expr_safe_calls(x, out)) && expr_safe_calls(v, out))
        }
        Expr::Slice(a, b, c) => [a, b, c].into_iter().flatten().all(|x| expr_safe_calls(x, out)),
        Expr::Call(callee, args, _) => {
            let ok = match callee.as_ref() {
                Expr::Attr(recv, attr) => matches!(attr.id.as_ref(), "get" | "keys") && expr_safe_calls(recv, out),
                Expr::Name(name) if is_pure_builtin_name(&name.id) => {
                    out.push(name);
                    true
                }
                _ => false,
            };
            ok && args.iter().all(|a| match a {
                Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => expr_safe_calls(e, out),
            })
        }
        _ => false,
    }
}

impl Decoder<'_, '_> {
    fn decode_nested(&mut self, depth: usize, plan: &NestedPlan, allow_type_only: bool) -> Option<Value> {
        match plan {
            NestedPlan::Dict(entries) => self.dict_nested_subset(depth, entries, allow_type_only),
            NestedPlan::ListOfDicts(fields) => self.list_of_dict_subset(depth, fields, allow_type_only),
        }
    }

    fn dict_nested_subset(
        &mut self,
        depth: usize,
        entries: &[(Text, NestedPlan)],
        allow_type_only: bool,
    ) -> Option<Value> {
        if depth >= 398 {
            return None;
        }
        let saved = self.tail;
        if !self.consume(b'{') {
            self.tail = saved;
            return None;
        }
        let mut map = Map::with_capacity(entries.len().min(8));
        let mut seen_lo = 0_u64;
        let mut seen_hi = 0_u64;
        let inner_depth = depth.saturating_add(1);
        self.skip_space();
        if self.consume(b'}') {
            return Some(Value::dict(map));
        }
        loop {
            let Ok((key, id)) = self.property_with_id() else {
                self.tail = saved;
                return None;
            };
            self.skip_space();
            if let Some((_, sub)) = entries.iter().find(|(k, _)| *k == key) {
                let val = if let Some(v) = self.decode_nested(inner_depth, sub, allow_type_only) {
                    v
                } else {
                    let Ok(v) = self.value(inner_depth, None) else {
                        self.tail = saved;
                        return None;
                    };
                    v
                };
                if id < 128 {
                    let slot = if id < 64 { &mut seen_lo } else { &mut seen_hi };
                    let mask = 1_u64 << (id & 63);
                    if (*slot & mask) == 0 {
                        *slot |= mask;
                        map.push_unique_small(Key(Value::Str(key)), val);
                    } else {
                        map.insert(Key(Value::Str(key)), val);
                    }
                } else {
                    map.insert(Key(Value::Str(key)), val);
                }
            } else if !self.skip_value(inner_depth) {
                self.tail = saved;
                return None;
            }
            self.skip_space();
            if self.consume(b'}') {
                return Some(Value::dict(map));
            }
            if !self.consume(b',') {
                self.tail = saved;
                return None;
            }
            self.skip_space();
            if self.tail.first() == Some(&b'}') {
                self.tail = saved;
                return None;
            }
        }
    }

    /// Validates and skips one JSON value in place, returning a zero-allocation placeholder of the
    /// exact Python runtime type (`str`, `list`, `dict`, `bool`, `NoneType`, `int`, or `float`).
    fn type_stub_value(&mut self, depth: usize) -> Option<Value> {
        let &first = self.tail.first()?;
        let start = self.tail;
        match first {
            b'"' => self.skip_value(depth).then(|| Value::Str(Text::from(""))),
            b'[' => self.skip_value(depth).then(|| Value::list(Vec::new())),
            b'{' => self.skip_value(depth).then(|| Value::dict(Map::with_capacity(0))),
            b't' => self.skip_value(depth).then_some(Value::Bool(true)),
            b'f' => self.skip_value(depth).then_some(Value::Bool(false)),
            b'n' => self.skip_value(depth).then_some(Value::None),
            b'N' | b'I' => self.skip_value(depth).then_some(Value::Float(0.0)),
            b'-' | b'0'..=b'9' => {
                if !self.skip_value(depth) {
                    return None;
                }
                let consumed_len = start.len().saturating_sub(self.tail.len());
                let raw = start.get(..consumed_len)?;
                let is_float = raw.iter().any(|&b| matches!(b, b'.' | b'e' | b'E' | b'I' | b'N'));
                Some(if is_float { Value::Float(0.0) } else { Value::Int(0) })
            }
            _ => None,
        }
    }

    /// Decodes a JSON list of objects keeping only `sub_wanted` keys inside each dict element,
    /// skipping all other keys/values with AVX2 `skip_str` + iterative `skip_val`. Returns `None`
    /// on any non-list, non-object element, or syntax issue so the caller falls back to full decode.
    fn list_of_dict_subset(
        &mut self,
        depth: usize,
        sub_wanted: &[(Text, FieldMode)],
        allow_type_only: bool,
    ) -> Option<Value> {
        if depth >= 398 {
            return None;
        }
        let saved = self.tail;
        if !self.consume(b'[') {
            self.tail = saved;
            return None;
        }
        self.skip_space();
        if self.consume(b']') {
            return Some(Value::list(Vec::new()));
        }
        let mut items = Vec::with_capacity(4);
        let obj_depth = depth.saturating_add(2);
        loop {
            let Some(item) = self.dict_subset_elem(obj_depth, sub_wanted, allow_type_only) else {
                self.tail = saved;
                return None;
            };
            items.push(item);
            self.skip_space();
            if self.consume(b']') {
                return Some(Value::list(items));
            }
            if !self.consume(b',') {
                self.tail = saved;
                return None;
            }
            self.skip_space();
            if self.tail.first() == Some(&b']') {
                self.tail = saved;
                return None;
            }
        }
    }

    fn dict_subset_elem(
        &mut self,
        obj_depth: usize,
        sub_wanted: &[(Text, FieldMode)],
        allow_type_only: bool,
    ) -> Option<Value> {
        if !self.consume(b'{') {
            return None;
        }
        let mut map = Map::with_capacity(sub_wanted.len().min(8));
        let mut seen_lo = 0_u64;
        let mut seen_hi = 0_u64;
        self.skip_space();
        if self.consume(b'}') {
            return Some(Value::dict(map));
        }
        loop {
            let (key, id) = self.property_with_id().ok()?;
            self.skip_space();
            if let Some((_, mode)) = sub_wanted.iter().find(|(k, _)| *k == key) {
                let val = if allow_type_only && *mode == FieldMode::TypeOnly {
                    self.type_stub_value(obj_depth)?
                } else {
                    self.value(obj_depth, None).ok()?
                };
                if id < 128 {
                    let slot = if id < 64 { &mut seen_lo } else { &mut seen_hi };
                    let mask = 1_u64 << (id & 63);
                    if (*slot & mask) == 0 {
                        *slot |= mask;
                        map.push_unique_small(Key(Value::Str(key)), val);
                    } else {
                        map.insert(Key(Value::Str(key)), val);
                    }
                } else {
                    map.insert(Key(Value::Str(key)), val);
                }
            } else if !self.skip_value(obj_depth) {
                return None;
            }
            self.skip_space();
            if self.consume(b'}') {
                return Some(Value::dict(map));
            }
            if !self.consume(b',') {
                return None;
            }
            self.skip_space();
            if self.tail.first() == Some(&b'}') {
                return None;
            }
        }
    }

    /// Validates and skips one JSON value without allocating. Uses a local byte slice so the
    /// hot scanning loop stays in registers without reloading `self.tail` on every byte.
    #[inline]
    fn skip_value(&mut self, depth: usize) -> bool {
        let mut p = self.tail;
        if skip_val(&mut p, depth) {
            self.tail = p;
            true
        } else {
            false
        }
    }
}

#[inline]
const fn skip_ws(p: &mut &[u8]) {
    let mut cur = *p;
    while let Some((&b, rest)) = cur.split_first() {
        if !matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            break;
        }
        cur = rest;
    }
    *p = cur;
}

#[inline]
const fn hex_digit(b: u8) -> Option<u16> {
    match b {
        b'0'..=b'9' => Some(u16::from_le_bytes([b.wrapping_sub(b'0'), 0])),
        b'a'..=b'f' => Some(u16::from_le_bytes([b.wrapping_sub(b'a').wrapping_add(10), 0])),
        b'A'..=b'F' => Some(u16::from_le_bytes([b.wrapping_sub(b'A').wrapping_add(10), 0])),
        _ => None,
    }
}

#[inline]
fn skip_hex4(bytes: &[u8]) -> Option<(u16, &[u8])> {
    let (hex, rest) = bytes.split_at_checked(4)?;
    let [a, b, c, d] = *hex else { return None };
    let val = (hex_digit(a)? << 12) | (hex_digit(b)? << 8) | (hex_digit(c)? << 4) | hex_digit(d)?;
    Some((val, rest))
}

#[cold]
fn skip_u_escape(after_u: &[u8]) -> Option<&[u8]> {
    let (val, after_hex) = skip_hex4(after_u)?;
    if (0xd800..0xdc00).contains(&val) {
        let low_hex = after_hex.strip_prefix(b"\\u")?;
        let (lval, after_low) = skip_hex4(low_hex)?;
        if !(0xdc00..0xe000).contains(&lval) {
            return None;
        }
        Some(after_low)
    } else if (0xdc00..0xe000).contains(&val) {
        None
    } else {
        Some(after_hex)
    }
}

#[inline]
fn skip_escape(rest: &[u8]) -> Option<&[u8]> {
    let (&esc, after_esc) = rest.split_first()?;
    if matches!(esc, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') {
        return Some(after_esc);
    }
    if esc == b'u' { skip_u_escape(after_esc) } else { None }
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn skip_str_tail(mut tail: &[u8]) -> Option<Result<&[u8], &[u8]>> {
    while let Some((&b, rest)) = tail.split_first() {
        if b == b'"' {
            return Some(Ok(rest));
        }
        if b == b'\\' {
            return Some(Err(skip_escape(rest)?));
        }
        if b < 0x20 {
            return None;
        }
        tail = rest;
    }
    None
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn skip_str_avx2(mut cur: &[u8]) -> Option<&[u8]> {
    use std::arch::x86_64::{
        _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_min_epu8, _mm256_movemask_epi8, _mm256_or_si256, _mm256_set1_epi8,
    };
    macro_rules! handle_hit {
        ($off:expr) => {{
            let (&b, rest) = cur.get($off..)?.split_first()?;
            if b == b'"' {
                return Some(rest);
            }
            if b != b'\\' {
                return None;
            }
            let (&esc, after_esc) = rest.split_first()?;
            cur = if matches!(esc, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') {
                after_esc
            } else if esc == b'u' {
                skip_u_escape(after_esc)?
            } else {
                return None;
            };
        }};
    }
    let quote = _mm256_set1_epi8(i8::from_ne_bytes(*b"\""));
    let back = _mm256_set1_epi8(i8::from_ne_bytes(*b"\\"));
    let max_ctrl = _mm256_set1_epi8(0x1f);
    loop {
        let mut off = 0_usize;
        let len = cur.len();
        let base = cur.as_ptr();
        while len.saturating_sub(off) >= 64 {
            // SAFETY: `off + 64 <= cur.len()`.
            let v0 = unsafe { _mm256_loadu_si256(base.add(off).cast()) };
            let v1 = unsafe { _mm256_loadu_si256(base.add(off.saturating_add(32)).cast()) };
            let m0 = _mm256_or_si256(
                _mm256_or_si256(_mm256_cmpeq_epi8(v0, quote), _mm256_cmpeq_epi8(v0, back)),
                _mm256_cmpeq_epi8(_mm256_min_epu8(v0, max_ctrl), v0),
            );
            let m1 = _mm256_or_si256(
                _mm256_or_si256(_mm256_cmpeq_epi8(v1, quote), _mm256_cmpeq_epi8(v1, back)),
                _mm256_cmpeq_epi8(_mm256_min_epu8(v1, max_ctrl), v1),
            );
            let h0 = _mm256_movemask_epi8(m0).cast_unsigned();
            let h1 = _mm256_movemask_epi8(m1).cast_unsigned();
            let mut mask = u64::from(h0) | (u64::from(h1) << 32);
            while mask != 0 {
                let idx = usize::try_from(mask.trailing_zeros()).unwrap_or(0);
                let (&b, rest) = cur.get(off.saturating_add(idx)..)?.split_first()?;
                if b == b'"' {
                    return Some(rest);
                }
                if b != b'\\' {
                    return None;
                }
                let (&esc, after_esc) = rest.split_first()?;
                if matches!(esc, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') {
                    let next_idx = idx.saturating_add(1);
                    if next_idx < 64 {
                        mask &= !(1_u64 << idx) & !(1_u64 << next_idx);
                        continue;
                    }
                    cur = after_esc;
                    off = usize::MAX;
                    break;
                }
                if esc == b'u' {
                    cur = skip_u_escape(after_esc)?;
                    off = usize::MAX;
                    break;
                }
                return None;
            }
            if off == usize::MAX {
                break;
            }
            off = off.saturating_add(64);
        }
        if off == usize::MAX {
            continue;
        }
        while len.saturating_sub(off) >= 32 {
            // SAFETY: `off + 32 <= cur.len()`.
            let v = unsafe { _mm256_loadu_si256(base.add(off).cast()) };
            let m = _mm256_or_si256(
                _mm256_or_si256(_mm256_cmpeq_epi8(v, quote), _mm256_cmpeq_epi8(v, back)),
                _mm256_cmpeq_epi8(_mm256_min_epu8(v, max_ctrl), v),
            );
            let hits = _mm256_movemask_epi8(m);
            if hits != 0 {
                handle_hit!(off.saturating_add(usize::try_from(hits.trailing_zeros()).unwrap_or(0)));
                off = usize::MAX;
                break;
            }
            off = off.saturating_add(32);
        }
        if off == usize::MAX {
            continue;
        }
        match skip_str_tail(cur.get(off..)?)? {
            Ok(rest) => return Some(rest),
            Err(next) => cur = next,
        }
    }
}

/// Fast register-resident JSON string skipper. Uses runtime-dispatched 32-byte AVX2 on `x86_64`
/// (with inline 8-byte SWAR fallback) and handles escapes in place without leaving the loop.
#[inline]
fn skip_str(p: &mut &[u8]) -> bool {
    const fn splat(byte: u8) -> u64 {
        u64::from_ne_bytes([byte; 8])
    }
    const ONES: u64 = splat(0x01);
    const HIGHS: u64 = splat(0x80);
    const LOW20: u64 = splat(0x20);
    const QUOTE: u64 = splat(b'"');
    const BACK: u64 = splat(b'\\');
    let Some(mut cur) = p.strip_prefix(b"\"") else { return false };
    #[cfg(target_arch = "x86_64")]
    {
        if cur.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: runtime check confirmed AVX2 support on this CPU.
            return unsafe { skip_str_avx2(cur) }.is_some_and(|rest| {
                *p = rest;
                true
            });
        }
    }
    loop {
        let mut off = 0_usize;
        let (chunks, _) = cur.as_chunks::<8>();
        for &word in chunks {
            let x = u64::from_le_bytes(word);
            let q = x ^ QUOTE;
            let k = x ^ BACK;
            let hits =
                ((x.wrapping_sub(LOW20) & !x) | (q.wrapping_sub(ONES) & !q) | (k.wrapping_sub(ONES) & !k)) & HIGHS;
            if hits != 0 {
                let idx = usize::try_from(hits.trailing_zeros() / 8).unwrap_or(0);
                off = off.saturating_add(idx);
                break;
            }
            off = off.saturating_add(8);
        }
        let mut tail = cur.get(off..).unwrap_or_default();
        if chunks.len().saturating_mul(8) == off {
            while let Some((&b, rest)) = tail.split_first() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                tail = rest;
            }
        }
        let Some((&b, rest)) = tail.split_first() else { return false };
        if b == b'"' {
            *p = rest;
            return true;
        }
        if b != b'\\' {
            return false;
        }
        let Some(next) = skip_escape(rest) else { return false };
        cur = next;
    }
}

#[inline]
fn skip_num(p: &mut &[u8]) -> bool {
    let text = *p;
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
    *p = end;
    true
}

#[inline]
fn skip_lit(p: &mut &[u8], lit: &[u8]) -> bool {
    p.strip_prefix(lit).is_some_and(|rest| {
        *p = rest;
        true
    })
}

#[inline]
fn skip_scalar_val(p: &mut &[u8]) -> Option<bool> {
    match p.first() {
        Some(b'"') => Some(skip_str(p)),
        Some(b'n') => Some(skip_lit(p, b"null")),
        Some(b't') => Some(skip_lit(p, b"true")),
        Some(b'f') => Some(skip_lit(p, b"false")),
        Some(b'N') => Some(skip_lit(p, b"NaN")),
        Some(b'I') => Some(skip_lit(p, b"Infinity")),
        Some(b'-') if p.starts_with(b"-Infinity") => Some(skip_lit(p, b"-Infinity")),
        Some(b'-' | b'0'..=b'9') => Some(skip_num(p)),
        _ => None,
    }
}

/// Validates and skips one JSON value iteratively without heap allocation for typical depths.
fn skip_val(p: &mut &[u8], initial_depth: usize) -> bool {
    const OBJ: u8 = 0;
    const ARR: u8 = 1;
    let mut stack = smallvec::SmallVec::<[u8; 32]>::new();
    let mut expect_value = true;
    loop {
        if expect_value {
            if let Some(ok) = skip_scalar_val(p) {
                if !ok {
                    return false;
                }
                expect_value = false;
                continue;
            }
            match p.first() {
                Some(b'{') if initial_depth.saturating_add(stack.len()) < 400 => {
                    *p = p.get(1..).unwrap_or_default();
                    skip_ws(p);
                    if let Some(rest) = p.strip_prefix(b"}") {
                        *p = rest;
                        expect_value = false;
                    } else {
                        if !skip_str(p) {
                            return false;
                        }
                        skip_ws(p);
                        let Some(rest) = p.strip_prefix(b":") else { return false };
                        *p = rest;
                        skip_ws(p);
                        stack.push(OBJ);
                    }
                }
                Some(b'[') if initial_depth.saturating_add(stack.len()) < 400 => {
                    *p = p.get(1..).unwrap_or_default();
                    skip_ws(p);
                    if let Some(rest) = p.strip_prefix(b"]") {
                        *p = rest;
                        expect_value = false;
                    } else {
                        stack.push(ARR);
                    }
                }
                _ => return false,
            }
        } else {
            let Some(&container) = stack.last() else {
                return true;
            };
            skip_ws(p);
            if container == OBJ {
                if let Some(rest) = p.strip_prefix(b"}") {
                    *p = rest;
                    stack.pop();
                    continue;
                }
                let Some(rest) = p.strip_prefix(b",") else { return false };
                *p = rest;
                skip_ws(p);
                if p.first() == Some(&b'}') || !skip_str(p) {
                    return false;
                }
                skip_ws(p);
                let Some(rest) = p.strip_prefix(b":") else { return false };
                *p = rest;
                skip_ws(p);
            } else {
                if let Some(rest) = p.strip_prefix(b"]") {
                    *p = rest;
                    stack.pop();
                    continue;
                }
                let Some(rest) = p.strip_prefix(b",") else { return false };
                *p = rest;
                skip_ws(p);
                if p.first() == Some(&b']') {
                    return false;
                }
            }
            expect_value = true;
        }
    }
}

/// Finds `target = <mod>.loads(arg)` assignments inside `for` loops where every other reference
/// to `target` in the entire module only accesses literal keys (`target["lit"]`,
/// `target.get("lit"[, default])`) or key-only operations (`for k in target:`, `k in target`,
/// `len(target)`, `target.keys()`).
pub fn find_subset_loads(
    body: &[super::ast::Stmt],
) -> std::collections::HashMap<usize, Rc<SubsetPlan>, super::value::Hasher64> {
    let mut out = std::collections::HashMap::default();
    let mut candidates: Vec<(usize, &Text)> = Vec::new();
    collect_for_json_assigns(body, false, &mut candidates);
    for (stmt_addr, var_name) in candidates {
        let mut keys = Vec::<Text>::new();
        let mut keep_other_keys = false;
        if check_stmts_only_key_reads(body, var_name, stmt_addr, &mut keys, &mut keep_other_keys)
            && keys.len() <= 16
            && (!keys.is_empty() || keep_other_keys)
        {
            let nested =
                keys.iter().map(|k| find_nested_plan(body, var_name, k)).collect::<Vec<_>>().into_boxed_slice();
            out.insert(stmt_addr, Rc::new(SubsetPlan { wanted: keys.into_boxed_slice(), nested, keep_other_keys }));
        }
    }
    out
}

/// Computes an optional nested projection for `obj_var[key]` / `obj_var.get(key, ...)`:
/// - `NestedPlan::ListOfDicts` when every use is `for item in obj_var.get(key, ...):`
/// - `NestedPlan::Dict([(k2, ListOfDicts)])` when every use is `for item in obj_var.get(key, {}).get(k2, ...):`
///
/// Fields read strictly via `type(<read>)` (with `type` never assigned in `stmts`) are marked
/// [`FieldMode::TypeOnly`].
fn find_nested_plan(stmts: &[super::ast::Stmt], obj_var: &Text, key: &Text) -> Option<NestedPlan> {
    if let Some(fields) = find_nested_list_dict_keys(stmts, obj_var, key, None) {
        return Some(NestedPlan::ListOfDicts(fields));
    }
    // Check for 1-level chained dict access: `for item in obj.get(k1, {}).get(k2, []):`
    let mut k2_found: Option<Text> = None;
    let mut ok = true;
    find_chained_key(stmts, obj_var, key, &mut k2_found, &mut ok);
    if ok
        && let Some(k2) = k2_found
        && let Some(fields) = find_nested_list_dict_keys(stmts, obj_var, key, Some(&k2))
    {
        return Some(NestedPlan::Dict(Box::new([(k2, NestedPlan::ListOfDicts(fields))])));
    }
    None
}

fn find_chained_key(stmts: &[super::ast::Stmt], obj_var: &Text, key: &Text, k2_out: &mut Option<Text>, ok: &mut bool) {
    use super::ast::StmtKind;
    for stmt in stmts {
        if !*ok {
            return;
        }
        match &stmt.kind {
            StmtKind::For(_, iter, body, orelse) => {
                if let Some(k2) = match_chained_obj_key_iter(iter, obj_var, key) {
                    if k2_out.as_ref().is_some_and(|prev| prev != &k2) {
                        *ok = false;
                        return;
                    }
                    *k2_out = Some(k2);
                } else if expr_mentions_obj_key(iter, obj_var, key) {
                    *ok = false;
                    return;
                }
                find_chained_key(body, obj_var, key, k2_out, ok);
                find_chained_key(orelse, obj_var, key, k2_out, ok);
            }
            StmtKind::If(c, b, o) | StmtKind::While(c, b, o) => {
                if expr_mentions_obj_key(c, obj_var, key) {
                    *ok = false;
                    return;
                }
                find_chained_key(b, obj_var, key, k2_out, ok);
                find_chained_key(o, obj_var, key, k2_out, ok);
            }
            StmtKind::With(items, body) => {
                if items.iter().any(|(e, _)| expr_mentions_obj_key(e, obj_var, key)) {
                    *ok = false;
                    return;
                }
                find_chained_key(body, obj_var, key, k2_out, ok);
            }
            StmtKind::Try { body, handlers, orelse, finally } => {
                find_chained_key(body, obj_var, key, k2_out, ok);
                find_chained_key(orelse, obj_var, key, k2_out, ok);
                find_chained_key(finally, obj_var, key, k2_out, ok);
                for h in handlers {
                    find_chained_key(&h.body, obj_var, key, k2_out, ok);
                }
            }
            StmtKind::Assign(ts, v) => {
                if ts.iter().any(|t| expr_mentions_obj_key(t, obj_var, key)) || expr_mentions_obj_key(v, obj_var, key) {
                    *ok = false;
                    return;
                }
            }
            StmtKind::AugAssign(t, _, v) => {
                if expr_mentions_obj_key(t, obj_var, key) || expr_mentions_obj_key(v, obj_var, key) {
                    *ok = false;
                    return;
                }
            }
            StmtKind::Expr(e) => {
                if expr_mentions_obj_key(e, obj_var, key) {
                    *ok = false;
                    return;
                }
            }
            StmtKind::Return(v) => {
                if v.as_ref().is_some_and(|e| expr_mentions_obj_key(e, obj_var, key)) {
                    *ok = false;
                    return;
                }
            }
            StmtKind::Pass | StmtKind::Break | StmtKind::Continue | StmtKind::Import(..) | StmtKind::ImportFrom(..) => {
            }
            _ => {
                *ok = false;
                return;
            }
        }
    }
}

fn match_chained_obj_key_iter(expr: &super::ast::Expr, obj_var: &Text, key: &Text) -> Option<Text> {
    use super::ast::{Arg, Expr};
    let (recv, k2) = match expr {
        Expr::Sub(r, idx) => match idx.as_ref() {
            Expr::Const(Value::Str(s)) => (r.as_ref(), s),
            _ => return None,
        },
        Expr::Call(callee, args, _) => {
            let Expr::Attr(r, attr) = callee.as_ref() else { return None };
            if attr.id.as_ref() != "get" {
                return None;
            }
            let Some(Arg::Pos(Expr::Const(Value::Str(s)))) = args.first() else { return None };
            if !(args.len() == 1 || (args.len() == 2 && matches!(args.get(1), Some(Arg::Pos(_))))) {
                return None;
            }
            (r.as_ref(), s)
        }
        _ => return None,
    };
    if match_obj_key_iter(recv, obj_var, key) { Some(k2.clone()) } else { None }
}

fn match_iter_target(expr: &super::ast::Expr, obj_var: &Text, key: &Text, k2: Option<&Text>) -> bool {
    k2.map_or_else(
        || match_obj_key_iter(expr, obj_var, key),
        |inner_key| match_chained_obj_key_iter(expr, obj_var, key).is_some_and(|found| found == *inner_key),
    )
}

fn item_key_mode_stmts(stmts: &[super::ast::Stmt], item_var: &Text, field: &Text, type_only: &mut bool) {
    use super::ast::StmtKind;
    for stmt in stmts {
        if !*type_only {
            return;
        }
        match &stmt.kind {
            StmtKind::Assign(ts, v) => {
                for t in ts {
                    item_key_mode_expr(t, item_var, field, false, type_only);
                }
                item_key_mode_expr(v, item_var, field, false, type_only);
            }
            StmtKind::AugAssign(t, _, v) => {
                item_key_mode_expr(t, item_var, field, false, type_only);
                item_key_mode_expr(v, item_var, field, false, type_only);
            }
            StmtKind::Expr(e) => item_key_mode_expr(e, item_var, field, false, type_only),
            StmtKind::If(c, b, o) | StmtKind::While(c, b, o) => {
                item_key_mode_expr(c, item_var, field, false, type_only);
                item_key_mode_stmts(b, item_var, field, type_only);
                item_key_mode_stmts(o, item_var, field, type_only);
            }
            StmtKind::For(t, it, b, o) => {
                item_key_mode_expr(t, item_var, field, false, type_only);
                item_key_mode_expr(it, item_var, field, false, type_only);
                item_key_mode_stmts(b, item_var, field, type_only);
                item_key_mode_stmts(o, item_var, field, type_only);
            }
            StmtKind::Pass | StmtKind::Break | StmtKind::Continue => {}
            _ => *type_only = false,
        }
    }
}

fn item_key_mode_expr(
    expr: &super::ast::Expr,
    item_var: &Text,
    field: &Text,
    inside_type_call: bool,
    type_only: &mut bool,
) {
    use super::ast::{Arg, Expr};
    if !*type_only {
        return;
    }
    if match_obj_key_iter(expr, item_var, field) {
        if !inside_type_call {
            *type_only = false;
        }
        return;
    }
    match expr {
        Expr::Const(_) | Expr::Name(_) => {}
        Expr::Call(callee, args, _) => {
            if matches!(callee.as_ref(), Expr::Name(n) if n.id.as_ref() == "type")
                && let [Arg::Pos(arg)] = args.as_slice()
            {
                item_key_mode_expr(arg, item_var, field, true, type_only);
                return;
            }
            item_key_mode_expr(callee, item_var, field, false, type_only);
            for arg in args {
                match arg {
                    Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => {
                        item_key_mode_expr(e, item_var, field, false, type_only);
                    }
                }
            }
        }
        Expr::Sub(a, b) | Expr::Bin(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            item_key_mode_expr(a, item_var, field, false, type_only);
            item_key_mode_expr(b, item_var, field, false, type_only);
        }
        Expr::Attr(a, _) | Expr::Unary(_, a) | Expr::Starred(a) => {
            item_key_mode_expr(a, item_var, field, false, type_only);
        }
        Expr::Compare(l, ops) => {
            item_key_mode_expr(l, item_var, field, false, type_only);
            for (_, r) in ops {
                item_key_mode_expr(r, item_var, field, false, type_only);
            }
        }
        Expr::IfExp(c, t, e) => {
            item_key_mode_expr(c, item_var, field, false, type_only);
            item_key_mode_expr(t, item_var, field, false, type_only);
            item_key_mode_expr(e, item_var, field, false, type_only);
        }
        Expr::Tuple(xs) | Expr::List(xs) | Expr::Set(xs) => {
            for x in xs {
                item_key_mode_expr(x, item_var, field, false, type_only);
            }
        }
        Expr::Dict(pairs) => {
            for (k, v) in pairs {
                if let Some(k) = k {
                    item_key_mode_expr(k, item_var, field, false, type_only);
                }
                item_key_mode_expr(v, item_var, field, false, type_only);
            }
        }
        _ => *type_only = false,
    }
}

/// If every reference to `obj_var` with literal key `key` (or chained `key -> k2`) in `stmts` is
/// strictly the iterable of a `for item in ...` loop where `item` is only ever accessed with
/// literal keys (and never referenced outside the matching loops), returns those keys and modes.
fn find_nested_list_dict_keys(
    stmts: &[super::ast::Stmt],
    obj_var: &Text,
    key: &Text,
    k2: Option<&Text>,
) -> Option<Box<[(Text, FieldMode)]>> {
    let mut loop_meta = Vec::<(usize, Text)>::new();
    let mut sub_keys = Vec::<Text>::new();
    let mut valid = true;
    scan_nested_key_uses(stmts, obj_var, key, k2, &mut loop_meta, &mut sub_keys, &mut valid);
    if !valid || loop_meta.is_empty() || sub_keys.is_empty() || sub_keys.len() > 16 {
        return None;
    }
    let loop_addrs: Vec<usize> = loop_meta.iter().map(|(addr, _)| *addr).collect();
    for (_, item_var) in &loop_meta {
        if stmts_mention_name_outside_loops(stmts, item_var, &loop_addrs) {
            return None;
        }
    }
    let type_unshadowed = check_stmts_assign_free(stmts, &Text::from("type"));
    let mut out = Vec::with_capacity(sub_keys.len());
    for sk in sub_keys {
        let mut type_only = type_unshadowed;
        if type_only {
            for (_, item_var) in &loop_meta {
                check_loops_type_only(stmts, &loop_addrs, item_var, &sk, &mut type_only);
            }
        }
        out.push((sk, if type_only { FieldMode::TypeOnly } else { FieldMode::Full }));
    }
    Some(out.into_boxed_slice())
}

fn check_loops_type_only(
    stmts: &[super::ast::Stmt],
    loop_addrs: &[usize],
    item_var: &Text,
    field: &Text,
    type_only: &mut bool,
) {
    use super::ast::StmtKind;
    for stmt in stmts {
        if !*type_only {
            return;
        }
        let addr = std::ptr::from_ref(stmt).addr();
        match &stmt.kind {
            StmtKind::For(_, _, body, orelse) => {
                if loop_addrs.contains(&addr) {
                    item_key_mode_stmts(body, item_var, field, type_only);
                } else {
                    check_loops_type_only(body, loop_addrs, item_var, field, type_only);
                    check_loops_type_only(orelse, loop_addrs, item_var, field, type_only);
                }
            }
            StmtKind::If(_, b, o) | StmtKind::While(_, b, o) => {
                check_loops_type_only(b, loop_addrs, item_var, field, type_only);
                check_loops_type_only(o, loop_addrs, item_var, field, type_only);
            }
            StmtKind::With(_, b) => check_loops_type_only(b, loop_addrs, item_var, field, type_only),
            StmtKind::Try { body, handlers, orelse, finally } => {
                check_loops_type_only(body, loop_addrs, item_var, field, type_only);
                check_loops_type_only(orelse, loop_addrs, item_var, field, type_only);
                check_loops_type_only(finally, loop_addrs, item_var, field, type_only);
                for h in handlers {
                    check_loops_type_only(&h.body, loop_addrs, item_var, field, type_only);
                }
            }
            _ => {}
        }
    }
}

fn match_obj_key_iter(expr: &super::ast::Expr, obj_var: &Text, key: &Text) -> bool {
    use super::ast::{Arg, Expr};
    match expr {
        Expr::Sub(recv, idx) => {
            matches!(recv.as_ref(), Expr::Name(n) if n.id == *obj_var)
                && matches!(idx.as_ref(), Expr::Const(Value::Str(s)) if s == key)
        }
        Expr::Call(callee, args, _) => {
            matches!(callee.as_ref(), Expr::Attr(recv, attr)
                if attr.id.as_ref() == "get" && matches!(recv.as_ref(), Expr::Name(n) if n.id == *obj_var))
                && matches!(args.first(), Some(Arg::Pos(Expr::Const(Value::Str(s)))) if s == key)
                && (args.len() == 1 || (args.len() == 2 && matches!(args.get(1), Some(Arg::Pos(_)))))
        }
        _ => false,
    }
}

fn iter_default_mentions_obj_key(expr: &super::ast::Expr, obj_var: &Text, key: &Text) -> bool {
    use super::ast::{Arg, Expr};
    match expr {
        Expr::Call(_, args, _) => match args.get(1) {
            Some(Arg::Pos(e)) => expr_mentions_obj_key(e, obj_var, key),
            Some(_) => true,
            None => false,
        },
        _ => false,
    }
}

fn expr_mentions_obj_key(expr: &super::ast::Expr, obj_var: &Text, key: &Text) -> bool {
    use super::ast::{Arg, Expr};
    if match_obj_key_iter(expr, obj_var, key) {
        return true;
    }
    match expr {
        Expr::Const(_) | Expr::Name(_) => false,
        Expr::Sub(a, b) | Expr::Bin(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            expr_mentions_obj_key(a, obj_var, key) || expr_mentions_obj_key(b, obj_var, key)
        }
        Expr::Attr(a, _) | Expr::Unary(_, a) | Expr::Starred(a) | Expr::Walrus(_, a) => {
            expr_mentions_obj_key(a, obj_var, key)
        }
        Expr::Call(c, args, _) => {
            expr_mentions_obj_key(c, obj_var, key)
                || args.iter().any(|a| match a {
                    Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => {
                        expr_mentions_obj_key(e, obj_var, key)
                    }
                })
        }
        Expr::Compare(l, ops) => {
            expr_mentions_obj_key(l, obj_var, key) || ops.iter().any(|(_, r)| expr_mentions_obj_key(r, obj_var, key))
        }
        Expr::IfExp(c, t, e) => {
            expr_mentions_obj_key(c, obj_var, key)
                || expr_mentions_obj_key(t, obj_var, key)
                || expr_mentions_obj_key(e, obj_var, key)
        }
        Expr::Tuple(xs) | Expr::List(xs) | Expr::Set(xs) => xs.iter().any(|x| expr_mentions_obj_key(x, obj_var, key)),
        Expr::Dict(pairs) => pairs.iter().any(|(k, v)| {
            k.as_ref().is_some_and(|x| expr_mentions_obj_key(x, obj_var, key)) || expr_mentions_obj_key(v, obj_var, key)
        }),
        _ => true,
    }
}

fn expr_mentions_name(expr: &super::ast::Expr, name: &Text) -> bool {
    use super::ast::{Arg, Expr, FPart};
    match expr {
        Expr::Const(_) => false,
        Expr::Name(n) => n.id == *name,
        Expr::Sub(a, b) | Expr::Bin(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            expr_mentions_name(a, name) || expr_mentions_name(b, name)
        }
        Expr::Attr(a, _) | Expr::Unary(_, a) | Expr::Starred(a) => expr_mentions_name(a, name),
        Expr::Walrus(n, a) => n.id == *name || expr_mentions_name(a, name),
        Expr::Slice(a, b, c) => [a, b, c].into_iter().flatten().any(|e| expr_mentions_name(e, name)),
        Expr::Call(c, args, _) => {
            expr_mentions_name(c, name)
                || args.iter().any(|a| match a {
                    Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => expr_mentions_name(e, name),
                })
        }
        Expr::Compare(l, ops) => expr_mentions_name(l, name) || ops.iter().any(|(_, r)| expr_mentions_name(r, name)),
        Expr::IfExp(c, t, e) => {
            expr_mentions_name(c, name) || expr_mentions_name(t, name) || expr_mentions_name(e, name)
        }
        Expr::Tuple(xs) | Expr::List(xs) | Expr::Set(xs) => xs.iter().any(|x| expr_mentions_name(x, name)),
        Expr::Dict(pairs) => pairs
            .iter()
            .any(|(k, v)| k.as_ref().is_some_and(|x| expr_mentions_name(x, name)) || expr_mentions_name(v, name)),
        Expr::FStr(parts) => parts.iter().any(|p| match p {
            FPart::Lit(_) => false,
            FPart::Field { expr, spec, .. } => {
                expr_mentions_name(expr, name)
                    || spec.as_ref().is_some_and(|sp| {
                        sp.iter().any(|s| match s {
                            FPart::Lit(_) => false,
                            FPart::Field { expr, .. } => expr_mentions_name(expr, name),
                        })
                    })
            }
        }),
        Expr::Lambda(..) | Expr::Comp(..) => true,
    }
}

fn stmts_mention_name_outside_loops(stmts: &[super::ast::Stmt], name: &Text, allowed_loops: &[usize]) -> bool {
    use super::ast::StmtKind;
    stmts.iter().any(|stmt| {
        let addr = std::ptr::from_ref(stmt).addr();
        match &stmt.kind {
            StmtKind::For(lhs, iter, body, orelse) => {
                if expr_mentions_name(iter, name) || stmts_mention_name_outside_loops(orelse, name, allowed_loops) {
                    return true;
                }
                if allowed_loops.contains(&addr) {
                    false
                } else {
                    expr_mentions_name(lhs, name) || stmts_mention_name_outside_loops(body, name, allowed_loops)
                }
            }
            StmtKind::If(c, b, o) | StmtKind::While(c, b, o) => {
                expr_mentions_name(c, name)
                    || stmts_mention_name_outside_loops(b, name, allowed_loops)
                    || stmts_mention_name_outside_loops(o, name, allowed_loops)
            }
            StmtKind::With(items, body) => {
                items.iter().any(|(e, as_t)| {
                    expr_mentions_name(e, name) || as_t.as_ref().is_some_and(|t| expr_mentions_name(t, name))
                }) || stmts_mention_name_outside_loops(body, name, allowed_loops)
            }
            StmtKind::Try { body, handlers, orelse, finally } => {
                stmts_mention_name_outside_loops(body, name, allowed_loops)
                    || stmts_mention_name_outside_loops(orelse, name, allowed_loops)
                    || stmts_mention_name_outside_loops(finally, name, allowed_loops)
                    || handlers.iter().any(|h| {
                        h.name.as_ref().is_some_and(|n| n.id == *name)
                            || h.kind.as_ref().is_some_and(|k| expr_mentions_name(k, name))
                            || stmts_mention_name_outside_loops(&h.body, name, allowed_loops)
                    })
            }
            StmtKind::Assign(ts, v) => ts.iter().any(|t| expr_mentions_name(t, name)) || expr_mentions_name(v, name),
            StmtKind::AugAssign(t, _, v) => expr_mentions_name(t, name) || expr_mentions_name(v, name),
            StmtKind::AnnAssign(t, v, _) => {
                expr_mentions_name(t, name) || v.as_ref().is_some_and(|e| expr_mentions_name(e, name))
            }
            StmtKind::Del(ts) => ts.iter().any(|t| expr_mentions_name(t, name)),
            StmtKind::Assert(c, m) => {
                expr_mentions_name(c, name) || m.as_ref().is_some_and(|e| expr_mentions_name(e, name))
            }
            StmtKind::Raise(e, c) => {
                e.as_ref().is_some_and(|x| expr_mentions_name(x, name))
                    || c.as_ref().is_some_and(|x| expr_mentions_name(x, name))
            }
            StmtKind::Expr(e) => expr_mentions_name(e, name),
            StmtKind::Return(v) => v.as_ref().is_some_and(|e| expr_mentions_name(e, name)),
            StmtKind::Pass | StmtKind::Break | StmtKind::Continue | StmtKind::Import(..) | StmtKind::ImportFrom(..) => {
                false
            }
            StmtKind::Def(..)
            | StmtKind::Class(..)
            | StmtKind::Match(..)
            | StmtKind::Yield { .. }
            | StmtKind::Global(_)
            | StmtKind::Nonlocal(_) => true,
        }
    })
}

fn scan_nested_key_uses(
    stmts: &[super::ast::Stmt],
    obj_var: &Text,
    key: &Text,
    k2: Option<&Text>,
    matched_loops: &mut Vec<(usize, Text)>,
    sub_keys: &mut Vec<Text>,
    valid: &mut bool,
) {
    for stmt in stmts {
        if !*valid {
            return;
        }
        if !scan_nested_key_stmt(stmt, obj_var, key, k2, matched_loops, sub_keys, valid) {
            *valid = false;
            return;
        }
    }
}

fn scan_nested_key_stmt(
    stmt: &super::ast::Stmt,
    obj_var: &Text,
    key: &Text,
    k2: Option<&Text>,
    matched_loops: &mut Vec<(usize, Text)>,
    sub_keys: &mut Vec<Text>,
    valid: &mut bool,
) -> bool {
    use super::ast::{Expr, StmtKind};
    let mentions = |e: &Expr| expr_mentions_obj_key(e, obj_var, key);
    let opt_mentions = |e: &Option<Expr>| e.as_ref().is_some_and(mentions);
    match &stmt.kind {
        StmtKind::For(Expr::Name(item_var), iter, body, orelse) if match_iter_target(iter, obj_var, key, k2) => {
            let mut keep_other = false;
            let bad_default = match k2 {
                None => iter_default_mentions_obj_key(iter, obj_var, key),
                Some(_) => {
                    iter_default_mentions_obj_key(iter, obj_var, key)
                        || matches!(iter, Expr::Call(callee, _, _)
                            if matches!(callee.as_ref(), Expr::Attr(r, _) if iter_default_mentions_obj_key(r, obj_var, key)))
                }
            };
            if item_var.id == *obj_var
                || !orelse.is_empty()
                || bad_default
                || !check_stmts_only_key_reads(body, &item_var.id, usize::MAX, sub_keys, &mut keep_other)
                || keep_other
            {
                return false;
            }
            let mut inner_loops = Vec::new();
            scan_nested_key_uses(body, obj_var, key, k2, &mut inner_loops, sub_keys, valid);
            if !*valid || !inner_loops.is_empty() {
                return false;
            }
            matched_loops.push((std::ptr::from_ref(stmt).addr(), item_var.id.clone()));
            true
        }
        StmtKind::For(lhs, iter, body, orelse) => {
            if mentions(lhs) || mentions(iter) {
                return false;
            }
            scan_nested_key_uses(body, obj_var, key, k2, matched_loops, sub_keys, valid);
            scan_nested_key_uses(orelse, obj_var, key, k2, matched_loops, sub_keys, valid);
            *valid
        }
        StmtKind::If(c, b, o) | StmtKind::While(c, b, o) => {
            if mentions(c) {
                return false;
            }
            scan_nested_key_uses(b, obj_var, key, k2, matched_loops, sub_keys, valid);
            scan_nested_key_uses(o, obj_var, key, k2, matched_loops, sub_keys, valid);
            *valid
        }
        StmtKind::With(items, body) => {
            if items.iter().any(|(e, as_t)| mentions(e) || opt_mentions(as_t)) {
                return false;
            }
            scan_nested_key_uses(body, obj_var, key, k2, matched_loops, sub_keys, valid);
            *valid
        }
        StmtKind::Try { body, handlers, orelse, finally } => {
            scan_nested_key_uses(body, obj_var, key, k2, matched_loops, sub_keys, valid);
            scan_nested_key_uses(orelse, obj_var, key, k2, matched_loops, sub_keys, valid);
            scan_nested_key_uses(finally, obj_var, key, k2, matched_loops, sub_keys, valid);
            for h in handlers {
                if opt_mentions(&h.kind) {
                    return false;
                }
                scan_nested_key_uses(&h.body, obj_var, key, k2, matched_loops, sub_keys, valid);
            }
            *valid
        }
        StmtKind::Assign(ts, v) => !ts.iter().any(mentions) && !mentions(v),
        StmtKind::AugAssign(t, _, v) => !mentions(t) && !mentions(v),
        StmtKind::AnnAssign(t, v, _) | StmtKind::Assert(t, v) => !mentions(t) && !opt_mentions(v),
        StmtKind::Del(ts) => !ts.iter().any(mentions),
        StmtKind::Raise(e, c) => !opt_mentions(e) && !opt_mentions(c),
        StmtKind::Expr(e) => !mentions(e),
        StmtKind::Return(v) => !opt_mentions(v),
        StmtKind::Pass | StmtKind::Break | StmtKind::Continue | StmtKind::Import(..) | StmtKind::ImportFrom(..) => true,
        _ => false,
    }
}

fn collect_for_json_assigns<'a>(stmts: &'a [super::ast::Stmt], in_for: bool, out: &mut Vec<(usize, &'a Text)>) {
    use super::ast::{Arg, Expr, StmtKind};
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::For(_, _, body, _) => {
                collect_for_json_assigns(body, true, out);
            }
            StmtKind::With(_, body) | StmtKind::If(_, body, _) | StmtKind::While(_, body, _) => {
                collect_for_json_assigns(body, in_for, out);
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
    keep_other_keys: &mut bool,
) -> bool {
    stmts.iter().all(|stmt| check_stmt_only_key_reads(stmt, target, assign_addr, keys, keep_other_keys))
}

fn check_stmt_only_key_reads(
    stmt: &super::ast::Stmt,
    target: &Text,
    assign_addr: usize,
    keys: &mut Vec<Text>,
    keep_other_keys: &mut bool,
) -> bool {
    use super::ast::{Expr, StmtKind};
    let is_the_assign = std::ptr::from_ref(stmt).addr() == assign_addr;
    match &stmt.kind {
        StmtKind::Assign(targets, value) => {
            (is_the_assign || targets.iter().all(|t| check_target_not_name(t, target, keys, keep_other_keys)))
                && check_expr_only_key_reads(value, target, keys, keep_other_keys)
        }
        StmtKind::AugAssign(lhs, _, rhs) => {
            check_target_not_name(lhs, target, keys, keep_other_keys)
                && check_expr_only_key_reads(rhs, target, keys, keep_other_keys)
        }
        StmtKind::AnnAssign(lhs, value, _) => {
            check_target_not_name(lhs, target, keys, keep_other_keys)
                && value.as_ref().is_none_or(|v| check_expr_only_key_reads(v, target, keys, keep_other_keys))
        }
        StmtKind::Expr(e) => check_expr_only_key_reads(e, target, keys, keep_other_keys),
        StmtKind::If(cond, body, orelse) | StmtKind::While(cond, body, orelse) => {
            check_expr_only_key_reads(cond, target, keys, keep_other_keys)
                && check_stmts_only_key_reads(body, target, assign_addr, keys, keep_other_keys)
                && check_stmts_only_key_reads(orelse, target, assign_addr, keys, keep_other_keys)
        }
        StmtKind::For(lhs, iter, body, orelse) => {
            let iter_ok = if matches!(iter, Expr::Name(n) if n.id == *target) {
                *keep_other_keys = true;
                true
            } else {
                check_expr_only_key_reads(iter, target, keys, keep_other_keys)
            };
            check_target_not_name(lhs, target, keys, keep_other_keys)
                && iter_ok
                && check_stmts_only_key_reads(body, target, assign_addr, keys, keep_other_keys)
                && check_stmts_only_key_reads(orelse, target, assign_addr, keys, keep_other_keys)
        }
        StmtKind::Try { body, handlers, orelse, finally } => {
            check_stmts_only_key_reads(body, target, assign_addr, keys, keep_other_keys)
                && check_stmts_only_key_reads(orelse, target, assign_addr, keys, keep_other_keys)
                && check_stmts_only_key_reads(finally, target, assign_addr, keys, keep_other_keys)
                && handlers.iter().all(|h| {
                    h.name.as_ref().is_none_or(|n| n.id != *target)
                        && h.kind.as_ref().is_none_or(|k| check_expr_only_key_reads(k, target, keys, keep_other_keys))
                        && check_stmts_only_key_reads(&h.body, target, assign_addr, keys, keep_other_keys)
                })
        }
        StmtKind::With(items, body) => {
            items.iter().all(|(ctx, as_name)| {
                check_expr_only_key_reads(ctx, target, keys, keep_other_keys)
                    && as_name.as_ref().is_none_or(|t| check_target_not_name(t, target, keys, keep_other_keys))
            }) && check_stmts_only_key_reads(body, target, assign_addr, keys, keep_other_keys)
        }
        StmtKind::Return(v) => v.as_ref().is_none_or(|e| check_expr_only_key_reads(e, target, keys, keep_other_keys)),
        StmtKind::Raise(e, c) => {
            e.as_ref().is_none_or(|x| check_expr_only_key_reads(x, target, keys, keep_other_keys))
                && c.as_ref().is_none_or(|x| check_expr_only_key_reads(x, target, keys, keep_other_keys))
        }
        StmtKind::Assert(cond, msg) => {
            check_expr_only_key_reads(cond, target, keys, keep_other_keys)
                && msg.as_ref().is_none_or(|m| check_expr_only_key_reads(m, target, keys, keep_other_keys))
        }
        StmtKind::Del(targets) => targets.iter().all(|t| check_target_not_name(t, target, keys, keep_other_keys)),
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

fn check_target_not_name(
    lhs: &super::ast::Expr,
    target: &Text,
    keys: &mut Vec<Text>,
    keep_other_keys: &mut bool,
) -> bool {
    use super::ast::Expr;
    match lhs {
        Expr::Name(n) => n.id != *target,
        Expr::Tuple(items) | Expr::List(items) => {
            items.iter().all(|e| check_target_not_name(e, target, keys, keep_other_keys))
        }
        Expr::Starred(inner) => check_target_not_name(inner, target, keys, keep_other_keys),
        Expr::Sub(recv, idx) => {
            if matches!(recv.as_ref(), Expr::Name(n) if n.id == *target) {
                return false;
            }
            check_expr_only_key_reads(recv, target, keys, keep_other_keys)
                && check_expr_only_key_reads(idx, target, keys, keep_other_keys)
        }
        Expr::Attr(recv, _) => {
            if matches!(recv.as_ref(), Expr::Name(n) if n.id == *target) {
                return false;
            }
            check_expr_only_key_reads(recv, target, keys, keep_other_keys)
        }
        _ => false,
    }
}

fn push_unique_key(keys: &mut Vec<Text>, key: &Text) {
    if !keys.iter().any(|k| k == key) {
        keys.push(key.clone());
    }
}

fn check_expr_only_key_reads(
    expr: &super::ast::Expr,
    target: &Text,
    keys: &mut Vec<Text>,
    keep_other_keys: &mut bool,
) -> bool {
    use super::ast::{Arg, CmpOp, Expr, FPart};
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
            check_expr_only_key_reads(recv, target, keys, keep_other_keys)
                && check_expr_only_key_reads(idx, target, keys, keep_other_keys)
        }
        Expr::Call(callee, args, _) => {
            if let Expr::Attr(recv, attr) = callee.as_ref()
                && let Expr::Name(n) = recv.as_ref()
                && n.id == *target
            {
                if attr.id.as_ref() == "get"
                    && let Some(Arg::Pos(Expr::Const(Value::Str(lit)))) = args.first()
                    && args.len() <= 2
                    && args.iter().skip(1).all(
                        |a| matches!(a, Arg::Pos(e) if check_expr_only_key_reads(e, target, keys, keep_other_keys)),
                    )
                {
                    push_unique_key(keys, lit);
                    return true;
                }
                if attr.id.as_ref() == "keys" && args.is_empty() {
                    *keep_other_keys = true;
                    return true;
                }
                return false;
            }
            check_expr_only_key_reads(callee, target, keys, keep_other_keys)
                && args.iter().all(|a| match a {
                    Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => {
                        check_expr_only_key_reads(e, target, keys, keep_other_keys)
                    }
                })
        }
        Expr::Attr(recv, _) => check_expr_only_key_reads(recv, target, keys, keep_other_keys),
        Expr::Slice(a, b, c) => {
            [a, b, c].into_iter().flatten().all(|e| check_expr_only_key_reads(e, target, keys, keep_other_keys))
        }
        Expr::Bin(_, l, r) | Expr::And(l, r) | Expr::Or(l, r) => {
            check_expr_only_key_reads(l, target, keys, keep_other_keys)
                && check_expr_only_key_reads(r, target, keys, keep_other_keys)
        }
        Expr::Unary(_, e) | Expr::Starred(e) => check_expr_only_key_reads(e, target, keys, keep_other_keys),
        Expr::Compare(l, ops) => {
            if let [(CmpOp::In | CmpOp::NotIn, Expr::Name(rhs))] = ops.as_slice()
                && rhs.id == *target
                && check_expr_only_key_reads(l, target, keys, keep_other_keys)
            {
                *keep_other_keys = true;
                return true;
            }
            check_expr_only_key_reads(l, target, keys, keep_other_keys)
                && ops.iter().all(|(_, r)| check_expr_only_key_reads(r, target, keys, keep_other_keys))
        }
        Expr::IfExp(c, t, e) => {
            check_expr_only_key_reads(c, target, keys, keep_other_keys)
                && check_expr_only_key_reads(t, target, keys, keep_other_keys)
                && check_expr_only_key_reads(e, target, keys, keep_other_keys)
        }
        Expr::Tuple(xs) | Expr::List(xs) | Expr::Set(xs) => {
            xs.iter().all(|e| check_expr_only_key_reads(e, target, keys, keep_other_keys))
        }
        Expr::Dict(pairs) => pairs.iter().all(|(k, v)| {
            k.as_ref().is_none_or(|x| check_expr_only_key_reads(x, target, keys, keep_other_keys))
                && check_expr_only_key_reads(v, target, keys, keep_other_keys)
        }),
        Expr::FStr(parts) => parts.iter().all(|part| match part {
            FPart::Lit(_) => true,
            FPart::Field { expr, spec, .. } => {
                check_expr_only_key_reads(expr, target, keys, keep_other_keys)
                    && spec.as_ref().is_none_or(|sp| {
                        sp.iter().all(|p| match p {
                            FPart::Lit(_) => true,
                            FPart::Field { expr, .. } => check_expr_only_key_reads(expr, target, keys, keep_other_keys),
                        })
                    })
            }
        }),
        Expr::Walrus(n, e) => n.id != *target && check_expr_only_key_reads(e, target, keys, keep_other_keys),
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
    called_as(JsonEntry::Load, loads(vec![text], kw))
}

/// The result of decoding, whose error shows the frames below a call of `entry`.
fn called_as<T>(entry: JsonEntry, result: R<T>) -> R<T> {
    if let Err(Ex::Py(exc)) = &result
        && let Some(Value::Str(message)) = exc.attr("msg")
    {
        exc.library.set(super::library::json_decode(&message, entry));
    }
    result
}

/// `json.JSONDecoder()` with the default options.
#[derive(Debug)]
struct JsonDecoder;

pub fn decoder(args: &[Value], kw: &Kw) -> R<Value> {
    if args.is_empty() && kw.is_empty() {
        Ok(super::extension::wrap(JsonDecoder))
    } else {
        unsupported("options of json.JSONDecoder")
    }
}

/// The value that starts at the character `start`, and the character after it.
fn raw_decode(text: &str, start: usize) -> R<Value> {
    let start = super::builtins::byte_offset(text, start);
    let (value, end) = JSON_KEYS.with_borrow_mut(|keys| {
        let tail = text.as_bytes().get(start..).unwrap_or_default();
        let mut decoder = Decoder { doc: text, tail, last_dict_cap: 6, keys };
        decoder.value(0, None).map(|value| (value, decoder.offset(decoder.tail)))
    })?;
    let end = super::builtins::char_len(text.get(..end).unwrap_or_default());
    Ok(Value::tuple(vec![value, Value::Int(i64::try_from(end).unwrap_or(i64::MAX))]))
}

impl super::extension::Extension for JsonDecoder {
    fn type_name(&self) -> &'static str {
        "json.decoder.JSONDecoder"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn method(&self, _interp: &mut Interp, _this: &Rc<Obj>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
        let mut args = args.into_iter();
        let text = args.next().or_else(|| take_kw(&mut kw, "s"));
        let start = args.next().or_else(|| take_kw(&mut kw, "idx"));
        let (Some(Value::Str(text)), None, true) = (text, args.next(), kw.is_empty()) else {
            return unsupported(format!("arguments of JSONDecoder.{name}"));
        };
        match (name, start) {
            ("decode", None) if !text.starts_with('\u{feff}') => called_as(JsonEntry::Decode, loads_str(&text)),
            ("raw_decode", None) => called_as(JsonEntry::RawDecode, raw_decode(&text, 0)),
            ("raw_decode", Some(Value::Int(start)))
                if let Ok(start) = usize::try_from(start)
                    && start <= super::builtins::char_len(&text) =>
            {
                called_as(JsonEntry::RawDecode, raw_decode(&text, start))
            }
            _ => unsupported(format!("JSONDecoder.{name}")),
        }
    }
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
