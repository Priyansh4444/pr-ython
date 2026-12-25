//! Tuples whose items have names: `collections.namedtuple`, `typing.NamedTuple` and the results of
//! the system in `sys` and `os`.
//!
//! Such a value is a tuple with its class behind the items, out of sight of everything that takes
//! it for a tuple. What differs from a plain one is its type, how it shows and its attributes.

use super::ast::ClassDef;
use super::attrs::{AttrMap, AttrName, intern, is_special, label};
use super::builtins::{Kw, no_kw, py_isspace, take_kw};
use super::classes::{Attr, bind_descriptor, missing_arguments};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::Obj;
use super::shared::{Shared, Text};
use super::value::{ClassObj, ExcKind, Key, Map, Value};
use std::rc::Rc;

/// What the instances of a class are.
#[derive(Debug, Clone)]
pub enum Layout {
    Object,
    Tuple(Rc<Fields>),
    Enum(Rc<super::enums::Enumeration>),
    /// The nodes of `ast`; the groups of classes have no kind.
    Node(Option<&'static super::grammar::node::Class>),
}

#[derive(Debug)]
pub struct Fields {
    pub names: Vec<Text>,
    /// The values of the last fields, which a call may leave out.
    defaults: Vec<Value>,
    /// The name the first class with these fields was made with, which errors show. The results of
    /// the system have none: a program cannot make them.
    maker: Option<Text>,
}

/// The names of the attributes of results of the system that other values do not have.
#[rustfmt::skip]
pub const ATTRS: &[&str] = &[
    "_asdict", "_fields", "_replace", "columns", "free", "lines", "machine", "major", "micro", "minor",
    "nodename", "release", "releaselevel", "serial", "st_atime", "st_atime_ns", "st_blksize", "st_blocks",
    "st_ctime", "st_ctime_ns", "st_dev", "st_gid", "st_ino", "st_mtime_ns", "st_nlink", "st_rdev", "st_uid",
    "sysname", "used", "version",
];

/// What the body of a `NamedTuple` class starts from.
pub fn empty() -> Layout {
    Layout::Tuple(Rc::new(Fields { names: Vec::new(), defaults: Vec::new(), maker: None }))
}

/// The special methods that classes based on a named tuple may define.
#[rustfmt::skip]
const SPECIALS: &[&str] = &[
    "__add__", "__and__", "__doc__", "__floordiv__", "__lshift__", "__matmul__", "__mod__", "__mul__", "__new__",
    "__or__", "__pow__", "__radd__", "__rand__", "__repr__", "__rfloordiv__", "__rlshift__", "__rmatmul__",
    "__rmod__", "__rmul__", "__ror__", "__rpow__", "__rrshift__", "__rshift__", "__rsub__", "__rtruediv__",
    "__rxor__", "__slots__", "__str__", "__sub__", "__truediv__", "__xor__",
];

/// The attributes the body of a `NamedTuple` class may not have.
const PROHIBITED: &[&str] = &[
    "__new__",
    "__init__",
    "__slots__",
    "__getnewargs__",
    "_fields",
    "_field_defaults",
    "_make",
    "_replace",
    "_asdict",
    "_source",
];

impl Fields {
    /// Whether a program made the class, not the system.
    pub const fn is_made(&self) -> bool {
        self.maker.is_some()
    }

    /// A copy of a tuple with these fields.
    pub fn copied(&self, tuple: &Shared<Value>, items: Vec<Value>) -> R<Value> {
        if self.maker.is_some() { Ok(tuple.like(items)) } else { unsupported("copying a result of the system") }
    }
}

impl Shared<Value> {
    /// The class of a tuple that is not just a `tuple`.
    #[inline]
    pub const fn class(&self) -> Option<&Rc<ClassObj>> {
        match self.hidden() {
            [.., Value::Class(class)] => Some(class),
            _ => None,
        }
    }

    fn field(&self, index: usize) -> Option<&Value> {
        self.get(index).or_else(|| self.hidden().get(index.checked_sub(self.len())?))
    }

