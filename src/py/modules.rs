//! Import machinery and the smaller standard-library modules.

pub use super::fs::{
    WalkState, close_file, file_readline, file_write, open, path_cwd, path_home, path_join, path_new, path_parts,
    read_stdin, walk_next,
};
pub use super::re::match_group;

use super::ast::BinOp;
use super::builtins::{Kw, arity, call_builtin, char_len, expect_int, no_kw, take_kw};
use super::interp::{Ex, Interp, Iter, R, as_float, unsupported};
use super::objects::{HashState, Obj};
use super::value::{Dict, DictKind, ExcKind, Key, KeySet, Map, TypeKind, Value, float_repr};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

pub const MODULES: &[&str] = &[
    "sys",
    "os",
    "os.path",
    "json",
    "re",
    "pathlib",
    "subprocess",
    "shutil",
    "glob",
    "time",
    "math",
    "statistics",
    "collections",
    "itertools",
    "functools",
    "operator",
    "textwrap",
    "string",
    "typing",
    "types",
    "copy",
    "base64",
    "hashlib",
    "fnmatch",
    "__future__",
    "dataclasses",
];

const FUNCTIONS: &[(&str, &[&str])] = &[
    ("sys", &["exit", "getrecursionlimit"]),
    (
        "os",
        &[
            "getcwd",
            "listdir",
            "walk",
            "makedirs",
            "mkdir",
            "remove",
            "unlink",
            "rmdir",
            "rename",
            "replace",
            "getenv",
            "getpid",
            "cpu_count",
            "stat",
            "lstat",
            "fspath",
            "system",
            "chdir",
        ],
    ),
    (
        "os.path",
        &[
            "join",
            "exists",
            "isfile",
            "isdir",
            "islink",
            "lexists",
            "basename",
            "dirname",
            "split",
            "splitext",
            "abspath",
            "normpath",
            "realpath",
            "expanduser",
            "isabs",
            "getsize",
            "getmtime",
            "relpath",
            "commonprefix",
        ],
    ),
    ("json", &["loads", "dumps", "load", "dump"]),
    (
        "re",
        &["compile", "match", "search", "fullmatch", "findall", "finditer", "sub", "subn", "split", "escape", "purge"],
    ),
    ("subprocess", &["run", "check_output", "call", "check_call", "getoutput", "getstatusoutput"]),
    ("shutil", &["which", "copy", "copy2", "copyfile", "move", "rmtree", "copytree"]),
    ("glob", &["glob", "iglob", "escape", "has_magic"]),
    ("time", &["time", "time_ns", "perf_counter", "perf_counter_ns", "monotonic", "monotonic_ns", "sleep"]),
    (
        "math",
        &[
            "sqrt",
            "isqrt",
            "floor",
            "ceil",
            "trunc",
            "log",
            "log2",
            "log10",
            "log1p",
            "exp",
            "expm1",
            "pow",
            "fabs",
            "isnan",
            "isinf",
            "isfinite",
            "gcd",
            "lcm",
            "factorial",
            "sin",
            "cos",
            "tan",
            "asin",
            "acos",
            "atan",
            "atan2",
            "sinh",
            "cosh",
            "tanh",
            "isclose",
            "comb",
            "perm",
            "prod",
            "copysign",
            "degrees",
            "radians",
            "fsum",
        ],
    ),
    ("statistics", &["mean", "fmean", "median", "median_low", "median_high", "mode", "multimode"]),
    (
        "itertools",
        &[
            "count",
            "islice",
            "chain",
            "product",
            "permutations",
            "combinations",
            "combinations_with_replacement",
            "groupby",
            "accumulate",
            "zip_longest",
            "repeat",
            "starmap",
            "takewhile",
            "dropwhile",
            "pairwise",
            "batched",
            "compress",
            "cycle",
        ],
    ),
    ("functools", &["reduce", "partial", "cache", "lru_cache", "wraps"]),
    ("dataclasses", &["dataclass", "field", "asdict", "astuple", "is_dataclass"]),
    (
        "operator",
        &[
            "itemgetter",
            "attrgetter",
            "add",
            "sub",
            "mul",
            "truediv",
            "floordiv",
            "mod",
            "pow",
            "and_",
            "or_",
            "xor",
            "eq",
            "ne",
            "lt",
            "le",
            "gt",
            "ge",
            "contains",
            "getitem",
            "not_",
            "truth",
            "concat",
        ],
    ),
    ("textwrap", &["dedent", "indent"]),
    ("string", &["capwords"]),
    (
        "typing",
        &[
            "cast",
            "Any",
            "List",
            "Dict",
            "Tuple",
            "Set",
            "FrozenSet",
            "Optional",
            "Union",
            "Callable",
            "Iterable",
            "Iterator",
            "Sequence",
            "Mapping",
            "MutableMapping",
            "Generator",
            "Literal",
            "Type",
            "IO",
            "TextIO",
            "NoReturn",
            "Final",
            "ClassVar",
            "Hashable",
            "Sized",
            "Collection",
            "Container",
            "AbstractSet",
            "DefaultDict",
            "Counter",
            "OrderedDict",
            "Deque",
            "Pattern",
            "Match",
            "Never",
            "Self",
            "TypeAlias",
        ],
    ),
    ("types", &["SimpleNamespace"]),
    ("copy", &["copy", "deepcopy"]),
    (
        "base64",
        &[
            "b64encode",
            "b64decode",
            "urlsafe_b64encode",
            "urlsafe_b64decode",
            "standard_b64encode",
            "standard_b64decode",
            "b16encode",
        ],
    ),
    ("hashlib", &["md5", "sha1", "sha256", "sha512", "new"]),
    ("fnmatch", &["fnmatch", "fnmatchcase", "filter"]),
];

type Table = HashMap<&'static str, HashMap<&'static str, &'static str>>;

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t: Table = HashMap::new();
        for (module, names) in FUNCTIONS {
            let inner = t.entry(*module).or_default();
            for name in *names {
                let full: &'static str = Box::leak(format!("{module}.{name}").into_boxed_str());
                inner.insert(*name, full);
            }
        }
        t
    })
}

pub fn module_static(name: &str) -> Option<&'static str> {
    MODULES.iter().find(|m| **m == name).copied()
}

/// Whether `module.attr` is something this runtime provides (for static checks).
pub fn has_attr(module: &str, attr: &str) -> bool {
    table().get(module).is_some_and(|t| t.contains_key(attr)) || constant_names(module).contains(&attr)
}

fn constant_names(module: &str) -> &'static [&'static str] {
    match module {
        "sys" => &["argv", "stdout", "stderr", "stdin", "platform", "maxsize", "byteorder"],
        "os" => &["environ", "sep", "linesep", "pathsep", "name", "curdir", "pardir", "devnull", "path", "extsep"],
        "os.path" => &["sep"],
        "json" => &["JSONDecodeError"],
        "re" => &[
            "IGNORECASE",
            "I",
            "MULTILINE",
            "M",
            "DOTALL",
            "S",
            "UNICODE",
            "U",
            "VERBOSE",
            "X",
            "ASCII",
            "A",
            "error",
            "PatternError",
            "NOFLAG",
        ],
        "pathlib" => &["Path", "PurePath", "PosixPath", "PurePosixPath"],
        "subprocess" => &["PIPE", "STDOUT", "DEVNULL", "CalledProcessError", "TimeoutExpired", "SubprocessError"],
        "shutil" => &["Error"],
        "math" => &["pi", "e", "tau", "inf", "nan"],
        "statistics" => &["StatisticsError"],
        "collections" => &["defaultdict", "Counter", "OrderedDict"],
        "string" => &[
            "ascii_letters",
            "ascii_lowercase",
            "ascii_uppercase",
            "digits",
            "hexdigits",
            "octdigits",
            "punctuation",
            "whitespace",
            "printable",
        ],
        "typing" => &["TYPE_CHECKING"],
        "__future__" => &["annotations"],
        _ => &[],
    }
}

pub fn import(interp: &mut Interp, name: &str) -> R<Value> {
    let _ = interp;
    match module_static(name) {
        Some(m) => Ok(Value::Module(m)),
        None => unsupported(format!("import {name}")),
    }
}

pub fn import_from(interp: &mut Interp, module: &Value, module_name: &str, attr: &str) -> R<Value> {
    let Value::Module(m) = module else {
        return unsupported(format!("from {module_name} import"));
    };
    module_attr(interp, m, attr)
}

