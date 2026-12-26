//! Splitting and joining of `urllib.parse`: `urlsplit`, `urlparse`, `urljoin` and the result tuples.
//!
//! The rules follow `Lib/urllib/parse.py` of `CPython` 3.15, including the WHATWG stripping of
//! leading controls, the NFKC netloc check and the bracketed-host check.

use super::attrs::{AttrMap, intern};
use super::builtins::{Kw, decode_bytes, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::named::{Fields, Layout};
use super::objects::Obj;
use super::shared::Shared;
use super::strings::encode;
use super::value::{ClassObj, ExcKind, Value, is_hashable};
use std::rc::Rc;
use unicode_normalization::UnicodeNormalization;

/// Attribute names of parse results that other values do not have.
#[rustfmt::skip]
pub const ATTRS: &[&str] = &[
    "_keep_empty", "fragment", "geturl", "hostname", "netloc", "params", "password", "port", "query",
    "scheme", "username",
];

const USES_RELATIVE: &[&str] = &[
    "", "ftp", "http", "gopher", "nntp", "imap", "wais", "file", "https", "shttp", "mms", "prospero", "rtsp", "rtsps",
    "rtspu", "sftp", "svn", "svn+ssh", "ws", "wss",
];
const USES_NETLOC: &[&str] = &[
    "",
    "ftp",
    "http",
    "gopher",
    "nntp",
    "telnet",
    "imap",
    "wais",
    "file",
    "mms",
    "https",
    "shttp",
    "snews",
    "prospero",
    "rtsp",
    "rtsps",
    "rtspu",
    "rsync",
    "svn",
    "svn+ssh",
    "sftp",
    "nfs",
    "git",
    "git+ssh",
    "ws",
    "wss",
    "itms-services",
];
const USES_PARAMS: &[&str] = &[
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu", "sip", "sips", "mms",
    "sftp", "tel",
];
const NON_HIERARCHICAL: &[&str] =
    &["gopher", "hdl", "mailto", "news", "telnet", "wais", "imap", "snews", "sip", "sips"];
const USES_QUERY: &[&str] =
    &["", "http", "wais", "imap", "https", "shttp", "mms", "gopher", "rtsp", "rtsps", "rtspu", "sip", "sips"];
const USES_FRAGMENT: &[&str] =
    &["", "ftp", "hdl", "http", "gopher", "news", "nntp", "wais", "https", "shttp", "snews", "file", "prospero"];
const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";
const WHATWG_C0: &str = "\u{0}\u{1}\u{2}\u{3}\u{4}\u{5}\u{6}\u{7}\u{8}\t\n\u{b}\u{c}\r\u{e}\u{f}\u{10}\u{11}\u{12}\u{13}\u{14}\u{15}\u{16}\u{17}\u{18}\u{19}\u{1a}\u{1b}\u{1c}\u{1d}\u{1e}\u{1f} ";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Split,
    Parse,
    Defrag,
}

#[derive(Clone, Copy)]
struct ClassId {
    kind: Kind,
    bytes: bool,
}

fn class_id(class: &ClassObj) -> Option<ClassId> {
    if class.module == "urllib.parse" {
        let found = match &*class.name {
            "SplitResult" => Some(ClassId { kind: Kind::Split, bytes: false }),
            "SplitResultBytes" => Some(ClassId { kind: Kind::Split, bytes: true }),
            "ParseResult" => Some(ClassId { kind: Kind::Parse, bytes: false }),
            "ParseResultBytes" => Some(ClassId { kind: Kind::Parse, bytes: true }),
            "DefragResult" => Some(ClassId { kind: Kind::Defrag, bytes: false }),
            "DefragResultBytes" => Some(ClassId { kind: Kind::Defrag, bytes: true }),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    class.mro.iter().find_map(|base| class_id(base))
}

const fn fields_of(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Split => &["scheme", "netloc", "path", "query", "fragment"],
        Kind::Parse => &["scheme", "netloc", "path", "params", "query", "fragment"],
        Kind::Defrag => &["url", "fragment"],
    }
}

const fn short_name(id: ClassId) -> &'static str {
    match (id.kind, id.bytes) {
        (Kind::Split, false) => "SplitResult",
        (Kind::Split, true) => "SplitResultBytes",
        (Kind::Parse, false) => "ParseResult",
        (Kind::Parse, true) => "ParseResultBytes",
        (Kind::Defrag, false) => "DefragResult",
        (Kind::Defrag, true) => "DefragResultBytes",
    }
}

fn result_class(id: ClassId) -> Rc<ClassObj> {
    thread_local!(static KNOWN: std::cell::RefCell<Vec<Rc<ClassObj>>> = const { std::cell::RefCell::new(Vec::new()) });
    KNOWN.with_borrow_mut(|known| {
        let name = short_name(id);
        if let Some(class) = known.iter().find(|class| &*class.name == name) {
            return class.clone();
        }
        let fields = fields_of(id.kind);
        let mut dict = AttrMap::default();
        for (index, field) in fields.iter().enumerate() {
            dict.insert(&intern(field), Value::Obj(Rc::new(Obj::Field(index))));
        }
        let names = fields.iter().map(|field| intern(field)).collect::<Vec<_>>();
        dict.insert(&intern("_fields"), Value::tuple(names.iter().cloned().map(Value::Str).collect()));
        dict.insert(&intern("_replace"), Value::Builtin(&"namedtuple._replace"));
        dict.insert(&intern("_asdict"), Value::Builtin(&"namedtuple._asdict"));
        dict.insert(&intern("__replace__"), Value::Builtin(&"namedtuple._replace"));
        dict.insert(&intern("geturl"), Value::Builtin(&"urllib.parse.geturl"));
        dict.insert(&intern("__copy__"), Value::Builtin(&"urllib.parse.__copy__"));
        dict.insert(&intern("__deepcopy__"), Value::Builtin(&"urllib.parse.__deepcopy__"));
        if id.bytes {
            dict.insert(&intern("decode"), Value::Builtin(&"urllib.parse.decode"));
        } else {
            dict.insert(&intern("encode"), Value::Builtin(&"urllib.parse.encode"));
        }
        let layout = Layout::Tuple(Rc::new(Fields { names, defaults: Vec::new(), maker: Some(intern(name)) }));
        let class = Rc::new(ClassObj::new(intern(name), "urllib.parse", Some(intern(name)), Vec::new(), dict, layout));
        known.push(class.clone());
        class
    })
}

