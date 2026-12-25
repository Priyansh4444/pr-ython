//! The `warnings` module: `warn`, the filters with `CPython`'s defaults, and `catch_warnings`.

use super::builtins::{Kw, arity, no_kw, take_kw};
use super::interp::{Interp, R, unsupported};
use super::modules::through_library;
use super::objects::{Obj, Pattern};
use super::shared::Text;
use super::value::{ClassObj, ExcKind, ExcObj, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Error,
    Ignore,
    Always,
    Default,
    Module,
    Once,
}

/// A class of warnings.
#[derive(Clone, Debug)]
enum Category {
    Builtin(ExcKind),
    Class(Rc<ClassObj>),
}

impl Category {
    fn of(value: &Value) -> Option<Self> {
        let (category, kind) = match value {
            Value::ExcType(kind) => (Self::Builtin(*kind), *kind),
            Value::Class(class) => (Self::Class(class.clone()), class.exc_base?),
            _ => return None,
        };
        kind.is_subclass(ExcKind::Warning).then_some(category)
    }

    fn is_subclass(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Builtin(kind), Self::Builtin(other)) => kind.is_subclass(*other),
            (Self::Class(class), Self::Class(other)) => class.is_subclass(other),
            (Self::Class(class), Self::Builtin(other)) => class.exc_base.is_some_and(|kind| kind.is_subclass(*other)),
            (Self::Builtin(_), Self::Class(_)) => false,
        }
    }

    /// A number no other class has.
    fn id(&self) -> usize {
        match self {
            Self::Builtin(kind) => kind.name().as_ptr().addr(),
            Self::Class(class) => Rc::as_ptr(class).addr(),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Builtin(kind) => kind.short_name(),
            Self::Class(class) => &class.name,
        }
    }

    fn value(&self) -> Value {
        match self {
            Self::Builtin(kind) => Value::ExcType(*kind),
            Self::Class(class) => Value::Class(class.clone()),
        }
    }
}

#[derive(Clone, Debug)]
enum Module {
    Any,
    /// `__main__`, in a default filter.
    Main,
    Matching(Rc<Pattern>),
}

#[derive(Clone, Debug)]
struct Filter {
    action: Action,
    /// The action's name: `all` is another one than `always`.
    name: Text,
    message: Option<Rc<Pattern>>,
    category: Category,
    module: Module,
    line: i64,
}

impl Filter {
    fn default(action: Action, category: ExcKind, module: Module) -> Self {
        let name = if action == Action::Ignore { "ignore" } else { "default" };
        Self { action, name: name.into(), message: None, category: Category::Builtin(category), module, line: 0 }
    }

    fn same(&self, other: &Self) -> bool {
        let pattern = |one: &Pattern, other: &Pattern| one.source.repr_string() == other.source.repr_string();
        self.name == other.name
            && self.category.id() == other.category.id()
            && self.line == other.line
            && match (&self.message, &other.message) {
                (Some(one), Some(other)) => pattern(one, other),
                (None, None) => true,
                _ => false,
            }
            && match (&self.module, &other.module) {
                (Module::Matching(one), Module::Matching(other)) => pattern(one, other),
                (Module::Any, Module::Any) | (Module::Main, Module::Main) => true,
                _ => false,
            }
    }
}

/// What has been shown: the module and the line it was for, its text and its category. A line of
/// -1 stands for the whole module.
type Shown = (usize, i64, Text, usize);

#[derive(Debug)]
pub struct State {
    filters: Vec<Filter>,
    /// Where warnings go instead of to `sys.stderr`.
    log: Option<Value>,
    /// Changing the filters makes all that has been shown forgotten.
    changed: bool,
    shown: HashSet<Shown>,
    once: HashSet<(Text, usize)>,
    /// The calls of library functions written in Python that run now, as how many frames there were
    /// before. Their frames count for `stacklevel`.
    pub library_calls: Option<Vec<usize>>,
}

impl Default for State {
    fn default() -> Self {
        use ExcKind::{DeprecationWarning, ImportWarning, PendingDeprecationWarning, ResourceWarning};
        let ignored = [DeprecationWarning, PendingDeprecationWarning, ImportWarning, ResourceWarning];
        let shown = Filter::default(Action::Default, DeprecationWarning, Module::Main);
        let ignored = ignored.map(|category| Filter::default(Action::Ignore, category, Module::Any));
        Self {
            filters: std::iter::once(shown).chain(ignored).collect(),
            log: None,
            changed: false,
            shown: HashSet::new(),
            once: HashSet::new(),
            library_calls: None,
        }
    }
}

