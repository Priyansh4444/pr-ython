//! What a traceback adds to the message about an attribute that an object lacks.

use super::installed::{Unsure, closest};
use super::interp::{Ex, Interp};
use super::methods;
use super::named::Layout;
use super::objects::Obj;
use super::value::{ClassObj, DictKind, ExcKind, ExcObj, Value};
use std::rc::Rc;

/// The attributes of every object.
#[rustfmt::skip]
const OBJECT: &[&str] = &[
    "__class__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__",
    "__getstate__", "__gt__", "__hash__", "__init__", "__init_subclass__", "__le__", "__lt__", "__ne__", "__new__",
    "__reduce__", "__reduce_ex__", "__repr__", "__setattr__", "__sizeof__", "__str__", "__subclasshook__",
];

/// Those that a class adds.
const CLASS: &[&str] = &["__dict__", "__firstlineno__", "__module__", "__static_attributes__", "__weakref__"];

const EXCEPTION: &[&str] = &[
    "__cause__",
    "__context__",
    "__dict__",
    "__setstate__",
    "__suppress_context__",
    "__traceback__",
    "add_note",
    "args",
    "with_traceback",
];

const FUNCTION: &[&str] = &[
    "__annotate__",
    "__annotations__",
    "__builtins__",
    "__call__",
    "__closure__",
    "__code__",
    "__defaults__",
    "__dict__",
    "__get__",
    "__globals__",
    "__kwdefaults__",
    "__module__",
    "__name__",
    "__qualname__",
    "__type_params__",
];

const NAMED_TUPLE: &[&str] = &["_asdict", "_field_defaults", "_fields", "_make", "_replace"];

/// The attributes of other built-in types that do not start with an underscore.
#[rustfmt::skip]
fn public(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "PosixPath" => &[
            "absolute", "anchor", "as_posix", "as_uri", "chmod", "copy", "copy_into", "cwd", "drive", "exists",
            "expanduser", "from_uri", "full_match", "glob", "group", "hardlink_to", "home", "info",
            "is_absolute", "is_block_device", "is_char_device", "is_dir", "is_fifo", "is_file", "is_junction",
            "is_mount", "is_relative_to", "is_socket", "is_symlink", "iterdir", "joinpath", "lchmod", "lstat",
            "match", "mkdir", "move", "move_into", "name", "open", "owner", "parent", "parents", "parser",
            "parts", "read_bytes", "read_text", "readlink", "relative_to", "rename", "replace", "resolve",
            "rglob", "rmdir", "root", "samefile", "stat", "stem", "suffix", "suffixes", "symlink_to", "touch",
            "unlink", "walk", "with_name", "with_segments", "with_stem", "with_suffix", "write_bytes",
            "write_text",
        ],
        "re.Pattern" => &[
            "findall", "finditer", "flags", "fullmatch", "groupindex", "groups", "match", "pattern",
            "prefixmatch", "scanner", "search", "split", "sub", "subn",
        ],
        "re.Match" => &[
            "end", "endpos", "expand", "group", "groupdict", "groups", "lastgroup", "lastindex", "pos", "re",
            "regs", "span", "start", "string",
        ],
        "datetime.datetime" => &[
            "astimezone", "combine", "ctime", "date", "day", "dst", "fold", "fromisocalendar", "fromisoformat",
            "fromordinal", "fromtimestamp", "hour", "isocalendar", "isoformat", "isoweekday", "max",
            "microsecond", "min", "minute", "month", "now", "replace", "resolution", "second", "strftime",
            "strptime", "time", "timestamp", "timetuple", "timetz", "today", "toordinal", "tzinfo", "tzname",
            "utcfromtimestamp", "utcnow", "utcoffset", "utctimetuple", "weekday", "year",
        ],
        "datetime.date" => &[
            "ctime", "day", "fromisocalendar", "fromisoformat", "fromordinal", "fromtimestamp", "isocalendar",
            "isoformat", "isoweekday", "max", "min", "month", "replace", "resolution", "strftime", "strptime",
            "timetuple", "today", "toordinal", "weekday", "year",
        ],
        "datetime.timedelta" => &[
            "days", "max", "microseconds", "min", "resolution", "seconds", "total_seconds",
        ],
        "collections.deque" => &[
            "append", "appendleft", "clear", "copy", "count", "extend", "extendleft", "index", "insert",
            "maxlen", "pop", "popleft", "remove", "reverse", "rotate",
        ],
        "_io.TextIOWrapper" => &[
            "buffer", "close", "closed", "detach", "encoding", "errors", "fileno", "flush", "isatty",
            "line_buffering", "mode", "name", "newlines", "read", "readable", "readline", "readlines",
            "reconfigure", "seek", "seekable", "tell", "truncate", "writable", "write", "write_through",
            "writelines",
        ],
        "_io.BufferedReader" => &[
            "close", "closed", "detach", "fileno", "flush", "isatty", "mode", "name", "peek", "raw", "read",
            "read1", "readable", "readinto", "readinto1", "readline", "readlines", "seek", "seekable", "tell",
            "truncate", "writable", "write", "writelines",
        ],
        "_io.StringIO" => &[
            "close", "closed", "detach", "encoding", "errors", "fileno", "flush", "getvalue", "isatty",
            "line_buffering", "newlines", "read", "readable", "readline", "readlines", "seek", "seekable",
            "tell", "truncate", "writable", "write", "writelines",
        ],
        "_io.BytesIO" => &[
            "close", "closed", "detach", "fileno", "flush", "getbuffer", "getvalue", "isatty", "read", "read1",
            "readable", "readinto", "readinto1", "readline", "readlines", "seek", "seekable", "tell",
            "truncate", "writable", "write", "writelines",
        ],
        _ => return None,
    })
}

