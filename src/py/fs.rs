//! pathlib, `open()`, os/os.path, shutil and glob, following `CPython` 3.15 semantics.

mod posix;

pub use posix::{Entry, SCAN, Scan};

use super::builtins::{Kw, arity, expect_int, take_kw};
use super::interp::{Ex, Interp, Iter, R, unsupported};
use super::library::{path_call, raised_in};
use super::objects::{FileKind, FileObj, LineEnd, Obj, Origin};
use super::shared::{Shared, Text};
use super::value::{ExcKind, ExcObj, Key, StrKey, Value};
use num_traits::AsPrimitive;
use std::borrow::Cow;
use std::cell::{RefCell, RefMut};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::os::unix::process::ExitStatusExt;
use std::rc::Rc;

/// Normalize like `PurePosixPath`: collapse separators and '.' components.
pub fn normalize(path: &str) -> String {
    let mut result = anchor(path).to_string();
    for part in path.split('/').filter(|p| !matches!(*p, "" | ".")) {
        if !result.is_empty() && !result.ends_with('/') {
            result.push('/');
        }
        result.push_str(part);
    }
    if result.is_empty() { ".".into() } else { result }
}

fn path_obj(text: impl Into<Text>) -> Value {
    Value::Obj(Rc::new(Obj::Path(text.into())))
}

pub fn path_value(text: &str) -> Value {
    path_obj(normalize(text))
}

pub fn path_parts(p: &str) -> Vec<String> {
    let root = anchor(p);
    let mut parts = Vec::new();
    if !root.is_empty() {
        parts.push(root.to_string());
    }
    if p != "." {
        parts.extend(p.split('/').filter(|s| !s.is_empty()).map(String::from));
    }
    parts
}

fn anchor(p: &str) -> &str {
    if p.starts_with("//") && !p.starts_with("///") {
        "//"
    } else if p.starts_with('/') {
        "/"
    } else {
        ""
    }
}

pub fn fspath(v: &Value) -> R<String> {
    match v {
        Value::Str(s) => Ok(s.to_string()),
        Value::Obj(o) => match &**o {
            Obj::Path(p) => Ok(p.to_string()),
            Obj::Entry(entry) => Ok(entry.path.to_string()),
            _ => Err(not_a_path(v)),
        },
        Value::Bytes(_) => unsupported("bytes paths"),
        Value::Instance(_) => unsupported("__fspath__ on an instance"),
        other => Err(not_a_path(other)),
    }
}

fn not_a_path(value: &Value) -> Ex {
    Interp::type_error(format!("expected str, bytes or os.PathLike object, not {}", value.short_type_name()))
}

/// The path argument of a function of `posix`, some of which take a file descriptor too.
fn system_path(value: &Value, function: &str) -> R<String> {
    fspath(value).map_err(|error| match (error, value) {
        (Ex::Py(_), Value::Int(_) | Value::BigInt(_) | Value::Bool(_))
            if matches!(function, "stat" | "listdir" | "chmod" | "truncate" | "utime" | "scandir") =>
        {
            Ex::Unsupported("a file descriptor as a path".into())
        }
        (Ex::Py(_), value) => {
            let kinds = match function {
                "stat" | "chmod" | "truncate" | "utime" => ", os.PathLike or integer",
                "listdir" | "scandir" => ", os.PathLike, integer or None",
                _ => " or os.PathLike",
            };
            let given = value.short_type_name();
            Interp::type_error(format!("{function}: path should be string, bytes{kinds}, not {given}"))
        }
        (error, _) => error,
    })
}

fn join_raw(base: &str, other: &str) -> String {
    os_join(if base == "." { "" } else { base }, other)
}

fn join_paths(mut path: String, args: Vec<Value>) -> R<Value> {
    for arg in args {
        path = join_raw(&path, &fspath(&arg)?);
    }
    Ok(path_value(&path))
}

pub fn path_new(args: Vec<Value>, kw: Kw) -> R<Value> {
    reject_kw(kw, "Path")?;
    path_with(String::new(), args)
}

/// `Path(path, *args)`.
fn path_with(path: String, args: Vec<Value>) -> R<Value> {
    let is_path = |value: &Value| matches!(value, Value::Obj(object) if matches!(**object, Obj::Path(_)));
    if let Some(value) = args.iter().find(|value| !matches!(value, Value::Str(_)) && !is_path(value)) {
        if let Value::Instance(_) = value {
            return unsupported("a path from an instance");
        }
        return Err(Interp::type_error(format!(
            "argument should be a str or an os.PathLike object where __fspath__ returns a str, not '{}'",
            value.short_type_name()
        )));
    }
    join_paths(path, args)
}

pub fn path_join(a: &Value, b: &Value) -> R<Value> {
    let left = fspath(a)?;
    let right = match b {
        Value::Str(_) => fspath(b)?,
        Value::Obj(object) if matches!(**object, Obj::Path(_)) => fspath(b)?,
        other => {
            return Err(Interp::exc(
                ExcKind::TypeError,
                format!("unsupported operand type(s) for /: '{}' and '{}'", a.type_name(), other.type_name()),
            ));
        }
    };
    Ok(path_value(&join_raw(&left, &right)))
}

fn name_of(p: &str) -> &str {
    if p == "." || p == anchor(p) {
        return "";
    }
    p.rsplit('/').next().unwrap_or("")
}

fn suffix_of(name: &str) -> &str {
    name.rfind('.').and_then(|i| name.get(i..)).filter(|s| *s != "." && *s != name).unwrap_or("")
}

fn stem_of(name: &str) -> &str {
    name.strip_suffix(suffix_of(name)).unwrap_or(name)
}

fn parent_of(p: &str) -> &str {
    let root = anchor(p);
    if p == root {
        return p;
    }
    p.rsplit_once('/').map_or(".", |(head, _)| if head.len() < root.len() { root } else { head })
}

pub fn cwd() -> R<String> {
    std::env::current_dir()
        .map_err(|e| Interp::os_error(&e, "."))?
        .into_os_string()
        .into_string()
        .map_err(|_| Ex::Unsupported("non-UTF-8 working directory".into()))
}

pub fn path_home(interp: &Interp) -> R<Value> {
    Ok(path_value(&expanduser(interp, "~")?))
}

pub fn path_cwd() -> R<Value> {
    Ok(path_value(&cwd()?))
}

fn absolute(p: &str) -> R<String> {
    if p.starts_with('/') {
        Ok(p.to_string())
    } else if p == "." {
        cwd()
    } else {
        Ok(format!("{}/{p}", cwd()?))
    }
}

pub fn abspath(path: String) -> R<String> {
    let path = if path.starts_with('/') { path } else { os_join(&cwd()?, &path) };
    Ok(normpath(&path))
}

/// posixpath.normpath semantics, including '..' collapsing.
pub fn normpath(p: &str) -> String {
    let root = anchor(p);
    let mut parts = Vec::new();
    for part in p.split('/').filter(|p| !matches!(*p, "" | ".")) {
        if part != ".." || parts.last() == Some(&"..") || (parts.is_empty() && root.is_empty()) {
            parts.push(part);
        } else {
            parts.pop();
        }
    }
    if root.is_empty() && parts.is_empty() { ".".into() } else { format!("{root}{}", parts.join("/")) }
}

/// Non-strict realpath: resolve the longest existing prefix, then append the rest.
pub fn realpath(p: &str) -> R<String> {
    let abs = absolute(p)?;
    let mut existing = std::path::PathBuf::from(&abs);
    let mut tail: Vec<String> = Vec::new();
    loop {
        if let Ok(real) = fs::canonicalize(&existing) {
            let mut result = real.to_str().ok_or_else(|| Ex::Unsupported("non-UTF-8 path".into()))?.to_string();
            for part in tail.iter().rev() {
                if part == ".." {
                    result = parent_of(&result).to_string();
                } else if part != "." {
                    result = join_raw(&result, part);
                }
            }
            return Ok(result);
        }
        if fs::symlink_metadata(&existing).is_ok() {
            return unsupported("realpath through a dangling symlink");
        }
        let Some(name) = existing.file_name().and_then(|n| n.to_str()) else {
            if existing.to_string_lossy().ends_with("..") {
                return unsupported("realpath with unresolved '..'");
            }
            return Ok(normpath(&abs));
        };
        tail.push(name.to_string());
        if !existing.pop() {
            return Ok(normpath(&abs));
        }
    }
}

/// `path` with a `~` or `~name` at its start replaced by that user's home directory.
fn expanduser(interp: &Interp, path: &str) -> R<String> {
    let Some(rest) = path.strip_prefix('~') else { return Ok(path.to_string()) };
    let (name, rest) = rest.find('/').and_then(|end| rest.split_at_checked(end)).unwrap_or((rest, ""));
    let home = if name.is_empty() { own_home(interp)? } else { home_of(name)? };
    let expanded = format!("{}{rest}", home.trim_end_matches('/'));
    Ok(if expanded.is_empty() { "/".to_string() } else { expanded })
}

fn own_home(interp: &Interp) -> R<Text> {
    let Value::Dict(environ) = interp.environ() else { return unsupported("os.environ") };
    match environ.borrow().map.get(&StrKey("HOME")) {
        Some(Value::Str(home)) => Ok(home.clone()),
        _ => unsupported("a home directory without HOME"),
    }
}

/// The home directory of `name` in the file of users. Those a server keeps are for `CPython` to find.
fn home_of(name: &str) -> R<Text> {
    let users = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let mut homes = users.lines().filter_map(|line| line.strip_prefix(name)?.strip_prefix(':')?.split(':').nth(4));
    homes.next().map_or_else(|| unsupported("the home directory of a user without an entry"), |home| Ok(home.into()))
}

pub fn read_file(interp: &Interp, path: &str) -> R<Vec<u8>> {
    if interp.strict {
        return fs::read(path).map_err(|e| Interp::os_error(&e, path));
    }
    read_bounded_regular_file(path)
}

const FILE_LIMIT: usize = 64 << 20;

thread_local! {
    static READ_BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn recycle_read_buf(mut buf: Vec<u8>) {
    let cap = buf.capacity();
    if (128 << 10..=16 << 20).contains(&cap) {
        buf.clear();
        READ_BUF.with_borrow_mut(|slot| {
            if slot.capacity() < cap {
                *slot = buf;
            }
        });
    }
}

fn take_read_buf(needed: usize) -> Vec<u8> {
    let mut buf = READ_BUF.with_borrow_mut(std::mem::take);
    buf.clear();
    if buf.capacity() < needed {
        buf.reserve(needed.saturating_sub(buf.capacity()));
    }
    buf
}

fn open_bounded(path: &str) -> R<(std::io::Take<fs::File>, usize)> {
    const READ_LIMIT: u64 = (64 << 20) + 1;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| Interp::os_error(&e, path))?;
    let metadata = file.metadata().map_err(|e| Interp::os_error(&e, path))?;
    if metadata.is_file()
        && let Ok(size) = usize::try_from(metadata.len())
        && size <= FILE_LIMIT
    {
        return Ok((file.take(READ_LIMIT), size));
    }
    unsupported("non-regular or large file requires CPython")
}

pub fn read_bounded_regular_file(path: &str) -> R<Vec<u8>> {
    let (mut file, length) = open_bounded(path)?;
    let mut bytes = take_read_buf(length);
    if let Err(e) = file.read_to_end(&mut bytes) {
        recycle_read_buf(bytes);
        return Err(Interp::os_error(&e, path));
    }
    if bytes.len() > FILE_LIMIT {
        recycle_read_buf(bytes);
        return unsupported("large file requires CPython");
    }
    Ok(bytes)
}

/// Read directly into the immutable Python value. Metadata only predicts length:
/// regular files can change while open and some pseudo-files report zero bytes.
fn read_path_bytes(interp: &Interp, path: &str) -> R<Shared<u8>> {
    if interp.strict {
        return read_file(interp, path).map(Shared::from);
    }
    let (mut file, length) = open_bounded(path)?;
    let mut data = Shared::zeroed(length);
    let bytes = data.own_items().ok_or_else(|| Ex::Unsupported("shared read buffer".into()))?;
    let mut n = 0;
    while let Some(rest) = bytes.get_mut(n..).filter(|rest| !rest.is_empty()) {
        match file.read(rest) {
            Ok(0) => return Ok(Shared::from(bytes.get(..n).unwrap_or_default())),
            Ok(count) => n = n.saturating_add(count),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Interp::os_error(&e, path)),
        }
    }
    // Probe EOF through the same bounded descriptor. An unchanged size needs no copy.
    let mut extra = Vec::new();
    file.read_to_end(&mut extra).map_err(|e| Interp::os_error(&e, path))?;
    if extra.is_empty() {
        return Ok(data);
    }
    if length.saturating_add(extra.len()) > FILE_LIMIT {
        return unsupported("large file requires CPython");
    }
    Ok(Shared::from([&*data, &extra].concat()))
}

fn path_text(data: Shared<u8>, errors: Option<&str>, translate: bool) -> R<Value> {
    let Ok(text) = simdutf8::basic::from_utf8(&data) else {
        return decode_text(data.to_vec(), errors, translate).map(Value::string);
    };
    if translate && memchr::memchr(b'\r', text.as_bytes()).is_some() {
        return Ok(Value::string(translate_newlines(text)));
    }
    // SAFETY: the bytes were just validated.
    Ok(Value::Str(unsafe { Text::from_utf8_unchecked(data) }))
}

fn is_valid_utf8_parallel(data: &[u8]) -> bool {
    const PAR_THRESHOLD: usize = 16 << 20;
    let threads = super::pool::max_threads();
    if data.len() < PAR_THRESHOLD || threads <= 1 {
        return simdutf8::basic::from_utf8(data).is_ok();
    }
    let mut ranges = smallvec::SmallVec::<[(usize, usize); 8]>::new();
    let chunk = data.len().checked_div(threads).unwrap_or(data.len());
    let mut start = 0_usize;
    while start < data.len() {
        let mut end = start.saturating_add(chunk).min(data.len());
        if end < data.len() {
            // Advance past any UTF-8 continuation bytes so each chunk starts on a char boundary.
            while let Some(&b) = data.get(end)
                && (b & 0xc0) == 0x80
            {
                end = end.saturating_add(1);
            }
        }
        ranges.push((start, end));
        start = end;
    }
    let results = super::pool::parallel_map(&ranges, |&(s, e)| {
        let slice = data.get(s..e).unwrap_or_default();
        simdutf8::basic::from_utf8(slice).is_ok()
    });
    results.into_iter().all(|ok| ok)
}

fn has_cr_parallel(data: &[u8]) -> bool {
    const PAR_THRESHOLD: usize = 16 << 20;
    let threads = super::pool::max_threads();
    if data.len() < PAR_THRESHOLD || threads <= 1 {
        return memchr::memchr(b'\r', data).is_some();
    }
    let mut ranges = smallvec::SmallVec::<[(usize, usize); 8]>::new();
    let chunk = data.len().checked_div(threads).unwrap_or(data.len());
    let mut start = 0_usize;
    while start < data.len() {
        let end = start.saturating_add(chunk).min(data.len());
        ranges.push((start, end));
        start = end;
    }
    super::pool::parallel_map(&ranges, |&(s, e)| memchr::memchr(b'\r', data.get(s..e).unwrap_or_default()).is_some())
        .into_iter()
        .any(|found| found)
}

pub fn decode_text(data: Vec<u8>, errors: Option<&str>, translate: bool) -> R<String> {
    let text = if is_valid_utf8_parallel(&data) {
        // The complete buffer was validated above, and ownership has not changed.
        unsafe { String::from_utf8_unchecked(data) }
    } else {
        match errors {
            Some("replace") => String::from_utf8_lossy(&data).into_owned(),
            Some("ignore") => data.utf8_chunks().map(|chunk| chunk.valid()).collect(),
            _ => return super::builtins::decode_bytes(&data, None, None, "decode").and_then(|_| unsupported("decode")),
        }
    };
    if !translate || !has_cr_parallel(text.as_bytes()) {
        return Ok(text);
    }
    Ok(translate_newlines(&text))
}

fn translate_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    for end in memchr::memchr_iter(b'\r', text.as_bytes()) {
        // A carriage return is a single ASCII byte, so each offset is a character boundary.
        out.push_str(text.get(start..end).unwrap_or_default());
        out.push('\n');
        start = end.saturating_add(1);
        if text.as_bytes().get(start) == Some(&b'\n') {
            start = start.saturating_add(1);
        }
    }
    out.push_str(text.get(start..).unwrap_or_default());
    out
}

fn check_encoding(encoding: Option<Value>) -> R<()> {
    match encoding {
        None | Some(Value::None) => Ok(()),
        Some(Value::Str(e)) => {
            let e = e.to_ascii_lowercase().replace('_', "-");
            if matches!(e.as_str(), "utf-8" | "utf8" | "u8" | "utf") {
                Ok(())
            } else if e == "utf-8-sig" {
                unsupported("utf-8-sig encoding")
            } else {
                unsupported(format!("encoding {e}"))
            }
        }
        Some(other) => {
            Err(Interp::exc_inexact(ExcKind::TypeError, format!("encoding must be str, not {}", other.type_name())))
        }
    }
}

