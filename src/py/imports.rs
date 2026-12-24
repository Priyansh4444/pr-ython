//! Imports of Python files: the modules and packages of the program's own project, next to the
//! script or in directories it adds to `sys.path`.
//!
//! A module is read, parsed and checked before the program has any effect, so that one pr-ython
//! cannot run still goes to `CPython`. Its body runs where the program imports it. The variables
//! of all modules share one table of globals, each module with its own range, and line numbers
//! carry the module they are in.

use super::ast::{FuncDef, Module};
use super::interp::{Ex, Frame, Interp, R, unsupported};
use super::resolve::{Import, Resolved, Slots};
use super::shared::Text;
use super::value::{ClassObj, ExcKind, Value};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

/// The attribute name the parser gives `sys.path` where the program only adds to it or looks for
/// an entry. Other uses could see that the list lacks the library's directories.
pub const SEARCH_PATH: &str = "path for imports";

/// Modules that run from the source in `CPython`'s own library.
const LIBRARY: &[&str] = &[
    "_markupbase",
    "argparse",
    "colorsys",
    "fractions",
    "graphlib",
    "html.entities",
    "html.parser",
    "ipaddress",
    "numbers",
    "textwrap",
];

/// The module that `CPython` has in `_collections_abc.py`, of which some classes come from there.
const MIXINS: &str = "collections.abc";

/// Modules of other systems, which the library tries to import.
const ABSENT: &[&str] = &["_winapi", "_wmi", "msvcrt", "nt", "winreg"];

/// Whether `name` runs from the source in `CPython`'s library.
pub fn is_library_file(name: &str) -> bool {
    LIBRARY.contains(&name)
}

/// The bits of a line number that are the line. Those above are the module, 0 for the program.
const LINE_BITS: u32 = 20;
const MODULE_LIMIT: usize = 1 << (32 - LINE_BITS);

/// Splits a line number into the index of its module, if it is not the program, and the line.
pub fn place(line: u32) -> (Option<usize>, u32) {
    let module = usize::try_from(line >> LINE_BITS).ok().and_then(|module| module.checked_sub(1));
    (module, line & ((1 << LINE_BITS) - 1))
}

fn index_of(slot: u32) -> usize {
    usize::try_from(slot).unwrap_or(usize::MAX)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Loaded,
    /// Imported with `lazy import` and not used yet.
    Lazy,
    Running,
    Done,
}

pub struct Imported {
    pub name: &'static &'static str,
    pub file: String,
    pub source: String,
    body: Rc<Module>,
    /// Where its variables are in the table of globals.
    names: Slots,
    first: usize,
    state: State,
    stamp: (u64, Option<SystemTime>),
    /// Whether it is part of `CPython`.
    library: bool,
}

#[derive(Default)]
pub struct Imports {
    /// `sys.path`: a list in which `None` stands for the library's directories.
    path: Option<Value>,
    modules: Vec<Imported>,
    /// Modules that are not in the directories searched at the start of a program that adds more.
    pending: Vec<Import>,
    /// Variables of packages that hold their submodules once those are imported.
    submodules: Vec<usize>,
    /// What may be modules of which the program assigns an attribute.
    assigned: Vec<String>,
    /// The interpreter whose library is used, and its library directory once that is needed.
    cpython: Option<PathBuf>,
    library: std::cell::OnceCell<Option<PathBuf>>,
    version: std::cell::OnceCell<Option<(Value, Value)>>,
    /// Whether the Pillow that is ported here is installed, once known.
    pillow: std::cell::Cell<bool>,
    /// Whether there are no translations for `gettext`, once known.
    untranslated: std::cell::Cell<bool>,
    /// Whether the program has a `lazy import` of a Python file.
    lazy: bool,
    /// Whether the program changes `sys.path`.
    extends: bool,
    /// Of all modules.
    pub resources: super::resolve::Resources,
    logs: super::resolve::Logs,
    /// Whether a module has code worth compiling.
    pub jit_sites: bool,
}

