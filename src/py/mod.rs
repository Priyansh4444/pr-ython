//! Native runtime for a Python subset. Anything outside the subset falls back to CPython
//! before the first externally visible side effect.

mod ast;
mod builtins;
mod classes;
mod format;
mod fs;
mod interp;
mod json;
mod json_projection;
mod json_select;
mod lexer;
mod modules;
mod objects;
mod parser;
mod process;
mod re;
mod resolve;
mod sqlite_report;
mod strings;
mod value;

use interp::{Ex, Interp};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use value::{ExcKind, ExcObj, Value};

pub enum Mode {
    /// Script path as given on the command line.
    File(PathBuf),
    Command,
    Stdin,
}

pub struct Request {
    pub mode: Mode,
    pub source: String,
    /// sys.argv as CPython would build it.
    pub argv: Vec<String>,
    pub optimize: bool,
    /// Parse and statically check only; never execute.
    pub check_only: bool,
    pub strict: bool,
}

pub enum Outcome {
    Exit(i32),
    Fallback(String),
}

/// A leading import of an external package can go straight to CPython.
/// Continue across only complete, unaliased import lines so the scan cannot
/// enter a multiline expression or string.
pub fn leading_external_import(source: &str) -> Option<&str> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    for line in source.lines().take(16) {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let space = [' ', '\t', '\u{c}'];
        let (keyword, rest) = line.split_once(space)?;
        if !matches!(keyword, "import" | "from") {
            return None;
        }
        let rest = rest.trim_start_matches(space);
        let end = rest.find([',', ';', '#', ' ', '\t', '\u{c}']).unwrap_or(rest.len());
        let (module, tail) = rest.split_at(end);
        if module.is_empty()
            || !module.split('.').all(|part| {
                let mut bytes = part.bytes();
                bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                    && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
        {
            return None;
        }
        if module != "sqlite3" && modules::module_static(module).is_none() {
            return Some(module);
        }
        let tail = tail.trim_start_matches(space);
        if keyword != "import" || !(tail.is_empty() || tail.starts_with('#')) {
            return None;
        }
    }
    None
}

/// Attribute and method names the runtime implements on any object.
const ATTRS: &[&str] = &[
    // str
    "replace", "strip", "lstrip", "rstrip", "split", "rsplit", "splitlines", "join", "startswith", "endswith",
    "find", "rfind", "index", "rindex", "count", "lower", "upper", "title", "capitalize", "casefold", "swapcase",
    "isdigit", "isalpha", "isalnum", "isspace", "isupper", "islower", "isnumeric", "isdecimal", "isidentifier",
    "istitle", "isascii", "isprintable", "zfill", "ljust", "rjust", "center", "partition", "rpartition",
    "removeprefix", "removesuffix", "encode", "decode", "expandtabs", "format", "translate", "maketrans", "hex",
    "fromhex",
    // list / dict / set / tuple
    "append", "extend", "insert", "pop", "remove", "clear", "copy", "sort", "reverse", "keys", "values", "items",
    "get", "setdefault", "update", "popitem", "fromkeys", "add", "discard", "union", "intersection", "difference",
    "symmetric_difference", "issubset", "issuperset", "isdisjoint", "intersection_update", "difference_update",
    "symmetric_difference_update", "most_common", "elements", "subtract", "total", "move_to_end",
    "default_factory",
    // numbers
    "is_integer", "bit_length", "bit_count", "real", "imag", "numerator", "denominator", "conjugate",
    "as_integer_ratio", "to_bytes",
    // files & streams
    "read", "readline", "readlines", "write", "writelines", "close", "flush", "readable", "writable", "name",
    "mode", "closed", "isatty", "fileno", "encoding",
    // pathlib
    "suffix", "suffixes", "stem", "parent", "parents", "parts", "anchor", "root", "drive", "read_text",
    "read_bytes", "write_text", "write_bytes", "open", "exists", "is_file", "is_dir", "is_symlink", "mkdir",
    "touch", "unlink", "rmdir", "rename", "iterdir", "glob", "rglob", "resolve", "absolute", "expanduser",
    "is_absolute", "as_posix", "joinpath", "with_name", "with_stem", "with_suffix", "relative_to",
    "is_relative_to", "stat", "lstat", "samefile", "symlink_to", "hardlink_to", "chmod", "home", "cwd",
    "st_size", "st_mtime", "st_mode",
    // re
    "group", "groups", "groupdict", "start", "end", "span", "string", "pattern", "flags", "search", "match",
    "fullmatch", "findall", "finditer", "sub", "subn", "re", "pos", "endpos",
    // subprocess
    "args", "returncode", "stdout", "stderr", "check_returncode", "cmd", "output",
    // exceptions
    "errno", "strerror", "filename", "filename2", "msg", "doc", "lineno", "colno", "code", "with_traceback",
    "__class__", "__name__", "__cause__", "__context__", "timeout",
    // hashing
    "hexdigest", "digest",
    // iterators
    "__next__",
    // classes
    "__init__", "__str__", "__repr__", "__self__", "__func__", "__wrapped__", "__qualname__", "__module__",
    "setter", "getter", "fget", "cache_clear", "add_note",
];

pub fn attr_supported(name: &str) -> bool {
    ATTRS.contains(&name) || modules::MODULES.iter().any(|m| modules::has_attr(m, name))
}

fn shadowed(dir: &Path, module: &str) -> bool {
    let top = module.split('.').next().unwrap_or(module);
    dir.join(format!("{top}.py")).exists() || dir.join(top).is_dir()
}

fn display_file(mode: &Mode) -> String {
    match mode {
        Mode::File(path) => absolute(path).to_string_lossy().into_owned(),
        Mode::Command => "<string>".into(),
        Mode::Stdin => "<stdin>".into(),
    }
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
    }
}

