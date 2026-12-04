//! pathlib, `open()`, os/os.path, shutil and glob, following `CPython` 3.15 semantics.

use super::builtins::{Kw, arity, expect_int, no_kw, take_kw};
use super::interp::{Ex, Interp, Iter, R, unsupported};
use super::objects::{FileObj, Obj, Stat};
use super::value::{ExcKind, Key, Value};
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::rc::Rc;

// ------------------------------------------------------------------ path strings

/// Normalize like `PurePosixPath`: collapse separators and '.' components.
pub fn normalize(path: &str) -> String {
    let root = if path.starts_with("//") && !path.starts_with("///") {
        "//"
    } else if path.starts_with('/') {
        "/"
    } else {
        ""
    };
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let joined = parts.join("/");
    if root.is_empty() && joined.is_empty() {
        return ".".to_string();
    }
    format!("{root}{joined}")
}

pub fn path_value(text: &str) -> Value {
    Value::Obj(Rc::new(Obj::Path(Rc::from(normalize(text)))))
}

pub fn path_parts(p: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let rest = if let Some(r) = p.strip_prefix("//").filter(|_| !p.starts_with("///")) {
        parts.push("//".to_string());
        r
    } else if let Some(r) = p.strip_prefix('/') {
        parts.push("/".to_string());
        r
    } else {
        p
    };
    if p != "." {
        parts.extend(rest.split('/').filter(|s| !s.is_empty()).map(String::from));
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

pub fn fspath(interp: &Interp, v: &Value) -> R<String> {
    match v {
        Value::Str(s) => Ok(s.to_string()),
        Value::Obj(o) => match &**o {
            Obj::Path(p) => Ok(p.to_string()),
            _ => Err(interp.exc_inexact(
                ExcKind::TypeError,
                format!("expected str, bytes or os.PathLike object, not {}", o.type_name()),
            )),
        },
        Value::Bytes(_) => unsupported("bytes paths"),
        other => Err(interp
            .exc(ExcKind::TypeError, format!("expected str, bytes or os.PathLike object, not {}", other.type_name()))),
    }
}

fn join_raw(base: &str, other: &str) -> String {
    if other.starts_with('/') {
        other.to_string()
    } else if base.is_empty() || base == "." {
        other.to_string()
    } else if base.ends_with('/') {
        format!("{base}{other}")
    } else {
        format!("{base}/{other}")
    }
}

pub fn path_new(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, "Path")?;
    let mut acc = String::new();
    for a in &args {
        let part = fspath(interp, a)?;
        acc = if acc.is_empty() { part } else { join_raw(&acc, &part) };
    }
    Ok(path_value(&acc))
}

pub fn path_join(interp: &mut Interp, a: &Value, b: &Value) -> R<Value> {
    let left = fspath(interp, a)?;
    let right = match b {
        Value::Str(_) | Value::Obj(_) => fspath(interp, b)?,
        other => {
            return Err(interp.exc(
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
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => &name[i..],
        _ => "",
    }
}

fn parent_of(p: &str) -> String {
    let a = anchor(p);
    if p == "." || p == a {
        return p.to_string();
    }
    match p.rfind('/') {
        Some(i) if i < a.len() => a.to_string(),
        Some(i) => p[..i].to_string(),
        None => ".".to_string(),
    }
}

pub fn cwd(interp: &Interp) -> R<String> {
    std::env::current_dir()
        .map_err(|e| interp.os_error(&e, "."))?
        .into_os_string()
        .into_string()
        .map_err(|_| Ex::Unsupported("non-UTF-8 working directory".into()))
}

pub fn path_home(_interp: &mut Interp) -> R<Value> {
    match std::env::var("HOME") {
        Ok(home) => Ok(path_value(&home)),
        Err(_) => unsupported("Path.home without HOME"),
    }
}

pub fn path_cwd(interp: &mut Interp) -> R<Value> {
    Ok(path_value(&cwd(interp)?))
}

fn absolute(interp: &Interp, p: &str) -> R<String> {
    if p.starts_with('/') {
        Ok(p.to_string())
    } else if p == "." {
        cwd(interp)
    } else {
        Ok(format!("{}/{p}", cwd(interp)?))
    }
}

/// posixpath.normpath semantics, including '..' collapsing.
pub fn normpath(p: &str) -> String {
    if p.is_empty() {
        return ".".to_string();
    }
    let initial = if p.starts_with("//") && !p.starts_with("///") { 2 } else { usize::from(p.starts_with('/')) };
    let mut out: Vec<&str> = Vec::new();
    for comp in p.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp != ".." || (initial == 0 && out.is_empty()) || out.last() == Some(&"..") {
            out.push(comp);
        } else if !out.is_empty() {
            out.pop();
        }
    }
    let joined = out.join("/");
    let result = format!("{}{joined}", "/".repeat(initial));
    if result.is_empty() { ".".to_string() } else { result }
}

/// Non-strict realpath: resolve the longest existing prefix, then append the rest.
pub fn realpath(interp: &Interp, p: &str) -> R<String> {
    let abs = absolute(interp, p)?;
    let mut existing = std::path::PathBuf::from(&abs);
    let mut tail: Vec<String> = Vec::new();
    loop {
        if let Ok(real) = fs::canonicalize(&existing) {
            let mut result = real.to_str().ok_or_else(|| Ex::Unsupported("non-UTF-8 path".into()))?.to_string();
            for part in tail.iter().rev() {
                if part == ".." {
                    result = parent_of(&result);
                } else if part != "." {
                    result = join_raw(&result, part);
                }
            }
            return Ok(result);
        } else {
            if fs::symlink_metadata(&existing).is_ok() {
                return unsupported("realpath through a dangling symlink");
            }
            let name = existing.file_name().and_then(|n| n.to_str()).map(String::from);
            if let Some(n) = name {
                tail.push(n);
            } else {
                let text = existing.to_string_lossy().to_string();
                if text.ends_with("..") {
                    return unsupported("realpath with unresolved '..'");
                }
                return Ok(normpath(&abs));
            }
            if !existing.pop() {
                return Ok(normpath(&abs));
            }
        }
    }
}

fn expanduser(p: &str) -> String {
    if (p == "~" || p.starts_with("~/"))
        && let Ok(home) = std::env::var("HOME")
    {
        let home = home.trim_end_matches('/');
        let home = if home.is_empty() { "/" } else { home };
        return format!("{home}{}", &p[1..]);
    }
    p.to_string()
}

// ------------------------------------------------------------------ files

pub fn read_file(interp: &Interp, path: &str) -> R<Vec<u8>> {
    if interp.strict {
        return fs::read(path).map_err(|e| interp.os_error(&e, path));
    }
    read_bounded_regular_file(interp, path)
}

pub fn read_bounded_regular_file(interp: &Interp, path: &str) -> R<Vec<u8>> {
    const LIMIT: u64 = 64 << 20;
    let check = |metadata: fs::Metadata| {
        if metadata.is_file() && metadata.len() <= LIMIT {
            Ok(metadata.len() as usize)
        } else {
            unsupported("non-regular or large file requires CPython")
        }
    };
    check(fs::metadata(path).map_err(|e| interp.os_error(&e, path))?)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| interp.os_error(&e, path))?;
    let length = check(file.metadata().map_err(|e| interp.os_error(&e, path))?)?;
    let mut bytes = Vec::with_capacity(length);
    file.take(LIMIT + 1).read_to_end(&mut bytes).map_err(|e| interp.os_error(&e, path))?;
    if bytes.len() as u64 > LIMIT {
        return unsupported("large file requires CPython");
    }
    Ok(bytes)
}

pub fn decode_text(interp: &Interp, data: Vec<u8>, errors: Option<&str>, translate: bool) -> R<String> {
    let text = match String::from_utf8(data) {
        Ok(text) => text,
        Err(error) => match errors {
            Some("replace") => String::from_utf8_lossy(error.as_bytes()).into_owned(),
            Some("ignore") => error.as_bytes().utf8_chunks().map(|chunk| chunk.valid()).collect(),
            _ => {
                return match super::builtins::decode_bytes(interp, error.as_bytes(), None, None) {
                    Err(e) => Err(e),
                    Ok(_) => unsupported("decode"),
                };
            }
        },
    };
    if translate && text.contains('\r') {
        return Ok(text.replace("\r\n", "\n").replace('\r', "\n"));
    }
    Ok(text)
}

fn check_encoding(interp: &Interp, encoding: &Option<Value>) -> R<()> {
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
            Err(interp.exc_inexact(ExcKind::TypeError, format!("encoding must be str, not {}", other.type_name())))
        }
    }
}

