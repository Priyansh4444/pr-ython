//! `logging`: loggers and their hierarchy, levels, the stream, file and null handlers, formatters
//! of the three styles, `basicConfig` and the last resort for records nobody handles.

use super::builtins::{Kw, call_method, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::modules::through_library;
use super::objects::Obj;
use super::shared::Text;
use super::value::{ExcKind, ListItems, Value};
use num_traits::AsPrimitive;
use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::rc::{Rc, Weak};

/// What `threading.get_ident()` gives: the C library's name for this thread, which is a number in
/// some and a pointer in others.
fn thread_ident() -> i64 {
    // SAFETY: the call always succeeds, and either kind of name has the size of a pointer.
    let ident: isize = unsafe { std::mem::transmute_copy(&libc::pthread_self()) };
    ident.as_()
}

/// The names of attributes and methods of loggers, handlers and formatters.
pub const ATTRS: &[&str] = &[
    "addHandler",
    "removeHandler",
    "hasHandlers",
    "setLevel",
    "getEffectiveLevel",
    "isEnabledFor",
    "getChild",
    "setFormatter",
    "propagate",
    "handlers",
    "disabled",
    "parent",
    "level",
    "formatter",
    "baseFilename",
    "terminator",
    "stream",
    "datefmt",
];

pub const BASIC_FORMAT: &str = "%(levelname)s:%(name)s:%(message)s";
const WARNING: i64 = 30;

#[derive(Debug)]
pub enum Object {
    Logger(Logger),
    Handler(Handler),
    Formatter(Formatter),
}

#[derive(Debug)]
pub struct Logger {
    name: Text,
    level: Cell<i64>,
    propagate: Cell<bool>,
    disabled: Cell<bool>,
    handlers: RefCell<Rc<RefCell<ListItems>>>,
}

#[derive(Debug)]
enum Output {
    /// What it writes to.
    Stream(Value),
    /// The absolute path, the mode, the encoding and the file once open.
    File(Text, Text, Option<Value>, RefCell<Option<Value>>),
    Null,
    /// The last resort, which writes to whatever `sys.stderr` is.
    Stderr,
}

#[derive(Debug)]
pub struct Handler {
    output: Output,
    level: Cell<i64>,
    formatter: RefCell<Option<Value>>,
    terminator: RefCell<Text>,
    closed: Cell<bool>,
}

#[derive(Debug)]
pub struct Formatter {
    format: Text,
    date_format: Option<Text>,
    style: Style,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Percent,
    Brace,
    Dollar,
}

struct State {
    root: Value,
    loggers: Vec<(Text, Value)>,
    /// What levels are called, and the levels that names stand for, which keep those replaced.
    names: Vec<(i64, Text)>,
    levels: Vec<(Text, i64)>,
    disabled: i64,
    /// When the program imported the module.
    start: i64,
    last_resort: Value,
    /// All handlers, for `shutdown`.
    handlers: Vec<Weak<Obj>>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn new(object: Object) -> Value {
    Value::Obj(Rc::new(Obj::Logging(Box::new(object))))
}

fn new_logger(name: &str, level: i64) -> Value {
    let logger = Logger {
        name: name.into(),
        level: Cell::new(level),
        propagate: Cell::new(true),
        disabled: Cell::new(false),
        handlers: RefCell::default(),
    };
    new(Object::Logger(logger))
}

fn new_handler(output: Output, level: i64) -> Value {
    new(Object::Handler(Handler {
        output,
        level: Cell::new(level),
        formatter: RefCell::new(None),
        terminator: RefCell::new("\n".into()),
        closed: Cell::new(false),
    }))
}

/// Adds a handler to those that `shutdown` closes.
fn registered(handler: Value) -> Value {
    if let Value::Obj(object) = &handler {
        let object = Rc::downgrade(object);
        with_state(|state| state.handlers.push(object));
    }
    handler
}

/// The program imports the module.
pub fn start() -> R<()> {
    let now = super::modules::clock_ns(libc::CLOCK_REALTIME)?;
    with_state(|state| state.start = now);
    Ok(())
}

fn with_state<T>(run: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(|state| {
        let state = state.get_or_insert_with(|| {
            let known = [(50, "CRITICAL"), (40, "ERROR"), (30, "WARNING"), (20, "INFO"), (10, "DEBUG"), (0, "NOTSET")];
            State {
                root: new_logger("root", WARNING),
                loggers: Vec::new(),
                names: known.iter().map(|(level, name)| (*level, Text::from(*name))).collect(),
                levels: known.iter().chain(&[(50, "FATAL"), (30, "WARN")]).map(|(l, n)| (Text::from(*n), *l)).collect(),
                disabled: 0,
                start: 0,
                last_resort: new_handler(Output::Stderr, WARNING),
                handlers: Vec::new(),
            }
        });
        run(state)
    })
}

fn object_of(value: &Value) -> Option<&Object> {
    match value {
        Value::Obj(obj) if let Obj::Logging(object) = &**obj => Some(object),
        _ => None,
    }
}

fn logger_of(value: &Value) -> Option<&Logger> {
    match object_of(value) {
        Some(Object::Logger(logger)) => Some(logger),
        _ => None,
    }
}

fn handler_of(value: &Value) -> R<&Handler> {
    match object_of(value) {
        Some(Object::Handler(handler)) => Ok(handler),
        _ => unsupported("a handler of logging that it does not make"),
    }
}

/// The name of a level, or `Level n`.
fn level_name(level: i64) -> Text {
    with_state(|state| state.names.iter().find(|(number, _)| *number == level).map(|(_, name)| name.clone()))
        .unwrap_or_else(|| format!("Level {level}").into())
}

fn level_of_name(name: &str) -> Option<i64> {
    with_state(|state| state.levels.iter().find(|(known, _)| **known == *name).map(|(_, level)| *level))
}

/// `_checkLevel`.
fn check_level(level: &Value) -> R<i64> {
    match level {
        Value::Int(level) => Ok(*level),
        Value::Str(name) => level_of_name(name)
            .ok_or_else(|| Interp::exc(ExcKind::ValueError, format!("Unknown level: {}", level.repr_string()))),
        _ => unsupported("this level"),
    }
}

/// `logging.root`.
pub fn root() -> Value {
    with_state(|state| state.root.clone())
}

/// `getLogger(name)`.
fn get_logger(name: &str) -> Value {
    if name.is_empty() || name == "root" {
        return root();
    }
    with_state(|state| {
        if let Some((_, logger)) = state.loggers.iter().find(|(known, _)| **known == *name) {
            return logger.clone();
        }
        let logger = new_logger(name, 0);
        state.loggers.push((name.into(), logger.clone()));
        logger
    })
}

/// `getLogger` of a name that the program gives.
fn named_logger(name: &str) -> R<Value> {
    if name.contains("..") { unsupported("this name of a logger") } else { Ok(get_logger(name)) }
}

/// The logger above, which is the nearest one whose name the name starts with.
fn parent(logger: &Logger) -> Option<Value> {
    if is_root(logger) {
        return None;
    }
    let mut name = &*logger.name;
    while let Some((above, _)) = name.rsplit_once('.') {
        let found =
            with_state(|state| state.loggers.iter().find(|(known, _)| **known == *above).map(|(_, v)| v.clone()));
        if found.is_some() {
            return found;
        }
        name = above;
    }
    Some(root())
}

fn is_root(logger: &Logger) -> bool {
    logger_of(&root()).is_some_and(|root| std::ptr::eq(root, logger))
}

fn effective_level(logger: &Logger) -> i64 {
    let mut level = logger.level.get();
    let mut above = parent(logger);
    while level == 0
        && let Some(value) = above
        && let Some(next) = logger_of(&value)
    {
        (level, above) = (next.level.get(), parent(next));
    }
    level
}

fn enabled_for(logger: &Logger, level: i64) -> bool {
    !logger.disabled.get() && with_state(|state| state.disabled) < level && level >= effective_level(logger)
}

/// What a record holds, as the names a format reads.
struct Record {
    fields: Vec<(Text, Value)>,
    level: i64,
}

impl Record {
    /// One that tells nothing yet of where it was made.
    fn new(name: &Text, level: i64, msg: Value, args: Value) -> R<Self> {
        let now = super::modules::clock_ns(libc::CLOCK_REALTIME)?;
        let since = now.saturating_sub(with_state(|state| state.start));
        let millis = now.rem_euclid(1_000_000_000).div_euclid(1_000_000);
        let fields = [
            ("name", Value::Str(name.clone())),
            ("msg", msg),
            ("args", args),
            ("levelname", Value::Str(level_name(level))),
            ("levelno", Value::Int(level)),
            ("pathname", Value::str("")),
            ("filename", Value::str("")),
            ("module", Value::str("")),
            ("exc_info", Value::None),
            ("exc_text", Value::None),
            ("stack_info", Value::None),
            ("lineno", Value::Int(1)),
            ("funcName", Value::str("")),
            ("created", Value::Float(super::modules::ns_to_seconds(now))),
            ("msecs", Value::Float(AsPrimitive::<f64>::as_(millis))),
            ("relativeCreated", Value::Float(AsPrimitive::<f64>::as_(since) / 1e6)),
            ("thread", Value::Int(thread_ident())),
            ("threadName", Value::str("MainThread")),
            ("processName", Value::str("MainProcess")),
            ("process", Value::Int(i64::from(std::process::id()))),
            ("taskName", Value::None),
        ];
        Ok(Self { fields: fields.into_iter().map(|(name, value)| (name.into(), value)).collect(), level })
    }

    fn get(&self, name: &str) -> Option<&Value> {
        self.fields.iter().find(|(known, _)| **known == *name).map(|(_, value)| value)
    }

    fn set(&mut self, name: &str, value: Value) {
        match self.fields.iter_mut().find(|(known, _)| **known == *name) {
            Some((_, slot)) => *slot = value,
            None => self.fields.push((name.into(), value)),
        }
    }
}

impl Interp {
    /// `Logger._log`, as `findCaller` and `makeRecord` make the record.
    fn make_record(&self, logger: &Logger, level: i64, msg: Value, args: Vec<Value>, mut kw: Kw) -> R<Record> {
        let extra = take_kw(&mut kw, "extra");
        if ["exc_info", "stack_info"].iter().any(|name| take_kw(&mut kw, name).is_some_and(|value| value.truthy())) {
            return unsupported("logging a traceback");
        }
        let stacklevel = match take_kw(&mut kw, "stacklevel") {
            None => 1,
            Some(Value::Int(level)) => level,
            Some(_) => return unsupported("this stacklevel"),
        };
        if !kw.is_empty() {
            return unsupported("logging with these keyword arguments");
        }
        let depth = self.stack.len();
        let above = usize::try_from(stacklevel.max(1)).unwrap_or(usize::MAX).min(depth.max(1));
        let Some((function, line)) = depth.checked_sub(above).and_then(|at| self.stack.get(at)).copied() else {
            return unsupported("logging without a caller");
        };
        // The last call into the library is the one that logs.
        let inner = depth.saturating_sub(above).saturating_add(1);
        let calls = self.warnings.library_calls.as_deref().and_then(<[usize]>::split_last);
        if calls.is_some_and(|(_, calls)| calls.iter().any(|frames| (inner..=depth).contains(frames)))
            || self.stack.iter().skip(depth.saturating_sub(above)).any(|(_, line)| self.imports.in_library(*line))
        {
            return unsupported("logging from the library");
        }
        let place = self.place(line);
        let file = place.file.clone();
        let base = file.rsplit('/').next().unwrap_or(&file).to_string();
        let module = base.rsplit_once('.').map_or(&*base, |(stem, _)| stem).to_string();
        let args = match args.as_slice() {
            [Value::Dict(dict)] if !dict.borrow().map.is_empty() => args.into_iter().next().unwrap_or(Value::None),
            [value] if super::abcs::is_mapping(value) => return unsupported("logging with this mapping"),
            _ => Value::tuple(args),
        };
        let mut record = Record::new(&logger.name, level, msg, args)?;
        record.set("pathname", Value::Str(file));
        record.set("filename", Value::string(base));
        record.set("module", Value::string(module));
        record.set("lineno", Value::Int(place.line));
        record.set("funcName", Value::str(function));
        match extra {
            None | Some(Value::None) => {}
            Some(Value::Dict(extra)) => {
                for (key, value) in &extra.borrow().map {
                    let Value::Str(key) = &key.0 else { return unsupported("extra with a key that is no str") };
                    if matches!(&**key, "message" | "asctime") || record.get(key).is_some() {
                        let shown = Value::Str(key.clone()).repr_string();
                        return Err(Self::exc(ExcKind::KeyError, format!("Attempt to overwrite {shown} in LogRecord")));
                    }
                    record.fields.push((key.clone(), value.clone()));
                }
            }
            Some(_) => return unsupported("extra that is no dict"),
        }
        Ok(record)
    }

    /// `Logger.handle` and `callHandlers`.
    fn handle_record(&mut self, logger: &Logger, record: &mut Record) -> R<()> {
        if logger.disabled.get() {
            return Ok(());
        }
        let mut found = 0usize;
        let mut current = Some(logger_value(logger));
        while let Some(value) = current {
            let Some(logger) = logger_of(&value) else { break };
            let handlers = logger.list().borrow().clone();
            for handler in &handlers {
                found = found.saturating_add(1);
                if record.level >= handler_of(handler)?.level.get() {
                    self.write_record(handler, record)?;
                }
            }
            current = logger.next();
        }
        if found == 0 {
            let last = with_state(|state| state.last_resort.clone());
            if record.level >= handler_of(&last)?.level.get() {
                self.write_record(&last, record)?;
            }
        }
        Ok(())
    }

    fn write_record(&mut self, handler_value: &Value, record: &mut Record) -> R<()> {
        let handler = handler_of(handler_value)?;
        let stream = match &handler.output {
            Output::Stream(stream) => stream.clone(),
            Output::Stderr => self.sys_stream(2),
            Output::File(.., file) => {
                if !self.reopen(handler)? {
                    return Ok(());
                }
                file.borrow().clone().unwrap_or(Value::None)
            }
            Output::Null => return Ok(()),
        };
        let formatter = handler.formatter.borrow().clone();
        let mut text = match formatter.as_ref().and_then(object_of) {
            Some(Object::Formatter(formatter)) => handled(self.format_record(formatter, record))?,
            _ => self.record_message(record)?,
        };
        text.push_str(&handler.terminator.borrow());
        let written = super::builtins::write_to(self, Some(&stream), &text).and_then(|()| match &stream {
            // Held back like what `print` writes, so that CPython can still run the program.
            Value::Obj(obj) if let Obj::Stream(fd) = &**obj => {
                self.out.flush(*fd);
                self.check_stdout()
            }
            _ => call_method(self, stream, "flush", Vec::new(), Kw::new()).map(|_| ()),
        });
        handled(written)
    }

    /// Opens the file of a handler if it is not open. One that was closed does not overwrite it.
    fn reopen(&mut self, handler: &Handler) -> R<bool> {
        let Output::File(path, mode, encoding, file) = &handler.output else { return Ok(false) };
        if file.borrow().is_none() {
            if handler.closed.get() && **mode == *"w" {
                return Ok(false);
            }
            let opened = handled(super::fs::open_path(self, path, mode, encoding.clone(), None, None))?;
            *file.borrow_mut() = Some(opened);
        }
        Ok(true)
    }

    /// `Formatter.format`.
    fn format_record(&mut self, formatter: &Formatter, record: &mut Record) -> R<String> {
        let message = self.record_message(record)?;
        record.set("message", Value::string(message));
        let format = &*formatter.format;
        let uses_time = match formatter.style {
            Style::Percent => format.contains("%(asctime)"),
            Style::Brace => format.contains("{asctime"),
            Style::Dollar => format.contains("$asctime") || format.contains("${asctime}"),
        };
        if uses_time {
            let time = Self::format_time(record, formatter.date_format.as_deref())?;
            record.set("asctime", Value::string(time));
        }
        match formatter.style {
            Style::Percent => {
                let mut dict = super::value::Map::default();
                for (name, value) in &record.fields {
                    dict.insert(super::value::Key(Value::Str(name.clone())), value.clone());
                }
                super::format::percent_format(self, format, &Value::dict(dict))
            }
            Style::Brace => super::strings::format_method(self, format, &[], &record.fields),
            Style::Dollar => self.substitute(format, record),
        }
    }

    /// `string.Template.substitute`.
    fn substitute(&mut self, format: &str, record: &Record) -> R<String> {
        let mut out = String::new();
        for (index, part) in template_parts(format)?.into_iter().enumerate() {
            if index % 2 == 0 {
                out.push_str(part);
            } else {
                let value = record.get(part).ok_or_else(|| missing_field(part))?.clone();
                out.push_str(&self.str_value(&value)?);
            }
        }
        Ok(out)
    }

    /// `LogRecord.getMessage`.
    fn record_message(&mut self, record: &Record) -> R<String> {
        let msg = record.get("msg").cloned().unwrap_or(Value::None);
        let message = handled(self.str_value(&msg))?;
        let args = record.get("args").cloned().unwrap_or(Value::None);
        if matches!(&args, Value::Tuple(items) if items.is_empty()) {
            return Ok(message);
        }
        handled(super::format::percent_format(self, &message, &args))
    }

    /// `Formatter.formatTime`.
    fn format_time(record: &Record, date_format: Option<&str>) -> R<String> {
        let created = record.get("created").cloned().unwrap_or(Value::None);
        let local = super::datetime::time_function("localtime", &[created])?;
        let date_format = date_format.filter(|format| !format.is_empty());
        let format = Value::str(date_format.unwrap_or("%Y-%m-%d %H:%M:%S"));
        let Value::Str(text) = super::datetime::time_function("strftime", &[format, local])? else {
            return unsupported("strftime");
        };
        if date_format.is_some() {
            return Ok(text.to_string());
        }
        let millis: i64 = match record.get("msecs") {
            Some(Value::Float(millis)) => millis.as_(),
            _ => 0,
        };
        Ok(format!("{text},{millis:03}"))
    }

    /// Logs a record at `level` through `logger`, if it is enabled for that.
    fn log(&mut self, logger_value: &Value, level: i64, args: Vec<Value>, kw: Kw) -> R<()> {
        let Some(logger) = logger_of(logger_value) else { return unsupported("logging through this object") };
        if !enabled_for(logger, level) {
            return Ok(());
        }
        let mut args = args.into_iter();
        let Some(msg) = args.next() else { return unsupported("logging without a message") };
        let mut record = self.make_record(logger, level, msg, args.collect(), kw)?;
        self.handle_record(logger, &mut record)
    }
}

/// `Handler.handleError` reports an error, and the program goes on.
fn handled<T>(result: R<T>) -> R<T> {
    match result {
        Err(Ex::Py(_)) => unsupported("an error while logging"),
        result => result,
    }
}

impl Logger {
    fn list(&self) -> Rc<RefCell<ListItems>> {
        self.handlers.borrow().clone()
    }

    /// The logger that also handles its records.
    fn next(&self) -> Option<Value> {
        if self.propagate.get() { parent(self) } else { None }
    }
}

fn logger_value(logger: &Logger) -> Value {
    if is_root(logger) {
        return root();
    }
    get_logger(&logger.name)
}

/// The level that a method that logs logs at.
fn method_level(name: &str) -> Option<i64> {
    Some(match name {
        "debug" => 10,
        "info" => 20,
        "warning" => 30,
        "error" => 40,
        "critical" | "fatal" => 50,
        _ => return None,
    })
}

/// Calls a method of a logger, handler or formatter.
pub fn method(interp: &mut Interp, receiver: &Value, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let Some(object) = object_of(receiver) else { return unsupported(name) };
    match object {
        Object::Logger(logger) => {
            if let Some(level) = method_level(name) {
                interp.log(receiver, level, args, kw)?;
                return Ok(Value::None);
            }
            logger_method(interp, receiver, logger, name, args, kw)
        }
        Object::Handler(handler) => handler_method(interp, handler, name, args, &kw),
        Object::Formatter(_) => unsupported(format!("Formatter.{name}")),
    }
}

fn one_argument(args: Vec<Value>, kw: &Kw, name: &str) -> R<Value> {
    match (<[Value; 1]>::try_from(args), kw.is_empty()) {
        (Ok([value]), true) => Ok(value),
        _ => unsupported(format!("these arguments of {name}")),
    }
}

fn logger_method(
    interp: &mut Interp,
    receiver: &Value,
    logger: &Logger,
    name: &str,
    args: Vec<Value>,
    kw: Kw,
) -> R<Value> {
    match name {
        "log" => {
            let mut args = args.into_iter();
            let level = match args.next() {
                Some(Value::Int(level)) => level,
                Some(Value::Bool(_) | Value::Obj(_)) => return unsupported("log() at this level"),
                Some(_) => return Err(Interp::exc(ExcKind::TypeError, "level must be an integer")),
                None => return unsupported("log() without a level"),
            };
            interp.log(receiver, level, args.collect(), kw)?;
            Ok(Value::None)
        }
        "setLevel" => {
            let level = one_argument(args, &kw, name)?;
            logger.level.set(through_library(check_level(&level))?);
            Ok(Value::None)
        }
        "getEffectiveLevel" if args.is_empty() => Ok(Value::Int(effective_level(logger))),
        "isEnabledFor" => match one_argument(args, &kw, name)? {
            Value::Int(level) => Ok(Value::Bool(enabled_for(logger, level))),
            _ => unsupported("isEnabledFor of this level"),
        },
        "addHandler" | "removeHandler" => {
            let handler = one_argument(args, &kw, name)?;
            handler_of(&handler)?;
            let handlers = logger.list();
            let mut handlers = handlers.borrow_mut();
            let at = handlers.iter().position(|known| same(known, &handler));
            match (name, at) {
                ("addHandler", None) => handlers.push(handler),
                ("removeHandler", Some(at)) => {
                    handlers.remove(at);
                }
                _ => {}
            }
            Ok(Value::None)
        }
        "hasHandlers" if args.is_empty() => {
            let mut current = Some(receiver.clone());
            while let Some(value) = current {
                let Some(logger) = logger_of(&value) else { break };
                if !logger.list().borrow().is_empty() {
                    return Ok(Value::Bool(true));
                }
                current = logger.next();
            }
            Ok(Value::Bool(false))
        }
        "getChild" => match one_argument(args, &kw, name)? {
            Value::Str(suffix) if is_root(logger) => named_logger(&suffix),
            Value::Str(suffix) => named_logger(&format!("{}.{suffix}", logger.name)),
            _ => unsupported("getChild of this name"),
        },
        _ => unsupported(format!("Logger.{name}")),
    }
}

fn same(a: &Value, b: &Value) -> bool {
    matches!((a, b), (Value::Obj(a), Value::Obj(b)) if Rc::ptr_eq(a, b))
}

fn handler_method(interp: &mut Interp, handler: &Handler, name: &str, args: Vec<Value>, kw: &Kw) -> R<Value> {
    match name {
        "setLevel" => {
            let level = one_argument(args, kw, name)?;
            handler.level.set(through_library(check_level(&level))?);
        }
        "setFormatter" => match one_argument(args, kw, name)? {
            Value::None => *handler.formatter.borrow_mut() = None,
            formatter if matches!(object_of(&formatter), Some(Object::Formatter(_))) => {
                *handler.formatter.borrow_mut() = Some(formatter);
            }
            _ => return unsupported("a formatter that logging does not make"),
        },
        "flush" | "close" if args.is_empty() && kw.is_empty() => close_handler(interp, handler, name == "close")?,
        _ => return unsupported(format!("Handler.{name}")),
    }
    Ok(Value::None)
}

/// Closes a handler, or flushes it.
fn close_handler(interp: &mut Interp, handler: &Handler, close: bool) -> R<()> {
    let open = match &handler.output {
        Output::File(.., file) if close => {
            handler.closed.set(true);
            file.borrow_mut().take()
        }
        Output::File(.., file) => file.borrow().clone(),
        Output::Stream(stream) if !close => Some(stream.clone()),
        _ => None,
    };
    let name = if close { "close" } else { "flush" };
    open.map_or(Ok(()), |open| call_method(interp, open, name, Vec::new(), Kw::new()).map(|_| ()))
}

/// `shutdown`, which the end of the program does as well.
fn shutdown(interp: &mut Interp) -> R<()> {
    let handlers = with_state(|state| state.handlers.clone());
    for object in handlers.iter().rev().filter_map(Weak::upgrade) {
        if let Obj::Logging(object) = &*object
            && let Object::Handler(handler) = &**object
        {
            close_handler(interp, handler, false)?;
            close_handler(interp, handler, true)?;
        }
    }
    Ok(())
}

/// An attribute of a logger, handler or formatter.
pub fn attr(receiver: &Value, object: &Object, name: &str) -> R<Value> {
    Ok(match (object, name) {
        (Object::Logger(logger), "name") => Value::Str(logger.name.clone()),
        (Object::Logger(logger), "level") => Value::Int(logger.level.get()),
        (Object::Logger(logger), "propagate") => Value::Bool(logger.propagate.get()),
        (Object::Logger(logger), "disabled") => Value::Bool(logger.disabled.get()),
        (Object::Logger(logger), "handlers") => Value::List(logger.list()),
        (Object::Logger(logger), "parent") => parent(logger).unwrap_or(Value::None),
        (Object::Handler(handler), "level") => Value::Int(handler.level.get()),
        (Object::Handler(handler), "formatter") => handler.formatter.borrow().clone().unwrap_or(Value::None),
        (Object::Handler(handler), "terminator") => Value::Str(handler.terminator.borrow().clone()),
        (Object::Handler(Handler { output: Output::Stream(stream), .. }), "stream") => stream.clone(),
        (Object::Handler(Handler { output: Output::File(path, ..), .. }), "baseFilename") => Value::Str(path.clone()),
        (Object::Formatter(formatter), "datefmt") => formatter.date_format.clone().map_or(Value::None, Value::Str),
        (
            Object::Logger(_),
            "debug" | "info" | "warning" | "error" | "critical" | "fatal" | "log" | "setLevel" | "getEffectiveLevel"
            | "isEnabledFor" | "addHandler" | "removeHandler" | "hasHandlers" | "getChild",
        )
        | (Object::Handler(_), "setLevel" | "setFormatter" | "flush" | "close") => {
            super::builtins::bound_method(receiver, name)
        }
        _ => return unsupported(format!("attribute {name} of {}", object.type_name())),
    })
}

/// Assigns an attribute of a logger or handler.
pub fn set_attr(object: &Object, name: &str, value: &Value) -> R<()> {
    match (object, name, value) {
        (Object::Logger(logger), "propagate", Value::Bool(on)) => logger.propagate.set(*on),
        (Object::Logger(logger), "disabled", Value::Bool(on)) => logger.disabled.set(*on),
        (Object::Logger(logger), "handlers", Value::List(list)) => *logger.handlers.borrow_mut() = list.clone(),
        (Object::Handler(handler), "terminator", Value::Str(text)) => *handler.terminator.borrow_mut() = text.clone(),
        _ => return unsupported(format!("assigning {name} of a logging object")),
    }
    Ok(())
}

impl Object {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Logger(logger) if is_root(logger) => "RootLogger",
            Self::Logger(_) => "Logger",
            Self::Handler(handler) => match handler.output {
                Output::Stream(_) => "StreamHandler",
                Output::File(..) => "FileHandler",
                Output::Null => "NullHandler",
                Output::Stderr => "_StderrHandler",
            },
            Self::Formatter(_) => "Formatter",
        }
    }

    pub fn repr_into(&self, out: &mut String) {
        let kind = self.type_name();
        let _ = match self {
            Self::Logger(logger) => write!(out, "<{kind} {} ({})>", logger.name, level_name(effective_level(logger))),
            Self::Handler(handler) => {
                let level = level_name(handler.level.get());
                match &handler.output {
                    Output::File(path, ..) => write!(out, "<{kind} {path} ({level})>"),
                    Output::Stream(stream) => {
                        let name = match stream {
                            Value::Obj(obj) => match &**obj {
                                Obj::Stream(0) => "<stdin> ".to_string(),
                                Obj::Stream(1) => "<stdout> ".to_string(),
                                Obj::Stream(_) => "<stderr> ".to_string(),
                                Obj::File(file) if file.borrow().kind != super::objects::FileKind::Memory => {
                                    format!("{} ", file.borrow().path)
                                }
                                _ => String::new(),
                            },
                            _ => String::new(),
                        };
                        write!(out, "<{kind} {name}({level})>")
                    }
                    _ => write!(out, "<{kind} ({level})>"),
                }
            }
            Self::Formatter(formatter) => write!(out, "<{kind} ({})>", formatter.format),
        };
    }
}