pub fn run(request: Request) -> Outcome {
    // The tree-walker recurses deeply for nested Python calls; give it a large stack.
    let handle = std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(move || run_inner(request));
    match handle {
        // A runtime panic may have happened after I/O. Never replay that run.
        Ok(h) => h.join().unwrap_or(Outcome::Exit(1)),
        Err(_) => Outcome::Fallback("could not start interpreter thread".into()),
    }
}

fn run_inner(request: Request) -> Outcome {
    let module = match parser::parse_module(&request.source) {
        Ok(m) => m,
        Err((line, message)) => return Outcome::Fallback(format!("line {line}: {message}")),
    };
    let warnings = lexer::take_warnings();
    let resolved = match resolve::resolve(&module) {
        Ok(r) => r,
        Err(message) => return Outcome::Fallback(message),
    };
    if let Some(name) = resolved.unbound.first() {
        return Outcome::Fallback(format!("name '{name}' is not provided natively"));
    }
    let search_dir = if resolved.imports.is_empty() {
        None
    } else {
        match &request.mode {
            Mode::File(path) => std::fs::canonicalize(path)
                .unwrap_or_else(|_| absolute(path))
                .parent()
                .map(Path::to_path_buf),
            _ => std::env::current_dir().ok(),
        }
    };
    let sqlite_report = resolved.imports.iter().any(|import| &*import.module == "sqlite3");
    for import in &resolved.imports {
        let module = &*import.module;
        if module != "__future__" && search_dir.as_deref().is_some_and(|d| shadowed(d, module)) {
            return Outcome::Fallback(format!("module {module} is shadowed by a local file"));
        }
        if module == "sqlite3" {
            if let Some(directory) = &search_dir
                && let Some(shadow) = ["_sqlite3", "datetime", "_datetime", "collections"]
                    .into_iter()
                    .find(|module| shadowed(directory, module))
            {
                return Outcome::Fallback(format!("module {shadow} is shadowed by a local file"));
            }
            continue;
        }
        if modules::module_static(module).is_none() {
            return Outcome::Fallback(format!("module {module} is not provided natively"));
        }
        if let Some(member) = &import.member
            && !modules::has_attr(module, member)
        {
            return Outcome::Fallback(format!("{module}.{member} is not provided natively"));
        }
    }
    if !sqlite_report && !resolved.has_classes {
        let mut attrs: Vec<&Rc<str>> = resolved.attrs.iter().collect();
        attrs.sort();
        for attr in attrs {
            if !attr_supported(attr) && !resolved.user_attrs.contains(attr) {
                return Outcome::Fallback(format!("attribute .{attr} is not provided natively"));
            }
        }
    }
    if request.check_only {
        if sqlite_report {
            return Outcome::Fallback("SQLite report requires runtime checks".into());
        }
        return Outcome::Exit(0);
    }

    let file = display_file(&request.mode);
    let mut interp = Interp::new(resolved.globals.clone(), request.argv.clone());
    interp.strict = request.strict;
    interp.out.strict = request.strict;
    interp.optimize = request.optimize;
    interp.script_dir = search_dir;

    for (line, ch) in warnings {
        let mut text = format!(
            "{file}:{line}: SyntaxWarning: \"\\{ch}\" is an invalid escape sequence. Such sequences will not work in the future. Did you mean \"\\\\{ch}\"? A raw string is also an option.\n"
        );
        if let Mode::File(_) = request.mode {
            if let Some(src) = request.source.lines().nth(line as usize - 1) {
                text.push_str("  ");
                text.push_str(src.trim_start());
                text.push('\n');
            }
        }
        interp.write_stderr(&text);
    }

    interp.set_global("__name__", Value::str("__main__"));
    if let Mode::File(path) = &request.mode {
        interp.set_global("__file__", Value::string(absolute(path).to_string_lossy().into_owned()));
    }
    let doc = match module.body.first().map(|s| &s.kind) {
        Some(ast::StmtKind::Expr(ast::Expr::Const(Value::Str(s)))) => Value::Str(s.clone()),
        _ => Value::None,
    };
    interp.set_global("__doc__", doc);

    let result = if sqlite_report {
        let Some(output) = sqlite_report::run(&module, &request.argv, &mut interp) else {
            return Outcome::Fallback("SQLite operation requires CPython".into());
        };
        interp.write_stdout(&output);
        Ok(())
    } else if !request.strict
        && let Some(output) = json_projection::run(&module, &request.argv, &mut interp)
    {
        interp.write_stdout(&output);
        Ok(())
    } else {
        interp.run_module(&module)
    };
    if interp.out.overflowed {
        return Outcome::Fallback("native output buffer limit exceeded".into());
    }
    let code = match result {
        Ok(()) => 0,
        Err(Ex::Unsupported(reason)) => {
            if !interp.out.committed {
                return Outcome::Fallback(reason);
            }
            interp.out.flush_stdout();
            interp.write_stderr(&format!(
                "pr-ython: cannot continue natively after side effects ({reason}); rerun with PR_YTHON_DISABLE=1\n"
            ));
            interp.out.finish();
            return Outcome::Exit(1);
        }
        Err(Ex::Py(exc)) => {
            if exc.kind == ExcKind::SystemExit {
                system_exit(&mut interp, &exc)
            } else if !interp.out.committed {
                return Outcome::Fallback(format!("uncaught {}: {}", exc.display_name(), exc.text()));
            } else {
                let mut text = String::new();
                format_exception(&mut interp, &mut text, &exc, &file, &request.source, &mut Vec::new());
                interp.write_stderr(&text);
                1
            }
        }
    };
    interp.out.finish();
    let code = if interp.out.broken_pipe {
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"Exception ignored while flushing sys.stdout:\nBrokenPipeError: [Errno 32] Broken pipe\n",
        );
        120
    } else {
        code
    };
    // Automatic mode cannot acquire writable resources or launch children. Its
    // output is finished, so process teardown can reclaim the interpreter heap.
    if !request.strict {
        std::process::exit(code);
    }
    Outcome::Exit(code)
}

