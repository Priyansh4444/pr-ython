//! Quoting and query strings of `urllib.parse`. Splitting addresses is in `urlsplit`.

use super::builtins::{Kw, decode_bytes, length, no_kw, take_kw};
use super::html::without_method;
use super::interp::{Ex, Interp, R, unsupported};
use super::strings::encode;
use super::value::{ExcKind, Key, Map, Value};
use std::fmt::Write;

/// The arguments of a Python function with the parameters `names`.
fn parameters<const N: usize>(function: &str, names: [&str; N], args: Vec<Value>, mut kw: Kw) -> R<[Option<Value>; N]> {
    if args.len() > N {
        return unsupported(format!("{function}() with {} arguments", args.len()));
    }
    let mut args = args.into_iter();
    let found = names.map(|name| args.next().or_else(|| take_kw(&mut kw, name)));
    no_kw(&kw, function)?;
    Ok(found)
}

fn given(value: Option<Value>) -> Option<Value> {
    value.filter(|value| !matches!(value, Value::None))
}

/// The `safe`, `encoding` and `errors` arguments.
struct Quoting {
    safe: Value,
    encoding: Option<Value>,
    errors: Option<Value>,
    plus: bool,
}

/// The `file:` address of an absolute path.
pub fn file_url(path: &str) -> R<Value> {
    let quoting = Quoting { safe: Value::str("/"), encoding: None, errors: None, plus: false };
    let Value::Str(path) = quoting.bytes(path.as_bytes())? else { return unsupported("quoting") };
    Ok(Value::string(format!("file://{path}")))
}

impl Quoting {
    fn quote(&self, value: &Value) -> R<Value> {
        match value {
            Value::Str(text) if text.is_empty() => Ok(value.clone()),
            Value::Str(text) => {
                if !matches!(self.errors, None | Some(Value::Str(_))) {
                    return unsupported("errors that is no string");
                }
                let Value::Bytes(data) = encode(text, self.encoding.clone(), "encode")? else {
                    return unsupported("quoting");
                };
                self.bytes(&data)
            }
            _ if self.encoding.is_some() => Err(Interp::type_error("quote() doesn't support 'encoding' for bytes")),
            _ if self.errors.is_some() => Err(Interp::type_error("quote() doesn't support 'errors' for bytes")),
            Value::Bytes(data) => self.bytes(data),
            Value::Obj(_) | Value::Instance(_) => unsupported("quoting this object"),
            _ => Err(Interp::type_error("quote_from_bytes() expected bytes")),
        }
    }

    fn bytes(&self, data: &[u8]) -> R<Value> {
        if data.is_empty() {
            return Ok(Value::str(""));
        }
        let safe = match &self.safe {
            Value::Str(safe) => safe.as_bytes(),
            Value::Bytes(safe) => safe,
            _ => return unsupported("safe that is no string"),
        };
        let mut out = String::with_capacity(data.len());
        for byte in data {
            if byte.is_ascii_alphanumeric()
                || b"_.-~".contains(byte)
                || (byte.is_ascii() && safe.contains(byte) && !(self.plus && *byte == b' '))
            {
                out.push(char::from(*byte));
            } else if self.plus && *byte == b' ' {
                out.push('+');
            } else {
                write!(out, "%{byte:02X}").map_err(|_| Ex::Unsupported("formatting".into()))?;
            }
        }
        Ok(Value::string(out))
    }

    /// A key or value of `urlencode()`, which turns all but bytes into strings.
    fn part(&self, interp: &mut Interp, value: &Value) -> R<String> {
        let quoted = match value {
            Value::Bytes(_) => Self { safe: self.safe.clone(), encoding: None, errors: None, ..*self }.quote(value),
            Value::Str(_) => self.quote(value),
            _ => self.quote(&Value::string(interp.str_value(value)?)),
        };
        match quoted? {
            Value::Str(text) => Ok(text.to_string()),
            _ => unsupported("quoting"),
        }
    }
}

