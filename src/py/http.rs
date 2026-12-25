//! `urllib.request` over HTTP and HTTPS, with the errors of `urllib.error`.
//!
//! Requests have the bytes that `CPython` sends. What fails before the server got one, or in a
//! way that is not known here, hands the program to `CPython`. Asking twice for a page is
//! harmless, so only other requests keep the program from going there later.

mod net;

use super::builtins::{Kw, no_kw, take_kw};
use super::extension::{Extension, cast, wrap};
use super::interp::{Ex, Interp, R, unsupported};
use super::library::{self, Frames, Trace};
use super::modules::exact_args;
use super::objects::Obj;
use super::shared::Text;
use super::value::{ExcKind, ExcObj, Key, Map, StrKey, Value};
use net::{Connection, Failure, Server};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// Attribute and method names of these objects.
pub const ATTRS: &[&str] = &[
    "add_header",
    "data",
    "full_url",
    "get_all",
    "get_content_charset",
    "get_content_type",
    "get_full_url",
    "get_header",
    "get_method",
    "getcode",
    "getheader",
    "getheaders",
    "geturl",
    "has_header",
    "hdrs",
    "headers",
    "host",
    "info",
    "isclosed",
    "method",
    "reason",
    "selector",
    "status",
    "type",
    "url",
];

const LONGEST_LINE: u64 = 65_536;
const MOST_HEADERS: usize = 100;
const MOST_REDIRECTIONS: usize = 10;

fn text(value: String) -> Value {
    Value::string(value)
}

fn bytes(data: Vec<u8>) -> Value {
    Value::Bytes(data.into())
}

/// The bytes as the text that has them as its characters.
fn latin(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

// ------------------------------------------------------------------ requests

/// The parts of an address that matter to a request.
#[derive(Debug, Clone)]
struct Address {
    /// All of it but the fragment.
    url: String,
    fragment: Option<String>,
    secure: bool,
    /// The host with its port, as written.
    host: String,
    selector: String,
}

impl Address {
    /// Takes `url` apart, if `CPython` would neither change nor reject any of it.
    fn new(url: &str) -> Option<Self> {
        if !url.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'<') {
            return None;
        }
        let (url, fragment) = url.rsplit_once('#').map_or((url, None), |(url, fragment)| (url, Some(fragment)));
        let (secure, rest) = match url.split_once("://")? {
            ("http", rest) => (false, rest),
            ("https", rest) => (true, rest),
            _ => return None,
        };
        let (host, selector) = rest.split_at_checked(rest.find(['/', '?', '#']).unwrap_or(rest.len()))?;
        let selector = if selector.starts_with('/') { selector.into() } else { format!("/{selector}") };
        let address = Self {
            url: url.into(),
            fragment: fragment.filter(|fragment| !fragment.is_empty()).map(Into::into),
            secure,
            host: host.into(),
            selector,
        };
        address.server().is_some().then_some(address)
    }

    fn full(&self) -> String {
        self.fragment.as_ref().map_or_else(|| self.url.clone(), |fragment| format!("{}#{fragment}", self.url))
    }

    fn server(&self) -> Option<Server<'_>> {
        let (host, port) = if let Some(rest) = self.host.strip_prefix('[') {
            let (host, port) = rest.split_once(']')?;
            host.parse::<std::net::Ipv6Addr>().ok()?;
            (host, if port.is_empty() { None } else { Some(port.strip_prefix(':')?) })
        } else {
            let (host, port) = self.host.split_once(':').map_or((&*self.host, None), |(host, port)| (host, Some(port)));
            let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_');
            if !host.bytes().all(plain) {
                return None;
            }
            (host, port)
        };
        let port = match port {
            None => {
                if self.secure {
                    443
                } else {
                    80
                }
            }
            Some(port) => port.bytes().all(|byte| byte.is_ascii_digit()).then(|| port.parse().ok())??,
        };
        (!host.is_empty()).then_some(Server { secure: self.secure, host, port })
    }

    /// Where a redirection to `target` leads from here.
    fn join(&self, target: &str) -> Option<Self> {
        let target: String = target
            .chars()
            .map(|char| if char.is_ascii_graphic() { char.into() } else { format!("%{:02X}", u32::from(char)) })
            .collect();
        let scheme = if self.secure { "https" } else { "http" };
        let path_at = match target.split_once("://") {
            Some((before, _)) if !before.contains(['/', '?', '#']) => before.len().checked_add(3)?,
            _ => 0,
        };
        let joined = if path_at > 0 {
            // Without a path, it gets one.
            let (start, rest) = target.split_at_checked(path_at)?;
            match rest.find(['/', '?', '#']) {
                None => format!("{target}/"),
                Some(end) if rest.get(end..)?.starts_with('/') => target.clone(),
                Some(end) => format!("{start}{}/{}", rest.get(..end)?, rest.get(end..)?),
            }
        } else if target.starts_with('/') && !target.starts_with("//") {
            format!("{scheme}://{}{target}", self.host)
        } else {
            return None;
        };
        // What `urljoin` would tidy up.
        let untidy =
            joined.contains("/.") || joined.ends_with(['?', '#']) || joined.contains("?#") || joined.contains(';');
        if untidy { None } else { Self::new(&joined) }
    }
}