pub fn split_class() -> Rc<ClassObj> {
    result_class(ClassId { kind: Kind::Split, bytes: false })
}
pub fn split_bytes_class() -> Rc<ClassObj> {
    result_class(ClassId { kind: Kind::Split, bytes: true })
}
pub fn parse_class() -> Rc<ClassObj> {
    result_class(ClassId { kind: Kind::Parse, bytes: false })
}
pub fn parse_bytes_class() -> Rc<ClassObj> {
    result_class(ClassId { kind: Kind::Parse, bytes: true })
}
pub fn defrag_class() -> Rc<ClassObj> {
    result_class(ClassId { kind: Kind::Defrag, bytes: false })
}
pub fn defrag_bytes_class() -> Rc<ClassObj> {
    result_class(ClassId { kind: Kind::Defrag, bytes: true })
}

fn scheme_list(key: &'static str, names: &[&str]) -> Value {
    thread_local!(static LISTS: std::cell::RefCell<Vec<(&'static str, Value)>> = const { std::cell::RefCell::new(Vec::new()) });
    LISTS.with_borrow_mut(|known| {
        if let Some((_, value)) = known.iter().find(|(held, _)| *held == key) {
            return value.clone();
        }
        let value = Value::list(names.iter().map(|name| Value::str(name)).collect());
        known.push((key, value.clone()));
        value
    })
}

pub fn module_attr(name: &str) -> Value {
    match name {
        "SplitResult" => Value::Class(split_class()),
        "SplitResultBytes" => Value::Class(split_bytes_class()),
        "ParseResult" => Value::Class(parse_class()),
        "ParseResultBytes" => Value::Class(parse_bytes_class()),
        "DefragResult" => Value::Class(defrag_class()),
        "DefragResultBytes" => Value::Class(defrag_bytes_class()),
        "uses_relative" => scheme_list("uses_relative", USES_RELATIVE),
        "uses_netloc" => scheme_list("uses_netloc", USES_NETLOC),
        "uses_params" => scheme_list("uses_params", USES_PARAMS),
        "non_hierarchical" => scheme_list("non_hierarchical", NON_HIERARCHICAL),
        "uses_query" => scheme_list("uses_query", USES_QUERY),
        "uses_fragment" => scheme_list("uses_fragment", USES_FRAGMENT),
        "scheme_chars" => Value::str(SCHEME_CHARS),
        _ => Value::None,
    }
}

fn result_value(id: ClassId, items: Vec<Value>, keep_empty: Option<Value>) -> Value {
    let class = result_class(id);
    let mut hidden = Vec::new();
    if let Some(flag) = keep_empty {
        hidden.push(flag);
    }
    hidden.push(Value::Class(class));
    Value::Tuple(Shared::with_hidden(items, hidden))
}

fn keep_empty_of(value: &Value) -> Option<Value> {
    let Value::Tuple(items) = value else { return None };
    items.hidden().iter().find(|item| !matches!(item, Value::Class(_))).cloned()
}

fn text_value(text: String, bytes: bool) -> R<Value> {
    if bytes { encode_ascii(&text) } else { Ok(Value::string(text)) }
}

fn encode_ascii(text: &str) -> R<Value> {
    if text.is_ascii() {
        return Ok(Value::Bytes(Shared::from(text.as_bytes())));
    }
    encode_text(text, "ascii")
}

fn encode_text(text: &str, encoding: &str) -> R<Value> {
    match encode(text, Some(Value::str(encoding)), "encode") {
        Ok(value) => Ok(value),
        Err(Ex::Unsupported(_)) if matches!(encoding, "ascii" | "us-ascii") && !text.is_ascii() => {
            unsupported("encoding non-ASCII text as ASCII")
        }
        Err(error) => Err(error),
    }
}

fn decode_ascii(data: &[u8]) -> R<String> {
    if let Ok(text) = std::str::from_utf8(data)
        && text.is_ascii()
    {
        return Ok(text.to_owned());
    }
    let position = data.iter().position(|byte| *byte >= 0x80).unwrap_or(0);
    let byte = data.get(position).copied().unwrap_or(0);
    Err(Interp::exact(
        ExcKind::UnicodeDecodeError,
        format!("'ascii' codec can't decode byte 0x{byte:02x} in position {position}: ordinal not in range(128)"),
    ))
}

fn value_error(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::ValueError, message)
}

fn type_error(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::TypeError, message)
}

fn missing_attr(value: &Value, name: &str) -> Ex {
    Interp::exc(ExcKind::AttributeError, format!("'{}' object has no attribute '{name}'", value.type_name()))
}

fn slice(text: &str, start: usize, end: usize) -> R<&str> {
    text.get(start..end).ok_or_else(|| Ex::Unsupported("url slice".into()))
}

