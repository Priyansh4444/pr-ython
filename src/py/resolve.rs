//! Resolve every name to a frame slot, closure cell or module global, following
//! Python's scoping rules. Also gathers imports and attribute names for static checks.

use super::ast::{
    Arg, Case, ClassDef, Comp, Expr, FPart, FuncDef, Module, Name, Pattern, ScopeInfo, Stmt, StmtKind, Var,
};
use super::imports::{SEARCH_PATH, is_library_file};
use super::shared::Text;
use super::value::{Hasher64, Value};

type HashMap<K, V> = std::collections::HashMap<K, V, Hasher64>;
/// The places of a module's variables in the table of globals.
pub type Slots = HashMap<Text, u32>;
type HashSet<T> = std::collections::HashSet<T, Hasher64>;

pub struct Resolved {
    pub globals: Vec<Text>,
    /// Where each of them is.
    pub slots: Slots,
    pub imports: Vec<Import>,
    pub attrs: HashSet<Text>,
    /// Attribute names the program itself defines (assigned attributes, class members).
    pub user_attrs: HashSet<Text>,
    /// Whether the program defines classes (attribute access is then checked at runtime).
    pub has_classes: bool,
    /// Only functions (including lambdas), loops and comprehensions can enter the JIT.
    pub has_jit_sites: bool,
    /// Names that are never bound in the module and stand for something that is not provided.
    pub unbound: Vec<Text>,
    /// An attribute of a module that is read or assigned and not provided natively.
    pub missing: Option<String>,
    /// What may be modules of which it assigns or deletes an attribute, by their full names.
    pub assigned: Vec<(String, Text)>,
    /// Library modules of which it uses more than what is built in.
    pub from_source: Vec<Text>,
    pub system: System,
    pub resources: Resources,
    pub logs: Logs,
    /// The names of the classes that its own derive from.
    pub bases: Vec<Text>,
    pub made: MadeCode,
}

/// What a program does with the module `sys`.
#[derive(Clone, Copy, Default)]
pub struct System {
    /// Whether it adds to `sys.path`.
    pub extends_path: bool,
    /// Whether it reads `sys.version`.
    pub shows_version: bool,
}

/// How a program runs code that it makes, with `exec` and `eval`.
#[derive(Clone, Copy, Default)]
pub struct MadeCode {
    /// How often, at most.
    pub runs: usize,
    /// Whether such code has the variables of the program.
    pub shares: bool,
}

/// Whether a `ResourceWarning` can show, which a file has that is left open.
#[derive(Clone, Copy, Default)]
pub struct Resources {
    /// How often it opens files other than in a `with` statement.
    pub opened: usize,
    /// Whether it changes the filters of `warnings` so that they let it through.
    shown: bool,
}

impl Resources {
    pub const fn add(&mut self, other: Self) {
        self.opened = self.opened.saturating_add(other.opened);
        self.shown |= other.shown;
    }

    pub const fn can_show(self) -> bool {
        self.opened != 0 && self.shown
    }
}

/// Whether the program logs, and needs more of `logging` than there is natively. It is better
/// known at once than after the first records are in a file.
#[derive(Clone, Copy, Default)]
pub struct Logs {
    used: bool,
    beyond: bool,
}

impl Logs {
    pub const fn add(&mut self, other: Self) {
        self.used |= other.used;
        self.beyond |= other.beyond;
    }

    pub const fn unsupported(self) -> bool {
        self.used && self.beyond
    }

    /// Tracebacks, filters and the rest that reading an attribute shows.
    fn attribute(&mut self, object: &Expr, name: &str) {
        self.beyond |= matches!(name, "exception" | "addFilter" | "removeFilter" | "setStream" | "makeRecord")
            || name == "warn" && last_name(object).is_none_or(|object| object.trim_matches('_') != "warnings");
    }

    fn call(&mut self, args: &[Arg]) {
        self.beyond |= args.iter().any(|arg| match arg {
            Arg::Kw(name, value) if matches!(&**name, "exc_info" | "stack_info") => {
                !matches!(value, Expr::Const(Value::None | Value::Bool(false)))
            }
            _ => false,
        });
    }

    fn class(&mut self, bases: &[Expr]) {
        self.beyond |= bases
            .iter()
            .filter_map(last_name)
            .any(|name| name.ends_with("Handler") || matches!(name, "Formatter" | "Logger" | "LogRecord"));
    }
}

#[derive(Clone)]
pub struct Import {
    pub module: Text,
    pub member: Option<Text>,
}

impl Import {
    /// Whether it loads this submodule of a package.
    fn loads(&self, submodule: &str) -> bool {
        let member = self.member.as_ref().and_then(|member| super::modules::submodule(&self.module, member));
        let loads = |module: &str| {
            module == submodule || module == "urllib.request" && matches!(submodule, "urllib.parse" | "urllib.error")
        };
        loads(&self.module) || member.is_some_and(loads)
    }
}

struct Scope<'a> {
    names: HashMap<Text, u32>,
    info: &'a ScopeInfo,
    free: HashMap<Text, u32>,
    globals: HashSet<Text>,
    nonlocals: HashSet<Text>,
    kind: ScopeKind,
    /// The local variables it mentions, once for each time.
    mentions: Vec<u32>,
    /// The names it loops over outside of any other loop.
    looped: Vec<&'a Name>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Function,
    Class,
    Comprehension,
}

#[derive(Default)]
struct Bindings {
    names: HashSet<Text>,
    globals: HashSet<Text>,
    nonlocals: HashSet<Text>,
    /// Whether the names also hold those that are only read, and a declaration has to come before
    /// what it is about.
    ordered: bool,
}

#[derive(Default)]
struct Resolver<'a> {
    scopes: Vec<Scope<'a>>,
    globals: HashMap<Text, u32>,
    global_order: Vec<Text>,
    first_global: usize,
    module_bound: HashSet<Text>,
    imports: Vec<Import>,
    attrs: HashSet<Text>,
    user_attrs: HashSet<Text>,
    has_classes: bool,
    has_jit_sites: bool,
    loads: Vec<Text>,
    loop_depth: usize,
    /// How many loops are around the innermost `finally` of the function, if it is in one.
    finally: Option<usize>,
    modules: Modules<'a>,
    resources: Resources,
    logs: Logs,
    /// The name of a file with an image of a format that is not read or written here.
    foreign_image: Option<Text>,
    bases: Vec<Text>,
    made: MadeCode,
    /// Dictionaries that hold variables of code the program makes, once for each use as such.
    spaces: Vec<Text>,
    /// Variables of which the program reads an entry after it made code.
    subscripted: Vec<Text>,
    /// Whether only the names matter, and not what else the code does: nothing is checked of a
    /// library module.
    names_only: bool,
}

