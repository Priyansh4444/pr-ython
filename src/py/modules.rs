//! Import machinery and the smaller standard-library modules.

pub use super::fs::{
    WalkState, close_file, file_readline, file_write, open, path_cwd, path_home, path_join, path_new, path_parts,
    read_stdin, walk_next,
};
pub use super::re::match_group;

use super::ast::{BinOp, CmpOp};
use super::builtins::{Kw, arity, call_builtin, char_len, expect_int, no_kw, take_kw};
use super::interp::{Ex, Interp, Iter, R, unsupported};
use super::objects::{FileKind, HashState, Obj};
use super::shared::{Shared, Text};
use super::value::{Dict, ExcKind, Hasher64, Key, KeySet, Map, TypeKind, Value, float_repr};
use num_traits::AsPrimitive;
use sha2::Digest;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

// Static checks and attribute lookup share the registry.
macro_rules! stdlib {
    ($interp:ident; $($module:literal => [$($function:ident),* $(,)?]
        $({ $($($attr:literal)|+ => $value:expr),+ $(,)? })?),+ $(,)?) => {
        pub const MODULES: &[&str] = &[$($module),+];

        pub fn module_static(name: &str) -> Option<&'static &'static str> {
            match name { $($module => Some(&$module),)+ _ => None }
        }

        pub fn function_name(module: &str, name: &str) -> Option<&'static &'static str> {
            match module {
                $($module => match name {
                    $(stringify!($function) => Some(&concat!($module, ".", stringify!($function))),)*
                    _ => None,
                },)+
                _ => None,
            }
        }

        pub fn has_attr(module: &str, name: &str) -> bool {
            // Builds for macOS differ in which of the paths to them they report.
            if cfg!(target_os = "macos") && (module, name) == ("sys", "executable") {
                return false;
            }
            function_name(module, name).is_some() || match module {
                $($($module => matches!(name, $($($attr)|+)|+),)?)+
                _ => false,
            }
        }

        pub fn module_attr($interp: &Interp, module: &'static str, name: &str) -> R<Value> {
            if let Some(full) = function_name(module, name) {
                return Ok(Value::Builtin(full));
            }
            match module {
                $($($module => match name { $($($attr)|+ => return Ok($value),)+ _ => {} },)?)+
                _ => {}
            }
            if module == "__future__" { Ok(Value::Builtin(&"__future__.feature")) } else { $interp.imported_attr(module, name) }
        }
    };
}

stdlib! { interp;
    "sys" => [exit, getrecursionlimit] {
        "argv" => interp.argv.clone(),
        // `sys.path`, where its library entries cannot be seen.
        "path for imports" => interp.search_path()?,
        "stdin" => stream(0),
        "stdout" => interp.sys_stream(1),
        "stderr" => interp.sys_stream(2),
        "platform" => Value::str(if cfg!(target_os = "macos") { "darwin" } else { "linux" }),
        "byteorder" => Value::str("little"),
        "executable" => interp.executable()?,
        "maxsize" => Value::Int(i64::MAX),
        "version_info" => interp.version()?.0,
        "hexversion" => interp.version()?.1,
    },
    "os" => [
        getcwd, listdir, walk, makedirs, mkdir, remove, unlink, rmdir, rename, replace, getenv, getpid, cpu_count,
        stat, lstat, fspath, system, chdir, kill, readlink, symlink, link, get_terminal_size, uname, scandir, chmod, access, truncate, utime,
        removedirs, sched_getaffinity, sched_setaffinity, process_cpu_count, fsencode, fsdecode, urandom, isatty, umask,
        strerror, getppid, getuid, geteuid, getgid, getegid, getpgrp, getloadavg, write, _exit,
    ] {
        "stat_result" => Value::Class(super::named::stat_class()),
        "terminal_size" => Value::Class(super::named::terminal_size_class()),
        "uname_result" => Value::Class(super::named::uname_class()),
        "F_OK" | "EX_OK" => Value::Int(0),
        "X_OK" => Value::Int(1),
        "W_OK" => Value::Int(2),
        "R_OK" => Value::Int(4),
        "altsep" => Value::None,
        "error" => Value::ExcType(ExcKind::OSError),
        "environ" => interp.environ().clone(),
        "sep" => Value::str("/"),
        "linesep" => Value::str("\n"),
        "pathsep" => Value::str(":"),
        "name" => Value::str("posix"),
        "curdir" | "extsep" => Value::str("."),
        "pardir" => Value::str(".."),
        "devnull" => Value::str("/dev/null"),
        "path" => Value::Module(&"os.path"),
    },
    "os.path" => [
        join, exists, isfile, isdir, islink, lexists, basename, dirname, split, splitext, abspath, normpath, realpath,
        expanduser, isabs, getsize, getmtime, getatime, getctime, relpath, samefile, commonpath, normcase, splitdrive,
        ismount, expandvars,
    ] {
        "sep" => Value::str("/"),
    },
    "json" => [loads, dumps, load, dump] {
        "JSONDecodeError" => Value::ExcType(ExcKind::JSONDecodeError),
    },
    "re" => [compile, match, search, fullmatch, findall, finditer, sub, subn, split, escape, purge] {
        "IGNORECASE" | "I" => Value::Int(super::re::IGNORECASE),
        "MULTILINE" | "M" => Value::Int(super::re::MULTILINE),
        "DOTALL" | "S" => Value::Int(super::re::DOTALL),
        "UNICODE" | "U" => Value::Int(super::re::UNICODE),
        "VERBOSE" | "X" => Value::Int(super::re::VERBOSE),
        "ASCII" | "A" => Value::Int(super::re::ASCII),
        "NOFLAG" => Value::Int(0),
        "error" | "PatternError" => Value::ExcType(ExcKind::ReError),
    },
    "pathlib" => [] {
        "Path" => Value::Type(TypeKind::Path),
        "PosixPath" => Value::Type(TypeKind::PosixPath),
    },
    "subprocess" => [run, check_output, call, check_call, getoutput, getstatusoutput] {
        "PIPE" => Value::Int(super::process::PIPE),
        "STDOUT" => Value::Int(super::process::STDOUT),
        "DEVNULL" => Value::Int(super::process::DEVNULL),
        "CalledProcessError" => Value::ExcType(ExcKind::CalledProcessError),
        "TimeoutExpired" => Value::ExcType(ExcKind::TimeoutExpired),
        "SubprocessError" => Value::ExcType(ExcKind::SubprocessError),
    },
    "shutil" => [which, copy, copy2, copyfile, move, rmtree, copytree, get_terminal_size, disk_usage] {
        "Error" => Value::ExcType(ExcKind::ShutilError),
        "SameFileError" => Value::ExcType(ExcKind::SameFileError),
    },
    "glob" => [glob, iglob, escape, has_magic],
    "csv" => [reader, writer, DictReader, DictWriter] {
        "QUOTE_MINIMAL" => Value::Int(super::csv::QUOTE_MINIMAL),
        "QUOTE_ALL" => Value::Int(super::csv::QUOTE_ALL),
        "QUOTE_NONNUMERIC" => Value::Int(super::csv::QUOTE_NONNUMERIC),
        "QUOTE_NONE" => Value::Int(super::csv::QUOTE_NONE),
        "QUOTE_STRINGS" => Value::Int(super::csv::QUOTE_STRINGS),
        "QUOTE_NOTNULL" => Value::Int(super::csv::QUOTE_NOTNULL),
        "Error" => Value::ExcType(ExcKind::CsvError),
    },
    "random" => [
        seed, random, getrandbits, randint, randrange, choice, shuffle, sample, choices, uniform, gauss, normalvariate,
        expovariate, randbytes, Random,
    ],
    "time" => [time, time_ns, perf_counter, perf_counter_ns, monotonic, monotonic_ns, sleep, gmtime, localtime, strftime],
    "datetime" => [] {
        "datetime" => Value::Type(TypeKind::DateTime),
        "date" => Value::Type(TypeKind::Date),
        "timedelta" => Value::Type(TypeKind::TimeDelta),
        "timezone" => Value::Type(TypeKind::TimeZone),
        "UTC" => super::datetime::type_attr(TypeKind::TimeZone, "utc").unwrap_or(Value::None),
    },
    "math" => [
        sqrt, isqrt, floor, ceil, trunc, log, log2, log10, log1p, exp, expm1, pow, fabs, isnan, isinf, isfinite, gcd,
        lcm, factorial, sin, cos, tan, asin, acos, atan, atan2, sinh, cosh, tanh, isclose, comb, perm, prod, copysign,
        degrees, radians, fsum, hypot, dist,
    ] {
        "pi" => Value::Float(std::f64::consts::PI),
        "e" => Value::Float(std::f64::consts::E),
        "tau" => Value::Float(std::f64::consts::TAU),
        "inf" => Value::Float(f64::INFINITY),
        "nan" => Value::Float(f64::NAN),
    },
    "statistics" => [mean, fmean, median, median_low, median_high, mode, multimode, quantiles] {
        "StatisticsError" => Value::ExcType(ExcKind::StatisticsError),
    },
    "collections" => [namedtuple] {
        "defaultdict" => Value::Type(TypeKind::DefaultDict),
        "Counter" => Value::Type(TypeKind::Counter),
        "OrderedDict" => Value::Type(TypeKind::OrderedDict),
        "deque" => Value::Type(TypeKind::Deque),
        "abc" => Value::Module(&"collections.abc"),
    },
    "heapq" => [heappush, heappop, heapify, heappushpop, heapreplace, nlargest, nsmallest],
    "bisect" => [bisect, bisect_left, bisect_right, insort, insort_left, insort_right],
    "itertools" => [
        count, islice, chain, product, permutations, combinations, combinations_with_replacement, groupby, accumulate,
        zip_longest, repeat, starmap, takewhile, dropwhile, pairwise, batched, compress, cycle,
    ],
    "functools" => [reduce, partial, cache, lru_cache, wraps],
    "operator" => [
        itemgetter, attrgetter, add, sub, mul, truediv, floordiv, mod, pow, and_, or_, xor, eq, ne, lt, le, gt, ge,
        contains, getitem, not_, truth, concat,
    ],
    "textwrap" => [dedent, indent],
    "gettext" => [gettext, ngettext],
    "_colorize" => [can_colorize, get_theme, decolor],
    "string" => [capwords] {
        "ascii_letters" => Value::str("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        "ascii_lowercase" => Value::str("abcdefghijklmnopqrstuvwxyz"),
        "ascii_uppercase" => Value::str("ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        "digits" => Value::str("0123456789"),
        "hexdigits" => Value::str("0123456789abcdefABCDEF"),
        "octdigits" => Value::str("01234567"),
        "punctuation" => Value::str("!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~"),
        "whitespace" => Value::str(" \t\n\r\x0b\x0c"),
        "printable" => Value::str(
            "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~ \t\n\r\x0b\x0c",
        ),
    },
    "warnings" => [warn, simplefilter, filterwarnings, resetwarnings, catch_warnings],
    "abc" => [abstractmethod, ABCMeta] {
        "ABC" => Value::Class(super::abc::base()),
    },
    "collections.abc" => [] {
        "Hashable" => super::abcs::class("Hashable"),
        "Awaitable" => super::abcs::class("Awaitable"),
        "Coroutine" => super::abcs::class("Coroutine"),
        "AsyncIterable" => super::abcs::class("AsyncIterable"),
        "AsyncIterator" => super::abcs::class("AsyncIterator"),
        "AsyncGenerator" => super::abcs::class("AsyncGenerator"),
        "Iterable" => super::abcs::class("Iterable"),
        "Iterator" => super::abcs::class("Iterator"),
        "Reversible" => super::abcs::class("Reversible"),
        "Generator" => super::abcs::class("Generator"),
        "Sized" => super::abcs::class("Sized"),
        "Container" => super::abcs::class("Container"),
        "Collection" => super::abcs::class("Collection"),
        "Buffer" => super::abcs::class("Buffer"),
        "Callable" => super::abcs::class("Callable"),
        "Set" => super::abcs::class("Set"),
        "MutableSet" => super::abcs::class("MutableSet"),
        "Mapping" => super::abcs::class("Mapping"),
        "MappingView" => super::abcs::class("MappingView"),
        "KeysView" => super::abcs::class("KeysView"),
        "ItemsView" => super::abcs::class("ItemsView"),
        "ValuesView" => super::abcs::class("ValuesView"),
        "MutableMapping" => super::abcs::class("MutableMapping"),
        "Sequence" => super::abcs::class("Sequence"),
        "MutableSequence" => super::abcs::class("MutableSequence"),
    },
    "logging" => [
        getLogger, basicConfig, debug, info, warning, error, critical, fatal, log, disable, getLevelName, addLevelName,
        shutdown, StreamHandler, FileHandler, NullHandler, Formatter, Logger, Handler, LogRecord,
    ] {
        "CRITICAL" | "FATAL" => Value::Int(50),
        "ERROR" => Value::Int(40),
        "WARNING" | "WARN" => Value::Int(30),
        "INFO" => Value::Int(20),
        "DEBUG" => Value::Int(10),
        "NOTSET" => Value::Int(0),
        "BASIC_FORMAT" => Value::str(super::logging::BASIC_FORMAT),
        "root" => super::logging::root(),
    },
    "contextlib" => [contextmanager, suppress, closing, nullcontext, redirect_stdout, redirect_stderr, chdir],
    "enum" => [auto, unique] {
        "Enum" => Value::Class(super::enums::base("Enum")),
        "ReprEnum" => Value::Class(super::enums::base("ReprEnum")),
        "IntEnum" => Value::Class(super::enums::base("IntEnum")),
        "StrEnum" => Value::Class(super::enums::base("StrEnum")),
        "Flag" => Value::Class(super::enums::base("Flag")),
        "IntFlag" => Value::Class(super::enums::base("IntFlag")),
    },
    "typing" => [
        cast, Any, List, Dict, Tuple, Set, FrozenSet, Optional, Union, Callable, Iterable, Iterator, Sequence,
        Mapping, MutableMapping, Generator, Literal, Type, IO, TextIO, NoReturn, Final, ClassVar, Hashable, Sized,
        Collection, Container, AbstractSet, DefaultDict, Counter, OrderedDict, Deque, Pattern, Match, Never, Self,
        TypeAlias, NamedTuple,
    ] {
        "TYPE_CHECKING" => Value::Bool(false),
    },
    "types" => [SimpleNamespace],
    "copy" => [copy, deepcopy],
    "base64" => [
        b64encode, b64decode, urlsafe_b64encode, urlsafe_b64decode, standard_b64encode, standard_b64decode, b16encode,
    ],
    "hashlib" => [md5, sha1, sha256, sha512, new, file_digest],
    "fnmatch" => [fnmatch, fnmatchcase, filter],
    "__future__" => [] {
        "absolute_import" | "annotations" | "division" | "generator_stop" | "generators" | "nested_scopes"
            | "print_function" | "unicode_literals" | "with_statement" => Value::Builtin(&"__future__.feature"),
    },
    "dataclasses" => [dataclass, field, asdict, astuple, is_dataclass],
    "tempfile" => [gettempdir, mkdtemp, TemporaryDirectory],
    "shlex" => [quote, split, join],
    "difflib" => [unified_diff, get_close_matches],
    "tomllib" => [load, loads] {
        "TOMLDecodeError" => Value::ExcType(ExcKind::TomlDecodeError),
    },
    "html" => [escape, unescape],
    "urllib" => [] {
        "parse" => Value::Module(&"urllib.parse"),
    },
    "urllib.parse" => [
        quote, quote_plus, unquote, unquote_plus, unquote_to_bytes, urlencode, parse_qs, parse_qsl,
    ],
    "zipfile" => [ZipFile, is_zipfile] {
        "BadZipFile" | "BadZipfile" | "error" => Value::ExcType(ExcKind::BadZipFile),
        "ZIP_STORED" => Value::Int(0),
        "ZIP_DEFLATED" => Value::Int(8),
    },
    "gzip" => [open, decompress, GzipFile] {
        "BadGzipFile" => Value::ExcType(ExcKind::BadGzipFile),
    },
    "zlib" => [crc32, decompress],
    "io" => [StringIO, BytesIO, TextIOWrapper, open] {
        "SEEK_SET" => Value::Int(0),
        "SEEK_CUR" => Value::Int(1),
        "SEEK_END" => Value::Int(2),
    },
    "struct" => [pack, unpack, unpack_from, iter_unpack, calcsize] {
        "error" => Value::ExcType(ExcKind::StructError),
    },
}

/// `gettext` without a catalog, which returns the messages as they are.
fn gettext_function(interp: &Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    if !kw.is_empty() {
        return unsupported("gettext keyword arguments");
    }
    interp.no_message_catalog()?;
    if name == "gettext" {
        let [message] = exact_args(args, name)?;
        return Ok(message.clone());
    }
    let [one, many, count] = exact_args(args, name)?;
    Ok(if matches!(count, Value::Int(1)) { one.clone() } else { many.clone() })
}

/// The module that `name` is within `module`, for the packages that have one here.
pub fn submodule(module: &str, name: &str) -> Option<&'static str> {
    match (module, name) {
        ("os", "path") => Some("os.path"),
        ("urllib", "parse") => Some("urllib.parse"),
        ("collections", "abc") => Some("collections.abc"),
        _ => None,
    }
}

/// `__import__(name)` returns the top-level package, as `import a.b` binds `a`.
pub fn dynamic_import(interp: &mut Interp, name: &str) -> R<Value> {
    let module = interp.import(name)?;
    name.split_once('.').map_or(Ok(module), |(top, _)| interp.import(top))
}

pub fn arg(args: &[Value], index: usize) -> R<&Value> {
    args.get(index).ok_or_else(|| Ex::Unsupported("missing positional argument".into()))
}

pub fn exact_args<'a, const N: usize>(args: &'a [Value], name: &str) -> R<&'a [Value; N]> {
    if let Ok(args) = args.try_into() {
        return Ok(args);
    }
    arity(args, N, N, name)?;
    unsupported("invalid positional arguments")
}