    /// The name and the fields that its `repr` shows.
    pub fn labels(&self) -> Option<(&str, &Fields)> {
        let class = self.class()?;
        let Layout::Tuple(fields) = &class.layout else { return None };
        Some((if fields.maker.is_some() { &class.name } else { class.type_name }, fields))
    }

    /// These items, as a tuple of the same class.
    pub fn like(&self, items: Vec<Value>) -> Value {
        Value::Tuple(Self::with_hidden(items, self.hidden().to_vec()))
    }
}

fn value_error(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::ValueError, message)
}

fn is_identifier(name: &str) -> R<bool> {
    if !name.is_ascii() {
        return unsupported("a field name that is not ASCII");
    }
    Ok(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.bytes().next().is_some_and(|b| !b.is_ascii_digit()))
}

/// Checks names in the order `collections.namedtuple` does.
fn check_names(name: &str, fields: &mut [Text], rename: bool) -> R<()> {
    let mut seen = std::collections::HashSet::new();
    if rename {
        for (index, field) in fields.iter_mut().enumerate() {
            let usable = is_identifier(field)? && !super::lexer::is_keyword(field) && !field.starts_with('_');
            if !usable || seen.contains(&*field) {
                *field = format!("_{index}").into();
            }
            seen.insert(field.clone());
        }
        seen.clear();
    }
    for name in std::iter::once(name).chain(fields.iter().map(|field| &**field)) {
        let shown = || Value::str(name).repr_string();
        if !is_identifier(name)? {
            return Err(value_error(format!("Type names and field names must be valid identifiers: {}", shown())));
        }
        if super::lexer::is_keyword(name) {
            return Err(value_error(format!("Type names and field names cannot be a keyword: {}", shown())));
        }
    }
    for field in fields.iter() {
        let shown = || Value::Str(field.clone()).repr_string();
        if field.starts_with('_') && !rename {
            return Err(value_error(format!("Field names cannot start with an underscore: {}", shown())));
        }
        if !seen.insert(field.clone()) {
            return Err(value_error(format!("Encountered duplicate field name: {}", shown())));
        }
    }
    Ok(())
}

/// The class `namedtuple` makes.
fn new_class(
    name: &Text,
    module: &'static str,
    qualname: Option<Text>,
    (mut names, defaults): (Vec<Text>, Vec<Value>),
    rename: bool,
) -> R<ClassObj> {
    check_names(name, &mut names, rename)?;
    let Some(required) = names.len().checked_sub(defaults.len()) else {
        return Err(Interp::exc(ExcKind::TypeError, "Got more default values than field names"));
    };
    let mut dict = AttrMap::default();
    let shown = names.iter().map(|name| &**name).collect::<Vec<_>>().join(", ");
    let end = if names.len() == 1 { "," } else { "" };
    let tuple = Value::tuple(names.iter().cloned().map(Value::Str).collect());
    let given: Map = names
        .iter()
        .skip(required)
        .zip(&defaults)
        .map(|(name, v)| (Key(Value::Str(name.clone())), v.clone()))
        .collect();
    let mut add = |name: &str, value| dict.insert(&intern(name), value);
    add("__doc__", Value::string(format!("{name}({shown}{end})")));
    add("__match_args__", tuple.clone());
    add("_fields", tuple);
    add("_field_defaults", Value::dict(given));
    add("_make", Value::Obj(Rc::new(Obj::ClassMethod(Value::Builtin(&"namedtuple._make")))));
    add("_replace", Value::Builtin(&"namedtuple._replace"));
    add("_asdict", Value::Builtin(&"namedtuple._asdict"));
    for (index, name) in names.iter().enumerate() {
        add(name, Value::Obj(Rc::new(Obj::Field(index))));
    }
    let layout = Layout::Tuple(Rc::new(Fields { names, defaults, maker: Some(name.clone()) }));
    Ok(ClassObj::new(name.clone(), module, qualname, Vec::new(), dict, layout))
}