/// Which names can only be modules, and the attributes read from names.
#[derive(Default)]
struct Modules<'a> {
    /// The one module each name is imported as.
    imported: HashMap<&'a str, Text>,
    /// Names bound to members of modules, which may be modules too.
    members: Vec<(&'a str, String)>,
    /// Names bound to anything else, anywhere in the program.
    rebound: HashSet<Text>,
    reads: Vec<(&'a Expr, &'a str)>,
    /// The objects of which an attribute is stored, or goes to a function other than those of `re`.
    shown: Vec<&'a Expr>,
    /// Objects of which an attribute is assigned or deleted.
    changed: Vec<(&'a Expr, &'a Text)>,
    /// Whether it calls `vars`, which the parser took for the builtin.
    calls_vars: bool,
}

impl<'a> Modules<'a> {
    fn import(&mut self, name: &'a Name, module: &str) {
        if self.imported.get(&*name.id).is_some_and(|known| &**known != module) {
            self.rebound.insert(name.id.clone());
        }
        self.imported.insert(&name.id, module.into());
    }

    /// The module an expression always evaluates to.
    fn module(&self, expr: &Expr) -> Option<Text> {
        match expr {
            Expr::Name(name) if !self.rebound.contains(&name.id) => self.imported.get(&*name.id).cloned(),
            Expr::Attr(parent, attr) => {
                let module = self.module(parent)?;
                super::modules::submodule(&module, &attr.id).map(Text::from)
            }
            _ => None,
        }
    }

    /// Notes the attributes of which this may show the value.
    fn show(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Attr(object, _) => self.show_value(object),
            Expr::Call(function, args, _) if !last_name(function).is_some_and(super::re::takes_flags) => {
                for Arg::Pos(value) | Arg::Star(value) | Arg::Kw(_, value) | Arg::StarStar(value) in args {
                    self.show_value(value);
                }
            }
            Expr::FStr(parts) => {
                for part in parts {
                    if let FPart::Field { expr, .. } = part {
                        self.show_value(expr);
                    }
                }
            }
            _ => {}
        }
    }

    fn show_value(&mut self, value: &'a Expr) {
        match value {
            Expr::Attr(object, _) => self.shown.push(object),
            Expr::Bin(_, a, b) | Expr::IfExp(_, a, b) => {
                self.show_value(a);
                self.show_value(b);
            }
            Expr::Tuple(items) | Expr::List(items) => items.iter().for_each(|item| self.show_value(item)),
            _ => {}
        }
    }

    /// The modules that an expression may be, as far as imports tell.
    fn candidates(&self, expr: &Expr) -> Vec<String> {
        match expr {
            Expr::Name(name) => {
                let member = self.members.iter().filter(|(bound, _)| *bound == &*name.id).map(|(_, full)| full.clone());
                self.imported.get(&*name.id).map(ToString::to_string).into_iter().chain(member).collect()
            }
            Expr::Attr(parent, attr) => {
                self.candidates(parent).into_iter().map(|parent| format!("{parent}.{}", attr.id)).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Library modules of which the program reads attributes that are not built in, but which
    /// can run from source.
    fn partly_built_in(&self) -> Vec<Text> {
        let reads = self.reads.iter().filter_map(|(object, attr)| Some((self.module(object)?, *attr)));
        reads
            .filter(|(module, attr)| is_library_file(module) && !super::modules::has_attr(module, attr))
            .map(|(module, _)| module)
            .collect()
    }

    /// Whether the program reads `sys.version`.
    fn shows_version(&self, imports: &[Import]) -> bool {
        let member = |import: &Import| &*import.module == "sys" && import.member.as_deref() == Some("version");
        let of_sys = |expr: &Expr| self.module(expr).is_some_and(|module| &*module == "sys");
        imports.iter().any(member) || self.reads.iter().any(|(expr, attr)| *attr == "version" && of_sys(expr))
    }

    /// Whether the program reads `sys.path` to add to it or to look for an entry.
    fn extends_path(&self) -> bool {
        self.reads.iter().any(|(_, attr)| *attr == SEARCH_PATH)
    }

    /// What may be attributes of modules that the program assigns.
    fn assigned(&self) -> Vec<(String, Text)> {
        let changed = self.changed.iter();
        changed
            .flat_map(|(object, attr)| self.candidates(object).into_iter().map(|module| (module, (*attr).clone())))
            .collect()
    }

    fn missing(&self, imports: &[Import]) -> Option<String> {
        if self.calls_vars && self.rebound.contains("vars") {
            return Some("a function called vars".into());
        }
        // These packages have a submodule only once an import has loaded it.
        let unloaded = |module: &str, attr: &str| {
            let submodule = super::modules::submodule(module, attr)
                .filter(|_| matches!(module, "urllib" | "PIL" | "importlib" | "xml" | "xml.etree"));
            submodule.is_some_and(|submodule| !imports.iter().any(|import| import.loads(submodule)))
        };
        let changed = self.changed.iter().find_map(|(object, attr)| {
            // An attribute of a file of the project is a variable there.
            let built_in = |module: &Text| super::modules::module_static(module).is_some() || is_library_file(module);
            self.module(object).filter(|module| built_in(module) && (&**module, &***attr) != ("sys", "argv"))
        });
        changed.map(|module| format!("assignment to an attribute of module {module}")).or_else(|| {
            self.reads.iter().find_map(|(expr, attr)| {
                let module = self.module(expr);
                let module = module.as_deref().or_else(|| (*attr == SEARCH_PATH).then_some("another object's path"))?;
                let missing = if super::modules::module_static(module).is_some() && !is_library_file(module) {
                    let submodule = super::modules::submodule(module, attr).is_some();
                    !submodule && !super::modules::has_attr(module, attr) || unloaded(module, attr)
                } else {
                    attr.starts_with("__") && !matches!(*attr, "__name__" | "__file__" | "__doc__")
                        || *attr == SEARCH_PATH
                };
                // Those are plain numbers here.
                let is_flag = module == "re" && super::re::is_flag(attr);
                let shown = || self.shown.iter().any(|shown| std::ptr::eq(*shown, *expr));
                (missing || is_flag && shown()).then(|| format!("{module}.{attr}"))
            })
        })
    }
}

/// The names that a module binds.
pub fn bound_names(body: &[Stmt]) -> Result<Vec<Text>, String> {
    let bindings = Bindings::collect(body)?;
    Ok(bindings.names.into_iter().collect())
}

pub fn resolve(module: &Module) -> Result<Resolved, String> {
    resolve_at(module, Slots::default(), 0, false)
}

/// Resolves a module whose variables are those in `known` and others that start at `first` in the
/// table of globals. Of `CPython`'s library, only the names and the imports are looked at.
pub fn resolve_at(module: &Module, known: Slots, first: usize, library: bool) -> Result<Resolved, String> {
    let module_names = ["__name__", "__file__", "__doc__"];
    let mut resolver = Resolver {
        globals: known,
        first_global: first,
        module_bound: Bindings::collect(&module.body)?.names,
        names_only: library,
        ..Resolver::default()
    };
    for name in module_names.map(Text::from) {
        resolver.global(&name)?;
        resolver.module_bound.insert(name);
    }
    resolver.block(&module.body)?;
    let features = resolver.imports.iter().filter(|import| &*import.module == "__future__" && import.member.is_some());
    if features.count() != leading_features(&module.body) {
        return Err("from __future__ imports must occur at the beginning of the file".into());
    }
    resolver.check_spaces()?;
    let unbound = resolver
        .loads
        .iter()
        .filter(|name| !resolver.module_bound.contains(*name) && super::execute::is_beyond(name))
        .cloned()
        .collect();
    let logs = resolver.imports.iter().any(|import| &*import.module == "logging");
    // Better now than after the first effects.
    if let Some(file) = &resolver.foreign_image
        && resolver.imports.iter().any(|import| import.module.starts_with("PIL"))
    {
        return Err(format!("the image {file:?} of another format than PNG and JPEG"));
    }
    Ok(Resolved {
        missing: resolver.modules.missing(&resolver.imports),
        assigned: resolver.modules.assigned(),
        from_source: resolver.modules.partly_built_in(),
        system: System {
            extends_path: resolver.modules.extends_path(),
            shows_version: resolver.modules.shows_version(&resolver.imports),
        },
        slots: resolver.globals,
        globals: resolver.global_order,
        imports: resolver.imports,
        attrs: resolver.attrs,
        user_attrs: resolver.user_attrs,
        has_classes: resolver.has_classes,
        has_jit_sites: resolver.has_jit_sites,
        unbound,
        resources: resolver.resources,
        logs: Logs { used: logs, ..resolver.logs },
        bases: resolver.bases,
        made: resolver.made,
    })
}

/// How many features the program asks for where it may: only its docstring comes before them.
fn leading_features(body: &[Stmt]) -> usize {
    let documented = matches!(body, [Stmt { kind: StmtKind::Expr(Expr::Const(super::value::Value::Str(_))), .. }, ..]);
    body.iter()
        .skip(usize::from(documented))
        .map_while(|stmt| match &stmt.kind {
            StmtKind::ImportFrom(module, names) if &**module == "__future__" => Some(names.len()),
            _ => None,
        })
        .sum()
}

/// Resolves a function of the module with these variables that has got its body now. Variables it adds to
/// them start at `first`, and are in the result.
pub fn resolve_body(def: &FuncDef, slots: &mut Slots, first: usize) -> Result<Vec<Text>, String> {
    let mut resolver =
        Resolver { globals: std::mem::take(slots), first_global: first, names_only: true, ..Resolver::default() };
    let result = resolver.function_body(def);
    let added = resolver.global_order;
    *slots = resolver.globals;
    result.map(|()| added)
}

/// The name of a variable or an attribute.
fn last_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(name) => Some(&name.id),
        Expr::Attr(_, name) => Some(&name.id),
        _ => None,
    }
}