/// The handler that `basicConfig` makes.
fn default_handler(interp: &mut Interp, kw: &mut Kw, encoding: Option<Value>) -> R<Value> {
    let filename = take_kw(kw, "filename");
    let mode = take_kw(kw, "filemode");
    match filename {
        Some(filename) if filename.truthy() => {
            let mode = mode.unwrap_or_else(|| Value::str("a"));
            file_handler(interp, vec![filename, mode], vec![("encoding".into(), encoding.unwrap_or(Value::None))])
        }
        _ => stream_handler(interp, take_kw(kw, "stream")),
    }
}

/// `basicConfig`.
fn basic_config(interp: &mut Interp, mut kw: Kw) -> R<()> {
    let force = take_kw(&mut kw, "force").is_some_and(|force| force.truthy());
    let encoding = take_kw(&mut kw, "encoding");
    let errors = take_kw(&mut kw, "errors");
    let root = root();
    let Some(root_logger) = logger_of(&root) else { return Ok(()) };
    if force {
        let handlers = std::mem::take(&mut *root_logger.list().borrow_mut());
        for handler in &handlers {
            close_handler(interp, handler_of(handler)?, true)?;
        }
    }
    if !root_logger.list().borrow().is_empty() {
        return Ok(());
    }
    if errors.is_some() || take_kw(&mut kw, "formatter").is_some() {
        return unsupported("these arguments of basicConfig");
    }
    let given = take_kw(&mut kw, "handlers").filter(|handlers| !matches!(handlers, Value::None));
    let has = |kw: &Kw, name: &str| kw.iter().any(|(key, _)| **key == *name);
    if given.is_some() && (has(&kw, "stream") || has(&kw, "filename")) {
        let message = "'stream' or 'filename' should not be specified together with 'handlers'";
        return through_library(Err(Interp::exc(ExcKind::ValueError, message)));
    }
    if has(&kw, "stream") && has(&kw, "filename") {
        let message = "'stream' and 'filename' should not be specified together";
        return through_library(Err(Interp::exc(ExcKind::ValueError, message)));
    }
    let handlers = match given {
        Some(given) => interp.collect_values(&given)?,
        None => vec![default_handler(interp, &mut kw, encoding)?],
    };
    let date_format = take_kw(&mut kw, "datefmt");
    let style = style(take_kw(&mut kw, "style"))?;
    let format = take_kw(&mut kw, "format").unwrap_or_else(|| {
        Value::str(match style {
            Style::Percent => BASIC_FORMAT,
            Style::Brace => "{levelname}:{name}:{message}",
            Style::Dollar => "${levelname}:${name}:${message}",
        })
    });
    let formatter = formatter(interp, Some(format), date_format, style)?;
    for handler in handlers {
        handler_of(&handler)?.formatter.borrow_mut().get_or_insert_with(|| formatter.clone());
        let list = root_logger.list();
        if !list.borrow().iter().any(|known| same(known, &handler)) {
            list.borrow_mut().push(handler);
        }
    }
    if let Some(level) = take_kw(&mut kw, "level").filter(|level| !matches!(level, Value::None)) {
        root_logger.level.set(through_library(check_level(&level))?);
    }
    if !kw.is_empty() {
        let keys = kw.iter().map(|(key, _)| &**key).collect::<Vec<_>>().join(", ");
        return through_library(Err(Interp::exc(ExcKind::ValueError, format!("Unrecognised argument(s): {keys}"))));
    }
    Ok(())
}