/// `urllib.request.Request`.
#[derive(Debug)]
struct Request {
    address: Address,
    data: Value,
    /// A dict, whose keys are capitalized.
    headers: Value,
    method: RefCell<Option<Value>>,
}

/// `str.capitalize`, for the names of headers.
fn capitalized(name: &str) -> R<String> {
    if !name.is_ascii() {
        return unsupported("this name of a header");
    }
    let mut name = name.to_ascii_lowercase();
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    Ok(name)
}

/// `str.title`, for the names of headers.
fn titled(name: &str) -> String {
    let mut in_word = false;
    let title = |char: char| {
        let titled = if in_word { char.to_ascii_lowercase() } else { char.to_ascii_uppercase() };
        in_word = char.is_ascii_alphabetic();
        titled
    };
    name.chars().map(title).collect()
}

fn string(value: &Value) -> R<&Text> {
    let Value::Str(value) = value else { return unsupported("an argument that is no string") };
    Ok(value)
}

/// `value` unless it is missing or `None`.
fn given(value: Option<Value>) -> Option<Value> {
    value.filter(|value| !matches!(value, Value::None))
}

/// The arguments of a function with the parameters `names`.
fn arguments<const N: usize>(name: &str, names: [&str; N], args: Vec<Value>, mut kw: Kw) -> R<[Option<Value>; N]> {
    if args.len() > N {
        return unsupported(format!("{name}() with {} arguments", args.len()));
    }
    let mut args = args.into_iter();
    let found = names.map(|name| args.next().or_else(|| take_kw(&mut kw, name)));
    no_kw(&kw, name)?;
    Ok(found)
}

impl Request {
    fn new(url: &str, data: Option<Value>, headers: Option<&Value>, method: Option<Value>) -> R<Self> {
        let Some(address) = Address::new(url) else { return unsupported("this kind of address") };
        let request = Self {
            address,
            data: data.unwrap_or(Value::None),
            headers: Value::dict(Map::default()),
            method: method.into(),
        };
        match headers {
            None => {}
            Some(Value::Dict(headers)) => {
                for (name, value) in &headers.borrow().map {
                    request.add_header(&name.0, value.clone())?;
                }
            }
            Some(_) => return unsupported("headers that are no dict"),
        }
        Ok(request)
    }

    fn add_header(&self, name: &Value, value: Value) -> R<()> {
        let Value::Dict(headers) = &self.headers else { return unsupported("these headers") };
        let name = capitalized(string(name)?)?;
        headers.borrow_mut().map.insert(Key(text(name)), value);
        Ok(())
    }

    fn method(&self) -> Value {
        let default = if matches!(self.data, Value::None) { "GET" } else { "POST" };
        self.method.borrow().clone().unwrap_or_else(|| Value::str(default))
    }

    /// The bytes that ask for it, with the method: what `AbstractHTTPHandler` and
    /// `HTTPConnection` make of it.
    fn message(&self) -> R<(String, Vec<u8>)> {
        let method = string(&self.method())?.to_string();
        if method.is_empty() || !method.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return unsupported("this method of a request");
        }
        let Value::Dict(headers) = &self.headers else { return unsupported("these headers") };
        let headers = headers.borrow();
        let has = |name: &str| headers.map.contains_key(&StrKey(name));
        let mut lines: Vec<(String, String)> = Vec::new();
        let mut set = |name: String, value: String| {
            if let Some(known) = lines.iter_mut().find(|(known, _)| *known == name) {
                known.1 = value;
            } else {
                lines.push((name, value));
            }
        };
        let body: &[u8] = match &self.data {
            Value::None => &[],
            Value::Bytes(data) => {
                if has("Transfer-encoding") {
                    return unsupported("a request in chunks");
                }
                if !has("Content-type") {
                    set("Content-Type".into(), "application/x-www-form-urlencoded".into());
                }
                if !has("Content-length") {
                    set("Content-Length".into(), data.len().to_string());
                }
                data
            }
            _ => return unsupported("sending something else than bytes"),
        };
        if !has("Host") {
            set("Host".into(), self.address.host.clone());
        }
        if !has("User-agent") {
            set("User-Agent".into(), "Python-urllib/3.15".into());
        }
        for (name, value) in &headers.map {
            let value = match value {
                Value::Str(value) => value.to_string(),
                Value::Int(value) => value.to_string(),
                _ => return unsupported("a header that is no string"),
            };
            set(titled(string(&name.0)?), value);
        }
        set("Connection".into(), "close".into());