/// Fails for a call with other arguments than the keywords already taken.
pub fn no_kw_args(kw: &Kw, args: &[Value], name: &str) -> R<()> {
    if kw.is_empty() && args.is_empty() { Ok(()) } else { unsupported(format!("{name}() with these arguments")) }
}

pub fn positional_or_keyword(args: &[Value], index: usize, kw: &mut Kw, name: &str) -> Option<Value> {
    args.get(index).cloned().or_else(|| take_kw(kw, name))
}

const fn non_none(value: &Value) -> bool {
    !matches!(value, Value::None)
}

fn overflow() -> Ex {
    Ex::Unsupported("integer overflow".into())
}

fn stream(fd: u8) -> Value {
    Value::Obj(Rc::new(Obj::Stream(fd)))
}

/// The name of the type of the builtin or library function `name`.
pub fn type_of_builtin(name: &str) -> &'static str {
    let (module, func) = name.rsplit_once('.').unwrap_or_default();
    match module {
        "" if name == "NotImplemented" => "NotImplementedType",
        "" if matches!(name, "zip" | "map" | "filter" | "enumerate" | "reversed" | "property" | "super") => "type",
        "" if matches!(name, "staticmethod" | "classmethod") => "type",
        "" => "builtin_function_or_method",
        "itertools" | "types" => "type",
        "zipfile" | "gzip" | "io" if func.starts_with(|c: char| c.is_ascii_uppercase()) => "type",
        "csv" | "functools" | "operator" | "random" | "tempfile"
            if matches!(
                func,
                "DictReader" | "DictWriter" | "partial" | "itemgetter" | "attrgetter" | "Random" | "TemporaryDirectory"
            ) =>
        {
            "type"
        }
        "random" if !implemented_in_c(module, func) => "method",
        _ if implemented_in_c(module, func) => "builtin_function_or_method",
        _ => "function",
    }
}

/// The name of the type of the method `name` of `owner`, which is no object of the program's.
pub fn type_of_method(owner: &Value, name: &str) -> &'static str {
    let python = match owner {
        Value::Obj(object) => match &**object {
            Obj::Archive(_)
            | Obj::Member(_)
            | Obj::Path(_)
            | Obj::Completed(_)
            | Obj::DictReader(_)
            | Obj::DictWriter(_)
            | Obj::TempDir(_) => true,
            Obj::Random(_) => !implemented_in_c("random", name),
            _ => false,
        },
        _ if super::counter::is_counter(owner) => {
            matches!(name, "copy" | "elements" | "fromkeys" | "most_common" | "subtract" | "total" | "update")
        }
        _ => false,
    };
    if python { "method" } else { "builtin_function_or_method" }
}

/// Whether `CPython` implements `module.func` in C, so that an exception passing through it adds
/// no frames to a traceback.
fn implemented_in_c(module: &str, func: &str) -> bool {
    match module {
        "sys" | "math" | "time" | "itertools" | "operator" | "types" | "struct" | "bisect" | "zlib" | "io" => true,
        "functools" => matches!(func, "reduce" | "partial"),
        "heapq" => !matches!(func, "nlargest" | "nsmallest"),
        "os" => !matches!(func, "makedirs" | "walk" | "getenv" | "removedirs" | "fsencode" | "fsdecode"),
        "hashlib" => !matches!(func, "new" | "file_digest"),
        "warnings" => func == "warn",
        "os.path" => func == "normpath",
        "csv" => matches!(func, "reader" | "writer"),
        "random" => matches!(func, "random" | "getrandbits"),
        _ => false,
    }
}

/// Marks an exception leaving a library function `CPython` writes in Python: its traceback
/// there shows the library's own frames.
pub fn through_library<T>(result: R<T>) -> R<T> {
    if let Err(Ex::Py(exc)) = &result {
        exc.library.set(exc.library.get().leave());
    }
    result
}

pub fn call_module_function(interp: &mut Interp, name: &'static str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let Some((module, _)) = name.rsplit_once('.') else { return unsupported(name) };
    call_function_of(interp, module, name, args, kw)
}

/// The modules whose functions hand on or look at their arguments as they are, so that it matters
/// whether one is a member of an enumeration.
const KEEPS_ITEMS: &[&str] = &[
    "bisect",
    "collections",
    "contextlib",
    "copy",
    "dataclasses",
    "enum",
    "functools",
    "heapq",
    "itertools",
    "json",
    "logging",
    "namedtuple",
    "operator",
    "pprint",
    "random",
    "statistics",
    "types",
    "typing",
];

/// Calls a function of `module` by its full name.
pub fn call_function_of(
    interp: &mut Interp,
    module: &'static str,
    name: &'static str,
    args: Vec<Value>,
    kw: Kw,
) -> R<Value> {
    let Some(func) = name.get(module.len().saturating_add(1)..) else { return unsupported(name) };
    if interp.warnings.library_calls.is_some() && !implemented_in_c(module, func) {
        return interp.in_library_call(|interp| call_python_function(interp, module, func, name, args, kw));
    }
    call_python_function(interp, module, func, name, args, kw)
}

/// `call_function_of`, as Python code if `CPython` implements it so.
fn call_python_function(
    interp: &mut Interp,
    module: &'static str,
    func: &'static str,
    name: &'static str,
    mut args: Vec<Value>,
    mut kw: Kw,
) -> R<Value> {
    let result = if super::enums::mixed()
        && !KEEPS_ITEMS.contains(&module)
        && super::enums::unwrap_args(&mut args, &mut kw, matches!(module, "subprocess" | "shlex" | "os.path"))
    {
        super::enums::unwrapped(module_function(interp, module, func, name, args, kw))
    } else {
        module_function(interp, module, func, name, args, kw)
    };
    if result.is_ok() || implemented_in_c(module, func) { result } else { through_library(result) }
}

