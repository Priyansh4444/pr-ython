//! Runtime values with CPython-compatible equality, hashing, ordering and repr.

use super::ast::FuncDef;
use indexmap::{IndexMap, IndexSet};
use std::cell::RefCell;
use std::fmt::Write;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

pub type Hasher64 = foldhash::fast::FixedState;
pub type Map = IndexMap<Key, Value, Hasher64>;
pub type KeySet = IndexSet<Key, Hasher64>;

#[derive(Clone, Debug)]
pub enum Value {
    None,
    Ellipsis,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Rc<str>),
    Bytes(Rc<[u8]>),
    List(Rc<RefCell<Vec<Value>>>),
    Tuple(Rc<[Value]>),
    Dict(Rc<RefCell<Dict>>),
    Set(Rc<RefCell<KeySet>>),
    FrozenSet(Rc<KeySet>),
    Range(Rc<(i64, i64, i64)>),
    Func(Rc<Function>),
    Builtin(&'static str),
    /// A bound method: receiver and method name.
    Method(Rc<(Value, Rc<str>)>),
    Module(&'static str),
    Type(TypeKind),
    ExcType(ExcKind),
    Exc(Rc<ExcObj>),
    Iter(Rc<RefCell<super::interp::Iter>>),
    Obj(Rc<super::objects::Obj>),
    /// A user-defined class.
    Class(Rc<ClassObj>),
    /// An instance of a user-defined class.
    Instance(Rc<Instance>),
    /// A user function bound to a receiver (instance or class).
    Bound(Rc<(Value, Value)>),
    /// Interior storage for captured variables; never visible to Python code.
    Cell(Rc<RefCell<Value>>),
    /// Unbound slot marker; never visible to Python code.
    Undef,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeKind {
    Int,
    Float,
    Str,
    Bool,
    List,
    Tuple,
    Dict,
    Set,
    FrozenSet,
    Bytes,
    Object,
    NoneType,
    Range,
    Path,
    DefaultDict,
    Counter,
    OrderedDict,
}

impl TypeKind {
    pub fn name(self) -> &'static str {
        match self {
            TypeKind::Int => "int",
            TypeKind::Float => "float",
            TypeKind::Str => "str",
            TypeKind::Bool => "bool",
            TypeKind::List => "list",
            TypeKind::Tuple => "tuple",
            TypeKind::Dict => "dict",
            TypeKind::Set => "set",
            TypeKind::FrozenSet => "frozenset",
            TypeKind::Bytes => "bytes",
            TypeKind::Object => "object",
            TypeKind::NoneType => "NoneType",
            TypeKind::Range => "range",
            TypeKind::Path => "PosixPath",
            TypeKind::DefaultDict => "collections.defaultdict",
            TypeKind::Counter => "collections.Counter",
            TypeKind::OrderedDict => "collections.OrderedDict",
        }
    }
}

#[derive(Debug)]
pub struct Function {
    pub def: Rc<FuncDef>,
    /// Defaults aligned with `def.params`.
    pub defaults: Vec<Option<Value>>,
    pub closure: Rc<[Rc<RefCell<Value>>]>,
    /// The class whose body defined this function (for zero-argument `super()`).
    pub owner: RefCell<Option<std::rc::Weak<ClassObj>>>,
    /// Function copied by `functools.wraps`, for `__name__` and `__wrapped__`.
    pub wrapped: RefCell<Option<Value>>,
}

pub type AttrMap = IndexMap<Rc<str>, Value, Hasher64>;

#[derive(Debug)]
pub struct ClassObj {
    pub name: Rc<str>,
    /// Interned name for error messages.
    pub type_name: &'static str,
    /// Qualified name, unknown for classes defined inside functions.
    pub qualname: Option<Rc<str>>,
    pub bases: Vec<Rc<ClassObj>>,
    /// Method resolution order without the class itself.
    pub mro: Vec<Rc<ClassObj>>,
    pub dict: RefCell<AttrMap>,
    /// Nearest builtin exception base, for exception subclasses.
    pub exc_base: Option<ExcKind>,
    pub dataclass: RefCell<Option<Rc<DataclassInfo>>>,
}

impl ClassObj {
    /// Look up a name in the class and its bases.
    pub fn lookup(&self, name: &str) -> Option<Value> {
        if let Some(v) = self.dict.borrow().get(name) {
            return Some(v.clone());
        }
        for base in &self.mro {
            if let Some(v) = base.dict.borrow().get(name) {
                return Some(v.clone());
            }
        }
        None
    }

    pub fn is_subclass(self: &Rc<Self>, other: &Rc<ClassObj>) -> bool {
        Rc::ptr_eq(self, other) || self.mro.iter().any(|c| Rc::ptr_eq(c, other))
    }

    pub fn dataclass_info(&self) -> Option<Rc<DataclassInfo>> {
        self.dataclass.borrow().clone()
    }
}

#[derive(Debug)]
pub struct DataclassInfo {
    pub fields: Vec<DataclassField>,
    pub init: bool,
    pub repr: bool,
    pub eq: bool,
    pub order: bool,
}

#[derive(Debug, Clone)]
pub struct DataclassField {
    pub name: Rc<str>,
    pub default: Option<Value>,
    pub factory: Option<Value>,
    pub init: bool,
    pub repr: bool,
    pub compare: bool,
}

#[derive(Debug)]
pub struct Instance {
    pub class: Rc<ClassObj>,
    pub dict: RefCell<AttrMap>,
}

thread_local! {
    static TYPE_NAMES: RefCell<std::collections::HashMap<Rc<str>, &'static str>> = RefCell::new(std::collections::HashMap::new());
}

pub fn intern_type_name(name: &Rc<str>) -> &'static str {
    TYPE_NAMES.with(|names| {
        *names
            .borrow_mut()
            .entry(name.clone())
            .or_insert_with(|| Box::leak(name.to_string().into_boxed_str()))
    })
}