        let mut out = format!("{method} {} HTTP/1.1\r\n", self.address.selector).into_bytes();
        let has = |name: &str| lines.iter().any(|(known, _)| known.eq_ignore_ascii_case(name));
        if !has("accept-encoding") {
            out.extend(b"Accept-Encoding: identity\r\n");
        }
        let empty = matches!(method.as_str(), "PATCH" | "POST" | "PUT") && !has("content-length");
        if empty && !has("transfer-encoding") {
            out.extend(b"Content-Length: 0\r\n");
        }
        for (name, value) in &lines {
            if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_graphic() && byte != b':') {
                return unsupported("this name of a header");
            }
            out.extend(name.bytes());
            out.extend(b": ");
            for char in value.chars() {
                match u8::try_from(char) {
                    Ok(byte) if !char.is_control() => out.push(byte),
                    _ => return unsupported("this value of a header"),
                }
            }
            out.extend(b"\r\n");
        }
        out.extend(b"\r\n");
        out.extend(body);
        Ok((method, out))
    }
}

impl Extension for Request {
    fn type_name(&self) -> &'static str {
        "urllib.request.Request"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "full_url" => text(self.address.full()),
            "host" => text(self.address.host.clone()),
            "selector" => text(self.address.selector.clone()),
            "type" => Value::str(if self.address.secure { "https" } else { "http" }),
            "data" => self.data.clone(),
            "headers" => self.headers.clone(),
            "method" if self.method.borrow().is_some() => self.method(),
            _ => return Ok(None),
        }))
    }

    fn set_attr(&self, _interp: &mut Interp, name: &str, value: Value) -> R<()> {
        if name != "method" {
            return unsupported(format!("assigning Request.{name}"));
        }
        self.method.replace(Some(value));
        Ok(())
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        match name {
            "add_header" => {
                let [Some(key), Some(value)] = arguments(name, ["key", "val"], args, kw)? else {
                    return unsupported("add_header()");
                };
                self.add_header(&key, value)?;
                Ok(Value::None)
            }
            "get_method" => Ok(self.method()),
            "get_full_url" => Ok(text(self.address.full())),
            "has_header" | "get_header" => {
                let Value::Dict(headers) = &self.headers else { return unsupported("these headers") };
                let [header, default] = arguments(name, ["header_name", "default"], args, kw)?;
                let Some(header) = header else { return unsupported(name) };
                // Sending adds some that are not recorded here.
                match headers.borrow().map.get(&StrKey(string(&header)?)) {
                    Some(_) if name == "has_header" => Ok(Value::Bool(true)),
                    Some(value) => Ok(value.clone()),
                    None if matches!(
                        &**string(&header)?,
                        "Host" | "User-agent" | "Content-type" | "Content-length"
                    ) =>
                    {
                        unsupported("a header that sending adds")
                    }
                    None if name == "has_header" => Ok(Value::Bool(false)),
                    None => Ok(default.unwrap_or(Value::None)),
                }
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }
}

// ------------------------------------------------------------------ headers

/// `http.client.HTTPMessage`.
#[derive(Debug)]
struct Headers(Vec<(String, String)>);

impl Headers {
    /// Reads them up to the empty line that ends them.
    fn read(connection: &mut Connection) -> Result<Self, Failure> {
        let mut headers = Vec::new();
        loop {
            let line = connection.line(LONGEST_LINE)?;
            if matches!(&line[..], b"\r\n" | b"\n" | b"") {
                return Ok(Self(headers));
            }
            let line = latin(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            let header = line.split_once(':').filter(|(name, value)| {
                !name.is_empty()
                    && name.bytes().all(|byte| byte.is_ascii_graphic())
                    && !value.contains(char::is_control)
            });
            let Some((name, value)) = header.filter(|_| headers.len() < MOST_HEADERS) else {
                return Err(Failure::Foreign("these headers of a response"));
            };
            headers.push((name.into(), value.trim_start_matches([' ', '\t']).into()));
        }
    }

    fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        self.0.iter().filter(move |(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| &**value)
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| &**value)
    }

    fn names(&self) -> Value {
        Value::list(self.0.iter().map(|(name, _)| Value::str(name)).collect())
    }

    fn pairs(&self) -> Value {
        Value::list(self.0.iter().map(|(name, value)| Value::pair(Value::str(name), Value::str(value))).collect())
    }

    /// `get_content_charset`, if the header is as simple as it mostly is.
    fn charset(&self) -> R<Option<String>> {
        let Some(kind) = self.get("content-type") else { return Ok(None) };
        let simple = |byte: u8| byte.is_ascii_alphanumeric() || b" /;=-_.+\"".contains(&byte);
        if !kind.bytes().all(simple) {
            return unsupported("this type of content");
        }
        let charset = kind.split(';').skip(1).find_map(|parameter| {
            let (name, value) = parameter.split_once('=')?;
            name.trim().eq_ignore_ascii_case("charset").then(|| value.trim())
        });
        let bare = |value: &str| {
            let quoted = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(value);
            (!quoted.contains('"')).then(|| quoted.to_owned())
        };
        match charset.map(bare) {
            None => Ok(None),
            Some(None) => unsupported("this name of a character set"),
            Some(Some(charset)) => Ok(Some(charset.to_ascii_lowercase())),
        }
    }

    /// `get_content_type`.
    fn kind(&self) -> String {
        let kind = self.get("content-type").and_then(|kind| kind.split(';').next()).unwrap_or("text/plain");
        let kind = kind.trim().to_ascii_lowercase();
        if kind.split('/').count() == 2 { kind } else { "text/plain".into() }
    }
}

impl Extension for Headers {
    fn type_name(&self) -> &'static str {
        "http.client.HTTPMessage"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn is_mapping(&self) -> bool {
        true
    }

    fn len(&self) -> R<usize> {
        Ok(self.0.len())
    }

    fn item(&self, _interp: &mut Interp, index: &Value) -> R<Value> {
        Ok(self.get(string(index)?).map_or(Value::None, Value::str))
    }

    fn holds(&self, item: &Value) -> R<bool> {
        Ok(self.get(string(item)?).is_some())
    }

    fn iterate(&self, interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        interp.iter_value(&self.names())
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        match name {
            "get" | "get_all" => {
                let [header, default] = arguments(name, ["name", "failobj"], args, kw)?;
                let Some(header) = header else { return unsupported(name) };
                let header = string(&header)?;
                let found = if name == "get" {
                    self.get(header).map(Value::str)
                } else {
                    Some(self.all(header).map(Value::str).collect::<Vec<_>>())
                        .filter(|values| !values.is_empty())
                        .map(Value::list)
                };
                Ok(found.or(default).unwrap_or(Value::None))
            }
            "keys" | "values" | "items" | "get_content_type" | "get_content_charset" => {
                no_kw(&kw, name)?;
                let [] = exact_args(&args, name)?;
                Ok(match name {
                    "keys" => self.names(),
                    "values" => Value::list(self.0.iter().map(|(_, value)| Value::str(value)).collect()),
                    "items" => self.pairs(),
                    "get_content_type" => text(self.kind()),
                    _ => self.charset()?.map_or(Value::None, text),
                })
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }
}

// ------------------------------------------------------------------ responses

/// What is still to come of a response.
#[derive(Debug)]
struct Body {
    connection: Connection,
    /// The bytes left of the response, or of the current chunk. Unknown at the end of a chunk
    /// and where the response lasts until the server ends it.
    left: Option<u64>,
    chunked: bool,
}

/// `http.client.HTTPResponse`.
#[derive(Debug)]
struct Response {
    url: String,
    status: u16,
    version: u8,
    reason: String,
    headers: Value,
    /// Nothing once all is read.
    body: RefCell<Option<Body>>,
    closed: Cell<bool>,
}

const CUT_OFF: Failure = Failure::Foreign("a response that ends too early");

impl Body {
    fn exactly(&mut self, count: u64) -> Result<Vec<u8>, Failure> {
        let data = self.connection.read(count)?;
        if u64::try_from(data.len()) == Ok(count) { Ok(data) } else { Err(CUT_OFF) }
    }

    /// The bytes left of the current chunk or the next one, or nothing after the last.
    fn chunk(&mut self) -> Result<Option<u64>, Failure> {
        if let Some(left @ 1..) = self.left {
            return Ok(Some(left));
        }
        if self.left.is_some() {
            self.exactly(2)?;
        }
        let line = latin(&self.connection.line(LONGEST_LINE)?);
        let size = line.split(';').next().unwrap_or_default().trim_end();
        let size = size.bytes().all(|byte| byte.is_ascii_hexdigit()).then(|| u64::from_str_radix(size, 16));
        let Some(Ok(size)) = size else { return Err(CUT_OFF) };
        if size == 0 {
            for _ in 0..MOST_HEADERS {
                if matches!(&self.connection.line(LONGEST_LINE)?[..], b"\r\n" | b"\n" | b"") {
                    return Ok(None);
                }
            }
            return Err(Failure::Foreign("a response with so many trailers"));
        }
        self.left = Some(size);
        Ok(self.left)
    }

    /// Reads up to this many bytes, and tells whether that was the end.
    fn read(&mut self, most: Option<u64>) -> Result<(Vec<u8>, bool), Failure> {
        if self.chunked {
            let (mut out, mut most) = (Vec::new(), most.unwrap_or(u64::MAX));
            while let Some(left) = self.chunk()? {
                let count = left.min(most);
                let data = self.exactly(count)?;
                if out.is_empty() {
                    out = data;
                } else {
                    out.extend(data);
                }
                self.left = Some(left.saturating_sub(count));
                if most <= left {
                    return Ok((out, false));
                }
                most = most.saturating_sub(count);
            }
            return Ok((out, true));
        }
        match (most, self.left) {
            (None, None) => Ok((self.connection.read(u64::MAX)?, true)),
            (None, Some(left)) => Ok((self.exactly(left)?, true)),
            (Some(most), left) => {
                let count = left.map_or(most, |left| left.min(most));
                let data = self.connection.read(count)?;
                let end = self.took(&data, count);
                Ok((data, end))
            }
        }
    }

    /// Counts what was read when `asked` for so many bytes, and tells whether that was the end.
    fn took(&mut self, data: &[u8], asked: u64) -> bool {
        if data.is_empty() && asked > 0 {
            return true;
        }
        let read = u64::try_from(data.len()).unwrap_or(u64::MAX);
        self.left = self.left.map(|left| left.saturating_sub(read));
        self.left == Some(0)
    }

    /// Reads a line, and tells whether that was the end.
    fn line(&mut self) -> Result<(Vec<u8>, bool), Failure> {
        if !self.chunked {
            let most = self.left.unwrap_or(u64::MAX);
            let line = self.connection.line(most)?;
            let end = self.took(&line, most);
            return Ok((line, end));
        }
        let mut out = Vec::new();
        while !out.ends_with(b"\n") {
            let Some(left) = self.chunk()? else { return Ok((out, true)) };
            let part = self.connection.line(left)?;
            if part.is_empty() {
                return Err(CUT_OFF);
            }
            self.took(&part, left);
            out.extend(part);
        }
        Ok((out, false))
    }
}

impl Response {
    /// Reads the answer to a request up to its body.
    fn read(mut connection: Connection, url: String, method: &str) -> Result<Self, Failure> {
        let (status, version, reason, headers) = loop {
            let line = latin(&connection.line(LONGEST_LINE)?);
            if line.is_empty() {
                return Err(Failure::Foreign("a server that leaves without an answer"));
            }
            let (version, rest) = line.split_once(' ').ok_or(Failure::Foreign("this answer"))?;
            let version = match version {
                "HTTP/1.1" => 11,
                "HTTP/1.0" => 10,
                _ => return Err(Failure::Foreign("this version of HTTP")),
            };
            let (status, reason) = rest.trim_start().split_at_checked(3).ok_or(Failure::Foreign("this status"))?;
            let status = status.parse().ok().filter(|status| (100..1000).contains(status));
            let status = status.filter(|_| reason.starts_with([' ', '\r', '\n']));
            let status: u16 = status.ok_or(Failure::Foreign("this status"))?;
            let headers = Headers::read(&mut connection)?;
            if status != 100 {
                break (status, version, reason.trim().to_owned(), headers);
            }
        };
        let chunked = headers.get("transfer-encoding").is_some_and(|coding| coding.eq_ignore_ascii_case("chunked"));
        let length = headers.get("content-length").map(|length| length.trim_matches([' ', '\t']));
        let length = length.filter(|length| !chunked && length.bytes().all(|byte| byte.is_ascii_digit()));
        let empty = matches!(status, 101..200 | 204 | 304);
        let left = if empty { Some(0) } else { length.and_then(|length| length.parse().ok()) };
        let body = (method != "HEAD").then_some(Body { connection, left, chunked });
        let headers = wrap(headers);
        Ok(Self { url, status, version, reason, headers, body: body.into(), closed: Cell::new(false) })
    }

    fn header(&self, name: &str) -> Option<String> {
        let Value::Obj(headers) = &self.headers else { return None };
        cast::<Headers>(headers)?.get(name).map(Into::into)
    }

    /// Reads from the body, and closes the connection at its end.
    fn take(&self, read: impl FnOnce(&mut Body) -> Result<(Vec<u8>, bool), Failure>) -> R<Vec<u8>> {
        let mut body = self.body.borrow_mut();
        let Some(open) = &mut *body else { return Ok(Vec::new()) };
        let (data, end) = read(open).map_err(raised)?;
        if end {
            *body = None;
        }
        Ok(data)
    }
}

impl Extension for Response {
    fn type_name(&self) -> &'static str {
        "http.client.HTTPResponse"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "status" | "code" => Value::Int(self.status.into()),
            "reason" | "msg" => text(self.reason.clone()),
            "headers" => self.headers.clone(),
            "url" => text(self.url.clone()),
            "version" => Value::Int(self.version.into()),
            "closed" => Value::Bool(self.closed.get()),
            _ => return Ok(None),
        }))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        match name {
            "read" => {
                let [most] = arguments(name, ["amt"], args, kw)?;
                let most = match given(most) {
                    None => None,
                    Some(Value::Int(most)) => u64::try_from(most).ok(),
                    Some(_) => return unsupported("reading this much"),
                };
                return self.take(|body| body.read(most)).map(bytes);
            }
            "getheader" => {
                let [header, default] = arguments(name, ["name", "default"], args, kw)?;
                let (Some(header), Value::Obj(headers)) = (header, &self.headers) else { return unsupported(name) };
                let Some(headers) = cast::<Headers>(headers) else { return unsupported(name) };
                let found: Vec<_> = headers.all(string(&header)?).collect();
                return match (found.is_empty(), given(default)) {
                    (false, _) => Ok(text(found.join(", "))),
                    (true, None) => Ok(Value::None),
                    (true, Some(default @ Value::Str(_))) => Ok(default),
                    _ => unsupported("a default that is no string"),
                };
            }
            _ => {}
        }
        no_kw(&kw, name)?;
        if !args.is_empty() {
            return unsupported(format!("{name}() with arguments"));
        }
        Ok(match name {
            "readline" => bytes(self.take(Body::line)?),
            "readlines" => Value::list(interp.collect_values(&Value::Obj(this.clone()))?),
            "getcode" => Value::Int(self.status.into()),
            "geturl" => text(self.url.clone()),
            "info" => self.headers.clone(),
            "isclosed" => Value::Bool(self.body.borrow().is_none()),
            "readable" => Value::Bool(true),
            "getheaders" => match &self.headers {
                Value::Obj(headers) => cast::<Headers>(headers).map_or(Value::None, Headers::pairs),
                _ => return unsupported(name),
            },
            "close" => {
                self.closed.set(true);
                self.body.take();
                Value::None
            }
            _ => return super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        })
    }

    fn iterate(&self, _interp: &mut Interp, this: &Rc<Obj>) -> R<Value> {
        Ok(Value::Obj(this.clone()))
    }

    fn next(&self, _interp: &mut Interp, _this: &Rc<Obj>) -> R<Option<Value>> {
        let line = self.take(Body::line)?;
        Ok((!line.is_empty()).then(|| bytes(line)))
    }

    fn enter(&self) -> R<()> {
        if self.closed.get() { unsupported("entering a closed response") } else { Ok(()) }
    }

    fn leave(&self, _interp: &mut Interp, _failed: bool) -> R<()> {
        self.closed.set(true);
        self.body.take();
        Ok(())
    }
}