fn errors_arg(errors: &Option<Value>) -> R<Option<String>> {
    match errors {
        None | Some(Value::None) => Ok(None),
        Some(Value::Str(e)) if matches!(&**e, "strict" | "replace" | "ignore") => Ok(Some(e.to_string())),
        Some(_) => unsupported("errors handler"),
    }
}

pub fn open(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let file = args.first().cloned().or_else(|| take_kw(&mut kw, "file"));
    let mode = args.get(1).cloned().or_else(|| take_kw(&mut kw, "mode"));
    if args.len() > 2 {
        return unsupported("open() buffering argument");
    }
    let encoding = take_kw(&mut kw, "encoding");
    let errors = take_kw(&mut kw, "errors");
    let newline = take_kw(&mut kw, "newline");
    no_kw(&kw, "open")?;
    let Some(file) = file else {
        return Err(interp.exc_inexact(ExcKind::TypeError, "open() missing required argument 'file'"));
    };
    if let Value::Int(_) = file {
        return unsupported("open() of a file descriptor");
    }
    let path = fspath(interp, &file)?;
    let mode = match &mode {
        None => "r".to_string(),
        Some(Value::Str(m)) => m.to_string(),
        Some(_) => return Err(interp.exc_inexact(ExcKind::TypeError, "open() argument 'mode' must be str")),
    };
    open_path(interp, &path, &mode, encoding, errors, newline)
}

pub fn open_path(
    interp: &mut Interp,
    path: &str,
    mode: &str,
    encoding: Option<Value>,
    errors: Option<Value>,
    newline: Option<Value>,
) -> R<Value> {
    let binary = mode.contains('b');
    let kind = mode.replace(['b', 't'], "");
    if !matches!(kind.as_str(), "r" | "w" | "a" | "x") {
        return unsupported(format!("open mode {mode}"));
    }
    if binary && (encoding.is_some() || errors.is_some() || newline.is_some()) {
        return Err(interp.exc(ExcKind::ValueError, "binary mode doesn't take an encoding argument"));
    }
    check_encoding(interp, &encoding)?;
    let errors = errors_arg(&errors)?;
    let translate = match &newline {
        None | Some(Value::None) => true,
        Some(Value::Str(s)) if s.is_empty() => false,
        Some(Value::Str(s)) if &**s == "\n" => false,
        Some(_) => return unsupported("newline translation mode"),
    };
    let mut obj = FileObj {
        path: Rc::from(path),
        mode: Rc::from(mode),
        binary,
        reading: kind == "r",
        data: Vec::new(),
        pos: 0,
        writer: None,
        closed: false,
    };
    if kind == "r" {
        let data = read_file(interp, path)?;
        if binary {
            obj.data = data;
        } else {
            let text = decode_text(interp, data, errors.as_deref(), translate)?;
            obj.data = text.into_bytes();
        }
    } else {
        interp.commit()?;
        let mut options = fs::OpenOptions::new();
        match kind.as_str() {
            "w" => options.write(true).create(true).truncate(true),
            "a" => options.append(true).create(true),
            _ => options.write(true).create_new(true),
        };
        let handle = options.open(path).map_err(|e| interp.os_error(&e, path))?;
        obj.writer = Some(std::io::BufWriter::with_capacity(8192, handle));
    }
    Ok(Value::Obj(Rc::new(Obj::File(RefCell::new(obj)))))
}

pub fn close_file(file: &mut FileObj) -> std::io::Result<()> {
    file.closed = true;
    if let Some(mut writer) = file.writer.take() {
        writer.flush()?;
    }
    Ok(())
}

fn closed_error(interp: &Interp) -> Ex {
    interp.exc(ExcKind::ValueError, "I/O operation on closed file.")
}

pub fn file_write(interp: &mut Interp, obj: &Rc<Obj>, data: &Value) -> R<Value> {
    let Obj::File(file) = &**obj else {
        return unsupported("write to non-file");
    };
    let mut f = file.borrow_mut();
    if f.closed {
        return Err(closed_error(interp));
    }
    let (bytes, count) = match (data, f.binary) {
        (Value::Str(s), false) => (s.as_bytes().to_vec(), super::builtins::char_len(s)),
        (Value::Bytes(b), true) => (b.to_vec(), b.len()),
        (other, false) => {
            return Err(
                interp.exc(ExcKind::TypeError, format!("write() argument must be str, not {}", other.type_name()))
            );
        }
        (other, true) => {
            return Err(
                interp.exc(ExcKind::TypeError, format!("a bytes-like object is required, not '{}'", other.type_name()))
            );
        }
    };
    let path = f.path.clone();
    let Some(writer) = f.writer.as_mut() else {
        drop(f);
        return unsupported("write to a file opened for reading");
    };
    writer.write_all(&bytes).map_err(|e| interp.os_error(&e, &path))?;
    Ok(Value::Int(count as i64))
}

pub fn file_readline(interp: &mut Interp, obj: &Rc<Obj>) -> R<Vec<u8>> {
    let Obj::File(file) = &**obj else {
        return unsupported("readline on non-file");
    };
    let mut f = file.borrow_mut();
    if f.closed {
        return Err(closed_error(interp));
    }
    if !f.reading {
        return unsupported("reading a write-mode file");
    }
    let start = f.pos;
    let end = match memchr::memchr(b'\n', &f.data[start..]) {
        Some(i) => start + i + 1,
        None => f.data.len(),
    };
    f.pos = end;
    Ok(f.data[start..end].to_vec())
}

fn bytes_or_text(binary: bool, data: Vec<u8>) -> Value {
    if binary { Value::Bytes(Rc::from(data)) } else { Value::string(String::from_utf8(data).unwrap_or_default()) }
}

