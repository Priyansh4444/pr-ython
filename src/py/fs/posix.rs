//! The functions of `os` that ask the system about files and processes or change them, and
//! `os.scandir`.

use super::{flag, fs_change, metadata, os_join, reject_kw, split, stat_value, system_path};
use crate::py::builtins::{Kw, arity, expect_int, take_kw};
use crate::py::interp::{Ex, Interp, Iter, R, unsupported};
use crate::py::objects::Obj;
use crate::py::shared::{Shared, Text};
use crate::py::value::{ExcKind, Value, str_repr};
use num_traits::AsPrimitive;
use std::cell::OnceCell;
use std::ffi::CString;
use std::fs;
use std::io::{Error, IsTerminal, Read};
use std::os::unix::fs::{DirEntryExt, PermissionsExt};
use std::rc::Rc;

/// An `os.DirEntry`.
#[derive(Debug)]
pub struct Entry {
    name: Text,
    pub path: Text,
    inode: u64,
    kind: Option<fs::FileType>,
    /// What `stat()` found, of the target of a link and of the entry itself.
    stats: [OnceCell<fs::Metadata>; 2],
}

/// Where an `os.scandir` is.
#[derive(Debug)]
pub struct Scan {
    directory: String,
    entries: fs::ReadDir,
}

pub const SCAN: &str = "posix.ScandirIterator";

impl Entry {
    fn stat(&self, follow: bool) -> std::io::Result<&fs::Metadata> {
        let [target, own] = &self.stats;
        // Without a link in between, they are the same.
        let cell = if follow && self.kind.is_none_or(|kind| kind.is_symlink()) { target } else { own };
        if let Some(stat) = cell.get() {
            return Ok(stat);
        }
        let stat = metadata(&self.path, follow)?;
        Ok(cell.get_or_init(|| stat))
    }

    pub fn attr(&self, name: &str) -> Option<Value> {
        match name {
            "name" => Some(Value::Str(self.name.clone())),
            "path" => Some(Value::Str(self.path.clone())),
            _ => None,
        }
    }

    pub fn repr_into(&self, out: &mut String) {
        out.push_str("<DirEntry ");
        str_repr(&self.name, out);
        out.push('>');
    }

    pub fn method(&self, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
        arity(args, 0, 0, name)?;
        let follow = matches!(name, "is_dir" | "is_file" | "stat") && flag(&mut kw, "follow_symlinks", true);
        reject_kw(kw, name)?;
        match name {
            "is_symlink" => Ok(Value::Bool(self.kind.is_some_and(|kind| kind.is_symlink()))),
            "is_dir" | "is_file" => {
                let holds = |kind: fs::FileType| if name == "is_dir" { kind.is_dir() } else { kind.is_file() };
                match self.kind {
                    Some(kind) if !follow || !kind.is_symlink() => Ok(Value::Bool(holds(kind))),
                    _ => match self.stat(follow) {
                        Ok(stat) => Ok(Value::Bool(holds(stat.file_type()))),
                        Err(error) if error.raw_os_error() == Some(libc::ENOENT) => Ok(Value::Bool(false)),
                        Err(error) => Err(Interp::os_error(&error, &self.path)),
                    },
                }
            }
            "stat" => self.stat(follow).map(stat_value).map_err(|error| Interp::os_error(&error, &self.path)),
            "inode" => Ok(Value::Int(self.inode.cast_signed())),
            "__fspath__" => Ok(Value::Str(self.path.clone())),
            _ => unsupported(format!("DirEntry.{name}")),
        }
    }
}

impl Scan {
    pub fn next_value(&mut self) -> R<Option<Value>> {
        let Some(entry) = self.entries.next() else { return Ok(None) };
        let entry = entry.map_err(|error| Interp::os_error(&error, &self.directory))?;
        let Ok(name) = entry.file_name().into_string() else { return unsupported("non-UTF-8 file names") };
        let path = os_join(&self.directory, &name).into();
        let (inode, kind) = (entry.ino(), entry.file_type().ok());
        let entry = Entry { name: name.into(), path, inode, kind, stats: Default::default() };
        Ok(Some(Value::Obj(Rc::new(Obj::Entry(Box::new(entry))))))
    }
}

/// Takes the one argument that must be there.
fn one(args: &[Value], kw: Kw, name: &str) -> R<Value> {
    reject_kw(kw, name)?;
    arity(args, 1, 1, name)?;
    args.first().cloned().ok_or_else(|| Ex::Unsupported("missing argument".into()))
}