// ------------------------------------------------------------------ data in an address

/// `urllib.response.addinfourl` around the data of an address.
#[derive(Debug)]
struct Inline {
    url: Text,
    headers: Value,
    file: Value,
}

impl Inline {
    fn new(interp: &mut Interp, url: &Text) -> R<Self> {
        let parts = url.split_once(':').and_then(|(_, rest)| rest.split_once(','));
        let Some((kind, data)) = parts.filter(|(kind, _)| !kind.contains(char::is_control) && kind.is_ascii()) else {
            return unsupported("this address with data");
        };
        let mut data = super::urls::unquote_to_bytes(data.as_bytes());
        let mut kind = kind;
        if let Some(rest) = kind.strip_suffix(";base64") {
            let end = data.iter().position(|byte| *byte == b'=').unwrap_or(data.len());
            let plain = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/');
            if data.len() % 4 != 0 || !data.get(..end).is_some_and(|data| data.iter().all(plain)) {
                return unsupported("this base64 data in an address");
            }
            data = super::modules::decode_base64(&data, false)?;
            kind = rest;
        }
        let kind = if kind.is_empty() { "text/plain;charset=US-ASCII" } else { kind };
        let headers = vec![
            ("Content-type".to_owned(), kind.trim_start().to_owned()),
            ("Content-length".to_owned(), data.len().to_string()),
        ];
        let file = super::fs::io_function(interp, "BytesIO", vec![bytes(data)], Kw::new())?;
        Ok(Self { url: url.clone(), headers: wrap(Headers(headers)), file })
    }
}