pub fn file_method(interp: &mut Interp, obj: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let Obj::File(file) = &**obj else {
        return unsupported("file method");
    };
    no_kw(&kw, name)?;
    match name {
        "read" => {
            let mut f = file.borrow_mut();
            if f.closed {
                return Err(closed_error(interp));
            }
            if !f.reading {
                return unsupported("reading a write-mode file");
            }
            let n = match args.first() {
                None | Some(Value::None) => -1,
                Some(v) => expect_int(interp, v, "size")?,
            };
            let start = f.pos;
            let end = if n < 0 {
                f.data.len()
            } else if f.binary {
                (start + n as usize).min(f.data.len())
            } else {
                let text = std::str::from_utf8(&f.data[start..]).unwrap_or("");
                start + super::builtins::byte_offset(text, n as usize)
            };
            f.pos = end;
            let data = f.data[start..end].to_vec();
            Ok(bytes_or_text(f.binary, data))
        }
        "readline" => {
            let line = file_readline(interp, obj)?;
            let binary = file.borrow().binary;
            Ok(bytes_or_text(binary, line))
        }
        "readlines" => {
            let mut out = Vec::new();
            let binary = file.borrow().binary;
            loop {
                let line = file_readline(interp, obj)?;
                if line.is_empty() {
                    break;
                }
                out.push(bytes_or_text(binary, line));
            }
            Ok(Value::list(out))
        }
        "write" => {
            arity(interp, &args, 1, 1, "write")?;
            file_write(interp, obj, &args[0])
        }
        "writelines" => {
            arity(interp, &args, 1, 1, "writelines")?;
            for line in interp.to_vec(&args[0])? {
                file_write(interp, obj, &line)?;
            }
            Ok(Value::None)
        }
        "close" => {
            let path = file.borrow().path.clone();
            close_file(&mut file.borrow_mut()).map_err(|e| interp.os_error(&e, &path))?;
            Ok(Value::None)
        }
        "flush" => {
            let mut f = file.borrow_mut();
            let path = f.path.clone();
            if let Some(w) = f.writer.as_mut() {
                w.flush().map_err(|e| interp.os_error(&e, &path))?;
            }
            Ok(Value::None)
        }
        "readable" => Ok(Value::Bool(file.borrow().reading)),
        "writable" => Ok(Value::Bool(!file.borrow().reading)),
        "__enter__" => Ok(Value::Obj(obj.clone())),
        _ => unsupported(format!("file method {name}")),
    }
}

// ------------------------------------------------------------------ Path methods

pub fn path_attr(interp: &mut Interp, p: &Rc<str>, name: &str) -> R<Option<Value>> {
    Ok(Some(match name {
        "name" => Value::str(name_of(p)),
        "suffix" => Value::str(suffix_of(name_of(p))),
        "suffixes" => {
            let n = name_of(p);
            if n.ends_with('.') {
                Value::list(Vec::new())
            } else {
                let trimmed = n.trim_start_matches('.');
                let mut parts: Vec<&str> = trimmed.split('.').collect();
                parts.remove(0);
                Value::list(parts.into_iter().map(|s| Value::string(format!(".{s}"))).collect())
            }
        }
        "stem" => {
            let n = name_of(p);
            let s = suffix_of(n);
            Value::str(&n[..n.len() - s.len()])
        }
        "parent" => path_value(&parent_of(p)),
        "parents" => {
            let mut out = Vec::new();
            let mut current = p.to_string();
            loop {
                let parent = parent_of(&current);
                if parent == current {
                    break;
                }
                out.push(path_value(&parent));
                current = parent;
            }
            Value::tuple(out)
        }
        "parts" => Value::tuple(path_parts(p).into_iter().map(Value::string).collect()),
        "anchor" | "root" => Value::str(anchor(p)),
        "drive" => Value::str(""),
        _ => {
            let _ = interp;
            return Ok(None);
        }
    }))
}

fn exists_check(path: &str, follow: bool) -> Option<fs::Metadata> {
    if follow { fs::metadata(path).ok() } else { fs::symlink_metadata(path).ok() }
}