pub fn module_attr(interp: &mut Interp, m: &'static str, name: &str) -> R<Value> {
    if let Some(full) = table().get(m).and_then(|t| t.get(name)) {
        return Ok(Value::Builtin(full));
    }
    let s = |text: &str| Value::str(text);
    let v = match (m, name) {
        ("sys", "argv") => interp.argv.clone(),
        ("sys", "stdin") => stream(0),
        ("sys", "stdout") => stream(1),
        ("sys", "stderr") => stream(2),
        ("sys", "platform") => s("linux"),
        ("sys", "byteorder") => s("little"),
        ("sys", "maxsize") => Value::Int(i64::MAX),
        ("os", "environ") => interp.environ.clone(),
        ("os" | "os.path", "sep") => s("/"),
        ("os", "linesep") => s("\n"),
        ("os", "pathsep") => s(":"),
        ("os", "name") => s("posix"),
        ("os", "curdir") => s("."),
        ("os", "pardir") => s(".."),
        ("os", "extsep") => s("."),
        ("os", "devnull") => s("/dev/null"),
        ("os", "path") => Value::Module("os.path"),
        ("json", "JSONDecodeError") => Value::ExcType(ExcKind::JSONDecodeError),
        ("re", "IGNORECASE" | "I") => Value::Int(super::re::IGNORECASE),
        ("re", "MULTILINE" | "M") => Value::Int(super::re::MULTILINE),
        ("re", "DOTALL" | "S") => Value::Int(super::re::DOTALL),
        ("re", "UNICODE" | "U") => Value::Int(super::re::UNICODE),
        ("re", "VERBOSE" | "X") => Value::Int(super::re::VERBOSE),
        ("re", "ASCII" | "A") => Value::Int(super::re::ASCII),
        ("re", "NOFLAG") => Value::Int(0),
        ("re", "error" | "PatternError") => Value::ExcType(ExcKind::ReError),
        ("pathlib", "Path" | "PurePath" | "PosixPath" | "PurePosixPath") => Value::Type(TypeKind::Path),
        ("subprocess", "PIPE") => Value::Int(super::process::PIPE),
        ("subprocess", "STDOUT") => Value::Int(super::process::STDOUT),
        ("subprocess", "DEVNULL") => Value::Int(super::process::DEVNULL),
        ("subprocess", "CalledProcessError") => Value::ExcType(ExcKind::CalledProcessError),
        ("subprocess", "TimeoutExpired") => Value::ExcType(ExcKind::TimeoutExpired),
        ("subprocess", "SubprocessError") => Value::ExcType(ExcKind::SubprocessError),
        ("shutil", "Error") => Value::ExcType(ExcKind::ShutilError),
        ("math", "pi") => Value::Float(std::f64::consts::PI),
        ("math", "e") => Value::Float(std::f64::consts::E),
        ("math", "tau") => Value::Float(std::f64::consts::TAU),
        ("math", "inf") => Value::Float(f64::INFINITY),
        ("math", "nan") => Value::Float(f64::NAN),
        ("statistics", "StatisticsError") => Value::ExcType(ExcKind::StatisticsError),
        ("collections", "defaultdict") => Value::Type(TypeKind::DefaultDict),
        ("collections", "Counter") => Value::Type(TypeKind::Counter),
        ("collections", "OrderedDict") => Value::Type(TypeKind::OrderedDict),
        ("string", "ascii_letters") => s("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        ("string", "ascii_lowercase") => s("abcdefghijklmnopqrstuvwxyz"),
        ("string", "ascii_uppercase") => s("ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        ("string", "digits") => s("0123456789"),
        ("string", "hexdigits") => s("0123456789abcdefABCDEF"),
        ("string", "octdigits") => s("01234567"),
        ("string", "punctuation") => s("!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~"),
        ("string", "whitespace") => s(" \t\n\r\x0b\x0c"),
        ("string", "printable") => s(
            "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~ \t\n\r\x0b\x0c",
        ),
        ("typing", "TYPE_CHECKING") => Value::Bool(false),
        ("__future__", _) => Value::Builtin("__future__.feature"),
        _ => return unsupported(format!("{m}.{name}")),
    };
    Ok(v)
}

fn stream(fd: u8) -> Value {
    Value::Obj(Rc::new(Obj::Stream(fd)))
}

pub fn call_module_function(interp: &mut Interp, name: &'static str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let (module, func) = name.rsplit_once('.').unwrap();
    match module {
        "sys" => match func {
            "exit" => call_builtin(interp, "exit", args, kw),
            "getrecursionlimit" => Ok(Value::Int(1000)),
            _ => unsupported(name),
        },
        "os" => super::fs::os_function(interp, func, args, kw),
        "os.path" => super::fs::os_path_function(interp, func, args, kw),
        "json" => match func {
            "loads" => super::json::loads(interp, args, kw),
            "dumps" => super::json::dumps(interp, args, kw),
            "load" => super::json::load(interp, args, kw),
            "dump" => super::json::dump(interp, args, kw),
            _ => unsupported(name),
        },
        "re" => super::re::module_function(interp, func, args, kw),
        "subprocess" => super::process::function(interp, func, args, kw),
        "shutil" => super::fs::shutil_function(interp, func, args, kw),
        "glob" => glob_function(interp, func, args, kw),
        "time" => time_function(interp, func, args, kw),
        "math" => math_function(interp, func, args, kw),
        "statistics" => statistics_function(interp, func, args, kw),
        "itertools" => itertools_function(interp, func, args, kw),
        "functools" => functools_function(interp, func, args, kw),
        "dataclasses" => match func {
            "dataclass" => super::classes::dataclass(interp, args, kw),
            "field" => super::classes::field(interp, args, kw),
            "asdict" | "astuple" => {
                no_kw(&kw, func)?;
                arity(interp, &args, 1, 1, func)?;
                let is_instance = matches!(&args[0], Value::Instance(i) if i.class.dataclass_info().is_some());
                if !is_instance {
                    return Err(
                        interp.exc(ExcKind::TypeError, format!("{func}() should be called on dataclass instances"))
                    );
                }
                super::classes::asdict(interp, &args[0], func == "astuple")
            }
            "is_dataclass" => {
                no_kw(&kw, func)?;
                arity(interp, &args, 1, 1, func)?;
                Ok(Value::Bool(match &args[0] {
                    Value::Instance(i) => i.class.dataclass_info().is_some(),
                    Value::Class(c) => c.dataclass_info().is_some(),
                    _ => false,
                }))
            }
            _ => unsupported(name),
        },
        "operator" => operator_function(interp, func, args, kw),
        "textwrap" => textwrap_function(interp, func, args, kw),
        "string" => {
            let mut kw = kw;
            let sep = args.get(1).cloned().or_else(|| take_kw(&mut kw, "sep")).unwrap_or(Value::None);
            no_kw(&kw, func)?;
            arity(interp, &args, 1, 2, func)?;
            let Value::Str(s) = &args[0] else { return unsupported("capwords argument") };
            let words = super::strings::str_method(interp, s, "split", vec![sep.clone()], Vec::new())?;
            let mut out = Vec::new();
            for w in interp.to_vec(&words)? {
                let Value::Str(w) = w else { unreachable!() };
                out.push(super::strings::str_method(interp, &w, "capitalize", Vec::new(), Vec::new())?);
            }
            let joiner = match sep {
                Value::None => Value::str(" "),
                other => other,
            };
            let Value::Str(j) = joiner else { return unsupported("capwords sep") };
            super::strings::str_method(interp, &j, "join", vec![Value::list(out)], Vec::new())
        }
        "typing" => match func {
            "cast" => {
                arity(interp, &args, 2, 2, "cast")?;
                Ok(args[1].clone())
            }
            _ => unsupported(format!("calling typing.{func}")),
        },
        "types" => {
            if !args.is_empty() {
                return unsupported("SimpleNamespace positional argument");
            }
            Ok(Value::Obj(Rc::new(Obj::Namespace(RefCell::new(kw)))))
        }
        "copy" => {
            no_kw(&kw, func)?;
            arity(interp, &args, 1, 1, func)?;
            if func == "copy" {
                shallow_copy(&args[0])
            } else {
                let mut memo = HashMap::new();
                deep_copy(&args[0], &mut memo, 0)
            }
        }
        "base64" => base64_function(interp, func, args, kw),
        "hashlib" => hashlib_function(interp, func, args, kw),
        "fnmatch" => {
            no_kw(&kw, func)?;
            arity(interp, &args, 2, 2, func)?;
            let pattern = super::fs::fspath(interp, &args[1])?;
            if func == "filter" {
                let re = regex::Regex::new(&super::fs::fnmatch_regex(&pattern))
                    .map_err(|_| Ex::Unsupported("fnmatch pattern".into()))?;
                let mut out = Vec::new();
                for name in interp.to_vec(&args[0])? {
                    let text = super::fs::fspath(interp, &name)?;
                    if re.is_match(&text) {
                        out.push(name);
                    }
                }
                return Ok(Value::list(out));
            }
            let name = super::fs::fspath(interp, &args[0])?;
            Ok(Value::Bool(super::fs::fnmatch(&name, &pattern)?))
        }
        _ => unsupported(name),
    }
}

// ------------------------------------------------------------------ objects

pub fn object_attr(interp: &mut Interp, o: &Rc<Obj>, name: &str) -> R<Option<Value>> {
    match &**o {
        Obj::Path(p) => super::fs::path_attr(interp, p, name),
        Obj::Match(m) => Ok(super::re::match_attr(m, name)),
        Obj::Pattern(p) => Ok(super::re::pattern_attr(p, name)),
        Obj::Completed(c) => Ok(super::process::completed_attr(c, name)),
        Obj::Stat(s) => Ok(match name {
            "st_size" => Some(Value::Int(s.size)),
            "st_mtime" => Some(Value::Float(s.mtime)),
            "st_mode" => Some(Value::Int(s.mode)),
            _ => None,
        }),
        Obj::Namespace(fields) => {
            if let Some((_, v)) = fields.borrow().iter().find(|(k, _)| &**k == name) {
                return Ok(Some(v.clone()));
            }
            if name.starts_with("__") {
                return unsupported(format!("namespace attribute {name}"));
            }
            Err(interp
                .exc(ExcKind::AttributeError, format!("'types.SimpleNamespace' object has no attribute '{name}'")))
        }
        Obj::File(f) => Ok(match name {
            "name" => Some(Value::Str(f.borrow().path.clone())),
            "mode" => Some(Value::Str(f.borrow().mode.clone())),
            "closed" => Some(Value::Bool(f.borrow().closed)),
            _ => None,
        }),
        Obj::Stream(_) => Ok(match name {
            "encoding" => Some(Value::str("utf-8")),
            "buffer" => return unsupported("binary stdio buffer"),
            _ => None,
        }),
        Obj::Hash(h) => Ok(match name {
            "name" => Some(Value::str(match &*h.borrow() {
                HashState::Md5(_) => "md5",
                HashState::Sha1(_) => "sha1",
                HashState::Sha256(_) => "sha256",
                HashState::Sha512(_) => "sha512",
            })),
            _ => None,
        }),
        _ => Ok(None),
    }
}

pub fn object_method(interp: &mut Interp, o: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match &**o {
        Obj::Path(p) => super::fs::path_method(interp, p, name, args, kw),
        Obj::File(_) => super::fs::file_method(interp, o, name, args, kw),
        Obj::Pattern(p) => super::re::pattern_method(interp, p, name, args, kw),
        Obj::Match(m) => super::re::match_method(interp, m, name, args, kw),
        Obj::Completed(c) => {
            no_kw(&kw, name)?;
            super::process::completed_method(interp, c, name)
        }
        Obj::Stream(fd) => stream_method(interp, *fd, name, args, kw),
        Obj::Hash(h) => hash_method(interp, h, name, args, kw),
        Obj::DictView(..) => unsupported(format!("dict view method {name}")),
        _ => super::builtins::no_method(interp, &Value::Obj(o.clone()), name),
    }
}

fn stream_method(interp: &mut Interp, fd: u8, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, name)?;
    match (fd, name) {
        (1 | 2, "write") => {
            arity(interp, &args, 1, 1, "write")?;
            let Value::Str(s) = &args[0] else {
                return Err(interp
                    .exc(ExcKind::TypeError, format!("write() argument must be str, not {}", args[0].type_name())));
            };
            if fd == 1 {
                interp.write_stdout(s);
            } else {
                interp.write_stderr(s);
            }
            Ok(Value::Int(char_len(s) as i64))
        }
        (1 | 2, "writelines") => {
            arity(interp, &args, 1, 1, "writelines")?;
            for line in interp.to_vec(&args[0])? {
                stream_method(interp, fd, "write", vec![line], Vec::new())?;
            }
            Ok(Value::None)
        }
        (1, "flush") => {
            interp.commit()?;
            interp.out.flush_stdout();
            Ok(Value::None)
        }
        (2, "flush") => {
            interp.commit()?;
            Ok(Value::None)
        }
        (_, "isatty") => Ok(Value::Bool(unsafe { libc::isatty(i32::from(fd)) } == 1)),
        (_, "fileno") => Ok(Value::Int(i64::from(fd))),
        (0, "read") => {
            if !args.is_empty() {
                return unsupported("sys.stdin.read(n)");
            }
            Ok(Value::string(read_stdin(interp)?))
        }
        (0, "readline") => Ok(Value::string(super::fs::stdin_readline(interp)?)),
        (0, "readlines") => {
            let text = read_stdin(interp)?;
            Ok(Value::list(super::interp::split_lines_keep(&text).into_iter().map(Value::string).collect()))
        }
        (0, "__iter__") => interp.iter(&stream(0)),
        _ => unsupported(format!("stream method {name}")),
    }
}

// ------------------------------------------------------------------ glob / time

fn glob_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match name {
        "glob" | "iglob" => {
            let results = super::fs::glob_glob(interp, args, kw)?;
            let values: Vec<Value> = results.into_iter().map(Value::string).collect();
            Ok(if name == "glob" { Value::list(values) } else { interp.make_iter(Iter::Values(values.into_iter())) })
        }
        "escape" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let p = super::fs::fspath(interp, &args[0])?;
            let mut out = String::new();
            for c in p.chars() {
                if matches!(c, '*' | '?' | '[') {
                    out.push('[');
                    out.push(c);
                    out.push(']');
                } else {
                    out.push(c);
                }
            }
            Ok(Value::string(out))
        }
        "has_magic" => {
            arity(interp, &args, 1, 1, name)?;
            let p = super::fs::fspath(interp, &args[0])?;
            Ok(Value::Bool(super::fs::has_magic(&p)))
        }
        _ => unsupported(format!("glob.{name}")),
    }
}