#[derive(Debug, Clone)]
pub enum DictKind {
    Plain,
    Default(Value),
    Counter,
    Ordered,
}

#[derive(Debug, Clone)]
pub struct Dict {
    pub map: Map,
    pub kind: DictKind,
}

impl Dict {
    pub fn new() -> Self {
        Dict {
            map: Map::default(),
            kind: DictKind::Plain,
        }
    }
}

// ------------------------------------------------------------------ exceptions

macro_rules! exc_kinds {
    ($($kind:ident => $name:literal, $parent:expr;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum ExcKind { $($kind),* }
        impl ExcKind {
            pub fn name(self) -> &'static str { match self { $(ExcKind::$kind => $name),* } }
            pub fn parent(self) -> Option<ExcKind> { match self { $(ExcKind::$kind => $parent),* } }
            pub fn from_name(name: &str) -> Option<ExcKind> {
                match name { $($name => Some(ExcKind::$kind),)* _ => None }
            }
        }
    };
}

exc_kinds! {
    BaseException => "BaseException", None;
    SystemExit => "SystemExit", Some(ExcKind::BaseException);
    KeyboardInterrupt => "KeyboardInterrupt", Some(ExcKind::BaseException);
    Exception => "Exception", Some(ExcKind::BaseException);
    ArithmeticError => "ArithmeticError", Some(ExcKind::Exception);
    ZeroDivisionError => "ZeroDivisionError", Some(ExcKind::ArithmeticError);
    OverflowError => "OverflowError", Some(ExcKind::ArithmeticError);
    AssertionError => "AssertionError", Some(ExcKind::Exception);
    AttributeError => "AttributeError", Some(ExcKind::Exception);
    LookupError => "LookupError", Some(ExcKind::Exception);
    IndexError => "IndexError", Some(ExcKind::LookupError);
    KeyError => "KeyError", Some(ExcKind::LookupError);
    NameError => "NameError", Some(ExcKind::Exception);
    UnboundLocalError => "UnboundLocalError", Some(ExcKind::NameError);
    OSError => "OSError", Some(ExcKind::Exception);
    FileNotFoundError => "FileNotFoundError", Some(ExcKind::OSError);
    FileExistsError => "FileExistsError", Some(ExcKind::OSError);
    IsADirectoryError => "IsADirectoryError", Some(ExcKind::OSError);
    NotADirectoryError => "NotADirectoryError", Some(ExcKind::OSError);
    PermissionError => "PermissionError", Some(ExcKind::OSError);
    TimeoutError => "TimeoutError", Some(ExcKind::OSError);
    RuntimeError => "RuntimeError", Some(ExcKind::Exception);
    NotImplementedError => "NotImplementedError", Some(ExcKind::RuntimeError);
    RecursionError => "RecursionError", Some(ExcKind::RuntimeError);
    StopIteration => "StopIteration", Some(ExcKind::Exception);
    TypeError => "TypeError", Some(ExcKind::Exception);
    ValueError => "ValueError", Some(ExcKind::Exception);
    UnicodeError => "UnicodeError", Some(ExcKind::ValueError);
    UnicodeDecodeError => "UnicodeDecodeError", Some(ExcKind::UnicodeError);
    JSONDecodeError => "json.decoder.JSONDecodeError", Some(ExcKind::ValueError);
    SubprocessError => "subprocess.SubprocessError", Some(ExcKind::Exception);
    CalledProcessError => "subprocess.CalledProcessError", Some(ExcKind::SubprocessError);
    TimeoutExpired => "subprocess.TimeoutExpired", Some(ExcKind::SubprocessError);
    ReError => "re.PatternError", Some(ExcKind::Exception);
    StatisticsError => "statistics.StatisticsError", Some(ExcKind::ValueError);
    ShutilError => "shutil.Error", Some(ExcKind::OSError);
}

impl ExcKind {
    pub fn is_subclass(self, other: ExcKind) -> bool {
        let mut current = Some(self);
        while let Some(kind) = current {
            if kind == other {
                return true;
            }
            current = kind.parent();
        }
        false
    }

    /// Name as shown in a traceback's final line.
    pub fn display_name(self) -> &'static str {
        self.name()
    }

    /// Bare class name, as shown by `type(e).__name__`.
    pub fn short_name(self) -> &'static str {
        let name = self.name();
        name.rsplit('.').next().unwrap_or(name)
    }
}

