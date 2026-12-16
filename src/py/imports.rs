//! Imports of Python files: the modules of the program's own project, next to the script or in
//! directories it adds to `sys.path`.
//!
//! A module is read, parsed and checked before the program has any effect, so that one pr-ython
//! cannot run still goes to `CPython`. Its body runs where the program imports it. The variables
//! of all modules share one table of globals, each module with its own range, and line numbers
//! carry the module they are in.

use super::ast::Module;
use super::interp::{Ex, Frame, Interp, R, unsupported};
use super::resolve::Resolved;
use super::shared::Text;
use super::value::{ExcKind, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

/// The attribute name the parser gives `sys.path` where the program only adds to it or looks for
/// an entry. Other uses could see that the list lacks the library's directories.
pub const SEARCH_PATH: &str = "path for imports";

/// The bits of a line number that are the line. Those above are the module, 0 for the program.
const LINE_BITS: u32 = 20;
const MODULE_LIMIT: usize = 1 << (32 - LINE_BITS);

/// Splits a line number into the index of its module, if it is not the program, and the line.
pub fn place(line: u32) -> (Option<usize>, u32) {
    let module = usize::try_from(line >> LINE_BITS).ok().and_then(|module| module.checked_sub(1));
    (module, line & ((1 << LINE_BITS) - 1))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Loaded,
    Running,
    Done,
}

pub struct Imported {
    pub name: &'static &'static str,
    pub file: String,
    pub source: String,
    body: Rc<Module>,
    /// Where its variables are in the table of globals.
    names: HashMap<Text, usize>,
    first: usize,
    state: State,
    stamp: (u64, Option<SystemTime>),
}

#[derive(Default)]
pub struct Imports {
    /// `sys.path`: a list in which `None` stands for the library's directories.
    path: Option<Value>,
    modules: Vec<Imported>,
    /// Modules that are not in the directories searched at the start of a program that adds more.
    pending: Vec<Text>,
    /// Whether the program changes `sys.path`.
    extends: bool,
    /// Whether a module has code worth compiling.
    pub jit_sites: bool,
}

impl Imports {
    pub fn get(&self, index: usize) -> Option<&Imported> {
        self.modules.get(index)
    }

    /// The modules' code, and where their variables start.
    pub fn bodies(&self) -> impl Iterator<Item = (&Module, usize)> {
        self.modules.iter().map(|module| (&*module.body, module.first))
    }

    fn named(&self, name: &str) -> Option<usize> {
        self.modules.iter().position(|module| **module.name == *name)
    }

    /// The directories searched before the library's, and whether others follow those.
    fn directories(&self) -> (Vec<String>, bool) {
        let Some(Value::List(path)) = &self.path else { return (Vec::new(), false) };
        let path = path.borrow();
        let mut entries = path.iter();
        let mut before = Vec::new();
        for entry in entries.by_ref() {
            match entry {
                Value::Str(directory) => before.push(directory.to_string()),
                Value::None => break,
                // `CPython` skips entries of other types.
                _ => {}
            }
        }
        (before, entries.next().is_some())
    }
}

/// The directory `sys.path` names, as the module's `__file__` shows it.
fn directory(entry: &str) -> R<String> {
    if entry.starts_with('/') {
        return Ok(entry.trim_end_matches('/').to_string());
    }
    let current = std::env::current_dir().ok().and_then(|dir| dir.into_os_string().into_string().ok());
    let Some(current) = current else { return unsupported("the current directory's name") };
    let entry = entry.trim_end_matches('/');
    Ok(if entry.is_empty() || entry == "." { current } else { format!("{current}/{entry}") })
}

/// Whether `directory` has a module `name` that takes precedence over the library's.
fn provides(directory: &str, name: &str) -> bool {
    let base = format!("{directory}/{name}");
    Path::new(&format!("{base}.py")).is_file() || Path::new(&base).join("__init__.py").is_file()
}

/// Whether `directory` holds `name` in a form that cannot run natively.
fn foreign(directory: &str, name: &str) -> bool {
    let base = format!("{directory}/{name}");
    let triplet =
        if cfg!(target_os = "macos") { "darwin".to_string() } else { format!("{}-linux-gnu", std::env::consts::ARCH) };
    Path::new(&base).join("__init__.py").exists()
        || [format!("cpython-315-{triplet}.so"), "abi3.so".into(), "abi3t.so".into(), "so".into()]
            .iter()
            .any(|suffix| Path::new(&format!("{base}.{suffix}")).exists())
}

fn stamp(file: &str) -> (u64, Option<SystemTime>) {
    std::fs::metadata(file).map_or((0, None), |meta| (meta.len(), meta.modified().ok()))
}

impl Interp {
    /// Prepares the modules a program imports, or says why it cannot run natively.
    pub fn prepare_imports(&mut self, program: &Resolved, search: Option<&Path>) -> R<()> {
        self.imports.extends = program.extends_path;
        if let Some(directory) = search {
            let Some(directory) = directory.to_str() else { return unsupported("the script directory's name") };
            self.imports.path = Some(Value::list(vec![Value::str(directory), Value::None]));
        }
        let mut features = Features::default();
        self.check(program, &mut features)?;
        features.check()
    }

    /// Checks what a module needs, and loads the modules it imports.
    fn check(&mut self, resolved: &Resolved, features: &mut Features) -> R<()> {
        if let Some(name) = resolved.unbound.first() {
            return unsupported(format!("name '{name}' is not provided natively"));
        }
        for import in &resolved.imports {
            let name = &*import.module;
            if super::modules::module_static(name).is_some() {
                self.unshadowed(name)?;
                if let Some(member) = &import.member
                    && !super::modules::has_attr(name, member)
                {
                    return unsupported(format!("{name}.{member} is not provided natively"));
                }
            } else if self.imports.named(name).is_none() {
                match self.find(name)? {
                    Some(file) => {
                        self.load_module(name, file, features)?;
                    }
                    None if self.imports.extends && !name.contains('.') => self.imports.pending.push(name.into()),
                    None => return unsupported(format!("module {name} is not provided natively")),
                }
            }
        }
        if let Some(attribute) = &resolved.missing {
            return unsupported(format!("{attribute} is not provided natively"));
        }
        features.add(resolved);
        Ok(())
    }

    /// Fails if a file of the project takes the place of a library module.
    fn unshadowed(&self, name: &str) -> R<()> {
        if name == "__future__" {
            return Ok(());
        }
        let top = name.split('.').next().unwrap_or(name);
        for entry in self.imports.directories().0 {
            if provides(&directory(&entry)?, top) {
                return unsupported(format!("module {top} is shadowed by a local file"));
            }
        }
        Ok(())
    }

    /// The file of the project that `import name` would run now.
    fn find(&self, name: &str) -> R<Option<String>> {
        if name.contains('.') {
            return Ok(None);
        }
        let (directories, more) = self.imports.directories();
        for entry in directories {
            let directory = directory(&entry)?;
            let file = format!("{directory}/{name}.py");
            if foreign(&directory, name) {
                return unsupported(format!("module {name} is a package or not written in Python"));
            }
            if Path::new(&file).is_file() {
                return Ok(Some(file));
            }
        }
        if more {
            return unsupported(format!("module {name} may be installed or in a directory searched last"));
        }
        Ok(None)
    }

    /// Reads a module and everything it imports. Nothing of it runs yet.
    fn load_module(&mut self, name: &str, file: String, features: &mut Features) -> R<usize> {
        let index = self.imports.modules.len();
        let first_line = index.checked_add(1).filter(|module| *module < MODULE_LIMIT);
        let Some(first_line) = first_line.and_then(|module| u32::try_from(module << LINE_BITS).ok()) else {
            return unsupported("too many modules");
        };
        let stamp = stamp(&file);
        let failed = |reason: String| Ex::Unsupported(format!("module {name}: {reason}"));
        let source = crate::read_source(Path::new(&file)).map_err(|error| failed(error.to_string()))?;
        if source.lines().count() >= 1 << LINE_BITS {
            return unsupported("a module of that many lines");
        }
        if let Some(external) = super::leading_external_import(&source)
            && self.find(external)?.is_none()
            && !self.imports.extends
        {
            return unsupported(format!("module {external} is not provided natively"));
        }
        let module = super::parser::parse_module_at(&source, first_line | 1)
            .map_err(|(line, reason)| failed(format!("line {}: {reason}", place(line).1)))?;
        if !super::lexer::take_warnings().is_empty() {
            return Err(failed("a warning that depends on the bytecode cache".into()));
        }
        let first = self.globals.len();
        let resolved = super::resolve::resolve_at(&module, first).map_err(failed)?;
        let names = resolved.globals.iter().cloned().zip(first..).collect();
        self.add_globals(&resolved.globals);
        self.imports.modules.push(Imported {
            name: Box::leak(Box::new(&*Box::leak(Box::<str>::from(name)))),
            file,
            source,
            body: Rc::new(module),
            names,
            first,
            state: State::Loaded,
            stamp,
        });
        self.check(&resolved, features)?;
        if resolved.has_jit_sites {
            self.imports.jit_sites = true;
        }
        if self.native.is_some() {
            self.add_native_code(index);
        } else if self.imports.jit_sites && !self.stack.is_empty() {
            self.start_native_code(None);
        }
        Ok(index)
    }

    fn add_native_code(&mut self, index: usize) {
        if let (Some(module), Some(native)) = (self.imports.get(index), &mut self.native) {
            native.add_module(&module.body, module.first, self.globals.len());
        }
    }

    /// Looks for the modules not found so far, now that the program may have added to
    /// `sys.path`. Once it has changed something it can no longer go to `CPython`.
    pub fn settle_imports(&mut self) -> R<()> {
        while let Some(name) = self.imports.pending.pop() {
            if self.imports.named(&name).is_none() {
                self.load_now(&name)?;
            }
        }
        Ok(())
    }

    fn load_now(&mut self, name: &str) -> R<usize> {
        let Some(file) = self.find(name)? else {
            return unsupported(format!("module {name} is not provided natively"));
        };
        let mut features = Features::default();
        let index = self.load_module(name, file, &mut features)?;
        features.check()?;
        Ok(index)
    }

    /// `import name`, run by the program.
    pub fn import(&mut self, name: &str) -> R<Value> {
        if let Some(module) = super::modules::module_static(name) {
            if self.imports.extends {
                self.unshadowed(name)?;
            }
            return Ok(Value::Module(module));
        }
        let index = match self.imports.named(name) {
            Some(index) => index,
            None => self.load_now(name)?,
        };
        let (module, state) = match self.imports.get(index) {
            Some(module) => (module.name, module.state),
            None => return unsupported(format!("import {name}")),
        };
        if state == State::Loaded {
            self.run_imported(index)?;
        }
        Ok(Value::Module(module))
    }

    fn run_imported(&mut self, index: usize) -> R<()> {
        let Some(module) = self.imports.get(index) else { return unsupported("an unknown module") };
        if self.find(module.name)?.as_ref() != Some(&module.file) || stamp(&module.file) != module.stamp {
            return unsupported(format!("module {} changed since the program started", module.name));
        }
        let body = module.body.clone();
        for (name, value) in
            [("__name__", Value::str(module.name)), ("__file__", Value::str(&module.file)), ("__doc__", body.doc())]
        {
            if let Some(slot) = module.names.get(name)
                && let Some(global) = self.globals.get_mut(*slot)
            {
                *global = value;
            }
        }
        self.set_state(index, State::Running);
        self.stack.push(("<module>", 0));
        let result = self.block(&body.body, &mut Frame::empty());
        self.stack.pop();
        match result {
            Ok(_) => self.set_state(index, State::Done),
            Err(error) => {
                // The next import starts over, with a module that has no variables yet.
                self.set_state(index, State::Loaded);
                let slots =
                    self.imports.get(index).map_or_else(Vec::new, |module| module.names.values().copied().collect());
                for slot in slots {
                    if let Some(global) = self.globals.get_mut(slot) {
                        *global = Value::Undef;
                    }
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn set_state(&mut self, index: usize, state: State) {
        if let Some(module) = self.imports.modules.get_mut(index) {
            module.state = state;
        }
    }

    /// `module.name` of a module that is a Python file.
    pub fn imported_attr(&self, module: &str, name: &str) -> R<Value> {
        let Some(module) = self.imports.named(module).and_then(|index| self.imports.get(index)) else {
            return unsupported(format!("{module}.{name}"));
        };
        match module.names.get(name).and_then(|slot| self.globals.get(*slot)) {
            Some(Value::Undef) | None if name.starts_with("__") => unsupported(format!("{}.{name}", module.name)),
            Some(Value::Undef) | None if module.state != State::Done => {
                unsupported(format!("an attribute of the partially initialized module {}", module.name))
            }
            Some(Value::Undef) | None => {
                Err(Self::exc(ExcKind::AttributeError, format!("module '{}' has no attribute '{name}'", module.name)))
            }
            Some(value) => Ok(value.clone()),
        }
    }

    /// `from module import name`.
    pub fn import_member(&self, module: &Value, name: &str) -> R<Value> {
        let Value::Module(module) = module else { return unsupported(format!("import of {name}")) };
        super::modules::module_attr(self, module, name).map_err(|error| match error {
            Ex::Py(_) => {
                let file = self.imports.named(module).and_then(|index| self.imports.get(index));
                let file = file.map_or("", |module| &module.file);
                Self::exc_inexact(ExcKind::ImportError, format!("cannot import name '{name}' from '{module}' ({file})"))
            }
            error @ Ex::Unsupported(_) => error,
        })
    }

    /// `sys.path`, where the program only adds to it or looks for an entry.
    pub fn search_path(&self) -> R<Value> {
        self.imports.path.clone().ok_or_else(|| Ex::Unsupported("sys.path".into()))
    }

    /// `__name__` of the module that `line` is in.
    pub fn module_name(&self, line: u32) -> &'static str {
        place(line).0.and_then(|index| self.imports.get(index)).map_or("__main__", |module| *module.name)
    }

    /// `<module 'name' from 'file'>`.
    pub fn module_repr(&self, module: &str) -> R<String> {
        let Some(module) = self.imports.named(module).and_then(|index| self.imports.get(index)) else {
            return unsupported("repr of a library module");
        };
        Ok(format!("<module '{}' from {}>", module.name, Value::str(&module.file).repr_string()))
    }
}

/// The attribute names all modules loaded together use, of which any may define some.
#[derive(Default)]
struct Features {
    attrs: std::collections::BTreeSet<Text>,
    user_attrs: Vec<Text>,
    has_classes: bool,
}

impl Features {
    fn add(&mut self, module: &Resolved) {
        self.attrs.extend(module.attrs.iter().filter(|attr| !super::attr_supported(attr)).cloned());
        self.user_attrs.extend(module.user_attrs.iter().chain(&module.globals).cloned());
        self.has_classes |= module.has_classes;
    }

    fn check(&self) -> R<()> {
        if self.has_classes {
            return Ok(());
        }
        let missing = self.attrs.iter().find(|attr| !self.user_attrs.contains(attr));
        missing.map_or(Ok(()), |attr| unsupported(format!("attribute .{attr} is not provided natively")))
    }
}

/// Where a program's imports are searched first.
pub fn script_directory(mode: &super::Mode) -> Option<PathBuf> {
    match mode {
        super::Mode::File(path) => {
            std::fs::canonicalize(path).unwrap_or_else(|_| super::absolute(path)).parent().map(Path::to_path_buf)
        }
        _ => Some(PathBuf::new()),
    }
}