fn clock_ns(clock: libc::clockid_t) -> i64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(clock, &raw mut ts) };
    ts.tv_sec * 1_000_000_000 + ts.tv_nsec
}

fn ns_to_seconds(ns: i64) -> f64 {
    if ns % 1_000_000_000 == 0 { (ns / 1_000_000_000) as f64 } else { ns as f64 / 1e9 }
}

fn time_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, name)?;
    match name {
        "time" => Ok(Value::Float(ns_to_seconds(clock_ns(libc::CLOCK_REALTIME)))),
        "time_ns" => Ok(Value::Int(clock_ns(libc::CLOCK_REALTIME))),
        "perf_counter" | "monotonic" => Ok(Value::Float(ns_to_seconds(clock_ns(libc::CLOCK_MONOTONIC)))),
        "perf_counter_ns" | "monotonic_ns" => Ok(Value::Int(clock_ns(libc::CLOCK_MONOTONIC))),
        "sleep" => {
            arity(interp, &args, 1, 1, name)?;
            let secs = match &args[0] {
                Value::Int(i) => *i as f64,
                Value::Float(f) => *f,
                other => {
                    return Err(interp.exc(
                        ExcKind::TypeError,
                        format!("'{}' object cannot be interpreted as an integer or float", other.type_name()),
                    ));
                }
            };
            if secs < 0.0 {
                return Err(interp.exc(ExcKind::ValueError, "sleep length must be non-negative"));
            }
            if !secs.is_finite() {
                return unsupported("non-finite sleep");
            }
            interp.commit()?;
            std::thread::sleep(std::time::Duration::from_secs_f64(secs));
            Ok(Value::None)
        }
        _ => unsupported(format!("time.{name}")),
    }
}

// ------------------------------------------------------------------ math

fn num(interp: &Interp, v: &Value) -> R<f64> {
    match v {
        Value::Int(i) => Ok(*i as f64),
        Value::Bool(b) => Ok(i64::from(*b) as f64),
        Value::Float(f) => Ok(*f),
        other => Err(interp.exc(ExcKind::TypeError, format!("must be real number, not {}", other.type_name()))),
    }
}