/// Whether this is a function that opens what has to be closed.
fn opens(expr: &Expr) -> bool {
    matches!(
        last_name(expr),
        Some(
            "open"
                | "fdopen"
                | "popen"
                | "scandir"
                | "Popen"
                | "FileType"
                | "ZipFile"
                | "GzipFile"
                | "TemporaryDirectory"
                | "TemporaryFile"
                | "NamedTemporaryFile"
                | "SpooledTemporaryFile"
                | "connect"
        )
    )
}

/// The position of the category among the arguments of a function that adds a warning filter.
fn filters_warnings(function: &Expr) -> Option<usize> {
    match last_name(function)? {
        "simplefilter" => Some(1),
        "filterwarnings" => Some(2),
        "resetwarnings" => Some(usize::MAX),
        "catch_warnings" => Some(0),
        _ => None,
    }
}

/// Whether a filter with these arguments might show a `ResourceWarning`.
fn shows_resources(args: &[Arg], category: usize) -> bool {
    let named = |wanted: &str| {
        args.iter().find_map(|arg| match arg {
            Arg::Kw(name, value) if **name == *wanted => Some(value),
            _ => None,
        })
    };
    if args.iter().any(|arg| matches!(arg, Arg::Star(_) | Arg::StarStar(_))) {
        return true;
    }
    let at = |index: usize| match args.get(index) {
        Some(Arg::Pos(value)) => Some(value),
        _ => None,
    };
    let action = if category == 0 { named("action") } else { named("action").or_else(|| at(0)) };
    if category == 0 && action.is_none() {
        return false;
    }
    if matches!(action, Some(Expr::Const(super::value::Value::Str(action))) if &**action == "ignore") {
        return false;
    }
    let category = named("category").or_else(|| if category == 0 { None } else { at(category) });
    category.and_then(last_name).is_none_or(|name| matches!(name, "Warning" | "ResourceWarning"))
}

impl Bindings {
    fn collect(body: &[Stmt]) -> Result<Self, String> {
        let mut bindings = Self::default();
        bindings.block(body)?;
        if !bindings.globals.is_empty() || !bindings.nonlocals.is_empty() {
            Self { ordered: true, ..Self::default() }.block(body)?;
        }
        Ok(bindings)
    }

    fn declared(&self, name: &Text) -> bool {
        self.globals.contains(name) || self.nonlocals.contains(name)
    }

    /// The names that an expression binds, and those it reads if they matter.
    fn expression(&mut self, expr: &Expr) -> Result<(), String> {
        if self.ordered {
            used_names(expr, &mut self.names)?;
        }
        walrus_bindings(expr, &mut self.names)
    }