fn module_function(
    interp: &mut Interp,
    module: &'static str,
    func: &'static str,
    name: &'static str,
    args: Vec<Value>,
    kw: Kw,
) -> R<Value> {
    match module {
        "sys" => match func {
            "exit" => call_builtin(interp, "exit", args, kw),
            "getrecursionlimit" => Ok(Value::Int(1000)),
            _ => unsupported(name),
        },
        "os" => super::fs::os_function(interp, func, args, kw),
        "os.path" => super::fs::os_path_function(interp, func, args, kw),
        "json" => match func {
            "loads" => match interp.active_json_keys.take() {
                Some(keys) => super::json::loads_subset_args(args, kw, &keys),
                None => super::json::loads(args, kw),
            },
            "dumps" => super::json::dumps(interp, args, kw),
            "load" => super::json::load(interp, args, kw),
            "dump" => super::json::dump(interp, args, kw),
            _ => unsupported(name),
        },
        "re" => super::re::module_function(interp, func, args, kw),
        "subprocess" => super::process::function(interp, func, args, kw),
        "shutil" => super::fs::shutil_function(interp, func, args, kw),
        "glob" => glob_function(func, args, kw),
        "csv" => super::csv::function(interp, func, args, kw),
        "random" => super::random::function(interp, func, &args, kw),
        "time" => time_function(interp, func, &args, &kw),
        "math" => math_function(interp, func, &args, kw),
        "statistics" => statistics_function(interp, func, &args, &kw),
        "itertools" => itertools_function(interp, func, args, kw),
        "functools" => functools_function(interp, func, args, kw),
        "dataclasses" => dataclasses_function(interp, func, args, kw),
        "operator" => operator_function(interp, func, args, &kw),
        "textwrap" => textwrap_function(interp, func, &args, kw),
        "_colorize" => super::colorize::function(interp, func, &args, kw),
        "gettext" => gettext_function(interp, func, &args, &kw),
        "string" => capwords(interp, &args, kw),
        "typing" if func == "cast" => {
            let [_, value] = exact_args(&args, func)?;
            Ok(value.clone())
        }
        "collections" => super::named::namedtuple(interp, args, kw),
        "typing" if func == "NamedTuple" => super::named::typed(interp, &args, &kw),
        "namedtuple" => super::named::function(interp, func, args, kw),
        "enum" => super::enums::function(interp, func, &args, &kw),
        "warnings" => super::warnings::function(interp, func, &args, kw),
        "contextlib" => super::contextlib::function(func, args, kw),
        "logging" => super::logging::function(interp, func, args, kw),
        "abc" => super::abc::function(func, args, &kw),
        "collections.abc" => super::abcs::function(func, &args, &kw),
        "typing" => unsupported(format!("calling typing.{func}")),
        "types" => {
            if !args.is_empty() {
                return unsupported("SimpleNamespace positional argument");
            }
            Ok(Value::Obj(Rc::new(Obj::Namespace(RefCell::new(kw)))))
        }
        "copy" => {
            no_kw(&kw, func)?;
            let [value] = exact_args(&args, func)?;
            if func == "copy" { shallow_copy(value) } else { deep_copy(value, &mut HashMap::new(), 0) }
        }
        "base64" => base64_function(func, &args, &kw),
        "hashlib" => hashlib_function(func, args, kw),
        "fnmatch" => fnmatch_function(interp, func, &args, &kw),
        "tempfile" => super::tempfile::function(interp, func, args, kw),
        "shlex" => super::strings::shlex_function(interp, func, args, kw),
        "difflib" => super::difflib::function(interp, func, args, kw),
        "heapq" => super::heapq::function(interp, func, &args, kw),
        "bisect" => super::bisect::function(interp, func, &args, kw),
        "struct" => super::structs::function(interp, func, &args, kw),
        "tomllib" => super::toml::function(func, &args, kw),
        "html" => super::html::function(interp, func, &args, kw),
        "urllib.parse" => super::urls::function(interp, func, args, kw),
        "zipfile" => super::archive::zipfile_function(func, &args, &kw),
        "gzip" => super::archive::gzip_function(interp, func, &args, kw),
        "zlib" => super::archive::zlib_function(func, &args, &kw),
        "io" => super::fs::io_function(interp, func, args, kw),
        _ => unsupported(name),
    }
}

fn dataclasses_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match name {
        "dataclass" => return super::classes::dataclass(args, kw),
        "field" => return super::classes::field(args, kw),
        _ => {}
    }
    no_kw(&kw, name)?;
    let [value] = exact_args(&args, name)?;
    let instance = matches!(value, Value::Instance(i) if i.class.dataclass_info().is_some());
    match name {
        "is_dataclass" => Ok(Value::Bool(instance || matches!(value, Value::Class(c) if c.dataclass_info().is_some()))),
        "asdict" | "astuple" if instance => super::classes::asdict(interp, value, name == "astuple"),
        "asdict" | "astuple" => {
            Err(Interp::exc(ExcKind::TypeError, format!("{name}() should be called on dataclass instances")))
        }
        _ => unsupported(format!("dataclasses.{name}")),
    }
}

fn capwords(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    use super::strings::str_method;

    let sep = positional_or_keyword(args, 1, &mut kw, "sep").unwrap_or(Value::None);
    no_kw(&kw, "capwords")?;
    arity(args, 1, 2, "capwords")?;
    let (Value::Str(text), Value::None | Value::Str(_)) = (arg(args, 0)?, &sep) else {
        return unsupported("capwords argument");
    };
    let words = str_method(interp, text, "split", std::slice::from_ref(&sep), Vec::new())?;
    let out = interp
        .collect_values(&words)?
        .into_iter()
        .map(|word| {
            let Value::Str(word) = word else { return unsupported("capwords split result") };
            str_method(interp, &word, "capitalize", &[], Vec::new())
        })
        .collect::<R<Vec<_>>>()?;
    let sep = match sep {
        Value::None => Text::from(" "),
        Value::Str(sep) => sep,
        _ => return unsupported("capwords sep"),
    };
    str_method(interp, &sep, "join", &[Value::list(out)], Vec::new())
}

fn fnmatch_function(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    let [subject, pattern] = exact_args(args, name)?;
    if name != "filter" {
        let subject = super::fs::fspath(subject)?;
        return Ok(Value::Bool(super::fs::fnmatch(&subject, &super::fs::fspath(pattern)?)?));
    }
    let pattern = super::fs::fspath(pattern)?;
    let matcher = super::fs::GlobPattern::compile(&pattern, "fnmatch")?;
    let mut out = Vec::new();
    for name in interp.collect_values(subject)? {
        let (Value::Str(_) | Value::Obj(_)) = name else { return unsupported("fnmatch.filter of no strings") };
        if matcher.is_match(&super::fs::fspath(&name)?) {
            out.push(name);
        }
    }
    Ok(Value::list(out))
}

// ------------------------------------------------------------------ objects

