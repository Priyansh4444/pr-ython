//! json.loads / json.dumps with CPython's exact output and error messages.

use super::builtins::{no_kw, take_kw, Kw};
use super::interp::{unsupported, Ex, Interp, R};
use super::objects::Obj;
use super::value::*;
use std::borrow::Cow;
use std::collections::HashSet;
use std::rc::Rc;

// ------------------------------------------------------------------ decoding

struct Decoder<'a> {
    bytes: &'a [u8],
    text: &'a str,
    depth: usize,
    keys: HashSet<Rc<str>, foldhash::fast::RandomState>,
}

enum DErr {
    /// JSONDecodeError(message, char position)
    At(&'static str, usize),
    Unsupported(String),
}

type DR<T> = Result<T, DErr>;

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

impl<'a> Decoder<'a> {
    fn skip_ws(&self, mut i: usize) -> usize {
        while i < self.bytes.len() && is_ws(self.bytes[i]) {
            i += 1;
        }
        i
    }

    fn starts(&self, i: usize, word: &str) -> bool {
        self.bytes[i..].starts_with(word.as_bytes())
    }

    /// Scan a value starting exactly at `i` (no leading whitespace skipping).
    fn value(&mut self, i: usize) -> DR<(Value, usize)> {
        let Some(&c) = self.bytes.get(i) else {
            return Err(DErr::At("Expecting value", i));
        };
        match c {
            b'"' => {
                let (s, end) = self.string(i + 1)?;
                Ok((Value::str(&s), end))
            }
            b'{' => {
                self.enter()?;
                let r = self.object(i + 1);
                self.depth -= 1;
                r
            }
            b'[' => {
                self.enter()?;
                let r = self.array(i + 1);
                self.depth -= 1;
                r
            }
            b'n' if self.starts(i, "null") => Ok((Value::None, i + 4)),
            b't' if self.starts(i, "true") => Ok((Value::Bool(true), i + 4)),
            b'f' if self.starts(i, "false") => Ok((Value::Bool(false), i + 5)),
            b'N' if self.starts(i, "NaN") => Ok((Value::Float(f64::NAN), i + 3)),
            b'I' if self.starts(i, "Infinity") => Ok((Value::Float(f64::INFINITY), i + 8)),
            b'-' if self.starts(i, "-Infinity") => Ok((Value::Float(f64::NEG_INFINITY), i + 9)),
            b'-' | b'0'..=b'9' => self.number(i),
            _ => Err(DErr::At("Expecting value", i)),
        }
    }

    fn enter(&mut self) -> DR<()> {
        self.depth += 1;
        if self.depth > 400 {
            return Err(DErr::Unsupported("deeply nested JSON".into()));
        }
        Ok(())
    }