    fn block(&mut self, body: &[Stmt]) -> Result<(), String> {
        for stmt in body {
            visit_statement(stmt, &mut |expr| self.expression(expr))?;
            match &stmt.kind {
                StmtKind::Assign(targets, _) | StmtKind::Del(targets) | StmtKind::Yield { targets, .. } => {
                    for target in targets {
                        target_bindings(target, &mut self.names);
                    }
                }
                StmtKind::AnnAssign(Expr::Name(name), ..) if self.ordered && self.declared(&name.id) => {
                    return Err("an annotated name cannot be global or nonlocal".into());
                }
                StmtKind::AugAssign(target, ..) | StmtKind::AnnAssign(target, ..) => {
                    target_bindings(target, &mut self.names);
                }
                StmtKind::If(_, a, b) | StmtKind::While(_, a, b) => {
                    self.block(a)?;
                    self.block(b)?;
                }
                StmtKind::For(target, _, a, b) => {
                    target_bindings(target, &mut self.names);
                    self.block(a)?;
                    self.block(b)?;
                }
                StmtKind::Try { body, handlers, orelse, finally } => {
                    self.block(body)?;
                    for h in handlers {
                        self.names.extend(h.name.iter().map(|name| name.id.clone()));
                        self.block(&h.body)?;
                    }
                    self.block(orelse)?;
                    self.block(finally)?;
                }
                StmtKind::With(items, body) => {
                    items.iter().flat_map(|(_, target)| target).for_each(|t| target_bindings(t, &mut self.names));
                    self.block(body)?;
                }
                StmtKind::Match(_, cases) => {
                    for case in cases {
                        case.pattern.walk(&mut |part| self.names.extend(part.name().map(|name| name.id.clone())));
                        self.block(&case.body)?;
                    }
                }
                StmtKind::Def(name, ..) | StmtKind::Class(name, _) => {
                    self.names.insert(name.id.clone());
                }
                StmtKind::Import(names, _) => self.names.extend(names.iter().map(|(_, bound, _)| bound.id.clone())),
                StmtKind::ImportFrom(_, names) => self.names.extend(names.iter().map(|(_, bound)| bound.id.clone())),
                StmtKind::Global(names) | StmtKind::Nonlocal(names)
                    if self.ordered && names.iter().any(|name| self.names.contains(name)) =>
                {
                    return Err("a name is used before its declaration".into());
                }
                StmtKind::Global(names) => self.globals.extend(names.iter().cloned()),
                StmtKind::Nonlocal(names) => self.nonlocals.extend(names.iter().cloned()),
                StmtKind::Expr(_)
                | StmtKind::Return(_)
                | StmtKind::Raise(..)
                | StmtKind::Assert(..)
                | StmtKind::Break
                | StmtKind::Continue
                | StmtKind::Pass => {}
            }
        }
        Ok(())
    }
}

/// Visit the expressions that a statement itself evaluates, other than names that it binds.
fn visit_statement<'a>(stmt: &'a Stmt, visit: &mut impl FnMut(&'a Expr) -> Result<(), String>) -> Result<(), String> {
    match &stmt.kind {
        StmtKind::Assign(targets, value) => {
            visit(value)?;
            targets.iter().try_for_each(visit)
        }
        StmtKind::AugAssign(a, _, b) | StmtKind::For(a, b, ..) => [b, a].into_iter().try_for_each(visit),
        StmtKind::AnnAssign(target, value, _) => value.iter().chain([target]).try_for_each(visit),
        StmtKind::Yield { targets, value, .. } => value.iter().chain(targets).try_for_each(visit),
        StmtKind::Expr(expr) | StmtKind::If(expr, ..) | StmtKind::While(expr, ..) => visit(expr),
        StmtKind::Return(value) => value.iter().try_for_each(visit),
        StmtKind::Raise(error, cause) => error.iter().chain(cause).try_for_each(visit),
        StmtKind::Assert(test, message) => std::iter::once(test).chain(message).try_for_each(visit),
        StmtKind::Try { handlers, .. } => handlers.iter().flat_map(|handler| &handler.kind).try_for_each(visit),
        StmtKind::With(items, _) => {
            items.iter().flat_map(|(context, target)| std::iter::once(context).chain(target)).try_for_each(visit)
        }
        StmtKind::Match(subject, cases) => {
            visit(subject)?;
            cases.iter().flat_map(|case| &case.guard).try_for_each(visit)
        }
        StmtKind::Def(_, def, decorators) => {
            decorators.iter().try_for_each(&mut *visit)?;
            visit_defaults(def, visit)
        }
        StmtKind::Class(_, def) => {
            let keywords = def.keywords.iter().map(|(_, value)| value);
            def.decorators.iter().chain(&def.bases).chain(keywords).try_for_each(visit)
        }
        StmtKind::Del(targets) => targets.iter().try_for_each(visit),
        StmtKind::Import(..)
        | StmtKind::ImportFrom(..)
        | StmtKind::Global(_)
        | StmtKind::Nonlocal(_)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Pass => Ok(()),
    }
}

fn target_bindings(target: &Expr, out: &mut HashSet<Text>) {
    match target {
        Expr::Name(n) => {
            out.insert(n.id.clone());
        }
        Expr::Tuple(items) | Expr::List(items) => {
            for item in items {
                target_bindings(item, out);
            }
        }
        Expr::Starred(inner) => target_bindings(inner, out),
        _ => {}
    }
}

/// The names that an expression reads in the scope it is in.
fn used_names(expr: &Expr, out: &mut HashSet<Text>) -> Result<(), String> {
    if let Expr::Name(name) = expr {
        out.insert(name.id.clone());
    }
    visit_children(expr, &mut |child| used_names(child, out))
}

/// Walrus targets bind in the enclosing function scope, also those inside of comprehensions.
fn walrus_bindings(expr: &Expr, out: &mut HashSet<Text>) -> Result<(), String> {
    match expr {
        Expr::Walrus(name, _) => {
            out.insert(name.id.clone());
        }
        Expr::Comp(comp) => {
            let (mut bound, mut targets) = (HashSet::default(), HashSet::default());
            let ifs = comp.fors.iter().flat_map(|clause| &clause.ifs);
            ifs.chain([&comp.elt]).chain(&comp.value).try_for_each(|part| walrus_bindings(part, &mut bound))?;
            for clause in &comp.fors {
                reject_walrus(&clause.iter)?;
                target_bindings(&clause.target, &mut targets);
            }
            if !targets.is_disjoint(&bound) {
                return Err("assignment expression cannot rebind comprehension iteration variable".into());
            }
            out.extend(bound);
            return Ok(());
        }
        _ => {}
    }
    visit_children(expr, &mut |child| walrus_bindings(child, out))
}