fn urlencode(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    let [query, doseq, safe, encoding, errors, quote_via] =
        parameters("urlencode", ["query", "doseq", "safe", "encoding", "errors", "quote_via"], args, kw)?;
    let plus = match quote_via {
        None | Some(Value::Builtin(&"urllib.parse.quote_plus")) => true,
        Some(Value::Builtin(&"urllib.parse.quote")) => false,
        _ => return unsupported("quote_via"),
    };
    let safe = safe.unwrap_or_else(|| Value::str(""));
    if !matches!(safe, Value::Str(_) | Value::Bytes(_)) {
        return unsupported("safe that is no string");
    }
    let quoting = Quoting { safe, encoding: given(encoding), errors: given(errors), plus };
    let pairs = match &query {
        Some(Value::Dict(dict)) => {
            dict.borrow().map.iter().map(|(key, value)| (key.0.clone(), value.clone())).collect::<Vec<_>>()
        }
        Some(Value::List(_) | Value::Tuple(_)) => {
            let items = query.as_ref().map_or_else(|| Ok(Vec::new()), |query| interp.collect_values(query))?;
            if items.first().is_some_and(|item| !matches!(item, Value::Tuple(_))) {
                return unsupported("a query that is no mapping or sequence of pairs");
            }
            let pair = |item: &Value| match item {
                Value::Tuple(pair) => match &**pair {
                    [key, value] => Ok((key.clone(), value.clone())),
                    _ => unsupported("a query item that is no pair"),
                },
                _ => unsupported("a query item that is no pair"),
            };
            items.iter().map(pair).collect::<R<_>>()?
        }
        _ => return unsupported("a query that is no mapping or sequence of pairs"),
    };
    let doseq = doseq.map_or(Ok(false), |value| interp.truthy(&value))?;
    let mut out = Vec::new();
    for (key, value) in pairs {
        let key = quoting.part(interp, &key)?;
        let several = doseq
            && !matches!(value, Value::Str(_) | Value::Bytes(_))
            && match length(interp, &value) {
                Ok(_) => true,
                Err(Ex::Py(error)) if error.kind == ExcKind::TypeError => false,
                Err(error) => return Err(error),
            };
        let values = if several { interp.collect_values(&value)? } else { vec![value] };
        for value in values {
            out.push(format!("{key}={}", quoting.part(interp, &value)?));
        }
    }
    Ok(Value::string(out.join("&")))
}

pub fn unquote_to_bytes(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut rest = data;
    while let Some((byte, after)) = rest.split_first() {
        let digit = |byte: u8| char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok());
        rest = after;
        if *byte == b'%'
            && let Some(([high, low], after)) = after.split_first_chunk()
            && let (Some(high), Some(low)) = (digit(*high), digit(*low))
        {
            out.push(high << 4 | low);
            rest = after;
        } else {
            out.push(*byte);
        }
    }
    out
}

/// The `encoding` and `errors` arguments, `None` where they are left out.
struct Unquoting {
    encoding: Option<Value>,
    errors: Option<Value>,
}

impl Unquoting {
    fn decode(&self, data: &[u8]) -> R<Value> {
        let errors = self.errors.clone().unwrap_or_else(|| Value::str("replace"));
        decode_bytes(&unquote_to_bytes(data), self.encoding.clone(), Some(errors), "decode")
    }

    fn unquote(&self, text: &str) -> R<String> {
        if !text.contains('%') {
            return Ok(text.to_owned());
        }
        let defaults = Self { encoding: given(self.encoding.clone()), errors: given(self.errors.clone()) };
        let mut out = String::with_capacity(text.len());
        for run in text.as_bytes().chunk_by(|a, b| a.is_ascii() == b.is_ascii()) {
            if run.is_ascii() {
                let Value::Str(part) = defaults.decode(run)? else { return unsupported("unquoting") };
                out.push_str(&part);
            } else {
                out.push_str(std::str::from_utf8(run).map_err(|_| Ex::Unsupported("unquoting".into()))?);
            }
        }
        Ok(out)
    }

    fn plus(&self, text: &str) -> R<Value> {
        self.unquote(&text.replace('+', " ")).map(Value::string)
    }
}

