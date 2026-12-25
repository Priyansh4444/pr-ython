//! `exec`, `eval`, `compile` and `globals`. Code that a program makes becomes a module of its own,
//! whose variables are those of the program or the entries of a dictionary.

use super::builtins::{Kw, no_kw, take_kw};
use super::extension::{Extension, cast, wrap};
use super::interp::{Interp, R, unsupported};
use super::resolve::Slots;
use super::shared::Text;
use super::value::{Dict, Key, Value};
use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;

/// The names that `CPython` has built in, for which it looks after the variables of a module.
#[rustfmt::skip]
const BUILT_IN: &[&str] = &[
    "ArithmeticError", "AssertionError", "AttributeError", "BaseException", "BaseExceptionGroup",
    "BlockingIOError", "BrokenPipeError", "BufferError", "BytesWarning", "ChildProcessError",
    "ConnectionAbortedError", "ConnectionError", "ConnectionRefusedError", "ConnectionResetError",
    "DeprecationWarning", "EOFError", "Ellipsis", "EncodingWarning", "EnvironmentError",
    "Exception", "ExceptionGroup", "False", "FileExistsError", "FileNotFoundError",
    "FloatingPointError", "FutureWarning", "GeneratorExit", "IOError", "ImportCycleError",
    "ImportError", "ImportWarning", "IndentationError", "IndexError", "InterruptedError",
    "IsADirectoryError", "KeyError", "KeyboardInterrupt", "LookupError", "MemoryError",
    "ModuleNotFoundError", "NameError", "None", "NotADirectoryError", "NotImplemented",
    "NotImplementedError", "OSError", "OverflowError", "PendingDeprecationWarning",
    "PermissionError", "ProcessLookupError", "PythonFinalizationError", "RecursionError",
    "ReferenceError", "ResourceWarning", "RuntimeError", "RuntimeWarning", "StopAsyncIteration",
    "StopIteration", "SyntaxError", "SyntaxWarning", "SystemError", "SystemExit", "TabError",
    "TimeoutError", "True", "TypeError", "UnboundLocalError", "UnicodeDecodeError",
    "UnicodeEncodeError", "UnicodeError", "UnicodeTranslateError", "UnicodeWarning", "UserWarning",
    "ValueError", "Warning", "ZeroDivisionError", "_IncompleteInputError", "__build_class__",
    "__debug__", "__doc__", "__import__", "__lazy_import__", "__loader__", "__name__",
    "__package__", "__spec__", "abs", "aiter", "all", "anext", "any", "ascii", "bin", "bool",
    "breakpoint", "bytearray", "bytes", "callable", "chr", "classmethod", "compile", "complex",
    "copyright", "credits", "delattr", "dict", "dir", "divmod", "enumerate", "eval", "exec", "exit",
    "filter", "float", "format", "frozendict", "frozenset", "getattr", "globals", "hasattr", "hash",
    "help", "hex", "id", "input", "int", "isinstance", "issubclass", "iter", "len", "license",
    "list", "locals", "map", "max", "memoryview", "min", "next", "object", "oct", "open", "ord",
    "pow", "print", "property", "quit", "range", "repr", "reversed", "round", "sentinel", "set",
    "setattr", "slice", "sorted", "staticmethod", "str", "sum", "super", "tuple", "type", "vars",
    "zip",
];

/// The variables that every module has from the start, besides `__file__`.
const OF_MODULES: &[&str] = &["__builtins__", "__doc__", "__loader__", "__name__", "__package__", "__spec__"];

/// Whether reading this name, which the program does not bind, gives something pr-ython has not.
pub fn is_beyond(name: &str) -> bool {
    use super::builtins::{is_builtin_name, is_for_library};
    let given = BUILT_IN.contains(&name) || OF_MODULES.contains(&name) || name == "__annotations__";
    given && (is_for_library(name) || !is_builtin_name(name)) && !matches!(name, "__name__" | "__doc__")
}

/// What `compile()` gives.
#[derive(Debug)]
struct Code {
    source: Text,
    file: Text,
    evaluates: bool,
}

impl Extension for Code {
    fn type_name(&self) -> &'static str {
        "code"
    }
}

/// What `globals()` gives.
#[derive(Debug)]
struct Globals;

impl Extension for Globals {
    fn type_name(&self) -> &'static str {
        "dict"
    }

    fn item(&self, interp: &mut Interp, index: &Value) -> R<Value> {
        let Value::Str(name) = index else { return unsupported("a key of globals()") };
        let value = interp.imports.program().and_then(|names| names.get(name)).and_then(|slot| interp.global(*slot));
        value.map_or_else(|| unsupported("a missing key of globals()"), Ok)
    }
}

/// Where the variables of the code are.
enum Space {
    Program,
    Entries(Rc<RefCell<Dict>>),
}