fn stream_handler(interp: &Interp, stream: Option<Value>) -> R<Value> {
    let stream = match stream {
        None | Some(Value::None) => interp.sys_stream(2),
        Some(stream @ Value::Obj(_)) if matches!(&stream, Value::Obj(obj) if matches!(&**obj, Obj::Stream(1 | 2) | Obj::File(_))) => {
            stream
        }
        Some(_) => return unsupported("a stream handler of this object"),
    };
    Ok(registered(new_handler(Output::Stream(stream), 0)))
}

fn file_handler(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let filename = args.next().or_else(|| take_kw(&mut kw, "filename"));
    let mode = args.next().or_else(|| take_kw(&mut kw, "mode"));
    let encoding = args.next().or_else(|| take_kw(&mut kw, "encoding")).filter(|value| !matches!(value, Value::None));
    let delay = args.next().or_else(|| take_kw(&mut kw, "delay")).is_some_and(|delay| delay.truthy());
    if args.next().is_some() || !kw.is_empty() {
        return unsupported("these arguments of FileHandler");
    }
    let Some(filename) = filename else { return unsupported("FileHandler without a file name") };
    let path = super::fs::fspath(&filename)?;
    let path = super::modules::call_module_function(interp, "os.path.abspath", vec![Value::string(path)], Kw::new())?;
    let (Value::Str(path), Value::Str(mode)) = (path, mode.unwrap_or_else(|| Value::str("a"))) else {
        return unsupported("these arguments of FileHandler");
    };
    if mode.contains('b') {
        return unsupported("a FileHandler in binary mode");
    }
    let file = if delay {
        None
    } else {
        Some(through_library(super::fs::open_path(interp, &path, &mode, encoding.clone(), None, None))?)
    };
    Ok(registered(new_handler(Output::File(path, mode, encoding, RefCell::new(file)), 0)))
}