/// What `catch_warnings` recorded.
#[derive(Debug)]
pub struct Caught {
    message: Value,
    category: Category,
    place: Place,
}

impl Caught {
    pub fn attr(&self, name: &str) -> Option<Value> {
        Some(match name {
            "message" => self.message.clone(),
            "category" => self.category.value(),
            "filename" => Value::Str(self.place.file.clone()),
            "lineno" => Value::Int(self.place.line),
            "module" => Value::str(self.place.module),
            "line" | "file" | "source" => Value::None,
            _ => return None,
        })
    }

    pub fn text(&self) -> String {
        format!(
            "{{message : {}, category : {}, module : {}, filename : {}, lineno : {}, line : None}}",
            self.message.repr_string(),
            Value::str(self.category.name()).repr_string(),
            Value::str(self.place.module).repr_string(),
            Value::Str(self.place.file.clone()).repr_string(),
            self.place.line
        )
    }
}

/// `warnings.catch_warnings(...)`, with what it restores once it is entered.
#[derive(Debug)]
pub struct Catch {
    record: bool,
    filter: Option<Filter>,
    entered: Cell<bool>,
    saved: RefCell<Option<(Vec<Filter>, Option<Value>)>>,
}

impl Catch {
    pub const fn text(&self) -> &'static str {
        if self.record { "catch_warnings(record=True)" } else { "catch_warnings()" }
    }
}

/// Where a warning is about.
#[derive(Clone, Debug)]
pub struct Place {
    pub file: Text,
    pub line: i64,
    module: &'static str,
    /// The module's number, 0 for the program.
    index: usize,
}

fn parse_action(value: &Value) -> R<(Action, Text)> {
    let Value::Str(name) = value else { return unsupported("the action of a warning filter") };
    let action = match &**name {
        "error" => Action::Error,
        "ignore" => Action::Ignore,
        "always" | "all" => Action::Always,
        "default" => Action::Default,
        "module" => Action::Module,
        "once" => Action::Once,
        _ => return Err(Interp::exc(ExcKind::ValueError, format!("invalid action: {}", value.repr_string()))),
    };
    Ok((action, name.clone()))
}

/// The arguments of a function by the names of its parameters.
fn arguments<const N: usize>(name: &str, args: &[Value], mut kw: Kw, params: [&str; N]) -> R<[Option<Value>; N]> {
    arity(args, 0, N, name)?;
    let mut given = args.iter().cloned();
    let values = params.map(|param| given.next().or_else(|| take_kw(&mut kw, param)));
    no_kw(&kw, name)?;
    Ok(values)
}

fn line_number(value: Option<&Value>) -> R<i64> {
    match value {
        None => Ok(0),
        Some(Value::Int(line @ 0..)) => Ok(*line),
        Some(Value::Int(_)) => Err(Interp::exc(ExcKind::ValueError, "lineno must be an int >= 0")),
        Some(_) => unsupported("the line of a warning filter"),
    }
}

/// The filter that `simplefilter` adds for its action, category and line.
fn simple_filter(values: [Option<Value>; 3]) -> R<Filter> {
    let [action, category, line] = values;
    let Some(action) = action else { return unsupported("a warning filter without an action") };
    let (action, name) = parse_action(&action)?;
    let category = category.map_or(Some(Category::Builtin(ExcKind::Warning)), |value| Category::of(&value));
    let Some(category) = category else { return unsupported("the category of a warning filter") };
    Ok(Filter { action, name, message: None, category, module: Module::Any, line: line_number(line.as_ref())? })
}

impl Interp {
    /// Whether a `ResourceWarning` would show with `filters`, which unclosed files have.
    fn check_resources(&self) -> R<()> {
        let resource = Category::Builtin(ExcKind::ResourceWarning);
        let shows = self.warnings.filters.iter().find(|filter| resource.is_subclass(&filter.category));
        if shows.is_none_or(|filter| filter.action != Action::Ignore) && self.imports.resources.opened != 0 {
            return unsupported("files that may stay open where a ResourceWarning shows");
        }
        Ok(())
    }