pub fn path_method(interp: &mut Interp, p: &Rc<str>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let path: &str = p;
    match name {
        "read_text" => {
            let encoding = args.first().cloned().or_else(|| take_kw(&mut kw, "encoding"));
            let errors = args.get(1).cloned().or_else(|| take_kw(&mut kw, "errors"));
            let newline = take_kw(&mut kw, "newline");
            no_kw(&kw, name)?;
            check_encoding(interp, &encoding)?;
            let errors = errors_arg(&errors)?;
            let translate = !matches!(&newline, Some(Value::Str(s)) if s.is_empty() || &**s == "\n");
            let data = read_file(interp, path)?;
            Ok(Value::string(decode_text(interp, data, errors.as_deref(), translate)?))
        }
        "read_bytes" => {
            no_kw(&kw, name)?;
            Ok(Value::Bytes(Rc::from(read_file(interp, path)?)))
        }
        "write_text" | "write_bytes" => {
            let data = args.first().cloned().or_else(|| take_kw(&mut kw, "data"));
            let encoding = args.get(1).cloned().or_else(|| take_kw(&mut kw, "encoding"));
            let errors = args.get(2).cloned().or_else(|| take_kw(&mut kw, "errors"));
            let newline = args.get(3).cloned().or_else(|| take_kw(&mut kw, "newline"));
            no_kw(&kw, name)?;
            check_encoding(interp, &encoding)?;
            let _ = errors;
            let (bytes, count) = match (name, &data) {
                ("write_text", Some(Value::Str(s))) => {
                    let text = match &newline {
                        Some(Value::Str(nl)) if !nl.is_empty() && &**nl != "\n" => s.replace('\n', nl),
                        _ => s.to_string(),
                    };
                    (text.into_bytes(), super::builtins::char_len(s))
                }
                ("write_bytes", Some(Value::Bytes(b))) => (b.to_vec(), b.len()),
                ("write_text", Some(other)) => {
                    return Err(interp.exc(ExcKind::TypeError, format!("data must be str, not {}", other.type_name())));
                }
                (_, Some(other)) => {
                    return Err(interp.exc_inexact(
                        ExcKind::TypeError,
                        format!("memoryview: a bytes-like object is required, not '{}'", other.type_name()),
                    ));
                }
                _ => return Err(interp.exc_inexact(ExcKind::TypeError, "missing data argument")),
            };
            interp.commit()?;
            fs::write(path, &bytes).map_err(|e| interp.os_error(&e, path))?;
            Ok(Value::Int(count as i64))
        }
        "open" => {
            let mode = args.first().cloned().or_else(|| take_kw(&mut kw, "mode"));
            let encoding = take_kw(&mut kw, "encoding");
            let errors = take_kw(&mut kw, "errors");
            let newline = take_kw(&mut kw, "newline");
            no_kw(&kw, name)?;
            let mode = match mode {
                None => "r".to_string(),
                Some(Value::Str(m)) => m.to_string(),
                Some(_) => return unsupported("open mode type"),
            };
            open_path(interp, path, &mode, encoding, errors, newline)
        }
        "exists" | "is_file" | "is_dir" | "is_symlink" => {
            let follow = take_kw(&mut kw, "follow_symlinks").is_none_or(|v| v.truthy());
            no_kw(&kw, name)?;
            let meta = exists_check(path, follow && name != "is_symlink");
            Ok(Value::Bool(match name {
                "exists" => meta.is_some(),
                "is_file" => meta.is_some_and(|m| m.is_file()),
                "is_dir" => meta.is_some_and(|m| m.is_dir()),
                _ => meta.is_some_and(|m| m.file_type().is_symlink()),
            }))
        }
        "mkdir" => {
            let mode = args.first().cloned().or_else(|| take_kw(&mut kw, "mode"));
            let parents = args.get(1).cloned().or_else(|| take_kw(&mut kw, "parents")).is_some_and(|v| v.truthy());
            let exist_ok = args.get(2).cloned().or_else(|| take_kw(&mut kw, "exist_ok")).is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            if mode.is_some() {
                return unsupported("mkdir mode");
            }
            interp.commit()?;
            let result = if parents { fs::create_dir_all(path) } else { fs::create_dir(path) };
            match result {
                Ok(()) => Ok(Value::None),
                Err(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists
                        && exist_ok
                        && fs::metadata(path).is_ok_and(|m| m.is_dir()) =>
                {
                    Ok(Value::None)
                }
                Err(e) => {
                    if parents && e.raw_os_error() == Some(libc::EEXIST) && !exist_ok {
                        return Err(interp.os_error(&e, path));
                    }
                    Err(interp.os_error(&e, path))
                }
            }
        }
        "touch" => {
            let exist_ok = take_kw(&mut kw, "exist_ok").is_none_or(|v| v.truthy());
            no_kw(&kw, name)?;
            interp.commit()?;
            if fs::metadata(path).is_ok() {
                if !exist_ok {
                    return Err(interp.os_error(&std::io::Error::from_raw_os_error(libc::EEXIST), path));
                }
                let now = fs::FileTimes::new()
                    .set_modified(std::time::SystemTime::now())
                    .set_accessed(std::time::SystemTime::now());
                fs::File::options()
                    .append(true)
                    .open(path)
                    .and_then(|f| f.set_times(now))
                    .map_err(|e| interp.os_error(&e, path))?;
            } else {
                fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| interp.os_error(&e, path))?;
            }
            Ok(Value::None)
        }
        "unlink" => {
            let missing_ok =
                args.first().cloned().or_else(|| take_kw(&mut kw, "missing_ok")).is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            interp.commit()?;
            match fs::remove_file(path) {
                Ok(()) => Ok(Value::None),
                Err(e) if missing_ok && e.kind() == std::io::ErrorKind::NotFound => Ok(Value::None),
                Err(e) => Err(interp.os_error(&e, path)),
            }
        }
        "rmdir" => {
            no_kw(&kw, name)?;
            interp.commit()?;
            fs::remove_dir(path).map_err(|e| interp.os_error(&e, path))?;
            Ok(Value::None)
        }
        "rename" | "replace" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let target = fspath(interp, &args[0])?;
            interp.commit()?;
            fs::rename(path, &target).map_err(|e| interp.os_error2(&e, path, Some(&target)))?;
            Ok(path_value(&target))
        }
        "iterdir" => {
            no_kw(&kw, name)?;
            let entries = list_dir(interp, path)?;
            let items: Vec<Value> = entries
                .into_iter()
                .map(|n| if path == "." { path_value(&n) } else { path_value(&join_raw(path, &n)) })
                .collect();
            Ok(interp.make_iter(Iter::Values(items.into_iter())))
        }
        "glob" | "rglob" => {
            let case_sensitive = take_kw(&mut kw, "case_sensitive");
            let recurse = take_kw(&mut kw, "recurse_symlinks");
            no_kw(&kw, name)?;
            if case_sensitive.is_some_and(|v| !matches!(v, Value::None)) || recurse.is_some_and(|v| v.truthy()) {
                return unsupported("glob options");
            }
            arity(interp, &args, 1, 1, name)?;
            let pattern = fspath(interp, &args[0])?;
            let pattern = if name == "rglob" { join_raw("**", &pattern) } else { pattern };
            let results = path_glob(interp, path, &pattern)?;
            let items: Vec<Value> = results.into_iter().map(|s| Value::Obj(Rc::new(Obj::Path(Rc::from(s))))).collect();
            Ok(interp.make_iter(Iter::Values(items.into_iter())))
        }
        "resolve" => {
            let strict = args.first().cloned().or_else(|| take_kw(&mut kw, "strict")).is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            if strict {
                let real = fs::canonicalize(path).map_err(|e| interp.os_error(&e, path))?;
                return Ok(path_value(real.to_str().unwrap_or(path)));
            }
            Ok(path_value(&realpath(interp, path)?))
        }
        "absolute" => Ok(path_value(&absolute(interp, path)?)),
        "expanduser" => Ok(path_value(&expanduser(path))),
        "is_absolute" => Ok(Value::Bool(path.starts_with('/'))),
        "as_posix" | "__str__" | "__fspath__" => Ok(Value::Str(p.clone())),
        "as_uri" => {
            if !path.starts_with('/') {
                return Err(interp.exc(ExcKind::ValueError, "relative paths can't be expressed as file URIs"));
            }
            unsupported("as_uri quoting")
        }
        "joinpath" => {
            let mut acc = path.to_string();
            for a in &args {
                acc = join_raw(&acc, &fspath(interp, a)?);
            }
            Ok(path_value(&acc))
        }
        "with_name" | "with_stem" | "with_suffix" => {
            arity(interp, &args, 1, 1, name)?;
            let arg = fspath(interp, &args[0])?;
            let n = name_of(path);
            if n.is_empty() {
                return Err(interp.exc(
                    ExcKind::ValueError,
                    format!("{} has an empty name", Value::Obj(Rc::new(Obj::Path(p.clone()))).repr_string()),
                ));
            }
            let parent = parent_of(path);
            let new_name = match name {
                "with_name" => {
                    if arg.is_empty() || arg.contains('/') || arg == "." {
                        return Err(
                            interp.exc(ExcKind::ValueError, format!("Invalid name {}", Value::str(&arg).repr_string()))
                        );
                    }
                    arg
                }
                "with_stem" => format!("{arg}{}", suffix_of(n)),
                _ => {
                    if !arg.is_empty() && (!arg.starts_with('.') || arg == "." || arg.contains('/')) {
                        return Err(interp
                            .exc(ExcKind::ValueError, format!("Invalid suffix {}", Value::str(&arg).repr_string())));
                    }
                    let stem = &n[..n.len() - suffix_of(n).len()];
                    format!("{stem}{arg}")
                }
            };
            Ok(path_value(&if parent == "." && !path.starts_with("./") {
                new_name
            } else {
                join_raw(&parent, &new_name)
            }))
        }
        "relative_to" | "is_relative_to" => {
            let walk_up = take_kw(&mut kw, "walk_up").is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            if walk_up || args.len() != 1 {
                return unsupported("relative_to options");
            }
            let other = normalize(&fspath(interp, &args[0])?);
            let mine = path_parts(path);
            let theirs = path_parts(&other);
            let ok = theirs.len() <= mine.len()
                && mine[..theirs.len()] == theirs[..]
                && (other != "." || !path.starts_with('/'));
            if name == "is_relative_to" {
                return Ok(Value::Bool(ok));
            }
            if !ok {
                return Err(interp.exc(
                    ExcKind::ValueError,
                    format!(
                        "{} is not in the subpath of {}",
                        Value::str(path).repr_string(),
                        Value::str(&other).repr_string()
                    ),
                ));
            }
            let rest = if other == "." { mine } else { mine[theirs.len()..].to_vec() };
            Ok(path_value(&rest.join("/")))
        }
        "stat" | "lstat" => {
            no_kw(&kw, name)?;
            let meta = if name == "stat" { fs::metadata(path) } else { fs::symlink_metadata(path) };
            let meta = meta.map_err(|e| interp.os_error(&e, path))?;
            Ok(stat_value(&meta))
        }
        "samefile" => {
            arity(interp, &args, 1, 1, name)?;
            let other = fspath(interp, &args[0])?;
            let a = fs::metadata(path).map_err(|e| interp.os_error(&e, path))?;
            let b = fs::metadata(&other).map_err(|e| interp.os_error(&e, &other))?;
            Ok(Value::Bool(a.dev() == b.dev() && a.ino() == b.ino()))
        }
        "match" | "full_match" => unsupported("Path.match"),
        "symlink_to" | "hardlink_to" => {
            arity(interp, &args, 1, 1, name)?;
            let target = fspath(interp, &args[0])?;
            interp.commit()?;
            let result = if name == "symlink_to" {
                std::os::unix::fs::symlink(&target, path)
            } else {
                fs::hard_link(&target, path)
            };
            result.map_err(|e| interp.os_error2(&e, &target, Some(path)))?;
            Ok(Value::None)
        }
        "chmod" => {
            arity(interp, &args, 1, 1, name)?;
            let mode = expect_int(interp, &args[0], "mode")?;
            interp.commit()?;
            fs::set_permissions(path, fs::Permissions::from_mode(mode as u32))
                .map_err(|e| interp.os_error(&e, path))?;
            Ok(Value::None)
        }
        "walk" => unsupported("Path.walk"),
        _ => super::builtins::no_method(interp, &Value::Obj(Rc::new(Obj::Path(p.clone()))), name),
    }
}

