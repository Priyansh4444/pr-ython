//! Imports of Python files: the modules and packages of the program's own project, next to the
//! script or in directories it adds to `sys.path`.
//!
//! A module is read, parsed and checked before the program has any effect, so that one pr-ython
//! cannot run still goes to `CPython`. Its body runs where the program imports it. The variables
//! of all modules share one table of globals, each module with its own range, and line numbers
//! carry the module they are in.

use super::ast::{Expr, FuncDef, Module, Name, Stmt, StmtKind};
use super::installed::{Installed, Unsure};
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
pub(super) const LIBRARY: &[&str] = &[
    "_markupbase",
    "argparse",
    "colorsys",
    "fractions",
    "graphlib",
    "html.entities",
    "html.parser",
    "ipaddress",
    "numbers",
    "PIL.ExifTags",
    "PIL.ImageColor",
    "PIL.ImageDraw",
    "PIL.ImageEnhance",
    "PIL.ImageFilter",
    "PIL.ImageFont",
    "PIL.ImageOps",
    "PIL.ImagePalette",
    "PIL.ImageStat",
    "PIL.ImageText",
    "PIL._util",
    "shlex",
    "textwrap",
    "urllib.parse",
    "uuid",
    "wave",
];

/// The module that `CPython` has in `_collections_abc.py`, of which some classes come from there.
pub(super) const MIXINS: &str = "collections.abc";

/// Modules of other systems, which the library tries to import.
const ABSENT: &[&str] = &["_uuid", "_winapi", "_wmi", "msvcrt", "nt", "winreg"];

/// Whether `name` runs from the source in `CPython`'s library.
pub fn is_library_file(name: &str) -> bool {
    LIBRARY.contains(&name)
}

/// The module `name` in the package `package` that runs from its source, if that is one built in here.
pub fn library_file_in(package: &str, name: &str) -> Option<&'static str> {
    let inside = |module: &&&str| module.split_once('.') == Some((package, name));
    LIBRARY.iter().find(inside).copied().filter(|_| package == "PIL")
}

/// The bits of a line number that are the line. Those above are the module, 0 for the program.
const LINE_BITS: u32 = 20;
const MODULE_LIMIT: usize = 1 << (32 - LINE_BITS);

/// Splits a line number into the index of its module, if it is not the program, and the line.
pub fn place(line: u32) -> (Option<usize>, u32) {
    let module = usize::try_from(line >> LINE_BITS).ok().and_then(|module| module.checked_sub(1));
    (module, line & ((1 << LINE_BITS) - 1))
}

/// The bits that all line numbers of a module have.
fn first_line(index: usize) -> R<u32> {
    let module = index.checked_add(1).filter(|module| *module < MODULE_LIMIT);
    let line = module.and_then(|module| u32::try_from(module << LINE_BITS).ok());
    line.ok_or_else(|| Ex::Unsupported("too many modules".into()))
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
    /// Whether the program chose the file itself, without a search for the name.
    chosen: bool,
}

#[derive(Default)]
pub struct Imports {
    /// `sys.path`: a list in which `None` stands for the library's directories.
    path: Option<Value>,
    modules: Vec<Imported>,
    /// Modules that are not in the directories searched at the start of a program that adds more.
    pending: Vec<Import>,
    /// Variables that change from outside of their modules: those of packages that hold submodules
    /// once those are imported, and those that another module assigns.
    submodules: Vec<usize>,
    /// How often the program still runs a file as a module or code that it makes, at most.
    awaited: usize,
    /// Where the variables of the program are, if code that it makes can use them.
    program: Option<Slots>,
    /// What the modules so far use and define.
    features: Features,
    /// Attributes that are assigned, of what may be modules.
    assigned: Vec<(String, Text)>,
    /// The interpreter whose library is used, and its library directory once that is needed.
    cpython: Option<PathBuf>,
    library: std::cell::OnceCell<Option<PathBuf>>,
    version: std::cell::OnceCell<Option<(Value, Value)>>,
    version_text: std::cell::OnceCell<Option<Value>>,
    /// Whether the Pillow that is ported here is installed, once known.
    pillow: std::cell::Cell<bool>,
    numpy: std::cell::Cell<bool>,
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

impl Imported {
    pub fn body(&self) -> &Module {
        &self.body
    }
}

impl Imports {
    pub fn get(&self, index: usize) -> Option<&Imported> {
        self.modules.get(index)
    }