fn int_arg(interp: &Interp, v: &Value) -> R<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(i64::from(*b)),
        other => Err(interp
            .exc(ExcKind::TypeError, format!("'{}' object cannot be interpreted as an integer", other.type_name()))),
    }
}

fn float_to_int(interp: &Interp, f: f64) -> R<Value> {
    if f.is_nan() {
        return Err(interp.exc(ExcKind::ValueError, "cannot convert float NaN to integer"));
    }
    if f.is_infinite() {
        return Err(interp.exc(ExcKind::OverflowError, "cannot convert float infinity to integer"));
    }
    if f.abs() >= 9.2e18 {
        return unsupported("integer beyond 64 bits");
    }
    Ok(Value::Int(f as i64))
}

fn checked(interp: &Interp, r: f64, input_ok: bool) -> R<Value> {
    if r.is_nan() && input_ok {
        return Err(interp.exc_inexact(ExcKind::ValueError, "math domain error"));
    }
    if r.is_infinite() && input_ok {
        return Err(interp.exc(ExcKind::OverflowError, "math range error"));
    }
    Ok(Value::Float(r))
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn math_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    if name != "isclose" && name != "prod" {
        no_kw(&kw, name)?;
    }
    let one = |interp: &Interp| -> R<f64> {
        arity(interp, &args, 1, 1, name)?;
        num(interp, &args[0])
    };
    match name {
        "sqrt" => {
            let x = one(interp)?;
            if x < 0.0 {
                let mut r = String::new();
                float_repr(x, &mut r);
                return Err(interp.exc(ExcKind::ValueError, format!("expected a nonnegative input, got {r}")));
            }
            Ok(Value::Float(x.sqrt()))
        }
        "isqrt" => {
            arity(interp, &args, 1, 1, name)?;
            let n = int_arg(interp, &args[0])?;
            if n < 0 {
                return Err(interp.exc(ExcKind::ValueError, "isqrt() argument must be nonnegative"));
            }
            let mut r = (n as f64).sqrt() as i64;
            while r.checked_mul(r).is_none_or(|sq| sq > n) {
                r -= 1;
            }
            while (r + 1).checked_mul(r + 1).is_some_and(|sq| sq <= n) {
                r += 1;
            }
            Ok(Value::Int(r))
        }
        "floor" | "ceil" | "trunc" => {
            arity(interp, &args, 1, 1, name)?;
            match &args[0] {
                Value::Int(i) => Ok(Value::Int(*i)),
                Value::Bool(b) => Ok(Value::Int(i64::from(*b))),
                Value::Float(f) => float_to_int(
                    interp,
                    match name {
                        "floor" => f.floor(),
                        "ceil" => f.ceil(),
                        _ => f.trunc(),
                    },
                ),
                other => {
                    Err(interp
                        .exc_inexact(ExcKind::TypeError, format!("must be real number, not {}", other.type_name())))
                }
            }
        }
        "log" | "log2" | "log10" => {
            arity(interp, &args, 1, if name == "log" { 2 } else { 1 }, name)?;
            let positive = |interp: &Interp, v: &Value| -> R<f64> {
                let x = num(interp, v)?;
                if x <= 0.0 || x.is_nan() && false {
                    return Err(interp.exc(ExcKind::ValueError, "expected a positive input"));
                }
                Ok(x)
            };
            if let Value::Int(i) = &args[0]
                && i.unsigned_abs() > (1u64 << 53)
            {
                return unsupported("log of a large integer");
            }
            let x = positive(interp, &args[0])?;
            let r = match name {
                "log2" => x.log2(),
                "log10" => x.log10(),
                _ => x.ln(),
            };
            if let Some(base) = args.get(1) {
                let b = positive(interp, base)?.ln();
                if b == 0.0 {
                    return Err(interp.exc(ExcKind::ZeroDivisionError, "division by zero"));
                }
                return Ok(Value::Float(r / b));
            }
            Ok(Value::Float(r))
        }
        "exp" | "expm1" | "log1p" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh"
        | "fabs" => {
            let x = one(interp)?;
            let r = match name {
                "exp" => x.exp(),
                "expm1" => x.exp_m1(),
                "log1p" => x.ln_1p(),
                "sin" => x.sin(),
                "cos" => x.cos(),
                "tan" => x.tan(),
                "asin" => x.asin(),
                "acos" => x.acos(),
                "atan" => x.atan(),
                "sinh" => x.sinh(),
                "cosh" => x.cosh(),
                "tanh" => x.tanh(),
                _ => x.abs(),
            };
            checked(interp, r, x.is_finite())
        }
        "pow" | "atan2" | "copysign" => {
            arity(interp, &args, 2, 2, name)?;
            let x = num(interp, &args[0])?;
            let y = num(interp, &args[1])?;
            let r = match name {
                "pow" => {
                    if x == 0.0 && y < 0.0 {
                        return Err(interp.exc(ExcKind::ValueError, "math domain error"));
                    }
                    x.powf(y)
                }
                "atan2" => x.atan2(y),
                _ => x.copysign(y),
            };
            checked(interp, r, x.is_finite() && y.is_finite())
        }
        "degrees" => Ok(Value::Float(one(interp)? * (180.0 / std::f64::consts::PI))),
        "radians" => Ok(Value::Float(one(interp)? * (std::f64::consts::PI / 180.0))),
        "isnan" => Ok(Value::Bool(one(interp)?.is_nan())),
        "isinf" => Ok(Value::Bool(one(interp)?.is_infinite())),
        "isfinite" => Ok(Value::Bool(one(interp)?.is_finite())),
        "gcd" | "lcm" => {
            let mut acc: i64 = i64::from(name != "gcd");
            for a in &args {
                let v = int_arg(interp, a)?;
                if name == "gcd" {
                    acc = gcd(acc, v);
                } else {
                    if v == 0 || acc == 0 {
                        acc = 0;
                        continue;
                    }
                    let g = gcd(acc, v);
                    acc = (acc / g).checked_mul(v).ok_or_else(|| Ex::Unsupported("overflow".into()))?.abs();
                }
            }
            Ok(Value::Int(acc))
        }
        "factorial" => {
            arity(interp, &args, 1, 1, name)?;
            let n = int_arg(interp, &args[0])?;
            if n < 0 {
                return Err(interp.exc(ExcKind::ValueError, "factorial() not defined for negative values"));
            }
            let mut acc: i64 = 1;
            for i in 2..=n {
                acc = acc.checked_mul(i).ok_or_else(|| Ex::Unsupported("overflow".into()))?;
            }
            Ok(Value::Int(acc))
        }
        "comb" | "perm" => {
            arity(interp, &args, 1, 2, name)?;
            let n = int_arg(interp, &args[0])?;
            let k = match args.get(1) {
                Some(v) => int_arg(interp, v)?,
                None if name == "perm" => n,
                None => return Err(interp.exc_inexact(ExcKind::TypeError, "comb expected 2 arguments")),
            };
            if n < 0 {
                return Err(interp.exc(ExcKind::ValueError, "n must be a non-negative integer"));
            }
            if k < 0 {
                return Err(interp.exc(ExcKind::ValueError, "k must be a non-negative integer"));
            }
            if k > n {
                return Ok(Value::Int(0));
            }
            let mut acc: i128 = 1;
            let k2 = if name == "comb" { k.min(n - k) } else { k };
            for i in 0..k2 {
                acc = acc.checked_mul(i128::from(n - i)).ok_or_else(|| Ex::Unsupported("overflow".into()))?;
                if name == "comb" {
                    acc /= i128::from(i + 1);
                }
                if acc > i128::from(i64::MAX) {
                    return unsupported("overflow");
                }
            }
            Ok(Value::Int(acc as i64))
        }
        "isclose" => {
            let mut kw = kw;
            let rel = take_kw(&mut kw, "rel_tol").map(|v| num(interp, &v)).transpose()?.unwrap_or(1e-9);
            let abs = take_kw(&mut kw, "abs_tol").map(|v| num(interp, &v)).transpose()?.unwrap_or(0.0);
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let a = num(interp, &args[0])?;
            let b = num(interp, &args[1])?;
            if rel < 0.0 || abs < 0.0 {
                return Err(interp.exc(ExcKind::ValueError, "tolerances must be non-negative"));
            }
            if a == b {
                return Ok(Value::Bool(true));
            }
            if a.is_infinite() || b.is_infinite() {
                return Ok(Value::Bool(false));
            }
            let diff = (b - a).abs();
            Ok(Value::Bool(diff <= (rel * b).abs() || diff <= (rel * a).abs() || diff <= abs))
        }
        "prod" => {
            let mut kw = kw;
            let start = take_kw(&mut kw, "start").unwrap_or(Value::Int(1));
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let mut acc = start;
            for v in interp.to_vec(&args[0])? {
                acc = interp.binop(BinOp::Mul, acc, v)?;
            }
            Ok(acc)
        }
        "fsum" => {
            arity(interp, &args, 1, 1, name)?;
            let items = interp.to_vec(&args[0])?;
            let mut parts = Vec::new();
            for v in &items {
                parts.push(num(interp, v)?);
            }
            Ok(Value::Float(exact_ratio_to_f64(&parts, 1)?))
        }
        _ => unsupported(format!("math.{name}")),
    }
}