#[derive(Debug)]
pub struct ExcObj {
    pub kind: ExcKind,
    pub args: RefCell<Vec<Value>>,
    /// User-defined exception class, if any.
    pub class: Option<Rc<ClassObj>>,
    /// Attributes assigned by user code (e.g. in `__init__`).
    pub dict: RefCell<Vec<(Rc<str>, Value)>>,
    /// Whether the message text is known to match CPython byte-for-byte.
    pub exact: bool,
    /// Extra attributes, such as `returncode`, `errno` or `filename`.
    pub attrs: Vec<(&'static str, Value)>,
    pub traceback: RefCell<Vec<(Rc<str>, u32)>>,
    pub context: RefCell<Option<Rc<ExcObj>>>,
    pub cause: RefCell<Option<Rc<ExcObj>>>,
    pub suppress_context: std::cell::Cell<bool>,
    /// Overrides the str() text when it differs from args formatting.
    pub message: Option<Rc<str>>,
}

impl ExcObj {
    /// `type(e).__name__`.
    pub fn short_name(&self) -> &'static str {
        match &self.class {
            Some(c) => c.type_name,
            None => self.kind.short_name(),
        }
    }

    /// Name on a traceback's final line.
    pub fn display_name(&self) -> String {
        match &self.class {
            Some(c) => match &c.qualname {
                Some(q) => q.to_string(),
                None => c.name.to_string(),
            },
            None => self.kind.display_name().to_string(),
        }
    }

    pub fn user_attr(&self, name: &str) -> Option<Value> {
        self.dict.borrow().iter().find(|(k, _)| &**k == name).map(|(_, v)| v.clone())
    }

    pub fn new(kind: ExcKind, args: Vec<Value>, exact: bool) -> Self {
        ExcObj {
            kind,
            args: RefCell::new(args),
            class: None,
            dict: RefCell::new(Vec::new()),
            exact,
            attrs: Vec::new(),
            traceback: RefCell::new(Vec::new()),
            context: RefCell::new(None),
            cause: RefCell::new(None),
            suppress_context: std::cell::Cell::new(false),
            message: None,
        }
    }