pub fn stat_value(meta: &fs::Metadata) -> Value {
    let mtime = meta.mtime() as f64 + meta.mtime_nsec() as f64 / 1e9;
    Value::Obj(Rc::new(Obj::Stat(Stat { size: meta.len() as i64, mtime, mode: i64::from(meta.mode()) })))
}

pub fn list_dir(interp: &Interp, path: &str) -> R<Vec<String>> {
    let entries = fs::read_dir(path).map_err(|e| interp.os_error(&e, path))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| interp.os_error(&e, path))?;
        match entry.file_name().into_string() {
            Ok(n) => names.push(n),
            Err(_) => return unsupported("non-UTF-8 file names"),
        }
    }
    Ok(names)
}

struct DirEntry {
    name: String,
    path: String,
    is_dir: bool,
    is_dir_nofollow: bool,
}

fn scandir(path: &str) -> R<Option<Vec<DirEntry>>> {
    let arg = if path.is_empty() { "." } else { path };
    let Ok(entries) = fs::read_dir(arg) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().into_string() else {
            return unsupported("non-UTF-8 file names");
        };
        let file_type = entry.file_type().ok();
        let is_dir_nofollow = file_type.is_some_and(|t| t.is_dir());
        let is_dir = if file_type.is_some_and(|t| t.is_symlink()) {
            fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
        } else {
            is_dir_nofollow
        };
        let full = if path.is_empty() {
            name.clone()
        } else if path.ends_with('/') {
            format!("{path}{name}")
        } else {
            format!("{path}/{name}")
        };
        out.push(DirEntry { name, path: full, is_dir, is_dir_nofollow });
    }
    Ok(Some(out))
}

// ------------------------------------------------------------------ fnmatch

pub fn has_magic(s: &str) -> bool {
    s.contains(['*', '?', '['])
}

/// Translate one fnmatch pattern into an anchored regex.
pub fn fnmatch_regex(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::from("(?s)^");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                while chars.get(i) == Some(&'*') {
                    i += 1;
                }
                out.push_str(".*");
            }
            '?' => out.push('.'),
            '[' => {
                let mut j = i;
                if chars.get(j) == Some(&'!') {
                    j += 1;
                }
                if chars.get(j) == Some(&']') {
                    j += 1;
                }
                while j < chars.len() && chars[j] != ']' {
                    j += 1;
                }
                if j >= chars.len() {
                    out.push_str("\\[");
                } else {
                    let inner: String = chars[i..j].iter().collect();
                    i = j + 1;
                    let (negate, body) = match inner.strip_prefix('!') {
                        Some(rest) => (true, rest.to_string()),
                        None => (false, inner),
                    };
                    if body.is_empty() {
                        out.push_str(if negate { "." } else { "[^\\s\\S]" });
                        continue;
                    }
                    let mut class = String::from("[");
                    if negate {
                        class.push('^');
                    }
                    for ch in body.chars() {
                        match ch {
                            '\\' | '[' | ']' | '^' | '&' | '~' => {
                                class.push('\\');
                                class.push(ch);
                            }
                            _ => class.push(ch),
                        }
                    }
                    class.push(']');
                    out.push_str(&class);
                }
            }
            other => out.push_str(&regex::escape(&other.to_string())),
        }
    }
    out.push('$');
    out
}

pub fn fnmatch(name: &str, pattern: &str) -> R<bool> {
    let re = regex::Regex::new(&fnmatch_regex(pattern)).map_err(|_| Ex::Unsupported("fnmatch pattern".into()))?;
    Ok(re.is_match(name))
}

// ------------------------------------------------------------------ pathlib glob

/// Port of `CPython` 3.15's `_GlobberBase` for pathlib, including its traversal order.
pub fn path_glob(interp: &Interp, root: &str, pattern: &str) -> R<Vec<String>> {
    if pattern.starts_with('/') {
        return Err(interp.exc(ExcKind::NotImplementedError, "Non-relative patterns are unsupported"));
    }
    let mut parts: Vec<String> = pattern.split('/').filter(|x| !x.is_empty() && *x != ".").map(String::from).collect();
    if parts.is_empty() {
        return Err(
            interp.exc(ExcKind::ValueError, format!("Unacceptable pattern: {}", Value::str(pattern).repr_string()))
        );
    }
    if pattern.ends_with('/') {
        parts.push(String::new());
    }
    let last = parts.last().cloned().unwrap();
    let mut reversed: Vec<String> = parts.into_iter().rev().collect();
    let start = join_raw(root, "");
    let start = if start.is_empty() || !start.ends_with('/') { format!("{root}/") } else { start };
    let mut out = Vec::new();
    select(&mut reversed, &start, false, &mut out)?;
    let anchor_len = anchor(root).len();
    let results = out
        .into_iter()
        .map(|mut s| {
            if root == "." {
                s = s[2..].to_string();
            }
            if last.is_empty() {
                s.pop();
            } else if last == "**" && s.len() > anchor_len && s.ends_with('/') {
                s.pop();
            }
            s
        })
        .collect();
    Ok(results)
}