/// Correctly rounded float of sum(values) / n, computed exactly (like Fraction arithmetic).
fn exact_ratio_to_f64(values: &[f64], n: u64) -> R<f64> {
    if values.iter().any(|v| !v.is_finite()) {
        return unsupported("non-finite values in exact sum");
    }
    // Decompose each value into mantissa * 2^exp.
    let mut terms: Vec<(i128, i32)> = Vec::with_capacity(values.len());
    for &v in values {
        if v == 0.0 {
            continue;
        }
        let bits = v.to_bits();
        let sign = if bits >> 63 == 1 { -1i128 } else { 1 };
        let exp_bits = ((bits >> 52) & 0x7ff) as i32;
        let frac = i128::from(bits & ((1u64 << 52) - 1));
        let (mant, exp) = if exp_bits == 0 { (frac, -1074) } else { (frac | (1 << 52), exp_bits - 1075) };
        terms.push((sign * mant, exp));
    }
    if terms.is_empty() {
        return Ok(0.0);
    }
    let min_exp = terms.iter().map(|t| t.1).min().unwrap();
    let max_exp = terms.iter().map(|t| t.1).max().unwrap();
    let headroom = 64 - (terms.len() as u64).leading_zeros() as i32;
    if max_exp - min_exp + 53 + headroom > 125 {
        return unsupported("exact sum range");
    }
    let mut total: i128 = 0;
    for (m, e) in terms {
        total += m << (e - min_exp);
    }
    if total == 0 {
        return Ok(0.0);
    }
    let negative = total < 0;
    let mut a = total.unsigned_abs();
    let mut exp = min_exp;
    let n = u128::from(n);
    while a < (n << 56) && a.leading_zeros() > 1 {
        a <<= 1;
        exp -= 1;
    }
    let q = a / n;
    let sticky = !a.is_multiple_of(n);
    let bits = 128 - q.leading_zeros() as i32;
    let shift = bits - 53;
    let (mut mant, rem_bits) = if shift > 0 { (q >> shift, q & ((1u128 << shift) - 1)) } else { (q << (-shift), 0) };
    if shift > 0 {
        let half = 1u128 << (shift - 1);
        if rem_bits > half || (rem_bits == half && (sticky || mant & 1 == 1)) {
            mant += 1;
        }
    } else if sticky {
        return unsupported("exact division precision");
    }
    let mut total_exp = exp + shift;
    if mant == 1u128 << 53 {
        mant >>= 1;
        total_exp += 1;
    }
    let biased = total_exp + 52 + 1023;
    if !(1..=2046).contains(&biased) {
        return unsupported("exact result outside the normal range");
    }
    let result = f64::from_bits(((biased as u64) << 52) | (mant as u64 & ((1u64 << 52) - 1)));
    Ok(if negative { -result } else { result })
}

// ------------------------------------------------------------------ statistics

fn statistics_error(interp: &Interp, message: &str) -> Ex {
    interp.exc(ExcKind::StatisticsError, message)
}

fn statistics_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, name)?;
    arity(interp, &args, 1, 1, name)?;
    let data = interp.to_vec(&args[0])?;
    match name {
        "mean" | "fmean" => {
            if data.is_empty() {
                return Err(statistics_error(
                    interp,
                    if name == "mean" {
                        "mean requires at least one data point"
                    } else {
                        "fmean requires at least one data point"
                    },
                ));
            }
            let all_int = data.iter().all(|v| matches!(v, Value::Int(_)));
            if name == "mean" && all_int {
                let mut total: i128 = 0;
                for v in &data {
                    total += i128::from(as_int_value(v));
                }
                let n = data.len() as i128;
                if total % n == 0 {
                    let q = total / n;
                    if q.abs() > i128::from(i64::MAX) {
                        return unsupported("overflow");
                    }
                    return Ok(Value::Int(q as i64));
                }
                if total.unsigned_abs() > (1u128 << 53) {
                    return unsupported("large integer mean");
                }
                return Ok(Value::Float(total as f64 / n as f64));
            }
            let mut floats = Vec::new();
            for v in &data {
                match v {
                    Value::Int(i) if i.unsigned_abs() <= 1 << 53 => floats.push(*i as f64),
                    Value::Float(f) => floats.push(*f),
                    _ => return unsupported("statistics on this data type"),
                }
            }
            if name == "fmean" {
                let sum = exact_ratio_to_f64(&floats, 1)?;
                return Ok(Value::Float(sum / data.len() as f64));
            }
            Ok(Value::Float(exact_ratio_to_f64(&floats, data.len() as u64)?))
        }
        "median" | "median_low" | "median_high" => {
            if data.is_empty() {
                return Err(statistics_error(interp, "no median for empty data"));
            }
            let sorted = super::builtins::sort_values(interp, data, None, false, false)?;
            let n = sorted.len();
            if n % 2 == 1 {
                return Ok(sorted[n / 2].clone());
            }
            match name {
                "median_low" => Ok(sorted[n / 2 - 1].clone()),
                "median_high" => Ok(sorted[n / 2].clone()),
                _ => {
                    let sum = interp.binop(BinOp::Add, sorted[n / 2 - 1].clone(), sorted[n / 2].clone())?;
                    interp.binop(BinOp::Div, sum, Value::Int(2))
                }
            }
        }
        "mode" | "multimode" => {
            let mut counts: Map = Map::default();
            for v in data {
                let key = interp.key(v)?;
                let entry = counts.entry(key).or_insert(Value::Int(0));
                if let Value::Int(c) = entry {
                    *c += 1;
                }
            }
            if counts.is_empty() {
                if name == "multimode" {
                    return Ok(Value::list(Vec::new()));
                }
                return Err(statistics_error(interp, "no mode for empty data"));
            }
            let best = counts.values().map(as_int_value).max().unwrap();
            let winners: Vec<Value> =
                counts.iter().filter(|(_, c)| as_int_value(c) == best).map(|(k, _)| k.0.clone()).collect();
            if name == "mode" { Ok(winners[0].clone()) } else { Ok(Value::list(winners)) }
        }
        _ => unsupported(format!("statistics.{name}")),
    }
}

fn as_int_value(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        Value::Bool(b) => i64::from(*b),
        _ => 0,
    }
}

// ------------------------------------------------------------------ itertools

const MAX_EAGER: usize = 5_000_000;