fn style(style: Option<Value>) -> R<Style> {
    match style {
        None => Ok(Style::Percent),
        Some(Value::Str(style)) if *style == *"%" => Ok(Style::Percent),
        Some(Value::Str(style)) if *style == *"{" => Ok(Style::Brace),
        Some(Value::Str(style)) if *style == *"$" => Ok(Style::Dollar),
        Some(Value::Str(_)) => through_library(Err(Interp::exc(ExcKind::ValueError, "Style must be one of: %,{,$"))),
        Some(_) => unsupported("this style of logging format"),
    }
}

fn formatter(interp: &mut Interp, format: Option<Value>, date_format: Option<Value>, style: Style) -> R<Value> {
    let default = match style {
        Style::Percent => "%(message)s",
        Style::Brace => "{message}",
        Style::Dollar => "${message}",
    };
    let format: Text = match format {
        None | Some(Value::None) => default.into(),
        Some(Value::Str(format)) if format.is_empty() => default.into(),
        Some(Value::Str(format)) => format,
        Some(_) => return unsupported("a logging format that is no str"),
    };
    let valid = match style {
        Style::Percent => valid_percent_format(&format),
        Style::Brace => valid_brace_format(&format),
        Style::Dollar => template_parts(&format)?.len() > 1,
    };
    if !valid {
        return unsupported("this logging format");
    }
    let date_format = match date_format {
        None | Some(Value::None) => None,
        Some(Value::Str(text)) => Some(text),
        Some(_) => return unsupported("a date format that is no str"),
    };
    let formatter = Formatter { format, date_format, style };
    // What would fail at the first record is better known now. Fields that programs add are not.
    let mut sample = Record::new(&"root".into(), WARNING, Value::str(""), Value::tuple(Vec::new()))?;
    match interp.format_record(&formatter, &mut sample) {
        Err(Ex::Py(exc)) if exc.kind != ExcKind::KeyError => return unsupported("this logging format"),
        Err(error @ Ex::Unsupported(_)) => return Err(error),
        _ => {}
    }
    Ok(new(Object::Formatter(formatter)))
}