    pub fn attr(&self, name: &str) -> Option<Value> {
        self.attrs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.clone())
    }

    /// str(exception) following BaseException.__str__ and KeyError.__str__.
    pub fn text(&self) -> String {
        if let Some(message) = &self.message {
            return message.to_string();
        }
        match self.args.borrow().as_slice() {
            [] => String::new(),
            [single] if self.kind == ExcKind::KeyError => single.repr_string(),
            [single] => single.str_string(),
            many => Value::Tuple(Rc::from(many.to_vec())).repr_string(),
        }
    }
}

// ------------------------------------------------------------------ helpers

impl Value {
    pub fn str(text: &str) -> Value {
        Value::Str(Rc::from(text))
    }

    pub fn string(text: String) -> Value {
        Value::Str(Rc::from(text))
    }

    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Rc::new(RefCell::new(items)))
    }

    pub fn tuple(items: Vec<Value>) -> Value {
        Value::Tuple(Rc::from(items))
    }

    pub fn dict(map: Map) -> Value {
        Value::Dict(Rc::new(RefCell::new(Dict {
            map,
            kind: DictKind::Plain,
        })))
    }

    pub fn set(set: KeySet) -> Value {
        Value::Set(Rc::new(RefCell::new(set)))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::None => "NoneType",
            Value::Ellipsis => "ellipsis",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Str(_) => "str",
            Value::Bytes(_) => "bytes",
            Value::List(_) => "list",
            Value::Tuple(_) => "tuple",
            Value::Dict(d) => match d.borrow().kind {
                DictKind::Plain => "dict",
                DictKind::Default(_) => "collections.defaultdict",
                DictKind::Counter => "Counter",
                DictKind::Ordered => "OrderedDict",
            },
            Value::Set(_) => "set",
            Value::FrozenSet(_) => "frozenset",
            Value::Range(_) => "range",
            Value::Func(_) => "function",
            Value::Builtin("NotImplemented") => "NotImplementedType",
            Value::Builtin(_) => "builtin_function_or_method",
            Value::Method(_) => "method",
            Value::Module(_) => "module",
            Value::Type(_) | Value::ExcType(_) => "type",
            Value::Exc(e) => e.short_name(),
            Value::Iter(_) => "iterator",
            Value::Class(_) => "type",
            Value::Instance(i) => i.class.type_name,
            Value::Bound(_) => "method",
            Value::Obj(o) => o.type_name(),
            Value::Cell(_) | Value::Undef => "<internal>",
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::None => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::Bytes(b) => !b.is_empty(),
            Value::List(l) => !l.borrow().is_empty(),
            Value::Tuple(t) => !t.is_empty(),
            Value::Dict(d) => !d.borrow().map.is_empty(),
            Value::Set(s) => !s.borrow().is_empty(),
            Value::FrozenSet(s) => !s.is_empty(),
            Value::Range(r) => range_nonempty(r.0, r.1, r.2),
            Value::Obj(o) => o.truthy(),
            _ => true,
        }
    }

    pub fn is(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::None, Value::None) | (Value::Ellipsis, Value::Ellipsis) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            // Small ints are cached by CPython; larger ones are identity-ambiguous.
            (Value::Int(a), Value::Int(b)) => a == b && (-5..=256).contains(a),
            (Value::Str(a), Value::Str(b)) => Rc::ptr_eq(a, b) || (a.is_empty() && b.is_empty()),
            (Value::List(a), Value::List(b)) => Rc::ptr_eq(a, b),
            (Value::Dict(a), Value::Dict(b)) => Rc::ptr_eq(a, b),
            (Value::Set(a), Value::Set(b)) => Rc::ptr_eq(a, b),
            (Value::Tuple(a), Value::Tuple(b)) => Rc::ptr_eq(a, b) || (a.is_empty() && b.is_empty()),
            (Value::Func(a), Value::Func(b)) => Rc::ptr_eq(a, b),
            (Value::Type(a), Value::Type(b)) => a == b,
            (Value::ExcType(a), Value::ExcType(b)) => a == b,
            (Value::Module(a), Value::Module(b)) => a == b,
            (Value::Builtin(a), Value::Builtin(b)) => a == b,
            (Value::Exc(a), Value::Exc(b)) => Rc::ptr_eq(a, b),
            (Value::Obj(a), Value::Obj(b)) => Rc::ptr_eq(a, b),
            (Value::Iter(a), Value::Iter(b)) => Rc::ptr_eq(a, b),
            (Value::Class(a), Value::Class(b)) => Rc::ptr_eq(a, b),
            (Value::Instance(a), Value::Instance(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub fn repr_string(&self) -> String {
        let mut out = String::new();
        self.repr_into(&mut out, 0);
        out
    }

    pub fn str_string(&self) -> String {
        match self {
            Value::Str(s) => s.to_string(),
            Value::Exc(e) => e.text(),
            Value::Obj(o) => o.str_string().unwrap_or_else(|| self.repr_string()),
            _ => self.repr_string(),
        }
    }

    pub fn repr_into(&self, out: &mut String, depth: usize) {
        if depth > 200 {
            out.push_str("...");
            return;
        }
        match self {
            Value::None => out.push_str("None"),
            Value::Ellipsis => out.push_str("Ellipsis"),
            Value::Bool(true) => out.push_str("True"),
            Value::Bool(false) => out.push_str("False"),
            Value::Int(i) => {
                write!(out, "{i}").unwrap();
            }
            Value::Float(f) => float_repr(*f, out),
            Value::Str(s) => str_repr(s, out),
            Value::Bytes(b) => bytes_repr(b, out),
            Value::List(items) => {
                out.push('[');
                for (i, item) in items.borrow().iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.repr_into(out, depth + 1);
                }
                out.push(']');
            }
            Value::Tuple(items) => {
                out.push('(');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.repr_into(out, depth + 1);
                }
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            Value::Dict(d) => {
                let d = d.borrow();
                let close = match &d.kind {
                    DictKind::Plain => "",
                    DictKind::Default(factory) => {
                        out.push_str("defaultdict(");
                        match factory {
                            Value::None => out.push_str("None"),
                            Value::Type(t) => {
                                write!(out, "<class '{}'>", t.name()).unwrap();
                            }
                            other => other.repr_into(out, depth + 1),
                        }
                        out.push_str(", ");
                        ")"
                    }
                    DictKind::Counter => {
                        out.push_str("Counter(");
                        if d.map.is_empty() {
                            out.push(')');
                            return;
                        }
                        ")"
                    }
                    DictKind::Ordered => {
                        out.push_str("OrderedDict(");
                        if d.map.is_empty() {
                            out.push(')');
                            return;
                        }
                        ")"
                    }
                };
                out.push('{');
                let entries: Vec<(&Key, &Value)> = if matches!(d.kind, DictKind::Counter) {
                    let mut entries: Vec<_> = d.map.iter().collect();
                    // Counter displays most_common() order: a stable sort by descending count.
                    entries.sort_by(|a, b| counter_cmp(b.1, a.1));
                    entries
                } else {
                    d.map.iter().collect()
                };
                for (i, (k, v)) in entries.into_iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    k.0.repr_into(out, depth + 1);
                    out.push_str(": ");
                    v.repr_into(out, depth + 1);
                }
                out.push('}');
                out.push_str(close);
            }
            Value::Set(s) => set_repr(&s.borrow(), out, depth, false),
            Value::FrozenSet(s) => set_repr(s, out, depth, true),
            Value::Range(r) => {
                if r.2 == 1 {
                    write!(out, "range({}, {})", r.0, r.1).unwrap();
                } else {
                    write!(out, "range({}, {}, {})", r.0, r.1, r.2).unwrap();
                }
            }
            Value::Func(f) => {
                write!(out, "<function {} at 0x7f0000000000>", f.def.name).unwrap();
            }
            Value::Builtin(name) => {
                write!(out, "<built-in function {name}>").unwrap();
            }
            Value::Method(m) => {
                write!(out, "<built-in method {} of {} object>", m.1, m.0.type_name()).unwrap();
            }
            Value::Module(name) => {
                write!(out, "<module '{name}'>").unwrap();
            }
            Value::Type(t) => {
                write!(out, "<class '{}'>", t.name()).unwrap();
            }
            Value::ExcType(k) => {
                let name = k.name();
                if name.contains('.') {
                    write!(out, "<class '{name}'>").unwrap();
                } else {
                    write!(out, "<class '{name}'>").unwrap();
                }
            }
            Value::Exc(e) => {
                out.push_str(e.short_name());
                out.push('(');
                for (i, arg) in e.args.borrow().iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    arg.repr_into(out, depth + 1);
                }
                out.push(')');
            }
            Value::Iter(_) => out.push_str("<iterator object>"),
            Value::Obj(o) => o.repr_into(out),
            Value::Class(c) => match &c.qualname {
                Some(q) => write!(out, "<class '__main__.{q}'>").unwrap(),
                None => write!(out, "<class '{}'>", c.name).unwrap(),
            },
            Value::Instance(i) => write!(out, "<{} object>", i.class.name).unwrap(),
            Value::Bound(_) => out.push_str("<bound method>"),
            Value::Cell(c) => c.borrow().repr_into(out, depth),
            Value::Undef => out.push_str("<unbound>"),
        }
    }
}