pub fn errors_arg(errors: Option<Value>) -> R<Option<Text>> {
    match errors {
        None | Some(Value::None) => Ok(None),
        Some(Value::Str(e)) if matches!(&*e, "strict" | "replace" | "ignore") => Ok(Some(e)),
        Some(_) => unsupported("errors handler"),
    }
}

fn reject_kw(kw: Kw, name: &str) -> R<()> {
    match kw.into_iter().next() {
        Some((key, _)) => unsupported(format!("{name}() keyword argument '{key}'")),
        None => Ok(()),
    }
}

/// A `mode` argument for a file or directory the call creates; `default` when absent.
fn mode_arg(mode: Option<&Value>, default: u32) -> R<u32> {
    match mode {
        None => Ok(default),
        Some(Value::Int(mode)) => u32::try_from(*mode).map_err(|_| Ex::Unsupported("mode out of range".into())),
        Some(_) => unsupported("non-integer mode"),
    }
}

/// `mkdir(2)` with `mode`, which the umask then narrows.
fn create_dir(path: &str, mode: u32) -> std::io::Result<()> {
    fs::DirBuilder::new().mode(mode).create(path)
}

fn flag(kw: &mut Kw, name: &str, default: bool) -> bool {
    take_kw(kw, name).map_or(default, |v| v.truthy())
}

fn exact_args<const N: usize>(args: Vec<Value>, name: &str) -> R<[Value; N]> {
    arity(&args, N, N, name)?;
    args.try_into().map_err(|_| Ex::Unsupported("invalid argument count".into()))
}

fn one_path(args: Vec<Value>, name: &str) -> R<String> {
    let [arg] = exact_args(args, name)?;
    fspath(&arg)
}

fn two_paths(args: Vec<Value>, name: &str) -> R<(String, String)> {
    let [src, dst] = exact_args(args, name)?;
    Ok((fspath(&src)?, fspath(&dst)?))
}

fn text_options(mut kw: Kw) -> R<[Option<Value>; 3]> {
    let options = [take_kw(&mut kw, "encoding"), take_kw(&mut kw, "errors"), take_kw(&mut kw, "newline")];
    reject_kw(kw, "open")?;
    Ok(options)
}

/// Whether text is read with other line breaks turned into `\n`, and where its lines end.
fn newline_mode(newline: Option<&Value>) -> R<(bool, LineEnd)> {
    match newline {
        None | Some(Value::None) => Ok((true, LineEnd::Newline)),
        Some(Value::Str(s)) if matches!(&**s, "" | "\n") => {
            Ok((false, if s.is_empty() { LineEnd::Any } else { LineEnd::Newline }))
        }
        Some(_) => unsupported("newline translation mode"),
    }
}

/// `data` as a text file, with the `encoding`, `errors` and `newline` of `open()`.
pub fn text_file(kind: FileKind, path: Text, data: Vec<u8>, options: [Option<Value>; 3]) -> R<Value> {
    let [encoding, errors, newline] = options;
    check_encoding(encoding)?;
    let (translate, line_end) = newline_mode(newline.as_ref())?;
    // `CPython` reports bytes that are no text when it reads that far.
    let text = decode_text(data, errors_arg(errors)?.as_deref(), translate)
        .map_err(|_| Ex::Unsupported("bytes that are not UTF-8 in a text file".into()))?;
    let file = FileObj::in_memory(kind, path, false, text.into_bytes());
    if let Some(file) = file_object(&file) {
        file.borrow_mut().line_end = line_end;
    }
    Ok(file)
}

fn file_object(value: &Value) -> Option<&RefCell<FileObj>> {
    match value {
        Value::Obj(object) => match &**object {
            Obj::File(file) => Some(file),
            _ => None,
        },
        _ => None,
    }
}

/// The functions of `io`.
pub fn io_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let first = args.first().cloned();
    match name {
        "open" => open(interp, args, kw),
        "BytesIO" => {
            let data = first.or_else(|| take_kw(&mut kw, "initial_bytes"));
            reject_kw(kw, name)?;
            let data = match &data {
                _ if args.len() > 1 => return unsupported("arguments of BytesIO"),
                None | Some(Value::None) => Vec::new(),
                Some(Value::Bytes(data)) => data.to_vec(),
                Some(_) => return unsupported("initial value of BytesIO"),
            };
            Ok(FileObj::in_memory(FileKind::Memory, Text::from(""), true, data))
        }
        "StringIO" => {
            let newline =
                args.get(1).cloned().or_else(|| take_kw(&mut kw, "newline")).unwrap_or_else(|| Value::str("\n"));
            let text = first.or_else(|| take_kw(&mut kw, "initial_value"));
            reject_kw(kw, name)?;
            let text = match &text {
                _ if args.len() > 2 || matches!(newline, Value::None) => return unsupported("arguments of StringIO"),
                None | Some(Value::None) => "",
                Some(Value::Str(text)) => text,
                Some(_) => return unsupported("initial value of StringIO"),
            };
            text_file(FileKind::Memory, Text::from(""), text.as_bytes().to_vec(), [None, None, Some(newline)])
        }
        _ => {
            let options = ["encoding", "errors", "newline"];
            let mut options = options.map(|key| take_kw(&mut kw, key));
            reject_kw(kw, name)?;
            for (option, given) in options.iter_mut().zip(args.get(1..).unwrap_or_default()) {
                *option = Some(given.clone());
            }
            let Some(file) = first.as_ref().and_then(file_object).filter(|_| args.len() <= 4) else {
                return unsupported("TextIOWrapper of this object");
            };
            let mut file = file.borrow_mut();
            if file.closed || !file.reading || !file.binary || file.kind == FileKind::Memory || file.fault.is_some() {
                return unsupported("TextIOWrapper of this file");
            }
            let data = remaining_file(&mut file)?.to_vec();
            // Where the wrapper leaves the file depends on how much it reads at a time.
            file.pos = usize::MAX;
            let kind = if file.kind == FileKind::Disk { FileKind::Gzip } else { file.kind };
            text_file(kind, file.path.clone(), data, options)
        }
    }
}

pub fn open(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let file = args.next().or_else(|| take_kw(&mut kw, "file"));
    let mode = args.next().or_else(|| take_kw(&mut kw, "mode"));
    if args.next().is_some() {
        return unsupported("open() buffering argument");
    }
    let [encoding, errors, newline] = text_options(kw)?;
    let file =
        file.ok_or_else(|| Interp::exc_inexact(ExcKind::TypeError, "open() missing required argument 'file'"))?;
    if matches!(file, Value::Int(_)) {
        return unsupported("open() of a file descriptor");
    }
    let path = fspath(&file)?;
    let mode = match &mode {
        None => "r",
        Some(Value::Str(m)) => m,
        Some(_) => return Err(Interp::exc_inexact(ExcKind::TypeError, "open() argument 'mode' must be str")),
    };
    open_path(interp, &path, mode, encoding, errors, newline.as_ref())
}

pub fn open_path(
    interp: &mut Interp,
    path: &str,
    mode: &str,
    encoding: Option<Value>,
    errors: Option<Value>,
    newline: Option<&Value>,
) -> R<Value> {
    let options = [encoding, errors.clone(), newline.cloned()];
    let (mut obj, kind) = new_file(path, mode, options)?;
    let (binary, errors, translate) = (obj.binary, errors_arg(errors)?, newline_mode(newline)?.0);
    if kind == b'r' {
        // Before any side effect, a large file is read as far as the program asks: a
        // `read(200)` of a 50 MB file then costs what it does in CPython.
        if !interp.out.committed()
            && fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > LAZY_SIZE)
            && let Some((data, rest)) = open_lazily(path, binary, errors.clone(), translate)?
        {
            obj.data = data;
            obj.rest = Some(rest);
            let obj = Rc::new(Obj::File(Box::new(RefCell::new(obj))));
            interp.track_lazy_file(&obj);
            return Ok(Value::Obj(obj));
        }
        let data = read_file(interp, path)?;
        obj.data = if binary { data } else { decode_text(data, errors.as_deref(), translate)?.into_bytes() };
    } else {
        let mut options = fs::OpenOptions::new();
        match kind {
            b'w' => options.write(true).create(true).truncate(true),
            b'a' => options.append(true).create(true),
            _ => options.write(true).create_new(true),
        };
        let mut handle = interp.commit_after(|| options.open(path).map_err(|e| Interp::os_error(&e, path)))?;
        if kind == b'a' {
            // `tell()` counts from the start of the file. A pipe has no position.
            let _ = handle.seek(SeekFrom::End(0));
        }
        return Ok(written_to(interp, obj, std::io::BufWriter::new(handle)));
    }
    Ok(Value::Obj(Rc::new(Obj::File(Box::new(RefCell::new(obj))))))
}

/// A file object that `open()` gives for this mode, without contents, and the letter of the mode.
pub fn new_file(path: &str, mode: &str, [encoding, errors, newline]: [Option<Value>; 3]) -> R<(FileObj, u8)> {
    let binary = mode.contains('b');
    let mut modes = mode.bytes().filter(|b| !matches!(b, b'b' | b't'));
    let (Some(kind @ (b'r' | b'w' | b'a' | b'x')), None) = (modes.next(), modes.next()) else {
        return unsupported(format!("open mode {mode}"));
    };
    if binary && (encoding.is_some() || errors.is_some() || newline.is_some()) {
        return Err(Interp::exc(ExcKind::ValueError, "binary mode doesn't take an encoding argument"));
    }
    check_encoding(encoding)?;
    errors_arg(errors)?;
    let (_, line_end) = newline_mode(newline.as_ref())?;
    let file = FileObj {
        kind: FileKind::Disk,
        path: Text::from(path),
        mode: Text::from(mode),
        binary,
        line_end,
        reading: kind == b'r',
        data: Vec::new(),
        pos: 0,
        rest: None,
        writer: None,
        handle: None,
        closed: false,
        fault: None,
        origin: Origin::Path,
    };
    Ok((file, kind))
}

/// The value for `file`, whose contents go to `handle`.
pub fn written_to(interp: &mut Interp, mut file: FileObj, writer: std::io::BufWriter<fs::File>) -> Value {
    file.writer = Some(writer);
    let file = Rc::new(Obj::File(Box::new(RefCell::new(file))));
    interp.track_writer(&file);
    Value::Obj(file)
}

/// Bytes read from a large file before anything else is read.
const PEEK: u64 = 64 << 10;
/// Files larger than this are read on demand.
const LAZY_SIZE: u64 = 2 * PEEK;

/// The part of a file not read yet, and how to decode it.
#[derive(Debug)]
pub struct Unread {
    file: fs::File,
    /// Bytes read but not decoded: an incomplete character, or a carriage return that may
    /// begin a line break.
    raw: Vec<u8>,
    binary: bool,
    errors: Option<Text>,
    translate: bool,
}

impl Unread {
    /// The unread output of a program.
    pub const fn pipe(file: fs::File, text: bool, errors: Option<Text>) -> Self {
        Self { file, raw: Vec::new(), binary: !text, errors, translate: text }
    }

    pub fn into_parts(self) -> (Vec<u8>, fs::File) {
        (self.raw, self.file)
    }
}

/// How much of the start of a text can be decoded without the rest, unless it is no UTF-8.
fn settled(head: &[u8], translate: bool) -> Option<usize> {
    let mut cut = simdutf8::compat::from_utf8(head).map_or_else(|e| e.valid_up_to(), |_| head.len());
    if head.len().saturating_sub(cut) > 3 {
        return None;
    }
    if translate && cut > 0 && head.get(cut.saturating_sub(1)) == Some(&b'\r') {
        cut = cut.saturating_sub(1);
    }
    Some(cut)
}

/// Reads what a pipe holds, as soon as that is anything, in place of what was used of it.
fn load_more(file: &mut FileObj) -> R<()> {
    let Some(rest) = &mut file.rest else { return Ok(()) };
    let mut room = vec![0; 64 << 10];
    let count = super::process::read_some(&mut rest.file, &mut room).map_err(|e| Interp::os_error_bare(&e))?;
    rest.raw.extend_from_slice(room.get(..count).unwrap_or_default());
    file.data.drain(..std::mem::take(&mut file.pos));
    let whole = rest.binary || count == 0;
    let cut = if whole { rest.raw.len() } else { settled(&rest.raw, rest.translate).unwrap_or(rest.raw.len()) };
    let after = rest.raw.split_off(cut);
    let ready = std::mem::replace(&mut rest.raw, after);
    if rest.binary {
        file.data.extend_from_slice(&ready);
    } else {
        let text = decode_text(ready, rest.errors.as_deref(), rest.translate)?;
        file.data.extend_from_slice(text.as_bytes());
    }
    if count == 0 {
        file.rest = None;
    }
    Ok(())
}

/// The first `PEEK` bytes of `path`, decoded up to a point where decoding the rest separately
/// gives the same text as decoding the whole file, or `None` to read it all now.
fn open_lazily(path: &str, binary: bool, errors: Option<Text>, translate: bool) -> R<Option<(Vec<u8>, Box<Unread>)>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| Interp::os_error(&e, path))?;
    let mut head = Vec::new();
    (&file).take(PEEK).read_to_end(&mut head).map_err(|e| Interp::os_error(&e, path))?;
    let cut = if binary { Some(head.len()) } else { settled(&head, translate) };
    let Some(cut) = cut else { return Ok(None) };
    let raw = head.split_off(cut);
    let data = if binary { head } else { decode_text(head, errors.as_deref(), translate)?.into_bytes() };
    Ok(Some((data, Box::new(Unread { file, raw, binary, errors, translate }))))
}

/// Reads and decodes the rest of a lazily opened file.
pub fn load_rest(file: &mut FileObj) -> R<()> {
    let Some(mut rest) = file.rest.take() else { return Ok(()) };
    let path = file.path.clone();
    let prefix_len = file.data.len();
    let tail_cap = rest
        .file
        .metadata()
        .ok()
        .and_then(|m| usize::try_from(m.len()).ok())
        .map_or(0, |total| total.saturating_sub(prefix_len));
    let needed = prefix_len.saturating_add(rest.raw.len()).saturating_add(tail_cap);
    if file.data.capacity() < needed {
        let mut buf = take_read_buf(needed);
        buf.extend_from_slice(&file.data);
        let old = std::mem::replace(&mut file.data, buf);
        recycle_read_buf(old);
    }
    file.data.extend_from_slice(&rest.raw);
    rest.raw.clear();
    rest.file.read_to_end(&mut file.data).map_err(|e| Interp::os_error(&e, &path))?;
    if !rest.binary {
        let added = file.data.get(prefix_len..).unwrap_or_default();
        if is_valid_utf8_parallel(added) {
            if rest.translate && has_cr_parallel(added) {
                let tail = file.data.split_off(prefix_len);
                // SAFETY: `added` was just validated as UTF-8.
                let text = unsafe { String::from_utf8_unchecked(tail) };
                file.data.extend_from_slice(translate_newlines(&text).as_bytes());
            }
        } else {
            let tail = file.data.split_off(prefix_len);
            file.data.extend_from_slice(decode_text(tail, rest.errors.as_deref(), rest.translate)?.as_bytes());
        }
    }
    Ok(())
}

pub fn close_file(file: &mut FileObj) -> std::io::Result<()> {
    file.closed = true;
    file.rest = None;
    file.handle = None;
    let flushed = file.writer.take().map_or(Ok(()), |mut writer| writer.flush());
    if let Origin::Temporary(removal) = &mut file.origin {
        *removal = None;
    }
    let Origin::Program(child) = &mut file.origin else { return flushed };
    let ended = child.wait().map(drop);
    flushed.and(ended)
}

/// The error of `operation` on a closed file. Each type of file words it in its own way.
fn closed_error(file: &FileObj, operation: &str) -> Ex {
    let message = match (file.kind, file.binary, operation) {
        (_, _, "readlines" | "iter") => "I/O operation on closed file.",
        (FileKind::Disk, true, "read") => "read of closed file",
        (FileKind::Disk, true, "readline") => "readline of closed file",
        (FileKind::Disk, true, "seek") => "seek of closed file",
        (FileKind::Disk, true, "write") => "write to closed file",
        (FileKind::Disk, true, "tell") | (FileKind::Memory, false, _) => "I/O operation on closed file",
        _ => "I/O operation on closed file.",
    };
    Interp::exc(ExcKind::ValueError, message)
}

/// Checks that a file can be iterated over.
pub fn check_open(file: &RefCell<FileObj>) -> R<()> {
    let file = file.borrow();
    if file.closed { Err(closed_error(&file, "iter")) } else { Ok(()) }
}