/// An iterable of a comprehension may hold no walrus, not even in a function inside of it.
fn reject_walrus(expr: &Expr) -> Result<(), String> {
    match expr {
        Expr::Walrus(..) => return Err("assignment expression in a comprehension iterable expression".into()),
        Expr::Lambda(def) => {
            def.body.iter().try_for_each(|stmt| visit_statement(stmt, &mut reject_walrus))?;
        }
        Expr::Comp(comp) => {
            let clauses = comp.fors.iter().flat_map(|clause| clause.ifs.iter().chain([&clause.iter]));
            clauses.chain([&comp.elt]).chain(&comp.value).try_for_each(reject_walrus)?;
        }
        _ => {}
    }
    visit_children(expr, &mut reject_walrus)
}

/// Visit the direct children evaluated in the current scope, in evaluation order.
fn visit_children<'a>(expr: &'a Expr, visit: &mut impl FnMut(&'a Expr) -> Result<(), String>) -> Result<(), String> {
    match expr {
        Expr::Const(_) | Expr::Name(_) => {}
        Expr::Attr(e, _) | Expr::Starred(e) | Expr::Unary(_, e) | Expr::Walrus(_, e) => visit(e)?,
        Expr::Sub(a, b) | Expr::Bin(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            visit(a)?;
            visit(b)?;
        }
        Expr::Slice(a, b, c) => {
            for e in [a, b, c].into_iter().flatten() {
                visit(e)?;
            }
        }
        Expr::Call(func, args, _) => {
            visit(func)?;
            for arg in args {
                match arg {
                    Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => visit(e)?,
                }
            }
        }
        Expr::Compare(first, rest) => {
            visit(first)?;
            for (_, expr) in rest {
                visit(expr)?;
            }
        }
        Expr::IfExp(a, b, c) => {
            for expr in [a, b, c] {
                visit(expr)?;
            }
        }
        Expr::Lambda(def) => visit_defaults(def, visit)?,
        Expr::Tuple(items) | Expr::List(items) | Expr::Set(items) => items.iter().try_for_each(visit)?,
        Expr::Dict(items) => {
            for (key, value) in items {
                if let Some(key) = key {
                    visit(key)?;
                }
                visit(value)?;
            }
        }
        Expr::Comp(comp) => visit(&first_clause(comp)?.iter)?,
        Expr::FStr(parts) => visit_fparts(parts, visit)?,
    }
    Ok(())
}

fn visit_defaults<'a>(def: &'a FuncDef, visit: &mut impl FnMut(&'a Expr) -> Result<(), String>) -> Result<(), String> {
    def.params.iter().filter_map(|param| param.default.as_ref()).try_for_each(visit)
}

fn visit_fparts<'a>(parts: &'a [FPart], visit: &mut impl FnMut(&'a Expr) -> Result<(), String>) -> Result<(), String> {
    for part in parts {
        if let FPart::Field { expr, spec, .. } = part {
            visit(expr)?;
            if let Some(spec) = spec {
                visit_fparts(spec, visit)?;
            }
        }
    }
    Ok(())
}

fn first_clause(comp: &Comp) -> Result<&super::ast::CompFor, String> {
    comp.fors.first().ok_or_else(|| "missing comprehension clause".into())
}

/// Whether a library function of this name makes classes, whose attributes the program names in
/// strings.
fn makes_classes(name: &str) -> bool {
    matches!(name, "namedtuple" | "NamedTuple" | "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag")
}

fn slot_index(len: usize) -> Result<u32, String> {
    u32::try_from(len).map_err(|_| "too many scope slots".into())
}

impl<'a> Resolver<'a> {
    fn global(&mut self, name: &Text) -> Result<Var, String> {
        if let Some(slot) = self.globals.get(name) {
            return Ok(Var::Global(*slot));
        }
        let slot = slot_index(self.global_order.len().saturating_add(self.first_global))?;
        self.globals.insert(name.clone(), slot);
        self.global_order.push(name.clone());
        Ok(Var::Global(slot))
    }