fn small<T: TryFrom<i64>>(value: &Value, name: &str) -> R<T> {
    T::try_from(expect_int(value, name)?).map_err(|_| Ex::Unsupported(format!("{name} out of range")))
}

fn done(result: libc::c_int) -> std::io::Result<()> {
    if result == -1 { Err(Error::last_os_error()) } else { Ok(()) }
}

fn c_path(path: &str) -> R<CString> {
    CString::new(path).map_err(|_| Interp::exc(ExcKind::ValueError, "embedded null byte"))
}

/// The argument of a function that takes no more, or a path and another one.
fn path_and(args: &[Value], kw: &mut Kw, name: &str, second: &str) -> R<(String, Option<Value>)> {
    arity(args, 0, 2, name)?;
    let mut args = args.iter().cloned();
    let Some(path) = args.next().or_else(|| take_kw(kw, "path")) else {
        return unsupported(format!("{name}() without a path"));
    };
    let path = system_path(&path, name)?;
    c_path(&path)?;
    Ok((path, args.next().or_else(|| take_kw(kw, second))))
}

pub fn function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    match name {
        "scandir" => scandir(args, kw),
        "chmod" => {
            let (path, mode) = path_and(args, &mut kw, name, "mode")?;
            reject_kw(kw, name)?;
            let Some(mode) = mode else { return unsupported("chmod() without a mode") };
            let mode = small(&mode, "mode")?;
            fs_change(interp, &path, || fs::set_permissions(&path, fs::Permissions::from_mode(mode)))
        }
        "access" => {
            let (path, mode) = path_and(args, &mut kw, name, "mode")?;
            reject_kw(kw, name)?;
            let Some(mode) = mode else { return unsupported("access() without a mode") };
            let (path, mode) = (c_path(&path)?, small(&mode, "mode")?);
            // SAFETY: the path ends in NUL and outlives the call.
            Ok(Value::Bool(unsafe { libc::access(path.as_ptr(), mode) } == 0))
        }
        "truncate" => {
            let (path, length) = path_and(args, &mut kw, name, "length")?;
            reject_kw(kw, name)?;
            let Some(length) = length else { return unsupported("truncate() without a length") };
            let (target, length) = (c_path(&path)?, small(&length, "length")?);
            // SAFETY: as above.
            fs_change(interp, &path, || done(unsafe { libc::truncate(target.as_ptr(), length) }))
        }
        "utime" => utime(interp, args, kw),
        "removedirs" => {
            let path = system_path(&one(args, kw, name)?, "rmdir")?;
            fs_change(interp, &path, || fs::remove_dir(&path))?;
            let (mut head, tail) = split(&path);
            if tail.is_empty() {
                head = split(head).0;
            }
            while !head.is_empty() && !split(head).1.is_empty() && fs::remove_dir(head).is_ok() {
                head = split(head).0;
            }
            Ok(Value::None)
        }
        "sched_getaffinity" | "sched_setaffinity" | "process_cpu_count" => affinity(interp, name, args, kw),
        "fsencode" | "fsdecode" => {
            let path = one(args, kw, name)?;
            match (&path, name) {
                (Value::Bytes(_), "fsencode") => return Ok(path),
                (Value::Bytes(bytes), _) => {
                    return std::str::from_utf8(bytes).map(Value::str).or_else(|_| unsupported("a path outside UTF-8"));
                }
                _ => {}
            }
            let path = super::fspath(&path)?;
            Ok(if name == "fsencode" { Value::Bytes(Shared::from(path.into_bytes())) } else { Value::string(path) })
        }
        "urandom" => {
            let count: usize = match small(&one(args, kw, name)?, "size") {
                Err(Ex::Unsupported(_)) => return unsupported("urandom() of this size"),
                count => count?,
            };
            let mut bytes = vec![0; count];
            fs::File::open("/dev/urandom")
                .and_then(|mut file| file.read_exact(&mut bytes))
                .map_err(|error| Interp::os_error(&error, "/dev/urandom"))?;
            Ok(Value::Bytes(Shared::from(bytes)))
        }
        "isatty" => {
            let terminal = match one(args, kw, name)? {
                Value::Int(0) => std::io::stdin().is_terminal(),
                Value::Int(1) => std::io::stdout().is_terminal(),
                Value::Int(2) => std::io::stderr().is_terminal(),
                _ => return unsupported("isatty() of this"),
            };
            Ok(Value::Bool(terminal))
        }
        "write" => {
            reject_kw(kw, name)?;
            let [Value::Int(fd @ 1..=2), Value::Bytes(data)] = args else { return unsupported("os.write() of this") };
            let fd = small(&Value::Int(*fd), "fd")?;
            // What `sys.stdout` still buffers stays behind it.
            interp.commit()?;
            // SAFETY: the buffer is valid for its length.
            let written = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
            match i64::try_from(written) {
                Ok(written @ 0..) => Ok(Value::Int(written)),
                _ => Err(Interp::os_error_bare(&Error::last_os_error())),
            }
        }
        "_exit" => {
            let code = small(&one(args, kw, name)?, "status")?;
            interp.commit()?;
            // SAFETY: ends the process at once, as asked, without writing what is buffered.
            unsafe { libc::_exit(code) }
        }
        "umask" => {
            let mask = small(&one(args, kw, name)?, "mask")?;
            interp.commit()?;
            // SAFETY: takes and returns a plain integer.
            Ok(Value::Int(i64::from(unsafe { libc::umask(mask) })))
        }
        "strerror" => {
            let code: i32 = small(&one(args, kw, name)?, "code")?;
            let text = Error::from_raw_os_error(code).to_string();
            Ok(Value::str(text.strip_suffix(&format!(" (os error {code})")).unwrap_or(&text)))
        }
        _ => plain(name, args, kw),
    }
}