/// `collections.namedtuple`.
pub fn namedtuple(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let (name, fields) = (args.next(), args.next());
    let (name, fields) =
        (name.or_else(|| take_kw(&mut kw, "typename")), fields.or_else(|| take_kw(&mut kw, "field_names")));
    let (Some(name), Some(fields), None) = (name, fields, args.next()) else {
        return unsupported("namedtuple() with these arguments");
    };
    let rename = take_kw(&mut kw, "rename").map_or(Ok(false), |value| interp.truthy(&value))?;
    let defaults = take_kw(&mut kw, "defaults").filter(|value| !matches!(value, Value::None));
    let module = match take_kw(&mut kw, "module") {
        None | Some(Value::None) => interp.module_name(interp.line()),
        Some(Value::Str(module)) => label(&module),
        Some(_) => return unsupported("namedtuple() with this module"),
    };
    no_kw(&kw, "namedtuple")?;
    let names = if let Value::Str(names) = &fields {
        names.split(|c| c == ',' || py_isspace(c)).filter(|name| !name.is_empty()).map(intern).collect()
    } else {
        let fields = interp.collect_values(&fields)?;
        fields.iter().map(|field| interp.str_value(field).map(|name| intern(&name))).collect::<R<_>>()?
    };
    let name = Text::from(interp.str_value(&name)?);
    let defaults = defaults.map_or_else(|| Ok(Vec::new()), |defaults| interp.collect_values(&defaults))?;
    let class = new_class(&name, module, Some(name.clone()), (names, defaults), rename)?;
    Ok(Value::Class(Rc::new(class)))
}

/// `typing.NamedTuple(name, [(field, type), ...])`.
pub fn typed(interp: &mut Interp, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, "NamedTuple")?;
    let [Value::Str(name), fields] = args else { return unsupported("NamedTuple() with these arguments") };
    let mut names: Vec<Text> = Vec::new();
    for field in interp.collect_values(fields)? {
        match interp.collect_values(&field)?.as_slice() {
            [Value::Str(name), kind] if super::builtins::callable(kind) && !names.contains(name) => {
                names.push(intern(name));
            }
            _ => return unsupported("NamedTuple() with these fields"),
        }
    }
    let module = interp.module_name(interp.line());
    let class = new_class(name, module, Some(name.clone()), (names, Vec::new()), false)?;
    Ok(Value::Class(Rc::new(class)))
}

/// `class Name(NamedTuple)`, whose body had these attributes.
pub fn define(interp: &Interp, def: &ClassDef, attributes: &AttrMap) -> R<ClassObj> {
    let (mut names, mut defaults): (Vec<Text>, Vec<Value>) = (Vec::new(), Vec::new());
    for (name, special) in &def.fields {
        if *special {
            return unsupported("ClassVar in a NamedTuple");
        }
        if names.contains(name) {
            continue;
        }
        let default = attributes.get(name);
        if default.is_none() && !defaults.is_empty() {
            let before = names.iter().skip(names.len().saturating_sub(defaults.len()));
            let before: Vec<&str> = before.map(|name| &**name).collect();
            let plural = if before.len() > 1 { "s" } else { "" };
            let message = format!(
                "Non-default namedtuple field {name} cannot follow default field{plural} {}",
                before.join(", ")
            );
            return Err(Interp::exc(ExcKind::TypeError, message));
        }
        defaults.extend(default.cloned());
        names.push(intern(name));
    }
    let uses_super = |value: &Value| matches!(value, Value::Func(f) if f.def.scope.calls_super.get());
    if attributes.values().any(uses_super) {
        return unsupported("super() in a NamedTuple");
    }
    let qualname = (!def.nested.get()).then(|| def.name.clone());
    let module = interp.module_name(interp.line());
    let class = new_class(&def.name, module, qualname, (names, defaults), false)?;
    let Layout::Tuple(fields) = &class.layout else { return Ok(class) };
    for (name, value) in attributes.keys().zip(attributes.values()) {
        if PROHIBITED.contains(&&**name) {
            let message = format!("Cannot overwrite NamedTuple attribute {name}");
            return Err(Interp::exc(ExcKind::AttributeError, message));
        }
        if !fields.names.contains(name) {
            class.dict.borrow_mut().insert(name, value.clone());
        }
    }
    check_specials(attributes)?;
    Ok(class)
}