    fn lookup(&mut self, name: &Text) -> Result<Var, String> {
        let Some((scope, enclosing)) = self.scopes.split_last() else {
            return self.global(name);
        };
        if scope.globals.contains(name) {
            return self.global(name);
        }
        if !scope.nonlocals.contains(name)
            && let Some(slot) = scope.names.get(name)
        {
            return Ok(Var::Local(*slot));
        }
        if let Some(index) = scope.free.get(name) {
            return Ok(Var::Free(*index));
        }
        // A global declaration in an enclosing function ends the search.
        let found = enclosing
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, scope)| scope.kind != ScopeKind::Class)
            .take_while(|(_, scope)| !scope.globals.contains(name))
            .find_map(|(index, scope)| {
                if scope.nonlocals.contains(name) {
                    return None;
                }
                Some((index, scope, *scope.names.get(name)?))
            });
        let Some((index, scope, slot)) = found else {
            return self.global(name);
        };
        let mut cells = scope.info.cells.borrow_mut();
        if !cells.contains(&slot) {
            cells.push(slot);
        }
        drop(cells);

        let mut source = Var::Local(slot);
        for scope in self.scopes.iter_mut().skip(index.saturating_add(1)) {
            let index = if let Some(index) = scope.free.get(name) {
                *index
            } else {
                let mut captures = scope.info.captures.borrow_mut();
                let index = slot_index(captures.len())?;
                captures.push(source);
                scope.free.insert(name.clone(), index);
                index
            };
            source = Var::Free(index);
        }
        Ok(source)
    }

    fn bind_name(&mut self, name: &Name) -> Result<(), String> {
        if !self.names_only && !self.modules.rebound.contains(&name.id) {
            self.modules.rebound.insert(name.id.clone());
        }
        self.resolve_name(name)?;
        if matches!(name.var.get(), Var::Free(_)) {
            let owner = self.scopes.iter().rev().skip(1).find(|scope| {
                scope.kind != ScopeKind::Class
                    && !scope.nonlocals.contains(&name.id)
                    && scope.names.contains_key(&name.id)
            });
            owner.inspect(|scope| scope.info.reassigned.set(true));
        }
        Ok(())
    }

    fn resolve_name(&mut self, name: &Name) -> Result<(), String> {
        let var = self.lookup(&name.id)?;
        if let (Var::Local(slot), Some(scope)) = (var, self.scopes.last_mut()) {
            scope.mentions.push(slot);
        }
        name.var.set(var);
        Ok(())
    }

    fn load_name(&mut self, name: &Name) -> Result<(), String> {
        self.resolve_name(name)?;
        match name.var.get() {
            Var::Global(_) if self.names_only => {}
            Var::Global(_) => self.loads.push(name.id.clone()),
            Var::Local(slot) if self.scopes.last().is_some_and(|scope| scope.kind == ScopeKind::Class) => {
                let Var::Global(global) = self.global(&name.id)? else { return Ok(()) };
                let packed = (u16::try_from(slot), u16::try_from(global));
                let (Ok(slot), Ok(global)) = packed else { return Err("too many names for a class body".into()) };
                name.var.set(Var::Class(slot, global));
            }
            _ => {}
        }
        Ok(())
    }

    fn push_scope(
        &mut self,
        info: &'a ScopeInfo,
        mut names: Vec<Text>,
        bindings: Bindings,
        kind: ScopeKind,
    ) -> Result<(), String> {
        let Bindings { names: bound, globals, nonlocals, .. } = bindings;
        if !self.names_only {
            self.modules.rebound.extend(names.iter().cloned());
        }
        if names.iter().any(|name| globals.contains(name) || nonlocals.contains(name)) {
            return Err("a parameter cannot be global or nonlocal".into());
        }
        let mut remaining: Vec<_> = bound.into_iter().filter(|name| !names.contains(name)).collect();
        remaining.sort();
        names.extend(remaining);

        let mut map = HashMap::default();
        for name in names {
            if !globals.contains(&name) && !nonlocals.contains(&name) {
                let next = slot_index(map.len())?;
                map.entry(name).or_insert(next);
            }
        }
        for name in &nonlocals {
            if !self.scopes.iter().any(|scope| scope.names.contains_key(name)) {
                return Err(format!("no binding for nonlocal '{name}' found"));
            }
        }
        for name in &globals {
            self.global(name)?;
            self.module_bound.insert(name.clone());
        }
        info.slots.set(slot_index(map.len())?);
        self.scopes.push(Scope {
            names: map,
            info,
            free: HashMap::default(),
            globals,
            nonlocals,
            kind,
            mentions: Vec::new(),
            looped: Vec::new(),
        });
        Ok(())
    }

    fn scoped_block(&mut self, body: &'a [Stmt]) -> Result<Scope<'a>, String> {
        let saved = (std::mem::take(&mut self.loop_depth), self.finally.take());
        let result = self.block(body);
        (self.loop_depth, self.finally) = saved;
        let scope = self.scopes.pop();
        result?;
        scope.ok_or_else(|| "missing resolver scope".into())
    }

    fn class(&mut self, def: &'a ClassDef) -> Result<(), String> {
        self.has_classes = true;
        for b in &def.bases {
            self.expr(b)?;
        }
        for (_, k) in &def.keywords {
            self.expr(k)?;
        }
        def.nested.set(!self.scopes.is_empty());
        let bindings = Bindings::collect(&def.body)?;
        self.user_attrs.extend(bindings.names.iter().cloned());
        self.push_scope(&def.scope, Vec::new(), bindings, ScopeKind::Class)?;
        let scope = self.scoped_block(&def.body)?;
        let mut slot_names = vec![Text::from(""); scope.names.len()];
        for (name, slot) in scope.names {
            let index = usize::try_from(slot).map_err(|_| "invalid class slot")?;
            *slot_names.get_mut(index).ok_or("invalid class slot")? = super::attrs::intern(&name);
        }
        *def.slot_names.borrow_mut() = slot_names;
        Ok(())
    }

    fn function(&mut self, def: &'a FuncDef) -> Result<(), String> {
        self.has_jit_sites = true;
        visit_defaults(def, &mut |expr| self.expr(expr))?;
        self.function_body(def)
    }

    fn function_body(&mut self, def: &'a FuncDef) -> Result<(), String> {
        let params = || def.params.iter().map(|param| &param.name).chain(def.vararg.iter()).chain(def.kwarg.iter());
        let names = params().map(|name| name.id.clone()).collect();
        self.push_scope(&def.scope, names, Bindings::collect(&def.body)?, ScopeKind::Function)?;
        for name in params() {
            self.bind_name(name)?;
        }
        let scope = self.scoped_block(&def.body)?;
        for name in &scope.looped {
            if let Var::Local(slot) = name.var.get() {
                // One is the parameter or assignment.
                let only = scope.mentions.iter().filter(|mentioned| **mentioned == slot).count() == 2;
                name.only.set(only && !scope.info.cells.borrow().contains(&slot));
            }
        }
        Ok(())
    }

    fn block(&mut self, body: &'a [Stmt]) -> Result<(), String> {
        for stmt in body {
            self.stmt(stmt)?;
        }
        Ok(())
    }

    fn stmt(&mut self, stmt: &'a Stmt) -> Result<(), String> {
        let line = stmt.line;
        match &stmt.kind {
            StmtKind::Expr(e) => return self.expr(e),
            StmtKind::Assign(targets, value) => {
                self.modules.show_value(value);
                self.expr(value)?;
                return targets.iter().try_for_each(|target| self.target(target));
            }
            StmtKind::AugAssign(t, _, value) => [value, t].into_iter().try_for_each(|expr| self.expr(expr))?,
            StmtKind::AnnAssign(t, value, _) => {
                if let Some(v) = value {
                    self.expr(v)?;
                    self.target(t)?;
                } else if !matches!(t, Expr::Name(_)) {
                    self.expr(t)?;
                }
            }
            StmtKind::If(cond, a, b) => {
                self.expr(cond)?;
                self.block(a)?;
                self.block(b)?;
            }
            StmtKind::While(cond, a, b) => {
                self.expr(cond)?;
                self.loop_blocks(a, b)?;
            }
            StmtKind::For(t, iter, a, b) => {
                self.looped(iter)?;
                self.target(t)?;
                self.loop_blocks(a, b)?;
            }
            StmtKind::Match(subject, cases) => {
                self.expr(subject)?;
                cases.iter().try_for_each(|case| self.case(case))?;
            }
            StmtKind::Break | StmtKind::Continue | StmtKind::Return(_) => {
                self.jump(&stmt.kind).map_err(|error| format!("line {line}: {error}"))?;
            }
            StmtKind::Nonlocal(_) if !self.in_function() => {
                return Err("nonlocal declaration not allowed at module level".into());
            }
            StmtKind::Yield { targets, value, .. } => self.yielded(targets, value.as_ref())?,
            StmtKind::Pass | StmtKind::Global(_) | StmtKind::Nonlocal(_) => {}
            StmtKind::Raise(exc, cause) => {
                [exc, cause].into_iter().flatten().try_for_each(|expr| self.expr(expr))?;
            }
            StmtKind::Try { body, handlers, orelse, finally } => self.try_blocks(body, handlers, orelse, finally)?,
            StmtKind::With(items, body) => {
                for (ctx, t) in items {
                    self.manager(ctx)?;
                    if let Some(t) = t {
                        self.target(t)?;
                    }
                }
                self.block(body)?;
            }
            StmtKind::Def(name, def, decorators) => {
                for d in decorators {
                    self.expr(d)?;
                }
                self.function(def)?;
                self.bind_name(name)?;
            }
            StmtKind::Class(name, def) => {
                for d in &def.decorators {
                    self.expr(d)?;
                }
                self.logs.class(&def.bases);
                let generic = |base: &'a Expr| if let Expr::Sub(object, _) = base { object } else { base };
                self.bases.extend(def.bases.iter().map(generic).filter_map(last_name).map(Text::from));
                self.class(def)?;
                self.bind_name(name)?;
            }
            StmtKind::Import(names, _) => {
                for (module, bound, full) in names {
                    let top = module.split_once('.').map_or(&**module, |(top, _)| top);
                    self.import(module, None, bound, Some(if *full { module } else { top }))?;
                }
            }
            StmtKind::ImportFrom(_, names) if names.is_empty() => {
                return Err("star imports are unsupported".to_string());
            }
            StmtKind::ImportFrom(module, names) => {
                for (attr, bound) in names {
                    if attr.is_empty() {
                        self.import(module, None, bound, None)?;
                        continue;
                    }
                    let bound_to = super::modules::submodule(module, attr);
                    self.import(module, Some(attr.clone()), bound, bound_to)?;
                }
            }
            StmtKind::Del(targets) => return targets.iter().try_for_each(|target| self.target(target)),
            StmtKind::Assert(test, msg) => {
                std::iter::once(test).chain(msg).try_for_each(|expr| self.expr(expr))?;
            }
        }
        Ok(())
    }

    fn jump(&mut self, kind: &'a StmtKind) -> Result<(), String> {
        let returns = matches!(kind, StmtKind::Return(_));
        if returns && !self.in_function() {
            return Err("'return' outside function".into());
        }
        if !returns && self.loop_depth == 0 {
            return Err("'break' or 'continue' outside loop".into());
        }
        if self.finally.is_some_and(|depth| returns || depth == self.loop_depth) {
            return Err("leaving a 'finally' block emits a SyntaxWarning".into());
        }
        if let StmtKind::Return(Some(value)) = kind { self.expr(value) } else { Ok(()) }
    }

    /// The expression of a `with` statement, which closes the file that it opens, but no
    /// connection to a database.
    fn manager(&mut self, expr: &'a Expr) -> Result<(), String> {
        self.expr(expr)?;
        if matches!(expr, Expr::Call(function, ..) if opens(function) && last_name(function) != Some("connect")) {
            self.resources.opened = self.resources.opened.saturating_sub(1);
        }
        Ok(())
    }

    /// Binds `bound` to a `module`, or to a member of one that may be the module `bound_to`.
    fn import(
        &mut self,
        module: &Text,
        member: Option<Text>,
        bound: &'a Name,
        bound_to: Option<&str>,
    ) -> Result<(), String> {
        self.has_classes |= member.as_deref().is_some_and(makes_classes);
        if let Some(member) = &member {
            self.modules.members.push((&bound.id, format!("{module}.{member}")));
        }
        self.imports.push(Import { module: module.clone(), member });
        let Some(target) = bound_to else { return self.bind_name(bound) };
        self.modules.import(bound, target);
        self.resolve_name(bound)
    }

    fn in_function(&self) -> bool {
        self.scopes
            .iter()
            .rev()
            .find(|scope| scope.kind != ScopeKind::Comprehension)
            .is_some_and(|scope| scope.kind == ScopeKind::Function)
    }

    fn loop_blocks(&mut self, body: &'a [Stmt], otherwise: &'a [Stmt]) -> Result<(), String> {
        self.has_jit_sites = true;
        let depth = self.loop_depth;
        self.loop_depth = depth.saturating_add(1);
        let result = self.block(body);
        self.loop_depth = depth;
        result?;
        self.block(otherwise)
    }

    fn case(&mut self, case: &'a Case) -> Result<(), String> {
        let mut parts = Vec::new();
        case.pattern.walk(&mut |part| parts.push(part));
        for part in parts {
            part.expressions().try_for_each(|expr| self.expr(expr))?;
            if let Pattern::Class(_, _, keywords) = part {
                self.attrs.extend(keywords.iter().map(|(name, _)| name.clone()));
            }
            part.name().map_or(Ok(()), |name| self.bind_name(name))?;
        }
        case.guard.iter().try_for_each(|guard| self.expr(guard))?;
        self.block(&case.body)
    }

    fn yielded(&mut self, targets: &'a [Expr], value: Option<&'a Expr>) -> Result<(), String> {
        value.map_or(Ok(()), |value| self.expr(value))?;
        targets.iter().try_for_each(|target| self.target(target))
    }

    fn try_blocks(
        &mut self,
        body: &'a [Stmt],
        handlers: &'a [super::ast::ExceptClause],
        otherwise: &'a [Stmt],
        finally: &'a [Stmt],
    ) -> Result<(), String> {
        self.block(body)?;
        for handler in handlers {
            if let Some(kind) = &handler.kind {
                self.expr(kind)?;
            }
            if let Some(name) = &handler.name {
                self.bind_name(name)?;
            }
            self.block(&handler.body)?;
        }
        self.block(otherwise)?;
        let outer = self.finally;
        self.finally = (!self.names_only).then_some(self.loop_depth);
        let result = self.block(finally);
        self.finally = outer;
        result
    }

    fn target(&mut self, target: &'a Expr) -> Result<(), String> {
        match target {
            Expr::Name(n) => self.bind_name(n),
            Expr::Tuple(items) | Expr::List(items) => {
                for item in items {
                    self.target(item)?;
                }
                Ok(())
            }
            Expr::Starred(inner) => self.target(inner),
            Expr::Attr(obj, _) if self.names_only => self.expr(obj),
            Expr::Attr(obj, attr) => {
                self.modules.changed.push((obj, &attr.id));
                self.attrs.insert(attr.id.clone());
                self.user_attrs.insert(attr.id.clone());
                self.expr(obj)
            }
            Expr::Sub(obj, index) => {
                self.expr(obj)?;
                self.expr(index)
            }
            _ => Err("invalid assignment target".into()),
        }
    }

    /// Notes what is opened and logged.
    fn note(&mut self, expr: &Expr) {
        if opens(expr) {
            self.resources.opened = self.resources.opened.saturating_add(1);
        }
        match expr {
            Expr::Call(_, args, _) => self.logs.call(args),
            Expr::Const(super::value::Value::Str(text)) => {
                let suffix = std::path::Path::new(&**text).extension().and_then(std::ffi::OsStr::to_str);
                if matches!(suffix, Some("gif" | "webp")) {
                    self.foreign_image = Some(text.clone());
                }
            }
            _ => {}
        }
    }

    fn expr(&mut self, expr: &'a Expr) -> Result<(), String> {
        if !self.names_only {
            self.note(expr);
            self.modules.show(expr);
        }
        match expr {
            Expr::Name(name) => return self.load_name(name),
            Expr::Attr(object, attr) if !self.names_only => {
                self.modules.calls_vars |= &*attr.id == super::attrs::VARS_SNAPSHOT;
                self.logs.attribute(object, &attr.id);
                self.attrs.insert(attr.id.clone());
                self.has_classes |= makes_classes(&attr.id);
                if matches!(&**object, Expr::Name(_) | Expr::Attr(..)) {
                    self.modules.reads.push((&**object, &*attr.id));
                }
            }
            Expr::Walrus(name, value) => {
                self.expr(value)?;
                let outer = self.scopes.iter().rposition(|scope| scope.kind != ScopeKind::Comprehension);
                let outer = outer.and_then(|at| self.scopes.get(at..)).unwrap_or_default();
                if outer.len() > 1 && outer.first().is_some_and(|scope| scope.kind == ScopeKind::Class) {
                    return Err("assignment expression within a comprehension in a class body".into());
                }
                return self.bind_name(name);
            }
            Expr::Lambda(def) => return self.function(def),
            Expr::Comp(comp) => return self.comprehension(comp),
            // __import__("name") checks like `import name`.
            Expr::Call(func, args, _)
                if last_name(func).is_some_and(|name| matches!(name, "__import__" | "import_module"))
                    && let [Arg::Pos(Expr::Const(super::value::Value::Str(module)))] = args.as_slice() =>
            {
                self.imports.push(Import { module: module.clone(), member: None });
            }
            Expr::Call(func, args, _)
                if let Expr::Name(name) = &**func
                    && matches!(&*name.id, "exec" | "eval" | "globals")
                    && !self.module_bound.contains(&name.id) =>
            {
                self.made_code(&name.id, args)?;
            }
            Expr::Sub(object, _)
                if self.made.runs > 0
                    && let Expr::Name(name) = &**object =>
            {
                self.subscripted.push(name.id.clone());
            }
            Expr::Call(func, args, _) if let Some(category) = filters_warnings(func) => {
                self.resources.shown |= shows_resources(args, category);
            }
            Expr::Call(func, args, _)
                if args.is_empty() && matches!(&**func, Expr::Name(name) if &*name.id == "super") =>
            {
                if let Some(scope) = self.scopes.last() {
                    scope.info.calls_super.set(true);
                }
            }
            _ => {}
        }
        visit_children(expr, &mut |child| self.expr(child))
    }

    /// A call of `exec`, `eval` or `globals`.
    fn made_code(&mut self, function: &str, args: &[Arg]) -> Result<(), String> {
        if function == "globals" {
            self.made.shares = true;
            return Ok(());
        }
        let repeats = self.loop_depth > 0 || !self.scopes.is_empty();
        self.made.runs = self.made.runs.saturating_add(if repeats { usize::MAX } else { 1 });
        match args {
            [Arg::Pos(_)] if !self.scopes.is_empty() => {
                return Err(format!("{function} without variables in a function"));
            }
            [Arg::Pos(_)] => self.made.shares = true,
            [_, Arg::Pos(Expr::Name(name))] if self.scopes.is_empty() => {
                self.spaces.push(name.id.clone());
            }
            [_, Arg::Pos(Expr::Dict(_) | Expr::Call(..))] => {}
            _ => return Err(format!("the arguments of {function}")),
        }
        Ok(())
    }

    /// Fails if a dictionary with the variables of made code is used in any other way, which could
    /// show the order they are in or change them behind the back of a function.
    fn check_spaces(&self) -> Result<(), String> {
        let count = |names: &[Text], name: &Text| names.iter().filter(|other| *other == name).count();
        let known = |name| count(&self.spaces, name).saturating_add(count(&self.subscripted, name));
        let other = self.spaces.iter().find(|name| count(&self.loads, name) != known(name));
        other.map_or(Ok(()), |name| Err(format!("another use of the variables in {name}")))
    }

    /// What a loop or comprehension goes over.
    fn looped(&mut self, iterable: &'a Expr) -> Result<(), String> {
        if let (Expr::Name(name), 0, Some(scope)) = (iterable, self.loop_depth, self.scopes.last_mut()) {
            scope.looped.push(name);
        }
        self.expr(iterable)
    }

    fn comprehension(&mut self, comp: &'a Comp) -> Result<(), String> {
        self.has_jit_sites = true;
        self.looped(&first_clause(comp)?.iter)?;
        let mut bindings = Bindings::default();
        for clause in &comp.fors {
            target_bindings(&clause.target, &mut bindings.names);
        }
        self.push_scope(&comp.scope, Vec::new(), bindings, ScopeKind::Comprehension)?;
        for (i, clause) in comp.fors.iter().enumerate() {
            if i > 0 {
                self.expr(&clause.iter)?;
            }
            self.target(&clause.target)?;
            for cond in &clause.ifs {
                self.expr(cond)?;
            }
        }
        self.expr(&comp.elt)?;
        if let Some(v) = &comp.value {
            self.expr(v)?;
        }
        self.scopes.pop();
        Ok(())
    }
}

#[test]
fn jit_sites_follow_the_resolved_tree() -> Result<(), String> {
    for (source, expected) in [
        ("print('def for while lambda')", false),
        ("print([x for x in range(4)])", true),
        ("if True:\n    for i in range(4): pass", true),
        ("while False: pass", true),
        ("class C:\n    def f(self): pass", true),
        ("print((lambda x: x)(1))", true),
    ] {
        let module = super::parser::parse_module(source).map_err(|(_, reason)| reason)?;
        if resolve(&module)?.has_jit_sites != expected {
            return Err(format!("expected has_jit_sites={expected} for {source:?}"));
        }
    }
    Ok(())
}