pub fn object_attr(interp: &Interp, o: &Rc<Obj>, name: &str) -> R<Option<Value>> {
    match &**o {
        Obj::Path(p) => super::fs::path_attr(interp, p, name),
        Obj::Match(m) => Ok(super::re::match_attr(m, name)),
        Obj::Pattern(p) => Ok(super::re::pattern_attr(p, name)),
        Obj::Completed(c) => Ok(super::process::completed_attr(c, name)),
        Obj::Caught(caught) => Ok(caught.attr(name)),
        Obj::TempDir(dir) => Ok((name == "name").then(|| Value::Str(dir.name.clone()))),
        Obj::Time(time) => super::datetime::attr(time, name),
        Obj::Deque(deque) if name == "maxlen" => Ok(Some(match deque.borrow().maxlen {
            Some(maxlen) => Value::Int(i64::try_from(maxlen).map_err(|_| overflow())?),
            None => Value::None,
        })),
        Obj::Entry(entry) => Ok(entry.attr(name)),
        Obj::Namespace(fields) => {
            if let Some((_, v)) = fields.borrow().iter().find(|(k, _)| &**k == name) {
                return Ok(Some(v.clone()));
            }
            if name.starts_with("__") {
                return unsupported(format!("namespace attribute {name}"));
            }
            Err(Interp::exc(
                ExcKind::AttributeError,
                format!("'types.SimpleNamespace' object has no attribute '{name}'"),
            ))
        }
        Obj::Archive(archive) => Ok(super::archive::attr(archive, name)),
        Obj::Member(member) => Ok(member.attr(name)),
        Obj::File(f) => Ok(match name {
            "name" | "mode"
                if f.borrow().kind == FileKind::Memory || !f.borrow().binary && f.borrow().kind != FileKind::Disk =>
            {
                return unsupported(format!("{name} of this file object"));
            }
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
    // Files, streams, regular expressions, hashes and the csv reader and writer are C types;
    // paths, subprocess results and the dict forms of csv are Python classes.
    if matches!(
        &**o,
        Obj::File(_)
            | Obj::Stream(_)
            | Obj::Pattern(_)
            | Obj::Match(_)
            | Obj::Hash(_)
            | Obj::CsvReader(_)
            | Obj::CsvWriter(_)
            | Obj::DictView(..)
            | Obj::Deque(_)
            | Obj::ByteArray(_)
            | Obj::Time(_)
            | Obj::Entry(_)
    ) {
        obj_method(interp, o, name, args, kw)
    } else {
        through_library(interp.in_library_call(|interp| obj_method(interp, o, name, args, kw)))
    }
}

fn obj_method(interp: &mut Interp, o: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match &**o {
        Obj::Path(p) => super::fs::path_method(interp, p, name, args, kw),
        Obj::File(_) => super::fs::file_method(interp, o, name, args, kw),
        Obj::Pattern(p) => super::re::pattern_method(interp, p, name, args, kw),
        Obj::Match(m) => super::re::match_method(m, name, args, kw),
        Obj::Completed(c) => {
            no_kw(&kw, name)?;
            super::process::completed_method(interp, c, name)
        }
        Obj::Archive(archive) => super::archive::method(archive, name, &args, &kw),
        Obj::Member(member) => member.method(name, &args, &kw),
        Obj::Stream(fd) => stream_method(interp, *fd, name, &args, &kw),
        Obj::Hash(h) => hash_method(h, name, &args, &kw),
        Obj::CsvReader(_) | Obj::CsvWriter(_) | Obj::DictReader(_) | Obj::DictWriter(_) => {
            super::csv::method(interp, o, name, &args, &kw)
        }
        Obj::Random(_) => super::random::method(interp, o, name, &args, kw),
        Obj::Entry(entry) => entry.method(name, &args, kw),
        Obj::TempDir(dir) => super::tempfile::method(dir, name, &args, &kw),
        Obj::Deque(deque) => super::deque::method(interp, deque, name, args, &kw),
        Obj::ByteArray(bytes) => super::bytearray::method(interp, bytes, name, &args, kw),
        Obj::Time(time) => super::datetime::method(time, name, args, kw),
        Obj::DictView(..) => unsupported(format!("dict view method {name}")),
        Obj::Logging(_) => super::logging::method(interp, &Value::Obj(o.clone()), name, args, kw),
        Obj::Context(manager) => unsupported(format!("method {name} of {}", manager.type_name())),
        _ => super::builtins::no_method(interp, &Value::Obj(o.clone()), name),
    }
}

fn stream_write(interp: &mut Interp, fd: u8, value: &Value) -> R<Value> {
    let Value::Str(text) = value else {
        return Err(Interp::exc(
            ExcKind::TypeError,
            format!("write() argument must be str, not {}", value.type_name()),
        ));
    };
    let len = i64::try_from(char_len(text)).map_err(|_| overflow())?;
    if fd == 1 {
        interp.write_stdout(text)?;
    } else {
        interp.write_stderr(text);
    }
    Ok(Value::Int(len))
}

fn stream_method(interp: &mut Interp, fd: u8, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match (fd, name) {
        (1 | 2, "write" | "writelines") => {
            let [value] = exact_args(args, name)?;
            if name == "write" {
                return stream_write(interp, fd, value);
            }
            for line in interp.collect_values(value)? {
                stream_write(interp, fd, &line)?;
            }
            Ok(Value::None)
        }
        (1 | 2, "flush") => {
            interp.flush(fd)?;
            Ok(Value::None)
        }
        (_, "isatty") => Ok(Value::Bool(unsafe { libc::isatty(i32::from(fd)) } == 1)),
        (_, "fileno") => Ok(Value::Int(i64::from(fd))),
        (0, "read") if args.is_empty() => Ok(Value::string(read_stdin(interp)?)),
        (0, "read") => unsupported("sys.stdin.read(n)"),
        (0, "readline") => Ok(Value::string(super::fs::stdin_readline(interp)?)),
        (0, "readlines") => {
            let text = read_stdin(interp)?;
            Ok(Value::list(super::interp::split_lines_keep(&text).into_iter().map(Value::string).collect()))
        }
        (0, "__iter__") => interp.iter_value(&stream(0)),
        _ => unsupported(format!("stream method {name}")),
    }
}

// ------------------------------------------------------------------ glob / time

fn glob_function(name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match name {
        "glob" | "iglob" => {
            let results = super::fs::glob_glob(args, kw)?;
            let values: Vec<Value> = results.into_iter().map(Value::string).collect();
            Ok(match name {
                "glob" => Value::list(values),
                _ => Interp::make_iter(Iter::Values(values.into_iter(), "generator")),
            })
        }
        "escape" | "has_magic" => {
            if name == "escape" {
                no_kw(&kw, name)?;
            }
            let [path] = exact_args(&args, name)?;
            let path = super::fs::fspath(path)?;
            if name == "has_magic" {
                return Ok(Value::Bool(super::fs::has_magic(&path)));
            }
            let mut out = String::with_capacity(path.len());
            for c in path.chars() {
                if matches!(c, '*' | '?' | '[') {
                    out.extend(['[', c, ']']);
                } else {
                    out.push(c);
                }
            }
            Ok(Value::string(out))
        }
        _ => unsupported(format!("glob.{name}")),
    }
}

pub fn clock_ns(clock: libc::clockid_t) -> R<i64> {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    if unsafe { libc::clock_gettime(clock, &raw mut ts) } != 0 {
        return unsupported("clock_gettime");
    }
    ts.tv_sec.checked_mul(1_000_000_000).and_then(|ns| ns.checked_add(ts.tv_nsec)).ok_or_else(overflow)
}

pub fn ns_to_seconds(ns: i64) -> f64 {
    if ns.wrapping_rem(1_000_000_000) == 0 {
        ns.wrapping_div(1_000_000_000).as_()
    } else {
        let ns: f64 = ns.as_();
        ns / 1e9
    }
}

fn time_function(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match name {
        "time" => Ok(Value::Float(ns_to_seconds(clock_ns(libc::CLOCK_REALTIME)?))),
        "time_ns" => Ok(Value::Int(clock_ns(libc::CLOCK_REALTIME)?)),
        "perf_counter" | "monotonic" => Ok(Value::Float(ns_to_seconds(clock_ns(libc::CLOCK_MONOTONIC)?))),
        "perf_counter_ns" | "monotonic_ns" => Ok(Value::Int(clock_ns(libc::CLOCK_MONOTONIC)?)),
        "sleep" => {
            let [value] = exact_args(args, name)?;
            let secs = match value {
                Value::Int(i) => i.as_(),
                Value::Float(f) => *f,
                other => {
                    return Err(Interp::exc(
                        ExcKind::TypeError,
                        format!("'{}' object cannot be interpreted as an integer or float", other.type_name()),
                    ));
                }
            };
            if secs < 0.0 {
                return Err(Interp::exc(ExcKind::ValueError, "sleep length must be non-negative"));
            }
            let duration = std::time::Duration::try_from_secs_f64(secs)
                .map_err(|_| Ex::Unsupported("unrepresentable sleep duration".into()))?;
            interp.commit()?;
            std::thread::sleep(duration);
            Ok(Value::None)
        }
        "gmtime" | "localtime" | "strftime" => super::datetime::time_function(name, args),
        _ => unsupported(format!("time.{name}")),
    }
}

// ------------------------------------------------------------------ math

fn num(v: &Value) -> R<f64> {
    match v {
        Value::Int(i) => Ok(i.as_()),
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        Value::Float(f) => Ok(*f),
        Value::BigInt(n) => super::bigint::to_float(n),
        Value::Instance(_) => unsupported("__float__ on an instance"),
        other => Err(Interp::exc(ExcKind::TypeError, format!("must be real number, not {}", other.type_name()))),
    }
}

fn int_arg(v: &Value) -> R<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(i64::from(*b)),
        other => Err(Interp::not_an_integer(other)),
    }
}

fn float_to_int(f: f64) -> R<Value> {
    if f.is_nan() {
        return Err(Interp::exc(ExcKind::ValueError, "cannot convert float NaN to integer"));
    }
    if f.is_infinite() {
        return Err(Interp::exc(ExcKind::OverflowError, "cannot convert float infinity to integer"));
    }
    if f.abs() >= 9.2e18 {
        return unsupported("integer beyond 64 bits");
    }
    Ok(Value::Int(f.as_()))
}

fn math_function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    match name {
        "prod" => {
            let start = take_kw(&mut kw, "start").unwrap_or(Value::Int(1));
            no_kw(&kw, name)?;
            let [items] = exact_args(args, name)?;
            return interp
                .collect_values(items)?
                .into_iter()
                .try_fold(start, |acc, v| interp.binop(BinOp::Mul, acc, v));
        }
        "isclose" => return isclose(args, kw),
        _ => no_kw(&kw, name)?,
    }
    match name {
        "gcd" | "lcm" => math_gcd(name == "lcm", args),
        "comb" | "perm" => math_combinatorics(name, args),
        "log" | "log2" | "log10" | "pow" | "atan2" | "copysign" => math_binary(name, args),
        "hypot" => {
            let values = args.iter().map(|value| num(value).map(f64::abs)).collect::<R<_>>()?;
            Ok(Value::new_float(super::norm::length(values)))
        }
        "dist" => math_dist(args),
        _ => {
            let [value] = exact_args(args, name)?;
            if name == "fsum" {
                let mut partials = smallvec::SmallVec::<[f64; 32]>::new();
                match value {
                    Value::List(items) => {
                        for item in items.borrow().iter() {
                            shewchuk_add(&mut partials, num(item)?)?;
                        }
                    }
                    Value::Tuple(items) => {
                        for item in items.iter() {
                            shewchuk_add(&mut partials, num(item)?)?;
                        }
                    }
                    _ => {
                        for item in interp.collect_values(value)? {
                            shewchuk_add(&mut partials, num(&item)?)?;
                        }
                    }
                }
                return Ok(Value::new_float(shewchuk_sum(&partials)));
            }
            math_unary(name, value)
        }
    }
}

fn math_unary(name: &str, value: &Value) -> R<Value> {
    match name {
        "floor" | "ceil" | "trunc" => {
            return match value {
                Value::Int(_) | Value::BigInt(_) => Ok(value.clone()),
                Value::Instance(_) => unsupported("__floor__ in math"),
                Value::Bool(b) => Ok(Value::Int(i64::from(*b))),
                Value::Float(f) => float_to_int(match name {
                    "floor" => f.floor(),
                    "ceil" => f.ceil(),
                    _ => f.trunc(),
                }),
                other => Err(Interp::exc_inexact(
                    ExcKind::TypeError,
                    format!("must be real number, not {}", other.type_name()),
                )),
            };
        }
        "isqrt" | "factorial" => {
            let n = int_arg(value)?;
            if n < 0 {
                let message = if name == "isqrt" {
                    "isqrt() argument must be nonnegative"
                } else {
                    "factorial() not defined for negative values"
                };
                return Err(Interp::exc(ExcKind::ValueError, message));
            }
            if name == "isqrt" {
                return Ok(Value::Int(n.isqrt()));
            }
            return (2..=n).try_fold(1_i64, i64::checked_mul).map(Value::Int).ok_or_else(overflow);
        }
        _ => {}
    }
    let x = num(value)?;
    let result = match name {
        "sqrt" => {
            if x < 0.0 {
                let mut repr = String::new();
                float_repr(x, &mut repr);
                return Err(Interp::exc(ExcKind::ValueError, format!("expected a nonnegative input, got {repr}")));
            }
            x.sqrt()
        }
        "degrees" => return Ok(Value::new_float(x * (180.0 / std::f64::consts::PI))),
        "radians" => return Ok(Value::new_float(x * (std::f64::consts::PI / 180.0))),
        "isnan" => return Ok(Value::Bool(x.is_nan())),
        "isinf" => return Ok(Value::Bool(x.is_infinite())),
        "isfinite" => return Ok(Value::Bool(x.is_finite())),
        "exp" => x.exp(),
        "expm1" => x.exp_m1(),
        "log1p" if x <= -1.0 => {
            return Err(Interp::exc_inexact(ExcKind::ValueError, "expected argument value > -1"));
        }
        "sin" => x.sin(),
        "cos" => x.cos(),
        "tan" => x.tan(),
        "asin" => x.asin(),
        "acos" => x.acos(),
        "atan" => x.atan(),
        "sinh" => x.sinh(),
        "cosh" => x.cosh(),
        "log1p" => x.ln_1p(),
        "tanh" => x.tanh(),
        "fabs" => x.abs(),
        _ => return unsupported(format!("math.{name}")),
    };
    if result.is_nan() && !x.is_nan() {
        let expected = match name {
            "sin" | "cos" | "tan" => "a finite input",
            "asin" | "acos" => "a number in range from -1 up to 1",
            _ => return Err(Interp::exc_inexact(ExcKind::ValueError, "math domain error")),
        };
        let mut message = format!("expected {expected}, got ");
        float_repr(x, &mut message);
        return Err(Interp::exc(ExcKind::ValueError, message));
    }
    checked(result, x.is_finite())
}

fn checked(result: f64, finite_inputs: bool) -> R<Value> {
    if finite_inputs && result.is_nan() {
        return Err(Interp::exc_inexact(ExcKind::ValueError, "math domain error"));
    }
    if finite_inputs && result.is_infinite() {
        return Err(Interp::exc(ExcKind::OverflowError, "math range error"));
    }
    Ok(Value::new_float(result))
}

fn math_binary(name: &str, args: &[Value]) -> R<Value> {
    let log = matches!(name, "log" | "log2" | "log10");
    arity(args, if log { 1 } else { 2 }, if matches!(name, "log2" | "log10") { 1 } else { 2 }, name)?;
    let value = arg(args, 0)?;
    if log {
        let large = |value: &Value| match value {
            Value::Int(i) => i.unsigned_abs() > 1 << 53,
            value => matches!(value, Value::BigInt(_)),
        };
        if args.iter().any(large) {
            return unsupported("log of a large integer");
        }
        let positive = |value: &Value| {
            let x = num(value)?;
            if x > 0.0 || x.is_nan() {
                return Ok(x);
            }
            let given =
                if let Value::Float(_) = value { format!(", got {}", value.repr_string()) } else { String::new() };
            Err(Interp::exc(ExcKind::ValueError, format!("expected a positive input{given}")))
        };
        let x = positive(value)?;
        return Ok(Value::new_float(match name {
            "log2" => x.log2(),
            "log10" => x.log10(),
            _ => {
                let divisor = args.get(1).map(positive).transpose()?.map_or(1.0, f64::ln);
                if divisor == 0.0 {
                    return Err(Interp::exc(ExcKind::ZeroDivisionError, "division by zero"));
                }
                x.ln() / divisor
            }
        }));
    }
    let x = num(value)?;
    let y = num(arg(args, 1)?)?;
    let result = match name {
        "pow" if x == 0.0 && y < 0.0 => return Err(Interp::exc(ExcKind::ValueError, "math domain error")),
        "pow" => x.powf(y),
        "atan2" => x.atan2(y),
        _ => x.copysign(y),
    };
    checked(result, x.is_finite() && y.is_finite())
}