/// Fails for a class based on a named tuple that changes how it works as a tuple.
pub fn check_specials(attributes: &AttrMap) -> R<()> {
    let own = |name: &&Text| {
        is_special(name) && !SPECIALS.contains(&&***name)
            || ["_fields", "_field_defaults", "_make", "_replace", "_asdict"].contains(&&***name)
    };
    if let Some(name) = attributes.keys().find(own) {
        return unsupported(format!("{name} in a class based on a named tuple"));
    }
    Ok(())
}

/// Whether the class has operators of its own for what is also a tuple.
pub fn has_operators(attributes: &AttrMap) -> bool {
    let shown = ["__doc__", "__match_args__", "__new__", "__repr__", "__slots__", "__str__"];
    attributes.keys().any(|name| is_special(name) && !shown.contains(&&**name))
}

fn make(class: &Rc<ClassObj>, items: Vec<Value>) -> Value {
    Value::Tuple(Shared::with_hidden(items, vec![Value::Class(class.clone())]))
}

/// `Class(...)`.
pub fn instantiate(interp: &mut Interp, class: &Rc<ClassObj>, fields: &Fields, args: Vec<Value>, kw: Kw) -> R<Value> {
    match class.lookup_special("__new__") {
        None if fields.maker.is_none() => system_result(interp, class, fields, &args, &kw),
        None => construct(class, fields, args, kw),
        Some(Value::Func(new)) => interp.invoke(&new, Some(Value::Class(class.clone())), args, kw),
        Some(_) => unsupported("a __new__ that is not a function"),
    }
}

/// What the `__new__` that `namedtuple` makes returns.
fn construct(class: &Rc<ClassObj>, fields: &Fields, mut args: Vec<Value>, kw: Kw) -> R<Value> {
    let Some(maker) = &fields.maker else { return unsupported("making a result of the system") };
    let count = fields.names.len();
    let required = count.saturating_sub(fields.defaults.len());
    let error = |message: String| Interp::exc(ExcKind::TypeError, format!("{maker}.__new__() {message}"));
    if args.len() > count {
        if !kw.is_empty() {
            return unsupported("too many arguments for a named tuple");
        }
        let many = args.len().saturating_add(1);
        let takes = count.saturating_add(1);
        let takes = if required == count {
            format!("{takes} positional argument{}", if takes == 1 { "" } else { "s" })
        } else {
            format!("from {} to {takes} positional arguments", required.saturating_add(1))
        };
        return Err(error(format!("takes {takes} but {many} were given")));
    }
    if kw.is_empty() && args.len() >= required {
        let left = args.len().saturating_sub(required);
        args.extend(fields.defaults.iter().skip(left).cloned());
        return Ok(make(class, args));
    }
    let mut values: Vec<_> = args.into_iter().map(Some).collect();
    values.resize_with(count, || None);
    for (name, value) in kw {
        match fields.names.iter().position(|field| *field == name).and_then(|index| values.get_mut(index)) {
            Some(slot @ None) => *slot = Some(value),
            Some(_) => return Err(error(format!("got multiple values for argument '{name}'"))),
            // A traceback may suggest another name.
            None => {
                let message = format!("{maker}.__new__() got an unexpected keyword argument '{name}'");
                return Err(Interp::exc_inexact(ExcKind::TypeError, message));
            }
        }
    }
    let defaults = fields.defaults.iter();
    for (slot, default) in values.iter_mut().skip(required).zip(defaults) {
        slot.get_or_insert_with(|| default.clone());
    }
    let missing = fields.names.iter().zip(&values).filter(|(_, value)| value.is_none());
    let missing: Vec<_> = missing.map(|(name, _)| format!("'{name}'")).collect();
    if let Some(message) = missing_arguments(&missing) {
        return Err(error(message));
    }
    Ok(make(class, values.into_iter().flatten().collect()))
}

