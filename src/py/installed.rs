//! What the reference interpreter could import: which modules it finds nowhere, and which name it
//! proposes instead when it says so.

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// `sys.stdlib_module_names`, without private ones. Where one of these is missing, the message is
/// another one.
#[rustfmt::skip]
pub const STANDARD: &[&str] = &[
    "abc", "annotationlib", "antigravity", "argparse", "array", "ast", "asyncio", "atexit",
    "base64", "bdb", "binascii", "bisect", "builtins", "bz2", "cProfile", "calendar", "cmath",
    "cmd", "code", "codecs", "codeop", "collections", "colorsys", "compileall", "compression",
    "concurrent", "configparser", "contextlib", "contextvars", "copy", "copyreg", "csv", "ctypes",
    "curses", "dataclasses", "datetime", "dbm", "decimal", "difflib", "dis", "doctest", "email",
    "encodings", "ensurepip", "enum", "errno", "faulthandler", "fcntl", "filecmp", "fileinput",
    "fnmatch", "fractions", "ftplib", "functools", "gc", "genericpath", "getopt", "getpass",
    "gettext", "glob", "graphlib", "grp", "gzip", "hashlib", "heapq", "hmac", "html", "http",
    "idlelib", "imaplib", "importlib", "inspect", "io", "ipaddress", "itertools", "json", "keyword",
    "linecache", "locale", "logging", "lzma", "mailbox", "marshal", "math", "mimetypes", "mmap",
    "modulefinder", "msvcrt", "multiprocessing", "netrc", "nt", "ntpath", "nturl2path", "numbers",
    "opcode", "operator", "optparse", "os", "pathlib", "pdb", "pickle", "pickletools", "pkgutil",
    "platform", "plistlib", "poplib", "posix", "posixpath", "pprint", "profile", "profiling",
    "pstats", "pty", "pwd", "py_compile", "pyclbr", "pydoc", "pydoc_data", "pyexpat", "queue",
    "quopri", "random", "re", "readline", "reprlib", "resource", "rlcompleter", "runpy", "sched",
    "secrets", "select", "selectors", "shelve", "shlex", "shutil", "signal", "site", "smtplib",
    "socket", "socketserver", "sqlite3", "ssl", "stat", "statistics", "string", "stringprep",
    "struct", "subprocess", "symtable", "sys", "sysconfig", "syslog", "tabnanny", "tarfile",
    "tempfile", "termios", "textwrap", "this", "threading", "time", "timeit", "tkinter", "token",
    "tokenize", "tomllib", "trace", "traceback", "tracemalloc", "tty", "turtle", "turtledemo",
    "types", "typing", "unicodedata", "unittest", "urllib", "uuid", "venv", "warnings", "wave",
    "weakref", "webbrowser", "winreg", "winsound", "wsgiref", "xml", "xmlrpc", "zipapp", "zipfile",
    "zipimport", "zlib", "zoneinfo",
];

/// The rest of `sys.stdlib_module_names`.
#[rustfmt::skip]
pub const PRIVATE: &[&str] = &[
    "__future__", "_abc", "_aix_support", "_android_support", "_apple_support", "_ast",
    "_ast_unparse", "_asyncio", "_bisect", "_blake2", "_bz2", "_codecs", "_codecs_cn",
    "_codecs_hk", "_codecs_iso2022", "_codecs_jp", "_codecs_kr", "_codecs_tw", "_collections",
    "_collections_abc", "_colorize", "_compat_pickle", "_contextvars", "_csv", "_ctypes",
    "_curses", "_curses_panel", "_datetime", "_dbm", "_decimal", "_elementtree",
    "_frozen_importlib", "_frozen_importlib_external", "_functools", "_gdbm", "_hashlib",
    "_heapq", "_hmac", "_imp", "_interpchannels", "_interpqueues", "_interpreters", "_io",
    "_ios_support", "_json", "_locale", "_lsprof", "_lzma", "_markupbase", "_math_integer",
    "_md5", "_multibytecodec", "_multiprocessing", "_opcode", "_opcode_metadata", "_operator",
    "_osx_support", "_overlapped", "_pickle", "_posixshmem", "_posixsubprocess", "_py_abc",
    "_py_warnings", "_pydatetime", "_pydecimal", "_pyio", "_pylong", "_pyrepl", "_queue",
    "_random", "_remote_debugging", "_scproxy", "_sha1", "_sha2", "_sha3", "_signal",
    "_sitebuiltins", "_socket", "_sqlite3", "_sre", "_ssl", "_stat", "_statistics", "_string",
    "_strptime", "_struct", "_suggestions", "_symtable", "_sysconfig", "_thread",
    "_threading_local", "_tkinter", "_tokenize", "_tracemalloc", "_types", "_typing", "_uuid",
    "_warnings", "_weakref", "_weakrefset", "_winapi", "_wmi", "_zoneinfo", "_zstd",
];