pub fn file_write(obj: &Rc<Obj>, data: &Value) -> R<Value> {
    let Obj::File(file) = &**obj else {
        return unsupported("write to non-file");
    };
    let mut f = file.borrow_mut();
    let data = if f.binary { &super::bytearray::frozen(data) } else { data };
    let (bytes, count) = match (data, f.binary) {
        (Value::Str(s), false) => (s.as_bytes(), super::builtins::char_len(s)),
        (Value::Bytes(b), true) => (b.as_ref(), b.len()),
        (other, binary) => {
            let typ = other.type_name();
            let message = if f.kind == FileKind::Memory && !binary {
                format!("string argument expected, got '{typ}'")
            } else if binary {
                format!("a bytes-like object is required, not '{typ}'")
            } else {
                format!("write() argument must be str, not {typ}")
            };
            return Err(Interp::exc(ExcKind::TypeError, message));
        }
    };
    if f.closed {
        return Err(closed_error(&f, "write"));
    }
    if f.kind == FileKind::Memory {
        // What is written replaces as many items of what follows.
        let (start, file) = (f.pos, &mut *f);
        let after = file.data.get(start..).ok_or_else(|| Ex::Unsupported("invalid file position".into()))?;
        let replaced = match after {
            [] => 0,
            _ if file.binary => bytes.len().min(after.len()),
            _ => super::builtins::byte_offset(text_file_slice(after), count),
        };
        file.data.splice(start..start.saturating_add(replaced), bytes.iter().copied());
        file.pos = start.saturating_add(bytes.len());
        return int_size(count);
    }
    let Some(writer) = f.writer.as_mut() else {
        return unsupported("write to a file opened for reading");
    };
    writer.write_all(bytes).map_err(|e| file_error(&f, &e))?;
    int_size(count)
}

/// An error of an open file, which has a name unless it is a pipe.
pub fn file_error(file: &FileObj, error: &std::io::Error) -> Ex {
    if file.kind == FileKind::Pipe { Interp::os_error_bare(error) } else { Interp::os_error(error, &file.path) }
}

fn readable_file<'a>(file: &'a RefCell<FileObj>, operation: &str) -> R<RefMut<'a, FileObj>> {
    let file = file.borrow_mut();
    if let Some(fault) = &file.fault {
        return Err(super::library::inside(Interp::exc(ExcKind::BadGzipFile, fault.to_string()), &[]));
    }
    match (file.closed, file.reading) {
        (true, _) if matches!(file.kind, FileKind::Member | FileKind::Tar | FileKind::Gzip) => {
            unsupported("reading a closed file")
        }
        (true, _) => Err(closed_error(&file, operation)),
        (_, true) => Ok(file),
        _ => unsupported("reading a write-mode file"),
    }
}

/// `seek(offset, whence)`, or `tell()` as a seek by nothing.
fn seek(file: &RefCell<FileObj>, operation: &str, offset: i64, whence: i64) -> R<Value> {
    let mut file = file.borrow_mut();
    if file.closed {
        return Err(closed_error(&file, operation));
    }
    let FileObj { kind, binary, writer, mode, .. } = &mut *file;
    let (kind, binary) = (*kind, *binary);
    if let Some(writer) = writer {
        let target = match whence {
            // All writes go to the end, but `CPython` counts from the place sought.
            _ if mode.contains('a') && (whence == 0 || offset != 0) => return unsupported("seek() while appending"),
            0 if let Ok(offset) = u64::try_from(offset) => SeekFrom::Start(offset),
            1 if binary || offset == 0 => SeekFrom::Current(offset),
            2 if binary || offset == 0 => SeekFrom::End(offset),
            _ => return unsupported("seek() to this position"),
        };
        let position = writer.seek(target).map_err(|e| Interp::os_error_bare(&e))?;
        return i64::try_from(position).map(Value::Int).map_err(|_| Ex::Unsupported("file position".into()));
    }
    if file.fault.is_some() || file.kind == FileKind::Pipe {
        return unsupported("seek() in a damaged file or a pipe");
    }
    load_rest(&mut file)?;
    let items = |data: &[u8]| if binary { data.len() } else { super::builtins::char_len(text_file_slice(data)) };
    if !binary && kind != FileKind::Memory {
        // Positions in a text file are in bytes of the file, which are not known here.
        if (offset, whence) != (0, 0) {
            return unsupported("a position in a text file");
        }
    }
    let before = |pos: usize| file.data.get(..pos).ok_or_else(|| Ex::Unsupported("invalid file position".into()));
    let base = match whence {
        0 => 0,
        1 if binary || offset == 0 => items(before(file.pos)?),
        2 if matches!(kind, FileKind::Memory | FileKind::Disk) && (binary || offset == 0) => items(&file.data),
        _ => return unsupported("seek() from here"),
    };
    let target = i64::try_from(base).ok().and_then(|base| base.checked_add(offset));
    let Some(target) = target.and_then(|target| usize::try_from(target).ok()).filter(|&n| n <= items(&file.data))
    else {
        return unsupported("seek() outside the file");
    };
    file.pos = if binary { target } else { super::builtins::byte_offset(text_file_slice(&file.data), target) };
    int_size(target)
}

/// The length in bytes of this many characters, if there are as many.
fn characters(text: &str, count: usize) -> Option<usize> {
    let length = super::builtins::byte_offset(text, count);
    (length < text.len() || super::builtins::char_len(text) == count).then_some(length)
}

fn line_len(data: &[u8]) -> usize {
    memchr::memchr(b'\n', data).map_or(data.len(), |i| i.saturating_add(1))
}

/// The length of the next line of a file.
fn file_line_len(line_end: LineEnd, data: &[u8]) -> usize {
    whole_line(line_end, data).unwrap_or(data.len())
}

/// The length of the next line, unless it may go on after `data`.
fn whole_line(line_end: LineEnd, data: &[u8]) -> Option<usize> {
    if line_end == LineEnd::Newline {
        return memchr::memchr(b'\n', data).map(|at| at.saturating_add(1));
    }
    let end = memchr::memchr2(b'\r', b'\n', data)?;
    let after = end.saturating_add(1);
    if data.get(end) == Some(&b'\n') {
        return Some(after);
    }
    data.get(after).map(|next| if *next == b'\n' { after.saturating_add(1) } else { after })
}

fn remaining_file(file: &mut FileObj) -> R<&[u8]> {
    load_rest(file)?;
    file.data.get(file.pos..).ok_or_else(|| Ex::Unsupported("invalid file position".into()))
}

/// Reads as much as `limit` finds in what follows, which is all of it if that is not enough.
fn read_file_slice(file: &mut FileObj, limit: impl Fn(&[u8]) -> Option<usize>) -> R<&[u8]> {
    let mut length = limit(file.data.get(file.pos..).unwrap_or_default());
    while length.is_none() && file.rest.is_some() {
        if file.kind == FileKind::Pipe {
            load_more(file)?;
        } else {
            load_rest(file)?;
        }
        length = limit(file.data.get(file.pos..).unwrap_or_default());
    }
    let rest = file.data.get(file.pos..).ok_or_else(|| Ex::Unsupported("invalid file position".into()))?;
    let length = length.unwrap_or(rest.len());
    let bytes = rest.get(..length).ok_or_else(|| Ex::Unsupported("invalid file read length".into()))?;
    file.pos = file.pos.saturating_add(length);
    Ok(bytes)
}

/// The unread rest of a file opened for reading bytes.
pub fn read_bytes(obj: &Obj) -> R<Value> {
    let Obj::File(file) = obj else { return unsupported("reading bytes from this object") };
    let mut file = file.borrow_mut();
    if file.closed || !file.reading || !file.binary {
        return unsupported("reading bytes from this file");
    }
    let data = Value::Bytes(Shared::from(remaining_file(&mut file)?));
    file.pos = file.data.len();
    Ok(data)
}

pub fn file_readline(obj: &Rc<Obj>) -> R<Option<Value>> {
    let Obj::File(file) = &**obj else { return unsupported("readline on non-file") };
    let mut file = readable_file(file, "readline")?;
    let binary = file.binary;
    let line_end = file.line_end;
    let line = read_file_slice(&mut file, |rest| whole_line(line_end, rest))?;
    Ok((!line.is_empty()).then(|| bytes_or_text(binary, line)))
}

/// A pure predicate can inspect the same slices as readline without allocating
/// a string per line. None declines before consuming any bytes.
pub(super) fn count_text_lines(obj: &Obj, mut matches: impl FnMut(&str) -> bool) -> Option<R<usize>> {
    let Obj::File(cell) = obj else { return None };
    let mut file = readable_file(cell, "iter").ok()?;
    if file.binary {
        return None;
    }
    let line_end = file.line_end;
    let mut count = 0usize;
    loop {
        match read_file_slice(&mut file, |rest| whole_line(line_end, rest)) {
            Ok([]) => return Some(Ok(count)),
            Ok(line) => count = count.wrapping_add(usize::from(matches(text_file_slice(line)))),
            Err(error) => return Some(Err(error)),
        }
    }
}

/// Read-only POSIX memory mapping with automatic `munmap` on drop.
#[derive(Debug)]
pub struct MappedFile {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the mapping is `PROT_READ` immutable and unmapped solely on `Drop`.
unsafe impl Send for MappedFile {}
// SAFETY: shared references only expose immutable `&[u8]`.
unsafe impl Sync for MappedFile {}

impl MappedFile {
    /// The first `len` bytes of the open file with this number, which is a regular file that is at
    /// least as long.
    pub fn map_read_only(file: i32, len: usize) -> Option<Self> {
        if len == 0 {
            return None;
        }
        // SAFETY: this maps new memory and leaves the program's own alone.
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, file, 0) };
        if ptr == libc::MAP_FAILED {
            return None;
        }
        // SAFETY: `ptr..ptr+len` is the mapping we just created.
        unsafe {
            let _ = libc::madvise(ptr, len, libc::MADV_SEQUENTIAL);
        }
        Some(Self { ptr: ptr.cast(), len })
    }

    pub const fn as_slice(&self) -> &[u8] {
        // SAFETY: `ptr` points to `len` valid readable bytes until `Drop`.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for MappedFile {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.len` come from a successful `libc::mmap` call.
        unsafe {
            let _ = libc::munmap(self.ptr.cast(), self.len);
        }
    }
}

/// Zero-copy backing buffer for parallel JSONL pre-scanning.
pub enum ScanBuf {
    Owned(Vec<u8>),
    Mapped { map: MappedFile, file: fs::File, translate: bool },
}

impl ScanBuf {
    pub const fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(vec) => vec.as_slice(),
            Self::Mapped { map, .. } => map.as_slice(),
        }
    }
}