fn select(parts: &mut Vec<String>, path: &str, exists: bool, out: &mut Vec<String>) -> R<()> {
    let Some(part) = parts.pop() else {
        if exists || fs::symlink_metadata(path).is_ok() {
            out.push(path.to_string());
        }
        return Ok(());
    };

    if part == "**" {
        while parts.last().is_some_and(|p| p == "**") {
            parts.pop();
        }
        let dir_only = !parts.is_empty();
        let rest = parts.clone();
        // select_next(path) for the path itself.
        select(&mut rest.clone(), path, exists, out)?;
        let mut stack = vec![path.to_string()];
        while let Some(dir) = stack.pop() {
            let Some(entries) = scandir(&dir)? else { continue };
            for entry in entries {
                let is_dir = entry.is_dir_nofollow;
                if is_dir || !dir_only {
                    let mut entry_path = entry.path.clone();
                    if dir_only {
                        entry_path.push('/');
                        select(&mut rest.clone(), &entry_path, true, out)?;
                    } else {
                        out.push(entry_path.clone());
                    }
                    if is_dir {
                        stack.push(if dir_only { entry_path } else { entry.path });
                    }
                }
            }
        }
        Ok(())
    } else if matches!(part.as_str(), "" | "." | "..") {
        let mut part = part;
        if !parts.is_empty() {
            part.push('/');
        }
        select(parts, &format!("{path}{part}"), exists, out)
    } else if !has_magic(&part) {
        let mut part = part;
        while parts.last().is_some_and(|p| !has_magic(p)) {
            part = format!("{part}/{}", parts.pop().unwrap());
        }
        if !parts.is_empty() {
            part.push('/');
        }
        select(parts, &format!("{path}{part}"), false, out)
    } else {
        let matcher = if part == "*" {
            None
        } else {
            Some(regex::Regex::new(&fnmatch_regex(&part)).map_err(|_| Ex::Unsupported("glob pattern".into()))?)
        };
        let dir_only = !parts.is_empty();
        if let Some(entries) = scandir(path)? {
            for entry in entries {
                if matcher.as_ref().is_none_or(|m| m.is_match(&entry.name)) {
                    if dir_only {
                        if !entry.is_dir {
                            continue;
                        }
                        let next = format!("{}/", entry.path);
                        select(&mut parts.clone(), &next, true, out)?;
                    } else {
                        out.push(entry.path);
                    }
                }
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ glob module

fn os_join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        b.to_string()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

fn glob_join(dirname: &str, basename: &str) -> String {
    if dirname.is_empty() || basename.is_empty() {
        if dirname.is_empty() { basename.to_string() } else { dirname.to_string() }
    } else {
        os_join(dirname, basename)
    }
}

fn split(p: &str) -> (String, String) {
    match p.rfind('/') {
        Some(i) => {
            let head = &p[..=i];
            let tail = &p[i + 1..];
            let trimmed = head.trim_end_matches('/');
            let head = if trimmed.is_empty() { head } else { trimmed };
            (head.to_string(), tail.to_string())
        }
        None => (String::new(), p.to_string()),
    }
}

fn iterdir_names(dirname: &str, dironly: bool) -> R<Vec<String>> {
    let arg = if dirname.is_empty() { "." } else { dirname };
    let Some(entries) = scandir(arg)? else {
        return Ok(Vec::new());
    };
    Ok(entries.into_iter().filter(|e| !dironly || e.is_dir).map(|e| e.name).collect())
}

fn rlistdir(dirname: &str, dironly: bool, hidden: bool, out: &mut Vec<String>) -> R<()> {
    for x in iterdir_names(dirname, dironly)? {
        if hidden || !x.starts_with('.') {
            out.push(x.clone());
            let path = if dirname.is_empty() { x.clone() } else { glob_join(dirname, &x) };
            let mut sub = Vec::new();
            rlistdir(&path, dironly, hidden, &mut sub)?;
            out.extend(sub.into_iter().map(|y| glob_join(&x, &y)));
        }
    }
    Ok(())
}

fn iglob(pathname: &str, recursive: bool, dironly: bool, hidden: bool) -> R<Vec<String>> {
    let (dirname, basename) = split(pathname);
    let isdir = |p: &str| fs::metadata(if p.is_empty() { "." } else { p }).is_ok_and(|m| m.is_dir());
    if !has_magic(pathname) {
        if !basename.is_empty() {
            if fs::symlink_metadata(pathname).is_ok() {
                return Ok(vec![pathname.to_string()]);
            }
        } else if isdir(&dirname) {
            return Ok(vec![pathname.to_string()]);
        }
        return Ok(Vec::new());
    }
    let glob_in_dir = |dir: &str, base: &str| -> R<Vec<String>> {
        if has_magic(base) {
            if recursive && base == "**" {
                let mut out = Vec::new();
                if dir.is_empty() || isdir(dir) {
                    out.push(String::new());
                }
                rlistdir(dir, dironly, hidden, &mut out)?;
                Ok(out)
            } else {
                let names = iterdir_names(dir, dironly)?;
                let re = regex::Regex::new(&fnmatch_regex(base)).map_err(|_| Ex::Unsupported("glob pattern".into()))?;
                Ok(names
                    .into_iter()
                    .filter(|n| hidden || base.starts_with('.') || !n.starts_with('.'))
                    .filter(|n| re.is_match(n))
                    .collect())
            }
        } else if !base.is_empty() {
            if fs::symlink_metadata(glob_join(dir, base)).is_ok() { Ok(vec![base.to_string()]) } else { Ok(Vec::new()) }
        } else if isdir(dir) {
            Ok(vec![String::new()])
        } else {
            Ok(Vec::new())
        }
    };
    if dirname.is_empty() {
        return glob_in_dir("", &basename);
    }
    let dirs = if dirname != pathname && has_magic(&dirname) {
        iglob(&dirname, recursive, true, hidden)?
    } else {
        vec![dirname]
    };
    let mut out = Vec::new();
    for d in dirs {
        for name in glob_in_dir(&d, &basename)? {
            out.push(os_join(&d, &name));
        }
    }
    Ok(out)
}

pub fn glob_glob(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Vec<String>> {
    let recursive = take_kw(&mut kw, "recursive").is_some_and(|v| v.truthy());
    let hidden = take_kw(&mut kw, "include_hidden").is_some_and(|v| v.truthy());
    if take_kw(&mut kw, "root_dir").is_some_and(|v| !matches!(v, Value::None)) {
        return unsupported("glob root_dir");
    }
    no_kw(&kw, "glob")?;
    arity(interp, &args, 1, 1, "glob")?;
    let pattern = fspath(interp, &args[0])?;
    let mut results = iglob(&pattern, recursive, false, hidden)?;
    if (pattern.is_empty() || (recursive && pattern.starts_with("**")))
        && results.first().is_some_and(std::string::String::is_empty)
    {
        results.remove(0);
    }
    Ok(results)
}

// ------------------------------------------------------------------ os & os.path

pub struct WalkState {
    pending: Vec<String>,
    last: Option<(String, Value)>,
    topdown: bool,
}

pub fn walk_start(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let topdown = take_kw(&mut kw, "topdown").is_none_or(|v| v.truthy());
    if take_kw(&mut kw, "followlinks").is_some_and(|v| v.truthy())
        || take_kw(&mut kw, "onerror").is_some_and(|v| !matches!(v, Value::None))
    {
        return unsupported("os.walk options");
    }
    no_kw(&kw, "walk")?;
    if !topdown {
        return unsupported("os.walk bottom-up");
    }
    arity(interp, &args, 1, 1, "walk")?;
    let top = fspath(interp, &args[0])?;
    Ok(interp.make_iter(Iter::Walk(Box::new(WalkState { pending: vec![top], last: None, topdown }))))
}

pub fn walk_next(interp: &mut Interp, mut state: Box<WalkState>) -> (R<Option<Value>>, Iter) {
    let _ = state.topdown;
    if let Some((dirpath, dirs)) = state.last.take() {
        let names = match interp.to_vec(&dirs) {
            Ok(n) => n,
            Err(e) => return (Err(e), Iter::Done),
        };
        for name in names.into_iter().rev() {
            let Value::Str(n) = name else {
                return (unsupported("non-str directory name"), Iter::Done);
            };
            let child = os_join(&dirpath, &n);
            if fs::symlink_metadata(&child).is_ok_and(|m| m.file_type().is_symlink()) {
                continue;
            }
            state.pending.push(child);
        }
    }
    while let Some(dir) = state.pending.pop() {
        let entries = match scandir(&dir) {
            Ok(Some(e)) => e,
            Ok(None) => continue,
            Err(e) => return (Err(e), Iter::Done),
        };
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for e in entries {
            if e.is_dir {
                dirs.push(Value::string(e.name));
            } else {
                files.push(Value::string(e.name));
            }
        }
        let dirs = Value::list(dirs);
        state.last = Some((dir.clone(), dirs.clone()));
        let item = Value::tuple(vec![Value::string(dir), dirs, Value::list(files)]);
        return (Ok(Some(item)), Iter::Walk(state));
    }
    (Ok(None), Iter::Done)
}

pub fn os_path_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, name)?;
    let one = |interp: &Interp, args: &[Value]| -> R<String> {
        arity(interp, args, 1, 1, name)?;
        fspath(interp, &args[0])
    };
    match name {
        "join" => {
            if args.is_empty() {
                return Err(
                    interp.exc_inexact(ExcKind::TypeError, "join() missing 1 required positional argument: 'a'")
                );
            }
            let mut acc = fspath(interp, &args[0])?;
            for a in &args[1..] {
                let b = fspath(interp, a)?;
                acc = os_join(&acc, &b);
            }
            Ok(Value::string(acc))
        }
        "exists" | "isfile" | "isdir" | "islink" | "lexists" => {
            arity(interp, &args, 1, 1, name)?;
            let path = match &args[0] {
                Value::Int(_) => return unsupported("path from file descriptor"),
                v => fspath(interp, v)?,
            };
            let meta = if matches!(name, "islink" | "lexists") {
                fs::symlink_metadata(&path).ok()
            } else {
                fs::metadata(&path).ok()
            };
            Ok(Value::Bool(match name {
                "exists" | "lexists" => meta.is_some(),
                "isfile" => meta.is_some_and(|m| m.is_file()),
                "isdir" => meta.is_some_and(|m| m.is_dir()),
                _ => meta.is_some_and(|m| m.file_type().is_symlink()),
            }))
        }
        "basename" => {
            let p = one(interp, &args)?;
            Ok(Value::string(split(&p).1))
        }
        "dirname" => {
            let p = one(interp, &args)?;
            Ok(Value::string(split(&p).0))
        }
        "split" => {
            let p = one(interp, &args)?;
            let (a, b) = split(&p);
            Ok(Value::tuple(vec![Value::string(a), Value::string(b)]))
        }
        "splitext" => {
            let p = one(interp, &args)?;
            let sep = p.rfind('/').map_or(0, |i| i + 1);
            let name = &p[sep..];
            let dot = name.rfind('.');
            let leading = name.len() - name.trim_start_matches('.').len();
            match dot {
                Some(i) if i >= leading => Ok(Value::tuple(vec![Value::str(&p[..sep + i]), Value::str(&p[sep + i..])])),
                _ => Ok(Value::tuple(vec![Value::string(p.clone()), Value::str("")])),
            }
        }
        "abspath" => {
            let p = one(interp, &args)?;
            let abs = if p.starts_with('/') { p } else { os_join(&cwd(interp)?, &p) };
            Ok(Value::string(normpath(&abs)))
        }
        "normpath" => Ok(Value::string(normpath(&one(interp, &args)?))),
        "realpath" => Ok(Value::string(realpath(interp, &one(interp, &args)?)?)),
        "expanduser" => Ok(Value::string(expanduser(&one(interp, &args)?))),
        "isabs" => Ok(Value::Bool(one(interp, &args)?.starts_with('/'))),
        "getsize" | "getmtime" => {
            let p = one(interp, &args)?;
            let meta = fs::metadata(&p).map_err(|e| interp.os_error(&e, &p))?;
            Ok(if name == "getsize" {
                Value::Int(meta.len() as i64)
            } else {
                Value::Float(meta.mtime() as f64 + meta.mtime_nsec() as f64 / 1e9)
            })
        }
        "relpath" => {
            arity(interp, &args, 1, 2, name)?;
            let path = fspath(interp, &args[0])?;
            if path.is_empty() {
                return Err(interp.exc(ExcKind::ValueError, "no path specified"));
            }
            let start = match args.get(1) {
                Some(v) => fspath(interp, v)?,
                None => ".".to_string(),
            };
            let base = cwd(interp)?;
            let abs = |p: &str| normpath(&if p.starts_with('/') { p.to_string() } else { os_join(&base, p) });
            let start_list: Vec<String> = abs(&start).split('/').filter(|s| !s.is_empty()).map(String::from).collect();
            let path_list: Vec<String> = abs(&path).split('/').filter(|s| !s.is_empty()).map(String::from).collect();
            let common = start_list.iter().zip(path_list.iter()).take_while(|(a, b)| a == b).count();
            let mut rel: Vec<String> = vec!["..".to_string(); start_list.len() - common];
            rel.extend(path_list[common..].iter().cloned());
            Ok(Value::string(if rel.is_empty() { ".".to_string() } else { rel.join("/") }))
        }
        "commonprefix" => {
            arity(interp, &args, 1, 1, name)?;
            let items = interp.to_vec(&args[0])?;
            let mut strings = Vec::new();
            for i in &items {
                strings.push(fspath(interp, i)?);
            }
            let Some(first) = strings.iter().min() else {
                return Ok(Value::str(""));
            };
            let last = strings.iter().max().unwrap();
            let n = first.chars().zip(last.chars()).take_while(|(a, b)| a == b).count();
            Ok(Value::string(first.chars().take(n).collect()))
        }
        _ => unsupported(format!("os.path.{name}")),
    }
}

pub fn os_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "getcwd" => Ok(Value::string(cwd(interp)?)),
        "listdir" => {
            no_kw(&kw, name)?;
            let path = match args.first() {
                Some(v) => fspath(interp, v)?,
                None => ".".to_string(),
            };
            let names = list_dir(interp, &path)?;
            Ok(Value::list(names.into_iter().map(Value::string).collect()))
        }
        "walk" => walk_start(interp, args, kw),
        "makedirs" | "mkdir" => {
            let exist_ok = take_kw(&mut kw, "exist_ok").is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 3, name)?;
            if args.len() > 1 {
                return unsupported("mkdir mode");
            }
            let path = fspath(interp, &args[0])?;
            interp.commit()?;
            if name == "makedirs" {
                if fs::symlink_metadata(&path).is_ok() {
                    if exist_ok && fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
                        return Ok(Value::None);
                    }
                    return Err(interp.os_error(&std::io::Error::from_raw_os_error(libc::EEXIST), &path));
                }
                fs::create_dir_all(&path).map_err(|e| interp.os_error(&e, &path))?;
            } else {
                fs::create_dir(&path).map_err(|e| interp.os_error(&e, &path))?;
            }
            Ok(Value::None)
        }
        "remove" | "unlink" | "rmdir" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let path = fspath(interp, &args[0])?;
            interp.commit()?;
            let result = if name == "rmdir" { fs::remove_dir(&path) } else { fs::remove_file(&path) };
            result.map_err(|e| interp.os_error(&e, &path))?;
            Ok(Value::None)
        }
        "rename" | "replace" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let a = fspath(interp, &args[0])?;
            let b = fspath(interp, &args[1])?;
            interp.commit()?;
            fs::rename(&a, &b).map_err(|e| interp.os_error2(&e, &a, Some(&b)))?;
            Ok(Value::None)
        }
        "getenv" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 2, name)?;
            let environ = interp.environ.clone();
            let Value::Dict(d) = environ else { return unsupported("environ") };
            let key = interp.key(args[0].clone())?;
            Ok(d.borrow().map.get(&key).cloned().unwrap_or_else(|| args.get(1).cloned().unwrap_or(Value::None)))
        }
        "getpid" => Ok(Value::Int(i64::from(std::process::id()))),
        "cpu_count" => {
            let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
            Ok(if n > 0 { Value::Int(n as i64) } else { Value::None })
        }
        "stat" | "lstat" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let path = fspath(interp, &args[0])?;
            let meta = if name == "stat" { fs::metadata(&path) } else { fs::symlink_metadata(&path) };
            Ok(stat_value(&meta.map_err(|e| interp.os_error(&e, &path))?))
        }
        "fspath" => {
            arity(interp, &args, 1, 1, name)?;
            Ok(Value::string(fspath(interp, &args[0])?))
        }
        "system" => {
            arity(interp, &args, 1, 1, name)?;
            let cmd = fspath(interp, &args[0])?;
            interp.commit()?;
            let status = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(&cmd)
                .env_clear()
                .envs(super::process::environ_pairs(interp))
                .status()
                .map_err(|e| interp.os_error(&e, "/bin/sh"))?;
            use std::os::unix::process::ExitStatusExt;
            Ok(Value::Int(i64::from(status.into_raw())))
        }
        "chdir" => {
            arity(interp, &args, 1, 1, name)?;
            let path = fspath(interp, &args[0])?;
            interp.commit()?;
            std::env::set_current_dir(&path).map_err(|e| interp.os_error(&e, &path))?;
            Ok(Value::None)
        }
        _ => unsupported(format!("os.{name}")),
    }
}