fn math_dist(args: &[Value]) -> R<Value> {
    let [p, q] = args else {
        return Err(Interp::exc(ExcKind::TypeError, format!("dist expected 2 arguments, got {}", args.len())));
    };
    let point = |value: &Value| match value {
        Value::Tuple(items) => Ok(items.to_vec()),
        Value::List(items) => Ok(items.borrow().clone()),
        _ => unsupported("math.dist of this type"),
    };
    let (p, q) = (point(p)?, point(q)?);
    if p.len() != q.len() {
        return Err(Interp::exc(ExcKind::ValueError, "both points must have the same number of dimensions"));
    }
    let differences = p.iter().zip(&q).map(|(x, y)| Ok((num(x)? - num(y)?).abs())).collect::<R<_>>()?;
    Ok(Value::new_float(super::norm::length(differences)))
}

fn math_gcd(lcm: bool, args: &[Value]) -> R<Value> {
    const fn gcd(mut a: u64, mut b: u64) -> u64 {
        while let Some(remainder) = a.checked_rem(b) {
            (a, b) = (b, remainder);
        }
        a
    }
    let mut acc = u64::from(lcm);
    for arg in args {
        let n = int_arg(arg)?.unsigned_abs();
        let divisor = gcd(acc, n);
        acc = if !lcm {
            divisor
        } else if n == 0 || acc == 0 {
            0
        } else {
            let multiple = acc.checked_div(divisor).and_then(|part| part.checked_mul(n)).ok_or_else(overflow)?;
            if multiple > i64::MAX.cast_unsigned() {
                return Err(overflow());
            }
            multiple
        };
    }
    Ok(Value::Int(i64::try_from(acc).map_err(|_| overflow())?))
}

fn math_combinatorics(name: &str, args: &[Value]) -> R<Value> {
    arity(args, if name == "perm" { 1 } else { 2 }, 2, name)?;
    let n = int_arg(arg(args, 0)?)?;
    let k = match args.get(1) {
        Some(Value::None) if name == "perm" => return math_combinatorics(name, &[Value::Int(n)]),
        Some(v) => int_arg(v)?,
        None => n,
    };
    if n < 0 || k < 0 {
        if args.len() == 1 {
            return math_unary("factorial", &Value::Int(n));
        }
        let message = if n < 0 { "n must be a non-negative integer" } else { "k must be a non-negative integer" };
        return Err(Interp::exc(ExcKind::ValueError, message));
    }
    if k > n {
        return Ok(Value::Int(0));
    }
    let comb = name == "comb";
    let factors = if comb { k.min(n.saturating_sub(k)) } else { k };
    let mut result = 1_i64;
    for i in 0..factors {
        let product = i128::from(result).checked_mul(i128::from(n.saturating_sub(i))).ok_or_else(overflow)?;
        let value =
            if comb { product.checked_div(i128::from(i.saturating_add(1))).ok_or_else(overflow)? } else { product };
        result = i64::try_from(value).map_err(|_| overflow())?;
    }
    Ok(Value::Int(result))
}

fn isclose(args: &[Value], mut kw: Kw) -> R<Value> {
    let mut tolerance =
        |name, default| take_kw(&mut kw, name).map(|v| num(&v)).transpose().map(|v| v.unwrap_or(default));
    let rel = tolerance("rel_tol", 1e-9)?;
    let abs = tolerance("abs_tol", 0.0)?;
    no_kw(&kw, "isclose")?;
    let [a, b] = exact_args(args, "isclose")?;
    let (a, b) = (num(a)?, num(b)?);
    if rel < 0.0 || abs < 0.0 {
        return Err(Interp::exc(ExcKind::ValueError, "tolerances must be non-negative"));
    }
    let diff = (b - a).abs();
    Ok(Value::Bool(
        a.partial_cmp(&b) == Some(Ordering::Equal)
            || (!a.is_infinite()
                && !b.is_infinite()
                && (diff <= (rel * b).abs() || diff <= (rel * a).abs() || diff <= abs)),
    ))
}

const FRACTION_MASK: u64 = 0x000f_ffff_ffff_ffff;

/// Exact sum followed by correctly rounded division, within the supported exponent range.
fn shewchuk_add(partials: &mut smallvec::SmallVec<[f64; 32]>, mut x: f64) -> R<()> {
    if !x.is_finite() {
        return unsupported("non-finite values in exact sum");
    }
    let mut i = 0usize;
    for j in 0..partials.len() {
        let Some(&y_init) = partials.get(j) else { break };
        let (mut a, mut b) = (x, y_init);
        if a.abs() < b.abs() {
            std::mem::swap(&mut a, &mut b);
        }
        let hi = a + b;
        let lo = b - (hi - a);
        if lo != 0.0 {
            if let Some(slot) = partials.get_mut(i) {
                *slot = lo;
            }
            i = i.saturating_add(1);
        }
        x = hi;
    }
    if i < partials.len() {
        if let Some(slot) = partials.get_mut(i) {
            *slot = x;
        }
        partials.truncate(i.saturating_add(1));
    } else {
        partials.push(x);
    }
    Ok(())
}

/// Final rounded sum of non-overlapping Shewchuk partials, matching `CPython`'s `math.fsum`.
fn shewchuk_sum(partials: &[f64]) -> f64 {
    let mut hi = 0.0_f64;
    let mut lo = 0.0_f64;
    let mut n = partials.len();
    if n > 0 {
        n = n.saturating_sub(1);
        hi = partials.get(n).copied().unwrap_or(0.0);
        while n > 0 {
            let x = hi;
            n = n.saturating_sub(1);
            let y = partials.get(n).copied().unwrap_or(0.0);
            hi = x + y;
            let yr = hi - x;
            lo = y - yr;
            if lo != 0.0 {
                break;
            }
        }
        if n > 0
            && let Some(&prev) = partials.get(n.saturating_sub(1))
            && ((lo < 0.0 && prev < 0.0) || (lo > 0.0 && prev > 0.0))
        {
            let y = lo * 2.0;
            let x = hi + y;
            let yr = x - hi;
            if (y - yr).abs() == 0.0 {
                hi = x;
            }
        }
    }
    hi
}

fn exact_ratio_to_f64(values: &[f64], n: u64) -> R<f64> {
    let (mut min_exp, mut max_exp) = (i32::MAX, i32::MIN);
    let mut terms = Vec::with_capacity(values.len());
    for &value in values {
        if !value.is_finite() {
            return unsupported("non-finite values in exact sum");
        }
        if value == 0.0 {
            continue;
        }
        let bits = value.to_bits();
        let exponent = ((bits >> 52) & 0x7ff).cast_signed();
        let exp = i32::try_from(exponent.max(1)).map_err(|_| overflow())?.saturating_sub(1075);
        let fraction = bits & FRACTION_MASK;
        let mantissa = i128::from(if exponent == 0 { fraction } else { fraction | (1 << 52) });
        terms.push((if value.is_sign_negative() { mantissa.wrapping_neg() } else { mantissa }, exp));
        min_exp = min_exp.min(exp);
        max_exp = max_exp.max(exp);
    }
    if terms.is_empty() {
        return Ok(0.0);
    }
    let headroom = usize::BITS.saturating_sub(terms.len().leading_zeros()).cast_signed();
    if max_exp.saturating_sub(min_exp).saturating_add(headroom) > 72 {
        return unsupported("exact sum range");
    }
    let total = terms.into_iter().fold(0_i128, |sum, (m, e)| {
        // The exponent span plus count bounds the signed total to 125 bits.
        sum.wrapping_add(m.wrapping_shl(e.saturating_sub(min_exp).cast_unsigned()))
    });
    if total == 0 {
        return Ok(0.0);
    }
    round_exact_ratio(total, min_exp, u128::from(n))
}

fn round_exact_ratio(total: i128, mut exp: i32, denominator: u128) -> R<f64> {
    let mut numerator = total.unsigned_abs();
    while numerator < (denominator << 56) && numerator.leading_zeros() > 1 {
        numerator <<= 1;
        exp = exp.saturating_sub(1);
    }
    let quotient = numerator.checked_div(denominator).ok_or_else(overflow)?;
    let sticky = !numerator.is_multiple_of(denominator);
    let shift = 75_i32.saturating_sub(quotient.leading_zeros().cast_signed());
    let mut mantissa = if shift > 0 {
        let half = 1_u128.wrapping_shl(shift.saturating_sub(1).cast_unsigned());
        let rem = quotient & half.wrapping_shl(1).wrapping_sub(1);
        let truncated = quotient.wrapping_shr(shift.cast_unsigned());
        truncated.saturating_add(u128::from(rem > half || (rem == half && (sticky || truncated & 1 == 1))))
    } else if sticky {
        return unsupported("exact division precision");
    } else {
        quotient.wrapping_shl(shift.unsigned_abs())
    };
    let mut biased = exp.saturating_add(shift).saturating_add(1075);
    if mantissa == 1 << 53 {
        mantissa >>= 1;
        biased = biased.saturating_add(1);
    }
    if !(1..=2046).contains(&biased) {
        return unsupported("exact result outside the normal range");
    }
    let exponent = u64::try_from(biased).map_err(|_| overflow())? << 52;
    let fraction = u64::try_from(mantissa).map_err(|_| overflow())? & FRACTION_MASK;
    Ok(f64::from_bits((u64::from(total < 0) << 63) | exponent | fraction))
}

// ------------------------------------------------------------------ statistics

fn statistics_function(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    if name == "quantiles" {
        return quantiles(interp, args, kw.clone());
    }
    no_kw(kw, name)?;
    let [items] = exact_args(args, name)?;
    let data = interp.collect_values(items)?;
    match name {
        "mean" | "fmean" => statistics_mean(name, &data),
        "median" | "median_low" | "median_high" => {
            if data.is_empty() {
                return Err(Interp::exc(ExcKind::StatisticsError, "no median for empty data"));
            }
            let sorted = super::builtins::sort_values(interp, data, None, false, false)?;
            let (left, right) =
                sorted.split_at_checked(sorted.len() / 2).ok_or_else(|| Ex::Unsupported("median index".into()))?;
            let upper = arg(right, 0)?;
            if !sorted.len().is_multiple_of(2) || name == "median_high" {
                return Ok(upper.clone());
            }
            let lower = left.last().ok_or_else(|| Ex::Unsupported("median index".into()))?;
            if name == "median_low" {
                return Ok(lower.clone());
            }
            let sum = interp.binop(BinOp::Add, lower.clone(), upper.clone())?;
            interp.binop(BinOp::Div, sum, Value::Int(2))
        }
        "mode" | "multimode" => {
            let mut counts = indexmap::IndexMap::<Key, usize, Hasher64>::default();
            for value in data {
                let count = counts.entry(Interp::key(value)?).or_default();
                *count = count.saturating_add(1);
            }
            let best = counts.values().copied().max().unwrap_or_default();
            let mut winners = counts.into_iter().filter_map(|(key, count)| (count == best).then_some(key.0));
            if name == "multimode" {
                return Ok(Value::list(winners.collect()));
            }
            winners.next().ok_or_else(|| Interp::exc(ExcKind::StatisticsError, "no mode for empty data"))
        }
        _ => unsupported(format!("statistics.{name}")),
    }
}