fn find_from(text: &str, needle: char, start: usize) -> Option<usize> {
    text.get(start..).and_then(|rest| rest.find(needle).map(|at| start.saturating_add(at)))
}

fn strip_url(url: &str) -> String {
    url.trim_start_matches(|c| WHATWG_C0.contains(c)).replace(['\t', '\r', '\n'], "")
}

fn strip_scheme(scheme: &str) -> String {
    scheme.trim_matches(|c| WHATWG_C0.contains(c)).replace(['\t', '\r', '\n'], "")
}

const fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

struct Split {
    scheme: Option<String>,
    netloc: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

fn split_netloc(url: &str, start: usize) -> R<(&str, &str)> {
    let mut delim = url.len();
    for c in ['/', '?', '#'] {
        if let Some(at) = find_from(url, c, start) {
            delim = delim.min(at);
        }
    }
    Ok((slice(url, start, delim)?, slice(url, delim, url.len())?))
}

fn ipv4_ok(text: &str) -> bool {
    let mut parts = text.split('.');
    for _ in 0..4 {
        let Some(octet) = parts.next() else { return false };
        if octet.is_empty() || !octet.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if octet.len() > 3 || (octet != "0" && octet.starts_with('0')) {
            return false;
        }
        let Ok(value) = octet.parse::<u16>() else { return false };
        if value > 255 {
            return false;
        }
    }
    parts.next().is_none()
}

fn parse_hextet(text: &str) -> bool {
    !text.is_empty() && text.len() <= 4 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn ipv6_ok(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let addr = match text.split_once('%') {
        Some((addr, scope)) if !scope.is_empty() && !scope.contains('%') => addr,
        Some(_) => return false,
        None => text,
    };
    if addr.is_empty() || addr.len() > 45 {
        return false;
    }
    let mut parts: Vec<&str> = addr.splitn(10, ':').collect();
    if parts.len() < 3 {
        return false;
    }
    if parts.last().is_some_and(|part| part.contains('.')) {
        let Some(last) = parts.pop() else { return false };
        if !ipv4_ok(last) {
            return false;
        }
        parts.push("0");
        parts.push("0");
    }
    if parts.len() > 9 {
        return false;
    }
    let mut skip = None;
    let last = parts.len().saturating_sub(1);
    for (index, part) in parts.iter().enumerate() {
        if index == 0 || index == last {
            continue;
        }
        if part.is_empty() {
            if skip.is_some() {
                return false;
            }
            skip = Some(index);
        }
    }
    let (hi, lo) = if let Some(index) = skip {
        let mut hi = index;
        let mut lo = parts.len().saturating_sub(index).saturating_sub(1);
        if parts.first().is_some_and(|part| part.is_empty()) {
            hi = hi.saturating_sub(1);
            if hi > 0 {
                return false;
            }
        }
        if parts.last().is_some_and(|part| part.is_empty()) {
            lo = lo.saturating_sub(1);
            if lo > 0 {
                return false;
            }
        }
        if hi.saturating_add(lo) >= 8 {
            return false;
        }
        (hi, lo)
    } else {
        if parts.len() != 8
            || parts.first().is_some_and(|part| part.is_empty())
            || parts.last().is_some_and(|part| part.is_empty())
        {
            return false;
        }
        (8, 0)
    };
    parts.iter().take(hi).all(|part| parse_hextet(part))
        && (lo == 0 || parts.iter().rev().take(lo).all(|part| parse_hextet(part)))
}

fn ipvfuture_ok(hostname: &str) -> bool {
    let mut chars = hostname.chars();
    if !matches!(chars.next(), Some('v' | 'V')) {
        return false;
    }
    let rest: String = chars.collect();
    let Some((hex, tail)) = rest.split_once('.') else { return false };
    !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) && !tail.is_empty()
}

fn check_bracketed_host(hostname: &str) -> R<()> {
    if hostname.starts_with(['v', 'V']) {
        return if ipvfuture_ok(hostname) { Ok(()) } else { Err(value_error("IPvFuture address is invalid")) };
    }
    if ipv4_ok(hostname) {
        return Err(value_error("An IPv4 address cannot be in brackets"));
    }
    if ipv6_ok(hostname) {
        return Ok(());
    }
    Err(value_error(format!("'{hostname}' does not appear to be an IPv4 or IPv6 address")))
}

fn check_bracketed_netloc(netloc: &str) -> R<()> {
    let hostinfo = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    if let Some((before, rest)) = hostinfo.split_once('[') {
        if !before.is_empty() {
            return Err(value_error("Invalid IPv6 URL"));
        }
        let Some((hostname, after)) = rest.split_once(']') else {
            return Err(value_error("Invalid IPv6 URL"));
        };
        if !after.is_empty() && !after.starts_with(':') {
            return Err(value_error("Invalid IPv6 URL"));
        }
        check_bracketed_host(hostname)
    } else {
        let hostname = hostinfo.split_once(':').map_or(hostinfo, |(host, _)| host);
        check_bracketed_host(hostname)
    }
}

fn check_netloc(netloc: Option<&str>) -> R<()> {
    let Some(netloc) = netloc.filter(|netloc| !netloc.is_empty()) else { return Ok(()) };
    if netloc.is_ascii() {
        return Ok(());
    }
    let cleaned: String = netloc.chars().filter(|c| !matches!(c, '@' | ':' | '#' | '?')).collect();
    let normalized: String = cleaned.nfkc().collect();
    if cleaned != normalized && normalized.chars().any(|c| matches!(c, '/' | '?' | '#' | '@' | ':')) {
        return Err(value_error(format!("netloc '{netloc}' contains invalid characters under NFKC normalization")));
    }
    Ok(())
}

fn urlsplit_inner(url: &str, scheme: Option<&str>, allow_fragments: bool) -> R<Split> {
    let mut url = strip_url(url);
    let mut scheme = scheme.map(strip_scheme);
    let mut netloc = None;
    let mut query = None;
    let mut fragment = None;
    if let Some(colon) = url.find(':')
        && colon > 0
        && url.chars().next().is_some_and(|c| c.is_ascii() && c.is_alphabetic())
        && slice(&url, 0, colon)?.chars().all(is_scheme_char)
    {
        scheme = Some(slice(&url, 0, colon)?.to_ascii_lowercase());
        url = slice(&url, colon.saturating_add(1), url.len())?.to_owned();
    }
    if url.starts_with("//") {
        let (host, rest) = split_netloc(&url, 2)?;
        let host = host.to_owned();
        url = rest.to_owned();
        if (host.contains('[') && !host.contains(']')) || (host.contains(']') && !host.contains('[')) {
            return Err(value_error("Invalid IPv6 URL"));
        }
        if host.contains('[') && host.contains(']') {
            check_bracketed_netloc(&host)?;
        }
        netloc = Some(host);
    }
    if allow_fragments && let Some((before, after)) = url.split_once('#') {
        fragment = Some(after.to_owned());
        url = before.to_owned();
    }
    if let Some((before, after)) = url.split_once('?') {
        query = Some(after.to_owned());
        url = before.to_owned();
    }
    check_netloc(netloc.as_deref())?;
    Ok(Split { scheme, netloc, path: url, query, fragment })
}

fn filled_value(value: Option<String>, missing_as_none: bool, bytes: bool) -> R<Value> {
    match value {
        Some(text) => text_value(text, bytes),
        None if missing_as_none => Ok(Value::None),
        None => text_value(String::new(), bytes),
    }
}

fn split_params(path: &str) -> (String, Option<String>) {
    let at =
        if path.contains('/') { path.rfind('/').and_then(|slash| find_from(path, ';', slash)) } else { path.find(';') };
    at.map_or_else(
        || (path.to_owned(), None),
        |at| (path.get(..at).unwrap_or("").to_owned(), Some(path.get(at.saturating_add(1)..).unwrap_or("").to_owned())),
    )
}

fn as_bytes(value: &Value) -> Option<Shared<u8>> {
    match value {
        Value::Bytes(data) => Some(data.clone()),
        other => super::bytearray::bytes_of(other),
    }
}

fn decode_value(interp: &mut Interp, value: &Value) -> R<String> {
    if let Some(data) = as_bytes(value) {
        return decode_ascii(&data);
    }
    let method = interp.get_attr(value, "decode").map_err(|_| missing_attr(value, "decode"))?;
    match interp.call(method, vec![Value::str("ascii"), Value::str("strict")], Vec::new())? {
        Value::Str(text) => Ok(text.to_string()),
        _ => unsupported("decode of a URL argument"),
    }
}

fn hash_args(args: &[&Value]) -> R<()> {
    for value in args {
        if !is_hashable(value) {
            let kind = super::identity::unhashable(value).type_name();
            return Err(type_error(format!("unhashable type: '{kind}'")));
        }
    }
    Ok(())
}

/// Coerce URL arguments the way `_coerce_args` does, then decode a bytes path to text.
fn coerce_args(interp: &mut Interp, args: &[Option<&Value>], strict_str: bool) -> R<(Vec<Option<String>>, bool)> {
    let mut str_input = None;
    for arg in args.iter().copied().flatten() {
        if interp.truthy(arg)? {
            let is_str = matches!(arg, Value::Str(_));
            match str_input {
                None => str_input = Some(is_str),
                Some(seen) if seen != is_str => {
                    return Err(type_error("Cannot mix str and non-str arguments"));
                }
                Some(_) => {}
            }
        }
    }
    if str_input.is_none() {
        for arg in args.iter().copied().flatten() {
            if !matches!(arg, Value::None) {
                str_input = Some(matches!(arg, Value::Str(_)));
                break;
            }
        }
    }
    let bytes = str_input == Some(false);
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        out.push(match arg {
            None | Some(Value::None) => None,
            Some(value) if bytes => {
                if interp.truthy(value)? {
                    Some(decode_value(interp, value)?)
                } else {
                    Some(String::new())
                }
            }
            Some(Value::Str(text)) => Some(text.to_string()),
            Some(value) if !strict_str && !interp.truthy(value)? => Some(String::new()),
            Some(Value::Bytes(_)) => {
                return Err(type_error("a bytes-like object is required, not 'str'"));
            }
            Some(value) => {
                return Err(missing_attr(value, if out.is_empty() { "lstrip" } else { "strip" }));
            }
        });
    }
    Ok((out, bytes))
}