impl Imports {
    pub fn get(&self, index: usize) -> Option<&Imported> {
        self.modules.get(index)
    }

    /// Whether `line` is in `CPython`'s library.
    pub fn in_library(&self, line: u32) -> bool {
        place(line).0.and_then(|index| self.get(index)).is_some_and(|module| module.library)
    }

    /// The modules' code, and where their variables start.
    pub fn bodies(&self) -> impl Iterator<Item = (&Module, usize)> {
        self.modules.iter().map(|module| (&*module.body, module.first))
    }

    pub fn submodules(&self) -> &[usize] {
        &self.submodules
    }

    /// A package of the project that is loaded, and its directory.
    fn package(&self, name: &str) -> Option<(&Imported, &str)> {
        let module = self.get(self.named(name)?)?;
        Some((module, module.file.strip_suffix("/__init__.py")?))
    }

    fn named(&self, name: &str) -> Option<usize> {
        self.modules.iter().position(|module| **module.name == *name)
    }

    fn library(&self) -> Option<&Path> {
        self.library.get_or_init(|| super::library::directory(self.cpython.as_deref()?)).as_deref()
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

/// Whether there is a module at `base`, a path without an ending, that is not written in Python.
fn foreign(base: &str) -> bool {
    let triplet =
        if cfg!(target_os = "macos") { "darwin".to_string() } else { format!("{}-linux-gnu", std::env::consts::ARCH) };
    [format!("cpython-315-{triplet}.so"), "abi3.so".into(), "abi3t.so".into(), "so".into()]
        .iter()
        .any(|suffix| Path::new(&format!("{base}.{suffix}")).exists())
}

/// The file of the package or module `name` in `directory`.
fn file_in(directory: &str, name: &str) -> R<Option<String>> {
    let base = format!("{directory}/{name}");
    let package = format!("{base}/__init__");
    let bases = if Path::new(&base).is_dir() { [Some(package), Some(base)] } else { [None, Some(base)] };
    for base in bases.into_iter().flatten() {
        if foreign(&base) {
            return unsupported(format!("module {name} is not written in Python"));
        }
        let file = format!("{base}.py");
        if Path::new(&file).is_file() {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

/// Whether `directory` may have the module or package that `module` is or is in.
pub fn is_local(directory: &Path, module: &str) -> bool {
    let top = module.split('.').next().unwrap_or(module);
    directory.join(format!("{top}.py")).exists() || directory.join(top).join("__init__.py").exists()
}

fn stamp(file: &str) -> (u64, Option<SystemTime>) {
    std::fs::metadata(file).map_or((0, None), |meta| (meta.len(), meta.modified().ok()))
}

impl Interp {
    /// Prepares the modules a program imports, or says why it cannot run natively.
    pub fn prepare_imports(&mut self, program: &Resolved, search: Option<&Path>, cpython: Option<&Path>) -> R<()> {
        self.imports.cpython = cpython.map(Path::to_path_buf);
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
        self.imports.assigned.extend(resolved.assigned.iter().cloned());
        if let Some(name) = resolved.unbound.first() {
            return unsupported(format!("name '{name}' is not provided natively"));
        }
        for import in &resolved.imports {
            let name = &*import.module;
            if super::modules::module_static(name).is_some() {
                self.available(name)?;
                if matches!(name, "warnings" | "logging") && self.warnings.library_calls.is_none() {
                    self.warnings.library_calls = Some(Vec::new());
                }
                if name == "logging" {
                    super::logging::start()?;
                }
                if let Some(member) = &import.member
                    && !super::modules::has_attr(name, member)
                {
                    if is_library_file(name) {
                        self.load_source(name, features)?;
                        continue;
                    }
                    return unsupported(format!("{name}.{member} is not provided natively"));
                }
                // It has no `parse` unless another import loaded that.
                if name == "urllib" && import.member.is_none() {
                    return unsupported(format!("module {name} is not provided natively"));
                }
            } else if !self.require(import, features)? {
                if !self.imports.extends {
                    return unsupported(format!("module {name} is not provided natively"));
                }
                features.user_attrs.extend(name.split('.').skip(1).map(Text::from));
                self.imports.pending.push(import.clone());
            }
        }
        let collections = |import: &super::resolve::Import| {
            &*import.module == MIXINS || &*import.module == "collections" && import.member.is_none()
        };
        // Better now than when the class is made, which may be after an effect.
        if resolved.bases.iter().any(|base| super::abcs::MIXINS.contains(&&**base))
            && resolved.imports.iter().any(collections)
        {
            self.load_source(MIXINS, features)?;
        }
        for name in &resolved.from_source {
            self.load_source(name, features)?;
        }
        if let Some(attribute) = &resolved.missing {
            return unsupported(format!("{attribute} is not provided natively"));
        }
        let version = |name: &str| matches!(name, "version_info" | "hexversion");
        if resolved
            .attrs
            .iter()
            .chain(resolved.imports.iter().filter_map(|import| import.member.as_ref()))
            .any(|name| version(name))
        {
            self.version()?;
        }
        features.add(resolved);
        self.imports.resources.add(resolved.resources);
        if self.imports.resources.can_show() {
            return unsupported("files that may stay open where a ResourceWarning shows");
        }
        self.imports.logs.add(resolved.logs);
        if self.imports.logs.unsupported() {
            return unsupported("logging with tracebacks, filters or classes of the program's own");
        }
        self.unassigned()
    }

    /// Fails if the program assigns an attribute of a module that is loaded.
    fn unassigned(&self) -> R<()> {
        let module = self.imports.assigned.iter().find(|name| self.imports.named(name).is_some());
        module.map_or(Ok(()), |name| unsupported(format!("assignment to an attribute of module {name}")))
    }

    /// Loads the module of an import, the packages it is in and the member if that is a module.
    /// Returns whether the first of them was found.
    fn require(&mut self, import: &Import, features: &mut Features) -> R<bool> {
        let name = &*import.module;
        for end in name.match_indices('.').map(|(at, _)| at).chain([name.len()]) {
            let Some(part) = name.get(..end) else { continue };
            if self.imports.named(part).is_some() || part != name && super::modules::module_static(part).is_some() {
                continue;
            }
            match self.find(part)? {
                Some(file) => self.load_module(part, file, features)?,
                None if part.contains('.') => return unsupported(format!("module {part} is not provided natively")),
                None => return Ok(false),
            };
        }
        if let Some(member) = &import.member
            && let Some((package, directory)) = self.imports.package(name)
        {
            let full = format!("{name}.{member}");
            if self.imports.named(&full).is_none() {
                // A directory of that name only matters if the package has no such variable.
                let defined = package.names.contains_key(member);
                let file = if defined { file_in(directory, member)? } else { self.find(&full)? };
                if let Some(file) = file {
                    self.load_module(&full, file, features)?;
                }
            }
        }
        Ok(true)
    }

    /// Loads the source of a library module that is partly built in as well.
    fn load_source(&mut self, name: &str, features: &mut Features) -> R<()> {
        if self.imports.named(name).is_none() {
            let Some(file) = self.find(name)? else { return unsupported(format!("the source of module {name}")) };
            self.load_module(name, file, features)?;
        }
        Ok(())
    }

    /// Fails if `import name` would not find the module that is built in here.
    fn available(&self, name: &str) -> R<()> {
        if name.starts_with("PIL") && !self.imports.pillow.get() {
            let directories = self.imports.library().map(super::library::packages);
            super::pillow::installed(&directories.unwrap_or_default())?;
            self.imports.pillow.set(true);
        }
        self.unshadowed(name)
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
        if name == MIXINS {
            let file = self.imports.library().map(|library| library.join("_collections_abc.py"));
            return Ok(file.and_then(|file| file.into_os_string().into_string().ok()));
        }
        if let Some((parent, name)) = name.rsplit_once('.').filter(|_| !is_library_file(name)) {
            let Some((_, directory)) = self.imports.package(parent) else { return Ok(None) };
            let file = file_in(directory, name)?;
            if file.is_none() && Path::new(&format!("{directory}/{name}")).is_dir() {
                return unsupported(format!("{parent}.{name} is a directory without __init__.py"));
            }
            return Ok(file);
        }
        let (directories, more) = self.imports.directories();
        for entry in directories {
            if let Some(file) = file_in(&directory(&entry)?, name)? {
                return Ok(Some(file));
            }
        }
        if is_library_file(name)
            && let Some(library) = self.imports.library().and_then(Path::to_str)
        {
            return Ok(Some(format!("{library}/{}.py", name.replace('.', "/"))));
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
        let library = self.imports.library().is_some_and(|library| Path::new(&file).starts_with(library));
        let failed = |reason: String| Ex::Unsupported(format!("module {name}: {reason}"));
        let source = crate::read_source(Path::new(&file)).map_err(|error| failed(error.to_string()))?;
        let source = if name == MIXINS { super::abcs::mixin_source(&source) } else { source };
        if source.lines().count() >= 1 << LINE_BITS {
            return unsupported("a module of that many lines");
        }
        if let Some(external) = super::leading_external_import(&source)
            && self.find(external.split('.').next().unwrap_or(external))?.is_none()
            && !self.imports.extends
        {
            return unsupported(format!("module {external} is not provided natively"));
        }
        let package =
            if file.ends_with("/__init__.py") { name } else { name.rsplit_once('.').map_or("", |(top, _)| top) };
        let module = super::parser::parse_module_at(&source, first_line | 1, library, package)
            .map_err(|(line, reason)| failed(format!("line {}: {reason}", place(line).1)))?;
        if !super::lexer::take_warnings().is_empty() {
            return Err(failed("a warning that depends on the bytecode cache".into()));
        }
        self.add_submodule(name, features)?;
        let first = self.globals.len();
        let mut resolved = super::resolve::resolve_at(&module, first, library).map_err(failed)?;
        self.add_globals(&resolved.globals);
        if !library && ["__getattr__", "__path__"].iter().any(|name| resolved.slots.contains_key(*name)) {
            return Err(failed("a module with its own __getattr__ or __path__".into()));
        }
        self.imports.modules.push(Imported {
            name: Box::leak(Box::new(&*Box::leak(Box::<str>::from(name)))),
            file,
            source,
            body: Rc::new(module),
            names: std::mem::take(&mut resolved.slots),
            first,
            state: State::Loaded,
            stamp,
            library,
        });
        if library {
            for import in &resolved.imports {
                self.unshadowed(&import.module)?;
            }
            // What a library module needs beyond what pr-ython has is found when it is used.
            features.has_classes = true;
        } else {
            self.check(&resolved, features)?;
        }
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

    /// Gives a package a variable for a module in it.
    fn add_submodule(&mut self, name: &str, features: &mut Features) -> R<()> {
        let Some((parent, name)) = name.rsplit_once('.') else { return Ok(()) };
        let Some(index) = self.imports.named(parent) else { return Ok(()) };
        let Some(package) = self.imports.modules.get_mut(index) else { return Ok(()) };
        let name = Text::from(name);
        let slot = if let Some(slot) = package.names.get(&name) {
            if self.native.is_some() || super::builtins::is_builtin_name(&name) {
                return unsupported(format!("a submodule {name} that takes the place of something else"));
            }
            index_of(*slot)
        } else {
            let slot = self.globals.len();
            let Ok(short) = u32::try_from(slot) else { return unsupported("too many variables") };
            package.names.insert(name.clone(), short);
            self.add_globals(std::slice::from_ref(&name));
            slot
        };
        self.imports.submodules.push(slot);
        features.user_attrs.push(name);
        Ok(())
    }

    /// Parses the body of a function of `CPython`'s library, for its first call.
    #[cold]
    pub fn parse_body(&mut self, def: &FuncDef) -> R<()> {
        let Some(later) = def.body.later() else { return Ok(()) };
        let module = place(later.line).0.and_then(|index| self.imports.modules.get_mut(index));
        let Some(module) = module else { return unsupported("a function without a module") };
        let failed = |reason: String| Ex::Unsupported(format!("{}() of the library: {reason}", def.name));
        let body = super::parser::parse_body(&module.source, later).map_err(|(_, reason)| failed(reason))?;
        if !super::lexer::take_warnings().is_empty() {
            return Err(failed("a warning that depends on the bytecode cache".into()));
        }
        def.body.fill(body);
        let added = super::resolve::resolve_body(def, &mut module.names, self.globals.len()).map_err(failed)?;
        self.add_globals(&added);
        Ok(())
    }

    fn add_native_code(&mut self, index: usize) {
        if let (Some(module), Some(native)) = (self.imports.get(index), &mut self.native) {
            native.add_module(&module.body, module.first, self.globals.len());
            native.add_changing(&self.imports.submodules);
        }
    }

    /// Looks for the modules not found so far, now that the program may have added to
    /// `sys.path`. Once it has changed something it can no longer go to `CPython`.
    pub fn settle_imports(&mut self) -> R<()> {
        while let Some(import) = self.imports.pending.pop() {
            self.require_now(&import)?;
        }
        Ok(())
    }

    fn require_now(&mut self, import: &Import) -> R<()> {
        let mut features = Features::default();
        if !self.require(import, &mut features)? {
            return unsupported(format!("module {} is not provided natively", import.module));
        }
        features.check()
    }

    fn load_now(&mut self, name: &str) -> R<usize> {
        self.require_now(&Import { module: name.into(), member: None })?;
        self.imports.named(name).ok_or_else(|| Ex::Unsupported(format!("import {name}")))
    }

    /// `import name`, run by the program.
    pub fn import(&mut self, name: &str) -> R<Value> {
        if let Some(module) = super::modules::module_static(name) {
            if self.imports.extends {
                self.available(name)?;
            }
            if is_library_file(name) && (self.imports.named(name).is_some() || self.imports.in_library(self.line())) {
                // What is not built in comes from the source.
                self.import_file(name)?;
            }
            return Ok(Value::Module(module));
        }
        if ABSENT.contains(&name) && self.imports.in_library(self.line()) {
            return Err(Self::exc(ExcKind::ModuleNotFoundError, format!("No module named '{name}'")));
        }
        self.import_file(name)
    }

    /// What `import head.rest as name` binds: the attribute of an attribute, not the module itself.
    pub fn imported_as(&self, head: &str, rest: &str, whole: Value) -> R<Value> {
        let Some((package, _)) = self.imports.package(head) else { return Ok(whole) };
        rest.split('.').try_fold(Value::Module(package.name), |module, name| self.import_member(&module, name))
    }

    /// Imports those of `names` that `from package import names` finds as modules in the package.
    pub fn import_submodules<'a>(&mut self, package: &str, names: impl Iterator<Item = &'a str>) -> R<()> {
        if self.imports.package(package).is_none() {
            return Ok(());
        }
        for name in names {
            if self.holds(package, name) {
                continue;
            }
            let full = format!("{package}.{name}");
            if self.imports.named(&full).is_some() || self.find(&full)?.is_some() {
                self.import_file(&full)?;
            }
        }
        Ok(())
    }

    /// Whether a module of the project has this attribute now.
    fn holds(&self, module: &str, name: &str) -> bool {
        let module = self.imports.named(module).and_then(|index| self.imports.get(index));
        let slot = module.and_then(|module| module.names.get(name));
        slot.and_then(|slot| self.globals.get(index_of(*slot))).is_some_and(|value| !matches!(value, Value::Undef))
    }

    fn import_file(&mut self, name: &str) -> R<Value> {
        if let Some((parent, _)) = name.rsplit_once('.')
            && super::modules::module_static(parent).is_none()
        {
            self.import_file(parent)?;
        }
        let index = match self.imports.named(name) {
            Some(index) => index,
            None => self.load_now(name)?,
        };
        let (module, state) = match self.imports.get(index) {
            Some(module) => (module.name, module.state),
            None => return unsupported(format!("import {name}")),
        };
        if matches!(state, State::Loaded | State::Lazy) {
            self.run_imported(index)?;
        }
        Ok(Value::Module(module))
    }

    /// Runs the source of these classes of `collections.abc`, and replaces each by what `complete`
    /// makes of it.
    pub fn run_mixins(&mut self, names: &[&str], complete: impl Fn(&str, &ClassObj) -> Value) -> R<()> {
        let index = self.imports.named(MIXINS).map_or_else(|| self.load_now(MIXINS), Ok)?;
        self.run_imported(index)?;
        for name in names {
            let slot = self.imports.get(index).and_then(|module| module.names.get(*name));
            let Some(Value::Class(class)) = slot.and_then(|slot| self.globals.get_mut(index_of(*slot))) else {
                return unsupported(format!("the source of collections.abc.{name}"));
            };
            let completed = complete(name, class);
            if let Some(global) = slot.and_then(|slot| self.globals.get_mut(index_of(*slot))) {
                *global = completed;
            }
        }
        Ok(())
    }

    /// `lazy import name` of a Python file, which runs when the program first uses it.
    pub fn import_lazily(&mut self, name: &str) -> R<Option<Value>> {
        if super::modules::module_static(name).is_some() {
            return Ok(None);
        }
        let known = self.imports.named(name);
        let index = if let Some(index) = known { index } else { self.load_now(name)? };
        let Some(module) = self.imports.modules.get_mut(index) else { return Ok(None) };
        if module.state == State::Loaded {
            module.state = State::Lazy;
            self.imports.lazy = true;
        }
        Ok(Some(Value::Module(module.name)))
    }

    /// Runs `module` if it was imported lazily and not used so far.
    pub fn finish_lazy_import(&mut self, module: &str) -> R<()> {
        if !self.imports.lazy || super::modules::module_static(module).is_some() {
            return Ok(());
        }
        let state = self.imports.named(module).and_then(|index| self.imports.get(index)).map(|module| module.state);
        if state == Some(State::Lazy) { self.import(module).map(|_| ()) } else { Ok(()) }
    }

    /// Fails if `gettext` may find translations. It looks in the installation's directory for the
    /// languages the environment names.
    pub fn no_message_catalog(&self) -> R<()> {
        if self.imports.untranslated.get() {
            return Ok(());
        }
        let Some(prefix) = self.imports.library().and_then(|library| library.parent()?.parent()) else {
            return unsupported("the installation's translations");
        };
        let directory = prefix.join("share/locale");
        let languages = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].into_iter().filter_map(std::env::var_os);
        for language in languages.filter_map(|languages| languages.into_string().ok()) {
            for language in language.split(':').filter(|language| !language.is_empty()) {
                let short = |end: char| language.split(end).next().unwrap_or(language);
                for name in [language, short('.'), short('@'), short('_')] {
                    if directory.join(name).join("LC_MESSAGES/messages.mo").exists() {
                        return unsupported("messages translated by gettext");
                    }
                }
            }
        }
        self.imports.untranslated.set(true);
        Ok(())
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
                && let Some(global) = self.globals.get_mut(index_of(*slot))
            {
                *global = value;
            }
        }
        self.set_state(index, State::Running);
        self.stack.push(("<module>", 0));
        let result = self.block(&body.body, &mut Frame::empty());
        self.stack.pop();
        match result {
            Ok(_) => {
                self.set_state(index, State::Done);
                self.bind_submodule(index);
            }
            Err(error) => {
                // The next import starts over, with a module that has no variables yet.
                self.set_state(index, State::Loaded);
                let slots = self
                    .imports
                    .get(index)
                    .map_or_else(Vec::new, |module| module.names.values().copied().map(index_of).collect());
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

    /// Makes a module that has been imported an attribute of its package.
    fn bind_submodule(&mut self, index: usize) {
        let Some(module) = self.imports.get(index).map(|module| module.name) else { return };
        let Some((parent, name)) = module.rsplit_once('.') else { return };
        let Some((package, _)) = self.imports.package(parent) else { return };
        if let Some(slot) = package.names.get(name)
            && let Some(global) = self.globals.get_mut(index_of(*slot))
        {
            *global = Value::Module(module);
        }
    }

    fn set_state(&mut self, index: usize, state: State) {
        if let Some(module) = self.imports.modules.get_mut(index) {
            module.state = state;
        }
    }

    /// `module.name` of a module that is a Python file.
    pub fn imported_attr(&self, module: &str, name: &str) -> R<Value> {
        let Some(module) = self.imports.named(module).and_then(|index| self.imports.get(index)) else {
            return if self.imports.in_library(self.line()) {
                library_attr(module, name)
            } else {
                unsupported(format!("{module}.{name}"))
            };
        };
        match module.names.get(name).and_then(|slot| self.globals.get(index_of(*slot))) {
            Some(Value::Undef) | None if name.starts_with("__") || **module.name == *MIXINS => {
                unsupported(format!("{}.{name}", module.name))
            }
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
        if self.imports.package(module).is_some() && !self.holds(module, name) {
            // A module may not be an attribute yet while it runs.
            let found = self.imports.named(&format!("{module}.{name}")).and_then(|index| self.imports.get(index));
            if let Some(found) = found.filter(|found| matches!(found.state, State::Running | State::Done)) {
                return Ok(Value::Module(found.name));
            }
        }
        super::modules::module_attr(self, module, name).map_err(|error| match error {
            Ex::Py(_) => {
                let file = self.imports.named(module).and_then(|index| self.imports.get(index));
                let file = file.map_or("", |module| &module.file);
                Self::exc_inexact(ExcKind::ImportError, format!("cannot import name '{name}' from '{module}' ({file})"))
            }
            error @ Ex::Unsupported(_) => error,
        })
    }

    /// `sys.executable`: the interpreter that would run the program otherwise.
    pub fn executable(&self) -> R<Value> {
        let path = self.imports.cpython.as_deref().and_then(Path::to_str);
        let path = path.filter(|path| path.starts_with('/') && !cfg!(target_os = "macos"));
        path.map_or_else(|| unsupported("sys.executable"), |path| Ok(Value::str(path)))
    }

    /// Whether the interpreter that would run the program otherwise finds a source valid.
    pub fn asks_cpython(&self, source: &str, parses: bool) -> bool {
        let cpython = self.imports.cpython.as_deref();
        cpython.is_some_and(|cpython| super::syntax::compiles(cpython, source, parses).unwrap_or(false))
    }

    /// `sys.version_info` and `sys.hexversion`.
    pub fn version(&self) -> R<(Value, Value)> {
        let version = self.imports.version.get_or_init(|| super::named::version(self.imports.library()?));
        version.clone().ok_or_else(|| Ex::Unsupported("the version of the reference interpreter".into()))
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

/// What only `CPython`'s own library may read, in the ways it does.
fn library_attr(module: &str, name: &str) -> R<Value> {
    Ok(match (module, name) {
        ("types", "GenericAlias") => Value::Builtin(&"types.GenericAlias"),
        ("sys", "hash_info") => {
            let fields = [("modulus", (1 << 61) - 1), ("inf", 314_159), ("nan", 0), ("imag", 1_000_003)];
            let fields = fields.map(|(name, value)| (Text::from(name), Value::Int(value)));
            Value::Obj(Rc::new(super::objects::Obj::Namespace(Vec::from(fields).into())))
        }
        ("sys", "modules") => {
            let program = super::objects::Obj::Namespace(vec![("__spec__".into(), Value::None)].into());
            let mut modules = super::value::Map::default();
            modules.insert(super::value::Key(Value::str("__main__")), Value::Obj(Rc::new(program)));
            Value::dict(modules)
        }
        _ => return unsupported(format!("{module}.{name}")),
    })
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