/// Whether a class with this attribute computes it for its instances.
fn is_descriptor(attribute: &Value) -> bool {
    match attribute {
        Value::Func(_) => true,
        Value::Obj(object) => matches!(
            &**object,
            Obj::Property(..)
                | Obj::StaticMethod(_)
                | Obj::ClassMethod(_)
                | Obj::CachedProperty(_)
                | Obj::Cached(..)
                | Obj::Partial(..)
                | Obj::Field(_)
        ),
        Value::Instance(inst) => inst.class.lookup("__get__").is_some(),
        _ => false,
    }
}

/// The value of an attribute of an object if nothing computes it.
fn stored(owner: &Value, name: &str) -> Option<Value> {
    let class = match owner {
        Value::Instance(inst) => Some(&inst.class),
        Value::Tuple(items) => items.class(),
        Value::Exc(exc) => exc.class.as_ref(),
        _ => None,
    };
    if class.is_some_and(|class| super::slots::is_slot(class, name)) {
        return None;
    }
    let shared = class.and_then(|class| class.lookup(name));
    if shared.as_ref().is_some_and(is_descriptor) {
        return None;
    }
    match owner {
        Value::Instance(inst) => inst.dict.borrow().get(name).cloned().or(shared),
        Value::Class(class) => class.lookup(name),
        Value::Func(function) => function.attrs.borrow().get(name).cloned(),
        Value::Exc(exc) => {
            exc.dict.borrow().iter().find(|(known, _)| **known == *name).map(|(_, value)| value.clone()).or(shared)
        }
        Value::Obj(object) if let Obj::Namespace(fields) = &**object => {
            fields.borrow().iter().find(|(known, _)| **known == *name).map(|(_, value)| value.clone())
        }
        _ => shared,
    }
}

/// The hints for names from other languages, or of what a similar type has.
fn hint(owner: &Value, name: &str) -> Option<&'static str> {
    Some(match (owner, name) {
        (Value::List(_), "push") => "Did you mean '.append'?",
        (Value::List(_), "concat" | "addAll") => "Did you mean '.extend'?",
        (Value::List(_), "contains") => "Use 'x in list'.",
        (Value::List(_), "add") | (Value::FrozenSet(_), "add" | "remove" | "discard" | "update") => {
            "Did you mean to use a 'set' object?"
        }
        (Value::Str(_), "toUpperCase") => "Did you mean '.upper'?",
        (Value::Str(_), "toLowerCase") => "Did you mean '.lower'?",
        (Value::Str(_), "trimStart") => "Did you mean '.lstrip'?",
        (Value::Str(_), "trimEnd") => "Did you mean '.rstrip'?",
        (Value::Dict(_), "keySet") => "Did you mean '.keys'?",
        (Value::Dict(_), "entrySet" | "entries") => "Did you mean '.items'?",
        (Value::Dict(_), "putAll") => "Did you mean '.update'?",
        (Value::Dict(_), "put") => "Use d[k] = v.",
        (Value::Tuple(_), "append" | "extend" | "insert" | "remove") => "Did you mean to use a 'list' object?",
        (Value::Float(_), "__or__" | "__and__" | "__xor__" | "__lshift__" | "__rshift__") => {
            "Did you mean to use an 'int' object? Bitwise operators are not supported by 'float'."
        }
        _ => return None,
    })
}