fn take_split_args(
    interp: &mut Interp,
    name: &str,
    args: Vec<Value>,
    mut kw: Kw,
    cached: bool,
) -> R<(Value, Option<Value>, bool, Value)> {
    let mut args = args.into_iter();
    if args.len() > 3 {
        return Err(type_error(format!(
            "{name}() takes from 1 to 3 positional arguments but {} were given",
            args.len()
        )));
    }
    let url = args.next().or_else(|| take_kw(&mut kw, "url"));
    let Some(url) = url else {
        return Err(type_error(format!("{name}() missing 1 required positional argument: 'url'")));
    };
    let scheme = args.next().or_else(|| take_kw(&mut kw, "scheme"));
    let allow = args.next().or_else(|| take_kw(&mut kw, "allow_fragments")).unwrap_or(Value::Bool(true));
    let missing = take_kw(&mut kw, "missing_as_none").unwrap_or(Value::Bool(false));
    if let Some((key, _)) = kw.first() {
        return Err(type_error(format!("{name}() got an unexpected keyword argument '{key}'")));
    }
    if cached {
        let mut hashed = vec![&url, &allow, &missing];
        if let Some(scheme) = &scheme {
            hashed.push(scheme);
        }
        hash_args(&hashed)?;
    }
    let allow = interp.truthy(&allow)?;
    Ok((url, scheme, allow, missing))
}