    fn add_filter(&mut self, filter: Filter, append: bool) -> R<()> {
        let filters = &mut self.warnings.filters;
        let known = filters.iter().position(|other| other.same(&filter));
        match (append, known) {
            (true, Some(_)) => {}
            (true, None) => filters.push(filter),
            (false, _) => {
                if let Some(known) = known {
                    filters.remove(known);
                }
                filters.insert(0, filter);
            }
        }
        self.warnings.changed = true;
        self.check_resources()
    }

    fn filter_pattern(&mut self, value: Option<Value>, name: &str, flags: i64) -> R<Option<Rc<Pattern>>> {
        match value {
            None => Ok(None),
            Some(Value::Str(text)) if text.is_empty() => Ok(None),
            Some(value @ Value::Str(_)) => super::re::compile(self, &value, flags, None).map(Some),
            Some(_) => Err(Self::type_error(format!("{name} must be a string"))),
        }
    }

    fn filter_warnings(&mut self, args: &[Value], kw: Kw) -> R<()> {
        let names = ["action", "message", "category", "module", "lineno", "append"];
        let [action, message, category, module, line, append] = arguments("filterwarnings", args, kw, names)?;
        if category.as_ref().is_some_and(|value| Category::of(value).is_none()) {
            return unsupported("the category of a warning filter");
        }
        let mut filter = simple_filter([action, category, line])?;
        filter.message = self.filter_pattern(message, "message", super::re::IGNORECASE)?;
        filter.module = self.filter_pattern(module, "module", 0)?.map_or(Module::Any, Module::Matching);
        self.add_filter(filter, append.is_some_and(|append| append.truthy()))
    }

    /// The frame that a warning with this `stacklevel` is about.
    fn warned_place(&self, level: i64) -> R<Place> {
        let depth = self.stack.len();
        let above = usize::try_from(level.max(1)).unwrap_or(usize::MAX);
        let Some((_, line)) = depth.checked_sub(above).and_then(|at| self.stack.get(at)) else {
            return Ok(Place { file: "<sys>".into(), line: 0, module: "sys", index: usize::MAX });
        };
        // The frames from here on that a function of the library has called.
        let inner = depth.saturating_sub(above).saturating_add(1);
        let between = |calls: &Vec<usize>| calls.iter().any(|frames| (inner..depth).contains(frames));
        if above > 1 && self.warnings.library_calls.as_ref().is_some_and(between) {
            return unsupported("a stacklevel that reaches the library");
        }
        Ok(self.place(*line))
    }

    pub fn place(&self, line: u32) -> Place {
        let (index, number) = super::imports::place(line);
        let module = index.and_then(|index| self.imports.get(index));
        Place {
            file: module.map_or(&*self.file, |module| &*module.file).into(),
            line: i64::from(number),
            module: self.module_name(line),
            index: index.map_or(0, |index| index.saturating_add(1)),
        }
    }

    /// `warnings.warn`.
    fn warn(&mut self, args: &[Value], mut kw: Kw) -> R<()> {
        if take_kw(&mut kw, "skip_file_prefixes").is_some_and(|prefixes| prefixes.truthy()) {
            return unsupported("warn() with skip_file_prefixes");
        }
        let names = ["message", "category", "stacklevel", "source"];
        let [message, category, level, source] = arguments("warn", args, kw, names)?;
        let Some(message) = message else { return unsupported("warn() without a message") };
        if source.is_some_and(|source| !matches!(source, Value::None)) {
            return unsupported("warn() with a source");
        }
        let level = match level {
            None => 1,
            Some(Value::Int(level)) => level,
            Some(_) => return unsupported("the stacklevel of a warning"),
        };
        let given = match &message {
            Value::Exc(exc) if exc.kind.is_subclass(ExcKind::Warning) => {
                Some(exc.class.as_ref().map_or(Category::Builtin(exc.kind), |class| Category::Class(class.clone())))
            }
            _ => None,
        };
        let category = match (given, category) {
            (Some(category), _) => category,
            (None, None | Some(Value::None)) => Category::Builtin(ExcKind::UserWarning),
            (None, Some(value)) => {
                let Some(category) = Category::of(&value) else { return Err(not_a_category(&value)) };
                category
            }
        };
        let place = self.warned_place(level)?;
        self.warn_explicit(message, &category, place)
    }