fn itertools_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let values = |interp: &mut Interp, items: Vec<Value>| Ok(interp.make_iter(Iter::Values(items.into_iter())));
    match name {
        "count" => {
            let start = args.first().cloned().or_else(|| take_kw(&mut kw, "start")).unwrap_or(Value::Int(0));
            let step = args.get(1).cloned().or_else(|| take_kw(&mut kw, "step")).unwrap_or(Value::Int(1));
            no_kw(&kw, name)?;
            match (start, step) {
                (Value::Int(a), Value::Int(b)) => Ok(interp.make_iter(Iter::Count(a, b))),
                _ => unsupported("non-integer count"),
            }
        }
        "islice" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 4, name)?;
            let it = interp.iter(&args[0])?;
            let opt = |interp: &Interp, v: Option<&Value>| -> R<Option<i64>> {
                match v {
                    None | Some(Value::None) => Ok(None),
                    Some(v) => {
                        let i = expect_int(interp, v, "islice index")?;
                        if i < 0 {
                            return Err(interp.exc_inexact(
                                ExcKind::ValueError,
                                "Indices for islice() must be None or an integer: 0 <= x <= sys.maxsize.",
                            ));
                        }
                        Ok(Some(i))
                    }
                }
            };
            let (start, stop, step) = if args.len() == 2 {
                (0, opt(interp, args.get(1))?, 1)
            } else {
                (
                    opt(interp, args.get(1))?.unwrap_or(0),
                    opt(interp, args.get(2))?,
                    opt(interp, args.get(3))?.unwrap_or(1),
                )
            };
            if step == 0 {
                return Err(
                    interp.exc_inexact(ExcKind::ValueError, "Step for islice() must be a positive integer or None.")
                );
            }
            Ok(interp.make_iter(Iter::Islice(it, 0, start, stop.unwrap_or(-1), step)))
        }
        "chain" => {
            no_kw(&kw, name)?;
            Ok(interp.make_iter(Iter::Chain(args, 0)))
        }
        "repeat" => {
            let times = args.get(1).cloned().or_else(|| take_kw(&mut kw, "times"));
            no_kw(&kw, name)?;
            let Some(times) = times else { return unsupported("infinite repeat") };
            let n = expect_int(interp, &times, "times")?.max(0) as usize;
            if n > MAX_EAGER {
                return unsupported("huge repeat");
            }
            values(interp, vec![args[0].clone(); n])
        }
        "product" => {
            let repeat = take_kw(&mut kw, "repeat").map(|v| expect_int(interp, &v, "repeat")).transpose()?.unwrap_or(1);
            no_kw(&kw, name)?;
            let mut pools = Vec::new();
            for a in &args {
                pools.push(interp.to_vec(a)?);
            }
            let pools: Vec<Vec<Value>> = (0..repeat.max(0)).flat_map(|_| pools.clone()).collect();
            let mut result: Vec<Vec<Value>> = vec![Vec::new()];
            for pool in &pools {
                let size = result.len().saturating_mul(pool.len());
                if size > MAX_EAGER {
                    return unsupported("huge product");
                }
                let mut next = Vec::with_capacity(size);
                for prefix in &result {
                    for item in pool {
                        let mut p = prefix.clone();
                        p.push(item.clone());
                        next.push(p);
                    }
                }
                result = next;
            }
            values(interp, result.into_iter().map(Value::tuple).collect())
        }
        "permutations" | "combinations" | "combinations_with_replacement" => {
            let r_arg = args.get(1).cloned().or_else(|| take_kw(&mut kw, "r"));
            no_kw(&kw, name)?;
            let pool = interp.to_vec(&args[0])?;
            let n = pool.len();
            let r = match r_arg {
                None | Some(Value::None) if name == "permutations" => n,
                None | Some(Value::None) => return Err(interp.exc_inexact(ExcKind::TypeError, "missing r")),
                Some(v) => {
                    let r = expect_int(interp, &v, "r")?;
                    if r < 0 {
                        return Err(interp.exc(ExcKind::ValueError, "r must be non-negative"));
                    }
                    r as usize
                }
            };
            let mut out = Vec::new();
            let mut indices: Vec<usize> = Vec::new();
            combos(name, n, r, &mut indices, &mut vec![false; n], &mut |idx| {
                out.push(Value::tuple(idx.iter().map(|&i| pool[i].clone()).collect()));
                out.len() <= MAX_EAGER
            });
            if out.len() > MAX_EAGER {
                return unsupported("huge combinatorics");
            }
            values(interp, out)
        }
        "groupby" => {
            let key = args.get(1).cloned().or_else(|| take_kw(&mut kw, "key")).filter(|k| !matches!(k, Value::None));
            no_kw(&kw, name)?;
            let items = interp.to_vec(&args[0])?;
            let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
            for item in items {
                let k = match &key {
                    Some(f) => interp.call(f.clone(), vec![item.clone()], Vec::new())?,
                    None => item.clone(),
                };
                let same = match groups.last() {
                    Some((last, _)) => interp.compare(super::ast::CmpOp::Eq, last, &k)?,
                    None => false,
                };
                if same {
                    groups.last_mut().unwrap().1.push(item);
                } else {
                    groups.push((k, vec![item]));
                }
            }
            let out: Vec<Value> = groups
                .into_iter()
                .map(|(k, g)| Value::tuple(vec![k, interp.make_iter(Iter::Values(g.into_iter()))]))
                .collect();
            values(interp, out)
        }
        "accumulate" => {
            let func = args.get(1).cloned().or_else(|| take_kw(&mut kw, "func")).filter(|v| !matches!(v, Value::None));
            let initial = take_kw(&mut kw, "initial").filter(|v| !matches!(v, Value::None));
            no_kw(&kw, name)?;
            let items = interp.to_vec(&args[0])?;
            let mut out = Vec::new();
            let mut acc = initial;
            if let Some(a) = &acc {
                out.push(a.clone());
            }
            for item in items {
                let next = match acc.take() {
                    None => item,
                    Some(a) => match &func {
                        Some(f) => interp.call(f.clone(), vec![a, item], Vec::new())?,
                        None => interp.binop(BinOp::Add, a, item)?,
                    },
                };
                out.push(next.clone());
                acc = Some(next);
            }
            values(interp, out)
        }
        "zip_longest" => {
            let fill = take_kw(&mut kw, "fillvalue").unwrap_or(Value::None);
            no_kw(&kw, name)?;
            let mut lists = Vec::new();
            for a in &args {
                lists.push(interp.to_vec(a)?);
            }
            let longest = lists.iter().map(std::vec::Vec::len).max().unwrap_or(0);
            let out = (0..longest)
                .map(|i| {
                    Value::tuple(lists.iter().map(|l| l.get(i).cloned().unwrap_or_else(|| fill.clone())).collect())
                })
                .collect();
            values(interp, out)
        }
        "starmap" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let mut out = Vec::new();
            for item in interp.to_vec(&args[1])? {
                let call_args = interp.to_vec(&item)?;
                out.push(interp.call(args[0].clone(), call_args, Vec::new())?);
            }
            values(interp, out)
        }
        "takewhile" | "dropwhile" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let mut out = Vec::new();
            let mut dropping = true;
            for item in interp.to_vec(&args[1])? {
                if name == "takewhile" {
                    let keep = interp.call(args[0].clone(), vec![item.clone()], Vec::new())?;
                    if !interp.truthy(&keep)? {
                        break;
                    }
                    out.push(item);
                } else {
                    if dropping {
                        let drop = interp.call(args[0].clone(), vec![item.clone()], Vec::new())?;
                        if interp.truthy(&drop)? {
                            continue;
                        }
                        dropping = false;
                    }
                    out.push(item);
                }
            }
            values(interp, out)
        }
        "pairwise" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let items = interp.to_vec(&args[0])?;
            let out = items.windows(2).map(|w| Value::tuple(w.to_vec())).collect();
            values(interp, out)
        }
        "batched" => {
            let strict = take_kw(&mut kw, "strict").is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let n = expect_int(interp, &args[1], "n")?;
            if n < 1 {
                return Err(interp.exc(ExcKind::ValueError, "n must be at least one"));
            }
            let items = interp.to_vec(&args[0])?;
            if strict && items.len() % n as usize != 0 {
                return unsupported("batched strict error");
            }
            let out = items.chunks(n as usize).map(|c| Value::tuple(c.to_vec())).collect();
            values(interp, out)
        }
        "compress" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 2, name)?;
            let data = interp.to_vec(&args[0])?;
            let selectors = interp.to_vec(&args[1])?;
            let mut out = Vec::new();
            for (d, s) in data.into_iter().zip(selectors) {
                if interp.truthy(&s)? {
                    out.push(d);
                }
            }
            values(interp, out)
        }
        _ => unsupported(format!("itertools.{name}")),
    }
}

/// Generate index tuples in `CPython`'s lexicographic order.
fn combos(
    kind: &str,
    n: usize,
    r: usize,
    current: &mut Vec<usize>,
    used: &mut Vec<bool>,
    emit: &mut dyn FnMut(&[usize]) -> bool,
) -> bool {
    if current.len() == r {
        return emit(current);
    }
    let start = match kind {
        "permutations" => 0,
        "combinations" => current.last().map_or(0, |i| i + 1),
        _ => current.last().copied().unwrap_or(0),
    };
    for i in start..n {
        if kind == "permutations" && used[i] {
            continue;
        }
        current.push(i);
        if kind == "permutations" {
            used[i] = true;
        }
        let keep_going = combos(kind, n, r, current, used, emit);
        if kind == "permutations" {
            used[i] = false;
        }
        current.pop();
        if !keep_going {
            return false;
        }
    }
    true
}