fn do_urlsplit(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    let (url, scheme, allow, missing) = take_split_args(interp, "urlsplit", args, kw, true)?;
    split_result(interp, &url, scheme.as_ref(), allow, missing, false)
}

fn do_urlparse(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    let (url, scheme, allow, missing) = take_split_args(interp, "urlparse", args, kw, false)?;
    split_result(interp, &url, scheme.as_ref(), allow, missing, true)
}

fn split_result(
    interp: &mut Interp,
    url: &Value,
    scheme: Option<&Value>,
    allow: bool,
    missing: Value,
    parse: bool,
) -> R<Value> {
    let (coerced, bytes) = coerce_args(interp, &[Some(url), scheme], true)?;
    let url_text = coerced.first().cloned().flatten().unwrap_or_default();
    let scheme_text = coerced.get(1).cloned().flatten();
    let split = urlsplit_inner(&url_text, scheme_text.as_deref(), allow)?;
    let missing_as_none = interp.truthy(&missing)?;
    if parse {
        let scheme_name = split.scheme.clone().unwrap_or_default();
        let (path, params) = if USES_PARAMS.contains(&scheme_name.as_str()) && split.path.contains(';') {
            split_params(&split.path)
        } else {
            (split.path, None)
        };
        let items = vec![
            filled_value(split.scheme, missing_as_none, bytes)?,
            filled_value(split.netloc, missing_as_none, bytes)?,
            text_value(path, bytes)?,
            filled_value(params, missing_as_none, bytes)?,
            filled_value(split.query, missing_as_none, bytes)?,
            filled_value(split.fragment, missing_as_none, bytes)?,
        ];
        Ok(result_value(ClassId { kind: Kind::Parse, bytes }, items, Some(missing)))
    } else {
        let items = vec![
            filled_value(split.scheme, missing_as_none, bytes)?,
            filled_value(split.netloc, missing_as_none, bytes)?,
            text_value(split.path, bytes)?,
            filled_value(split.query, missing_as_none, bytes)?,
            filled_value(split.fragment, missing_as_none, bytes)?,
        ];
        Ok(result_value(ClassId { kind: Kind::Split, bytes }, items, Some(missing)))
    }
}

fn unsplit_text(
    scheme: Option<&str>,
    netloc: Option<&str>,
    mut url: String,
    query: Option<&str>,
    fragment: Option<&str>,
) -> String {
    if let Some(netloc) = netloc {
        if !url.is_empty() && !url.starts_with('/') {
            url.insert(0, '/');
        }
        url = format!("//{netloc}{url}");
    } else if url.starts_with("//") {
        url = format!("//{url}");
    }
    if let Some(scheme) = scheme.filter(|scheme| !scheme.is_empty()) {
        url = format!("{scheme}:{url}");
    }
    if let Some(query) = query {
        url.push('?');
        url.push_str(query);
    }
    if let Some(fragment) = fragment {
        url.push('#');
        url.push_str(fragment);
    }
    url
}

fn keep_flag(interp: &mut Interp, value: &Value) -> R<bool> {
    interp.truthy(value)
}

fn resolve_keep_empty(interp: &mut Interp, components: &Value, keep: Option<Value>) -> R<bool> {
    match keep {
        None => keep_empty_of(components).map_or_else(|| Ok(false), |flag| keep_flag(interp, &flag)),
        Some(value) => {
            let flag = interp.truthy(&value)?;
            if flag {
                let stored = keep_empty_of(components).unwrap_or(Value::Bool(true));
                if !interp.truthy(&stored)? {
                    return Err(value_error(
                        "Cannot distinguish between empty and not defined URI components in the result of parsing URL with missing_as_none=False",
                    ));
                }
            }
            Ok(flag)
        }
    }
}

fn unpack_error(expected: usize, got: usize) -> Ex {
    if got < expected {
        value_error(format!("not enough values to unpack (expected {expected}, got {got})"))
    } else {
        value_error(format!("too many values to unpack (expected {expected}, got {got})"))
    }
}