    fn number(&self, start: usize) -> DR<(Value, usize)> {
        let ch = &self.bytes;
        let digit = |i: usize| ch.get(i).is_some_and(|c| c.is_ascii_digit());
        let mut i = start;
        if ch[i] == b'-' {
            i += 1;
        }
        if ch.get(i) == Some(&b'0') {
            i += 1;
        } else if ch.get(i).is_some_and(|c| (b'1'..=b'9').contains(c)) {
            while digit(i) {
                i += 1;
            }
        } else {
            return Err(DErr::At("Expecting value", start));
        }
        let mut is_float = false;
        if ch.get(i) == Some(&b'.') && digit(i + 1) {
            is_float = true;
            i += 1;
            while digit(i) {
                i += 1;
            }
        }
        if matches!(ch.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(ch.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if digit(j) {
                while digit(j) {
                    j += 1;
                }
                is_float = true;
                i = j;
            }
        }
        let text = &self.text[start..i];
        if is_float {
            let f: f64 = text.parse().map_err(|_| DErr::Unsupported("float literal".into()))?;
            Ok((Value::Float(f), i))
        } else {
            match text.parse::<i64>() {
                Ok(n) => Ok((Value::Int(n), i)),
                Err(_) => Err(DErr::Unsupported("integer beyond 64 bits".into())),
            }
        }
    }

    /// Scan UTF-8 spans directly. Only escaped strings need a temporary allocation.
    fn string(&self, i: usize) -> DR<(Cow<'a, str>, usize)> {
        let mut out = None::<String>;
        let mut start = i;
        loop {
            let tail = &self.bytes[start..];
            let delimiter = memchr::memchr2(b'"', b'\\', tail);
            let span = &tail[..delimiter.unwrap_or(tail.len())];
            if let Some(control) = span.iter().position(|&b| b < 0x20) {
                return Err(DErr::At("Invalid control character at", start + control));
            }
            let Some(offset) = delimiter else {
                return Err(DErr::At("Unterminated string starting at", i - 1));
            };
            let delim = start + offset;
            let text = &self.text[start..delim];
            if self.bytes[delim] == b'"' {
                return Ok(match out {
                    Some(mut decoded) => {
                        decoded.push_str(text);
                        (Cow::Owned(decoded), delim + 1)
                    }
                    None => (Cow::Borrowed(text), delim + 1),
                });
            }
            let Some(&escaped) = self.bytes.get(delim + 1) else {
                return Err(DErr::At("Unterminated string starting at", i - 1));
            };
            let decoded = out.get_or_insert_with(String::new);
            decoded.push_str(text);
            start = delim + 2;
            let character = match escaped {
                b'"' => '"',
                b'\\' => '\\',
                b'/' => '/',
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'u' => {
                    let mut code = self.hex4(delim + 1)?;
                    start = delim + 6;
                    if (0xd800..0xdc00).contains(&code) && self.bytes[start..].starts_with(b"\\u") {
                        let low = self.hex4(start + 1)?;
                        if (0xdc00..0xe000).contains(&low) {
                            code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                            start += 6;
                        }
                    }
                    char::from_u32(code).ok_or_else(|| DErr::Unsupported("lone surrogate in JSON string".into()))?
                }
                _ => return Err(DErr::At("Invalid \\escape", delim)),
            };
            decoded.push(character);
        }
    }

    /// `u` is the index of the 'u' in a \uXXXX escape.
    fn hex4(&self, u: usize) -> DR<u32> {
        if u + 4 >= self.bytes.len() {
            return Err(DErr::At("Invalid \\uXXXX escape", u));
        }
        let mut code = 0;
        for k in 1..=4 {
            let Some(d) = char::from(self.bytes[u + k]).to_digit(16) else {
                return Err(DErr::At("Invalid \\uXXXX escape", u));
            };
            code = code * 16 + d;
        }
        Ok(code)
    }

    fn object(&mut self, i: usize) -> DR<(Value, usize)> {
        let mut map = Map::default();
        let mut j = self.skip_ws(i);
        if self.bytes.get(j) == Some(&b'}') {
            return Ok((Value::dict(map), j + 1));
        }
        loop {
            if self.bytes.get(j) != Some(&b'"') {
                return Err(DErr::At("Expecting property name enclosed in double quotes", j));
            }
            let (key, after) = self.string(j + 1)?;
            let key = if let Some(interned) = self.keys.get(key.as_ref()) {
                Rc::clone(interned)
            } else {
                let key = Rc::<str>::from(key.as_ref());
                self.keys.insert(Rc::clone(&key));
                key
            };
            j = self.skip_ws(after);
            if self.bytes.get(j) != Some(&b':') {
                return Err(DErr::At("Expecting ':' delimiter", j));
            }
            j = self.skip_ws(j + 1);
            let (value, after) = self.value(j)?;
            map.insert(Key(Value::Str(key)), value);
            j = self.skip_ws(after);
            match self.bytes.get(j) {
                Some(b'}') => return Ok((Value::dict(map), j + 1)),
                Some(b',') => {
                    let comma = j;
                    j = self.skip_ws(j + 1);
                    if self.bytes.get(j) == Some(&b'}') {
                        return Err(DErr::At("Illegal trailing comma before end of object", comma));
                    }
                }
                _ => return Err(DErr::At("Expecting ',' delimiter", j)),
            }
        }
    }

    fn array(&mut self, i: usize) -> DR<(Value, usize)> {
        let mut items = Vec::new();
        let mut j = self.skip_ws(i);
        if self.bytes.get(j) == Some(&b']') {
            return Ok((Value::list(items), j + 1));
        }
        loop {
            let (value, after) = self.value(j)?;
            items.push(value);
            j = self.skip_ws(after);
            match self.bytes.get(j) {
                Some(b']') => return Ok((Value::list(items), j + 1)),
                Some(b',') => {
                    let comma = j;
                    j = self.skip_ws(j + 1);
                    if self.bytes.get(j) == Some(&b']') {
                        return Err(DErr::At("Illegal trailing comma before end of array", comma));
                    }
                }
                _ => return Err(DErr::At("Expecting ',' delimiter", j)),
            }
        }
    }
}

fn decode_error(text: &str, message: &str, byte: usize) -> Ex {
    let mut pos = 0;
    let mut lineno = 1;
    let mut colno = 1;
    for (_, ch) in text.char_indices().take_while(|(index, _)| *index < byte) {
        pos += 1;
        if ch == '\n' {
            lineno += 1;
            colno = 1;
        } else {
            colno += 1;
        }
    }
    let full = format!("{message}: line {lineno} column {colno} (char {pos})");
    let mut obj = ExcObj::new(ExcKind::JSONDecodeError, vec![Value::string(full.clone())], true);
    obj.attrs = vec![
        ("msg", Value::str(message)),
        ("doc", Value::str(text)),
        ("pos", Value::Int(pos as i64)),
        ("lineno", Value::Int(lineno as i64)),
        ("colno", Value::Int(colno as i64)),
    ];
    Ex::Py(Rc::new(obj))
}

pub fn loads_str(text: &str) -> R<Value> {
    if text.starts_with('\u{feff}') {
        return Err(decode_error(text, "Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    let mut d = Decoder { bytes: text.as_bytes(), text, depth: 0, keys: HashSet::default() };
    let start = d.skip_ws(0);
    let result = d.value(start).and_then(|(v, end)| {
        let end = d.skip_ws(end);
        if end != d.bytes.len() {
            Err(DErr::At("Extra data", end))
        } else {
            Ok(v)
        }
    });
    match result {
        Ok(v) => Ok(v),
        Err(DErr::At(message, pos)) => Err(decode_error(d.text, message, pos)),
        Err(DErr::Unsupported(m)) => Err(Ex::Unsupported(m)),
    }
}

pub fn loads(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > 1 {
        return unsupported("extra positional arguments for json.loads");
    }
    let s = args.into_iter().next().or_else(|| take_kw(&mut kw, "s"));
    for name in ["strict", "object_hook", "parse_float", "parse_int", "parse_constant", "object_pairs_hook", "cls"] {
        if let Some(v) = take_kw(&mut kw, name) {
            if !matches!(v, Value::None) && !(name == "strict" && v.truthy()) {
                return unsupported(format!("json.loads {name}"));
            }
        }
    }
    no_kw(&kw, "loads")?;
    match s {
        Some(Value::Str(s)) => loads_str(&s),
        Some(Value::Bytes(b)) => match std::str::from_utf8(&b) {
            Ok(s) if !s.starts_with('\u{feff}') && (b.len() < 2 || (b[0] != 0 && b[1] != 0)) => loads_str(s),
            _ => unsupported("json.loads of non-UTF-8 bytes"),
        },
        Some(other) => Err(interp.exc(
            ExcKind::TypeError,
            format!("the JSON object must be str, bytes or bytearray, not {}", other.type_name()),
        )),
        None => Err(interp.exc_inexact(ExcKind::TypeError, "loads() missing 1 required positional argument: 's'")),
    }
}

// ------------------------------------------------------------------ encoding

pub struct Options {
    indent: Option<String>,
    item_sep: String,
    key_sep: String,
    sort_keys: bool,
    ensure_ascii: bool,
    allow_nan: bool,
    skipkeys: bool,
    default: Option<Value>,
}

pub fn options(interp: &mut Interp, kw: &mut Kw) -> R<Options> {
    let indent = match take_kw(kw, "indent") {
        None | Some(Value::None) => None,
        Some(Value::Int(n)) if n <= 1024 => Some(" ".repeat(n.max(0) as usize)),
        Some(Value::Str(s)) => Some(s.to_string()),
        Some(_) => return unsupported("json indent type"),
    };
    let (mut item_sep, mut key_sep) = if indent.is_some() { (",", ": ") } else { (", ", ": ") };
    let separators = take_kw(kw, "separators");
    let seps;
    if let Some(sep) = &separators {
        if !matches!(sep, Value::None) {
            seps = interp.to_vec(sep)?;
            match seps.as_slice() {
                [Value::Str(a), Value::Str(b)] => {
                    item_sep = a;
                    key_sep = b;
                }
                _ => return unsupported("json separators"),
            }
        }
    }
    let flag = |kw: &mut Kw, name: &str, default: bool| take_kw(kw, name).map(|v| v.truthy()).unwrap_or(default);
    let sort_keys = flag(kw, "sort_keys", false);
    let ensure_ascii = flag(kw, "ensure_ascii", true);
    let allow_nan = flag(kw, "allow_nan", true);
    let skipkeys = flag(kw, "skipkeys", false);
    if !flag(kw, "check_circular", true) {
        return unsupported("check_circular=False");
    }
    let default = take_kw(kw, "default").filter(|v| !matches!(v, Value::None));
    if take_kw(kw, "cls").is_some_and(|v| !matches!(v, Value::None)) {
        return unsupported("json cls");
    }
    Ok(Options {
        indent,
        item_sep: item_sep.to_string(),
        key_sep: key_sep.to_string(),
        sort_keys,
        ensure_ascii,
        allow_nan,
        skipkeys,
        default,
    })
}

pub fn encode_string(s: &str, ensure_ascii: bool, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if ensure_ascii && (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn float_text(interp: &Interp, f: f64, allow_nan: bool) -> R<String> {
    let text = if f.is_nan() {
        "NaN".to_string()
    } else if f.is_infinite() {
        if f > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() }
    } else {
        let mut s = String::new();
        float_repr(f, &mut s);
        return Ok(s);
    };
    if !allow_nan {
        let mut r = String::new();
        float_repr(f, &mut r);
        return Err(interp.exc(ExcKind::ValueError, format!("Out of range float values are not JSON compliant: {r}")));
    }
    Ok(text)
}

struct Encoder<'a> {
    opts: &'a Options,
    stack: Vec<usize>,
}

impl Encoder<'_> {
    fn newline(&self, out: &mut String, level: usize) {
        if let Some(indent) = &self.opts.indent {
            out.push('\n');
            for _ in 0..level {
                out.push_str(indent);
            }
        }
    }

    fn enter(&mut self, interp: &Interp, id: usize) -> R<()> {
        if self.stack.contains(&id) {
            return Err(interp.exc(ExcKind::ValueError, "Circular reference detected"));
        }
        if self.stack.len() > 400 {
            return unsupported("deeply nested structure");
        }
        self.stack.push(id);
        Ok(())
    }

    fn encode(&mut self, interp: &mut Interp, v: &Value, out: &mut String, level: usize, nested: bool) -> R<()> {
        match v {
            Value::None => out.push_str("null"),
            Value::Bool(true) => out.push_str("true"),
            Value::Bool(false) => out.push_str("false"),
            Value::Int(i) => out.push_str(&i.to_string()),
            Value::Float(f) => out.push_str(&float_text(interp, *f, self.opts.allow_nan)?),
            Value::Str(s) => encode_string(s, self.opts.ensure_ascii, out),
            Value::List(l) => {
                let items = l.borrow().clone();
                self.sequence(interp, Rc::as_ptr(l) as *const u8 as usize, &items, out, level)?;
            }
            Value::Tuple(t) => {
                let items = t.to_vec();
                self.sequence(interp, Rc::as_ptr(t) as *const u8 as usize, &items, out, level)?;
            }
            Value::Dict(d) => {
                let id = Rc::as_ptr(d) as *const u8 as usize;
                let items: Vec<(Value, Value)> = d.borrow().map.iter().map(|(k, v)| (k.0.clone(), v.clone())).collect();
                if items.is_empty() {
                    out.push_str("{}");
                    return Ok(());
                }
                self.enter(interp, id)?;
                let mut pairs = Vec::with_capacity(items.len());
                for (k, val) in items {
                    let key = match &k {
                        Value::Str(s) => s.to_string(),
                        Value::Bool(true) => "true".into(),
                        Value::Bool(false) => "false".into(),
                        Value::None => "null".into(),
                        Value::Int(i) => i.to_string(),
                        Value::Float(f) => float_text(interp, *f, self.opts.allow_nan)?,
                        other => {
                            if self.opts.skipkeys {
                                continue;
                            }
                            return Err(interp.exc(
                                ExcKind::TypeError,
                                format!("keys must be str, int, float, bool or None, not {}", other.type_name()),
                            ));
                        }
                    };
                    pairs.push((k, key, val));
                }
                if self.opts.sort_keys {
                    let keys: Vec<Value> = pairs.iter().map(|(k, _, _)| k.clone()).collect();
                    let order = super::builtins::sort_values(
                        interp,
                        (0..keys.len()).map(|i| Value::tuple(vec![keys[i].clone(), Value::Int(i as i64)])).collect(),
                        None,
                        false,
                        false,
                    )?;
                    let mut sorted = Vec::with_capacity(pairs.len());
                    let mut slots: Vec<Option<(Value, String, Value)>> = pairs.into_iter().map(Some).collect();
                    for item in order {
                        let Value::Tuple(t) = item else { unreachable!() };
                        let Value::Int(i) = t[1] else { unreachable!() };
                        sorted.push(slots[i as usize].take().unwrap());
                    }
                    pairs = sorted;
                }
                out.push('{');
                for (index, (_, key, val)) in pairs.iter().enumerate() {
                    if index > 0 {
                        out.push_str(&self.opts.item_sep);
                    }
                    self.newline(out, level + 1);
                    encode_string(key, self.opts.ensure_ascii, out);
                    out.push_str(&self.opts.key_sep);
                    self.encode(interp, val, out, level + 1, true)?;
                }
                self.newline(out, level);
                out.push('}');
                self.stack.pop();
            }
            other => {
                if let Some(default) = self.opts.default.clone() {
                    let id = match other {
                        Value::Obj(o) => Rc::as_ptr(o) as *const u8 as usize,
                        _ => 0,
                    };
                    if id != 0 {
                        self.enter(interp, id)?;
                    }
                    let converted = interp.call(default, vec![other.clone()], Vec::new())?;
                    self.encode(interp, &converted, out, level, nested)?;
                    if id != 0 {
                        self.stack.pop();
                    }
                    return Ok(());
                }
                if nested {
                    // CPython attaches "when serializing ..." notes to the error.
                    return unsupported("unserializable nested JSON value");
                }
                let type_name = match other {
                    Value::Obj(o) if matches!(&**o, Obj::Path(_)) => "PosixPath".to_string(),
                    _ => other.type_name().rsplit('.').next().unwrap_or("object").to_string(),
                };
                return Err(interp.exc(ExcKind::TypeError, format!("Object of type {type_name} is not JSON serializable")));
            }
        }
        Ok(())
    }

    fn sequence(&mut self, interp: &mut Interp, id: usize, items: &[Value], out: &mut String, level: usize) -> R<()> {
        if items.is_empty() {
            out.push_str("[]");
            return Ok(());
        }
        self.enter(interp, id)?;
        out.push('[');
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                out.push_str(&self.opts.item_sep);
            }
            self.newline(out, level + 1);
            self.encode(interp, item, out, level + 1, true)?;
        }
        self.newline(out, level);
        out.push(']');
        self.stack.pop();
        Ok(())
    }
}

pub fn dumps_value(interp: &mut Interp, value: &Value, opts: &Options) -> R<String> {
    let mut out = String::new();
    let mut enc = Encoder { opts, stack: Vec::new() };
    enc.encode(interp, value, &mut out, 0, false)?;
    Ok(out)
}

pub fn dumps(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > 1 {
        return unsupported("extra positional arguments for json.dumps");
    }
    let obj = args.into_iter().next().or_else(|| take_kw(&mut kw, "obj"));
    let opts = options(interp, &mut kw)?;
    no_kw(&kw, "dumps")?;
    let Some(obj) = obj else {
        return Err(interp.exc_inexact(ExcKind::TypeError, "dumps() missing 1 required positional argument: 'obj'"));
    };
    Ok(Value::string(dumps_value(interp, &obj, &opts)?))
}

pub fn dump(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > 2 {
        return unsupported("extra positional arguments for json.dump");
    }
    let mut args = args.into_iter();
    let obj = args.next().or_else(|| take_kw(&mut kw, "obj"));
    let fp = args.next().or_else(|| take_kw(&mut kw, "fp"));
    let opts = options(interp, &mut kw)?;
    no_kw(&kw, "dump")?;
    let (Some(obj), Some(fp)) = (obj, fp) else {
        return Err(interp.exc_inexact(ExcKind::TypeError, "dump() missing required argument"));
    };
    let text = dumps_value(interp, &obj, &opts)?;
    super::builtins::call_method(interp, fp, "write", vec![Value::string(text)], Vec::new())?;
    Ok(Value::None)
}

pub fn load(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > 1 {
        return unsupported("extra positional arguments for json.load");
    }
    let fp = args.into_iter().next().or_else(|| take_kw(&mut kw, "fp"));
    let Some(fp) = fp else {
        return Err(interp.exc_inexact(ExcKind::TypeError, "load() missing 1 required positional argument: 'fp'"));
    };
    let text = super::builtins::call_method(interp, fp, "read", Vec::new(), Vec::new())?;
    loads(interp, vec![text], kw)
}