/// What the system tells of this process and itself.
fn plain(name: &str, args: &[Value], kw: Kw) -> R<Value> {
    reject_kw(kw, name)?;
    arity(args, 0, 0, name)?;
    // SAFETY: these take nothing, always succeed and return plain integers.
    let number = unsafe {
        match name {
            "getppid" => i64::from(libc::getppid()),
            "getuid" => i64::from(libc::getuid()),
            "geteuid" => i64::from(libc::geteuid()),
            "getgid" => i64::from(libc::getgid()),
            "getegid" => i64::from(libc::getegid()),
            "getpgrp" => i64::from(libc::getpgrp()),
            "getloadavg" => return load_average(),
            _ => return unsupported(format!("os.{name}")),
        }
    };
    Ok(Value::Int(number))
}

fn load_average() -> R<Value> {
    let mut loads = [0.0; 3];
    // SAFETY: the buffer holds the three numbers asked for.
    if unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) } != 3 {
        return Err(Interp::exc(ExcKind::OSError, "Load averages are unobtainable"));
    }
    Ok(Value::tuple(loads.into_iter().map(Value::Float).collect()))
}

fn scandir(args: &[Value], mut kw: Kw) -> R<Value> {
    arity(args, 0, 1, "scandir")?;
    let directory = args.first().cloned().or_else(|| take_kw(&mut kw, "path"));
    reject_kw(kw, "scandir")?;
    let directory = match directory {
        None | Some(Value::None) => ".".into(),
        Some(path) => system_path(&path, "scandir")?,
    };
    let entries = fs::read_dir(&directory).map_err(|error| Interp::os_error(&error, &directory))?;
    Ok(Interp::make_iter(Iter::Scan(Box::new(Scan { directory, entries }))))
}

/// Only Linux has these, apart from the count.
#[cfg(not(target_os = "linux"))]
fn affinity(_: &mut Interp, name: &str, _: &[Value], _: Kw) -> R<Value> {
    unsupported(format!("os.{name}() on this system"))
}

#[cfg(target_os = "linux")]
fn affinity(interp: &mut Interp, name: &str, args: &[Value], kw: Kw) -> R<Value> {
    reject_kw(kw, name)?;
    let count = match name {
        "process_cpu_count" => 0,
        "sched_getaffinity" => 1,
        _ => 2,
    };
    arity(args, count, count, name)?;
    let pid: libc::pid_t = args.first().map_or(Ok(0), |pid| small(pid, "pid"))?;
    // SAFETY: an all-zero set is the empty one.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let most = size_of::<libc::cpu_set_t>().saturating_mul(8);
    if let Some(cpus) = args.get(1) {
        for cpu in interp.collect_unordered(cpus)? {
            let cpu: usize = match small(&cpu, "cpu") {
                Ok(cpu) if cpu < most => cpu,
                _ => return unsupported("sched_setaffinity() of these CPUs"),
            };
            // SAFETY: `cpu` is within the set.
            unsafe { libc::CPU_SET(cpu, &mut set) };
        }
        interp.commit()?;
        // SAFETY: the set is valid and has this size.
        let result = unsafe { libc::sched_setaffinity(pid, size_of_val(&set), &raw const set) };
        return done(result).map(|()| Value::None).map_err(|error| Interp::os_error_bare(&error));
    }
    // SAFETY: as above.
    let result = unsafe { libc::sched_getaffinity(pid, size_of_val(&set), &raw mut set) };
    done(result).map_err(|error| Interp::os_error_bare(&error))?;
    // SAFETY: `cpu` is within the set.
    let cpus = (0..most).filter(|cpu| unsafe { libc::CPU_ISSET(*cpu, &set) });
    if name == "process_cpu_count" {
        return Ok(Value::Int(i64::try_from(cpus.count()).unwrap_or_default()));
    }
    let mut found = crate::py::value::KeySet::default();
    for cpu in cpus {
        found.insert(crate::py::value::Key(Value::Int(i64::try_from(cpu).unwrap_or_default())));
    }
    Ok(Value::Set(Rc::new(std::cell::RefCell::new(found))))
}