// ------------------------------------------------------------------ functools / operator

fn functools_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "reduce" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 3, name)?;
            let it = interp.iter(&args[1])?;
            let mut acc = match args.get(2) {
                Some(v) => v.clone(),
                None => match interp.next(&it)? {
                    Some(v) => v,
                    None => {
                        return Err(interp.exc(ExcKind::TypeError, "reduce() of empty iterable with no initial value"));
                    }
                },
            };
            while let Some(v) = interp.next(&it)? {
                acc = interp.call(args[0].clone(), vec![acc, v], Vec::new())?;
            }
            Ok(acc)
        }
        "partial" => {
            if args.is_empty() {
                return Err(interp.exc_inexact(ExcKind::TypeError, "partial() missing func"));
            }
            let mut args = args;
            let func = args.remove(0);
            Ok(Value::Obj(Rc::new(Obj::Partial(func, args, kw))))
        }
        "cache" | "lru_cache" => {
            let mut maxsize = if name == "cache" { None } else { Some(128) };
            let mut args = args;
            if let Some(m) = take_kw(&mut kw, "maxsize") {
                args.insert(0, m);
            }
            if take_kw(&mut kw, "typed").is_some_and(|t| t.truthy()) {
                return unsupported("lru_cache(typed=True)");
            }
            no_kw(&kw, name)?;
            match args.first() {
                Some(f @ (Value::Func(_) | Value::Bound(_) | Value::Builtin(_)))
                    if !matches!(f, Value::Builtin("functools.lru_cache" | "functools.cache")) =>
                {
                    Ok(Value::Obj(Rc::new(Obj::Cached(f.clone(), RefCell::new(Default::default()), maxsize))))
                }
                Some(Value::None) if name == "lru_cache" => Ok(Value::Builtin("functools.cache")),
                Some(Value::Int(n)) if name == "lru_cache" => {
                    maxsize = Some((*n).max(0) as usize);
                    Ok(Value::Obj(Rc::new(Obj::Partial(
                        Value::Builtin("functools._lru_bounded"),
                        vec![Value::Int(maxsize.unwrap() as i64)],
                        Vec::new(),
                    ))))
                }
                None if name == "lru_cache" => Ok(Value::Obj(Rc::new(Obj::Partial(
                    Value::Builtin("functools._lru_bounded"),
                    vec![Value::Int(128)],
                    Vec::new(),
                )))),
                _ => unsupported("lru_cache configuration"),
            }
        }
        "_lru_bounded" => {
            let [Value::Int(n), f] =
                <[Value; 2]>::try_from(args).map_err(|_| Ex::Unsupported("lru_cache arguments".into()))?
            else {
                return unsupported("lru_cache arguments");
            };
            Ok(Value::Obj(Rc::new(Obj::Cached(f, RefCell::new(Default::default()), Some(n as usize)))))
        }
        "wraps" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            Ok(Value::Obj(Rc::new(Obj::Wraps(args.into_iter().next().unwrap()))))
        }
        _ => unsupported(format!("functools.{name}")),
    }
}

fn operator_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, name)?;
    match name {
        "itemgetter" => Ok(Value::Obj(Rc::new(Obj::ItemGetter(args)))),
        "attrgetter" => {
            if args.len() != 1 {
                return unsupported("attrgetter with several names");
            }
            let Value::Str(s) = &args[0] else {
                return Err(interp.exc(ExcKind::TypeError, "attribute name must be a string"));
            };
            Ok(Value::Obj(Rc::new(Obj::AttrGetter(s.clone()))))
        }
        "not_" | "truth" => {
            arity(interp, &args, 1, 1, name)?;
            let t = interp.truthy(&args[0])?;
            Ok(Value::Bool(if name == "not_" { !t } else { t }))
        }
        _ => {
            arity(interp, &args, 2, 2, name)?;
            let (a, b) = (args[0].clone(), args[1].clone());
            use super::ast::CmpOp;
            let op = match name {
                "add" | "concat" => BinOp::Add,
                "sub" => BinOp::Sub,
                "mul" => BinOp::Mul,
                "truediv" => BinOp::Div,
                "floordiv" => BinOp::FloorDiv,
                "mod" => BinOp::Mod,
                "pow" => BinOp::Pow,
                "and_" => BinOp::BitAnd,
                "or_" => BinOp::BitOr,
                "xor" => BinOp::BitXor,
                "getitem" => return interp.get_item(&a, &b),
                "contains" => return Ok(Value::Bool(interp.contains(&a, &b)?)),
                cmp => {
                    let op = match cmp {
                        "eq" => CmpOp::Eq,
                        "ne" => CmpOp::Ne,
                        "lt" => CmpOp::Lt,
                        "le" => CmpOp::Le,
                        "gt" => CmpOp::Gt,
                        "ge" => CmpOp::Ge,
                        _ => return unsupported(format!("operator.{name}")),
                    };
                    return Ok(Value::Bool(interp.compare(op, &a, &b)?));
                }
            };
            interp.binop(op, a, b)
        }
    }
}

// ------------------------------------------------------------------ textwrap

fn textwrap_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "dedent" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let Value::Str(text) = &args[0] else {
                return Err(
                    interp.exc(ExcKind::TypeError, format!("expected str object, not '{}'", args[0].type_name()))
                );
            };
            let isspace = |l: &str| !l.is_empty() && l.chars().all(super::builtins::py_isspace);
            let lines: Vec<&str> = text.split('\n').collect();
            let non_blank: Vec<&str> = lines.iter().copied().filter(|l| !l.is_empty() && !isspace(l)).collect();
            let l1 = non_blank.iter().min().copied().unwrap_or("");
            let l2 = non_blank.iter().max().copied().unwrap_or("");
            let mut margin = 0;
            let l2_chars: Vec<char> = l2.chars().collect();
            for (i, c) in l1.chars().enumerate() {
                margin = i;
                if Some(&c) != l2_chars.get(i) || !matches!(c, ' ' | '\t') {
                    break;
                }
            }
            let out: Vec<String> = lines
                .iter()
                .map(|l| if isspace(l) { String::new() } else { l.chars().skip(margin).collect() })
                .collect();
            Ok(Value::string(out.join("\n")))
        }
        "indent" => {
            let predicate =
                args.get(2).cloned().or_else(|| take_kw(&mut kw, "predicate")).filter(|v| !matches!(v, Value::None));
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 3, name)?;
            let (Value::Str(text), Value::Str(prefix)) = (&args[0], &args[1]) else {
                return unsupported("indent arguments");
            };
            let mut out = String::new();
            for line in super::strings::splitlines(text, true) {
                let Value::Str(l) = &line else { unreachable!() };
                let add = match &predicate {
                    None => !(!l.is_empty() && l.chars().all(super::builtins::py_isspace)),
                    Some(p) => {
                        let r = interp.call(p.clone(), vec![line.clone()], Vec::new())?;
                        interp.truthy(&r)?
                    }
                };
                if add {
                    out.push_str(prefix);
                }
                out.push_str(l);
            }
            Ok(Value::string(out))
        }
        _ => unsupported(format!("textwrap.{name}")),
    }
}

// ------------------------------------------------------------------ copy

fn shallow_copy(v: &Value) -> R<Value> {
    Ok(match v {
        Value::List(l) => Value::list(l.borrow().clone()),
        Value::Dict(d) => {
            let d = d.borrow();
            Value::Dict(Rc::new(RefCell::new(Dict { map: d.map.clone(), kind: d.kind.clone() })))
        }
        Value::Set(s) => Value::set(s.borrow().clone()),
        Value::Obj(o) if !matches!(&**o, Obj::Path(_) | Obj::Pattern(_)) => {
            return unsupported("copying library objects");
        }
        other => other.clone(),
    })
}