impl std::ops::Deref for ScanBuf {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

/// Moves the full buffer of a readable text file out for zero-copy parallel pre-scanning.
/// Uses read-only `mmap` for large regular files (`>= 1 MB`) to skip kernel `read()` copies and
/// zero-page faults; returns `(buf, start_pos, needs_utf8_check, reject_cr)`.
/// Call [`restore_text_data`] once iteration finishes.
pub(super) fn take_text_data_for_scan(obj: &Obj) -> Option<(ScanBuf, usize, bool, bool)> {
    const MMAP_THRESHOLD: u64 = 1 << 20;
    let Obj::File(cell) = obj else { return None };
    let mut file = readable_file(cell, "iter").ok()?;
    if file.binary || file.line_end != LineEnd::Newline || file.fault.is_some() || file.kind == FileKind::Pipe {
        return None;
    }
    if file.pos == 0
        && let Some(rest_box) = file.rest.take()
    {
        if rest_box.errors.is_none()
            && let Ok(meta) = rest_box.file.metadata()
            && meta.is_file()
            && meta.len() >= MMAP_THRESHOLD
            && let Ok(len) = usize::try_from(meta.len())
            && let Some(map) = MappedFile::map_read_only(rest_box.file.as_raw_fd(), len)
        {
            let old = std::mem::take(&mut file.data);
            recycle_read_buf(old);
            let translate = rest_box.translate;
            return Some((ScanBuf::Mapped { map, file: rest_box.file, translate }, 0, true, translate));
        }
        file.rest = Some(rest_box);
    }
    load_rest(&mut file).ok()?;
    let pos = file.pos;
    let data = std::mem::take(&mut file.data);
    file.pos = 0;
    Some((ScanBuf::Owned(data), pos, false, false))
}

/// Restores a buffer previously moved out by [`take_text_data_for_scan`].
pub(super) fn restore_text_data(obj: &Obj, buf: ScanBuf, pos: usize) {
    if let Obj::File(cell) = obj {
        let mut file = cell.borrow_mut();
        match buf {
            ScanBuf::Owned(data) => {
                file.data = data;
                file.pos = pos;
            }
            ScanBuf::Mapped { map, file: mut raw_file, translate } => {
                file.data.clear();
                file.pos = 0;
                if pos < map.len {
                    drop(map);
                    if raw_file.seek(SeekFrom::Start(u64::try_from(pos).unwrap_or(u64::MAX))).is_ok() {
                        file.rest = Some(Box::new(Unread {
                            file: raw_file,
                            raw: Vec::new(),
                            binary: false,
                            errors: None,
                            translate,
                        }));
                    }
                } else {
                    file.rest = None;
                }
            }
        }
    }
}

fn int_size(count: usize) -> R<Value> {
    i64::try_from(count).map(Value::Int).map_err(|_| Ex::Unsupported("integer overflow".into()))
}

const fn text_file_slice(data: &[u8]) -> &str {
    // A text file's bytes were validated when opened. Reads split only at a
    // character boundary or immediately after an ASCII newline.
    unsafe { std::str::from_utf8_unchecked(data) }
}

fn bytes_or_text(binary: bool, data: &[u8]) -> Value {
    if binary { Value::Bytes(Shared::from(data)) } else { Value::str(text_file_slice(data)) }
}

pub fn file_method(interp: &mut Interp, obj: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let Obj::File(file) = &**obj else {
        return unsupported("file method");
    };
    reject_kw(kw, name)?;
    match name {
        "seek" => match args.as_slice() {
            [Value::Int(offset)] => seek(file, name, *offset, 0),
            [Value::Int(offset), Value::Int(whence)] => seek(file, name, *offset, *whence),
            _ => unsupported("arguments of seek()"),
        },
        "tell" if file.borrow().binary || file.borrow().kind == FileKind::Memory || !file.borrow().reading => {
            let [] = exact_args(args, name)?;
            seek(file, name, 0, 1)
        }
        "getvalue" if file.borrow().kind == FileKind::Memory => {
            let [] = exact_args(args, name)?;
            let file = file.borrow();
            if file.closed { Err(closed_error(&file, name)) } else { Ok(bytes_or_text(file.binary, &file.data)) }
        }
        "readline" | "readlines" if !args.is_empty() => unsupported(format!("the size of {name}()")),
        "read" | "readline" | "readlines" => {
            let mut file = readable_file(file, name)?;
            let binary = file.binary;
            let line_end = file.line_end;
            if name == "readlines" {
                let mut rest = remaining_file(&mut file)?;
                let mut lines = Vec::new();
                while !rest.is_empty() {
                    let (line, tail) = rest.split_at(file_line_len(line_end, rest));
                    lines.push(bytes_or_text(binary, line));
                    rest = tail;
                }
                file.pos = file.data.len();
                return Ok(Value::list(lines));
            }
            let size = if name == "read" {
                args.into_iter()
                    .next()
                    .filter(|v| !matches!(v, Value::None))
                    .map(|v| expect_int(&v, "size"))
                    .transpose()?
            } else {
                None
            };
            let data = read_file_slice(&mut file, |rest| match size {
                _ if name == "readline" => whole_line(line_end, rest),
                Some(n) if n >= 0 => {
                    let n = usize::try_from(n).unwrap_or(usize::MAX);
                    if binary { (n <= rest.len()).then_some(n) } else { characters(text_file_slice(rest), n) }
                }
                _ => None,
            })?;
            Ok(bytes_or_text(binary, data))
        }
        "write" => {
            let [data] = exact_args(args, name)?;
            file_write(obj, &data)
        }
        "writelines" => {
            let [data] = exact_args(args, name)?;
            for line in interp.collect_values(&data)? {
                file_write(obj, &line)?;
            }
            Ok(Value::None)
        }
        "close" | "flush" => {
            let mut file = file.borrow_mut();
            let result =
                if name == "close" { close_file(&mut file) } else { file.writer.as_mut().map_or(Ok(()), Write::flush) };
            result.map_err(|e| file_error(&file, &e))?;
            match &mut file.origin {
                Origin::Program(child) if name == "close" => super::process::popen_status(child),
                _ => Ok(Value::None),
            }
        }
        "fileno" if file.borrow().kind == FileKind::Disk => {
            let [] = exact_args(args, name)?;
            file_number(&mut file.borrow_mut())
        }
        "seekable" if !file.borrow().closed => Ok(Value::Bool(true)),
        "readable" | "writable" if file.borrow().kind == FileKind::Memory => Ok(Value::Bool(true)),
        "readable" | "writable" => Ok(Value::Bool(file.borrow().reading == (name == "readable"))),
        "__enter__" => Ok(Value::Obj(obj.clone())),
        _ => unsupported(format!("file method {name}")),
    }
}

/// `file.fileno()`. A file that is read is open only while its contents are fetched, so that it is
/// opened again for this.
fn file_number(file: &mut FileObj) -> R<Value> {
    if file.closed {
        return Err(closed_error(file, "fileno"));
    }
    if file.writer.is_none() && file.handle.is_none() {
        let fetched = u64::try_from(file.data.len()).unwrap_or(u64::MAX);
        let again = fs::File::open(&*file.path).and_then(|again| Ok((again.metadata()?, again)));
        let unchanged = |size: u64| if file.rest.is_some() { size >= fetched } else { size == fetched };
        match again {
            Ok((known, again)) if file.pos == 0 && known.is_file() && unchanged(known.len()) => {
                file.handle = Some(again);
            }
            _ => return unsupported("the number of a file that was read from"),
        }
    }
    let written = file.writer.as_ref().map(|writer| writer.get_ref().as_raw_fd());
    let number = written.or_else(|| file.handle.as_ref().map(AsRawFd::as_raw_fd));
    number.map_or_else(|| unsupported("the number of this file"), |number| Ok(Value::Int(number.into())))
}

pub fn path_attr(_interp: &Interp, p: &Text, name: &str) -> R<Option<Value>> {
    Ok(Some(match name {
        "name" => Value::str(name_of(p)),
        "suffix" => Value::str(suffix_of(name_of(p))),
        "suffixes" => {
            let n = name_of(p);
            let suffixes = if n.ends_with('.') {
                Vec::new()
            } else {
                n.trim_start_matches('.').split('.').skip(1).map(|s| Value::string(format!(".{s}"))).collect()
            };
            Value::list(suffixes)
        }
        "stem" => Value::str(stem_of(name_of(p))),
        "parent" => path_value(parent_of(p)),
        "parents" => Value::Obj(Rc::new(Obj::Parents(Value::tuple(
            std::iter::successors(Some(p.as_ref()), |&child| {
                let parent = parent_of(child);
                (parent != child).then_some(parent)
            })
            .skip(1)
            .map(path_value)
            .collect(),
        )))),
        "parts" => Value::tuple(path_parts(p).into_iter().map(Value::string).collect()),
        "anchor" | "root" => Value::str(anchor(p)),
        "drive" => Value::str(""),
        _ => return Ok(None),
    }))
}

fn metadata_test(path: &str, name: &str, follow: bool) -> Value {
    let meta = metadata(path, follow && !matches!(name, "islink" | "lexists" | "is_symlink")).ok();
    Value::Bool(meta.is_some_and(|m| match name {
        "isfile" | "is_file" => m.is_file(),
        "isdir" | "is_dir" => m.is_dir(),
        "islink" | "is_symlink" => m.file_type().is_symlink(),
        _ => true,
    }))
}

fn metadata(path: &str, follow: bool) -> std::io::Result<fs::Metadata> {
    if follow { fs::metadata(path) } else { fs::symlink_metadata(path) }
}

fn stat_at(path: &str, follow: bool) -> R<Value> {
    metadata(path, follow).map(|m| stat_value(&m)).map_err(|e| Interp::os_error(&e, path))
}

/// A file system change made by one call that either succeeds or changes nothing.
fn fs_change(interp: &mut Interp, path: &str, operation: impl FnOnce() -> std::io::Result<()>) -> R<Value> {
    interp.commit_after(|| operation().map(|()| Value::None).map_err(|e| Interp::os_error(&e, path)))
}

/// Where a file system operation failed: the error and the path it names.
pub type FsResult = Result<(), (std::io::Error, String)>;

fn fs_change_at(interp: &mut Interp, operation: impl FnOnce() -> FsResult) -> R<Value> {
    interp.commit()?;
    operation().map(|()| Value::None).map_err(|(e, path)| Interp::os_error(&e, &path))
}

/// `os.makedirs`: missing parents are created first, with the default mode. An error names the
/// first directory that could not be made, and counts those that need it.
fn make_dirs(path: &str, exist_ok: bool, mode: u32) -> Result<(), (std::io::Error, String, usize)> {
    let (mut head, mut tail) = split(path);
    if tail.is_empty() {
        (head, tail) = split(head);
    }
    if !head.is_empty() && !tail.is_empty() && fs::metadata(head).is_err() {
        match make_dirs(head, exist_ok, 0o777) {
            Err((e, ..)) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            result => result.map_err(|(error, path, inside)| (error, path, inside.saturating_add(1)))?,
        }
        if tail == "." {
            return Ok(());
        }
    }
    match create_dir(path, mode) {
        Err(e) if !(exist_ok && is_dir(path)) => Err((e, path.to_owned(), 0)),
        _ => Ok(()),
    }
}

/// `Path.mkdir`: the directory itself is tried first. Parents are created only when it reports that
/// they are missing, with the default mode.
fn path_mkdir(path: &str, (mode, parents): (u32, bool), exist_ok: bool) -> FsResult {
    match create_dir(path, mode) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && parents && parent_of(path) != path => {
            path_mkdir(parent_of(path), (0o777, true), true)?;
            path_mkdir(path, (mode, false), exist_ok)
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound && exist_ok && is_dir(path) => Ok(()),
        Err(e) => Err((e, path.to_owned())),
    }
}

fn rename(interp: &mut Interp, from: &str, to: &str) -> R<()> {
    interp.commit_after(|| fs::rename(from, to).map_err(|e| Interp::os_error2(&e, from, Some(to))))
}

/// How many positional arguments a method of `Path` takes at most.
fn path_arguments(name: &str) -> usize {
    match name {
        "joinpath" => usize::MAX,
        "open" => 5,
        "write_text" => 4,
        "read_text" | "mkdir" => 3,
        "touch" | "symlink_to" => 2,
        "write_bytes" | "unlink" | "rename" | "replace" | "hardlink_to" | "chmod" | "glob" | "rglob" | "resolve"
        | "with_name" | "with_stem" | "with_suffix" | "relative_to" | "is_relative_to" | "samefile" | "match"
        | "full_match" | "walk" => 1,
        _ => 0,
    }
}

pub fn path_method(interp: &mut Interp, p: &Text, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > path_arguments(name) {
        return Err(Interp::exc_inexact(ExcKind::TypeError, format!("{name}() takes fewer positional arguments")));
    }
    match name {
        "read_text" | "read_bytes" | "write_text" | "write_bytes" | "open" => path_io(interp, p, name, args, kw),
        "mkdir" | "touch" | "unlink" | "rmdir" | "rename" | "replace" | "symlink_to" | "hardlink_to" | "chmod" => {
            path_change(interp, p, name, args, kw)
        }
        "exists" | "is_file" | "is_dir" | "is_symlink" => {
            let follow = flag(&mut kw, "follow_symlinks", true);
            reject_kw(kw, name)?;
            Ok(metadata_test(p, name, follow))
        }
        "iterdir" | "glob" | "rglob" => path_iter(p, name, args, kw),
        "resolve" => {
            let strict = args.into_iter().next().or_else(|| take_kw(&mut kw, "strict")).is_some_and(|v| v.truthy());
            reject_kw(kw, name)?;
            if strict {
                let real = fs::canonicalize(p.as_ref()).or_else(|error| {
                    // The error names the first part that cannot be followed.
                    let full = absolute(p)?;
                    let mut parts = std::path::Path::new(&full).ancestors().collect::<Vec<_>>().into_iter().rev();
                    let Some(missing) = parts.find(|part| part.symlink_metadata().is_err()) else {
                        return unsupported("Path.resolve() that fails");
                    };
                    Err(Interp::os_error(&error, &missing.to_string_lossy()))
                })?;
                Ok(path_value(real.to_str().unwrap_or(p)))
            } else {
                Ok(path_value(&realpath(p)?))
            }
        }
        "absolute" => Ok(path_value(&absolute(p)?)),
        "expanduser" => Ok(path_value(&expanduser(interp, p)?)),
        "is_absolute" => Ok(Value::Bool(p.starts_with('/'))),
        "as_posix" | "__str__" | "__fspath__" => Ok(Value::Str(p.clone())),
        "as_uri" if !p.starts_with('/') => {
            Err(Interp::exc(ExcKind::ValueError, "relative paths can't be expressed as file URIs"))
        }
        "as_uri" => super::urls::file_url(p),
        "joinpath" => path_with(p.to_string(), args),
        "with_name" | "with_stem" | "with_suffix" => {
            let [part] = exact_args(args, name)?;
            let Value::Str(part) = part else { return unsupported(format!("Path.{name} without a string")) };
            path_with_name(p, name, part.to_string())
        }
        "relative_to" | "is_relative_to" => path_relative_to(p, name, args, kw),
        "stat" | "lstat" => {
            reject_kw(kw, name)?;
            raised_in(stat_at(p, name == "stat"), path_call(name))
        }
        "samefile" => {
            reject_kw(kw, name)?;
            let [other] = exact_args(args, name)?;
            let a = fs::metadata(p.as_ref()).map_err(|e| Interp::os_error(&e, p))?;
            let other = fspath(&path_with(String::new(), vec![other])?)?;
            let b = fs::metadata(&other).map_err(|e| Interp::os_error(&e, &other))?;
            Ok(Value::Bool(a.dev() == b.dev() && a.ino() == b.ino()))
        }
        "match" | "full_match" => unsupported("Path.match"),
        "walk" => unsupported("Path.walk"),
        _ => super::builtins::no_method(interp, &path_obj(p.clone()), name),
    }
}

fn path_io(interp: &mut Interp, path: &str, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    match name {
        "read_text" => {
            let encoding = args.next().or_else(|| take_kw(&mut kw, "encoding"));
            let errors = args.next().or_else(|| take_kw(&mut kw, "errors"));
            let newline = take_kw(&mut kw, "newline");
            reject_kw(kw, name)?;
            check_encoding(encoding)?;
            let errors = errors_arg(errors)?;
            let translate = !matches!(&newline, Some(Value::Str(s)) if matches!(&**s, "" | "\n"));
            if interp.strict {
                let data = raised_in(read_file(interp, path), path_call(name))?;
                return decode_text(data, errors.as_deref(), translate).map(Value::string);
            }
            let data = raised_in(read_path_bytes(interp, path), path_call(name))?;
            path_text(data, errors.as_deref(), translate)
        }
        "read_bytes" => {
            reject_kw(kw, name)?;
            raised_in(read_path_bytes(interp, path), path_call(name)).map(Value::Bytes)
        }
        "open" => {
            let mode = args.next().or_else(|| take_kw(&mut kw, "mode"));
            if args.len() > 0 {
                return unsupported("Path.open() with positional options");
            }
            let [encoding, errors, newline] = text_options(kw)?;
            let mode = match &mode {
                None => "r",
                Some(Value::Str(m)) => m,
                Some(_) => return unsupported("open mode type"),
            };
            raised_in(open_path(interp, path, mode, encoding, errors, newline.as_ref()), path_call(name))
        }
        "write_text" | "write_bytes" => {
            let data = args.next().or_else(|| take_kw(&mut kw, "data"));
            let encoding = args.next().or_else(|| take_kw(&mut kw, "encoding"));
            let _errors = args.next().or_else(|| take_kw(&mut kw, "errors"));
            let newline = args.next().or_else(|| take_kw(&mut kw, "newline"));
            reject_kw(kw, name)?;
            check_encoding(encoding)?;
            let data = data.map(|data| if name == "write_bytes" { super::bytearray::frozen(&data) } else { data });
            let (bytes, count) = match (name, &data) {
                ("write_text", Some(Value::Str(s))) => {
                    let bytes = match &newline {
                        Some(Value::Str(nl)) if !matches!(&**nl, "" | "\n") => {
                            Cow::Owned(s.replace('\n', nl).into_bytes())
                        }
                        _ => Cow::Borrowed(s.as_bytes()),
                    };
                    (bytes, super::builtins::char_len(s))
                }
                ("write_bytes", Some(Value::Bytes(b))) => (Cow::Borrowed(b.as_ref()), b.len()),
                ("write_text", Some(other)) => {
                    return Err(Interp::exc(
                        ExcKind::TypeError,
                        format!("data must be str, not {}", other.type_name()),
                    ));
                }
                (_, Some(other)) => {
                    return Err(Interp::exc_inexact(
                        ExcKind::TypeError,
                        format!("memoryview: a bytes-like object is required, not '{}'", other.type_name()),
                    ));
                }
                _ => return Err(Interp::exc_inexact(ExcKind::TypeError, "missing data argument")),
            };
            let count = int_size(count)?;
            let created = interp.commit_after(|| fs::File::create(path).map_err(|e| Interp::os_error(&e, path)));
            let mut file = raised_in(created, path_call(name))?;
            file.write_all(&bytes).map_err(|e| Interp::os_error(&e, path))?;
            Ok(count)
        }
        _ => unsupported("Path I/O method"),
    }
}

fn path_change(interp: &mut Interp, path: &str, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "mkdir" => {
            let mut args = args.into_iter();
            let mode = args.next().or_else(|| take_kw(&mut kw, "mode"));
            let parents = args.next().or_else(|| take_kw(&mut kw, "parents")).is_some_and(|v| v.truthy());
            let exist_ok = args.next().or_else(|| take_kw(&mut kw, "exist_ok")).is_some_and(|v| v.truthy());
            reject_kw(kw, name)?;
            let mode = mode_arg(mode.as_ref(), 0o777)?;
            let result = fs_change_at(interp, || path_mkdir(path, (mode, parents), exist_ok));
            // A parent that cannot be created fails in a nested call.
            let nested = matches!(&result, Err(Ex::Py(exc)) if !matches!(exc.attr("filename"), Some(Value::Str(name)) if &*name == path));
            if nested { result } else { raised_in(result, path_call(name)) }
        }
        "touch" => {
            let mut args = args.into_iter();
            let mode = mode_arg(args.next().or_else(|| take_kw(&mut kw, "mode")).as_ref(), 0o666)?;
            let exist_ok = args.next().or_else(|| take_kw(&mut kw, "exist_ok")).is_none_or(|v| v.truthy());
            reject_kw(kw, name)?;
            raised_in(fs_change(interp, path, || touch(path, exist_ok, mode)), path_call(name))
        }
        "unlink" => {
            let missing_ok =
                args.into_iter().next().or_else(|| take_kw(&mut kw, "missing_ok")).is_some_and(|v| v.truthy());
            reject_kw(kw, name)?;
            let removed = fs_change(interp, path, || match fs::remove_file(path) {
                Err(e) if missing_ok && e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => result,
            });
            raised_in(removed, path_call(name))
        }
        "rmdir" => {
            reject_kw(kw, name)?;
            raised_in(fs_change(interp, path, || fs::remove_dir(path)), path_call(name))
        }
        "rename" | "replace" => {
            reject_kw(kw, name)?;
            let [target] = exact_args(args, name)?;
            let target = fspath(&target).map_err(|error| match error {
                Ex::Py(exc) => Interp::exc_inexact(exc.kind, exc.text()),
                error @ Ex::Unsupported(_) => error,
            })?;
            raised_in(rename(interp, path, &target), path_call(name))?;
            Ok(path_value(&target))
        }
        "symlink_to" | "hardlink_to" => {
            let target = one_path(args, name)?;
            let linked = interp.commit_after(|| {
                let result = if name == "symlink_to" { symlink(&target, path) } else { fs::hard_link(&target, path) };
                result.map(|()| Value::None).map_err(|e| Interp::os_error2(&e, &target, Some(path)))
            });
            raised_in(linked, path_call(name))
        }
        "chmod" => {
            let [mode] = exact_args(args, name)?;
            let mode = expect_int(&mode, "mode")?;
            let bits = u32::try_from(mode.cast_unsigned() & u64::from(u32::MAX))
                .map_err(|_| Ex::Unsupported("chmod mode overflow".into()))?;
            fs_change(interp, path, || fs::set_permissions(path, fs::Permissions::from_mode(bits)))
        }
        _ => unsupported("Path mutation method"),
    }
}

fn already_exists() -> std::io::Error {
    std::io::Error::from_raw_os_error(libc::EEXIST)
}

fn touch(path: &str, exist_ok: bool, mode: u32) -> std::io::Result<()> {
    if fs::metadata(path).is_err() {
        return fs::OpenOptions::new().create(true).append(true).mode(mode).open(path).map(drop);
    }
    if !exist_ok {
        return Err(already_exists());
    }
    let times =
        fs::FileTimes::new().set_modified(std::time::SystemTime::now()).set_accessed(std::time::SystemTime::now());
    fs::File::options().append(true).open(path)?.set_times(times)
}

fn path_iter(root: &str, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let items = if name == "iterdir" {
        reject_kw(kw, name)?;
        Vec::from_iter(raised_in(list_dir(root), path_call(name))?.into_iter().map(|n| path_value(&join_raw(root, &n))))
    } else {
        let case_sensitive = take_kw(&mut kw, "case_sensitive");
        let recurse = flag(&mut kw, "recurse_symlinks", false);
        reject_kw(kw, name)?;
        if case_sensitive.is_some_and(|v| !matches!(v, Value::None)) || recurse {
            return unsupported("glob options");
        }
        let pattern = one_path(args, name)?;
        let pattern = if name == "rglob" { join_raw("**", &pattern) } else { pattern };
        return Ok(Interp::make_iter(path_glob_iter(root, &pattern)?));
    };
    Ok(Interp::make_iter(Iter::Values(items.into_iter(), "generator")))
}