fn do_unsplit(interp: &mut Interp, args: Vec<Value>, mut kw: Kw, parse: bool) -> R<Value> {
    let name = if parse { "urlunparse" } else { "urlunsplit" };
    let count: usize = if parse { 6 } else { 5 };
    let mut args = args.into_iter();
    if args.len() > 1 {
        return Err(type_error(format!("{name}() takes 1 positional argument but {} were given", args.len())));
    }
    let components = args.next().or_else(|| take_kw(&mut kw, "components"));
    let Some(components) = components else {
        return Err(type_error(format!("{name}() missing 1 required positional argument: 'components'")));
    };
    let keep_arg = take_kw(&mut kw, "keep_empty");
    if let Some((key, _)) = kw.first() {
        return Err(type_error(format!("{name}() got an unexpected keyword argument '{key}'")));
    }
    let items = interp.collect_values(&components)?;
    let expected = count.saturating_add(1usize);
    if items.len() != count {
        return Err(unpack_error(expected, items.len().saturating_add(1)));
    }
    let keep_empty = resolve_keep_empty(interp, &components, keep_arg)?;
    let refs: Vec<Option<&Value>> = items.iter().map(Some).collect();
    let (parts, bytes) = coerce_args(interp, &refs, false)?;
    let mut scheme = parts.first().cloned().flatten();
    let mut netloc = parts.get(1).cloned().flatten();
    let mut path = parts.get(2).cloned().flatten().unwrap_or_default();
    let (mut params, mut query, mut fragment) = if parse {
        (parts.get(3).cloned().flatten(), parts.get(4).cloned().flatten(), parts.get(5).cloned().flatten())
    } else {
        (None, parts.get(3).cloned().flatten(), parts.get(4).cloned().flatten())
    };
    if !keep_empty {
        if netloc.as_deref().is_none_or(str::is_empty) {
            if scheme.as_deref().is_some_and(|scheme| !scheme.is_empty() && USES_NETLOC.contains(&scheme))
                && (path.is_empty() || path.starts_with('/'))
            {
                netloc = Some(String::new());
            } else {
                netloc = None;
            }
        }
        if scheme.as_deref().is_some_and(str::is_empty) {
            scheme = None;
        }
        if params.as_deref().is_some_and(str::is_empty) {
            params = None;
        }
        if query.as_deref().is_some_and(str::is_empty) {
            query = None;
        }
        if fragment.as_deref().is_some_and(str::is_empty) {
            fragment = None;
        }
    }
    if let Some(params) = params {
        path = format!("{path};{params}");
    }
    text_value(unsplit_text(scheme.as_deref(), netloc.as_deref(), path, query.as_deref(), fragment.as_deref()), bytes)
}

fn do_urljoin(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    if args.len() > 3 {
        return Err(type_error(format!(
            "urljoin() takes from 2 to 3 positional arguments but {} were given",
            args.len()
        )));
    }
    let base = args.next().or_else(|| take_kw(&mut kw, "base"));
    let url = args.next().or_else(|| take_kw(&mut kw, "url"));
    let allow = args.next().or_else(|| take_kw(&mut kw, "allow_fragments")).unwrap_or(Value::Bool(true));
    if let Some((key, _)) = kw.first() {
        return Err(type_error(format!("urljoin() got an unexpected keyword argument '{key}'")));
    }
    let Some(base) = base else {
        return Err(type_error("urljoin() missing 1 required positional argument: 'base'"));
    };
    let Some(url) = url else {
        return Err(type_error("urljoin() missing 1 required positional argument: 'url'"));
    };
    if !interp.truthy(&base)? {
        return Ok(url);
    }
    if !interp.truthy(&url)? {
        return Ok(base);
    }
    let allow = interp.truthy(&allow)?;
    let (coerced, bytes) = coerce_args(interp, &[Some(&base), Some(&url)], true)?;
    let base_text = coerced.first().cloned().flatten().unwrap_or_default();
    let url_text = coerced.get(1).cloned().flatten().unwrap_or_default();
    let base_split = urlsplit_inner(&base_text, None, allow)?;
    let split = urlsplit_inner(&url_text, None, allow)?;
    let scheme = split.scheme.as_deref().or(base_split.scheme.as_deref());
    if scheme != base_split.scheme.as_deref()
        || scheme.is_some_and(|scheme| !scheme.is_empty() && !USES_RELATIVE.contains(&scheme))
    {
        return text_value(url_text, bytes);
    }
    let mut netloc = split.netloc.as_deref();
    if scheme.is_none_or(|scheme| scheme.is_empty() || USES_NETLOC.contains(&scheme)) {
        if netloc.is_some_and(|netloc| !netloc.is_empty()) {
            return text_value(
                unsplit_text(scheme, netloc, split.path, split.query.as_deref(), split.fragment.as_deref()),
                bytes,
            );
        }
        netloc = base_split.netloc.as_deref();
    }
    if split.path.is_empty() {
        let query = split.query.as_deref().or(base_split.query.as_deref());
        let fragment = if split.query.is_none() {
            split.fragment.as_deref().or(base_split.fragment.as_deref())
        } else {
            split.fragment.as_deref()
        };
        return text_value(unsplit_text(scheme, netloc, base_split.path, query, fragment), bytes);
    }
    let path = join_path(&base_split.path, &split.path);
    text_value(unsplit_text(scheme, netloc, path, split.query.as_deref(), split.fragment.as_deref()), bytes)
}

fn join_path(base: &str, path: &str) -> String {
    let mut base_parts: Vec<&str> = base.split('/').collect();
    if base_parts.last().is_some_and(|part| !part.is_empty()) {
        base_parts.pop();
    }
    let segments: Vec<&str> = if path.starts_with('/') {
        path.split('/').collect()
    } else {
        let mut all = base_parts;
        all.extend(path.split('/'));
        if all.len() > 2 {
            let last = all.len().saturating_sub(1);
            all.into_iter()
                .enumerate()
                .filter(|(index, part)| *index == 0 || *index == last || !part.is_empty())
                .map(|(_, part)| part)
                .collect()
        } else {
            all
        }
    };
    let last_rel = segments.last().is_some_and(|part| *part == "." || *part == "..");
    let mut resolved: Vec<&str> = Vec::new();
    for seg in &segments {
        if *seg == ".." {
            resolved.pop();
        } else if *seg != "." {
            resolved.push(*seg);
        }
    }
    if last_rel {
        resolved.push("");
    }
    let joined = resolved.join("/");
    if joined.is_empty() { "/".to_owned() } else { joined }
}

