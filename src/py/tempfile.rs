//! `tempfile`: `TemporaryDirectory`, `mkdtemp` and `gettempdir`, with `CPython`'s name pattern
//! and search order. Names are random in both, so no output depends on matching them.

use super::builtins::{Kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::Obj;
use super::random::Mt;
use super::shared::Text;
use super::value::Value;
use std::cell::{Cell, RefCell};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::rc::Rc;

const CHARACTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
/// `os.TMP_MAX`: how many names to try before giving up.
const ATTEMPTS: usize = 10_000;

/// A `TemporaryDirectory`: removed by `cleanup()`, at the end of its `with` block, when the
/// last reference goes, or when the program ends.
#[derive(Debug)]
pub struct TempDir {
    pub name: Text,
    /// Whether the finalizer is still armed: `cleanup()` and the `with` exit disarm it.
    armed: Cell<bool>,
    ignore_errors: bool,
    pub delete: bool,
}

impl TempDir {
    /// `TemporaryDirectory.cleanup()`: removes the tree if the finalizer was armed or the
    /// directory exists. A missing entry is not an error.
    pub fn cleanup(&self) -> R<()> {
        let armed = self.armed.replace(false);
        if !armed && std::fs::symlink_metadata(&*self.name).is_err() {
            return Ok(());
        }
        match super::fs::rmtree(&self.name, self.ignore_errors) {
            Ok(()) => Ok(()),
            Err((error, _)) if error.kind() == ErrorKind::NotFound => Ok(()),
            // CPython resets permissions and retries; leave that to it.
            Err((error, _)) if error.kind() == ErrorKind::PermissionDenied => {
                unsupported("TemporaryDirectory cleanup of read-only entries")
            }
            Err((error, at)) => Err(Interp::os_error(&error, &at)),
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if self.armed.replace(false) {
            let _ = super::fs::rmtree(&self.name, true);
        }
    }
}

thread_local! {
    static NAMES: RefCell<Option<Box<Mt>>> = const { RefCell::new(None) };
    static TEMPDIR: RefCell<Option<Text>> = const { RefCell::new(None) };
}

fn random_name() -> String {
    NAMES.with_borrow_mut(|rng| {
        let rng = rng.get_or_insert_with(Mt::from_entropy);
        (0..8)
            .map(|_| {
                let index = usize::try_from(rng.below(37)).unwrap_or_default();
                char::from(CHARACTERS.get(index).copied().unwrap_or(b'_'))
            })
            .collect()
    })
}

fn text_arg(value: Option<Value>, default: &str) -> R<String> {
    match value {
        None | Some(Value::None) => Ok(default.to_owned()),
        Some(Value::Str(s)) => Ok(s.to_string()),
        Some(_) => unsupported("tempfile name part that is not a str"),
    }
}

/// `tempfile.gettempdir()`: the first of `$TMPDIR`, `$TEMP`, `$TMP`, /tmp, /var/tmp, /usr/tmp and
/// the working directory where a file can be created.
pub fn gettempdir(interp: &Interp) -> R<Text> {
    if let Some(dir) = TEMPDIR.with_borrow(Clone::clone) {
        return Ok(dir);
    }
    let Value::Dict(environ) = interp.environ().clone() else { return unsupported("environ") };
    let mut candidates: Vec<String> = ["TMPDIR", "TEMP", "TMP"]
        .iter()
        .filter_map(|name| match environ.borrow().map.get(&super::value::Key(Value::str(name))) {
            Some(Value::Str(dir)) => Some(dir.to_string()),
            _ => None,
        })
        .collect();
    candidates.extend(["/tmp", "/var/tmp", "/usr/tmp"].map(String::from));
    candidates.push(super::fs::cwd()?);
    for dir in candidates {
        let dir = if dir == "." { dir } else { super::fs::abspath(dir)? };
        for _ in 0..100 {
            let probe = format!("{dir}/{}", random_name());
            let created = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&probe);
            match created {
                Ok(mut file) => {
                    let written = std::io::Write::write_all(&mut file, b"blat");
                    drop(file);
                    let _ = std::fs::remove_file(&probe);
                    if written.is_ok() {
                        let dir: Text = dir.into();
                        TEMPDIR.with_borrow_mut(|cached| *cached = Some(dir.clone()));
                        return Ok(dir);
                    }
                    break;
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(_) => break,
            }
        }
    }
    unsupported("no usable temporary directory")
}

/// `tempfile.mkdtemp()`: a new directory only the user can enter, named `dir/prefix+XXXXXXXX+suffix`.
fn mkdtemp(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<String> {
    let mut args = args.into_iter();
    let suffix = text_arg(args.next().or_else(|| take_kw(&mut kw, "suffix")), "")?;
    let prefix = text_arg(args.next().or_else(|| take_kw(&mut kw, "prefix")), "tmp")?;
    let dir = match args.next().or_else(|| take_kw(&mut kw, "dir")) {
        None | Some(Value::None) => gettempdir(interp)?.to_string(),
        Some(value) => super::fs::fspath(&value)?,
    };
    if args.next().is_some() {
        return unsupported("mkdtemp extra arguments");
    }
    super::builtins::no_kw(&kw, "mkdtemp")?;
    interp.commit()?;
    for _ in 0..ATTEMPTS {
        let path = super::fs::os_join(&dir, &format!("{prefix}{}{suffix}", random_name()));
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return super::fs::abspath(path),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(Interp::os_error(&error, &path)),
        }
    }
    unsupported("no usable temporary directory name")
}

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "gettempdir" => {
            super::builtins::arity(&args, 0, 0, name)?;
            super::builtins::no_kw(&kw, name)?;
            Ok(Value::Str(gettempdir(interp)?))
        }
        "mkdtemp" => Ok(Value::string(mkdtemp(interp, args, kw)?)),
        "TemporaryDirectory" => {
            let ignore_errors = args.get(3).cloned().or_else(|| take_kw(&mut kw, "ignore_cleanup_errors"));
            let delete = take_kw(&mut kw, "delete");
            let ignore_errors = ignore_errors.is_some_and(|v| v.truthy());
            let delete = delete.is_none_or(|v| v.truthy());
            let args: Vec<Value> = args.into_iter().take(3).collect();
            let name = mkdtemp(interp, args, kw)?;
            let dir = TempDir { name: name.into(), armed: Cell::new(true), ignore_errors, delete };
            let obj = Rc::new(Obj::TempDir(dir));
            interp.track_temp_dir(&obj);
            Ok(Value::Obj(obj))
        }
        _ => unsupported(format!("tempfile.{name}")),
    }
}

pub fn method(dir: &TempDir, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    super::builtins::no_kw(kw, name)?;
    match name {
        "cleanup" => {
            super::builtins::arity(args, 0, 0, name)?;
            dir.cleanup()?;
            Ok(Value::None)
        }
        _ => Err(Ex::Unsupported(format!("TemporaryDirectory.{name}"))),
    }
}