impl Extension for Inline {
    fn type_name(&self) -> &'static str {
        "urllib.response.addinfourl"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "url" => Value::Str(self.url.clone()),
            "headers" => self.headers.clone(),
            "status" | "code" => Value::None,
            _ => return Ok(None),
        }))
    }

    fn method(&self, interp: &mut Interp, _this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        Ok(match name {
            "geturl" => Value::Str(self.url.clone()),
            "info" => self.headers.clone(),
            "getcode" => Value::None,
            "read" | "readline" | "readlines" | "close" => {
                return super::builtins::call_method(interp, self.file.clone(), name, args, kw);
            }
            _ => return unsupported(format!("{name}() of data in an address")),
        })
    }

    fn iterate(&self, interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        interp.iter_value(&self.file)
    }

    fn enter(&self) -> R<()> {
        Ok(())
    }

    fn leave(&self, interp: &mut Interp, _failed: bool) -> R<()> {
        super::builtins::call_method(interp, self.file.clone(), "close", Vec::new(), Kw::new()).map(drop)
    }
}

// ------------------------------------------------------------------ errors

/// The exception of a failed read, or of a connection within its `URLError`.
fn raised(failure: Failure) -> Ex {
    match failure {
        Failure::System(error) => Interp::os_error_bare(&error),
        Failure::Late(message) => Interp::exc(ExcKind::TimeoutError, message),
        Failure::Name(code, message) => {
            let mut error = ExcObj::new(ExcKind::GaiError, vec![Value::Int(code), Value::str(message)], true);
            error.attrs = vec![("errno", Value::Int(code)), ("strerror", Value::str(message))];
            error.message = Some(format!("[Errno {code}] {message}").into());
            Ex::Py(Rc::new(error))
        }
        Failure::Foreign(what) => Ex::Unsupported(what.into()),
    }
}

