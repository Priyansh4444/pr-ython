//! pathlib, `open()`, os/os.path, shutil and glob, following `CPython` 3.15 semantics.

use super::builtins::{Kw, arity, expect_int, take_kw};
use super::interp::{Ex, Interp, Iter, R, unsupported};
use super::objects::{FileObj, Obj, Stat};
use super::value::{ExcKind, Key, Value};
use num_traits::AsPrimitive;
use std::borrow::Cow;
use std::cell::{RefCell, RefMut};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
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

fn path_obj(text: impl Into<Rc<str>>) -> Value {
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

pub fn fspath(interp: &Interp, v: &Value) -> R<String> {
    match v {
        Value::Str(s) => Ok(s.to_string()),
        Value::Obj(o) => match &**o {
            Obj::Path(p) => Ok(p.to_string()),
            _ => Err(Interp::exc_inexact(
                ExcKind::TypeError,
                format!("expected str, bytes or os.PathLike object, not {}", o.type_name()),
            )),
        },
        Value::Bytes(_) => unsupported("bytes paths"),
        other => Err(Interp::exc(
            ExcKind::TypeError,
            format!("expected str, bytes or os.PathLike object, not {}", other.type_name()),
        )),
    }
}

fn join_raw(base: &str, other: &str) -> String {
    os_join(if base == "." { "" } else { base }, other)
}

fn join_paths(interp: &Interp, mut path: String, args: Vec<Value>) -> R<Value> {
    for arg in args {
        path = join_raw(&path, &fspath(interp, &arg)?);
    }
    Ok(path_value(&path))
}

pub fn path_new(interp: &Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    reject_kw(kw, "Path")?;
    join_paths(interp, String::new(), args)
}

pub fn path_join(interp: &Interp, a: &Value, b: &Value) -> R<Value> {
    let left = fspath(interp, a)?;
    let right = match b {
        Value::Str(_) | Value::Obj(_) => fspath(interp, b)?,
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

pub fn cwd(interp: &Interp) -> R<String> {
    std::env::current_dir()
        .map_err(|e| Interp::os_error(&e, "."))?
        .into_os_string()
        .into_string()
        .map_err(|_| Ex::Unsupported("non-UTF-8 working directory".into()))
}

pub fn path_home(_interp: &mut Interp) -> R<Value> {
    std::env::var("HOME").map_or_else(|_| unsupported("Path.home without HOME"), |home| Ok(path_value(&home)))
}

pub fn path_cwd(interp: &Interp) -> R<Value> {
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
pub fn realpath(interp: &Interp, p: &str) -> R<String> {
    let abs = absolute(interp, p)?;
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

fn expanduser(p: &str) -> String {
    if let Some(rest) = p.strip_prefix('~').filter(|r| r.is_empty() || r.starts_with('/'))
        && let Ok(home) = std::env::var("HOME")
    {
        let home = home.trim_end_matches('/');
        let home = if home.is_empty() { "/" } else { home };
        return format!("{home}{rest}");
    }
    p.to_string()
}

pub fn read_file(interp: &Interp, path: &str) -> R<Vec<u8>> {
    if interp.strict {
        return fs::read(path).map_err(|e| Interp::os_error(&e, path));
    }
    read_bounded_regular_file(interp, path)
}

pub fn read_bounded_regular_file(interp: &Interp, path: &str) -> R<Vec<u8>> {
    const LIMIT: usize = 64 << 20;
    const READ_LIMIT: u64 = (64 << 20) + 1;
    let check = |metadata: fs::Metadata| {
        if metadata.is_file()
            && let Ok(size) = usize::try_from(metadata.len())
            && size <= LIMIT
        {
            return Ok(size);
        }
        unsupported("non-regular or large file requires CPython")
    };
    check(fs::metadata(path).map_err(|e| Interp::os_error(&e, path))?)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| Interp::os_error(&e, path))?;
    let length = check(file.metadata().map_err(|e| Interp::os_error(&e, path))?)?;
    let mut bytes = Vec::with_capacity(length);
    file.take(READ_LIMIT).read_to_end(&mut bytes).map_err(|e| Interp::os_error(&e, path))?;
    if bytes.len() > LIMIT {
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

fn check_encoding(interp: &Interp, encoding: Option<Value>) -> R<()> {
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

fn errors_arg(errors: Option<Value>) -> R<Option<Rc<str>>> {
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

fn flag(kw: &mut Kw, name: &str, default: bool) -> bool {
    take_kw(kw, name).map_or(default, |v| v.truthy())
}

fn exact_args<const N: usize>(interp: &Interp, args: Vec<Value>, name: &str) -> R<[Value; N]> {
    arity(interp, &args, N, N, name)?;
    args.try_into().map_err(|_| Ex::Unsupported("invalid argument count".into()))
}

fn one_path(interp: &Interp, args: Vec<Value>, name: &str) -> R<String> {
    let [arg] = exact_args(interp, args, name)?;
    fspath(interp, &arg)
}

fn two_paths(interp: &Interp, args: Vec<Value>, name: &str) -> R<(String, String)> {
    let [src, dst] = exact_args(interp, args, name)?;
    Ok((fspath(interp, &src)?, fspath(interp, &dst)?))
}

fn text_options(mut kw: Kw) -> R<[Option<Value>; 3]> {
    let options = [take_kw(&mut kw, "encoding"), take_kw(&mut kw, "errors"), take_kw(&mut kw, "newline")];
    reject_kw(kw, "open")?;
    Ok(options)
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
    let path = fspath(interp, &file)?;
    let mode = match &mode {
        None => "r",
        Some(Value::Str(m)) => m,
        Some(_) => return Err(Interp::exc_inexact(ExcKind::TypeError, "open() argument 'mode' must be str")),
    };
    open_path(interp, &path, mode, encoding, errors, newline)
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
    let mut modes = mode.bytes().filter(|b| !matches!(b, b'b' | b't'));
    let (Some(kind @ (b'r' | b'w' | b'a' | b'x')), None) = (modes.next(), modes.next()) else {
        return unsupported(format!("open mode {mode}"));
    };
    if binary && (encoding.is_some() || errors.is_some() || newline.is_some()) {
        return Err(Interp::exc(ExcKind::ValueError, "binary mode doesn't take an encoding argument"));
    }
    check_encoding(interp, encoding)?;
    let errors = errors_arg(errors)?;
    let translate = match newline {
        None | Some(Value::None) => true,
        Some(Value::Str(s)) if matches!(&*s, "" | "\n") => false,
        Some(_) => return unsupported("newline translation mode"),
    };
    let mut obj = FileObj {
        path: Rc::from(path),
        mode: Rc::from(mode),
        binary,
        reading: kind == b'r',
        data: Vec::new(),
        pos: 0,
        writer: None,
        closed: false,
    };
    if kind == b'r' {
        let data = read_file(interp, path)?;
        obj.data = if binary { data } else { decode_text(interp, data, errors.as_deref(), translate)?.into_bytes() };
    } else {
        interp.commit()?;
        let mut options = fs::OpenOptions::new();
        match kind {
            b'w' => options.write(true).create(true).truncate(true),
            b'a' => options.append(true).create(true),
            _ => options.write(true).create_new(true),
        };
        let handle = options.open(path).map_err(|e| Interp::os_error(&e, path))?;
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
    Interp::exc(ExcKind::ValueError, "I/O operation on closed file.")
}

pub fn file_write(interp: &Interp, obj: &Rc<Obj>, data: &Value) -> R<Value> {
    let Obj::File(file) = &**obj else {
        return unsupported("write to non-file");
    };
    let mut f = file.borrow_mut();
    if f.closed {
        return Err(closed_error(interp));
    }
    let (bytes, count) = match (data, f.binary) {
        (Value::Str(s), false) => (s.as_bytes(), super::builtins::char_len(s)),
        (Value::Bytes(b), true) => (b.as_ref(), b.len()),
        (other, binary) => {
            let typ = other.type_name();
            let message = if binary {
                format!("a bytes-like object is required, not '{typ}'")
            } else {
                format!("write() argument must be str, not {typ}")
            };
            return Err(Interp::exc(ExcKind::TypeError, message));
        }
    };
    let path = f.path.clone();
    let Some(writer) = f.writer.as_mut() else {
        return unsupported("write to a file opened for reading");
    };
    writer.write_all(bytes).map_err(|e| Interp::os_error(&e, &path))?;
    int_size(count)
}

fn readable_file<'a>(interp: &Interp, file: &'a RefCell<FileObj>) -> R<RefMut<'a, FileObj>> {
    let file = file.borrow_mut();
    match (file.closed, file.reading) {
        (true, _) => Err(closed_error(interp)),
        (_, true) => Ok(file),
        _ => unsupported("reading a write-mode file"),
    }
}

fn line_len(data: &[u8]) -> usize {
    memchr::memchr(b'\n', data).map_or(data.len(), |i| i.saturating_add(1))
}

fn remaining_file(file: &FileObj) -> R<&[u8]> {
    file.data.get(file.pos..).ok_or_else(|| Ex::Unsupported("invalid file position".into()))
}

fn read_file_bytes(file: &mut FileObj, limit: impl FnOnce(&[u8]) -> usize) -> R<Vec<u8>> {
    let rest = remaining_file(file)?;
    let length = limit(rest);
    let bytes = rest.get(..length).ok_or_else(|| Ex::Unsupported("invalid file read length".into()))?.to_vec();
    file.pos = file.pos.saturating_add(length);
    Ok(bytes)
}

pub fn file_readline(interp: &Interp, obj: &Rc<Obj>) -> R<Vec<u8>> {
    let Obj::File(file) = &**obj else { return unsupported("readline on non-file") };
    read_file_bytes(&mut *readable_file(interp, file)?, line_len)
}

fn int_size(count: usize) -> R<Value> {
    i64::try_from(count).map(Value::Int).map_err(|_| Ex::Unsupported("integer overflow".into()))
}

fn bytes_or_text(binary: bool, data: Vec<u8>) -> Value {
    if binary { Value::Bytes(Rc::from(data)) } else { Value::string(String::from_utf8(data).unwrap_or_default()) }
}

pub fn file_method(interp: &mut Interp, obj: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let Obj::File(file) = &**obj else {
        return unsupported("file method");
    };
    reject_kw(kw, name)?;
    match name {
        "read" | "readline" | "readlines" => {
            let mut file = readable_file(interp, file)?;
            let binary = file.binary;
            if name == "readlines" {
                let lines = remaining_file(&file)?
                    .split_inclusive(|b| *b == b'\n')
                    .map(|line| bytes_or_text(binary, line.to_vec()))
                    .collect();
                file.pos = file.data.len();
                return Ok(Value::list(lines));
            }
            let size = if name == "read" {
                args.into_iter()
                    .next()
                    .filter(|v| !matches!(v, Value::None))
                    .map(|v| expect_int(interp, &v, "size"))
                    .transpose()?
            } else {
                None
            };
            let data = read_file_bytes(&mut file, |rest| match size {
                _ if name == "readline" => line_len(rest),
                Some(n) if n >= 0 => {
                    let n = usize::try_from(n).unwrap_or(usize::MAX);
                    if binary {
                        n.min(rest.len())
                    } else {
                        super::builtins::byte_offset(std::str::from_utf8(rest).unwrap_or(""), n)
                    }
                }
                _ => rest.len(),
            })?;
            Ok(bytes_or_text(binary, data))
        }
        "write" => {
            let [data] = exact_args(interp, args, name)?;
            file_write(interp, obj, &data)
        }
        "writelines" => {
            let [data] = exact_args(interp, args, name)?;
            for line in interp.collect_values(&data)? {
                file_write(interp, obj, &line)?;
            }
            Ok(Value::None)
        }
        "close" | "flush" => {
            let mut file = file.borrow_mut();
            let result =
                if name == "close" { close_file(&mut file) } else { file.writer.as_mut().map_or(Ok(()), Write::flush) };
            result.map(|()| Value::None).map_err(|e| Interp::os_error(&e, &file.path))
        }
        "readable" | "writable" => Ok(Value::Bool(file.borrow().reading == (name == "readable"))),
        "__enter__" => Ok(Value::Obj(obj.clone())),
        _ => unsupported(format!("file method {name}")),
    }
}

pub fn path_attr(_interp: &Interp, p: &Rc<str>, name: &str) -> R<Option<Value>> {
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
        "parents" => Value::tuple(
            std::iter::successors(Some(p.as_ref()), |&child| {
                let parent = parent_of(child);
                (parent != child).then_some(parent)
            })
            .skip(1)
            .map(path_value)
            .collect(),
        ),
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

fn stat_at(interp: &Interp, path: &str, follow: bool) -> R<Value> {
    metadata(path, follow).map(|m| stat_value(&m)).map_err(|e| Interp::os_error(&e, path))
}

fn fs_change(interp: &mut Interp, path: &str, operation: impl FnOnce() -> std::io::Result<()>) -> R<Value> {
    interp.commit()?;
    operation().map(|()| Value::None).map_err(|e| Interp::os_error(&e, path))
}

fn rename(interp: &mut Interp, from: &str, to: &str) -> R<()> {
    interp.commit()?;
    fs::rename(from, to).map_err(|e| Interp::os_error2(&e, from, Some(to)))
}

pub fn path_method(interp: &mut Interp, p: &Rc<str>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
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
        "iterdir" | "glob" | "rglob" => path_iter(interp, p, name, args, kw),
        "resolve" => {
            let strict = args.into_iter().next().or_else(|| take_kw(&mut kw, "strict")).is_some_and(|v| v.truthy());
            reject_kw(kw, name)?;
            if strict {
                let real = fs::canonicalize(p.as_ref()).map_err(|e| Interp::os_error(&e, p))?;
                Ok(path_value(real.to_str().unwrap_or(p)))
            } else {
                Ok(path_value(&realpath(interp, p)?))
            }
        }
        "absolute" => Ok(path_value(&absolute(interp, p)?)),
        "expanduser" => Ok(path_value(&expanduser(p))),
        "is_absolute" => Ok(Value::Bool(p.starts_with('/'))),
        "as_posix" | "__str__" | "__fspath__" => Ok(Value::Str(p.clone())),
        "as_uri" if !p.starts_with('/') => {
            Err(Interp::exc(ExcKind::ValueError, "relative paths can't be expressed as file URIs"))
        }
        "as_uri" => unsupported("as_uri quoting"),
        "joinpath" => join_paths(interp, p.to_string(), args),
        "with_name" | "with_stem" | "with_suffix" => path_with_name(interp, p, name, one_path(interp, args, name)?),
        "relative_to" | "is_relative_to" => path_relative_to(interp, p, name, args, kw),
        "stat" | "lstat" => {
            reject_kw(kw, name)?;
            stat_at(interp, p, name == "stat")
        }
        "samefile" => {
            let other = one_path(interp, args, name)?;
            let a = fs::metadata(p.as_ref()).map_err(|e| Interp::os_error(&e, p))?;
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
            check_encoding(interp, encoding)?;
            let errors = errors_arg(errors)?;
            let translate = !matches!(&newline, Some(Value::Str(s)) if matches!(&**s, "" | "\n"));
            let data = read_file(interp, path)?;
            Ok(Value::string(decode_text(interp, data, errors.as_deref(), translate)?))
        }
        "read_bytes" => {
            reject_kw(kw, name)?;
            Ok(Value::Bytes(Rc::from(read_file(interp, path)?)))
        }
        "open" => {
            let mode = args.next().or_else(|| take_kw(&mut kw, "mode"));
            let [encoding, errors, newline] = text_options(kw)?;
            let mode = match &mode {
                None => "r",
                Some(Value::Str(m)) => m,
                Some(_) => return unsupported("open mode type"),
            };
            open_path(interp, path, mode, encoding, errors, newline)
        }
        "write_text" | "write_bytes" => {
            let data = args.next().or_else(|| take_kw(&mut kw, "data"));
            let encoding = args.next().or_else(|| take_kw(&mut kw, "encoding"));
            let _errors = args.next().or_else(|| take_kw(&mut kw, "errors"));
            let newline = args.next().or_else(|| take_kw(&mut kw, "newline"));
            reject_kw(kw, name)?;
            check_encoding(interp, encoding)?;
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
            fs_change(interp, path, || fs::write(path, bytes))?;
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
            if mode.is_some() {
                return unsupported("mkdir mode");
            }
            fs_change(interp, path, || {
                let result = if parents { fs::create_dir_all(path) } else { fs::create_dir(path) };
                match result {
                    Err(e) if exist_ok && e.kind() == std::io::ErrorKind::AlreadyExists && is_dir(path) => Ok(()),
                    result => result,
                }
            })
        }
        "touch" => {
            let exist_ok = flag(&mut kw, "exist_ok", true);
            reject_kw(kw, name)?;
            fs_change(interp, path, || touch(path, exist_ok))
        }
        "unlink" => {
            let missing_ok =
                args.into_iter().next().or_else(|| take_kw(&mut kw, "missing_ok")).is_some_and(|v| v.truthy());
            reject_kw(kw, name)?;
            fs_change(interp, path, || match fs::remove_file(path) {
                Err(e) if missing_ok && e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => result,
            })
        }
        "rmdir" => {
            reject_kw(kw, name)?;
            fs_change(interp, path, || fs::remove_dir(path))
        }
        "rename" | "replace" => {
            reject_kw(kw, name)?;
            let target = one_path(interp, args, name)?;
            rename(interp, path, &target)?;
            Ok(path_value(&target))
        }
        "symlink_to" | "hardlink_to" => {
            let target = one_path(interp, args, name)?;
            interp.commit()?;
            let result = if name == "symlink_to" { symlink(&target, path) } else { fs::hard_link(&target, path) };
            result.map(|()| Value::None).map_err(|e| Interp::os_error2(&e, &target, Some(path)))
        }
        "chmod" => {
            let [mode] = exact_args(interp, args, name)?;
            let mode = expect_int(interp, &mode, "mode")?;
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

fn touch(path: &str, exist_ok: bool) -> std::io::Result<()> {
    if fs::metadata(path).is_err() {
        return fs::OpenOptions::new().create(true).append(true).open(path).map(drop);
    }
    if !exist_ok {
        return Err(already_exists());
    }
    let times =
        fs::FileTimes::new().set_modified(std::time::SystemTime::now()).set_accessed(std::time::SystemTime::now());
    fs::File::options().append(true).open(path)?.set_times(times)
}

fn path_iter(interp: &Interp, root: &str, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let items = if name == "iterdir" {
        reject_kw(kw, name)?;
        Vec::from_iter(list_dir(interp, root)?.into_iter().map(|n| path_value(&join_raw(root, &n))))
    } else {
        let case_sensitive = take_kw(&mut kw, "case_sensitive");
        let recurse = flag(&mut kw, "recurse_symlinks", false);
        reject_kw(kw, name)?;
        if case_sensitive.is_some_and(|v| !matches!(v, Value::None)) || recurse {
            return unsupported("glob options");
        }
        let pattern = one_path(interp, args, name)?;
        let pattern = if name == "rglob" { join_raw("**", &pattern) } else { pattern };
        Vec::from_iter(path_glob(interp, root, &pattern)?.into_iter().map(path_obj))
    };
    Ok(Interp::make_iter(Iter::Values(items.into_iter())))
}

fn path_with_name(interp: &Interp, path: &Rc<str>, method: &str, arg: String) -> R<Value> {
    let name = name_of(path);
    if name.is_empty() {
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
        "with_stem" => format!("{arg}{}", suffix_of(name)),
        _ if !arg.is_empty() && (!arg.starts_with('.') || arg == "." || arg.contains('/')) => {
            return Err(Interp::exc(ExcKind::ValueError, format!("Invalid suffix {}", Value::str(&arg).repr_string())));
        }
        _ => format!("{}{arg}", stem_of(name)),
    };
    Ok(path_value(&join_raw(parent_of(path), &name)))
}

fn path_relative_to(interp: &Interp, path: &str, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let walk_up = flag(&mut kw, "walk_up", false);
    reject_kw(kw, name)?;
    let [arg] = args.try_into().map_err(|_| Ex::Unsupported("relative_to options".into()))?;
    if walk_up {
        return unsupported("relative_to options");
    }
    let other = normalize(&fspath(interp, &arg)?);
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
    let seconds: f64 = meta.mtime().as_();
    let nanos: f64 = meta.mtime_nsec().as_();
    seconds + nanos / 1e9
}

pub fn stat_value(meta: &fs::Metadata) -> Value {
    Value::Obj(Rc::new(Obj::Stat(Stat {
        size: meta.len().cast_signed(),
        mtime: mtime(meta),
        mode: i64::from(meta.mode()),
    })))
}

pub fn list_dir(interp: &Interp, path: &str) -> R<Vec<String>> {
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
    is_dir_nofollow: bool,
}

fn scandir(path: &str) -> R<Vec<DirEntry>> {
    Ok(scan_walk_dir(path)?.unwrap_or_default())
}

fn scan_walk_dir(path: &str) -> R<Option<Vec<DirEntry>>> {
    fs::read_dir(dot_if_empty(path)).ok().map(read_dir_entries).transpose()
}

fn read_dir_entries(entries: fs::ReadDir) -> R<Vec<DirEntry>> {
    entries
        .filter_map(Result::ok)
        .map(|entry| {
            let name = entry_name(&entry)?;
            let file_type = entry.file_type().ok();
            let is_dir_nofollow = file_type.is_some_and(|t| t.is_dir());
            let is_dir = is_dir_nofollow
                || (file_type.is_some_and(|t| t.is_symlink()) && fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()));
            Ok(DirEntry { name, is_dir, is_dir_nofollow })
        })
        .collect()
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
            other => out.push_str(&regex::escape(&other.to_string())),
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

fn glob_matcher(pattern: &str, kind: &str) -> R<regex::Regex> {
    regex::Regex::new(&fnmatch_regex(pattern)).map_err(|_| Ex::Unsupported(format!("{kind} pattern")))
}

pub fn fnmatch(name: &str, pattern: &str) -> R<bool> {
    Ok(glob_matcher(pattern, "fnmatch")?.is_match(name))
}

/// Port of `CPython` 3.15's `_GlobberBase` for pathlib, including its traversal order.
pub fn path_glob(interp: &Interp, root: &str, pattern: &str) -> R<Vec<String>> {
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
    let start = if root.is_empty() { "/".into() } else { os_join(root, "") };
    let mut out = Vec::new();
    select(&parts, &start, false, &mut out)?;
    let anchor_len = anchor(root).len();
    for path in &mut out {
        if root == "." {
            *path = path.strip_prefix("./").ok_or_else(|| Ex::Unsupported("invalid glob path".into()))?.to_string();
        }
        if trailing_slash || (trim_recursive && path.len() > anchor_len && path.ends_with('/')) {
            path.pop();
        }
    }
    Ok(out)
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
        for entry in scandir(path)? {
            if !matcher.as_ref().is_none_or(|m| m.is_match(&entry.name)) {
                continue;
            }
            let mut child = os_join(path, &entry.name);
            if rest.is_empty() {
                out.push(child);
            } else if entry.is_dir {
                child.push('/');
                select(rest, &child, true, out)?;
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
    select(rest, path, exists, out)?;
    let mut stack = vec![path.to_string()];
    while let Some(dir) = stack.pop() {
        for entry in scandir(&dir)? {
            if rest.is_empty() || entry.is_dir_nofollow {
                let mut child = os_join(&dir, &entry.name);
                if rest.is_empty() {
                    out.push(child.clone());
                } else {
                    child.push('/');
                    select(rest, &child, true, out)?;
                }
                if entry.is_dir_nofollow {
                    stack.push(child);
                }
            }
        }
    }
    Ok(())
}

fn os_join(a: &str, b: &str) -> String {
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

pub fn glob_glob(interp: &Interp, args: Vec<Value>, mut kw: Kw) -> R<Vec<String>> {
    let recursive = flag(&mut kw, "recursive", false);
    let hidden = flag(&mut kw, "include_hidden", false);
    if take_kw(&mut kw, "root_dir").is_some_and(|v| !matches!(v, Value::None)) {
        return unsupported("glob root_dir");
    }
    reject_kw(kw, "glob")?;
    let pattern = one_path(interp, args, "glob")?;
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

pub fn walk_start(interp: &Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let topdown = flag(&mut kw, "topdown", true);
    if flag(&mut kw, "followlinks", false) || take_kw(&mut kw, "onerror").is_some_and(|v| !matches!(v, Value::None)) {
        return unsupported("os.walk options");
    }
    reject_kw(kw, "walk")?;
    if !topdown {
        return unsupported("os.walk bottom-up");
    }
    let top = one_path(interp, args, "walk")?;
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
    let iter = if matches!(item, Ok(Some(_))) { Iter::Walk(state) } else { Iter::Done };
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
            let mut path = fspath(interp, &first)?;
            for arg in args {
                path = os_join(&path, &fspath(interp, &arg)?);
            }
            Ok(Value::string(path))
        }
        "exists" | "isfile" | "isdir" | "islink" | "lexists" => {
            let [arg] = exact_args(interp, args, name)?;
            if matches!(arg, Value::Int(_)) {
                return unsupported("path from file descriptor");
            }
            Ok(metadata_test(&fspath(interp, &arg)?, name, true))
        }
        "basename" | "dirname" | "split" => {
            let path = one_path(interp, args, name)?;
            let (dir, base) = split(&path);
            Ok(match name {
                "basename" => Value::str(base),
                "dirname" => Value::str(dir),
                _ => Value::tuple(vec![Value::str(dir), Value::str(base)]),
            })
        }
        "splitext" => {
            let path = one_path(interp, args, name)?;
            let name = path.rsplit('/').next().unwrap_or_default().trim_start_matches('.');
            let suffix = name.rfind('.').and_then(|i| name.get(i..)).unwrap_or_default();
            let stem = path.strip_suffix(suffix).unwrap_or(&path);
            Ok(Value::tuple(vec![Value::str(stem), Value::str(suffix)]))
        }
        "abspath" => {
            let path = one_path(interp, args, name)?;
            let path = if path.starts_with('/') { path } else { os_join(&cwd(interp)?, &path) };
            Ok(Value::string(normpath(&path)))
        }
        "normpath" => Ok(Value::string(normpath(&one_path(interp, args, name)?))),
        "realpath" => Ok(Value::string(realpath(interp, &one_path(interp, args, name)?)?)),
        "expanduser" => Ok(Value::string(expanduser(&one_path(interp, args, name)?))),
        "isabs" => Ok(Value::Bool(one_path(interp, args, name)?.starts_with('/'))),
        "getsize" | "getmtime" => {
            let path = one_path(interp, args, name)?;
            let meta = fs::metadata(&path).map_err(|e| Interp::os_error(&e, &path))?;
            Ok(if name == "getsize" { Value::Int(meta.len().cast_signed()) } else { Value::Float(mtime(&meta)) })
        }
        "relpath" => relpath(interp, args),
        "commonprefix" => commonprefix(interp, args),
        _ => unsupported(format!("os.path.{name}")),
    }
}

fn relpath(interp: &Interp, args: Vec<Value>) -> R<Value> {
    arity(interp, &args, 1, 2, "relpath")?;
    let mut args = args.into_iter();
    let path = fspath(interp, &args.next().ok_or_else(|| Ex::Unsupported("missing path".into()))?)?;
    if path.is_empty() {
        return Err(Interp::exc(ExcKind::ValueError, "no path specified"));
    }
    let start = args.next().map_or_else(|| Ok(".".to_string()), |v| fspath(interp, &v))?;
    let base = cwd(interp)?;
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

fn commonprefix(interp: &mut Interp, args: Vec<Value>) -> R<Value> {
    let [arg] = exact_args(interp, args, "commonprefix")?;
    let strings = interp.collect_values(&arg)?.iter().map(|v| fspath(interp, v)).collect::<R<Vec<_>>>()?;
    let (Some(first), Some(last)) = (strings.iter().min(), strings.iter().max()) else { return Ok(Value::str("")) };
    let prefix = first.chars().zip(last.chars()).take_while(|(a, b)| a == b).map(|(c, _)| c).collect();
    Ok(Value::string(prefix))
}

pub fn os_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "getcwd" => Ok(Value::string(cwd(interp)?)),
        "listdir" => {
            reject_kw(kw, name)?;
            let path = args.into_iter().next().map_or_else(|| Ok(".".to_string()), |v| fspath(interp, &v))?;
            Ok(Value::list(list_dir(interp, &path)?.into_iter().map(Value::string).collect()))
        }
        "walk" => walk_start(interp, args, kw),
        "makedirs" | "mkdir" => {
            let exist_ok = flag(&mut kw, "exist_ok", false);
            reject_kw(kw, name)?;
            arity(interp, &args, 1, 3, name)?;
            let [arg] = args.try_into().map_err(|_| Ex::Unsupported("mkdir mode".into()))?;
            let path = fspath(interp, &arg)?;
            fs_change(interp, &path, || {
                if name == "mkdir" {
                    fs::create_dir(&path)
                } else if fs::symlink_metadata(&path).is_err() {
                    fs::create_dir_all(&path)
                } else if exist_ok && is_dir(&path) {
                    Ok(())
                } else {
                    Err(already_exists())
                }
            })
        }
        "remove" | "unlink" | "rmdir" => {
            reject_kw(kw, name)?;
            let path = one_path(interp, args, name)?;
            fs_change(interp, &path, || if name == "rmdir" { fs::remove_dir(&path) } else { fs::remove_file(&path) })
        }
        "rename" | "replace" => {
            reject_kw(kw, name)?;
            let (from, to) = two_paths(interp, args, name)?;
            rename(interp, &from, &to).map(|()| Value::None)
        }
        "getenv" => {
            reject_kw(kw, name)?;
            arity(interp, &args, 1, 2, name)?;
            let mut args = args.into_iter();
            let environ = interp.environ.clone();
            let Value::Dict(d) = environ else { return unsupported("environ") };
            let key = Interp::key(args.next().ok_or_else(|| Ex::Unsupported("getenv without key".into()))?)?;
            Ok(d.borrow().map.get(&key).cloned().or_else(|| args.next()).unwrap_or(Value::None))
        }
        "getpid" => Ok(Value::Int(i64::from(std::process::id()))),
        "cpu_count" => {
            let n: i64 = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.as_();
            Ok(if n > 0 { Value::Int(n) } else { Value::None })
        }
        "stat" | "lstat" => {
            reject_kw(kw, name)?;
            stat_at(interp, &one_path(interp, args, name)?, name == "stat")
        }
        "fspath" => Ok(Value::string(one_path(interp, args, name)?)),
        "system" => {
            let cmd = one_path(interp, args, name)?;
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
            let path = one_path(interp, args, name)?;
            fs_change(interp, &path, || std::env::set_current_dir(&path))
        }
        _ => unsupported(format!("os.{name}")),
    }
}

pub fn shutil_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "which" => {
            reject_kw(kw, name)?;
            which(interp, one_path(interp, args, name)?)
        }
        "copy" | "copy2" | "copyfile" | "move" => {
            reject_kw(kw, name)?;
            let (src, mut dst) = two_paths(interp, args, name)?;
            if name != "copyfile" && is_dir(&dst) {
                let file = if name == "move" { src.trim_end_matches('/') } else { &src };
                dst = os_join(&dst, split(file).1);
            }
            if name == "move" {
                interp.commit()?;
                match fs::rename(&src, &dst) {
                    Ok(()) => {}
                    Err(e) if e.raw_os_error() == Some(libc::EXDEV) => return unsupported("cross-device move"),
                    Err(e) => return Err(Interp::os_error(&e, &src)),
                }
            } else {
                if is_dir(&src) {
                    return Err(Interp::os_error(&std::io::Error::from_raw_os_error(libc::EISDIR), &src));
                }
                fs_change(interp, &src, || fs::copy(&src, &dst).map(drop))?;
                if name == "copy2" {
                    let meta = fs::metadata(&src).map_err(|e| Interp::os_error(&e, &src))?;
                    if let Ok(modified) = meta.modified()
                        && let Ok(file) = fs::File::options().write(true).open(&dst)
                    {
                        let _ = file.set_times(fs::FileTimes::new().set_modified(modified));
                    }
                }
            }
            Ok(Value::string(dst))
        }
        "rmtree" => {
            let ignore = flag(&mut kw, "ignore_errors", false);
            reject_kw(kw, name)?;
            let path = one_path(interp, args, name)?;
            fs_change(interp, &path, || {
                let result = fs::remove_dir_all(&path);
                if ignore { Ok(()) } else { result }
            })
        }
        "copytree" => {
            let dirs_exist_ok = flag(&mut kw, "dirs_exist_ok", false);
            reject_kw(kw, name)?;
            let (src, dst) = two_paths(interp, args, name)?;
            if !dirs_exist_ok && fs::symlink_metadata(&dst).is_ok() {
                return Err(Interp::os_error(&already_exists(), &dst));
            }
            interp.commit()?;
            copy_tree(interp, &src, &dst)?;
            Ok(Value::string(dst))
        }
        _ => unsupported(format!("shutil.{name}")),
    }
}

fn which(interp: &Interp, cmd: String) -> R<Value> {
    let executable = |path: &str| fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if cmd.contains('/') {
        return Ok(if executable(&cmd) { Value::string(cmd) } else { Value::None });
    }
    let Value::Dict(env) = &interp.environ else { return unsupported("which without PATH") };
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

fn copy_tree(interp: &Interp, src: &str, dst: &str) -> R<()> {
    fs::create_dir_all(dst).map_err(|e| Interp::os_error(&e, dst))?;
    for entry in fs::read_dir(src).map_err(|e| Interp::os_error(&e, src))? {
        let entry = entry.map_err(|e| Interp::os_error(&e, src))?;
        let name = entry.file_name().into_string().map_err(|_| Ex::Unsupported("non-UTF-8 name".into()))?;
        let from = os_join(src, &name);
        let to = os_join(dst, &name);
        let file_type = entry.file_type().map_err(|e| Interp::os_error(&e, &from))?;
        if file_type.is_symlink() {
            let target = fs::read_link(&from).map_err(|e| Interp::os_error(&e, &from))?;
            symlink(target, &to).map_err(|e| Interp::os_error(&e, &to))?;
        } else if file_type.is_dir() {
            copy_tree(interp, &from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| Interp::os_error(&e, &from))?;
        }
    }
    Ok(())
}

fn stdin_read(interp: &mut Interp, line: bool) -> R<String> {
    if interp.stdin_buffer.is_none() {
        interp.commit()?;
        interp.stdin_consumed = true;
        let mut data = Vec::new();
        std::io::stdin().read_to_end(&mut data).map_err(|e| Interp::os_error(&e, "<stdin>"))?;
        interp.stdin_buffer = Some((decode_text(interp, data, None, true)?, 0));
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