fn do_urldefrag(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    if args.len() > 1 {
        return Err(type_error(format!("urldefrag() takes 1 positional argument but {} were given", args.len())));
    }
    let url = args.next().or_else(|| take_kw(&mut kw, "url"));
    let Some(url) = url else {
        return Err(type_error("urldefrag() missing 1 required positional argument: 'url'"));
    };
    let missing = take_kw(&mut kw, "missing_as_none").unwrap_or(Value::Bool(false));
    if let Some((key, _)) = kw.first() {
        return Err(type_error(format!("urldefrag() got an unexpected keyword argument '{key}'")));
    }
    let (coerced, bytes) = coerce_args(interp, &[Some(&url)], true)?;
    let url_text = coerced.first().cloned().flatten().unwrap_or_default();
    let missing_as_none = interp.truthy(&missing)?;
    let (defrag, frag) = if url_text.contains('#') {
        let split = urlsplit_inner(&url_text, None, true)?;
        (
            unsplit_text(split.scheme.as_deref(), split.netloc.as_deref(), split.path, split.query.as_deref(), None),
            split.fragment,
        )
    } else {
        (url_text, None)
    };
    let items = vec![text_value(defrag, bytes)?, filled_value(frag, missing_as_none, bytes)?];
    Ok(result_value(ClassId { kind: Kind::Defrag, bytes }, items, Some(missing)))
}

fn hostinfo(netloc: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(netloc) = netloc else { return (None, None) };
    let hostinfo = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    let (hostname, port) = if let Some((_, rest)) = hostinfo.split_once('[') {
        let (hostname, after) = rest.split_once(']').unwrap_or((rest, ""));
        let port = after.split_once(':').map(|(_, port)| port).filter(|port| !port.is_empty());
        (hostname, port)
    } else {
        match hostinfo.split_once(':') {
            Some((host, port)) => (host, Some(port).filter(|port| !port.is_empty())),
            None => (hostinfo, None),
        }
    };
    (Some(hostname.to_owned()), port.map(str::to_owned))
}

fn userinfo(netloc: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(netloc) = netloc else { return (None, None) };
    match netloc.rsplit_once('@') {
        Some((info, _)) => match info.split_once(':') {
            Some((user, password)) => (Some(user.to_owned()), Some(password.to_owned())),
            None => (Some(info.to_owned()), None),
        },
        None => (None, None),
    }
}

fn netloc_of(items: &Shared<Value>) -> R<Option<String>> {
    match items.get(1) {
        Some(Value::None) | None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text.to_string())),
        Some(Value::Bytes(data)) => Ok(Some(decode_ascii(data)?)),
        Some(_) => unsupported("netloc of a parse result"),
    }
}

fn shown_port(port: &str, bytes: bool) -> Value {
    if bytes { Value::Bytes(Shared::from(port.as_bytes())) } else { Value::str(port) }
}

fn port_number(port: &str, bytes: bool) -> R<Value> {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(value_error(format!(
            "Port could not be cast to integer value as {}",
            shown_port(port, bytes).repr_string()
        )));
    }
    let number = port.parse::<i64>().unwrap_or(i64::MAX);
    if !(0..=65535).contains(&number) {
        return Err(value_error("Port out of range 0-65535"));
    }
    Ok(Value::Int(number))
}