/// The `URLError` around the exception of a failure, whose traceback has these frames.
fn unreachable(interp: &Interp, failure: Failure, frames: Frames) -> Ex {
    let Ex::Py(cause) = raised(failure) else { return Ex::Unsupported("connecting to this server".into()) };
    cause.context.replace(interp.handled());
    cause.library.set(if frames.is_empty() { Trace::Unknown } else { Trace::Inside(frames) });
    let reason = Value::Exc(cause.clone());
    let mut error = ExcObj::new(ExcKind::UrlError, vec![reason.clone()], true);
    error.message = cause.message.as_ref().map(|message| format!("<urlopen error {message}>").into());
    error.attrs = vec![("reason", reason)];
    error.context.replace(Some(cause));
    Ex::Py(Rc::new(error))
}

/// The `HTTPError` for a response, which stays readable through it.
fn refused(response: Response) -> Ex {
    let (status, reason, url) = (response.status, response.reason.clone(), response.url.clone());
    let headers = response.headers.clone();
    let mut error = ExcObj::new(ExcKind::HttpError, Vec::new(), true);
    error.message = Some(format!("HTTP Error {status}: {reason}").into());
    error.attrs = vec![
        ("code", Value::Int(status.into())),
        ("status", Value::Int(status.into())),
        ("reason", Value::str(&reason)),
        ("msg", text(reason)),
        ("headers", headers.clone()),
        ("hdrs", headers),
        ("url", Value::str(&url)),
        ("filename", text(url)),
        ("fp", wrap(response)),
    ];
    Ex::Py(Rc::new(error))
}