fn path_with_name(path: &Text, method: &str, arg: String) -> R<Value> {
    let name = name_of(path);
    if name.is_empty() && !arg.is_empty() {
        return Err(Interp::exc(
            ExcKind::ValueError,
            format!("{} has an empty name", path_obj(path.clone()).repr_string()),
        ));
    }
    let name = match method {
        "with_name" if arg.is_empty() || arg.contains('/') || arg == "." => {
            return Err(Interp::exc(ExcKind::ValueError, format!("Invalid name {}", Value::str(&arg).repr_string())));
        }
        "with_name" => arg,
        "with_stem" if arg.is_empty() || arg.contains('/') => return unsupported("an invalid stem"),
        "with_stem" => format!("{arg}{}", suffix_of(name)),
        _ if !arg.is_empty() && (!arg.starts_with('.') || arg == "." || arg.contains('/')) => {
            return Err(Interp::exc(ExcKind::ValueError, format!("Invalid suffix {}", Value::str(&arg).repr_string())));
        }
        _ if name.is_empty() => return unsupported("the suffix of a path without a name"),
        _ => format!("{}{arg}", stem_of(name)),
    };
    Ok(path_value(&join_raw(parent_of(path), &name)))
}

fn path_relative_to(path: &str, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let walk_up = flag(&mut kw, "walk_up", false);
    reject_kw(kw, name)?;
    let [arg] = args.try_into().map_err(|_| Ex::Unsupported("relative_to options".into()))?;
    if walk_up {
        return unsupported("relative_to options");
    }
    let (Value::Str(_) | Value::Obj(_)) = arg else { return unsupported(format!("Path.{name} of no path")) };
    let other = normalize(&fspath(&arg)?);
    let mine = path_parts(path);
    let theirs = path_parts(&other);
    let rest = mine.strip_prefix(theirs.as_slice()).filter(|_| other != "." || !path.starts_with('/'));
    if name == "is_relative_to" {
        return Ok(Value::Bool(rest.is_some()));
    }
    let rest = rest.ok_or_else(|| {
        Interp::exc(
            ExcKind::ValueError,
            format!("{} is not in the subpath of {}", Value::str(path).repr_string(), Value::str(&other).repr_string()),
        )
    })?;
    Ok(path_value(&rest.join("/")))
}

fn mtime(meta: &fs::Metadata) -> f64 {
    timestamp(meta.mtime(), meta.mtime_nsec())
}

fn timestamp(seconds: i64, nanos: i64) -> f64 {
    let (seconds, nanos): (f64, f64) = (seconds.as_(), nanos.as_());
    seconds + nanos / 1e9
}

pub fn stat_value(meta: &fs::Metadata) -> Value {
    let times =
        [(meta.atime(), meta.atime_nsec()), (meta.mtime(), meta.mtime_nsec()), (meta.ctime(), meta.ctime_nsec())];
    let [accessed, modified, changed] = times.map(|(seconds, _)| Value::Int(seconds));
    let unsigned =
        |number: u64| i64::try_from(number).map_or_else(|_| Value::BigInt(Rc::new(number.into())), Value::Int);
    let mut hidden = Vec::with_capacity(10);
    hidden.extend(times.map(|(seconds, nanos)| Value::Float(timestamp(seconds, nanos))));
    hidden.extend(times.map(|(seconds, nanos)| {
        let nanos = i128::from(seconds).saturating_mul(1_000_000_000).saturating_add(i128::from(nanos));
        i64::try_from(nanos).map_or_else(|_| Value::BigInt(Rc::new(nanos.into())), Value::Int)
    }));
    hidden.extend([meta.blksize(), meta.blocks(), meta.rdev()].map(unsigned));
    let items = [
        Value::Int(i64::from(meta.mode())),
        unsigned(meta.ino()),
        unsigned(meta.dev()),
        unsigned(meta.nlink()),
        Value::Int(i64::from(meta.uid())),
        Value::Int(i64::from(meta.gid())),
        unsigned(meta.len()),
        accessed,
        modified,
        changed,
    ];
    super::named::stat(items, hidden)
}

pub fn list_dir(path: &str) -> R<Vec<String>> {
    fs::read_dir(path)
        .map_err(|e| Interp::os_error(&e, path))?
        .map(|entry| entry.map_err(|e| Interp::os_error(&e, path)).and_then(|e| entry_name(&e)))
        .collect()
}

fn entry_name(entry: &fs::DirEntry) -> R<String> {
    entry.file_name().into_string().map_err(|_| Ex::Unsupported("non-UTF-8 file names".into()))
}

struct DirEntry {
    name: String,
    is_dir: bool,
}

fn scandir(path: &str) -> R<Vec<DirEntry>> {
    Ok(scan_walk_dir(path)?.unwrap_or_default())
}

fn scan_walk_dir(path: &str) -> R<Option<Vec<DirEntry>>> {
    let mut entries = Vec::new();
    let found = visit_dir(path, true, |name, is_dir, _| {
        entries.push(DirEntry { name: name.to_owned(), is_dir });
        Ok(())
    })?;
    Ok(found.then_some(entries))
}

fn visit_dir(path: &str, follow_symlinks: bool, mut on_entry: impl FnMut(&str, bool, bool) -> R<()>) -> R<bool> {
    visit_dir_bytes(path, follow_symlinks, |name_bytes, is_dir, is_dir_nofollow| {
        let name = std::str::from_utf8(name_bytes).map_err(|_| Ex::Unsupported("non-UTF-8 file names".into()))?;
        on_entry(name, is_dir, is_dir_nofollow)
    })
}

/// Calls `on_entry(name_bytes, is_dir, is_dir_nofollow)` for every entry in `path` (excluding `.`
/// and `..`). Callers only validate UTF-8 for entries they actually keep.
/// Returns `Ok(false)` when `path` cannot be opened as a directory.
#[cfg(target_os = "linux")]
fn visit_dir_bytes(path: &str, follow_symlinks: bool, mut on_entry: impl FnMut(&[u8], bool, bool) -> R<()>) -> R<bool> {
    struct DirFd(libc::c_int);
    impl Drop for DirFd {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an open directory fd owned solely by this guard.
            unsafe {
                libc::close(self.0);
            }
        }
    }

    const BUF_LEN: usize = 64 * 1024;
    let Ok(c_path) = std::ffi::CString::new(dot_if_empty(path)) else {
        return Ok(false);
    };
    // SAFETY: `c_path` is a valid NUL-terminated string.
    let raw_fd =
        unsafe { libc::openat(libc::AT_FDCWD, c_path.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if raw_fd < 0 {
        return Ok(false);
    }
    let fd = DirFd(raw_fd);
    let reclen_off = std::mem::offset_of!(libc::dirent64, d_reclen);
    let type_off = std::mem::offset_of!(libc::dirent64, d_type);
    let name_off = std::mem::offset_of!(libc::dirent64, d_name);
    let stat_dir = |name_ptr: *const libc::c_char, flags: libc::c_int| -> Option<u32> {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `fd.0` is an open directory fd and `name_ptr` is NUL-terminated inside `buf`.
        let rc = unsafe { libc::fstatat(fd.0, name_ptr, st.as_mut_ptr(), flags) };
        if rc == 0 {
            // SAFETY: `fstatat` succeeded and initialized `st`.
            Some(unsafe { st.assume_init().st_mode } & libc::S_IFMT)
        } else {
            None
        }
    };

    thread_local! {
        static BUF: RefCell<Vec<u8>> = RefCell::new(vec![0_u8; BUF_LEN]);
    }
    let mut reused = BUF.with(|cell| cell.try_borrow_mut().ok().map(|mut slot| std::mem::take(&mut *slot)));
    let mut buf = reused.take().unwrap_or_else(|| vec![0_u8; BUF_LEN]);
    let from_pool = !buf.is_empty();
    if buf.len() < BUF_LEN {
        buf.resize(BUF_LEN, 0);
    }
    let result = (|| -> R<()> {
        loop {
            // SAFETY: `fd.0` is open and `buf` is valid writable memory of length `buf.len()`.
            let nread = unsafe { libc::syscall(libc::SYS_getdents64, fd.0, buf.as_mut_ptr(), buf.len()) };
            if nread <= 0 {
                break;
            }
            let Ok(filled) = usize::try_from(nread) else {
                break;
            };
            let mut offset = 0_usize;
            while offset < filled {
                let Some(header_buf) = buf.get(offset..filled) else { break };
                let Some(reclen_bytes) = header_buf.get(reclen_off..reclen_off.saturating_add(2)) else { break };
                let [r0, r1] = *reclen_bytes else { break };
                let reclen = usize::from(u16::from_ne_bytes([r0, r1]));
                if reclen == 0 {
                    break;
                }
                let entry_end = offset.saturating_add(reclen).min(filled);
                let Some(entry_buf) = buf.get(offset..entry_end) else { break };
                let d_type = entry_buf.get(type_off).copied().unwrap_or(libc::DT_UNKNOWN);
                let Some(name_tail) = entry_buf.get(name_off..) else { break };
                let name_len = name_tail.iter().position(|&b| b == 0).unwrap_or(name_tail.len());
                let Some(name_bytes) = name_tail.get(..name_len) else { break };
                if !matches!(name_bytes, b"." | b"..") {
                    // SAFETY: `name_tail` is inside `buf` and NUL-terminated by the kernel.
                    let name_ptr = name_tail.as_ptr().cast::<libc::c_char>();
                    let (is_dir, is_dir_nofollow) = match d_type {
                        libc::DT_DIR => (true, true),
                        libc::DT_LNK => {
                            let is_dir = follow_symlinks && stat_dir(name_ptr, 0) == Some(libc::S_IFDIR);
                            (is_dir, false)
                        }
                        libc::DT_UNKNOWN => match stat_dir(name_ptr, libc::AT_SYMLINK_NOFOLLOW) {
                            Some(libc::S_IFDIR) => (true, true),
                            Some(libc::S_IFLNK) if follow_symlinks => {
                                (stat_dir(name_ptr, 0) == Some(libc::S_IFDIR), false)
                            }
                            _ => (false, false),
                        },
                        _ => (false, false),
                    };
                    on_entry(name_bytes, is_dir, is_dir_nofollow)?;
                }
                offset = entry_end;
            }
        }
        Ok(())
    })();
    if from_pool {
        BUF.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                *slot = buf;
            }
        });
    }
    result.map(|()| true)
}

#[cfg(not(target_os = "linux"))]
fn visit_dir_bytes(path: &str, follow_symlinks: bool, mut on_entry: impl FnMut(&[u8], bool, bool) -> R<()>) -> R<bool> {
    let Ok(entries) = fs::read_dir(dot_if_empty(path)) else {
        return Ok(false);
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry_name(&entry)?;
        let file_type = entry.file_type().ok();
        let is_dir_nofollow = file_type.is_some_and(|t| t.is_dir());
        let is_dir = is_dir_nofollow
            || (follow_symlinks
                && file_type.is_some_and(|t| t.is_symlink())
                && fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()));
        on_entry(name.as_bytes(), is_dir, is_dir_nofollow)?;
    }
    Ok(true)
}

pub fn has_magic(s: &str) -> bool {
    s.contains(['*', '?', '['])
}

/// Translate one fnmatch pattern into an anchored regex.
pub fn fnmatch_regex(mut pattern: &str) -> String {
    let mut out = String::from("(?s)^");
    while let Some(c) = pattern.chars().next() {
        pattern = pattern.get(c.len_utf8()..).unwrap_or_default();
        match c {
            '*' => {
                pattern = pattern.trim_start_matches('*');
                out.push_str(".*");
            }
            '?' => out.push('.'),
            '[' => {
                if let Some((class, rest)) = glob_class(pattern) {
                    out.push_str(&class);
                    pattern = rest;
                } else {
                    out.push_str("\\[");
                }
            }
            other => out.push_str(&fancy_regex::escape(&other.to_string())),
        }
    }
    out.push('$');
    out
}

fn glob_class(pattern: &str) -> Option<(String, &str)> {
    let body = pattern.strip_prefix('!').unwrap_or(pattern);
    let negated = body.len() != pattern.len();
    let search = body.strip_prefix(']').unwrap_or(body);
    let (_, rest) = search.split_once(']')?;
    let end = body.len().saturating_sub(rest.len().saturating_add(1));
    let body = body.get(..end)?;
    let mut class = String::from(if negated { "[^" } else { "[" });
    for ch in body.chars() {
        if matches!(ch, '\\' | '[' | ']' | '^' | '&' | '~') {
            class.push('\\');
        }
        class.push(ch);
    }
    class.push(']');
    Some((class, rest))
}

/// Fast matcher for `fnmatch`/`glob` patterns. Wildcard-only patterns avoid compiling a full
/// `regex_automata` lazy DFA (and allocating its 2 MB cache).
#[derive(Clone, Debug)]
pub enum GlobPattern {
    Any,
    Literal(String),
    Prefix(String),
    Suffix(String),
    PrefixSuffix(String, String),
    Contains(GlobNeedle),
    Parts(String, Vec<GlobNeedle>, String),
    Regex(std::sync::Arc<regex_automata::meta::Regex>),
}

#[derive(Clone, Debug)]
pub enum GlobNeedle {
    Byte(u8),
    Bytes(std::sync::Arc<memchr::memmem::Finder<'static>>),
}

impl GlobNeedle {
    fn new(text: &str) -> Self {
        if let &[byte] = text.as_bytes() {
            Self::Byte(byte)
        } else {
            Self::Bytes(std::sync::Arc::new(memchr::memmem::Finder::new(text.as_bytes()).into_owned()))
        }
    }

    fn find(&self, hay: &[u8]) -> Option<usize> {
        match self {
            Self::Byte(byte) => memchr::memchr(*byte, hay),
            Self::Bytes(finder) => finder.find(hay),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Byte(_) => 1,
            Self::Bytes(finder) => finder.needle().len(),
        }
    }
}

impl GlobPattern {
    pub fn compile(pattern: &str, kind: &str) -> R<Self> {
        if !pattern.contains(['?', '[']) {
            if !pattern.contains('*') {
                return Ok(Self::Literal(pattern.to_string()));
            }
            let parts: Vec<&str> = pattern.split('*').collect();
            let first = parts.first().copied().unwrap_or_default();
            let last = parts.last().copied().unwrap_or_default();
            let middle: Vec<GlobNeedle> = parts
                .get(1..parts.len().saturating_sub(1))
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|p| !p.is_empty())
                .map(GlobNeedle::new)
                .collect();
            if middle.is_empty() {
                return Ok(match (first.is_empty(), last.is_empty()) {
                    (true, true) => Self::Any,
                    (false, true) => Self::Prefix(first.to_string()),
                    (true, false) => Self::Suffix(last.to_string()),
                    (false, false) => Self::PrefixSuffix(first.to_string(), last.to_string()),
                });
            }
            if first.is_empty()
                && last.is_empty()
                && let [needle] = middle.as_slice()
            {
                return Ok(Self::Contains(needle.clone()));
            }
            return Ok(Self::Parts(first.to_string(), middle, last.to_string()));
        }
        let regex =
            super::re::engine(&fnmatch_regex(pattern)).map_err(|_| Ex::Unsupported(format!("{kind} pattern")))?;
        Ok(Self::Regex(std::sync::Arc::new(regex)))
    }

    pub fn is_match(&self, name: &str) -> bool {
        self.is_match_bytes(name.as_bytes()).unwrap_or_else(|| match self {
            Self::Regex(regex) => regex.is_match(name),
            _ => false,
        })
    }

    /// Matches raw UTF-8/filename bytes without validating UTF-8 for wildcard-only patterns.
    /// Returns `None` when a regex engine is required.
    pub fn is_match_bytes(&self, name: &[u8]) -> Option<bool> {
        Some(match self {
            Self::Any => true,
            Self::Literal(lit) => name == lit.as_bytes(),
            Self::Prefix(prefix) => name.starts_with(prefix.as_bytes()),
            Self::Suffix(suffix) => name.ends_with(suffix.as_bytes()),
            Self::PrefixSuffix(prefix, suffix) => {
                let (p, s) = (prefix.as_bytes(), suffix.as_bytes());
                name.len() >= p.len().saturating_add(s.len()) && name.starts_with(p) && name.ends_with(s)
            }
            Self::Contains(needle) => needle.find(name).is_some(),
            Self::Parts(first, middle, last) => {
                let Some(rest) = name.strip_prefix(first.as_bytes()) else { return Some(false) };
                let Some(mut rest) = rest.strip_suffix(last.as_bytes()) else { return Some(false) };
                for needle in middle {
                    let Some(pos) = needle.find(rest) else { return Some(false) };
                    let Some(next) = rest.get(pos.saturating_add(needle.len())..) else { return Some(false) };
                    rest = next;
                }
                true
            }
            Self::Regex(_) => return None,
        })
    }
}

/// A compiled fnmatch pattern. Compiled patterns are kept, as `CPython` caches them, because
/// a recursive glob matches the same part in every directory it visits.
fn glob_matcher(pattern: &str, kind: &str) -> R<GlobPattern> {
    thread_local! {
        static MATCHERS: RefCell<std::collections::HashMap<String, GlobPattern, super::value::Hasher64>> = RefCell::default();
    }
    if let Some(matcher) = MATCHERS.with_borrow(|cache| cache.get(pattern).cloned()) {
        return Ok(matcher);
    }
    let matcher = GlobPattern::compile(pattern, kind)?;
    MATCHERS.with_borrow_mut(|cache| {
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(pattern.to_string(), matcher.clone());
    });
    Ok(matcher)
}