    /// Whether `line` is in `CPython`'s library.
    pub fn in_library(&self, line: u32) -> bool {
        self.module_of(line).is_some_and(|module| module.library)
    }

    /// The module that a line is in, unless it is the program.
    pub fn module_of(&self, line: u32) -> Option<&Imported> {
        place(line).0.and_then(|index| self.get(index))
    }

    /// Whether code that the program makes can use its variables.
    pub const fn shares_variables(&self) -> bool {
        self.program.is_some()
    }

    /// The variables of the program, if code that it makes can use them.
    pub const fn program(&self) -> Option<&Slots> {
        self.program.as_ref()
    }

    /// The variables of a module.
    pub fn variables(&self, index: usize) -> Vec<(Text, u32)> {
        let names = self.get(index).map(|module| module.names.iter());
        names.into_iter().flatten().map(|(name, slot)| (name.clone(), *slot)).collect()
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

    /// What the interpreter finds, if that can be told from its directories.
    fn installed(&self) -> Option<Installed> {
        let Some(Value::List(path)) = &self.path else { return None };
        let path = path.borrow();
        let entries = path.iter().filter_map(|entry| if let Value::Str(entry) = entry { Some(entry) } else { None });
        let program = entries.map(|entry| directory(entry).ok().map(PathBuf::from)).collect::<Option<Vec<_>>>()?;
        Installed::new(program.into_iter(), self.library()?)
    }

    /// Whether the interpreter finds no module or package with the first part of this name.
    fn lacks(&self, name: &str) -> bool {
        self.installed().is_some_and(|installed| installed.lacks(name.split('.').next().unwrap_or(name)))
    }

    /// The module that a traceback proposes instead of one that is missing, if that is certain.
    pub fn closest(&self, missing: &str) -> Result<Option<String>, Unsure> {
        self.installed().ok_or(Unsure)?.closest(missing)
    }

    /// The directories searched before the library's, and those searched after them.
    fn directories(&self) -> (Vec<String>, Vec<String>) {
        let Some(Value::List(path)) = &self.path else { return (Vec::new(), Vec::new()) };
        let path = path.borrow();
        let library = path.iter().position(|entry| matches!(entry, Value::None)).unwrap_or(path.len());
        // `CPython` skips entries of other types.
        let texts = |entries: &[Value]| {
            let text = |entry: &Value| if let Value::Str(entry) = entry { Some(entry.to_string()) } else { None };
            entries.iter().filter_map(text).collect()
        };
        path.split_at_checked(library).map(|(before, after)| (texts(before), texts(after))).unwrap_or_default()
    }

    /// Whether the interpreter has no such module installed.
    fn is_not_installed(&self, name: &str) -> bool {
        let installed = self.library().and_then(|library| Installed::new(std::iter::empty(), library));
        installed.is_some_and(|installed| installed.lacks(name))
    }
}

pub fn missing(name: &str) -> Ex {
    let message = Value::string(format!("No module named '{name}'"));
    let mut error = super::value::ExcObj::new(ExcKind::ModuleNotFoundError, vec![message.clone()], true);
    error.attrs = vec![("name", Value::str(name)), ("path", Value::None), ("msg", message)];
    Ex::Py(Rc::new(error))
}

/// Whether the interpreter would not find `module` from a program run this way.
pub fn is_missing(module: &str, mode: &super::Mode, cpython: Option<&Path>) -> bool {
    let Some(directory) = script_directory(mode).and_then(|directory| directory.into_os_string().into_string().ok())
    else {
        return false;
    };
    let path = Some(Value::list(vec![Value::string(directory), Value::None]));
    Imports { path, cpython: cpython.map(Path::to_path_buf), ..Imports::default() }.lacks(module)
}

/// The position of the first statement of a program that must fail, since it imports a module that
/// is not there. What follows never runs.
pub fn last_statement(program: &mut Module, mode: &super::Mode, cpython: Option<&Path>) -> Option<usize> {
    let missing = |module: &Text| {
        super::modules::module_static(module).is_none() && !is_library_file(module) && is_missing(module, mode, cpython)
    };
    for (position, statement) in program.body.iter_mut().enumerate() {
        let fails = match &statement.kind {
            StmtKind::Import(names, false) => names.iter().any(|(module, ..)| missing(module)),
            StmtKind::ImportFrom(module, _) => missing(module),
            StmtKind::Expr(Expr::Const(_)) | StmtKind::Def(..) => false,
            // Anything else might make the module.
            _ => return None,
        };
        if fails {
            name_star(statement);
            return Some(position);
        }
    }
    None
}

/// Makes `from module import *` a plain import, which fails the same way when there is no such module.
pub fn name_star(statement: &mut Stmt) {
    if let StmtKind::ImportFrom(module, names) = &statement.kind
        && names.is_empty()
    {
        statement.kind = StmtKind::Import(vec![(module.clone(), Name::new(module.clone()), false)], false);
    }
}

/// The directory `sys.path` names, as the module's `__file__` shows it.
pub fn directory(entry: &str) -> R<String> {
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
pub fn file_in(directory: &str, name: &str) -> R<Option<String>> {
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

/// What changes in the sources of library modules, which then say the same with what there is here.
const EDITS: &[(&str, &[(&str, &str)])] = &[
    // The one tag it needs, without a class of all of them.
    ("PIL.ImageOps", &[("import ExifTags, Image,", "import Image,"), ("ExifTags.Base.Orientation", "0x0112")]),
    (
        "PIL.ImagePalette",
        &[
            // Only for `load`, which reads files of other programs.
            ("GimpGradientFile, GimpPaletteFile, ImageColor, PaletteFile", "ImageColor"),
            ("\nimport array\n", "\n\n"),
            ("array.array(\"B\", self.palette)", "bytes(self.palette)"),
            ("arr.tobytes()", "arr"),
        ],
    ),
    (
        "urllib.parse",
        &[
            // Few addresses need this module.
            ("\nimport ipaddress\n", "\n\n"),
            (" ip = ipaddress.", " import ipaddress; ip = ipaddress."),
            // Without it, the attribute reads as false.
            ("    result._keep_empty = missing", "    if missing_as_none: result._keep_empty = missing"),
        ],
    ),
    (
        "wave",
        &[
            ("    def __del__(self):\n        self.close()\n", "\n\n"),
            // What the end of the object does if the program does not close it.
            ("(f, 'wb')\n", "(f, 'wb'); import atexit; atexit.register(self.close)\n"),
        ],
    ),
    ("uuid", &[("@_simple_enum(Enum)\nclass SafeUUID:", "\nclass SafeUUID(Enum):"), ("Enum, _simple_enum", "Enum")]),
];

/// The part of a module's source that is not built in.
pub(super) fn needed(module: &str, mut source: String) -> String {
    if module == MIXINS {
        return super::abcs::mixin_source(&source);
    }
    if module == "html.entities" && super::html::entities_source(&source) {
        return super::html::ENTITIES_STUB.to_string();
    }
    let end = match module {
        "urllib.parse" => source.find("\n_hexdig = "),
        "PIL.ImagePalette" => source.find("\ndef load("),
        _ => None,
    };
    source.truncate(end.unwrap_or(source.len()));
    for (from, to) in EDITS.iter().filter(|(name, _)| *name == module).flat_map(|(_, edits)| *edits) {
        source = source.replace(from, to);
    }
    source
}

fn stamp(file: &str) -> (u64, Option<SystemTime>) {
    std::fs::metadata(file).map_or((0, None), |meta| (meta.len(), meta.modified().ok()))
}

/// A module that the interpreter finds, and its file if that is known.
pub struct Found {
    pub file: Option<PathBuf>,
}

impl Interp {
    /// Prepares the modules a program imports, or says why it cannot run natively.
    pub fn prepare_imports(&mut self, program: &mut Resolved, search: Option<&Path>, cpython: Option<&Path>) -> R<()> {
        self.imports.cpython = cpython.map(Path::to_path_buf);
        self.imports.extends = program.system.extends_path;
        if let Some(directory) = search {
            let Some(directory) = directory.to_str() else { return unsupported("the script directory's name") };
            self.imports.path = Some(Value::list(vec![Value::str(directory), Value::None]));
        }
        self.imports.program = program.made.shares.then(|| std::mem::take(&mut program.slots));
        let mut features = Features::default();
        self.check(program, &mut features)?;
        self.imports.features = features;
        self.imports.awaited = program.made.runs.saturating_add(usize::from(program.attrs.contains("exec_module")));
        self.check_attributes()
    }

    /// Fails if an attribute is used that no module defines, as soon as all modules are known.
    fn check_attributes(&self) -> R<()> {
        if self.imports.pending.is_empty() && self.imports.awaited == 0 {
            self.imports.features.check()
        } else {
            Ok(())
        }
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
                    let source = if is_library_file(name) { Some(name) } else { library_file_in(name, member) };
                    if let Some(source) = source {
                        self.load_source(source, features)?;
                        continue;
                    }
                    return unsupported(format!("{name}.{member} is not provided natively"));
                }
                // It has no `parse` unless another import loaded that.
                if name == "urllib" && import.member.is_none() {
                    return unsupported(format!("module {name} is not provided natively"));
                }
            } else if !self.require(import, features)? {
                if !self.imports.extends && self.imports.lacks(name) {
                    continue;
                }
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
        if resolved.system.shows_version {
            self.version_text()?;
        }
        let members = resolved.imports.iter().filter_map(|import| import.member.as_ref());
        for name in resolved.attrs.iter().chain(members) {
            match &**name {
                "version_info" | "hexversion" => drop(self.version()?),
                _ => {}
            }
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
        self.open_variables()
    }

    /// Notes which variables of the modules that are loaded change from outside.
    fn open_variables(&mut self) -> R<()> {
        for (module, name) in &self.imports.assigned {
            let Some(module) = self.imports.named(module).and_then(|index| self.imports.get(index)) else { continue };
            let slot = module
                .names
                .get(name)
                .filter(|_| !module.library && (self.native.is_none() || module.state == State::Loaded));
            let Some(slot) = slot else {
                return unsupported(format!("assignment to an attribute of module {}", module.name));
            };
            let slot = index_of(*slot);
            if !self.imports.submodules.contains(&slot) {
                self.imports.submodules.push(slot);
            }
        }
        Ok(())
    }

    /// `module.name = value`.
    pub fn set_module_attr(&mut self, module: &str, name: &Text, value: Value) -> R<()> {
        if (module, &**name) == ("sys", "argv") {
            self.argv = value;
            return Ok(());
        }
        let found = self.imports.named(module).and_then(|index| self.imports.get(index));
        let slot = found.filter(|found| !found.library).and_then(|found| found.names.get(name)).copied();
        let Some(slot) = slot.filter(|slot| self.imports.submodules.contains(&index_of(*slot))) else {
            return unsupported(format!("assignment to an attribute of module {module}"));
        };
        self.set_slot(slot, Some(value));
        Ok(())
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
        if name.starts_with("numpy") && !self.imports.numpy.get() {
            let directories = self.imports.library().map(super::library::packages);
            super::numpy::installed(&directories.unwrap_or_default())?;
            super::enums::mix();
            self.imports.numpy.set(true);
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
        let find = |entries: Vec<String>| {
            let mut found =
                entries.iter().map(|entry| directory(entry).and_then(|directory| file_in(&directory, name)));
            found.find(|file| !matches!(file, Ok(None))).unwrap_or(Ok(None))
        };
        let (before, after) = self.imports.directories();
        if let Some(file) = find(before)? {
            return Ok(Some(file));
        }
        if name.starts_with("PIL.") {
            self.available(name)?;
            let file = super::pillow::package().and_then(|package| package.parent()?.to_str());
            return Ok(file.map(|directory| format!("{directory}/{}.py", name.replace('.', "/"))));
        }
        if is_library_file(name)
            && let Some(library) = self.imports.library().and_then(Path::to_str)
        {
            return Ok(Some(format!("{library}/{}.py", name.replace('.', "/"))));
        }
        match find(after)? {
            Some(_) if !self.imports.is_not_installed(name) => {
                unsupported(format!("module {name} in a directory searched last may be installed as well"))
            }
            file => Ok(file),
        }
    }

    /// Reads a module and everything it imports. Nothing of it runs yet.
    fn load_module(&mut self, name: &str, file: String, features: &mut Features) -> R<usize> {
        let index = self.imports.modules.len();
        let first_line = first_line(index)?;
        let stamp = stamp(&file);
        let library = self.imports.library().is_some_and(|library| Path::new(&file).starts_with(library))
            || is_library_file(name);
        let failed = |reason: String| Ex::Unsupported(format!("module {name}: {reason}"));
        let source = crate::read_source(Path::new(&file)).map_err(|error| failed(error.to_string()))?;
        let source = needed(name, source);
        if source.lines().count() >= 1 << LINE_BITS {
            return unsupported("a module of that many lines");
        }
        if let Some(external) = super::leading_external_import(&source)
            && self.find(external.split('.').next().unwrap_or(external))?.is_none()
            && !self.imports.extends
            && !self.imports.lacks(external)
        {
            return unsupported(format!("module {external} is not provided natively"));
        }
        let package =
            if file.ends_with("/__init__.py") { name } else { name.rsplit_once('.').map_or("", |(top, _)| top) };
        let parsed = library.then(|| super::freeze::restore(name, &source, first_line)).flatten();
        let mut module = if let Some(module) = parsed {
            module
        } else {
            super::parser::parse_module_at(&source, first_line | 1, library, package)
                .map_err(|(line, reason)| failed(format!("line {}: {reason}", place(line).1)))?
        };
        if !super::lexer::take_warnings().is_empty() {
            return Err(failed("a warning that depends on the bytecode cache".into()));
        }
        let (mut directories, after) = self.imports.directories();
        directories.extend(after);
        super::stars::fill(&mut module.body, &mut directories, 0)?;
        self.add_submodule(name, features)?;
        let first = self.globals.len();
        let mut resolved = super::resolve::resolve_at(&module, Slots::default(), first, library).map_err(failed)?;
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
            chosen: false,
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

    /// Reads code that the program made, with these variables. It is one expression if it
    /// `evaluates` to something.
    pub fn load_made(&mut self, made: &super::execute::Made, names: Slots, shared: bool) -> R<usize> {
        self.imports.awaited = self.imports.awaited.saturating_sub(1);
        let index = self.imports.modules.len();
        let first_line = first_line(index)?;
        let failed = |reason: String| Ex::Unsupported(format!("code that the program makes: {reason}"));
        let module = super::parser::parse_module_at(&made.source, first_line | 1, false, "")
            .map_err(|(_, reason)| failed(reason))?;
        if !super::lexer::take_warnings().is_empty() {
            return Err(failed("a warning about an escape".into()));
        }
        let expression = matches!(module.body.as_slice(), [super::ast::Stmt { kind: StmtKind::Expr(_), .. }]);
        if made.evaluates && (!expression || made.source.contains(';')) {
            return Err(failed("no expression".into()));
        }
        let first = self.globals.len();
        let mut resolved = super::resolve::resolve_at(&module, names, first, false).map_err(failed)?;
        // Functions could change variables later, which a dictionary would not show.
        if resolved.made.runs > 0 || !shared && made.source.contains("global") {
            return Err(failed("more of such code, or a function that assigns variables".into()));
        }
        self.add_globals(&resolved.globals);
        self.imports.modules.push(Imported {
            name: if shared { &"__main__" } else { &"builtins" },
            file: made.file.to_string(),
            source: String::new(),
            body: Rc::new(module),
            names: std::mem::take(&mut resolved.slots),
            first,
            state: State::Loaded,
            stamp: (0, None),
            library: false,
            chosen: true,
        });
        let mut features = std::mem::take(&mut self.imports.features);
        let checked = self.check(&resolved, &mut features);
        self.imports.features = features;
        checked?;
        self.check_attributes()?;
        if self.native.is_some() {
            self.add_native_code(index);
        }
        Ok(index)
    }

    /// Runs code that the program made, and gives its value if it is an expression.
    pub fn run_made(&mut self, index: usize, evaluates: bool) -> R<Value> {
        let Some(body) = self.imports.get(index).map(|module| module.body.clone()) else {
            return unsupported("unknown code");
        };
        self.set_state(index, State::Done);
        self.stack.push(("<module>", 0));
        let mut frame = Frame::empty();
        let result = match body.body.first() {
            Some(statement) if evaluates && let StmtKind::Expr(expression) = &statement.kind => {
                self.set_line(statement.line);
                self.eval(expression, &mut frame).map_err(|error| self.leave(statement, error))
            }
            _ => self.block(&body.body, &mut frame).map(|_| Value::None),
        };
        self.stack.pop();
        result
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
            if !self.imports.lacks(&import.module) {
                self.require_now(&import)?;
            }
            self.check_attributes()?;
        }
        if self.imports.awaited == 0 { Ok(()) } else { unsupported("an effect before code that is not known yet") }
    }

    /// Reads the file that the program is about to run as the module `name`.
    pub fn choose_file(&mut self, name: &str, file: &str) -> R<()> {
        if super::modules::module_static(name).is_some()
            || self.imports.named(name).is_some()
            || name == "__main__"
            || name.contains('.')
        {
            return unsupported(format!("a file run as module {name}"));
        }
        self.imports.awaited = self.imports.awaited.saturating_sub(1);
        let mut features = std::mem::take(&mut self.imports.features);
        let loaded = if Path::new(file).exists() {
            self.load_module(name, file.to_string(), &mut features).map(Some)
        } else {
            // Which attributes it would have, the program does not get to ask.
            features.has_classes = true;
            Ok(None)
        };
        self.imports.features = features;
        if let Some(module) = loaded?.and_then(|index| self.imports.modules.get_mut(index)) {
            module.chosen = true;
        }
        self.check_attributes()
    }

    /// Runs the file that the program chose for the module `name`.
    pub fn run_file(&mut self, name: &str, file: &str) -> R<()> {
        let index = self.imports.named(name).filter(|_| Path::new(file).exists());
        let Some(index) = index else {
            let error = std::io::Error::from_raw_os_error(libc::ENOENT);
            return Err(super::library::inside(Self::os_error(&error, file), super::loading::NO_FILE));
        };
        if self.imports.get(index).is_none_or(|module| !module.chosen || module.state != State::Loaded) {
            return unsupported("a module that runs again");
        }
        self.run_imported(index).map_err(|error| super::library::inside(error, &[]))
    }

    /// What `importlib.util.find_spec(name)` finds.
    pub fn locate(&self, name: &str) -> R<Option<Found>> {
        let installed = self.imports.installed().filter(|_| !name.starts_with('_') && name.is_ascii());
        let Some(installed) = installed else { return unsupported("where the interpreter finds modules") };
        if installed.lacks(name) {
            return Ok(None);
        }
        let own = self.imports.library();
        let file = installed.file(name).filter(|file| {
            own.is_some_and(|own| !file.starts_with(own) || file.starts_with(own.join("site-packages")))
        });
        Ok(Some(Found { file }))
    }

    /// `__file__` of an installed package.
    pub fn file_of(&self, package: &str) -> R<Value> {
        let file = self.locate(package)?.and_then(|found| found.file).and_then(|file| Some(file.to_str()?.to_owned()));
        file.map(Value::string).ok_or_else(|| Ex::Unsupported(format!("the file of {package}")))
    }

    fn require_now(&mut self, import: &Import) -> R<()> {
        let mut features = std::mem::take(&mut self.imports.features);
        let found = self.require(import, &mut features);
        self.imports.features = features;
        if !found? {
            return unsupported(format!("module {} is not provided natively", import.module));
        }
        self.check_attributes()
    }

    fn load_now(&mut self, name: &str) -> R<usize> {
        if self.imports.lacks(name) {
            return Err(missing(name));
        }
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
            return Err(missing(name));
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
        let is_package = self.imports.package(package).is_some();
        for name in names {
            if let Some(module) = library_file_in(package, name) {
                self.import_file(module)?;
            }
            if !is_package {
                continue;
            }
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
        let same = module.chosen || self.find(module.name)?.as_ref() == Some(&module.file);
        if !same || stamp(&module.file) != module.stamp {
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
        let stub = self.imports.get(index).is_some_and(|module| {
            *module.name == "html.entities" && module.source == super::html::ENTITIES_STUB
        });
        let result = if stub {
            self.bind_entity_tables(index).map(|()| super::interp::Flow::Normal)
        } else {
            self.block(&body.body, &mut Frame::empty())
        };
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

    /// Binds the tables of `html.entities` without walking the assignments in its source.
    fn bind_entity_tables(&mut self, index: usize) -> R<()> {
        let Some(module) = self.imports.get(index) else { return unsupported("an unknown module") };
        let slots: Vec<_> = super::html::entity_bindings()
            .into_iter()
            .filter_map(|(name, value)| module.names.get(name).copied().map(|slot| (slot, value)))
            .collect();
        for (slot, value) in slots {
            if let Some(global) = self.globals.get_mut(index_of(slot)) {
                *global = value;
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

    /// The variables of a module of the program.
    pub fn names_in(&self, module: &str) -> Option<Vec<String>> {
        let module = self.imports.named(module).and_then(|index| self.imports.get(index))?;
        let bound = |slot: &u32| self.globals.get(index_of(*slot)).is_some_and(|value| !matches!(value, Value::Undef));
        let names = module.names.iter().filter(|(_, slot)| bound(slot)).map(|(name, _)| name.to_string());
        (!module.library).then(|| names.collect())
    }

    /// `module.name` of a module that is a Python file.
    pub fn imported_attr(&self, module: &str, name: &str) -> R<Value> {
        let Some(module) = self.imports.named(module).and_then(|index| self.imports.get(index)) else {
            let submodule = library_file_in(module, name).and_then(|name| self.imports.named(name));
            return match submodule.and_then(|index| self.imports.get(index)) {
                Some(submodule) => Ok(Value::Module(submodule.name)),
                None if self.imports.in_library(self.line()) => library_attr(module, name),
                None => unsupported(format!("{module}.{name}")),
            };
        };
        match module.names.get(name).and_then(|slot| self.globals.get(index_of(*slot))) {
            Some(Value::Undef) | None if name.starts_with("__") || module.library => {
                unsupported(format!("{}.{name}", module.name))
            }
            Some(Value::Undef) | None if module.state != State::Done => {
                unsupported(format!("an attribute of the partially initialized module {}", module.name))
            }
            Some(Value::Undef) | None => {
                let owner = Value::Module(module.name);
                Err(Self::lacking(&owner, name, format!("module '{}' has no attribute '{name}'", module.name)))
            }
            Some(value) => Ok(value.clone()),
        }
    }

    /// What `from module import *` gives this name, if the module has it now.
    pub fn star_member(&self, module: &str, name: &str) -> R<Option<Value>> {
        if self.holds(module, name) {
            return self.imported_attr(module, name).map(Some);
        }
        if super::builtins::is_builtin_name(name) {
            return unsupported("a module that may define the name of a built-in function");
        }
        Ok(None)
    }

    /// Fails if a module has other names for `from module import *` than were expected.
    pub fn all_known(&self, module: &str, names: &[(Text, Name)]) -> R<()> {
        let module = self.imports.named(module).and_then(|index| self.imports.get(index));
        let expected = |name: &Text| name.starts_with('_') || names.iter().any(|(_, known)| known.id == *name);
        let bound = |slot: &u32| !matches!(self.globals.get(index_of(*slot)), Some(Value::Undef) | None);
        if module.is_some_and(|module| module.names.iter().all(|(name, slot)| expected(name) || !bound(slot))) {
            Ok(())
        } else {
            unsupported("the names in a module that changed")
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
        let version = self.imports.version.get_or_init(|| super::version::info(self.imports.library()?));
        version.clone().ok_or_else(|| Ex::Unsupported("the version of the reference interpreter".into()))
    }

    /// `sys.version`.
    pub fn version_text(&self) -> R<Value> {
        let text = self.imports.version_text.get_or_init(|| {
            super::version::text(self.imports.cpython.as_deref()?, self.imports.library()?).map(Value::string)
        });
        text.clone().ok_or_else(|| Ex::Unsupported("sys.version of the reference interpreter".into()))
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
        ("typing", "AnyStr") => Value::Builtin(&"typing.Any"),
        ("typing", "Generic") => Value::Builtin(&"typing.Generic"),
        ("typing", "Protocol") => Value::Builtin(&"typing.Protocol"),
        ("typing", "TypedDict") => Value::Builtin(&"typing.TypedDict"),
        ("typing", "overload") => Value::Builtin(&"typing.overload"),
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