/// Attributes of a parse result that are not named-tuple fields.
pub fn attr(receiver: &Value, class: &Rc<ClassObj>, name: &str) -> R<Option<Value>> {
    let Some(id) = class_id(class) else { return Ok(None) };
    let Value::Tuple(items) = receiver else { return Ok(None) };
    match name {
        "_keep_empty" => match keep_empty_of(receiver) {
            Some(flag) => Ok(Some(flag)),
            None if class.module == "urllib.parse"
                && matches!(
                    &*class.name,
                    "SplitResult"
                        | "SplitResultBytes"
                        | "ParseResult"
                        | "ParseResultBytes"
                        | "DefragResult"
                        | "DefragResultBytes"
                ) =>
            {
                Err(Interp::exc(
                    ExcKind::AttributeError,
                    format!("'urllib.parse.{}' object has no attribute '_keep_empty'", class.name),
                ))
            }
            None => Err(Interp::no_attribute(receiver, name)),
        },
        "username" | "password" | "hostname" | "port" if id.kind != Kind::Defrag => {
            let netloc = netloc_of(items)?;
            match name {
                "username" => Ok(Some(match userinfo(netloc.as_deref()).0 {
                    Some(user) => text_value(user, id.bytes)?,
                    None => Value::None,
                })),
                "password" => Ok(Some(match userinfo(netloc.as_deref()).1 {
                    Some(password) => text_value(password, id.bytes)?,
                    None => Value::None,
                })),
                "hostname" => Ok(Some(match hostinfo(netloc.as_deref()).0.filter(|host| !host.is_empty()) {
                    Some(hostname) => {
                        let (host, zone) = hostname
                            .split_once('%')
                            .map_or((hostname.as_str(), None), |(host, zone)| (host, Some(zone)));
                        let mut lowered = host.to_lowercase();
                        if let Some(zone) = zone {
                            lowered.push('%');
                            lowered.push_str(zone);
                        }
                        text_value(lowered, id.bytes)?
                    }
                    None => Value::None,
                })),
                "port" => match hostinfo(netloc.as_deref()).1 {
                    None => Ok(Some(Value::None)),
                    Some(port) => Ok(Some(port_number(&port, id.bytes)?)),
                },
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

fn geturl(interp: &mut Interp, receiver: &Value) -> R<Value> {
    let Value::Tuple(items) = receiver else { return unsupported("geturl") };
    let Some(class) = items.class() else { return unsupported("geturl") };
    let Some(id) = class_id(class) else { return unsupported("geturl") };
    match id.kind {
        Kind::Defrag => {
            let url = items.first().cloned().unwrap_or(Value::None);
            let fragment = items.get(1).cloned().unwrap_or(Value::None);
            let keep = match keep_empty_of(receiver) {
                Some(flag) => interp.truthy(&flag)?,
                None => false,
            };
            let has_frag = match &fragment {
                Value::None => false,
                Value::Str(text) => !text.is_empty() || keep,
                Value::Bytes(data) => !data.is_empty() || keep,
                other => interp.truthy(other)? || keep,
            };
            if !has_frag {
                return Ok(url);
            }
            let (parts, bytes) = coerce_args(interp, &[Some(&url), Some(&fragment)], false)?;
            let url_text = parts.first().cloned().flatten().unwrap_or_default();
            let frag_text = parts.get(1).cloned().flatten().unwrap_or_default();
            text_value(format!("{url_text}#{frag_text}"), bytes || id.bytes)
        }
        Kind::Split => do_unsplit(interp, vec![receiver.clone()], Vec::new(), false),
        Kind::Parse => do_unsplit(interp, vec![receiver.clone()], Vec::new(), true),
    }
}

fn field_encoding(encoding: Option<&Value>) -> String {
    match encoding {
        Some(Value::Str(name)) => name.to_ascii_lowercase().replace('_', "-"),
        _ => "ascii".into(),
    }
}

fn transcode(receiver: &Value, encoding: Option<&Value>, errors: Option<&Value>, to_bytes: bool) -> R<Value> {
    let Value::Tuple(items) = receiver else { return unsupported("encode") };
    let Some(class) = items.class() else { return unsupported("encode") };
    let Some(id) = class_id(class) else { return unsupported("encode") };
    let encoding_name = field_encoding(encoding);
    let mut out = Vec::new();
    for item in items.iter() {
        out.push(match item {
            Value::None => Value::None,
            Value::Str(text) if to_bytes => encode_text(text, &encoding_name)?,
            Value::Bytes(data) if !to_bytes => {
                if matches!(encoding_name.as_str(), "ascii" | "us-ascii")
                    && matches!(errors, None | Some(Value::Str(_)))
                    && errors.is_none_or(|value| matches!(value, Value::Str(name) if &**name == "strict"))
                {
                    Value::string(decode_ascii(data)?)
                } else {
                    decode_bytes(data, encoding.cloned(), errors.cloned(), "decode")?
                }
            }
            other => other.clone(),
        });
    }
    Ok(result_value(ClassId { kind: id.kind, bytes: to_bytes }, out, keep_empty_of(receiver)))
}

fn method_args(name: &str, args: Vec<Value>, mut kw: Kw) -> R<(Value, Option<Value>, Option<Value>)> {
    let mut args = args.into_iter();
    let Some(receiver) = args.next() else { return unsupported(format!("{name} without a receiver")) };
    if matches!(name, "geturl" | "__copy__" | "__deepcopy__") {
        if name == "__deepcopy__" {
            let _memo = args.next();
        }
        if args.next().is_some() || !kw.is_empty() {
            return unsupported(format!("{name} arguments"));
        }
        return Ok((receiver, None, None));
    }
    let encoding = args.next().or_else(|| take_kw(&mut kw, "encoding"));
    let errors = args.next().or_else(|| take_kw(&mut kw, "errors"));
    if args.next().is_some() {
        return unsupported(format!("{name} arguments"));
    }
    if let Some((key, _)) = kw.first() {
        return Err(type_error(format!("{name}() got an unexpected keyword argument '{key}'")));
    }
    Ok((receiver, encoding, errors))
}

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match name {
        "urlsplit" => do_urlsplit(interp, args, kw),
        "urlparse" => do_urlparse(interp, args, kw),
        "urlunsplit" => do_unsplit(interp, args, kw, false),
        "urlunparse" => do_unsplit(interp, args, kw, true),
        "urljoin" => do_urljoin(interp, args, kw),
        "urldefrag" => do_urldefrag(interp, args, kw),
        "clear_cache" => Ok(Value::None),
        "geturl" => {
            let (receiver, _, _) = method_args(name, args, kw)?;
            geturl(interp, &receiver)
        }
        "__copy__" | "__deepcopy__" => {
            let (receiver, _, _) = method_args(name, args, kw)?;
            Ok(receiver)
        }
        "encode" => {
            let (receiver, encoding, errors) = method_args(name, args, kw)?;
            let encoding = encoding.unwrap_or_else(|| Value::str("ascii"));
            let errors = errors.unwrap_or_else(|| Value::str("strict"));
            transcode(&receiver, Some(&encoding), Some(&errors), true)
        }
        "decode" => {
            let (receiver, encoding, errors) = method_args(name, args, kw)?;
            let encoding = encoding.unwrap_or_else(|| Value::str("ascii"));
            let errors = errors.unwrap_or_else(|| Value::str("strict"));
            transcode(&receiver, Some(&encoding), Some(&errors), false)
        }
        _ => unsupported(format!("urllib.parse.{name}")),
    }
}

pub fn is_split_function(name: &str) -> bool {
    matches!(
        name,
        "urlsplit"
            | "urlparse"
            | "urlunsplit"
            | "urlunparse"
            | "urljoin"
            | "urldefrag"
            | "clear_cache"
            | "geturl"
            | "encode"
            | "decode"
            | "__copy__"
            | "__deepcopy__"
    )
}