pub fn fnmatch(name: &str, pattern: &str) -> R<bool> {
    Ok(glob_matcher(pattern, "fnmatch")?.is_match(name))
}

/// What `Path.glob` does to each selected path before yielding it.
#[derive(Debug)]
struct GlobOutput {
    strip_dot: bool,
    trailing_slash: bool,
    trim_recursive: bool,
    anchor_len: usize,
}

impl GlobOutput {
    fn finish(&self, mut path: String) -> R<String> {
        if self.strip_dot {
            path = path.strip_prefix("./").ok_or_else(|| Ex::Unsupported("invalid glob path".into()))?.to_string();
        }
        if self.trailing_slash || (self.trim_recursive && path.len() > self.anchor_len && path.ends_with('/')) {
            path.pop();
        }
        if path.is_empty() {
            // Path('') is the current directory.
            path.push('.');
        }
        Ok(path)
    }
}

type GlobPrefetch = Result<(Vec<String>, Vec<WalkDir>), String>;

#[derive(Debug)]
struct WalkDir {
    path: String,
    cached: Option<Vec<String>>,
    /// Order-preserving parallel prefetch result, consumed only when this directory is popped.
    prefetched: Option<GlobPrefetch>,
}

impl WalkDir {
    const fn new(path: String, cached: Option<Vec<String>>) -> Self {
        Self { path, cached, prefetched: None }
    }
}

/// A `Path.glob` that starts with `**`, walked one directory at a time as `CPython`'s
/// generators do, so a loop that stops early does not walk the whole tree.
/// Each queued directory optionally carries the subdirectory names already discovered while
/// matching its entries, avoiding a second `getdents64` scan per directory.
#[derive(Debug)]
pub struct GlobWalk {
    rest: Vec<String>,
    single_matcher: Option<GlobPattern>,
    stack: Vec<WalkDir>,
    queue: std::collections::VecDeque<String>,
    output: GlobOutput,
    skip_parts: Vec<Box<[u8]>>,
}

/// Prefetches up to `max_dirs` un-scanned directories from the top of `stack` in parallel without
/// altering exact DFS traversal or error order.
fn prefetch_glob_wave(rest: &[&str], matcher: Option<&GlobPattern>, stack: &mut [WalkDir], max_dirs: usize) {
    if stack.last().is_none_or(|top| top.prefetched.is_some()) {
        return;
    }
    let mut indices = smallvec::SmallVec::<[usize; 32]>::new();
    for (idx, item) in stack.iter().enumerate().rev() {
        if item.prefetched.is_none() {
            indices.push(idx);
            if indices.len() >= max_dirs {
                break;
            }
        }
    }
    if indices.len() < 4 {
        return;
    }
    let work: Vec<(&str, Option<&[String]>)> = indices
        .iter()
        .filter_map(|&idx| stack.get(idx).map(|item| (item.path.as_str(), item.cached.as_deref())))
        .collect();
    let results = super::pool::parallel_map(&work, |(dir, cached)| {
        let mut local_found = Vec::new();
        let mut local_sub = Vec::new();
        let owned_cached = cached.map(<[String]>::to_vec);
        match recursive_step(rest, matcher, dir, owned_cached, &[], &mut local_found, &mut local_sub) {
            Ok(()) => Ok((local_found, local_sub)),
            Err(Ex::Unsupported(msg)) => Err(msg),
            Err(_) => Err("glob walk error".to_string()),
        }
    });
    for (idx, res) in indices.into_iter().zip(results) {
        if let Some(slot) = stack.get_mut(idx) {
            slot.prefetched = Some(res);
        }
    }
}

fn path_has_skip_part(path: &str, skip_parts: &[Box<[u8]>]) -> bool {
    !skip_parts.is_empty() && path.split('/').any(|seg| skip_parts.iter().any(|s| s.as_ref() == seg.as_bytes()))
}

impl GlobWalk {
    /// Installs directory/path segment names that are guaranteed to be skipped by the caller's
    /// `if any(seg in p.parts for seg in (...)): continue` guard, avoiding descending into them.
    pub fn set_skip_parts(&mut self, skip_parts: Vec<Box<[u8]>>) {
        if skip_parts.is_empty() {
            return;
        }
        if self.stack.first().is_some_and(|root| path_has_skip_part(&root.path, &skip_parts)) {
            self.queue.clear();
            self.stack.clear();
            return;
        }
        self.queue.retain(|p| !path_has_skip_part(p, &skip_parts));
        if let Some(top) = self.stack.last_mut()
            && let Some(cached) = top.cached.as_mut()
        {
            cached.retain(|name| !skip_parts.iter().any(|s| s.as_ref() == name.as_bytes()));
        }
        self.skip_parts = skip_parts;
    }

    pub fn next_value(&mut self) -> R<Option<Value>> {
        loop {
            if let Some(path) = self.queue.pop_front() {
                if path_has_skip_part(&path, &self.skip_parts) {
                    continue;
                }
                return Ok(Some(path_obj(Text::from(self.output.finish(path)?))));
            }
            let Some(item) = self.stack.pop() else { return Ok(None) };
            if path_has_skip_part(&item.path, &self.skip_parts) {
                continue;
            }
            let rest: Vec<&str> = self.rest.iter().map(String::as_str).collect();
            let mut found = Vec::new();
            recursive_step(
                &rest,
                self.single_matcher.as_ref(),
                &item.path,
                item.cached,
                &self.skip_parts,
                &mut found,
                &mut self.stack,
            )?;
            self.queue.extend(found);
        }
    }
}

/// Port of `CPython` 3.15's `_GlobberBase` for pathlib, including its traversal order.
fn glob_parts(pattern: &str) -> R<(Vec<&str>, GlobOutput)> {
    if pattern.starts_with('/') {
        return Err(Interp::exc(ExcKind::NotImplementedError, "Non-relative patterns are unsupported"));
    }
    let mut parts: Vec<_> = pattern.split('/').filter(|p| !matches!(*p, "" | ".")).collect();
    if parts.is_empty() {
        return Err(Interp::exc(
            ExcKind::ValueError,
            format!("Unacceptable pattern: {}", Value::str(pattern).repr_string()),
        ));
    }
    let trailing_slash = pattern.ends_with('/');
    if trailing_slash {
        parts.push("");
    }
    let trim_recursive = parts.last() == Some(&"**");
    Ok((parts, GlobOutput { strip_dot: false, trailing_slash, trim_recursive, anchor_len: 0 }))
}

fn glob_start(root: &str) -> String {
    if root.is_empty() { "/".into() } else { os_join(root, "") }
}

fn path_glob_iter(root: &str, pattern: &str) -> R<Iter> {
    let (parts, mut output) = glob_parts(pattern)?;
    output.strip_dot = root == ".";
    output.anchor_len = anchor(root).len();
    let start = glob_start(root);
    if parts.first() == Some(&"**") {
        let rest: Vec<String> = parts.iter().skip_while(|p| **p == "**").map(|p| (*p).to_string()).collect();
        let rest_refs: Vec<&str> = rest.iter().map(String::as_str).collect();
        let single_matcher = single_glob_matcher(&rest_refs)?;
        let mut first = Vec::new();
        let cached = select_collecting_subdirs(&rest_refs, single_matcher.as_ref(), &start, false, &[], &mut first)?;
        let walk = GlobWalk {
            rest,
            single_matcher,
            stack: vec![WalkDir::new(start, cached)],
            queue: first.into(),
            output,
            skip_parts: Vec::new(),
        };
        return Ok(Iter::Glob(Box::new(walk)));
    }
    let mut out = Vec::new();
    select(&parts, &start, false, &mut out)?;
    let items = out.into_iter().map(|path| Ok(path_obj(Text::from(output.finish(path)?)))).collect::<R<Vec<_>>>()?;
    Ok(Iter::Values(items.into_iter(), "map"))
}

fn single_glob_matcher(parts: &[&str]) -> R<Option<GlobPattern>> {
    if let &[part] = parts
        && has_magic(part)
        && part != "**"
        && part != "*"
    {
        return glob_matcher(part, "glob").map(Some);
    }
    Ok(None)
}

fn match_entry_bytes(matcher: Option<&GlobPattern>, name_bytes: &[u8]) -> R<bool> {
    let Some(matcher) = matcher else { return Ok(true) };
    if let Some(matched) = matcher.is_match_bytes(name_bytes) {
        return Ok(matched);
    }
    let name = std::str::from_utf8(name_bytes).map_err(|_| Ex::Unsupported("non-UTF-8 file names".into()))?;
    Ok(matcher.is_match(name))
}

fn select_collecting_subdirs(
    parts: &[&str],
    single_matcher: Option<&GlobPattern>,
    path: &str,
    exists: bool,
    skip_parts: &[Box<[u8]>],
    out: &mut Vec<String>,
) -> R<Option<Vec<String>>> {
    if let &[part] = parts
        && has_magic(part)
        && part != "**"
    {
        let mut subdirs = Vec::new();
        let found = visit_dir_bytes(path, false, |name_bytes, _, is_dir_nofollow| {
            if !skip_parts.is_empty() && skip_parts.iter().any(|s| s.as_ref() == name_bytes) {
                return Ok(());
            }
            let matched = match_entry_bytes(single_matcher, name_bytes)?;
            if matched || is_dir_nofollow {
                let name =
                    std::str::from_utf8(name_bytes).map_err(|_| Ex::Unsupported("non-UTF-8 file names".into()))?;
                if matched {
                    out.push(os_join(path, name));
                }
                if is_dir_nofollow {
                    subdirs.push(name.to_owned());
                }
            }
            Ok(())
        })?;
        return Ok(found.then_some(subdirs));
    }
    select(parts, path, exists, out)?;
    Ok(None)
}

fn select(parts: &[&str], path: &str, exists: bool, out: &mut Vec<String>) -> R<()> {
    let Some((&part, rest)) = parts.split_first() else {
        if exists || fs::symlink_metadata(path).is_ok() {
            out.push(path.to_string());
        }
        return Ok(());
    };
    if part == "**" {
        let rest = rest.iter().position(|p| *p != "**").and_then(|i| rest.get(i..)).unwrap_or_default();
        select_recursive(rest, path, exists, out)?;
    } else if matches!(part, "" | "." | "..") {
        let slash = if rest.is_empty() { "" } else { "/" };
        select(rest, &format!("{path}{part}{slash}"), exists, out)?;
    } else if has_magic(part) {
        let matcher = (part != "*").then(|| glob_matcher(part, "glob")).transpose()?;
        if rest.is_empty() {
            visit_dir_bytes(path, false, |name_bytes, _, _| {
                if match_entry_bytes(matcher.as_ref(), name_bytes)? {
                    let name =
                        std::str::from_utf8(name_bytes).map_err(|_| Ex::Unsupported("non-UTF-8 file names".into()))?;
                    out.push(os_join(path, name));
                }
                Ok(())
            })?;
        } else {
            for entry in scandir(path)? {
                if !matcher.as_ref().is_none_or(|m| m.is_match(&entry.name)) {
                    continue;
                }
                if entry.is_dir {
                    let mut child = os_join(path, &entry.name);
                    child.push('/');
                    select(rest, &child, true, out)?;
                }
            }
        }
    } else {
        let literal_count = rest.iter().take_while(|p| !has_magic(p)).count();
        let Some((literal_parts, rest)) = rest.split_at_checked(literal_count) else {
            return unsupported("invalid glob components");
        };
        let mut next = format!("{path}{part}");
        for component in literal_parts {
            next.push('/');
            next.push_str(component);
        }
        if !rest.is_empty() {
            next.push('/');
        }
        select(rest, &next, false, out)?;
    }
    Ok(())
}

fn select_recursive(rest: &[&str], path: &str, exists: bool, out: &mut Vec<String>) -> R<()> {
    let single_matcher = single_glob_matcher(rest)?;
    let cached = select_collecting_subdirs(rest, single_matcher.as_ref(), path, exists, &[], out)?;
    let mut stack = vec![WalkDir::new(path.to_string(), cached)];
    while !stack.is_empty() {
        if stack.len() >= 4 && super::pool::max_threads() > 1 {
            prefetch_glob_wave(rest, single_matcher.as_ref(), &mut stack, 32);
        }
        let Some(item) = stack.pop() else { break };
        match item.prefetched {
            Some(Ok((local_found, local_sub))) => {
                out.extend(local_found);
                stack.extend(local_sub);
            }
            Some(Err(msg)) => return Err(Ex::Unsupported(msg)),
            None => recursive_step(rest, single_matcher.as_ref(), &item.path, item.cached, &[], out, &mut stack)?,
        }
    }
    Ok(())
}

/// One directory of a `**` walk: its matches, and its subdirectories pushed to walk next.
fn recursive_step(
    rest: &[&str],
    single_matcher: Option<&GlobPattern>,
    dir: &str,
    cached: Option<Vec<String>>,
    skip_parts: &[Box<[u8]>],
    out: &mut Vec<String>,
    stack: &mut Vec<WalkDir>,
) -> R<()> {
    let mut visit_child = |name: &str, is_dir_nofollow: bool| -> R<()> {
        if !skip_parts.is_empty() && skip_parts.iter().any(|s| s.as_ref() == name.as_bytes()) {
            return Ok(());
        }
        if rest.is_empty() || is_dir_nofollow {
            let mut child = os_join(dir, name);
            let child_cached = if rest.is_empty() {
                out.push(child.clone());
                None
            } else {
                child.push('/');
                select_collecting_subdirs(rest, single_matcher, &child, true, skip_parts, out)?
            };
            if is_dir_nofollow {
                stack.push(WalkDir::new(child, child_cached));
            }
        }
        Ok(())
    };
    if let Some(subdirs) = cached {
        for name in subdirs {
            visit_child(&name, true)?;
        }
        return Ok(());
    }
    visit_dir(dir, false, |name, _, is_dir_nofollow| visit_child(name, is_dir_nofollow))?;
    Ok(())
}

pub fn os_join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        b.to_string()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

fn split(path: &str) -> (&str, &str) {
    let Some((head, tail)) = path.rsplit_once('/') else { return ("", path) };
    let trimmed = head.trim_end_matches('/');
    if trimmed.is_empty() {
        (path.get(..path.len().saturating_sub(tail.len())).unwrap_or_default(), tail)
    } else {
        (trimmed, tail)
    }
}

const fn dot_if_empty(s: &str) -> &str {
    if s.is_empty() { "." } else { s }
}

fn is_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn recursive_names(dirname: &str, prefix: &str, dironly: bool, hidden: bool, out: &mut Vec<String>) -> R<()> {
    for entry in scandir(dirname)? {
        if (!dironly || entry.is_dir) && (hidden || !entry.name.starts_with('.')) {
            let relative = os_join(prefix, &entry.name);
            let path = os_join(dirname, &entry.name);
            out.push(relative.clone());
            recursive_names(&path, &relative, dironly, hidden, out)?;
        }
    }
    Ok(())
}

fn glob_literal_exists(dir: &str, base: &str, path: &str) -> bool {
    if base.is_empty() { is_dir(dot_if_empty(dir)) } else { fs::symlink_metadata(path).is_ok() }
}

fn iglob(pathname: &str, recursive: bool, dironly: bool, hidden: bool) -> R<Vec<String>> {
    let (dirname, basename) = split(pathname);
    if !has_magic(pathname) {
        return Ok(glob_literal_exists(dirname, basename, pathname)
            .then(|| pathname.to_string())
            .into_iter()
            .collect());
    }
    let glob_in_dir = |dir: &str| -> R<Vec<String>> {
        if !has_magic(basename) {
            let path = os_join(dir, basename);
            return Ok(glob_literal_exists(dir, basename, &path).then(|| basename.to_string()).into_iter().collect());
        }
        if recursive && basename == "**" {
            let mut out = Vec::new();
            if dir.is_empty() || is_dir(dir) {
                out.push(String::new());
            }
            recursive_names(dir, "", dironly, hidden, &mut out)?;
            return Ok(out);
        }
        let entries = scandir(dir)?;
        let matcher = glob_matcher(basename, "glob")?;
        Ok(entries
            .into_iter()
            .filter(|entry| !dironly || entry.is_dir)
            .map(|entry| entry.name)
            .filter(|n| (hidden || basename.starts_with('.') || !n.starts_with('.')) && matcher.is_match(n))
            .collect())
    };
    if dirname.is_empty() {
        return glob_in_dir("");
    }
    let dirs = if dirname != pathname && has_magic(dirname) {
        iglob(dirname, recursive, true, hidden)?
    } else {
        vec![dirname.to_string()]
    };
    let mut out = Vec::new();
    for dir in dirs {
        out.extend(glob_in_dir(&dir)?.into_iter().map(|name| os_join(&dir, &name)));
    }
    Ok(out)
}