/// The methods every named tuple has.
pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let wrong = || Ex::Unsupported(format!("{name}() of a named tuple with these arguments"));
    let receiver = args.next().ok_or_else(wrong)?;
    if name == "__new__" {
        let Value::Class(class) = &receiver else { return Err(wrong()) };
        let Layout::Tuple(fields) = &class.layout else { return Err(wrong()) };
        return construct(class, fields, args.collect(), kw);
    }
    if name == "_make" {
        let (Value::Class(class), Some(items), None) = (&receiver, args.next(), args.next()) else {
            return Err(wrong());
        };
        no_kw(&kw, name)?;
        let Layout::Tuple(fields) = &class.layout else { return Err(wrong()) };
        let items = interp.collect_values(&items)?;
        if items.len() != fields.names.len() {
            let message = format!("Expected {} arguments, got {}", fields.names.len(), items.len());
            return Err(Interp::exc(ExcKind::TypeError, message));
        }
        return Ok(make(class, items));
    }
    let (Value::Tuple(items), None) = (&receiver, args.next()) else { return Err(wrong()) };
    let Some((shown, fields)) = items.labels() else { return Err(wrong()) };
    match name {
        "__repr__" => repr(interp, (shown, fields), items).map(Value::string),
        "_asdict" => {
            no_kw(&kw, name)?;
            let names = fields.names.iter().map(|name| Key(Value::Str(name.clone())));
            Ok(Value::dict(names.zip(items.iter().cloned()).collect()))
        }
        "_replace" => {
            let mut changed = items.to_vec();
            let mut unknown = Vec::new();
            for (name, value) in kw {
                match fields.names.iter().position(|field| *field == name).and_then(|index| changed.get_mut(index)) {
                    Some(slot) => *slot = value,
                    None => unknown.push(Value::Str(name)),
                }
            }
            if !unknown.is_empty() {
                let message = format!("Got unexpected field names: {}", Value::list(unknown).repr_string());
                return Err(Interp::exc(ExcKind::TypeError, message));
            }
            Ok(items.like(changed))
        }
        _ => Err(wrong()),
    }
}

/// The `repr` that `namedtuple` makes.
fn repr(interp: &mut Interp, (name, fields): (&str, &Fields), items: &[Value]) -> R<String> {
    let mut out = format!("{name}(");
    for (index, (field, item)) in fields.names.iter().zip(items).enumerate() {
        super::value::repr_separator(index, &mut out);
        out.push_str(field);
        out.push('=');
        out.push_str(&interp.repr(item)?);
    }
    out.push(')');
    Ok(out)
}

/// The most common cases of reading an attribute spelled out in the program.
pub fn plain_attr(receiver: &Value, name: &AttrName) -> Option<Attr> {
    let Value::Tuple(items) = receiver else { return None };
    items.class()?.peek(name, |attr| match attr {
        Value::Obj(obj) => match &**obj {
            Obj::Field(index) => items.field(*index).cloned().map(Attr::Value),
            Obj::Property(Value::Func(getter), _) => Some(Attr::Getter(getter.clone(), receiver.clone())),
            _ => None,
        },
        _ => None,
    })
}

pub fn attr(interp: &mut Interp, receiver: &Value, class: &Rc<ClassObj>, name: &str) -> R<Value> {
    let Value::Tuple(items) = receiver else { return unsupported(name) };
    if let Some(attr) = class.lookup(name) {
        if let Value::Obj(obj) = &attr
            && let Obj::Field(index) = &**obj
        {
            return items.field(*index).cloned().ok_or_else(|| Ex::Unsupported(format!("field {name}")));
        }
        return bind_descriptor(attr, Some((interp, receiver)), class);
    }
    match name {
        "__class__" => Ok(Value::Class(class.clone())),
        "count" | "index" => Ok(Value::Method(Rc::new((receiver.clone(), name.into())))),
        _ if is_special(name) || name.starts_with("n_") => unsupported(format!("attribute {name}")),
        _ => Err(Interp::no_attribute(receiver, name)),
    }
}