fn counter_cmp(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        _ => std::cmp::Ordering::Equal,
    }
}

fn set_repr(set: &KeySet, out: &mut String, depth: usize, frozen: bool) {
    if set.is_empty() {
        out.push_str(if frozen { "frozenset()" } else { "set()" });
        return;
    }
    if frozen {
        out.push_str("frozenset(");
    }
    out.push('{');
    for (i, item) in set_order(set).iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        item.repr_into(out, depth + 1);
    }
    out.push('}');
    if frozen {
        out.push(')');
    }
}

/// Iteration order for a set, or `None` when CPython's order is deterministic but
/// not reproducible here. Sets that hold strings have randomized order in CPython.
pub fn set_order_checked(set: &KeySet) -> Option<Vec<Value>> {
    let items: Vec<Value> = set.iter().map(|k| k.0.clone()).collect();
    if items.len() <= 1 {
        return Some(items);
    }
    if items.iter().any(|v| matches!(v, Value::Str(_) | Value::Bytes(_))) {
        return Some(items);
    }
    let small_ints: Option<Vec<i64>> = items
        .iter()
        .map(|v| match v {
            Value::Int(i) if (0..8).contains(i) => Some(*i),
            Value::Bool(b) => Some(*b as i64),
            _ => None,
        })
        .collect();
    if small_ints.is_some() {
        let mut sorted = items;
        sorted.sort_by_key(|v| match v {
            Value::Int(i) => *i,
            Value::Bool(b) => *b as i64,
            _ => 0,
        });
        return Some(sorted);
    }
    None
}