fn missing_field(name: &str) -> Ex {
    Interp::exc(ExcKind::KeyError, name.to_string())
}

/// Splits a format of the `$` style: every second part is the name of a field.
fn template_parts(format: &str) -> R<Vec<&str>> {
    let mut parts = Vec::new();
    let mut rest = format;
    while let Some((before, after)) = rest.split_once('$') {
        let (braced, after) = after.strip_prefix('{').map_or((false, after), |after| (true, after));
        let end = after.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
        let Some((name, tail)) = after.split_at_checked(end) else { return unsupported("this logging format") };
        let tail = if braced { tail.strip_prefix('}') } else { Some(tail) };
        match tail {
            Some(tail) if !name.is_empty() && !name.starts_with(|first: char| first.is_ascii_digit()) => {
                parts.extend([before, name]);
                rest = tail;
            }
            _ => return unsupported("this logging format"),
        }
    }
    parts.push(rest);
    Ok(parts)
}

/// Whether a format of the `{` style has fields, and only such as `StrFormatStyle.validate`
/// surely allows.
fn valid_brace_format(format: &str) -> bool {
    let mut fields = format.split('{');
    let Some(text) = fields.next() else { return false };
    let mut count = 0usize;
    let valid = fields.all(|field| {
        count = count.saturating_add(1);
        let Some((field, text)) = field.split_once('}') else { return false };
        let (name, spec) = field.split_once(':').unwrap_or((field, ""));
        let spec = spec.strip_prefix(['<', '>', '^']).unwrap_or(spec);
        let spec = spec.trim_start_matches(|digit: char| digit.is_ascii_digit());
        let spec = spec.strip_prefix('.').map_or(spec, |spec| {
            let digits = spec.trim_start_matches(|digit: char| digit.is_ascii_digit());
            if digits.len() == spec.len() { "." } else { digits }
        });
        name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            && name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
            && matches!(spec, "" | "s" | "d" | "f" | "x")
            && !text.contains('}')
    });
    valid && count != 0 && !text.contains('}')
}