    /// A `DeprecationWarning` by the library about the line that runs.
    pub fn deprecated(&mut self, message: &'static str) -> R<()> {
        let place = self.place(self.line());
        self.warn_explicit(Value::str(message), &Category::Builtin(ExcKind::DeprecationWarning), place)
    }

    /// A `RuntimeWarning` by a function in C about the line that runs.
    pub fn runtime_warning(&mut self, message: &str) -> R<()> {
        if super::parser::is_in_span(self.line()) {
            return unsupported("a warning about one of several lines");
        }
        let place = self.place(self.line());
        self.warn_explicit(Value::str(message), &Category::Builtin(ExcKind::RuntimeWarning), place)
    }

    /// The warning about an invalid escape sequence in a source that the program parses.
    pub fn invalid_escape(&mut self, file: &Text, line: u32, letter: char) -> R<()> {
        let matching = |filter: &Filter| matches!(filter.module, Module::Matching(_)) || filter.action == Action::Error;
        if self.warnings.filters.iter().any(matching) {
            return unsupported("a filter for warnings about a source");
        }
        let place = Place { file: file.clone(), line: line.into(), module: "", index: 0 };
        let category = Category::Builtin(ExcKind::SyntaxWarning);
        let message: Text = super::invalid_escape(letter).into();
        let action = self.warning_action(&message, &category, &place)?;
        if action == Action::Ignore {
            return Ok(());
        }
        let message = Value::Exc(Rc::new(ExcObj::new(ExcKind::SyntaxWarning, vec![Value::Str(message)], true)));
        self.show_warning(message, &category, place)
    }

    fn warn_explicit(&mut self, message: Value, category: &Category, place: Place) -> R<()> {
        let (text, message) = match message {
            Value::Exc(_) => (self.str_value(&message)?.into(), message),
            Value::Str(text) => {
                let args = vec![Value::Str(text.clone())];
                let message = match category {
                    Category::Builtin(kind) => Value::Exc(Rc::new(ExcObj::new(*kind, args, true))),
                    Category::Class(class) => super::classes::instantiate(self, class, args, Vec::new())?,
                };
                (text, message)
            }
            _ => return unsupported("a warning whose message is no string"),
        };
        if std::mem::take(&mut self.warnings.changed) {
            self.warnings.shown.clear();
            self.warnings.once.clear();
        }
        let key = (place.index, place.line, text, category.id());
        if self.warnings.shown.contains(&key) {
            return Ok(());
        }
        let action = self.warning_action(&key.2, category, &place)?;
        let (_, _, text, id) = &key;
        let again = match action {
            Action::Ignore => return Ok(()),
            Action::Error => {
                let Value::Exc(message) = message else { return unsupported("a warning that is no exception") };
                return Err(super::interp::Ex::Py(message));
            }
            Action::Always | Action::Default => false,
            Action::Module => !self.warnings.shown.insert((place.index, -1, text.clone(), *id)),
            Action::Once => !self.warnings.once.insert((text.clone(), *id)),
        };
        if action != Action::Always {
            self.warnings.shown.insert(key);
        }
        if again { Ok(()) } else { self.show_warning(message, category, place) }
    }

    /// The action of the first filter that matches.
    fn warning_action(&mut self, text: &Text, category: &Category, place: &Place) -> R<Action> {
        let mut at = 0_usize;
        while let Some(filter) = self.warnings.filters.get(at) {
            at = at.saturating_add(1);
            if !category.is_subclass(&filter.category) || filter.line != 0 && filter.line != place.line {
                continue;
            }
            let action = filter.action;
            let message = filter.message.clone();
            let module = match &filter.module {
                Module::Main if place.module != "__main__" => continue,
                Module::Any | Module::Main => None,
                Module::Matching(module) => Some(module.clone()),
            };
            if self.fits(message.as_ref(), Value::Str(text.clone()))?
                && self.fits(module.as_ref(), Value::str(place.module))?
            {
                return Ok(action);
            }
        }
        Ok(Action::Default)
    }

    fn fits(&mut self, pattern: Option<&Rc<Pattern>>, text: Value) -> R<bool> {
        let Some(pattern) = pattern else { return Ok(true) };
        super::re::pattern_method(self, pattern, "match", vec![text], Vec::new()).map(|found| found.truthy())
    }