fn set_order(set: &KeySet) -> Vec<Value> {
    set_order_checked(set).unwrap_or_else(|| set.iter().map(|k| k.0.clone()).collect())
}

pub fn range_nonempty(start: i64, stop: i64, step: i64) -> bool {
    (step > 0 && start < stop) || (step < 0 && start > stop)
}

pub fn range_len(start: i64, stop: i64, step: i64) -> i128 {
    if range_nonempty(start, stop, step) {
        let distance = start.abs_diff(stop);
        i128::from((distance - 1) / step.unsigned_abs() + 1)
    } else {
        0
    }
}

pub fn range_value(start: i64, step: i64, index: i128) -> i128 {
    i128::from(start) + index * i128::from(step)
}

pub fn range_contains(start: i64, stop: i64, step: i64, item: i64) -> bool {
    let inside = if step > 0 {
        start <= item && item < stop
    } else {
        stop < item && item <= start
    };
    inside && item.abs_diff(start) % step.unsigned_abs() == 0
}

pub fn float_repr(f: f64, out: &mut String) {
    if f.is_nan() {
        out.push_str("nan");
        return;
    }
    if f.is_infinite() {
        out.push_str(if f > 0.0 { "inf" } else { "-inf" });
        return;
    }
    let sci = format!("{f:e}");
    let (mantissa, exponent) = sci.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let (negative, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if negative {
        out.push('-');
    }
    if (-4..16).contains(&exponent) {
        if exponent >= 0 {
            let int_len = exponent as usize + 1;
            if digits.len() <= int_len {
                out.push_str(&digits);
                for _ in digits.len()..int_len {
                    out.push('0');
                }
                out.push_str(".0");
            } else {
                out.push_str(&digits[..int_len]);
                out.push('.');
                out.push_str(&digits[int_len..]);
            }
        } else {
            out.push_str("0.");
            for _ in 0..(-exponent - 1) {
                out.push('0');
            }
            out.push_str(&digits);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let sign = if exponent < 0 { '-' } else { '+' };
        write!(out, "e{sign}{:02}", exponent.abs()).unwrap();
    }
}

pub fn is_printable(c: char) -> bool {
    if c.is_ascii() {
        return (' '..='~').contains(&c);
    }
    let code = c as u32;
    !(c.is_control()
        || (c.is_whitespace())
        || matches!(code,
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E
            | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB
            | 0xE000..=0xF8FF | 0xF0000..=0x10FFFF | 0xD800..=0xDFFF | 0xFFFE | 0xFFFF
            | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A
            | 0xE0001 | 0xE0020..=0xE007F))
}

pub fn str_repr(s: &str, out: &mut String) {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if is_printable(c) => out.push(c),
            c => {
                let code = c as u32;
                if code < 0x100 {
                    write!(out, "\\x{code:02x}").unwrap();
                } else if code < 0x10000 {
                    write!(out, "\\u{code:04x}").unwrap();
                } else {
                    write!(out, "\\U{code:08x}").unwrap();
                }
            }
        }
    }
    out.push(quote);
}