struct Attributes {
    names: Vec<String>,
    /// Whether those that start with an underscore are complete.
    private: bool,
}

impl Attributes {
    fn new(names: &[&[&str]]) -> Self {
        Self { names: names.concat().into_iter().map(str::to_owned).collect(), private: true }
    }

    fn add<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        self.names.extend(names.into_iter().map(str::to_owned));
    }

    fn add_class(&mut self, class: &ClassObj) {
        for class in std::iter::once(class).chain(class.mro.iter().map(|class| &**class)) {
            self.add(class.dict.borrow().keys().map(|name| &**name));
            self.add(class.slots.get().into_iter().flatten().map(|name| &**name));
            self.private &= class.slots.get().is_none()
                && class.annotations.is_empty()
                && class.dataclass.borrow().is_none()
                && class.abstracts.is_none();
        }
    }
}

fn of_class(class: &ClassObj) -> Option<Attributes> {
    // The methods of those of `collections.abc` are elsewhere.
    let plain = |class: &Rc<ClassObj>| matches!(class.layout, Layout::Object) && class.module != "collections.abc";
    let mut all = match (&class.layout, class.exc_base) {
        (Layout::Object, None) if class.mro.iter().all(plain) => Attributes::new(&[OBJECT, CLASS]),
        (Layout::Tuple(fields), None) if class.mro.is_empty() && fields.is_made() => {
            Attributes { private: false, ..Attributes::new(&[&methods::TUPLE, NAMED_TUPLE]) }
        }
        _ => return None,
    };
    all.add_class(class);
    Some(all)
}

fn of_exception(exc: &ExcObj) -> Option<Attributes> {
    let more: &[&str] = match exc.kind {
        ExcKind::Exception
        | ExcKind::ValueError
        | ExcKind::TypeError
        | ExcKind::KeyError
        | ExcKind::IndexError
        | ExcKind::RuntimeError
        | ExcKind::ZeroDivisionError
        | ExcKind::AssertionError => &[],
        ExcKind::AttributeError => &["name", "obj"],
        ExcKind::NameError => &["name"],
        ExcKind::StopIteration => &["value"],
        kind if kind.is_subclass(ExcKind::OSError) && kind != ExcKind::HttpError => {
            &["characters_written", "errno", "filename", "filename2", "strerror"]
        }
        _ => return None,
    };
    let mut all = Attributes::new(&[OBJECT, EXCEPTION, more]);
    if let Some(class) = &exc.class {
        all.add(CLASS.iter().copied());
        all.add_class(class);
    }
    all.add(exc.dict.borrow().iter().map(|(name, _)| &**name));
    Some(all)
}

impl Interp {
    /// The error for an attribute that `owner` lacks.
    pub fn lacking(owner: &Value, name: &str, message: impl Into<String>) -> Ex {
        let mut error = ExcObj::new(ExcKind::AttributeError, vec![Value::string(message.into())], true);
        error.attrs = vec![("name", Value::str(name)), ("obj", owner.clone())];
        Ex::Py(Rc::new(error))
    }

    /// As `lacking`, with the usual message.
    pub fn no_attribute(owner: &Value, name: &str) -> Ex {
        Self::lacking(owner, name, format!("'{}' object has no attribute '{name}'", owner.type_name()))
    }

    /// The error for an attribute that `owner` cannot be given.
    pub fn no_new_attribute(owner: &Value, name: &str) -> Ex {
        let kind = owner.type_name();
        let message = format!("'{kind}' object has no attribute '{name}' and no __dict__ for setting new attributes");
        Self::lacking(owner, name, message)
    }