/// `parse_qsl()`; nothing for a query without fields.
fn fields(interp: &mut Interp, function: &str, args: Vec<Value>, kw: Kw) -> R<Vec<(Value, Value)>> {
    let names = ["qs", "keep_blank_values", "strict_parsing", "encoding", "errors", "max_num_fields", "separator"];
    let [query, blank, strict, encoding, errors, limit, separator] = parameters(function, names, args, kw)?;
    let separator = match &separator {
        None => "&",
        Some(Value::Str(separator)) if !separator.is_empty() => separator,
        Some(Value::Bytes(separator)) if !separator.is_empty() => return unsupported("a separator of bytes"),
        Some(Value::Instance(_)) => return unsupported("a separator of this type"),
        Some(_) => return Err(Interp::exc(ExcKind::ValueError, "Separator must be of type string or bytes.")),
    };
    let query = match query {
        Some(Value::None) => return Ok(Vec::new()),
        Some(Value::Str(query)) => query,
        _ => return unsupported("a query that is no string"),
    };
    if query.is_empty() {
        return Ok(Vec::new());
    }
    match given(limit) {
        None => {}
        Some(Value::Int(limit)) => {
            let count = query.matches(separator).count().saturating_add(1);
            if !usize::try_from(limit).is_ok_and(|limit| limit >= count) {
                return Err(Interp::exc(ExcKind::ValueError, "Max number of fields exceeded"));
            }
        }
        Some(_) => return unsupported("max_num_fields that is no integer"),
    }
    let unquoting = Unquoting { encoding, errors };
    let mut out = Vec::new();
    for field in query.split(separator) {
        let strict = match &strict {
            Some(strict) => interp.truthy(strict)?,
            None => false,
        };
        if field.is_empty() && !strict {
            continue;
        }
        let (name, value) = match field.split_once('=') {
            Some(parts) => parts,
            None if strict => {
                let message = format!("bad query field: {}", Value::str(field).repr_string());
                return Err(Interp::exc(ExcKind::ValueError, message));
            }
            None => (field, ""),
        };
        let keep = !value.is_empty()
            || match &blank {
                Some(blank) => interp.truthy(blank)?,
                None => false,
            };
        if keep {
            out.push((unquoting.plus(name)?, unquoting.plus(value)?));
        }
    }
    Ok(out)
}

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    if super::urlsplit::is_split_function(name) {
        return super::urlsplit::function(interp, name, args, kw);
    }
    match name {
        "quote" | "quote_plus" => {
            let [value, safe, encoding, errors] = parameters(name, ["string", "safe", "encoding", "errors"], args, kw)?;
            let Some(value) = value else { return unsupported(format!("{name}() without a string")) };
            let plus = name == "quote_plus";
            let safe = safe.unwrap_or_else(|| Value::str(if plus { "" } else { "/" }));
            Quoting { safe, encoding: given(encoding), errors: given(errors), plus }.quote(&value)
        }
        "unquote" | "unquote_plus" => {
            let [value, encoding, errors] = parameters(name, ["string", "encoding", "errors"], args, kw)?;
            let Some(value) = value else { return unsupported(format!("{name}() without a string")) };
            let unquoting = Unquoting { encoding, errors };
            match &value {
                Value::Str(text) if name == "unquote_plus" => unquoting.plus(text),
                Value::Str(text) if text.contains('%') => unquoting.unquote(text).map(Value::string),
                Value::Str(_) => Ok(value),
                Value::Bytes(data) if name == "unquote" => unquoting.decode(data),
                _ if name == "unquote_plus" => without_method(&value, "replace"),
                _ if interp.contains(&value, &Value::str("%"))? => unsupported("unquoting this object"),
                _ => without_method(&value, "split"),
            }
        }
        "unquote_to_bytes" => {
            let [value] = parameters(name, ["string"], args, kw)?;
            match &value {
                Some(Value::Str(text)) => Ok(Value::Bytes(unquote_to_bytes(text.as_bytes()).into())),
                Some(Value::Bytes(data)) => Ok(Value::Bytes(unquote_to_bytes(data).into())),
                _ => unsupported("unquoting this object"),
            }
        }
        "urlencode" => urlencode(interp, args, kw),
        "parse_qsl" => {
            let fields = fields(interp, name, args, kw)?;
            Ok(Value::list(fields.into_iter().map(|(name, value)| Value::tuple(vec![name, value])).collect()))
        }
        "parse_qs" => {
            let mut out = Map::default();
            for (name, value) in fields(interp, name, args, kw)? {
                let name = Key(name);
                if let Some(Value::List(values)) = out.get(&name) {
                    values.borrow_mut().push(value);
                } else {
                    out.insert(name, Value::list(vec![value]));
                }
            }
            Ok(Value::dict(out))
        }
        _ => unsupported(format!("urllib.parse.{name}")),
    }
}