fn deep_copy(v: &Value, memo: &mut HashMap<usize, Value>, depth: usize) -> R<Value> {
    if depth > 500 {
        return unsupported("deep copy depth");
    }
    let id = match v {
        Value::List(l) => Rc::as_ptr(l).cast::<u8>() as usize,
        Value::Dict(d) => Rc::as_ptr(d).cast::<u8>() as usize,
        Value::Set(s) => Rc::as_ptr(s).cast::<u8>() as usize,
        Value::Tuple(t) => Rc::as_ptr(t).cast::<u8>() as usize,
        _ => 0,
    };
    if id != 0
        && let Some(done) = memo.get(&id)
    {
        return Ok(done.clone());
    }
    let result = match v {
        Value::List(l) => {
            let out = Value::list(Vec::new());
            memo.insert(id, out.clone());
            let items = l.borrow().clone();
            let mut copied = Vec::with_capacity(items.len());
            for item in &items {
                copied.push(deep_copy(item, memo, depth + 1)?);
            }
            if let Value::List(target) = &out {
                *target.borrow_mut() = copied;
            }
            return Ok(out);
        }
        Value::Dict(d) => {
            let kind = match &d.borrow().kind {
                DictKind::Default(f) => DictKind::Default(f.clone()),
                other => other.clone(),
            };
            let out = Value::Dict(Rc::new(RefCell::new(Dict { map: Map::default(), kind })));
            memo.insert(id, out.clone());
            let items: Vec<(Key, Value)> = d.borrow().map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let mut map = Map::default();
            for (k, val) in items {
                let k2 = deep_copy(&k.0, memo, depth + 1)?;
                map.insert(Key(k2), deep_copy(&val, memo, depth + 1)?);
            }
            if let Value::Dict(target) = &out {
                target.borrow_mut().map = map;
            }
            return Ok(out);
        }
        Value::Set(s) => {
            let items: Vec<Key> = s.borrow().iter().cloned().collect();
            let mut set = KeySet::default();
            for k in items {
                set.insert(Key(deep_copy(&k.0, memo, depth + 1)?));
            }
            Value::set(set)
        }
        Value::Tuple(t) => {
            let mut items = Vec::with_capacity(t.len());
            let mut changed = false;
            for item in t.iter() {
                let c = deep_copy(item, memo, depth + 1)?;
                changed |= !c.is(item);
                items.push(c);
            }
            if changed { Value::tuple(items) } else { v.clone() }
        }
        Value::Obj(o) if !matches!(&**o, Obj::Path(_) | Obj::Pattern(_)) => {
            return unsupported("deep-copying library objects");
        }
        other => other.clone(),
    };
    if id != 0 {
        memo.insert(id, result.clone());
    }
    Ok(result)
}

// ------------------------------------------------------------------ base64 / hashlib

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn bytes_arg(interp: &Interp, v: &Value, ascii_str: bool) -> R<Vec<u8>> {
    match v {
        Value::Bytes(b) => Ok(b.to_vec()),
        Value::Str(s) if ascii_str => {
            if !s.is_ascii() {
                return Err(interp.exc(ExcKind::ValueError, "string argument should contain only ASCII characters"));
            }
            Ok(s.as_bytes().to_vec())
        }
        other => {
            Err(interp.exc(ExcKind::TypeError, format!("a bytes-like object is required, not '{}'", other.type_name())))
        }
    }
}

fn base64_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, name)?;
    arity(interp, &args, 1, 1, name)?;
    let urlsafe = name.starts_with("urlsafe");
    match name {
        "b64encode" | "urlsafe_b64encode" | "standard_b64encode" => {
            let data = bytes_arg(interp, &args[0], false)?;
            let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
            for chunk in data.chunks(3) {
                let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
                let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
                for i in 0..4 {
                    if i <= chunk.len() {
                        let mut c = B64[(n >> (18 - 6 * i) & 63) as usize];
                        if urlsafe {
                            c = match c {
                                b'+' => b'-',
                                b'/' => b'_',
                                c => c,
                            };
                        }
                        out.push(c);
                    } else {
                        out.push(b'=');
                    }
                }
            }
            Ok(Value::Bytes(Rc::from(out)))
        }
        "b64decode" | "urlsafe_b64decode" | "standard_b64decode" => {
            let data = bytes_arg(interp, &args[0], true)?;
            let mut bits: u32 = 0;
            let mut count = 0;
            let mut out = Vec::new();
            let mut pad = 0;
            let mut quads = 0;
            for &c in &data {
                let c = if urlsafe {
                    match c {
                        b'-' => b'+',
                        b'_' => b'/',
                        c => c,
                    }
                } else {
                    c
                };
                if c == b'=' {
                    pad += 1;
                    continue;
                }
                let Some(v) = B64.iter().position(|&x| x == c) else { continue };
                if pad > 0 {
                    return unsupported("base64 data after padding");
                }
                bits = bits << 6 | v as u32;
                count += 1;
                quads += 1;
                if count == 4 {
                    out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
                    bits = 0;
                    count = 0;
                }
            }
            match count {
                0 => {}
                2 if pad >= 2 => out.push((bits >> 4) as u8),
                3 if pad >= 1 => out.extend_from_slice(&[(bits >> 10) as u8, (bits >> 2) as u8]),
                _ => return unsupported("invalid base64 padding"),
            }
            let _ = quads;
            Ok(Value::Bytes(Rc::from(out)))
        }
        "b16encode" => {
            let data = bytes_arg(interp, &args[0], false)?;
            let text: String = data.iter().map(|b| format!("{b:02X}")).collect();
            Ok(Value::Bytes(Rc::from(text.into_bytes())))
        }
        _ => unsupported(format!("base64.{name}")),
    }
}

fn hashlib_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    take_kw(&mut kw, "usedforsecurity");
    let mut args = args;
    let algorithm = if name == "new" {
        if args.is_empty() {
            return Err(interp.exc_inexact(ExcKind::TypeError, "new() missing name"));
        }
        match args.remove(0) {
            Value::Str(s) => s.to_ascii_lowercase(),
            _ => return unsupported("hashlib.new name"),
        }
    } else {
        name.to_string()
    };
    let data = args.into_iter().next().or_else(|| take_kw(&mut kw, "data")).or_else(|| take_kw(&mut kw, "string"));
    no_kw(&kw, name)?;
    use sha2::Digest;
    let mut state = match algorithm.as_str() {
        "md5" => HashState::Md5(md5::Md5::new()),
        "sha1" => HashState::Sha1(sha1::Sha1::new()),
        "sha256" => HashState::Sha256(sha2::Sha256::new()),
        "sha512" => HashState::Sha512(sha2::Sha512::new()),
        other => return unsupported(format!("hash algorithm {other}")),
    };
    if let Some(d) = data {
        hash_update(interp, &mut state, &d)?;
    }
    Ok(Value::Obj(Rc::new(Obj::Hash(RefCell::new(state)))))
}

fn hash_update(interp: &Interp, state: &mut HashState, data: &Value) -> R<()> {
    use sha2::Digest;
    let bytes = match data {
        Value::Bytes(b) => b.clone(),
        Value::Str(_) => return Err(interp.exc(ExcKind::TypeError, "Strings must be encoded before hashing")),
        other => {
            return Err(interp.exc(
                ExcKind::TypeError,
                format!("object supporting the buffer API required, not {}", other.type_name()),
            ));
        }
    };
    match state {
        HashState::Md5(h) => h.update(&bytes),
        HashState::Sha1(h) => h.update(&bytes),
        HashState::Sha256(h) => h.update(&bytes),
        HashState::Sha512(h) => h.update(&bytes),
    }
    Ok(())
}

fn hash_method(interp: &mut Interp, h: &RefCell<HashState>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    use sha2::Digest;
    no_kw(&kw, name)?;
    match name {
        "update" => {
            arity(interp, &args, 1, 1, name)?;
            hash_update(interp, &mut h.borrow_mut(), &args[0])?;
            Ok(Value::None)
        }
        "digest" | "hexdigest" => {
            let digest: Vec<u8> = match h.borrow().clone() {
                HashState::Md5(h) => h.finalize().to_vec(),
                HashState::Sha1(h) => h.finalize().to_vec(),
                HashState::Sha256(h) => h.finalize().to_vec(),
                HashState::Sha512(h) => h.finalize().to_vec(),
            };
            Ok(if name == "digest" {
                Value::Bytes(Rc::from(digest))
            } else {
                Value::string(digest.iter().map(|b| format!("{b:02x}")).collect())
            })
        }
        "copy" => Ok(Value::Obj(Rc::new(Obj::Hash(RefCell::new(h.borrow().clone()))))),
        _ => unsupported(format!("hash method {name}")),
    }
}

pub fn as_float_value(v: &Value) -> R<f64> {
    as_float(v)
}