    fn attributes(&self, owner: &Value) -> Option<Attributes> {
        if let Some(names) = methods::names(owner) {
            return Some(Attributes::new(&[names]));
        }
        let public = |names: &[&[&str]]| Attributes { private: false, ..Attributes::new(names) };
        Some(match owner {
            Value::Dict(dict) => public(&[
                &methods::DICT,
                match dict.borrow().kind {
                    DictKind::Plain => &[],
                    DictKind::Default(_) => &["default_factory"],
                    DictKind::Counter => &["elements", "most_common", "subtract", "total"],
                    DictKind::Ordered => &["move_to_end"],
                },
            ]),
            Value::None => Attributes::new(&[OBJECT, &["__bool__"]]),
            Value::Class(class) => of_class(class)?,
            Value::Instance(inst) => {
                let mut all = of_class(&inst.class)?;
                all.add(inst.dict.borrow().keys().map(|name| &**name));
                all
            }
            Value::Tuple(items) => of_class(items.class()?)?,
            Value::Exc(exc) => of_exception(exc)?,
            Value::Func(function) => {
                let mut all = Attributes::new(&[OBJECT, FUNCTION]);
                all.add(function.attrs.borrow().keys().map(|name| &**name));
                all
            }
            Value::Module(module) => {
                let mut all = Attributes { names: self.names_in(module)?, private: false };
                all.names.retain(|name| !name.starts_with('_'));
                all
            }
            Value::Obj(object) if let Obj::Namespace(fields) = &**object => {
                let mut all = Attributes::new(&[OBJECT, &["__dict__", "__replace__"]]);
                all.add(fields.borrow().iter().map(|(name, _)| &**name));
                all
            }
            Value::Obj(object) if !matches!(&**object, Obj::Extension(_)) => {
                public(&[self::public(object.type_name())?])
            }
            _ => return None,
        })
    }

    /// Whether an object has an attribute, without computing it, if that is known.
    pub fn has_attribute(&self, owner: &Value, name: &str) -> Option<bool> {
        if let Value::Module(module) = owner
            && super::modules::has_attr(module, name)
        {
            return Some(true);
        }
        let all = self.attributes(owner)?;
        let found = all.names.iter().any(|known| known == name);
        (found || all.private || !name.starts_with('_')).then_some(found)
    }

    /// The first of the attributes of `owner` whose value has the attribute that `owner` lacks.
    fn nested(&self, owner: &Value, all: &Attributes, name: &str) -> Result<Option<String>, Unsure> {
        let public = all.names.iter().filter(|name| !name.starts_with('_'));
        for outer in public.take(20) {
            let value = match owner {
                Value::Module(module) => self.imported_attr(module, outer).ok(),
                _ => stored(owner, outer),
            };
            if let Some(value) = value
                && self.has_attribute(&value, name).ok_or(Unsure)?
            {
                return Ok(Some(format!("{outer}.{name}")));
            }
        }
        Ok(None)
    }

    /// What a traceback adds to the message of an uncaught `AttributeError`, or `None` where that is
    /// not certain. `itself` says whether the attribute is one of the variable `self` where it
    /// failed, if that is known.
    pub fn attribute_proposal(&self, exc: &ExcObj, itself: Option<bool>) -> Option<String> {
        // One that the program made has neither.
        let (Some(Value::Str(name)), Some(owner)) = (exc.attr("name"), exc.attr("obj")) else {
            return Some(String::new());
        };
        if let Some(hint) = hint(&owner, &name) {
            return Some(format!(". {hint}"));
        }
        let mut all = self.attributes(&owner).filter(|_| name.is_ascii())?;
        all.names.retain(|other| **other != *name);
        all.names.sort_unstable();
        all.names.dedup();
        let private = || all.private.then(|| closest(&name, all.names.iter().map(String::as_str)));
        let public = || closest(&name, all.names.iter().map(String::as_str).filter(|name| !name.starts_with('_')));
        let found = match itself {
            _ if name.starts_with('_') => private()?,
            Some(true) => private()?,
            Some(false) => public(),
            None => private().filter(|found| *found == public())?,
        };
        let nested = if found.is_none() { self.nested(&owner, &all, &name).ok()? } else { None };
        let found = found.or(nested.as_deref());
        if found.is_some_and(|found| !found.is_ascii()) {
            return None;
        }
        Some(found.map_or_else(String::new, |found| format!(". Did you mean '.{found}' instead of '.{name}'?")))
    }
}