/// Seconds as whole ones and nanoseconds, rounded down.
fn time_of(value: &Value) -> R<libc::timespec> {
    let (seconds, nanos) = match value {
        Value::Int(seconds) => (*seconds, 0),
        Value::Float(time) if time.abs() < 1e15 => {
            let whole = time.trunc();
            let (mut whole, mut nanos) = (whole, ((time - whole) * 1e9).floor());
            if nanos < 0.0 {
                (whole, nanos) = (whole - 1.0, nanos + 1e9);
            } else if nanos >= 1e9 {
                (whole, nanos) = (whole + 1.0, nanos - 1e9);
            }
            (whole.as_(), nanos.as_())
        }
        _ => return unsupported("this file time"),
    };
    Ok(timespec(seconds, nanos))
}

const fn timespec(seconds: i64, nanos: i64) -> libc::timespec {
    libc::timespec { tv_sec: seconds, tv_nsec: nanos }
}

fn utime(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let (path, times) = path_and(args, &mut kw, "utime", "times")?;
    let exact = take_kw(&mut kw, "ns");
    let follow = flag(&mut kw, "follow_symlinks", true);
    reject_kw(kw, "utime")?;
    let pair = |value: &Value| match value {
        Value::Tuple(times) if times.len() == 2 => Ok(times.to_vec()),
        _ => unsupported("these file times"),
    };
    let times = match (times, exact) {
        (None | Some(Value::None), None) => None,
        (Some(times), None) => Some(pair(&times)?.iter().map(time_of).collect::<R<Vec<_>>>()?),
        (None, Some(times)) => {
            let times = pair(&times)?;
            let times = times.iter().map(|time| {
                let time = expect_int(time, "ns")?;
                let second = 1_000_000_000;
                Ok(timespec(time.div_euclid(second), time.rem_euclid(second)))
            });
            Some(times.collect::<R<Vec<_>>>()?)
        }
        _ => return unsupported("utime() with both times and ns"),
    };
    let target = c_path(&path)?;
    let times = times.as_ref().map_or(std::ptr::null(), Vec::as_ptr);
    let flags = if follow { 0 } else { libc::AT_SYMLINK_NOFOLLOW };
    // SAFETY: the path ends in NUL, and the times are the two it reads or a null pointer.
    fs_change(interp, &path, || done(unsafe { libc::utimensat(libc::AT_FDCWD, target.as_ptr(), times, flags) }))
}

/// `os.path.ismount`.
pub fn is_mount(path: &str) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Ok(own) = fs::symlink_metadata(path) else { return false };
    if own.file_type().is_symlink() {
        return false;
    }
    let parent = os_join(path, "..");
    let real = || fs::symlink_metadata(super::realpath(&parent).unwrap_or_default());
    let Ok(parent) = fs::symlink_metadata(&parent).or_else(|_| real()) else { return false };
    own.dev() != parent.dev() || own.ino() == parent.ino()
}

/// `os.path.expandvars` with the program's environment.
pub fn expand_vars(text: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let (mut out, mut rest) = (String::new(), text);
    while let Some(at) = rest.find('$') {
        let (before, variable) = rest.split_at_checked(at).unwrap_or((rest, ""));
        out.push_str(before);
        let after = variable.get(1..).unwrap_or_default();
        let braced = after.strip_prefix('{').and_then(|inner| inner.split_once('}'));
        let (name, marks) = braced.map_or_else(
            || (after.get(..after.find(|c| !word(c)).unwrap_or(after.len())).unwrap_or_default(), 1),
            |(name, _)| (name, 3),
        );
        let len = name.len().saturating_add(marks);
        let (shown, following) = variable.split_at_checked(len).unwrap_or((variable, ""));
        match lookup(name) {
            Some(value) if !name.is_empty() => out.push_str(&value),
            _ => out.push_str(shown),
        }
        rest = following;
    }
    out.push_str(rest);
    out
}