pub fn glob_glob(args: Vec<Value>, mut kw: Kw) -> R<Vec<String>> {
    let recursive = flag(&mut kw, "recursive", false);
    let hidden = flag(&mut kw, "include_hidden", false);
    if take_kw(&mut kw, "root_dir").is_some_and(|v| !matches!(v, Value::None)) {
        return unsupported("glob root_dir");
    }
    reject_kw(kw, "glob")?;
    let pattern = one_path(args, "glob")?;
    let mut results = iglob(&pattern, recursive, false, hidden)?;
    if (pattern.is_empty() || (recursive && pattern.starts_with("**"))) && results.first().is_some_and(String::is_empty)
    {
        results.remove(0);
    }
    Ok(results)
}

pub struct WalkState {
    pending: Vec<String>,
    last: Option<(String, Value)>,
}

pub fn walk_start(args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let topdown = flag(&mut kw, "topdown", true);
    if flag(&mut kw, "followlinks", false) || take_kw(&mut kw, "onerror").is_some_and(|v| !matches!(v, Value::None)) {
        return unsupported("os.walk options");
    }
    reject_kw(kw, "walk")?;
    if !topdown {
        return unsupported("os.walk bottom-up");
    }
    let top = one_path(args, "walk")?;
    Ok(Interp::make_iter(Iter::Walk(Box::new(WalkState { pending: vec![top], last: None }))))
}

impl WalkState {
    fn next(&mut self, interp: &mut Interp) -> R<Option<Value>> {
        if let Some((dirpath, dirs)) = self.last.take() {
            for name in interp.collect_values(&dirs)?.into_iter().rev() {
                let Value::Str(n) = name else { return unsupported("non-str directory name") };
                let child = os_join(&dirpath, &n);
                if !fs::symlink_metadata(&child).is_ok_and(|m| m.file_type().is_symlink()) {
                    self.pending.push(child);
                }
            }
        }
        while let Some(dir) = self.pending.pop() {
            let Some(entries) = scan_walk_dir(&dir)? else { continue };
            let mut dirs = Vec::new();
            let mut files = Vec::new();
            for entry in entries {
                let bucket = if entry.is_dir { &mut dirs } else { &mut files };
                bucket.push(Value::string(entry.name));
            }
            let dirs = Value::list(dirs);
            self.last = Some((dir.clone(), dirs.clone()));
            return Ok(Some(Value::tuple(vec![Value::string(dir), dirs, Value::list(files)])));
        }
        Ok(None)
    }
}

pub fn walk_next(interp: &mut Interp, mut state: Box<WalkState>) -> (R<Option<Value>>, Iter) {
    let item = state.next(interp);
    let iter = if matches!(item, Ok(Some(_))) { Iter::Walk(state) } else { Iter::GenDone };
    (item, iter)
}

pub fn os_path_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    reject_kw(kw, name)?;
    match name {
        "join" => {
            let mut args = args.into_iter();
            let first = args.next().ok_or_else(|| {
                Interp::exc_inexact(ExcKind::TypeError, "join() missing 1 required positional argument: 'a'")
            })?;
            let mut path = fspath(&first)?;
            for arg in args {
                let arg = fspath(&arg).map_err(|error| match error {
                    Ex::Py(_) => Interp::type_error(format!(
                        "join() argument must be str, bytes, or os.PathLike object, not '{}'",
                        arg.short_type_name()
                    )),
                    error @ Ex::Unsupported(_) => error,
                })?;
                path = os_join(&path, &arg);
            }
            Ok(Value::string(path))
        }
        "exists" | "isfile" | "isdir" | "islink" | "lexists" => {
            let [arg] = exact_args(args, name)?;
            let path = system_path(&arg, if matches!(name, "islink" | "lexists") { "lstat" } else { "stat" })?;
            Ok(metadata_test(&path, name, true))
        }
        "basename" | "dirname" | "split" => {
            let path = one_path(args, name)?;
            let (dir, base) = split(&path);
            Ok(match name {
                "basename" => Value::str(base),
                "dirname" => Value::str(dir),
                _ => Value::tuple(vec![Value::str(dir), Value::str(base)]),
            })
        }
        "splitext" => {
            let path = one_path(args, name)?;
            let name = path.rsplit('/').next().unwrap_or_default().trim_start_matches('.');
            let suffix = name.rfind('.').and_then(|i| name.get(i..)).unwrap_or_default();
            let stem = path.strip_suffix(suffix).unwrap_or(&path);
            Ok(Value::tuple(vec![Value::str(stem), Value::str(suffix)]))
        }
        "abspath" => Ok(Value::string(abspath(one_path(args, name)?)?)),
        "normpath" => {
            let [arg] = exact_args(args, name)?;
            Ok(Value::string(normpath(&system_path(&arg, "_path_normpath")?)))
        }
        "realpath" => Ok(Value::string(realpath(&one_path(args, name)?)?)),
        "expanduser" => Ok(Value::string(expanduser(interp, &one_path(args, name)?)?)),
        "isabs" => Ok(Value::Bool(one_path(args, name)?.starts_with('/'))),
        "getsize" | "getmtime" | "getatime" | "getctime" => {
            let [arg] = exact_args(args, name)?;
            let path = system_path(&arg, "stat")?;
            let meta = fs::metadata(&path).map_err(|e| Interp::os_error(&e, &path))?;
            Ok(match name {
                "getsize" => Value::Int(meta.len().cast_signed()),
                "getmtime" => Value::Float(mtime(&meta)),
                "getatime" => Value::Float(timestamp(meta.atime(), meta.atime_nsec())),
                _ => Value::Float(timestamp(meta.ctime(), meta.ctime_nsec())),
            })
        }
        "relpath" => relpath(args),
        "samefile" => {
            let [first, second] = exact_args(args, name)?;
            let mut files = [first, second].into_iter().map(|path| {
                let path = system_path(&path, "stat")?;
                let meta = fs::metadata(&path).map_err(|e| Interp::os_error(&e, &path))?;
                Ok((meta.dev(), meta.ino()))
            });
            let first = files.next().transpose()?;
            Ok(Value::Bool(first == files.next().transpose()?))
        }
        "commonpath" => {
            let [paths] = exact_args(args, name)?;
            common_path(&interp.collect_values(&paths)?)
        }
        "normcase" => Ok(Value::string(one_path(args, name)?)),
        "splitdrive" => Ok(Value::tuple(vec![Value::str(""), Value::string(one_path(args, name)?)])),
        "ismount" => Ok(Value::Bool(posix::is_mount(&one_path(args, name)?))),
        "expandvars" => {
            let Value::Dict(environ) = interp.environ().clone() else { return unsupported("environ") };
            let lookup = |name: &str| match environ.borrow().map.get(&Key(Value::str(name))) {
                Some(Value::Str(value)) => Some(value.to_string()),
                _ => None,
            };
            Ok(Value::string(posix::expand_vars(&one_path(args, name)?, lookup)))
        }
        _ => unsupported(format!("os.path.{name}")),
    }
}

fn common_path(paths: &[Value]) -> R<Value> {
    let paths = paths.iter().map(fspath).collect::<R<Vec<String>>>()?;
    let value_error = |message: &str| Err(Interp::exc(ExcKind::ValueError, message));
    let Some(first) = paths.first() else { return value_error("commonpath() arg is an empty sequence") };
    let absolute = first.starts_with('/');
    if paths.iter().any(|path| path.starts_with('/') != absolute) {
        return value_error("Can't mix absolute and relative paths");
    }
    let mut common = components(first);
    common.retain(|part| *part != ".");
    for path in &paths {
        let parts = path.split('/').filter(|part| !part.is_empty() && *part != ".");
        let shared = common.iter().zip(parts).take_while(|(a, b)| **a == *b).count();
        common.truncate(shared);
    }
    Ok(Value::string(format!("{}{}", if absolute { "/" } else { "" }, common.join("/"))))
}

fn relpath(args: Vec<Value>) -> R<Value> {
    arity(&args, 1, 2, "relpath")?;
    let mut args = args.into_iter();
    let path = fspath(&args.next().ok_or_else(|| Ex::Unsupported("missing path".into()))?)?;
    if path.is_empty() {
        return Err(Interp::exc(ExcKind::ValueError, "no path specified"));
    }
    let start = args
        .next()
        .filter(|start| !matches!(start, Value::None))
        .map_or_else(|| Ok(".".to_string()), |v| fspath(&v))?;
    let base = cwd()?;
    let abs = |p: &str| if p.starts_with('/') { normpath(p) } else { normpath(&os_join(&base, p)) };
    let (start, path) = (abs(&start), abs(&path));
    let (start, path) = (components(&start), components(&path));
    let common = start.iter().zip(&path).take_while(|(a, b)| a == b).count();
    let mut relative = vec![".."; start.len().saturating_sub(common)];
    relative.extend(path.into_iter().skip(common));
    Ok(Value::string(if relative.is_empty() { ".".into() } else { relative.join("/") }))
}

fn components(path: &str) -> Vec<&str> {
    path.split('/').filter(|part| !part.is_empty()).collect()
}

/// `os.readlink`, `os.symlink` and `os.link`.
fn link_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    reject_kw(kw, name)?;
    if name == "readlink" {
        let [path] = exact_args(args, name)?;
        let path = system_path(&path, name)?;
        let link = fs::read_link(&path).map_err(|e| Interp::os_error(&e, &path))?;
        return link
            .into_os_string()
            .into_string()
            .map(Value::string)
            .or_else(|_| unsupported("a link outside of UTF-8"));
    }
    let (from, to) = two_paths(args, name)?;
    interp.commit_after(|| {
        let result = if name == "symlink" { symlink(&from, &to) } else { fs::hard_link(&from, &to) };
        result.map(|()| Value::None).map_err(|e| Interp::os_error2(&e, &from, Some(&to)))
    })
}

/// `os.kill(pid, signal)`.
fn kill(interp: &mut Interp, args: &[Value], kw: Kw) -> R<Value> {
    reject_kw(kw, "kill")?;
    let [Value::Int(pid), Value::Int(signal)] = args else {
        return unsupported("os.kill arguments");
    };
    let (Ok(pid), Ok(signal)) = (libc::pid_t::try_from(*pid), i32::try_from(*signal)) else {
        return unsupported("os.kill arguments out of range");
    };
    interp.commit()?;
    // SAFETY: kill(2) takes plain integers and touches no memory of ours.
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(Value::None)
    } else {
        Err(Interp::os_error_bare(&std::io::Error::last_os_error()))
    }
}

pub fn os_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "getcwd" => {
            arity(&args, 0, 0, name)?;
            Ok(Value::string(cwd()?))
        }
        "get_terminal_size" | "uname" => system_info(name, &args, kw),
        "listdir" => {
            reject_kw(kw, name)?;
            arity(&args, 0, 1, name)?;
            let path = match args.first() {
                None | Some(Value::None) => ".".to_string(),
                Some(path) => system_path(path, name)?,
            };
            Ok(Value::list(list_dir(&path)?.into_iter().map(Value::string).collect()))
        }
        "walk" => walk_start(args, kw),
        "makedirs" | "mkdir" => {
            arity(&args, 1, if name == "mkdir" { 2 } else { 3 }, name)?;
            let mut args = args.into_iter();
            let path = args.next().ok_or_else(|| Ex::Unsupported("mkdir path".into()))?;
            let path = if name == "mkdir" { system_path(&path, name) } else { fspath(&path) }?;
            let mode = mode_arg(args.next().or_else(|| take_kw(&mut kw, "mode")).as_ref(), 0o777)?;
            let exist_ok = args.next().or_else(|| take_kw(&mut kw, "exist_ok")).is_some_and(|v| v.truthy());
            if name == "mkdir" && exist_ok {
                return unsupported("mkdir() keyword argument 'exist_ok'");
            }
            reject_kw(kw, name)?;
            if name == "mkdir" {
                fs_change(interp, &path, || create_dir(&path, mode))
            } else {
                interp.commit()?;
                make_dirs(&path, exist_ok, mode).map(|()| Value::None).map_err(|(error, path, inside)| {
                    super::library::inside(Interp::os_error(&error, &path), super::library::makedirs(inside))
                })
            }
        }
        "remove" | "unlink" | "rmdir" => {
            reject_kw(kw, name)?;
            let [path] = exact_args(args, name)?;
            let path = system_path(&path, name)?;
            fs_change(interp, &path, || if name == "rmdir" { fs::remove_dir(&path) } else { fs::remove_file(&path) })
        }
        "rename" | "replace" => {
            reject_kw(kw, name)?;
            let (from, to) = two_paths(args, name)?;
            rename(interp, &from, &to).map(|()| Value::None)
        }
        "readlink" | "symlink" | "link" => link_function(interp, name, args, kw),
        "getenv" => {
            reject_kw(kw, name)?;
            arity(&args, 1, 2, name)?;
            let mut args = args.into_iter();
            let environ = interp.environ().clone();
            let Value::Dict(d) = environ else { return unsupported("environ") };
            let Some(key @ Value::Str(_)) = args.next() else {
                return Err(Interp::exc_inexact(ExcKind::TypeError, "str expected"));
            };
            let key = interp.key(key)?;
            Ok(d.borrow().map.get(&key).cloned().or_else(|| args.next()).unwrap_or(Value::None))
        }
        "close" | "fdopen" => super::tempfile::descriptor_function(interp, name, args, kw),
        "getpid" => Ok(Value::Int(i64::from(std::process::id()))),
        "kill" => kill(interp, &args, kw),
        "cpu_count" => {
            let n: i64 = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.as_();
            Ok(if n > 0 { Value::Int(n) } else { Value::None })
        }
        "stat" | "lstat" => {
            reject_kw(kw, name)?;
            let [path] = exact_args(args, name)?;
            stat_at(&system_path(&path, name)?, name == "stat")
        }
        "fspath" => Ok(Value::string(one_path(args, name)?)),
        "popen" => super::process::popen(interp, args, kw),
        "wait4" => super::process::wait_for(&args, &kw),
        "system" => {
            let cmd = one_path(args, name)?;
            interp.commit()?;
            let status = std::process::Command::new("/bin/sh")
                .args(["-c", &cmd])
                .env_clear()
                .envs(super::process::environ_pairs(interp))
                .status()
                .map_err(|e| Interp::os_error(&e, "/bin/sh"))?;
            Ok(Value::Int(i64::from(status.into_raw())))
        }
        "chdir" => {
            let path = one_path(args, name)?;
            fs_change(interp, &path, || std::env::set_current_dir(&path))
        }
        _ => posix::function(interp, name, &args, kw),
    }
}

/// The size of the terminal behind a file descriptor, as columns and lines.
fn window_size(fd: i32) -> std::io::Result<[i64; 2]> {
    // SAFETY: an all-zero winsize is valid, and the call writes no more than one.
    let (status, size) = unsafe {
        let mut size: libc::winsize = std::mem::zeroed();
        (libc::ioctl(fd, libc::TIOCGWINSZ, &raw mut size), size)
    };
    if status == 0 { Ok([size.ws_col, size.ws_row].map(i64::from)) } else { Err(std::io::Error::last_os_error()) }
}

/// `shutil.get_terminal_size()`.
fn terminal_size(interp: &Interp, fallback: Option<&Value>) -> R<Value> {
    let [default_columns, default_lines] = match fallback {
        None => [80, 24],
        Some(Value::Tuple(items)) if let [Value::Int(columns), Value::Int(lines)] = &**items => [*columns, *lines],
        Some(_) => return unsupported("get_terminal_size() with this fallback"),
    };
    let Value::Dict(environ) = interp.environ() else { return unsupported("the environment") };
    let environ = environ.borrow();
    let given = |name: &str| match environ.map.get(&StrKey(name)) {
        Some(Value::Str(text)) => text.trim().parse::<i64>().ok().filter(|size| *size > 0),
        _ => None,
    };
    let (mut columns, mut lines) = (given("COLUMNS"), given("LINES"));
    if columns.is_none() || lines.is_none() {
        let [width, height] = window_size(1).unwrap_or([0, 0]);
        columns = columns.or_else(|| Some(width).filter(|size| *size > 0));
        lines = lines.or_else(|| Some(height).filter(|size| *size > 0));
    }
    Ok(super::named::terminal_size(columns.unwrap_or(default_columns), lines.unwrap_or(default_lines)))
}

/// `os.get_terminal_size(fd)` and `os.uname()`.
fn system_info(name: &str, args: &[Value], kw: Kw) -> R<Value> {
    reject_kw(kw, name)?;
    if name == "uname" {
        arity(args, 0, 0, name)?;
        return uname();
    }
    let fd = match args {
        [] => 1,
        [Value::Int(fd)] if let Ok(fd) = i32::try_from(*fd) => fd,
        _ => return unsupported("get_terminal_size() with these arguments"),
    };
    let [columns, lines] = window_size(fd).map_err(|error| Interp::os_error_bare(&error))?;
    Ok(super::named::terminal_size(columns, lines))
}