/// The endings of the files that are modules, in the order they are looked for.
fn endings() -> [String; 6] {
    let triplet =
        if cfg!(target_os = "macos") { "darwin".to_string() } else { format!("{}-linux-gnu", std::env::consts::ARCH) };
    [
        format!(".cpython-315-{triplet}.so"),
        ".abi3.so".into(),
        ".abi3t.so".into(),
        ".so".into(),
        ".py".into(),
        ".pyc".into(),
    ]
}

/// The directories that the interpreter searches, in any order.
pub struct Installed(Vec<PathBuf>);

impl Installed {
    /// The directories of the program and those of the interpreter with this library. `None` if
    /// something there may change how modules are found.
    pub fn new(program: impl Iterator<Item = PathBuf>, library: &Path) -> Option<Self> {
        let site = library.join("site-packages");
        if !site.is_dir() || library.with_file_name("python315.zip").exists() || customizes(library)? {
            return None;
        }
        let installed: Vec<_> =
            super::library::packages(library).into_iter().filter(|directory| directory.is_dir()).collect();
        for directory in &installed {
            if customizes(directory)? {
                return None;
            }
        }
        let own = [library.to_path_buf(), library.join("lib-dynload")];
        Some(Self(program.chain(own).chain(installed).collect()))
    }

    /// Whether `import name` finds nothing, for a name without a dot.
    pub fn lacks(&self, name: &str) -> bool {
        let endings = endings();
        !name.starts_with('_')
            && name.is_ascii()
            && !STANDARD.contains(&name)
            && self.0.iter().all(|directory| {
                let base = directory.join(name).into_os_string();
                let with = |ending: &String| {
                    let mut file = base.clone();
                    file.push(ending);
                    Path::new(&file).exists()
                };
                !Path::new(&base).exists() && !endings.iter().any(with)
            })
    }

    /// The file that `import name` runs, for a name without a dot.
    pub fn file(&self, name: &str) -> Option<PathBuf> {
        self.0.iter().find_map(|directory| {
            let package = std::iter::once(directory.join(name).join("__init__.py"));
            let modules = endings().map(|ending| directory.join(format!("{name}{ending}")));
            package.chain(modules).find(|file| file.is_file())
        })
    }

    /// The module whose name is closest to that of a missing one. The interpreter looks at the
    /// directories in random order.
    pub fn closest(&self, missing: &str) -> Result<Option<String>, Unsure> {
        let endings = endings();
        let (mut best, mut seen): (Option<(usize, String)>, usize) = (None, 0);
        let mut searched: Vec<&PathBuf> = Vec::new();
        for directory in self.0.iter().filter(|directory| directory.is_dir()) {
            if searched.contains(&directory) {
                continue;
            }
            searched.push(directory);
            let mut names = Vec::new();
            for entry in std::fs::read_dir(directory).map_err(|_| Unsure)? {
                let entry = entry.map_err(|_| Unsure)?;
                let file = entry.file_name().into_string().map_err(|_| Unsure)?;
                // Built for another version of Python, which the message says.
                if file.strip_prefix(missing).is_some_and(|rest| rest.starts_with('.')) {
                    return Err(Unsure);
                }
                let Some(name) = module_name(&file, &endings, &entry.path()) else { continue };
                names.push(name.to_string());
            }
            seen = seen.saturating_add(names.len());
            let nearest = closest_of(missing, names.iter().map(String::as_str));
            let nearest = nearest.map(|(distance, name, _)| (distance, name.to_string()));
            match (&best, &nearest) {
                (Some((least, name)), Some((distance, other))) if least == distance && name != other => {
                    return Err(Unsure);
                }
                (Some((least, _)), Some((distance, _))) if least <= distance => {}
                (_, Some(_)) => best = nearest,
                (_, None) => {}
            }
        }
        // With 750 it gives up.
        if seen < 700 { Ok(best.map(|(_, name)| name)) } else { Err(Unsure) }
    }
}