pub fn bytes_repr(b: &[u8], out: &mut String) {
    let quote = if b.contains(&b'\'') && !b.contains(&b'"') {
        b'"'
    } else {
        b'\''
    };
    out.push('b');
    out.push(quote as char);
    for &c in b {
        match c {
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c as char);
            }
            0x20..=0x7e => out.push(c as char),
            c => {
                write!(out, "\\x{c:02x}").unwrap();
            }
        }
    }
    out.push(quote as char);
}

// ------------------------------------------------------------------ equality & hashing

pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::None, Value::None) | (Value::Ellipsis, Value::Ellipsis) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Bool(x), Value::Int(y)) | (Value::Int(y), Value::Bool(x)) => *x as i64 == *y,
        (Value::Int(x), Value::Float(y)) | (Value::Float(y), Value::Int(x)) => int_float_eq(*x, *y),
        (Value::Bool(x), Value::Float(y)) | (Value::Float(y), Value::Bool(x)) => {
            (*x as i64 as f64) == *y
        }
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Bytes(x), Value::Bytes(y)) => x == y,
        (Value::List(x), Value::List(y)) => {
            Rc::ptr_eq(x, y) || seq_eq(&x.borrow(), &y.borrow())
        }
        (Value::Tuple(x), Value::Tuple(y)) => seq_eq(x, y),
        (Value::Dict(x), Value::Dict(y)) => {
            if Rc::ptr_eq(x, y) {
                return true;
            }
            let (x, y) = (x.borrow(), y.borrow());
            x.map.len() == y.map.len()
                && x
                    .map
                    .iter()
                    .all(|(k, v)| y.map.get(k).is_some_and(|w| py_eq(v, w)))
        }
        (Value::Set(x), Value::Set(y)) => set_eq(&x.borrow(), &y.borrow()),
        (Value::FrozenSet(x), Value::FrozenSet(y)) => set_eq(x, y),
        (Value::Set(x), Value::FrozenSet(y)) | (Value::FrozenSet(y), Value::Set(x)) => {
            set_eq(&x.borrow(), y)
        }
        (Value::Range(x), Value::Range(y)) => {
            let (lx, ly) = (range_len(x.0, x.1, x.2), range_len(y.0, y.1, y.2));
            lx == ly && (lx == 0 || (x.0 == y.0 && (lx == 1 || x.2 == y.2)))
        }
        (Value::Obj(x), Value::Obj(y)) => super::objects::obj_eq(x, y),
        (Value::Instance(_), _) | (_, Value::Instance(_)) => {
            if defines_eq(a) || defines_eq(b) {
                super::interp::note_user_eq();
            }
            a.is(b)
        }
        _ => a.is(b),
    }
}