/// A method of the response that an `HTTPError` stands for.
pub fn error_method(interp: &mut Interp, error: &ExcObj, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let Some(Value::Obj(response)) = error.attr("fp") else { return unsupported("an error without a response") };
    super::modules::object_method(interp, &response, name, args, kw)
}

// ------------------------------------------------------------------ opening

/// Fails where the environment sends requests elsewhere, or changes whom to trust.
fn check_environment(interp: &Interp, inline: bool) -> R<()> {
    let Value::Dict(environ) = interp.environ() else { return unsupported("os.environ") };
    let special = |name: &Key| {
        let Value::Str(name) = &name.0 else { return false };
        let proxy = name.to_ascii_lowercase();
        // Nothing is sent for a URL that holds its data, except to a proxy for just those.
        let elsewhere = if inline { proxy == "data_proxy" } else { proxy.ends_with("_proxy") };
        elsewhere || &**name == "SSLKEYLOGFILE" || !inline && &**name == "SSL_CERT_DIR"
    };
    // Elsewhere the system's settings can name a proxy too.
    if !cfg!(target_os = "linux") && !inline || environ.borrow().map.keys().any(special) {
        return unsupported("network settings");
    }
    Ok(())
}

/// The error of a request that another led to, whose frames are not known.
fn redirected(error: Ex) -> Ex {
    library::inside(error, &[])
}

/// Sends a request, and reads the answer up to its body.
fn send(interp: &mut Interp, request: &Request, timeout: Option<Duration>) -> R<Response> {
    let (method, message) = request.message()?;
    let Some(server) = request.address.server() else { return unsupported("this server") };
    let secure = server.secure;
    let mut connection = Connection::open(server, timeout).map_err(|failure| {
        let frames = library::connecting(secure, !matches!(failure, Failure::Name(..)));
        library::inside(unreachable(interp, failure, frames), library::no_connection(secure))
    })?;
    if !matches!(method.as_str(), "GET" | "HEAD") {
        interp.commit()?;
    }
    connection.send(&message).map_err(|failure| unreachable(interp, failure, &[]))?;
    Response::read(connection, request.address.full(), &method).map_err(raised)
}