/// Whether a format of the `%` style has a field, as `PercentStyle.validate` checks.
fn valid_percent_format(format: &str) -> bool {
    let bytes = format.as_bytes();
    (0..bytes.len()).any(|start| {
        let rest = bytes.get(start..).unwrap_or_default();
        let Some(rest) = rest.strip_prefix(b"%(") else { return false };
        let name = rest.iter().take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'_').count();
        let Some(rest) = rest.get(name..).and_then(|rest| rest.strip_prefix(b")")) else { return false };
        if name == 0 {
            return false;
        }
        let mut rest = rest.iter().skip_while(|byte| b"#0+ -".contains(byte)).peekable();
        if rest.peek() == Some(&&b'*') {
            rest.next();
        } else {
            while rest.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                rest.next();
            }
        }
        if rest.peek() == Some(&&b'.') {
            rest.next();
            if rest.peek() == Some(&&b'*') {
                rest.next();
            } else {
                while rest.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                    rest.next();
                }
            }
        }
        rest.next().is_some_and(|byte| b"diouxefgcrsa%".contains(&byte.to_ascii_lowercase()))
    })
}

/// Functions that log give the root logger a handler first.
fn configured(interp: &mut Interp) -> R<()> {
    let bare = logger_of(&root()).is_some_and(|root| root.list().borrow().is_empty());
    if bare { basic_config(interp, Kw::new()) } else { Ok(()) }
}