/// The code to run: a source and its file, and whether it is one expression.
pub struct Made {
    pub source: Text,
    pub file: Text,
    pub evaluates: bool,
}

pub fn function(interp: &mut Interp, name: &'static str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if name == "globals" {
        super::builtins::arity(&args, 0, 0, name)?;
        no_kw(&kw, name)?;
        return Ok(wrap(Globals));
    }
    if name == "compile" {
        return compile(interp, &args, &kw);
    }
    let mut args = args.into_iter();
    let evaluates = name == "eval";
    let made = match args.next() {
        Some(Value::Str(source)) => {
            let source = if evaluates { Text::from(source.trim_start_matches([' ', '\t'])) } else { source };
            Made { source, file: "<string>".into(), evaluates }
        }
        Some(Value::Obj(ref object)) if let Some(code) = cast::<Code>(object) => {
            Made { source: code.source.clone(), file: code.file.clone(), evaluates: code.evaluates }
        }
        _ => return unsupported(format!("what {name}() runs")),
    };
    let entries = args.next().or_else(|| take_kw(&mut kw, "globals"));
    if args.next().is_some() || !kw.is_empty() {
        return unsupported(format!("the local variables of {name}()"));
    }
    let space = match entries {
        None => Space::Program,
        Some(Value::Obj(object)) if cast::<Globals>(&object).is_some() => Space::Program,
        Some(Value::Dict(entries)) => Space::Entries(entries),
        Some(_) => return unsupported(format!("the global variables of {name}()")),
    };
    run(interp, &made, &space)
}

/// `compile(source, filename, mode)`.
fn compile(interp: &Interp, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, "compile")?;
    let [Value::Str(source), Value::Str(file), Value::Str(mode)] = args else {
        return unsupported("the arguments of compile()");
    };
    let evaluates = match &**mode {
        "exec" => false,
        "eval" => true,
        _ => return unsupported("the mode of compile()"),
    };
    super::syntax::require_valid(interp, source, false)?;
    Ok(wrap(Code { source: source.clone(), file: file.clone(), evaluates }))
}

impl Interp {
    /// What a traceback adds to the message of an uncaught `NameError` about `missing`, which this
    /// line has raised in a function with these variables, or `None` where that is not certain.
    pub fn proposal(&self, missing: &str, line: u32, variables: &[Text]) -> Option<String> {
        // An object may have an attribute of that name.
        if !missing.is_ascii() || variables.iter().any(|name| &**name == "self") {
            return None;
        }
        let module = self.imports.module_of(line).filter(|module| *module.name != "__main__");
        if module.is_some() {
            return None;
        }
        let bound = self.global_names.iter().zip(&self.globals).filter(|(_, value)| !matches!(value, Value::Undef));
        let names = bound.map(|(name, _)| &**name).chain(OF_MODULES.iter().chain(BUILT_IN).copied());
        let closest = super::installed::nearest(missing, names.clone()).ok()?;
        // Not all variables of the function need to have a value.
        if super::installed::nearest(missing, names.chain(variables.iter().map(|name| &**name))).ok()? != closest {
            return None;
        }
        let mut added = closest.map(|name| format!(". Did you mean: '{name}'?")).unwrap_or_default();
        if super::installed::STANDARD.contains(&missing) {
            added.push_str(if added.is_empty() { ". Did you" } else { " Or did you" });
            let _ = write!(added, " forget to import '{missing}'?");
        }
        Some(added)
    }
}

fn run(interp: &mut Interp, made: &Made, space: &Space) -> R<Value> {
    if interp.imports.module_of(interp.line()).is_some() {
        return unsupported("code made outside of the program itself");
    }
    let Space::Entries(entries) = space else {
        let Some(names) = interp.imports.program().cloned() else { return unsupported("the program's variables") };
        let index = interp.load_made(made, names, true)?;
        return interp.run_made(index, made.evaluates);
    };
    let mut known = Vec::new();
    for (Key(name), value) in &entries.borrow().map {
        let Value::Str(name) = name else { return unsupported("a variable whose name is not a string") };
        known.push((name.clone(), value.clone()));
    }
    let mut names = Slots::default();
    for (name, value) in known {
        let slot = interp.globals.len();
        let Ok(slot) = u32::try_from(slot) else { return unsupported("too many variables") };
        interp.add_globals(std::slice::from_ref(&name));
        interp.set_slot(slot, Some(value));
        names.insert(name, slot);
    }
    let index = interp.load_made(made, names, false)?;
    let result = interp.run_made(index, made.evaluates);
    for (name, slot) in interp.imports.variables(index) {
        let name = Key(Value::Str(name));
        match interp.global(slot) {
            Some(value) => {
                entries.borrow_mut().map.insert(name, value);
            }
            None => {
                entries.borrow_mut().map.remove(&name);
            }
        }
    }
    result
}