fn system_exit(interp: &mut Interp, exc: &ExcObj) -> i32 {
    let code = exc.args.borrow().first().cloned().unwrap_or(Value::None);
    match code {
        Value::None => 0,
        Value::Int(i) => i as i32,
        Value::Bool(b) => b as i32,
        other => {
            let text = match interp.to_str(&other) {
                Ok(t) => t,
                Err(_) => other.str_string(),
            };
            interp.write_stderr(&format!("{text}\n"));
            1
        }
    }
}

fn format_exception(interp: &mut Interp, out: &mut String, exc: &Rc<ExcObj>, file: &str, source: &str, seen: &mut Vec<*const ExcObj>) {
    seen.push(Rc::as_ptr(exc));
    if let Some(cause) = exc.cause.borrow().as_ref() {
        if !seen.contains(&Rc::as_ptr(cause)) {
            format_exception(interp, out, cause, file, source, seen);
            out.push_str("\nThe above exception was the direct cause of the following exception:\n\n");
        }
    } else if !exc.suppress_context.get() {
        if let Some(context) = exc.context.borrow().as_ref() {
            if !seen.contains(&Rc::as_ptr(context)) {
                format_exception(interp, out, context, file, source, seen);
                out.push_str("\nDuring handling of the above exception, another exception occurred:\n\n");
            }
        }
    }
    let frames = exc.traceback.borrow();
    if !frames.is_empty() {
        out.push_str("Traceback (most recent call last):\n");
        for (function, line) in frames.iter() {
            out.push_str(&format!("  File \"{file}\", line {line}, in {function}\n"));
            if file != "<stdin>" {
                if let Some(text) = source.lines().nth(*line as usize - 1) {
                    let text = text.trim();
                    if !text.is_empty() {
                        out.push_str(&format!("    {text}\n"));
                    }
                }
            }
        }
    }
    let message = if exc.class.is_some() {
        match interp.to_str(&Value::Exc(exc.clone())) {
            Ok(text) => text,
            Err(_) => format!("<exception str() failed>"),
        }
    } else {
        exc.text()
    };
    let name = exc.display_name();
    if message.is_empty() {
        out.push_str(&format!("{name}\n"));
    } else {
        out.push_str(&format!("{name}: {message}\n"));
    }
}

/// Exposed for the `--check` path and tests.
pub fn is_runtime_error(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Exit(code) if *code != 0)
}

#[allow(dead_code)]
fn _unused(_: Ex) -> Option<ExcObj> {
    None
}