    fn show_warning(&mut self, message: Value, category: &Category, place: Place) -> R<()> {
        if let Some(Value::List(log)) = &self.warnings.log {
            let caught = Caught { message, category: category.clone(), place };
            log.borrow_mut().push(Value::Obj(Rc::new(Obj::Caught(Box::new(caught)))));
            return Ok(());
        }
        let shown = self.str_value(&message)?;
        let Place { file, line, .. } = place;
        let mut text = format!("{file}:{line}: {}: {shown}\n", category.name());
        // CPython reads the line at this point too.
        if file.starts_with('/')
            && let Ok(source) = std::fs::read_to_string(&*file)
            && let Some(source) = u32::try_from(line).ok().and_then(|line| super::source_line(&source, line))
            && let source = source.trim()
            && !source.is_empty()
        {
            text.push_str("  ");
            text.push_str(source);
            text.push('\n');
        }
        if let Some(target) = self.streams.1.clone() {
            return super::builtins::write_to(self, Some(&target), &text);
        }
        self.write_stderr(&text);
        Ok(())
    }

    /// Enters `catch_warnings`.
    pub fn catch_warnings(&mut self, catch: &Catch) -> R<Value> {
        if catch.entered.replace(true) {
            let message = "Cannot enter catch_warnings() twice";
            return through_library(Err(Self::exc(ExcKind::RuntimeError, message)));
        }
        let state = &mut self.warnings;
        *catch.saved.borrow_mut() = Some((state.filters.clone(), state.log.clone()));
        state.changed = true;
        if catch.record {
            state.log = Some(Value::list(Vec::new()));
        }
        let log = if catch.record { state.log.clone() } else { None };
        if let Some(filter) = &catch.filter {
            self.add_filter(filter.clone(), false)?;
        }
        Ok(log.unwrap_or(Value::None))
    }

    /// Leaves `catch_warnings`.
    pub fn restore_warnings(&mut self, catch: &Catch) {
        if let Some((filters, log)) = catch.saved.borrow_mut().take() {
            self.warnings.filters = filters;
            self.warnings.log = log;
            self.warnings.changed = true;
        }
    }

    /// Runs what `CPython` does in frames of its library.
    pub fn in_library_call<T>(&mut self, run: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let frames = self.stack.len();
        if let Some(calls) = &mut self.warnings.library_calls {
            calls.push(frames);
        }
        let result = run(self);
        if let Some(calls) = &mut self.warnings.library_calls {
            calls.pop();
        }
        result
    }
}

fn not_a_category(value: &Value) -> super::interp::Ex {
    let what = match value {
        Value::Class(class) => format!("class '{}'", class.name),
        Value::ExcType(kind) => format!("class '{}'", kind.short_name()),
        Value::Type(kind) => format!("class '{}'", kind.name()),
        other => format!("'{}'", other.type_name()),
    };
    Interp::type_error(format!("category must be a Warning subclass, not {what}"))
}

/// Calls a function of the module.
pub fn function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    match name {
        "warn" => interp.warn(args, kw)?,
        "simplefilter" => {
            let names = ["action", "category", "lineno", "append"];
            let [action, category, line, append] = arguments(name, args, kw, names)?;
            let filter = simple_filter([action, category, line])?;
            interp.add_filter(filter, append.is_some_and(|append| append.truthy()))?;
        }
        "filterwarnings" => interp.filter_warnings(args, kw)?,
        "resetwarnings" => {
            no_kw(&kw, name)?;
            arity(args, 0, 0, name)?;
            interp.warnings.filters.clear();
            interp.warnings.changed = true;
            interp.check_resources()?;
        }
        "catch_warnings" => {
            arity(args, 0, 0, name)?;
            let record = take_kw(&mut kw, "record").is_some_and(|record| record.truthy());
            let [action, category, line] = ["action", "category", "lineno"].map(|name| take_kw(&mut kw, name));
            no_kw(&kw, name)?;
            let filter = match action {
                None | Some(Value::None) => None,
                // CPython looks at it later.
                action => match simple_filter([action, category, line]) {
                    Ok(filter) => Some(filter),
                    Err(_) => return unsupported("the action of catch_warnings"),
                },
            };
            let catch = Catch { record, filter, entered: Cell::new(false), saved: RefCell::new(None) };
            return Ok(Value::Obj(Rc::new(Obj::CatchWarnings(Box::new(catch)))));
        }
        _ => return unsupported(format!("warnings.{name}")),
    }
    Ok(Value::None)
}
