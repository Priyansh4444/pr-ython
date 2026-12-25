//! `tempfile`, with `CPython`'s name pattern and search order, and the descriptors it opens.
//! Names are random in both, so no output depends on matching them.

use super::builtins::{Kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::{Obj, Origin};
use super::random::Mt;
use super::shared::Text;
use super::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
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
    /// The files behind the descriptors that `mkstemp` gave and that are still open.
    static DESCRIPTORS: RefCell<HashMap<i32, File>> = RefCell::new(HashMap::new());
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

/// What a new temporary name is made of.
struct Pattern {
    suffix: String,
    prefix: String,
    dir: String,
}

impl Pattern {
    /// The `suffix`, `prefix` and `dir` that all functions take.
    fn new(interp: &Interp, given: [Option<Value>; 3], kw: &mut Kw) -> R<Self> {
        let [suffix, prefix, dir] = given;
        let suffix = text_arg(suffix.or_else(|| take_kw(kw, "suffix")), "")?;
        let prefix = text_arg(prefix.or_else(|| take_kw(kw, "prefix")), "tmp")?;
        let dir = match dir.or_else(|| take_kw(kw, "dir")) {
            None | Some(Value::None) => gettempdir(interp)?.to_string(),
            Some(value) => super::fs::fspath(&value)?,
        };
        Ok(Self { suffix, prefix, dir })
    }

    fn name(&self) -> String {
        super::fs::os_join(&self.dir, &format!("{}{}{}", self.prefix, random_name(), self.suffix))
    }

    /// Has `create` make something with a name that is not taken, and gives its full path.
    fn create<T>(&self, interp: &mut Interp, create: impl Fn(&str) -> std::io::Result<T>) -> R<(T, String)> {
        if !interp.out.committed() && !Path::new(&self.dir).is_dir() {
            return unsupported("frames of tempfile without a directory");
        }
        interp.commit()?;
        for _ in 0..ATTEMPTS {
            let path = self.name();
            match create(&path) {
                Ok(created) => return Ok((created, super::fs::abspath(path)?)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(Interp::os_error(&error, &path)),
            }
        }
        unsupported("no usable temporary name")
    }

    /// A new file that only the user can read and write.
    fn file(&self, interp: &mut Interp) -> R<(File, String)> {
        self.create(interp, |path| {
            std::fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path)
        })
    }
}

fn arguments<const N: usize>(args: Vec<Value>, name: &str) -> R<[Option<Value>; N]> {
    if args.len() > N {
        return unsupported(format!("arguments of tempfile.{name}"));
    }
    let mut args = args.into_iter();
    Ok(std::array::from_fn(|_| args.next()))
}

/// `tempfile.mkdtemp()`: a new directory only the user can enter.
fn mkdtemp(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<String> {
    let pattern = Pattern::new(interp, arguments(args, "mkdtemp")?, &mut kw)?;
    super::builtins::no_kw(&kw, "mkdtemp")?;
    let ((), path) = pattern.create(interp, |path| std::fs::DirBuilder::new().mode(0o700).create(path))?;
    Ok(path)
}

/// Deletes the file of a `NamedTemporaryFile` when it is closed or no longer used.
#[derive(Debug)]
pub struct Removal(Text);

impl Drop for Removal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&*self.0);
    }
}

fn named_temporary_file(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let name = "NamedTemporaryFile";
    let [mode, buffering, encoding, newline, suffix, prefix, dir, delete] = arguments(args, name)?;
    let Some(Value::Str(mode)) = mode.or_else(|| take_kw(&mut kw, "mode")) else {
        return unsupported("a temporary file that is read and written");
    };
    let encoding = encoding.or_else(|| take_kw(&mut kw, "encoding"));
    let options = [encoding, take_kw(&mut kw, "errors"), newline.or_else(|| take_kw(&mut kw, "newline"))];
    let delete = delete.or_else(|| take_kw(&mut kw, "delete")).is_none_or(|delete| delete.truthy());
    let pattern = Pattern::new(interp, [suffix, prefix, dir], &mut kw)?;
    super::builtins::no_kw(&kw, name)?;
    let (mut file, letter) = super::fs::new_file("", &mode, options)?;
    if letter != b'w' || buffering.is_some() {
        return unsupported("options of NamedTemporaryFile");
    }
    let (handle, path) = pattern.file(interp)?;
    file.path = path.into();
    file.origin = Origin::Temporary(delete.then(|| Removal(file.path.clone())));
    Ok(super::fs::written_to(interp, file, std::io::BufWriter::new(handle)))
}

/// `os.close()` and `os.fdopen()` of a descriptor from `mkstemp`.
pub fn descriptor_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let [descriptor, mode] = arguments(args, name)?;
    let number = match descriptor {
        Some(Value::Int(number)) => i32::try_from(number).unwrap_or(-1),
        _ => -1,
    };
    let handle = DESCRIPTORS.with_borrow_mut(|open| open.remove(&number));
    let Some(handle) = handle else { return unsupported(format!("os.{name} of this descriptor")) };
    if name == "close" && mode.is_none() && kw.is_empty() {
        return Ok(Value::None);
    }
    let Some(Value::Str(mode)) = mode.or_else(|| take_kw(&mut kw, "mode")) else {
        return unsupported("mode of os.fdopen");
    };
    let options = ["encoding", "errors", "newline"].map(|option| take_kw(&mut kw, option));
    let (mut file, letter) = super::fs::new_file("", &mode, options)?;
    if letter != b'w' || !kw.is_empty() {
        return unsupported("options of os.fdopen");
    }
    file.origin = Origin::Descriptor(number);
    Ok(super::fs::written_to(interp, file, std::io::BufWriter::new(handle)))
}

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "gettempdir" => {
            super::builtins::arity(&args, 0, 0, name)?;
            super::builtins::no_kw(&kw, name)?;
            Ok(Value::Str(gettempdir(interp)?))
        }
        "mkdtemp" => Ok(Value::string(mkdtemp(interp, args, kw)?)),
        "mktemp" => {
            let pattern = Pattern::new(interp, arguments(args, name)?, &mut kw)?;
            super::builtins::no_kw(&kw, name)?;
            let mut names = std::iter::repeat_with(|| pattern.name()).take(ATTEMPTS);
            let free = names.find(|path| std::fs::symlink_metadata(path).is_err());
            free.map_or_else(|| unsupported("no usable temporary name"), |path| Ok(Value::string(path)))
        }
        "mkstemp" => {
            let [suffix, prefix, dir, text] = arguments(args, name)?;
            // Text mode only means something on Windows.
            drop(text.or_else(|| take_kw(&mut kw, "text")));
            let pattern = Pattern::new(interp, [suffix, prefix, dir], &mut kw)?;
            super::builtins::no_kw(&kw, name)?;
            let (handle, path) = pattern.file(interp)?;
            let number = handle.as_raw_fd();
            DESCRIPTORS.with_borrow_mut(|open| open.insert(number, handle));
            Ok(Value::tuple(vec![Value::Int(i64::from(number)), Value::string(path)]))
        }
        "NamedTemporaryFile" => named_temporary_file(interp, args, kw),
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