pub fn set_attr(interp: &mut Interp, receiver: &Value, class: &Rc<ClassObj>, name: &str, value: Value) -> R<()> {
    let named = matches!(&class.layout, Layout::Tuple(fields) if fields.maker.is_some());
    let error = |message: String| Err(Interp::exc(ExcKind::AttributeError, message));
    let found = class.lookup(name);
    if let Some(Value::Obj(obj)) = &found {
        match &**obj {
            Obj::Field(_) => return error(if named { "can't set attribute" } else { "readonly attribute" }.into()),
            Obj::Property(_, Some(setter)) => {
                return interp.call(setter.clone(), vec![receiver.clone(), value], Vec::new()).map(|_| ());
            }
            Obj::Property(..) => return unsupported("a property without a setter"),
            _ => {}
        }
    }
    if named && class.mro.is_empty() && !is_special(name) {
        if found.is_some() {
            return error(format!("'{}' object attribute '{name}' is read-only", class.type_name));
        }
        return Err(Interp::no_new_attribute(receiver, name));
    }
    unsupported("attributes of a tuple beside its fields")
}

// ------------------------------------------------------------------ results of the system

/// The class `name` of the system's results with these fields, of which the first `visible` are
/// its items. A field that comes again later is read from there.
fn system_class(name: &'static str, fields: &[&str], visible: usize) -> Rc<ClassObj> {
    thread_local!(static KNOWN: std::cell::RefCell<Vec<Rc<ClassObj>>> = const { std::cell::RefCell::new(Vec::new()) });
    KNOWN.with_borrow_mut(|known| {
        if let Some(class) = known.iter().find(|class| class.type_name == name) {
            return class.clone();
        }
        let mut dict = AttrMap::default();
        for (index, field) in fields.iter().enumerate() {
            dict.insert(&intern(field), Value::Obj(Rc::new(Obj::Field(index))));
        }
        let (module, short) = name.split_once('.').unwrap_or(("functools", name));
        let names = fields.iter().take(visible).map(|field| intern(field)).collect();
        let layout = Layout::Tuple(Rc::new(Fields { names, defaults: Vec::new(), maker: None }));
        let mut class = ClassObj::new(intern(short), module, Some(short.into()), Vec::new(), dict, layout);
        class.type_name = name;
        let class = Rc::new(class);
        known.push(class.clone());
        class
    })
}

fn system_value<const N: usize>(class: &Rc<ClassObj>, items: [Value; N], hidden: Vec<Value>) -> Value {
    let mut hidden = hidden;
    hidden.push(Value::Class(class.clone()));
    Value::Tuple(Shared::with_hidden(items.into(), hidden))
}

/// Calls the class of a result of the system.
fn system_result(interp: &mut Interp, class: &Rc<ClassObj>, fields: &Fields, args: &[Value], kw: &Kw) -> R<Value> {
    let name = class.type_name;
    let (true, true, [items]) = (name == "os.terminal_size", kw.is_empty(), args) else {
        return unsupported(format!("making {name}"));
    };
    if !matches!(items, Value::Tuple(_) | Value::List(_)) {
        return unsupported(format!("making {name} of this object"));
    }
    let items = interp.collect_values(items)?;
    if items.len() != fields.names.len() {
        let message = format!("{name}() takes a {}-sequence ({}-sequence given)", fields.names.len(), items.len());
        return Err(Interp::exc(ExcKind::TypeError, message));
    }
    Ok(make(class, items))
}

pub fn terminal_size_class() -> Rc<ClassObj> {
    system_class("os.terminal_size", &["columns", "lines"], 2)
}

pub fn terminal_size(columns: i64, lines: i64) -> Value {
    system_value(&terminal_size_class(), [Value::Int(columns), Value::Int(lines)], Vec::new())
}