/// The first name that is as close to `missing` as any other, how close it is, and whether another
/// one is as close.
fn closest_of<'a>(missing: &str, names: impl Iterator<Item = &'a str>) -> Option<(usize, &'a str, bool)> {
    let mut nearest: Option<(usize, &str, bool)> = None;
    for name in names {
        let limit = missing.len().saturating_add(name.len()).saturating_add(3).saturating_mul(MOVE) / 6;
        let Some(cost) = distance(missing.as_bytes(), name.as_bytes()).filter(|cost| *cost <= limit) else { continue };
        nearest = match nearest {
            Some((least, first, _)) if cost == least => Some((least, first, first != name)),
            Some(nearest) if cost > nearest.0 => Some(nearest),
            _ => Some((cost, name, false)),
        };
    }
    nearest
}

/// It cannot be told which of several names the interpreter proposes.
#[derive(Debug, Clone, Copy)]
pub struct Unsure;

/// The name that `CPython` proposes instead of a missing one, out of `names` in any order.
pub fn nearest<'a>(missing: &str, names: impl Iterator<Item = &'a str>) -> Result<Option<&'a str>, Unsure> {
    match closest_of(missing, names) {
        Some((_, _, true)) => Err(Unsure),
        closest => Ok(closest.map(|(_, name, _)| name)),
    }
}

/// The first of the names that are closest to `wrong`, if any is close enough.
pub fn closest<'a>(wrong: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    closest_of(wrong, names).map(|(_, name, _)| name)
}

/// Whether a directory of installed packages has a file that runs or adds directories at the
/// start. `None` if it cannot be read.
fn customizes(directory: &Path) -> Option<bool> {
    let names: Vec<OsString> =
        std::fs::read_dir(directory).ok()?.map(|entry| Some(entry.ok()?.file_name())).collect::<Option<_>>()?;
    Some(names.iter().any(|name| {
        let name = name.as_bytes();
        // This one is about `distutils` alone.
        (name.ends_with(b".pth") || name.ends_with(b".start")) && name != b"distutils-precedence.pth"
            || name.starts_with(b"sitecustomize")
            || name.starts_with(b"usercustomize")
    }))
}

/// The name of the module that a file or directory is.
fn module_name<'a>(file: &'a str, endings: &[String], path: &Path) -> Option<&'a str> {
    let name = endings.iter().find_map(|ending| file.strip_suffix(ending.as_str())).unwrap_or(file);
    let fits = !name.contains('.') && file != "__pycache__";
    (fits && if name.len() == file.len() { path.is_dir() } else { path.is_file() }).then_some(name)
}

/// The cost of adding, removing or replacing a byte. Changing its case costs half.
const MOVE: usize = 2;

/// `levenshtein_distance` of `CPython`'s `suggestions.c`, or `None` for strings too long for it.
fn distance(a: &[u8], b: &[u8]) -> Option<usize> {
    if a == b {
        return None;
    }
    let same = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let (a, b) = (a.get(same..)?, b.get(same..)?);
    let same = a.iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count();
    let (a, b) = (a.get(..a.len().checked_sub(same)?)?, b.get(..b.len().checked_sub(same)?)?);
    if a.len().max(b.len()) > 40 && !a.is_empty() && !b.is_empty() {
        return None;
    }
    let mut row: Vec<usize> = (0..=b.len()).map(|count| count.saturating_mul(MOVE)).collect();
    for x in a {
        let mut above = row.first().copied()?;
        let mut left = above.saturating_add(MOVE);
        *row.first_mut()? = left;
        for (y, cell) in b.iter().zip(row.iter_mut().skip(1)) {
            let cost = if x == y {
                0
            } else if x.eq_ignore_ascii_case(y) {
                1
            } else {
                MOVE
            };
            left = above.saturating_add(cost).min(left.min(*cell).saturating_add(MOVE));
            above = std::mem::replace(cell, left);
        }
    }
    row.last().copied()
}

#[cfg(test)]
mod tests {
    use super::distance;

    #[test]
    fn distances_are_those_of_cpython() {
        let distance = |a: &str, b: &str| distance(a.as_bytes(), b.as_bytes());
        assert_eq!(distance("scipy", "copy"), Some(4));
        assert_eq!(distance("Yaml", "yaml"), Some(1));
        assert_eq!(distance("data", "tzdata"), Some(4));
        assert_eq!(distance("yaml", "yaml"), None);
        assert_eq!(distance("want", "wants"), Some(2));
    }
}