/// `platform.name()` for what `uname` says, or the version of the reference interpreter.
pub fn platform(interp: &Interp, name: &str) -> R<Value> {
    let index = match name {
        "system" => 0,
        "node" => 1,
        "release" => 2,
        "version" => 3,
        "machine" => 4,
        "python_implementation" => return Ok(Value::str("CPython")),
        _ => {
            let (Value::Tuple(version), _) = interp.version()? else { return unsupported("the version") };
            let [major, minor, micro, Value::Str(level), _] = version.as_ref() else {
                return unsupported("the version");
            };
            if &**level != "final" {
                return unsupported("the version of a release that is not final");
            }
            return Ok(Value::string([major, minor, micro].map(Value::repr_string).join(".")));
        }
    };
    let Value::Tuple(names) = uname()? else { return unsupported("uname()") };
    names.get(index).cloned().ok_or_else(|| Ex::Unsupported("uname()".into()))
}

fn uname() -> R<Value> {
    // SAFETY: an all-zero utsname is valid, and the call fills one in.
    let (status, names) = unsafe {
        let mut names: libc::utsname = std::mem::zeroed();
        (libc::uname(&raw mut names), names)
    };
    if status != 0 {
        return unsupported("uname() that fails");
    }
    let text = |field: &[std::ffi::c_char]| {
        let bytes: Vec<u8> = field.iter().flat_map(|c| c.to_ne_bytes()).take_while(|c| *c != 0).collect();
        String::from_utf8(bytes).map(Value::string).map_err(|_| Ex::Unsupported("a name that is not UTF-8".into()))
    };
    Ok(super::named::uname([
        text(&names.sysname)?,
        text(&names.nodename)?,
        text(&names.release)?,
        text(&names.version)?,
        text(&names.machine)?,
    ]))
}

/// `shutil.disk_usage(path)`.
fn disk_usage(path: &str) -> R<Value> {
    let Ok(name) = std::ffi::CString::new(path) else { return unsupported("a path with a null character") };
    // SAFETY: the name ends with a null byte, and the call fills in the all-zero structure.
    let (status, stat) = unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(name.as_ptr(), &raw mut stat), stat)
    };
    if status != 0 {
        return Err(Interp::os_error(&std::io::Error::last_os_error(), path));
    }
    // The counts have fewer bits on macOS.
    let size = |blocks| {
        let bytes = i64::try_from(u128::from(blocks)).ok().zip(i64::try_from(stat.f_frsize).ok());
        bytes.and_then(|(blocks, unit)| blocks.checked_mul(unit)).map(Value::Int)
    };
    let sizes = [Some(stat.f_blocks), stat.f_blocks.checked_sub(stat.f_bfree), Some(stat.f_bavail)];
    let [Some(total), Some(used), Some(free)] = sizes.map(|blocks| blocks.and_then(size)) else {
        return unsupported("the size of this file system");
    };
    super::named::disk_usage([total, used, free])
}

pub fn shutil_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "get_terminal_size" => {
            let fallback = args.first().cloned().or_else(|| take_kw(&mut kw, "fallback"));
            reject_kw(kw, name)?;
            arity(&args, 0, 1, name)?;
            terminal_size(interp, fallback.as_ref())
        }
        "disk_usage" => {
            reject_kw(kw, name)?;
            disk_usage(&one_path(args, name)?)
        }
        "which" => {
            reject_kw(kw, name)?;
            which(interp, one_path(args, name)?)
        }
        "copy" | "copy2" | "copyfile" => {
            reject_kw(kw, name)?;
            let [src_arg, dst_arg] = exact_args(args, name)?;
            let (src, dst) = (fspath(&src_arg)?, fspath(&dst_arg)?);
            // copy and copy2 copy into a directory; copyfile never does.
            let into = (name != "copyfile" && is_dir(&dst)).then(|| os_join(&dst, split(&src).1));
            let target = into.as_deref().unwrap_or(&dst);
            let metadata = match name {
                "copy" => CopyMetadata::Mode,
                "copy2" => CopyMetadata::Stat,
                _ => CopyMetadata::None,
            };
            if same_file(&src, target) {
                return Err(same_file_error(&src_arg, &into.as_deref().map_or(dst_arg, Value::str)));
            }
            interp.commit()?;
            copy_file(&src, target, metadata)?;
            Ok(into.map_or(dst_arg, Value::string))
        }
        "move" => {
            reject_kw(kw, name)?;
            let [src_arg, dst_arg] = exact_args(args, name)?;
            let (src, dst) = (fspath(&src_arg)?, fspath(&dst_arg)?);
            move_path(interp, &src, &dst, dst_arg)
        }
        "rmtree" => {
            let ignore = flag(&mut kw, "ignore_errors", false);
            reject_kw(kw, name)?;
            let [top] = exact_args(args, name)?;
            let path = fspath(&top)?;
            if is_symlink(&path) {
                return unsupported("rmtree on a symbolic link");
            }
            interp.commit()?;
            rmtree(&path, ignore).map_err(|(e, at)| {
                // An error at the top directory names the object the caller passed.
                if at == path { Interp::os_error_value(&e, top, None) } else { Interp::os_error(&e, &at) }
            })?;
            Ok(Value::None)
        }
        "copytree" => {
            let symlinks = flag(&mut kw, "symlinks", false);
            let dirs_exist_ok = flag(&mut kw, "dirs_exist_ok", false);
            reject_kw(kw, name)?;
            let [src_arg, dst_arg] = exact_args(args, name)?;
            let (src, dst) = (fspath(&src_arg)?, fspath(&dst_arg)?);
            interp.commit()?;
            copy_tree_top(&src, &dst, symlinks, dirs_exist_ok)?;
            Ok(dst_arg)
        }
        _ => unsupported(format!("shutil.{name}")),
    }
}

fn which(interp: &Interp, cmd: String) -> R<Value> {
    let executable = |path: &str| fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if cmd.contains('/') {
        return Ok(if executable(&cmd) { Value::string(cmd) } else { Value::None });
    }
    let Value::Dict(env) = interp.environ() else { return unsupported("which without PATH") };
    let env = env.borrow();
    let Some(Value::Str(path)) = env.map.get(&Key(Value::str("PATH"))) else {
        return unsupported("which without PATH");
    };
    Ok(path
        .split(':')
        .map(|dir| os_join(dot_if_empty(dir), &cmd))
        .find(|p| executable(p))
        .map_or(Value::None, Value::string))
}

#[derive(Clone, Copy)]
enum CopyMetadata {
    /// `copyfile`: contents only.
    None,
    /// `copy`: contents and permission bits.
    Mode,
    /// `copy2`: contents, permission bits and access and modification times.
    Stat,
}

fn same_file(a: &str, b: &str) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

fn same_file_error(src: &Value, dst: &Value) -> Ex {
    let message = format!("{} and {} are the same file", src.repr_string(), dst.repr_string());
    shutil_error(ExcKind::SameFileError, Value::string(message))
}

/// A `shutil.Error` or subclass: an `OSError` built from one argument, so its `errno`,
/// `strerror` and `filename` attributes are `None`.
fn shutil_error(kind: ExcKind, arg: Value) -> Ex {
    let message = if let Value::Str(text) = &arg { text.to_string() } else { arg.repr_string() };
    let mut obj = ExcObj::new(kind, vec![arg], true);
    obj.attrs =
        vec![("errno", Value::None), ("strerror", Value::None), ("filename", Value::None), ("filename2", Value::None)];
    obj.message = Some(Text::from(message));
    Ex::Py(Rc::new(obj))
}

/// `shutil.copyfile`, then `copymode` or `copystat`. Errors name the file whose open failed,
/// as `CPython`'s do: the source when reading, the destination when writing.
fn copy_file(src: &str, dst: &str, metadata: CopyMetadata) -> R<()> {
    if [src, dst].iter().any(|p| fs::metadata(p).is_ok_and(|m| m.file_type().is_fifo())) {
        return unsupported("copying a named pipe");
    }
    let mut from = fs::File::open(src).map_err(|e| Interp::os_error(&e, src))?;
    if from.metadata().is_ok_and(|m| m.is_dir()) {
        return Err(Interp::os_error(&std::io::Error::from_raw_os_error(libc::EISDIR), src));
    }
    let mut to = match fs::File::create(dst) {
        Ok(file) => file,
        Err(e) if e.raw_os_error() == Some(libc::EISDIR) && fs::metadata(dst).is_err() => {
            return unsupported("copying to a missing directory");
        }
        Err(e) => return Err(Interp::os_error(&e, dst)),
    };
    std::io::copy(&mut from, &mut to).map_err(|e| Interp::os_error(&e, dst))?;
    drop(to);
    match metadata {
        CopyMetadata::None => Ok(()),
        CopyMetadata::Mode => copy_mode(src, dst),
        CopyMetadata::Stat => copy_stat(src, dst),
    }
}

fn copy_mode(src: &str, dst: &str) -> R<()> {
    let mode = fs::metadata(src).map_err(|e| Interp::os_error(&e, src))?.permissions().mode() & 0o7777;
    fs::set_permissions(dst, fs::Permissions::from_mode(mode)).map_err(|e| Interp::os_error(&e, dst))
}

/// `shutil.copystat` without extended attributes: times to the nanosecond, then mode.
fn copy_stat(src: &str, dst: &str) -> R<()> {
    let meta = fs::metadata(src).map_err(|e| Interp::os_error(&e, src))?;
    let (Ok(accessed), Ok(modified)) = (meta.accessed(), meta.modified()) else {
        return unsupported("file times");
    };
    let times = fs::FileTimes::new().set_accessed(accessed).set_modified(modified);
    fs::File::open(dst).and_then(|f| f.set_times(times)).map_err(|e| Interp::os_error(&e, dst))?;
    copy_mode(src, dst)
}

/// `shutil.move`: a rename, or after any rename error a copy and a delete, as in `CPython`.
fn move_path(interp: &mut Interp, src: &str, dst: &str, dst_arg: Value) -> R<Value> {
    let real_dst = if is_dir(dst) {
        if same_file(src, dst) && !is_symlink(src) {
            return unsupported("moving a directory onto itself");
        }
        let joined = os_join(dst, split(src.trim_end_matches('/')).1);
        if fs::metadata(&joined).is_ok() {
            return Err(shutil_error(
                ExcKind::ShutilError,
                Value::string(format!("Destination path '{joined}' already exists")),
            ));
        }
        Some(joined)
    } else {
        None
    };
    let target = real_dst.as_deref().unwrap_or(dst);
    interp.commit()?;
    if fs::rename(src, target).is_err() {
        if is_symlink(src) {
            let link = fs::read_link(src).map_err(|e| Interp::os_error(&e, src))?;
            std::os::unix::fs::symlink(&link, target)
                .map_err(|e| Interp::os_error2(&e, &link.to_string_lossy(), Some(target)))?;
            fs::remove_file(src).map_err(|e| Interp::os_error(&e, src))?;
        } else if is_dir(src) {
            let inside = |p: &str| {
                let absolute = if p.starts_with('/') { normpath(p) } else { normpath(&os_join(&cwd()?, p)) };
                Ok::<_, Ex>(if absolute.ends_with('/') { absolute } else { format!("{absolute}/") })
            };
            if inside(dst)?.starts_with(&inside(src)?) {
                return Err(shutil_error(
                    ExcKind::ShutilError,
                    Value::string(format!("Cannot move a directory '{src}' into itself '{dst}'.")),
                ));
            }
            if cfg!(target_os = "macos") {
                return unsupported("moving a directory across file systems on macOS");
            }
            copy_tree_top(src, target, true, false)?;
            rmtree(src, false).map_err(|(e, at)| Interp::os_error(&e, &at))?;
        } else {
            copy_file(src, target, CopyMetadata::Stat)?;
            fs::remove_file(src).map_err(|e| Interp::os_error(&e, src))?;
        }
    }
    Ok(real_dst.map_or(dst_arg, Value::string))
}

fn is_symlink(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// `shutil.rmtree` in `CPython`'s order: each directory's files are unlinked as it is listed and
/// its subdirectories are visited afterwards, last listed first, then it is removed. An error
/// names the directory being processed. With `ignore`, errors are skipped.
pub fn rmtree(top: &str, ignore: bool) -> FsResult {
    let mut stack = vec![Step::Walk(top.to_owned(), true)];
    while let Some(step) = stack.pop() {
        let failure = match step {
            Step::Remove(path) => fs::remove_dir(&path).err().map(|e| (e, path)),
            Step::Walk(path, is_top) => match rmtree_dir(&path, is_top, &mut stack) {
                Ok(failure) => failure,
                Err(e) if !is_top && e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => Some((e, path)),
            },
        };
        if let Some(failure) = failure
            && !ignore
        {
            return Err(failure);
        }
    }
    Ok(())
}

/// A pending `rmtree` operation.
enum Step {
    Walk(String, bool),
    Remove(String),
}

/// Lists `path`, unlinking files and queueing subdirectories. Returns an unlink failure
/// (named by `path`) when one stops the listing.
fn rmtree_dir(path: &str, is_top: bool, stack: &mut Vec<Step>) -> std::io::Result<Option<(std::io::Error, String)>> {
    let meta = fs::symlink_metadata(path)?;
    if is_top && meta.file_type().is_symlink() {
        return Err(std::io::Error::from_raw_os_error(libc::ELOOP));
    }
    stack.push(Step::Remove(path.to_owned()));
    let entries = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
    for entry in entries {
        let Ok(name) = entry.file_name().into_string() else {
            return Err(std::io::Error::from_raw_os_error(libc::EILSEQ));
        };
        let full = os_join(path, &name);
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                stack.push(Step::Walk(full, false));
                continue;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => {}
        }
        match fs::remove_file(&full) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Ok(Some((e, path.to_owned()))),
            _ => {}
        }
    }
    Ok(None)
}

/// `shutil.copytree`: listing the source and creating the destination fail directly; failures
/// inside are collected and raised together as `shutil.Error`, as in `CPython`.
fn copy_tree_top(src: &str, dst: &str, symlinks: bool, dirs_exist_ok: bool) -> R<()> {
    let mut errors = Vec::new();
    copy_tree(src, dst, symlinks, dirs_exist_ok, &mut errors)?;
    if errors.is_empty() {
        return Ok(());
    }
    let list = errors
        .into_iter()
        .map(|(a, b, why)| Value::tuple(vec![Value::string(a), Value::string(b), Value::string(why)]));
    Err(shutil_error(ExcKind::ShutilError, Value::list(list.collect())))
}

fn copy_tree(
    src: &str,
    dst: &str,
    symlinks: bool,
    dirs_exist_ok: bool,
    errors: &mut Vec<(String, String, String)>,
) -> R<()> {
    let entries = fs::read_dir(src)
        .and_then(Iterator::collect::<std::io::Result<Vec<_>>>)
        .map_err(|e| Interp::os_error(&e, src))?;
    make_dirs(dst, dirs_exist_ok, 0o777).map_err(|(e, at, _)| Interp::os_error(&e, &at))?;
    for entry in entries {
        let name = entry.file_name().into_string().map_err(|_| Ex::Unsupported("non-UTF-8 name".into()))?;
        let (from, to) = (os_join(src, &name), os_join(dst, &name));
        let copied = (|| {
            let kind = entry.file_type().map_err(|e| Interp::os_error(&e, &from))?;
            if kind.is_symlink() && symlinks {
                let target = fs::read_link(&from).map_err(|e| Interp::os_error(&e, &from))?;
                let shown = target.to_str().ok_or_else(|| Ex::Unsupported("non-UTF-8 link".into()))?.to_owned();
                symlink(&target, &to).map_err(|e| Interp::os_error2(&e, &shown, Some(&to)))
            } else if is_dir(&from) {
                copy_tree(&from, &to, symlinks, dirs_exist_ok, errors)
            } else {
                copy_file(&from, &to, CopyMetadata::Stat)
            }
        })();
        match copied {
            Ok(()) => {}
            Err(Ex::Py(exc)) if exc.kind.is_subclass(ExcKind::OSError) => {
                errors.push((from, to, exc.message.as_deref().unwrap_or_default().to_owned()));
            }
            Err(other) => return Err(other),
        }
    }
    if let Err(Ex::Py(exc)) = copy_stat(src, dst) {
        errors.push((src.to_owned(), dst.to_owned(), exc.message.as_deref().unwrap_or_default().to_owned()));
    }
    Ok(())
}

fn stdin_read(interp: &mut Interp, line: bool) -> R<String> {
    if interp.stdin_buffer.is_none() {
        interp.commit()?;
        interp.stdin_consumed = true;
        let mut data = Vec::new();
        std::io::stdin().read_to_end(&mut data).map_err(|e| Interp::os_error(&e, "<stdin>"))?;
        interp.stdin_buffer = Some((decode_text(data, None, true)?, 0));
    }
    let Some((text, pos)) = interp.stdin_buffer.as_mut() else { return unsupported("stdin buffer unavailable") };
    let rest = text.get(*pos..).ok_or_else(|| Ex::Unsupported("invalid stdin position".into()))?;
    let length = if line { line_len(rest.as_bytes()) } else { rest.len() };
    let result = rest.get(..length).ok_or_else(|| Ex::Unsupported("invalid stdin read length".into()))?.to_string();
    *pos = pos.saturating_add(length);
    Ok(result)
}

/// Remaining standard input (read fully on first use; universal newlines applied).
pub fn read_stdin(interp: &mut Interp) -> R<String> {
    stdin_read(interp, false)
}

pub fn stdin_readline(interp: &mut Interp) -> R<String> {
    stdin_read(interp, true)
}