/// What `cache_info` of a function wrapped by `functools.lru_cache` returns.
pub fn cache_info(items: [Value; 4]) -> Value {
    system_value(&system_class("CacheInfo", &["hits", "misses", "maxsize", "currsize"], 4), items, Vec::new())
}

pub fn uname_class() -> Rc<ClassObj> {
    system_class("posix.uname_result", &["sysname", "nodename", "release", "version", "machine"], 5)
}

pub fn uname(fields: [Value; 5]) -> Value {
    system_value(&uname_class(), fields, Vec::new())
}

pub fn stat_class() -> Rc<ClassObj> {
    let names =
        ["st_mode", "st_ino", "st_dev", "st_nlink", "st_uid", "st_gid", "st_size", "st_atime", "st_mtime", "st_ctime"];
    let hidden = ["st_atime", "st_mtime", "st_ctime"];
    let last = ["st_atime_ns", "st_mtime_ns", "st_ctime_ns", "st_blksize", "st_blocks", "st_rdev"];
    system_class("os.stat_result", &[names.as_slice(), &hidden, &last].concat(), names.len())
}

/// `os.stat_result`: its items, and the attributes that are not among them.
pub fn stat(items: [Value; 10], hidden: Vec<Value>) -> Value {
    system_value(&stat_class(), items, hidden)
}

/// `shutil.disk_usage(...)`.
pub fn disk_usage(sizes: [Value; 3]) -> R<Value> {
    thread_local!(static USAGE: std::cell::OnceCell<Rc<ClassObj>> = const { std::cell::OnceCell::new() });
    let class = USAGE.with(|known| {
        if let Some(class) = known.get() {
            return Ok(class.clone());
        }
        let (name, names) = (Text::from("usage"), ["total", "used", "free"].map(intern).to_vec());
        let class = Rc::new(new_class(&name, "shutil", Some(name.clone()), (names, Vec::new()), false)?);
        Ok(known.get_or_init(|| class).clone())
    })?;
    Ok(make(&class, sizes.into()))
}

/// The version of the interpreter whose library is in `library`, from the headers installed
/// beside it: what `sys.version_info` and `sys.hexversion` are.
pub fn version(library: &std::path::Path) -> Option<(Value, Value)> {
    let directory = library.parent()?.parent()?.join("include").join(library.file_name()?);
    let header = std::fs::read_to_string(directory.join("patchlevel.h")).ok()?;
    let defined = |name: &str| {
        header.lines().find_map(|line| {
            let rest = line.strip_prefix("#define")?.trim_start().strip_prefix(name)?;
            rest.starts_with([' ', '\t']).then(|| rest.split_whitespace().next()).flatten()
        })
    };
    let number = |name: &str| defined(name)?.parse::<i64>().ok().filter(|number| (0..256).contains(number));
    let (major, minor) = (number("PY_MAJOR_VERSION")?, number("PY_MINOR_VERSION")?);
    let (micro, serial) = (number("PY_MICRO_VERSION")?, number("PY_RELEASE_SERIAL")?);
    let (level, bits) = match defined("PY_RELEASE_LEVEL")? {
        "PY_RELEASE_LEVEL_FINAL" => ("final", 0xF),
        "PY_RELEASE_LEVEL_GAMMA" => ("candidate", 0xC),
        "PY_RELEASE_LEVEL_BETA" => ("beta", 0xB),
        "PY_RELEASE_LEVEL_ALPHA" => ("alpha", 0xA),
        _ => return None,
    };
    let hex = (major << 24) | (minor << 16) | (micro << 8) | (bits << 4) | serial;
    let class = system_class("sys.version_info", &["major", "minor", "micro", "releaselevel", "serial"], 5);
    let items = [Value::Int(major), Value::Int(minor), Value::Int(micro), Value::str(level), Value::Int(serial)];
    (major == 3 && minor == 15).then(|| (system_value(&class, items, Vec::new()), Value::Int(hex)))
}