/// A function of the module.
pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if let Some(level) = method_level(name) {
        configured(interp)?;
        interp.log(&root(), level, args, kw)?;
        return Ok(Value::None);
    }
    match name {
        "getLogger" => match (args.as_slice(), kw.as_slice()) {
            ([] | [Value::None], []) => Ok(root()),
            ([Value::Str(name)], []) => named_logger(name),
            _ => unsupported("getLogger of this name"),
        },
        "basicConfig" if args.is_empty() => basic_config(interp, kw).map(|()| Value::None),
        "log" => {
            configured(interp)?;
            method(interp, &root(), name, args, kw)
        }
        "getLevelName" => match one_argument(args, &kw, name)? {
            Value::Int(level) => Ok(Value::Str(level_name(level))),
            Value::Str(text) => {
                Ok(level_of_name(&text).map_or_else(|| Value::string(format!("Level {text}")), Value::Int))
            }
            _ => unsupported("getLevelName of this object"),
        },
        "addLevelName" => match (args.as_slice(), kw.is_empty()) {
            ([Value::Int(level), Value::Str(text)], true) => {
                with_state(|state| {
                    state.names.retain(|(known, _)| known != level);
                    state.names.push((*level, text.clone()));
                    state.levels.retain(|(known, _)| known != text);
                    state.levels.push((text.clone(), *level));
                });
                Ok(Value::None)
            }
            _ => unsupported("addLevelName of these arguments"),
        },
        "disable" => {
            let level = match (args.into_iter().next().or_else(|| take_kw(&mut kw, "level")), kw.is_empty()) {
                (None, true) => 50,
                (Some(level), true) => through_library(check_level(&level))?,
                _ => return unsupported("disable with these arguments"),
            };
            with_state(|state| state.disabled = level);
            Ok(Value::None)
        }
        "StreamHandler" => {
            let stream = args.into_iter().next().or_else(|| take_kw(&mut kw, "stream"));
            if !kw.is_empty() {
                return unsupported("these arguments of StreamHandler");
            }
            stream_handler(interp, stream)
        }
        "FileHandler" => file_handler(interp, args, kw),
        "NullHandler" if args.is_empty() && kw.is_empty() => Ok(new_handler(Output::Null, 0)),
        "Formatter" => {
            let mut args = args.into_iter();
            let format = args.next().or_else(|| take_kw(&mut kw, "fmt"));
            let date_format = args.next().or_else(|| take_kw(&mut kw, "datefmt"));
            let style = style(args.next().or_else(|| take_kw(&mut kw, "style")))?;
            if args.next().is_some() || !kw.is_empty() {
                return unsupported("these arguments of Formatter");
            }
            formatter(interp, format, date_format, style)
        }
        "shutdown" if args.is_empty() && kw.is_empty() => shutdown(interp).map(|()| Value::None),
        _ => unsupported(format!("logging.{name}")),
    }
}