/// os.makedirs without `exist_ok` must fail when the leaf exists.
pub fn makedirs_check(interp: &Interp, path: &str, exist_ok: bool) -> R<()> {
    if !exist_ok && fs::symlink_metadata(path).is_ok() {
        return Err(interp.os_error(&std::io::Error::from_raw_os_error(libc::EEXIST), path));
    }
    Ok(())
}

pub fn shutil_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "which" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let cmd = fspath(interp, &args[0])?;
            if cmd.contains('/') {
                let ok = fs::metadata(&cmd).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
                return Ok(if ok { Value::string(cmd) } else { Value::None });
            }
            let path = match &interp.environ {
                Value::Dict(d) => d.borrow().map.get(&Key(Value::str("PATH"))).cloned(),
                _ => None,
            };
            let path = match path {
                Some(Value::Str(p)) => p.to_string(),
                _ => return unsupported("which without PATH"),
            };
            for dir in path.split(':') {
                let dir = if dir.is_empty() { "." } else { dir };
                let candidate = os_join(dir, &cmd);
                if fs::metadata(&candidate).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
                    return Ok(Value::string(candidate));
                }
            }
            Ok(Value::None)
        }
        "copy" | "copy2" | "copyfile" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let src = fspath(interp, &args[0])?;
            let mut dst = fspath(interp, &args[1])?;
            if name != "copyfile" && fs::metadata(&dst).is_ok_and(|m| m.is_dir()) {
                dst = os_join(&dst, &split(&src).1);
            }
            if fs::metadata(&src).is_ok_and(|m| m.is_dir()) {
                return Err(interp.os_error(&std::io::Error::from_raw_os_error(libc::EISDIR), &src));
            }
            interp.commit()?;
            fs::copy(&src, &dst).map_err(|e| interp.os_error(&e, &src))?;
            if name == "copyfile" {
                // copyfile does not copy permission bits.
            }
            if name == "copy2" {
                let meta = fs::metadata(&src).map_err(|e| interp.os_error(&e, &src))?;
                if let Ok(modified) = meta.modified() {
                    let times = fs::FileTimes::new().set_modified(modified);
                    if let Ok(file) = fs::File::options().write(true).open(&dst) {
                        let _ = file.set_times(times);
                    }
                }
            }
            Ok(Value::string(dst))
        }
        "move" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let src = fspath(interp, &args[0])?;
            let mut dst = fspath(interp, &args[1])?;
            if fs::metadata(&dst).is_ok_and(|m| m.is_dir()) {
                dst = os_join(&dst, &split(src.trim_end_matches('/')).1);
            }
            interp.commit()?;
            match fs::rename(&src, &dst) {
                Ok(()) => Ok(Value::string(dst)),
                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => unsupported("cross-device move"),
                Err(e) => Err(interp.os_error(&e, &src)),
            }
        }
        "rmtree" => {
            let ignore = take_kw(&mut kw, "ignore_errors").is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let path = fspath(interp, &args[0])?;
            interp.commit()?;
            match fs::remove_dir_all(&path) {
                Ok(()) => Ok(Value::None),
                Err(_) if ignore => Ok(Value::None),
                Err(e) => Err(interp.os_error(&e, &path)),
            }
        }
        "copytree" => {
            let dirs_exist_ok = take_kw(&mut kw, "dirs_exist_ok").is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let src = fspath(interp, &args[0])?;
            let dst = fspath(interp, &args[1])?;
            if !dirs_exist_ok && fs::symlink_metadata(&dst).is_ok() {
                return Err(interp.os_error(&std::io::Error::from_raw_os_error(libc::EEXIST), &dst));
            }
            interp.commit()?;
            copy_tree(interp, &src, &dst)?;
            Ok(Value::string(dst))
        }
        _ => unsupported(format!("shutil.{name}")),
    }
}