/// `urllib.request.urlopen`.
fn open(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    let [url, data, timeout] = arguments("urlopen", ["url", "data", "timeout"], args, kw)?;
    let timeout = match given(timeout) {
        None => None,
        Some(Value::Int(seconds @ 1..)) => u64::try_from(seconds).ok().map(Duration::from_secs),
        Some(Value::Float(seconds)) if seconds > 0.0 => Duration::try_from_secs_f64(seconds).ok(),
        Some(_) => return unsupported("this timeout"),
    };
    let inline = matches!(&url, Some(Value::Str(url)) if url.starts_with("data:"));
    check_environment(interp, inline)?;
    let made;
    let mut request = match &url {
        Some(Value::Str(url)) if inline => return Inline::new(interp, url).map(wrap),
        Some(Value::Str(url)) => {
            made = Request::new(url, given(data), None, None)?;
            &made
        }
        Some(Value::Obj(object)) if let (Some(request), None) = (cast::<Request>(object), given(data)) => request,
        _ => return unsupported("opening this"),
    };
    let mut next;
    let mut seen = Vec::new();
    loop {
        let response =
            send(interp, request, timeout).map_err(|error| if seen.is_empty() { error } else { redirected(error) })?;
        if (200..300).contains(&response.status) {
            return Ok(wrap(response));
        }
        let method = request.method();
        let method = &**string(&method)?;
        let follows = match response.status {
            301..=303 => matches!(method, "GET" | "HEAD" | "POST"),
            307 | 308 => matches!(method, "GET" | "HEAD"),
            _ => false,
        };
        let target = response.header("location").or_else(|| response.header("uri"));
        let Some(target) = target.filter(|_| follows) else {
            let error = library::inside(refused(response), library::PAGE_ERROR);
            return Err(if seen.is_empty() { error } else { redirected(error) });
        };
        let Some(address) = request.address.join(&target) else { return unsupported("this redirection") };
        if seen.contains(&address.url) || seen.len() >= MOST_REDIRECTIONS {
            return unsupported("redirections in a circle");
        }
        seen.push(address.url.clone());
        response.take(|body| body.read(None))?;
        let headers = Value::dict(Map::default());
        if let (Value::Dict(old), Value::Dict(new)) = (&request.headers, &headers) {
            let kept = |name: &Key| !matches!(&name.0, Value::Str(name) if matches!(&**name, "Content-length" | "Content-type"));
            new.borrow_mut().map.extend(
                old.borrow()
                    .map
                    .iter()
                    .filter(|(name, _)| kept(name))
                    .map(|(name, value)| (name.clone(), value.clone())),
            );
        }
        let method = Value::str(if method == "HEAD" { "HEAD" } else { "GET" });
        next = Request { address, data: Value::None, headers, method: Some(method).into() };
        request = &next;
    }
}

/// `urllib.request.urlretrieve` to a file with a name.
fn retrieve(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    let [url, target, hook, data] = arguments("urlretrieve", ["url", "filename", "reporthook", "data"], args, kw)?;
    let (Some(url @ Value::Str(_)), Some(target), None) = (url, given(target), given(hook)) else {
        return unsupported("the arguments of urlretrieve()");
    };
    let mut asked = vec![url];
    asked.extend(given(data));
    let answer = open(interp, asked, Vec::new()).map_err(redirected)?;
    let Value::Obj(answer) = &answer else { return unsupported("this answer") };
    let Some(response) = cast::<Response>(answer) else { return unsupported("an address with its contents") };
    let file = super::fs::open(interp, vec![target.clone(), Value::str("wb")], Vec::new())?;
    let Value::Obj(file) = &file else { return unsupported("this file") };
    let mut read = 0_u64;
    loop {
        let part = response.take(|body| body.read(Some(1 << 16)))?;
        if part.is_empty() {
            break;
        }
        read = read.saturating_add(u64::try_from(part.len()).unwrap_or(u64::MAX));
        super::fs::file_write(file, &bytes(part))?;
    }
    if let Obj::File(file) = &**file {
        super::fs::close_file(&mut file.borrow_mut()).map_err(|error| Interp::os_error_bare(&error))?;
    }
    let length = response.header("content-length").and_then(|length| length.parse().ok());
    if length.is_some_and(|length: u64| read < length) {
        unsupported("an answer that ends early")
    } else {
        Ok(Value::tuple(vec![target, response.headers.clone()]))
    }
}

/// A function of `urllib.request`.
pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    if name == "urlopen" {
        return open(interp, args, kw);
    }
    if name == "urlretrieve" {
        return retrieve(interp, args, kw);
    }
    let [url, data, headers, origin, unverifiable, method] =
        arguments(name, ["url", "data", "headers", "origin_req_host", "unverifiable", "method"], args, kw)?;
    let Some(url) = url.filter(|_| origin.is_none() && unverifiable.is_none()) else {
        return unsupported("this Request");
    };
    Ok(wrap(Request::new(string(&url)?, given(data), headers.as_ref(), given(method))?))
}