fn defines_eq(v: &Value) -> bool {
    match v {
        Value::Instance(i) => i.class.lookup("__eq__").is_some() || i.class.dataclass_info().is_some_and(|d| d.eq),
        _ => false,
    }
}

fn set_eq(x: &KeySet, y: &KeySet) -> bool {
    x.len() == y.len() && x.iter().all(|k| y.contains(k))
}

fn int_float_eq(i: i64, f: f64) -> bool {
    f.fract() == 0.0 && f >= -9.223_372_036_854_776e18 && f < 9.223_372_036_854_776e18 && f as i64 == i
}

fn seq_eq(x: &[Value], y: &[Value]) -> bool {
    x.len() == y.len() && x.iter().zip(y).all(|(a, b)| a.is(b) || py_eq(a, b))
}

/// A hashable value used as a dict key or set element.
#[derive(Clone, Debug)]
pub struct Key(pub Value);

impl Key {
    /// Wrap a value, rejecting unhashable types.
    pub fn new(value: Value) -> Result<Key, &'static str> {
        if is_hashable(&value) {
            Ok(Key(value))
        } else {
            Err(value.type_name())
        }
    }
}

pub fn is_hashable(value: &Value) -> bool {
    match value {
        Value::List(_) | Value::Dict(_) | Value::Set(_) => false,
        Value::Tuple(items) => items.iter().all(is_hashable),
        Value::Obj(o) => o.hashable(),
        Value::Iter(_) | Value::Cell(_) | Value::Undef => false,
        Value::Instance(i) => i.class.lookup("__eq__").is_none() && i.class.dataclass_info().is_none_or(|d| !d.eq),
        _ => true,
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        self.0.is(&other.0) || py_eq(&self.0, &other.0)
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_value(&self.0, state);
    }
}

fn hash_value<H: Hasher>(value: &Value, state: &mut H) {
    match value {
        Value::Instance(i) => {
            state.write_u8(20);
            state.write_usize(Rc::as_ptr(i) as usize);
        }
        Value::Class(c) => {
            state.write_u8(21);
            state.write_usize(Rc::as_ptr(c) as usize);
        }
        Value::None => state.write_u8(0),
        Value::Bool(b) => state.write_i64(*b as i64),
        Value::Int(i) => state.write_i64(*i),
        Value::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 9.2e18 {
                state.write_i64(*f as i64);
            } else {
                state.write_u64(f.to_bits());
            }
        }
        Value::Str(s) => {
            state.write_u8(1);
            s.hash(state);
        }
        Value::Bytes(b) => {
            state.write_u8(2);
            b.hash(state);
        }
        Value::Tuple(items) => {
            state.write_u8(3);
            state.write_usize(items.len());
            for item in items.iter() {
                hash_value(item, state);
            }
        }
        Value::FrozenSet(items) => {
            state.write_u8(4);
            state.write_usize(items.len());
        }
        Value::Range(r) => {
            state.write_u8(5);
            state.write_i64(r.0);
        }
        Value::Obj(o) => o.hash_into(state),
        Value::Type(t) => {
            state.write_u8(6);
            state.write(t.name().as_bytes());
        }
        Value::ExcType(k) => {
            state.write_u8(7);
            state.write(k.name().as_bytes());
        }
        Value::Module(m) => state.write(m.as_bytes()),
        Value::Builtin(m) => state.write(m.as_bytes()),
        Value::Func(f) => state.write_usize(Rc::as_ptr(f) as *const u8 as usize),
        Value::Exc(e) => state.write_usize(Rc::as_ptr(e) as *const u8 as usize),
        _ => state.write_u8(9),
    }
}