/// `statistics.quantiles(data, *, n=4, method='exclusive')`.
fn quantiles(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let (parts, method) = (take_kw(&mut kw, "n"), take_kw(&mut kw, "method"));
    no_kw(&kw, "quantiles")?;
    let [items] = exact_args(args, "quantiles")?;
    let Value::Int(parts) = parts.unwrap_or(Value::Int(4)) else { return unsupported("quantiles() in other parts") };
    if parts < 1 {
        return Err(Interp::exc(ExcKind::StatisticsError, "n must be at least 1"));
    }
    let data = interp.collect_values(items)?;
    let data = super::builtins::sort_values(interp, data, None, false, false)?;
    let count = i64::try_from(data.len()).map_err(|_| overflow())?;
    if let [only] = data.as_slice() {
        return Ok(Value::list((1..parts).map(|_| only.clone()).collect()));
    }
    if data.is_empty() {
        return Err(Interp::exc(ExcKind::StatisticsError, "must have at least one data point"));
    }
    let inclusive = match &method {
        None => false,
        Some(Value::Str(method)) if &**method == "exclusive" => false,
        Some(Value::Str(method)) if &**method == "inclusive" => true,
        _ => return unsupported("another method of quantiles()"),
    };
    let last = count.saturating_sub(1);
    let span = if inclusive { last } else { count.saturating_add(1) };
    let mut cuts = Vec::new();
    for i in 1..parts {
        let place = i.checked_mul(span).ok_or_else(overflow)?;
        let found = place.checked_div(parts).ok_or_else(overflow)?;
        let upper = if inclusive { found.saturating_add(1) } else { found.clamp(1, last) };
        let lower = upper.saturating_sub(1);
        let delta = lower.saturating_add(i64::from(!inclusive)).checked_mul(parts).and_then(|at| place.checked_sub(at));
        let delta = delta.ok_or_else(overflow)?;
        let item = |at: i64| usize::try_from(at).ok().and_then(|at| data.get(at)).cloned().ok_or_else(overflow);
        let rest = parts.checked_sub(delta).ok_or_else(overflow)?;
        let first = interp.binop(BinOp::Mul, item(lower)?, Value::Int(rest))?;
        let second = interp.binop(BinOp::Mul, item(upper)?, Value::Int(delta))?;
        let sum = interp.binop(BinOp::Add, first, second)?;
        cuts.push(interp.binop(BinOp::Div, sum, Value::Int(parts))?);
    }
    Ok(Value::list(cuts))
}

fn statistics_mean(name: &str, data: &[Value]) -> R<Value> {
    let n = u64::try_from(data.len()).map_err(|_| overflow())?;
    if n == 0 {
        return Err(Interp::exc(ExcKind::StatisticsError, format!("{name} requires at least one data point")));
    }
    if name == "mean"
        && let Some(total) = data.iter().try_fold(0_i128, |total, v| match v {
            Value::Int(i) => total.checked_add(i128::from(*i)),
            _ => None,
        })
    {
        if total.checked_rem(i128::from(n)) == Some(0) {
            let quotient = total.checked_div(i128::from(n)).ok_or_else(overflow)?;
            if quotient == i128::from(i64::MIN) {
                return Err(overflow());
            }
            return Ok(Value::Int(i64::try_from(quotient).map_err(|_| overflow())?));
        }
        if total.unsigned_abs() > 1 << 53 {
            return unsupported("large integer mean");
        }
        let (total, n): (f64, f64) = (total.as_(), n.as_());
        return Ok(Value::Float(total / n));
    }
    let floats = data
        .iter()
        .map(|v| match v {
            Value::Int(i) if i.unsigned_abs() <= 1 << 53 => Ok(i.as_()),
            Value::Float(f) => Ok(*f),
            _ => unsupported("statistics on this data type"),
        })
        .collect::<R<Vec<_>>>()?;
    if name == "fmean" {
        let count: f64 = n.as_();
        return Ok(Value::new_float(exact_ratio_to_f64(&floats, 1)? / count));
    }
    exact_ratio_to_f64(&floats, n).map(Value::new_float)
}

// ------------------------------------------------------------------ itertools

const MAX_EAGER: usize = 5_000_000;

fn itertools_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let items = match name {
        "count" => {
            let start = positional_or_keyword(&args, 0, &mut kw, "start").unwrap_or(Value::Int(0));
            let step = positional_or_keyword(&args, 1, &mut kw, "step").unwrap_or(Value::Int(1));
            no_kw(&kw, name)?;
            let (Value::Int(start), Value::Int(step)) = (start, step) else { return unsupported("non-integer count") };
            return Ok(Interp::make_iter(Iter::Count(start, step)));
        }
        "islice" => return islice(interp, &args, &kw),
        "chain" => {
            no_kw(&kw, name)?;
            return Ok(Interp::make_iter(Iter::Chain(args, 0)));
        }
        "repeat" => {
            let times = positional_or_keyword(&args, 1, &mut kw, "times");
            no_kw(&kw, name)?;
            let Some(times) = times else { return unsupported("infinite repeat") };
            let n = usize::try_from(expect_int(&times, "times")?.max(0)).map_err(|_| overflow())?;
            if n > MAX_EAGER {
                return unsupported("huge repeat");
            }
            vec![arg(&args, 0)?.clone(); n]
        }
        "product" => product(interp, &args, kw)?,
        "permutations" | "combinations" | "combinations_with_replacement" => combinations(interp, name, &args, kw)?,
        "groupby" | "accumulate" => keyed_iterable(interp, name, &args, kw)?,
        "zip_longest" => {
            let fill = take_kw(&mut kw, "fillvalue").unwrap_or(Value::None);
            no_kw(&kw, name)?;
            let lists = args.iter().map(|arg| interp.collect_values(arg)).collect::<R<Vec<_>>>()?;
            let longest = lists.iter().map(Vec::len).max().unwrap_or_default();
            (0..longest)
                .map(|i| Value::tuple(lists.iter().map(|list| list.get(i).unwrap_or(&fill).clone()).collect()))
                .collect()
        }
        "pairwise" => {
            no_kw(&kw, name)?;
            let [items] = exact_args(&args, name)?;
            interp.collect_values(items)?.windows(2).map(|w| Value::tuple(w.to_vec())).collect()
        }
        "batched" | "compress" | "starmap" | "takewhile" | "dropwhile" => itertools_binary(interp, name, &args, kw)?,
        _ => return unsupported(format!("itertools.{name}")),
    };
    Ok(Interp::make_iter(Iter::Values(items.into_iter(), function_name("itertools", name).map_or("", |name| name))))
}

fn islice(interp: &mut Interp, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, "islice")?;
    arity(args, 2, 4, "islice")?;
    let index = |index, default| {
        let Some(value) = args.get(index).filter(|v| non_none(v)) else { return Ok(default) };
        let i = expect_int(value, "islice index")?;
        if i < 0 {
            return Err(Interp::exc_inexact(
                ExcKind::ValueError,
                "Indices for islice() must be None or an integer: 0 <= x <= sys.maxsize.",
            ));
        }
        Ok(i)
    };
    let (start, stop, stride) =
        if args.len() == 2 { (0, index(1, -1)?, 1) } else { (index(1, 0)?, index(2, -1)?, index(3, 1)?) };
    if stride == 0 {
        return Err(Interp::exc_inexact(ExcKind::ValueError, "Step for islice() must be a positive integer or None."));
    }
    let iter = interp.iter_value(arg(args, 0)?)?;
    Ok(Interp::make_iter(Iter::Islice(iter, 0, start, stop, stride)))
}