fn copy_tree(interp: &Interp, src: &str, dst: &str) -> R<()> {
    fs::create_dir_all(dst).map_err(|e| interp.os_error(&e, dst))?;
    for entry in fs::read_dir(src).map_err(|e| interp.os_error(&e, src))? {
        let entry = entry.map_err(|e| interp.os_error(&e, src))?;
        let name = entry.file_name().into_string().map_err(|_| Ex::Unsupported("non-UTF-8 name".into()))?;
        let from = os_join(src, &name);
        let to = os_join(dst, &name);
        let file_type = entry.file_type().map_err(|e| interp.os_error(&e, &from))?;
        if file_type.is_symlink() {
            let target = fs::read_link(&from).map_err(|e| interp.os_error(&e, &from))?;
            std::os::unix::fs::symlink(target, &to).map_err(|e| interp.os_error(&e, &to))?;
        } else if file_type.is_dir() {
            copy_tree(interp, &from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| interp.os_error(&e, &from))?;
        }
    }
    Ok(())
}

fn load_stdin(interp: &mut Interp) -> R<()> {
    if interp.stdin_buffer.is_none() {
        interp.commit()?;
        interp.stdin_consumed = true;
        let mut data = Vec::new();
        std::io::stdin().read_to_end(&mut data).map_err(|e| interp.os_error(&e, "<stdin>"))?;
        let text = decode_text(interp, data, None, true)?;
        interp.stdin_buffer = Some((text, 0));
    }
    Ok(())
}

/// Remaining standard input (read fully on first use; universal newlines applied).
pub fn read_stdin(interp: &mut Interp) -> R<String> {
    load_stdin(interp)?;
    let (text, pos) = interp.stdin_buffer.as_mut().unwrap();
    let rest = text[*pos..].to_string();
    *pos = text.len();
    Ok(rest)
}

pub fn stdin_readline(interp: &mut Interp) -> R<String> {
    load_stdin(interp)?;
    let (text, pos) = interp.stdin_buffer.as_mut().unwrap();
    let start = *pos;
    let end = match text[start..].find('\n') {
        Some(i) => start + i + 1,
        None => text.len(),
    };
    *pos = end;
    Ok(text[start..end].to_string())
}