fn product(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Vec<Value>> {
    let repeat = take_kw(&mut kw, "repeat").map(|v| expect_int(&v, "repeat")).transpose()?.unwrap_or(1);
    no_kw(&kw, "product")?;
    let pools = args.iter().map(|arg| interp.collect_values(arg)).collect::<R<Vec<_>>>()?;
    let mut result = vec![Vec::new()];
    if !pools.is_empty() {
        for _ in 0..repeat {
            for pool in &pools {
                let size = result.len().saturating_mul(pool.len());
                if size > MAX_EAGER {
                    return unsupported("huge product");
                }
                if size == 0 {
                    return Ok(Vec::new());
                }
                let mut next = Vec::with_capacity(size);
                for prefix in &result {
                    for item in pool {
                        let mut tuple = prefix.clone();
                        tuple.push(item.clone());
                        next.push(tuple);
                    }
                }
                result = next;
            }
        }
    }
    Ok(result.into_iter().map(Value::tuple).collect())
}

// Walk the same lexicographic search tree as the recursive algorithm, with an explicit stack.
fn combinations(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Vec<Value>> {
    let width = positional_or_keyword(args, 1, &mut kw, "r").filter(non_none);
    no_kw(&kw, name)?;
    let (permutations, replacement) = (name == "permutations", name == "combinations_with_replacement");
    let length = |value: &Value| {
        let r = expect_int(value, "r")?;
        usize::try_from(r).map_err(|_| Interp::exc_inexact(ExcKind::ValueError, "r must be non-negative"))
    };
    // Only for permutations do the items come before `r`.
    let (pool, r) = if permutations {
        let pool = interp.collect_values(arg(args, 0)?)?;
        let r = match &width {
            None => pool.len(),
            Some(value @ (Value::Int(_) | Value::Bool(_) | Value::BigInt(_))) => length(value)?,
            Some(_) => return Err(Interp::exc_inexact(ExcKind::TypeError, "Expected int as r")),
        };
        (pool, r)
    } else {
        let r = length(width.as_ref().unwrap_or(&Value::None))?;
        (interp.collect_values(arg(args, 0)?)?, r)
    };
    let n = pool.len();
    if !replacement && r > n || n == 0 && r > 0 {
        return Ok(Vec::new());
    }
    if r > MAX_EAGER {
        return unsupported("huge combinatorics");
    }
    let mut used = if permutations { vec![false; n] } else { Vec::new() };
    let (mut out, mut indices, mut start) = (Vec::new(), Vec::<usize>::new(), 0);
    loop {
        if indices.len() == r {
            if out.len() == MAX_EAGER {
                return unsupported("huge combinatorics");
            }
            let tuple = indices.iter().map(|&index| arg(&pool, index).cloned()).collect::<R<Vec<_>>>()?;
            out.push(Value::tuple(tuple));
        } else {
            let end = if permutations || replacement {
                n
            } else {
                n.saturating_sub(r.saturating_sub(indices.len()).saturating_sub(1))
            };
            if let Some(i) = (start..end).find(|&i| used.get(i) != Some(&true)) {
                indices.push(i);
                start = used.get_mut(i).map_or_else(
                    || if replacement { i } else { i.saturating_add(1) },
                    |taken| {
                        *taken = true;
                        0
                    },
                );
                continue;
            }
        }
        let Some(i) = indices.pop() else { return Ok(out) };
        if let Some(taken) = used.get_mut(i) {
            *taken = false;
        }
        start = i.saturating_add(1);
    }
}

fn keyed_iterable(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Vec<Value>> {
    let groupby = name == "groupby";
    let function = positional_or_keyword(args, 1, &mut kw, if groupby { "key" } else { "func" }).filter(non_none);
    let initial = if groupby { None } else { take_kw(&mut kw, "initial").filter(non_none) };
    no_kw(&kw, name)?;
    let items = interp.collect_values(arg(args, 0)?)?;
    if groupby {
        let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
        for item in items {
            let key = match &function {
                Some(f) => interp.call(f.clone(), vec![item.clone()], Vec::new())?,
                None => item.clone(),
            };
            if let Some((last, values)) = groups.last_mut()
                && interp.compare(CmpOp::Eq, last, &key)?
            {
                values.push(item);
            } else {
                groups.push((key, vec![item]));
            }
        }
        return Ok(groups
            .into_iter()
            .map(|(key, group)| {
                Value::tuple(vec![key, Interp::make_iter(Iter::Values(group.into_iter(), "itertools._grouper"))])
            })
            .collect());
    }
    let mut out: Vec<Value> = initial.into_iter().collect();
    for item in items {
        let next = match (out.last(), &function) {
            (None, _) => item,
            (Some(last), Some(f)) => interp.call(f.clone(), vec![last.clone(), item], Vec::new())?,
            (Some(last), None) => interp.binop(BinOp::Add, last.clone(), item)?,
        };
        out.push(next);
    }
    Ok(out)
}

fn itertools_binary(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Vec<Value>> {
    let strict = name == "batched" && take_kw(&mut kw, "strict").is_some_and(|v| v.truthy());
    no_kw(&kw, name)?;
    let [first, second] = exact_args(args, name)?;
    match name {
        "batched" => {
            let n = expect_int(second, "n")?;
            if n < 1 {
                return Err(Interp::exc(ExcKind::ValueError, "n must be at least one"));
            }
            let n = u32::try_from(n).ok().and_then(|n| usize::try_from(n).ok()).ok_or_else(overflow)?;
            let items = interp.collect_values(first)?;
            if strict && !items.len().is_multiple_of(n) {
                return unsupported("batched strict error");
            }
            Ok(items.chunks(n).map(|chunk| Value::tuple(chunk.to_vec())).collect())
        }
        "compress" => {
            let mut out = Vec::new();
            for (value, selector) in interp.collect_values(first)?.into_iter().zip(interp.collect_values(second)?) {
                if interp.truthy(&selector)? {
                    out.push(value);
                }
            }
            Ok(out)
        }
        "starmap" => interp
            .collect_values(second)?
            .into_iter()
            .map(|item| {
                let args = interp.collect_values(&item)?;
                interp.call(first.clone(), args, Vec::new())
            })
            .collect(),
        _ => {
            let take = name == "takewhile";
            let mut out = Vec::new();
            for item in interp.collect_values(second)? {
                let matched = if take || out.is_empty() {
                    let result = interp.call(first.clone(), vec![item.clone()], Vec::new())?;
                    interp.truthy(&result)?
                } else {
                    false
                };
                if matched != take {
                    if take {
                        break;
                    }
                    continue;
                }
                out.push(item);
            }
            Ok(out)
        }
    }
}

fn functools_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "reduce" => {
            no_kw(&kw, name)?;
            arity(&args, 2, 3, name)?;
            let func = arg(&args, 0)?;
            let source = arg(&args, 1)?;
            let iter = interp.iter_value(source).map_err(|error| {
                super::strings::not_iterable_as(error, source, "reduce() arg 2 must support iteration")
            })?;
            let mut acc = if let Some(initial) = args.get(2) {
                initial.clone()
            } else {
                interp.next(&iter)?.ok_or_else(|| {
                    Interp::exc(ExcKind::TypeError, "reduce() of empty iterable with no initial value")
                })?
            };
            while let Some(value) = interp.next(&iter)? {
                acc = interp.call(func.clone(), vec![acc, value], Vec::new())?;
            }
            Ok(acc)
        }
        "partial" => {
            let mut args = args.into_iter();
            let func = args.next().ok_or_else(|| Interp::exc_inexact(ExcKind::TypeError, "partial() missing func"))?;
            if !super::builtins::callable(&func) {
                return Err(Interp::type_error("the first argument must be callable"));
            }
            Ok(Value::Obj(Rc::new(Obj::Partial(func, args.collect(), kw))))
        }
        "cache" | "lru_cache" => {
            let bound = name == "lru_cache";
            let config = take_kw(&mut kw, "maxsize").or_else(|| args.into_iter().next());
            if take_kw(&mut kw, "typed").is_some_and(|t| t.truthy()) {
                return unsupported("lru_cache(typed=True)");
            }
            no_kw(&kw, name)?;
            let maxsize = match config {
                Some(f @ (Value::Func(_) | Value::Bound(_) | Value::Builtin(_)))
                    if !matches!(f, Value::Builtin(&"functools.lru_cache" | &"functools.cache")) =>
                {
                    return Ok(cached(f, bound.then_some(128)));
                }
                Some(Value::None) if bound => return Ok(Value::Builtin(&"functools.cache")),
                Some(Value::Int(n)) if bound => n.max(0),
                None if bound => 128,
                _ => return unsupported("lru_cache configuration"),
            };
            Ok(Value::Obj(Rc::new(Obj::Partial(
                Value::Builtin(&"functools._lru_bounded"),
                vec![Value::Int(maxsize)],
                Vec::new(),
            ))))
        }
        "_lru_bounded" => {
            let Ok([Value::Int(n), f]) = <[Value; 2]>::try_from(args) else {
                return unsupported("lru_cache arguments");
            };
            Ok(cached(f, Some(usize::try_from(n).map_err(|_| overflow())?)))
        }
        "wraps" => {
            no_kw(&kw, name)?;
            arity(&args, 1, 1, name)?;
            let Ok([func]) = <[Value; 1]>::try_from(args) else { return unsupported("wraps arguments") };
            Ok(Value::Obj(Rc::new(Obj::Wraps(func))))
        }
        _ => unsupported(format!("functools.{name}")),
    }
}

fn cached(func: Value, maxsize: Option<usize>) -> Value {
    Value::Obj(Rc::new(Obj::Cached(func, RefCell::default(), maxsize)))
}

fn operator_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match name {
        "itemgetter" => Ok(Value::Obj(Rc::new(Obj::ItemGetter(args)))),
        "attrgetter" => {
            let [value] = args.as_slice() else { return unsupported("attrgetter with several names") };
            let Value::Str(s) = value else {
                return Err(Interp::exc(ExcKind::TypeError, "attribute name must be a string"));
            };
            Ok(Value::Obj(Rc::new(Obj::AttrGetter(s.clone()))))
        }
        "not_" | "truth" => {
            let [value] = exact_args(&args, name)?;
            Ok(Value::Bool(interp.truthy(value)? ^ (name == "not_")))
        }
        _ => {
            arity(&args, 2, 2, name)?;
            let Ok([a, b]) = <[Value; 2]>::try_from(args) else { return unsupported("operator arguments") };
            let op = match name {
                "concat" => match &a {
                    _ if matches!(b, Value::Instance(_)) => return unsupported("concat of this object"),
                    Value::Str(_) | Value::Bytes(_) | Value::List(_) | Value::Tuple(_) => BinOp::Add,
                    Value::Instance(_) | Value::Obj(_) => return unsupported("concat of this object"),
                    _ => {
                        let message = format!("'{}' object can't be concatenated", a.type_name());
                        return Err(Interp::type_error(message));
                    }
                },
                "add" => BinOp::Add,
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
                "contains" => return interp.contains(&a, &b).map(Value::Bool),
                _ => {
                    let op = match name {
                        "eq" => CmpOp::Eq,
                        "ne" => CmpOp::Ne,
                        "lt" => CmpOp::Lt,
                        "le" => CmpOp::Le,
                        "gt" => CmpOp::Gt,
                        "ge" => CmpOp::Ge,
                        _ => return unsupported(format!("operator.{name}")),
                    };
                    return interp.compare(op, &a, &b).map(Value::Bool);
                }
            };
            interp.binop(op, a, b)
        }
    }
}

fn textwrap_function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    let is_space = |line: &str| line.chars().all(super::builtins::py_isspace);
    match name {
        "dedent" => {
            no_kw(&kw, name)?;
            let [value] = exact_args(args, name)?;
            let Value::Str(text) = value else {
                // These have a method `split` too.
                if matches!(value, Value::Type(TypeKind::Str))
                    || matches!(value, Value::Obj(object) if matches!(**object, Obj::Pattern(_)))
                {
                    return unsupported("dedent of no string");
                }
                return Err(Interp::exc(
                    ExcKind::TypeError,
                    format!("expected str object, not '{}'", value.short_type_name()),
                ));
            };
            let lines = text.split('\n');
            let nonblank = lines.clone().filter(|line| !is_space(line));
            let first = nonblank.clone().min().unwrap_or_default();
            let last = nonblank.max().unwrap_or_default();
            let margin =
                first.bytes().zip(last.bytes()).take_while(|&(a, b)| a == b && matches!(a, b' ' | b'\t')).count();
            let mut out = String::with_capacity(text.len());
            for (i, line) in lines.enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                if !is_space(line) {
                    out.push_str(line.get(margin..).unwrap_or_default());
                }
            }
            Ok(Value::string(out))
        }
        "indent" => {
            let predicate = positional_or_keyword(args, 2, &mut kw, "predicate").filter(non_none);
            no_kw(&kw, name)?;
            arity(args, 2, 3, name)?;
            let [Value::Str(text), Value::Str(prefix), ..] = args else { return unsupported("indent arguments") };
            let mut out = String::with_capacity(text.len());
            for line in super::strings::splitlines(text, true) {
                let Value::Str(l) = &line else { return unsupported("indent split result") };
                let add = if let Some(f) = &predicate {
                    let result = interp.call(f.clone(), vec![line.clone()], Vec::new())?;
                    interp.truthy(&result)?
                } else {
                    l.is_empty() || !is_space(l)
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

/// Whether a copy of this value is the value itself.
fn atomic(value: &Value) -> bool {
    match value {
        Value::Iter(_) | Value::Instance(_) | Value::Exc(_) | Value::Module(_) | Value::Method(_) | Value::Bound(_) => {
            super::enums::is_member(value)
        }
        Value::Obj(object) => matches!(&**object, Obj::Path(_) | Obj::Pattern(_)),
        _ => true,
    }
}

fn shallow_copy(v: &Value) -> R<Value> {
    Ok(match v {
        Value::List(l) => Value::list(l.borrow().clone()),
        Value::Dict(d) => {
            let d = d.borrow();
            Value::Dict(Rc::new(RefCell::new(Dict { map: d.map.clone(), kind: d.kind.clone() })))
        }
        Value::Set(s) => Value::set(s.borrow().clone()),
        Value::Tuple(items) if let Some((_, fields)) = items.labels() => fields.copied(items, items.to_vec())?,
        _ if let Some(deque) = super::deque::deque(v) => super::deque::wrap(deque.borrow().clone()),
        _ if let Some(bytes) = super::bytearray::of(v) => super::bytearray::wrap(bytes.borrow().clone()),
        _ if let Some(time) = super::datetime::of(v) => super::datetime::copied(time, false)?,
        Value::Obj(object) if let Obj::Path(path) = &**object => Value::Obj(Rc::new(Obj::Path(path.clone()))),
        _ if atomic(v) => v.clone(),
        _ => return unsupported("copying this object"),
    })
}

fn deep_copy(v: &Value, memo: &mut HashMap<*const (), Value>, depth: usize) -> R<Value> {
    if depth > 500 {
        return unsupported("deep copy depth");
    }
    let id = match v {
        Value::List(l) => Rc::as_ptr(l).cast(),
        Value::Dict(d) => Rc::as_ptr(d).cast(),
        Value::Set(s) => Rc::as_ptr(s).cast(),
        Value::Tuple(t) => Shared::as_ptr(t).cast(),
        Value::Obj(o) if matches!(&**o, Obj::Deque(_) | Obj::ByteArray(_) | Obj::Time(_)) => Rc::as_ptr(o).cast(),
        _ if atomic(v) => return Ok(v.clone()),
        _ => return unsupported("deep-copying this object"),
    };
    if let Some(done) = memo.get(&id) {
        return Ok(done.clone());
    }
    let depth = depth.saturating_add(1);
    let result = match v {
        Value::List(source) => {
            let target = Rc::new(RefCell::new(Vec::new()));
            let out = Value::List(target.clone());
            memo.insert(id, out.clone());
            *target.borrow_mut() = source.borrow().iter().map(|item| deep_copy(item, memo, depth)).collect::<R<_>>()?;
            return Ok(out);
        }
        _ if let Some(source) = super::deque::deque(v) => {
            let source = source.borrow();
            let out = super::deque::wrap(super::deque::Deque::empty(source.maxlen));
            memo.insert(id, out.clone());
            let items = source.items.iter().map(|item| deep_copy(item, memo, depth)).collect::<R<_>>()?;
            if let Some(target) = super::deque::deque(&out) {
                target.borrow_mut().items = items;
            }
            return Ok(out);
        }
        Value::Dict(source) => {
            let source = source.borrow();
            let target = Rc::new(RefCell::new(Dict { map: Map::default(), kind: source.kind.clone() }));
            let out = Value::Dict(target.clone());
            memo.insert(id, out.clone());
            target.borrow_mut().map = source
                .map
                .iter()
                .map(|(k, item)| Ok((Key(deep_copy(&k.0, memo, depth)?), deep_copy(item, memo, depth)?)))
                .collect::<R<_>>()?;
            return Ok(out);
        }
        Value::Set(s) => {
            Value::set(s.borrow().iter().map(|k| deep_copy(&k.0, memo, depth).map(Key)).collect::<R<KeySet>>()?)
        }
        Value::Tuple(t) => {
            let mut changed = false;
            let items = t
                .iter()
                .map(|item| {
                    let copy = deep_copy(item, memo, depth)?;
                    changed |= !copy.is(item);
                    Ok(copy)
                })
                .collect::<R<Vec<_>>>()?;
            match t.labels() {
                Some((_, fields)) => fields.copied(t, items)?,
                None if changed => Value::tuple(items),
                None => v.clone(),
            }
        }
        _ if let Some(time) = super::datetime::of(v) => super::datetime::copied(time, true)?,
        _ if let Some(bytes) = super::bytearray::of(v) => super::bytearray::wrap(bytes.borrow().clone()),
        _ => return Ok(v.clone()),
    };
    memo.insert(id, result.clone());
    Ok(result)
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64_function(name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    let [value] = exact_args(args, name)?;
    let value = &super::bytearray::frozen(value);
    let decode = name.ends_with("decode");
    let alphabet = if name.starts_with("urlsafe") { B64_URL } else { B64 };
    let data = match value {
        Value::Bytes(bytes) => &**bytes,
        Value::Str(s) if decode && s.is_ascii() => s.as_bytes(),
        Value::Str(_) if decode => {
            return Err(Interp::exc(ExcKind::ValueError, "string argument should contain only ASCII characters"));
        }
        other => {
            let wanted = if decode {
                "argument should be a bytes-like object or ASCII string"
            } else {
                "a bytes-like object is required"
            };
            let given = if decode { other.short_type_name() } else { other.type_name() };
            return Err(Interp::type_error(format!("{wanted}, not '{given}'")));
        }
    };
    let bytes = if decode {
        decode_base64(data, name.starts_with("urlsafe"))?
    } else if name == "b16encode" {
        encode_hex(data, true).into_bytes()
    } else {
        encode_base64(data, alphabet)?
    };
    Ok(Value::Bytes(Shared::from(bytes)))
}

fn encode_base64(data: &[u8], alphabet: &[u8; 64]) -> R<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len().div_ceil(3).saturating_mul(4));
    for chunk in data.chunks(3) {
        let a = chunk.first().copied().unwrap_or_default();
        let b = chunk.get(1).copied().unwrap_or_default();
        let c = chunk.get(2).copied().unwrap_or_default();
        let indices = [a >> 2, (a & 3) << 4 | b >> 4, (b & 15) << 2 | c >> 6, c & 63];
        for (i, index) in indices.into_iter().enumerate() {
            let encoded = if i > chunk.len() {
                b'='
            } else {
                *alphabet.get(usize::from(index)).ok_or_else(|| Ex::Unsupported("base64 index".into()))?
            };
            out.push(encoded);
        }
    }
    Ok(out)
}

const B64_DECODE: [u8; 256] = [
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 0..16
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 16..32
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 62, 65, 65, 65, 63, // 32..48 (+, /)
    52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 65, 65, 65, 64, 65, 65, // 48..64 (0-9, =)
    65, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, // 64..80 (A-O)
    15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 65, 65, 65, 65, 65, // 80..96 (P-Z)
    65, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, // 96..112 (a-o)
    41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 65, 65, 65, 65, 65, // 112..128 (p-z)
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 128..144
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 144..160
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 160..176
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 176..192
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 192..208
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 208..224
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 224..240
    65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, 65, // 240..256
];

fn decode_base64(data: &[u8], urlsafe: bool) -> R<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len().saturating_div(4).saturating_mul(3));
    if !urlsafe {
        let mut at = 0usize;
        while let Some(&[b0, b1, b2, b3]) = data.get(at..at.saturating_add(4)).and_then(|s| s.first_chunk::<4>()) {
            let v0 = B64_DECODE.get(usize::from(b0)).copied().unwrap_or(65);
            let v1 = B64_DECODE.get(usize::from(b1)).copied().unwrap_or(65);
            let v2 = B64_DECODE.get(usize::from(b2)).copied().unwrap_or(65);
            let v3 = B64_DECODE.get(usize::from(b3)).copied().unwrap_or(65);
            if (v0 | v1 | v2 | v3) >= 64 {
                break;
            }
            let word = (u32::from(v0) << 18) | (u32::from(v1) << 12) | (u32::from(v2) << 6) | u32::from(v3);
            let [_, x, y, z] = word.to_be_bytes();
            out.extend_from_slice(&[x, y, z]);
            at = at.saturating_add(4);
        }
        return decode_base64_tail(data, at, urlsafe, out);
    }
    decode_base64_tail(data, 0, urlsafe, out)
}

fn decode_base64_tail(data: &[u8], mut at: usize, urlsafe: bool, mut out: Vec<u8>) -> R<Vec<u8>> {
    let (mut bits, mut count, mut pad) = (0_u32, 0_u8, 0_u8);
    while let Some(&byte) = data.get(at) {
        let val = if urlsafe {
            match byte {
                b'=' => {
                    pad = pad.saturating_add(1);
                    at = at.saturating_add(1);
                    continue;
                }
                b'+' | b'/' => return unsupported("non-URL-safe Base64 alphabet"),
                b'-' => 62,
                b'_' => 63,
                _ => {
                    let code = B64_DECODE.get(usize::from(byte)).copied().unwrap_or(65);
                    if code < 64 {
                        code
                    } else {
                        at = at.saturating_add(1);
                        continue;
                    }
                }
            }
        } else {
            match B64_DECODE.get(usize::from(byte)).copied().unwrap_or(65) {
                code @ 0..64 => code,
                64 => {
                    pad = pad.saturating_add(1);
                    at = at.saturating_add(1);
                    continue;
                }
                _ => {
                    at = at.saturating_add(1);
                    continue;
                }
            }
        };
        if pad > 0 {
            return unsupported("base64 data after padding");
        }
        bits = bits.wrapping_shl(6) | u32::from(val);
        count = count.saturating_add(1);
        if count == 4 {
            let [_, x, y, z] = bits.to_be_bytes();
            out.extend_from_slice(&[x, y, z]);
            (bits, count) = (0, 0);
        }
        at = at.saturating_add(1);
    }
    match count {
        0 => {}
        2 if pad >= 2 => {
            let [_, _, _, byte] = (bits >> 4).to_be_bytes();
            out.push(byte);
        }
        3 if pad >= 1 => {
            let [_, _, x, y] = (bits >> 2).to_be_bytes();
            out.extend_from_slice(&[x, y]);
        }
        _ => return unsupported("invalid base64 padding"),
    }
    Ok(out)
}

fn encode_hex(bytes: &[u8], uppercase: bool) -> String {
    super::strings::encode_hex(bytes, uppercase)
}

fn hashlib_function(name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if name == "file_digest" {
        let [Value::Obj(file), digest] = args.as_slice() else { return unsupported("file_digest arguments") };
        no_kw(&kw, name)?;
        let name = match digest {
            Value::Str(name) => name,
            Value::Builtin(name) => {
                return match name.strip_prefix("hashlib.") {
                    Some(name) if name != "new" => hashlib_function(name, vec![super::fs::read_bytes(file)?], kw),
                    _ => unsupported("file_digest arguments"),
                };
            }
            _ => return unsupported("file_digest arguments"),
        };
        if !matches!(&**name, "md5" | "sha1" | "sha256" | "sha512") {
            return unsupported(format!("hash algorithm {name}"));
        }
        return hashlib_function(name, vec![super::fs::read_bytes(file)?], kw);
    }
    take_kw(&mut kw, "usedforsecurity");
    let mut args = args.into_iter();
    let lower;
    let algorithm = if name == "new" {
        let value = args.next().ok_or_else(|| Interp::exc_inexact(ExcKind::TypeError, "new() missing name"))?;
        let Value::Str(s) = value else { return unsupported("hashlib.new name") };
        lower = s.to_ascii_lowercase();
        &lower
    } else {
        name
    };
    let data = args.next().or_else(|| take_kw(&mut kw, "data")).or_else(|| take_kw(&mut kw, "string"));
    no_kw(&kw, name)?;
    let mut state = match algorithm {
        "md5" => HashState::Md5(md5::Md5::new()),
        "sha1" => HashState::Sha1(sha1::Sha1::new()),
        "sha256" => HashState::Sha256(sha2::Sha256::new()),
        "sha512" => HashState::Sha512(sha2::Sha512::new()),
        _ => return unsupported(format!("hash algorithm {algorithm}")),
    };
    if let Some(data) = data {
        hash_update(&mut state, &data)?;
    }
    Ok(Value::Obj(Rc::new(Obj::Hash(RefCell::new(state)))))
}

fn hash_update(state: &mut HashState, data: &Value) -> R<()> {
    let bytes = match &super::bytearray::frozen(data) {
        Value::Bytes(b) => b.clone(),
        Value::Str(_) => return Err(Interp::exc(ExcKind::TypeError, "Strings must be encoded before hashing")),
        other => {
            return Err(match other {
                Value::Instance(_) => Ex::Unsupported("hashing an instance".into()),
                _ => Interp::type_error("object supporting the buffer API required"),
            });
        }
    };
    match state {
        HashState::Md5(h) => h.update(&*bytes),
        HashState::Sha1(h) => h.update(&*bytes),
        HashState::Sha256(h) => h.update(&*bytes),
        HashState::Sha512(h) => h.update(&*bytes),
    }
    Ok(())
}

fn hash_method(h: &RefCell<HashState>, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match name {
        "update" => {
            let [data] = exact_args(args, name)?;
            hash_update(&mut h.borrow_mut(), data)?;
            Ok(Value::None)
        }
        "digest" | "hexdigest" => {
            let result = |bytes: &[u8]| {
                if name == "digest" {
                    Value::Bytes(Shared::from(bytes))
                } else {
                    Value::string(encode_hex(bytes, false))
                }
            };
            Ok(match h.borrow().clone() {
                HashState::Md5(h) => result(&h.finalize()),
                HashState::Sha1(h) => result(&h.finalize()),
                HashState::Sha256(h) => result(&h.finalize()),
                HashState::Sha512(h) => result(&h.finalize()),
            })
        }
        "copy" => Ok(Value::Obj(Rc::new(Obj::Hash(RefCell::new(h.borrow().clone()))))),
        _ => unsupported(format!("hash method {name}")),
    }
}
