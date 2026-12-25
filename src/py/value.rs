//! Runtime values with CPython-compatible equality, hashing, ordering and repr.

use super::ast::FuncDef;
use super::attrs::{AttrMap, AttrName, Found, intern};
use super::library::Trace;
use super::named::Layout;
use super::shared::{Shared, Text};
use super::traceback::Place;
use indexmap::Equivalent;
use num_traits::ToPrimitive;
use smallvec::SmallVec;
use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Ordering;
use std::fmt::Write;
use std::path::Path;
use std::rc::Rc;

pub type Hasher64 = foldhash::fast::FixedState;
pub mod hash;
mod items;
pub use items::ListItems;
mod map;
pub use map::{Map, Seen};
mod set;
pub use set::KeySet;

/// A Python value. The tag fills a word, so that every payload starts at the next one: copies
/// of a value then read whole the words that were written whole (see .cargo/config.toml).
#[derive(Clone, Debug)]
#[repr(u64)]
pub enum Value {
    None,
    Ellipsis,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Text),
    Bytes(Shared<u8>),
    List(Rc<RefCell<ListItems>>),
    Tuple(Shared<Self>),
    Dict(Rc<RefCell<Dict>>),
    Set(Rc<RefCell<KeySet>>),
    FrozenSet(Rc<KeySet>),
    Range(Rc<(i64, i64, i64)>),
    Func(Rc<Function>),
    Builtin(&'static &'static str),
    /// A bound method: receiver and method name.
    Method(Rc<(Self, Text)>),
    Module(&'static &'static str),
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
    Bound(Rc<(Self, Self)>),
    /// Interior storage for captured variables; never visible to Python code.
    Cell(Rc<RefCell<Self>>),
    /// Unbound slot marker; never visible to Python code.
    Undef,
    /// Always outside i64. Arithmetic narrows results back to Int whenever possible.
    BigInt(Rc<num_bigint::BigInt>),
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
    ByteArray,
    Object,
    NoneType,
    Module,
    Range,
    Path,
    PosixPath,
    DefaultDict,
    Counter,
    OrderedDict,
    Deque,
    DateTime,
    Date,
    TimeDelta,
    TimeZone,
}

impl TypeKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Float => "float",
            Self::Str => "str",
            Self::Bool => "bool",
            Self::List => "list",
            Self::Tuple => "tuple",
            Self::Dict => "dict",
            Self::Set => "set",
            Self::FrozenSet => "frozenset",
            Self::Bytes => "bytes",
            Self::ByteArray => "bytearray",
            Self::Object => "object",
            Self::NoneType => "NoneType",
            Self::Module => "module",
            Self::Range => "range",
            Self::Path => "pathlib.Path",
            Self::PosixPath => "pathlib.PosixPath",
            Self::DefaultDict => "collections.defaultdict",
            Self::Counter => "collections.Counter",
            Self::OrderedDict => "collections.OrderedDict",
            Self::Deque => "collections.deque",
            Self::DateTime => "datetime.datetime",
            Self::Date => "datetime.date",
            Self::TimeDelta => "datetime.timedelta",
            Self::TimeZone => "datetime.timezone",
        }
    }
}

#[derive(Debug)]
pub struct Function {
    pub def: Rc<FuncDef>,
    /// Defaults aligned with `def.params`.
    pub defaults: Vec<Option<Value>>,
    pub closure: super::interp::Closure,
    /// The class whose body defined this function (for zero-argument `super()`).
    pub owner: RefCell<Option<std::rc::Weak<ClassObj>>>,
    /// Function copied by `functools.wraps`, for `__name__` and `__wrapped__`.
    pub wrapped: RefCell<Option<Value>>,
    /// Attributes the program gave it.
    pub(super) attrs: RefCell<AttrMap>,
}

#[derive(Debug)]
pub struct ClassObj {
    /// A number no other class has had.
    pub id: u64,
    pub name: Text,
    /// Interned name for error messages.
    pub type_name: &'static str,
    /// The module whose code defined it.
    pub module: &'static str,
    /// Qualified name, unknown for classes defined inside functions.
    pub qualname: Option<Text>,
    /// Method resolution order without the class itself.
    pub mro: Vec<Rc<Self>>,
    /// Changed through `set` and `remove`, which keep cached lookups right.
    pub(super) dict: RefCell<AttrMap>,
    /// Where `__init__` is.
    pub(super) init: Cell<Found>,
    /// Where special methods looked up lately are.
    pub(super) specials: [Cell<(&'static str, Found)>; 4],
    /// Whether an instance may have an attribute named like a method of its class.
    pub(super) hidden_methods: Cell<bool>,
    /// How many attributes the last instance ended up with once made.
    pub(super) instance_size: Cell<usize>,
    pub(super) annotations: Vec<(Text, bool)>,
    /// The attributes that instances may have, if the class says so in `__slots__`.
    pub(super) slots: OnceCell<Vec<Text>>,
    /// Whether assigning to instances fails, which is so for a frozen dataclass.
    pub(super) frozen: Cell<bool>,
    /// Nearest builtin exception base, for exception subclasses.
    pub exc_base: Option<ExcKind>,
    pub layout: Layout,
    /// Whether instances that are tuples have operators of their own.
    pub(super) operators: bool,
    pub dataclass: RefCell<Option<Rc<DataclassInfo>>>,
    /// For a class whose metaclass is `ABCMeta`, the names of its abstract methods.
    pub abstracts: Option<Vec<Text>>,
    /// Classes that count as derived from it without being so.
    pub(super) registered: RefCell<Vec<Value>>,
}

impl ClassObj {
    pub fn new(
        name: Text,
        module: &'static str,
        qualname: Option<Text>,
        mro: Vec<Rc<Self>>,
        dict: AttrMap,
        layout: Layout,
    ) -> Self {
        Self {
            id: super::attrs::next_class_id(),
            type_name: intern_type_name(&name),
            name,
            module,
            qualname,
            mro,
            dict: RefCell::new(dict),
            init: Cell::default(),
            specials: [const { Cell::new(("", Found::NONE)) }; 4],
            hidden_methods: Cell::new(false),
            instance_size: Cell::new(0),
            annotations: Vec::new(),
            slots: OnceCell::new(),
            frozen: Cell::new(false),
            exc_base: None,
            layout,
            operators: false,
            dataclass: RefCell::new(None),
            abstracts: None,
            registered: RefCell::default(),
        }
    }

    pub fn is_subclass(self: &Rc<Self>, other: &Rc<Self>) -> bool {
        Rc::ptr_eq(self, other) || self.mro.iter().any(|c| Rc::ptr_eq(c, other))
    }

    pub fn dataclass_info(&self) -> Option<Rc<DataclassInfo>> {
        self.dataclass.borrow().clone()
    }
}

/// What the decorator `dataclass` adds to a class.
#[derive(Clone, Copy, Debug)]
pub enum DataclassMethod {
    Init,
    Repr,
    Eq,
    Order,
    /// `__setattr__` and `__delattr__`, which do nothing but fail.
    Frozen,
    Hash,
}

/// Several of them.
#[derive(Clone, Copy, Debug, Default)]
pub struct Generated(u8);

impl Generated {
    const fn bit(method: DataclassMethod) -> u8 {
        match method {
            DataclassMethod::Init => 1,
            DataclassMethod::Repr => 2,
            DataclassMethod::Eq => 4,
            DataclassMethod::Order => 8,
            DataclassMethod::Frozen => 16,
            DataclassMethod::Hash => 32,
        }
    }

    pub const fn with(self, method: DataclassMethod, wanted: bool) -> Self {
        if wanted { Self(self.0 | Self::bit(method)) } else { Self(self.0 & !Self::bit(method)) }
    }

    pub const fn has(self, method: DataclassMethod) -> bool {
        self.0 & Self::bit(method) != 0
    }
}

#[derive(Debug)]
pub struct DataclassInfo {
    pub fields: Vec<DataclassField>,
    /// The names of the fields that say what an object is equal to.
    pub compared: Vec<AttrName>,
    generated: Generated,
}

impl DataclassInfo {
    pub fn new(fields: Vec<DataclassField>, generated: Generated) -> Self {
        let compared = fields.iter().filter(|field| field.compare);
        let compared = compared.map(|field| AttrName::new(intern(&field.name))).collect();
        Self { fields, compared, generated }
    }

    pub const fn generates(&self, method: DataclassMethod) -> bool {
        self.generated.has(method)
    }
}

#[derive(Debug, Clone)]
pub struct DataclassField {
    pub name: Text,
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
    static TYPE_NAMES: RefCell<std::collections::HashMap<Text, &'static str>> = RefCell::new(std::collections::HashMap::new());
}

pub fn intern_type_name(name: &Text) -> &'static str {
    TYPE_NAMES.with(|names| {
        *names.borrow_mut().entry(name.clone()).or_insert_with(|| Box::leak(name.to_string().into_boxed_str()))
    })
}

#[derive(Debug, Clone)]
pub enum DictKind {
    Plain,
    Default(Value),
    Counter,
    Ordered,
}

impl DictKind {
    pub const fn is_ordered(&self) -> bool {
        matches!(self, Self::Ordered)
    }
}

#[derive(Debug, Clone)]
pub struct Dict {
    pub map: Map,
    pub kind: DictKind,
}

macro_rules! exc_kinds {
    ($($kind:ident => $name:literal, $parent:expr;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum ExcKind { $($kind),* }
        impl ExcKind {
            pub const fn name(self) -> &'static str { match self { $(ExcKind::$kind => $name),* } }
            pub const fn parent(self) -> Option<ExcKind> { match self { $(ExcKind::$kind => $parent),* } }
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
    GeneratorExit => "GeneratorExit", Some(ExcKind::BaseException);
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
    ProcessLookupError => "ProcessLookupError", Some(ExcKind::OSError);
    ChildProcessError => "ChildProcessError", Some(ExcKind::OSError);
    InterruptedError => "InterruptedError", Some(ExcKind::OSError);
    BlockingIOError => "BlockingIOError", Some(ExcKind::OSError);
    ConnectionError => "ConnectionError", Some(ExcKind::OSError);
    BrokenPipeError => "BrokenPipeError", Some(ExcKind::ConnectionError);
    ConnectionRefusedError => "ConnectionRefusedError", Some(ExcKind::ConnectionError);
    ConnectionResetError => "ConnectionResetError", Some(ExcKind::ConnectionError);
    ConnectionAbortedError => "ConnectionAbortedError", Some(ExcKind::ConnectionError);
    ImportError => "ImportError", Some(ExcKind::Exception);
    ModuleNotFoundError => "ModuleNotFoundError", Some(ExcKind::ImportError);
    RuntimeError => "RuntimeError", Some(ExcKind::Exception);
    NotImplementedError => "NotImplementedError", Some(ExcKind::RuntimeError);
    RecursionError => "RecursionError", Some(ExcKind::RuntimeError);
    StopIteration => "StopIteration", Some(ExcKind::Exception);
    SyntaxError => "SyntaxError", Some(ExcKind::Exception);
    IndentationError => "IndentationError", Some(ExcKind::SyntaxError);
    TabError => "TabError", Some(ExcKind::IndentationError);
    TypeError => "TypeError", Some(ExcKind::Exception);
    ValueError => "ValueError", Some(ExcKind::Exception);
    UnicodeError => "UnicodeError", Some(ExcKind::ValueError);
    UnicodeDecodeError => "UnicodeDecodeError", Some(ExcKind::UnicodeError);
    Warning => "Warning", Some(ExcKind::Exception);
    UserWarning => "UserWarning", Some(ExcKind::Warning);
    DeprecationWarning => "DeprecationWarning", Some(ExcKind::Warning);
    PendingDeprecationWarning => "PendingDeprecationWarning", Some(ExcKind::Warning);
    SyntaxWarning => "SyntaxWarning", Some(ExcKind::Warning);
    RuntimeWarning => "RuntimeWarning", Some(ExcKind::Warning);
    FutureWarning => "FutureWarning", Some(ExcKind::Warning);
    ImportWarning => "ImportWarning", Some(ExcKind::Warning);
    UnicodeWarning => "UnicodeWarning", Some(ExcKind::Warning);
    BytesWarning => "BytesWarning", Some(ExcKind::Warning);
    ResourceWarning => "ResourceWarning", Some(ExcKind::Warning);
    EncodingWarning => "EncodingWarning", Some(ExcKind::Warning);
    JSONDecodeError => "json.decoder.JSONDecodeError", Some(ExcKind::ValueError);
    SubprocessError => "subprocess.SubprocessError", Some(ExcKind::Exception);
    CalledProcessError => "subprocess.CalledProcessError", Some(ExcKind::SubprocessError);
    TimeoutExpired => "subprocess.TimeoutExpired", Some(ExcKind::SubprocessError);
    ReError => "re.PatternError", Some(ExcKind::Exception);
    StatisticsError => "statistics.StatisticsError", Some(ExcKind::ValueError);
    ShutilError => "shutil.Error", Some(ExcKind::OSError);
    SameFileError => "shutil.SameFileError", Some(ExcKind::ShutilError);
    CsvError => "_csv.Error", Some(ExcKind::Exception);
    SqliteWarning => "sqlite3.Warning", Some(ExcKind::Exception);
    SqliteError => "sqlite3.Error", Some(ExcKind::Exception);
    SqliteInterface => "sqlite3.InterfaceError", Some(ExcKind::SqliteError);
    SqliteDatabase => "sqlite3.DatabaseError", Some(ExcKind::SqliteError);
    SqliteInternal => "sqlite3.InternalError", Some(ExcKind::SqliteDatabase);
    SqliteOperational => "sqlite3.OperationalError", Some(ExcKind::SqliteDatabase);
    SqliteProgramming => "sqlite3.ProgrammingError", Some(ExcKind::SqliteDatabase);
    SqliteIntegrity => "sqlite3.IntegrityError", Some(ExcKind::SqliteDatabase);
    SqliteData => "sqlite3.DataError", Some(ExcKind::SqliteDatabase);
    SqliteNotSupported => "sqlite3.NotSupportedError", Some(ExcKind::SqliteDatabase);
    GaiError => "socket.gaierror", Some(ExcKind::OSError);
    UrlError => "urllib.error.URLError", Some(ExcKind::OSError);
    HttpError => "urllib.error.HTTPError", Some(ExcKind::UrlError);
    StructError => "struct.error", Some(ExcKind::Exception);
    ParseError => "xml.etree.ElementTree.ParseError", Some(ExcKind::SyntaxError);
    TomlDecodeError => "tomllib.TOMLDecodeError", Some(ExcKind::ValueError);
    BadZipFile => "zipfile.BadZipFile", Some(ExcKind::Exception);
    BadGzipFile => "gzip.BadGzipFile", Some(ExcKind::OSError);
}

impl ExcKind {
    pub fn is_subclass(self, other: Self) -> bool {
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
    pub const fn display_name(self) -> &'static str {
        self.name()
    }

    /// Bare class name, as shown by `type(e).__name__`.
    pub fn short_name(self) -> &'static str {
        let name = self.name();
        name.rsplit('.').next().unwrap_or(name)
    }
}

/// The attribute that has the notes of an exception.
const NOTES: &str = "__notes__";

#[derive(Debug)]
pub struct ExcObj {
    pub kind: ExcKind,
    pub args: RefCell<Vec<Value>>,
    /// User-defined exception class, if any.
    pub class: Option<Rc<ClassObj>>,
    /// Attributes assigned by user code (e.g. in `__init__`).
    pub dict: RefCell<Vec<(Text, Value)>>,
    /// Whether the message text is known to match `CPython` byte-for-byte.
    pub exact: bool,
    /// Extra attributes, such as `returncode`, `errno` or `filename`.
    pub attrs: Vec<(&'static str, Value)>,
    pub traceback: RefCell<Vec<(&'static str, u32)>>,
    pub context: RefCell<Option<Rc<Self>>>,
    pub cause: RefCell<Option<Rc<Self>>>,
    pub suppress_context: std::cell::Cell<bool>,
    /// Overrides the `str()` text when it differs from args formatting.
    pub message: Option<Text>,
    /// The frames `CPython`'s traceback would show below the program's own. They are unknown
    /// too after a generator expression spanning several lines, whose line is not recorded.
    pub library: std::cell::Cell<Trace>,
    /// What failed in the frames that it left, the innermost first.
    places: RefCell<SmallVec<[Place; 2]>>,
}

impl ExcObj {
    /// Notes what failed in the frame at this depth, unless something inside of it did.
    pub fn failed_in(&self, depth: usize, at: usize) {
        let mut places = self.places.borrow_mut();
        if places.last().is_none_or(|last| last.depth > depth) {
            places.push(Place { depth, at });
        }
    }

    /// What failed in the frame at this depth, if that is known.
    pub fn place(&self, depth: usize) -> Option<usize> {
        let places = self.places.borrow();
        places.iter().find(|place| place.depth == depth).map(|place| place.at).filter(|at| *at != 0)
    }

    /// Changes the depths of the frames along with the traceback, which loses the first `outer`.
    pub fn drop_frames(&self, outer: usize) {
        let mut places = self.places.borrow_mut();
        places.retain(|place| place.depth > outer);
        places.iter_mut().for_each(|place| place.depth = place.depth.saturating_sub(outer));
    }

    /// Changes the depths of the frames along with the traceback, which gets others above.
    pub fn add_frames(&self, outer: usize) {
        self.places.borrow_mut().iter_mut().for_each(|place| place.depth = place.depth.saturating_add(outer));
    }

    /// `type(e).__name__`.
    pub fn short_name(&self) -> &'static str {
        self.class.as_ref().map_or_else(|| self.kind.short_name(), |class| class.type_name)
    }

    /// Name on a traceback's final line.
    pub fn display_name(&self) -> String {
        self.class.as_ref().map_or_else(
            || self.kind.display_name().to_string(),
            |class| {
                let name = class.qualname.as_ref().unwrap_or(&class.name);
                if class.module == "__main__" { name.to_string() } else { format!("{}.{name}", class.module) }
            },
        )
    }

    /// Whether showing this exception takes more than its own class and plain values.
    pub fn holds_objects(&self) -> bool {
        use Value::{BigInt, Bool, Bytes, Float, Int, None, Str};
        !self
            .args
            .borrow()
            .iter()
            .all(|v| matches!(v, None | Bool(_) | Int(_) | BigInt(_) | Float(_) | Str(_) | Bytes(_)))
    }

    /// Whether this is the builtin exception `kind` with just this message.
    pub fn is_message(&self, kind: ExcKind, message: &str) -> bool {
        self.kind == kind
            && self.class.is_none()
            && matches!(self.args.borrow().as_slice(), [Value::Str(text)] if **text == *message)
    }

    pub fn user_attr(&self, name: &str) -> Option<Value> {
        self.dict.borrow().iter().find(|(k, _)| &**k == name).map(|(_, v)| v.clone())
    }

    pub fn new(kind: ExcKind, args: Vec<Value>, exact: bool) -> Self {
        Self {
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
            places: RefCell::new(SmallVec::new()),
            message: None,
            library: std::cell::Cell::new(Trace::None),
        }
    }

    /// Whether `CPython`, with its library in `library`, would print this exception's
    /// traceback, with its cause or context, exactly as pr-ython does for a program read from
    /// standard input, which shows no source lines.
    pub fn reproducible_traceback(self: &Rc<Self>, library: Option<&Path>) -> bool {
        let mut seen: Vec<*const Self> = Vec::new();
        let mut next = Some(Rc::clone(self));
        while let Some(exc) = next {
            if seen.contains(&Rc::as_ptr(&exc)) {
                break;
            }
            let frames = exc.library.get().frames();
            if !exc.exact || seen.len() > 64 || frames.is_none_or(|f| super::library::format(f, library).is_none()) {
                return false;
            }
            seen.push(Rc::as_ptr(&exc));
            let cause = exc.cause.borrow().clone();
            next = cause.or_else(|| exc.context.borrow().clone().filter(|_| !exc.suppress_context.get()));
        }
        true
    }

    pub fn attr(&self, name: &str) -> Option<Value> {
        self.attrs.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone())
    }

    /// `add_note(text)`. Returns whether the notes are still a list.
    pub fn add_note(&self, text: Value) -> bool {
        let mut dict = self.dict.borrow_mut();
        match dict.iter().find(|(name, _)| **name == *NOTES).map(|(_, notes)| notes) {
            Some(Value::List(notes)) => notes.borrow_mut().push(text),
            Some(_) => return false,
            None => dict.push((NOTES.into(), Value::list(vec![text]))),
        }
        true
    }

    /// The lines that a traceback shows for the notes; `None` if they are not strings in a list.
    pub fn notes(&self) -> Option<String> {
        let dict = self.dict.borrow();
        let Some((_, notes)) = dict.iter().find(|(name, _)| **name == *NOTES) else { return Some(String::new()) };
        let Value::List(notes) = notes else { return None };
        let line = |note: &Value| if let Value::Str(note) = note { Some(format!("{note}\n")) } else { None };
        notes.borrow().iter().map(line).collect()
    }

    /// What the repr of an `ImportError` shows after its arguments.
    pub fn push_keywords(&self, out: &mut String) {
        if !self.kind.is_subclass(ExcKind::ImportError) {
            return;
        }
        for name in ["name", "path"] {
            if let Some(value) = self.attr(name).filter(|value| !matches!(value, Value::None)) {
                let comma = if out.ends_with('(') { "" } else { ", " };
                let _ = write!(out, "{comma}{name}={}", value.repr_string());
            }
        }
    }

    /// str(exception) following `BaseException`.__str__ and `KeyError`.__str__.
    pub fn text(&self) -> String {
        if let Some(message) = &self.message {
            return message.to_string();
        }
        match self.args.borrow().as_slice() {
            [] => String::new(),
            [single] if self.kind == ExcKind::KeyError => single.repr_string(),
            [single] => single.str_string(),
            many => Value::Tuple(Shared::from(many.to_vec())).repr_string(),
        }
    }
}

// ------------------------------------------------------------------ helpers

impl Value {
    /// Use for newly computed floats. Copying a value instead preserves NaN identity.
    pub fn new_float(value: f64) -> Self {
        Self::Float(if value.is_nan() { fresh_nan(value) } else { value })
    }

    pub fn str(text: &str) -> Self {
        Self::Str(if text.len() == 1 { character(text) } else { Text::from(text) })
    }

    pub fn string(text: String) -> Self {
        if text.len() == 1 { Self::str(&text) } else { Self::Str(Text::from(text)) }
    }

    pub fn bytes(bytes: Vec<u8>) -> Self {
        Self::Bytes(Shared::from(bytes))
    }

    pub fn list(items: Vec<Self>) -> Self {
        Self::List(Rc::new(RefCell::new(items.into())))
    }

    pub fn tuple(items: Vec<Self>) -> Self {
        Self::Tuple(Shared::from(items))
    }

    /// The tuple of these items, in one allocation when it is a pair.
    pub fn short_tuple(items: &mut super::interp::Items) -> Self {
        match (items.len(), items.pop(), items.pop()) {
            (2, Some(second), Some(first)) => Self::pair(first, second),
            (_, last, before) => Self::Tuple(items.drain(..).chain(before).chain(last).collect()),
        }
    }

    /// A pair, in one allocation.
    pub fn pair(first: Self, second: Self) -> Self {
        Self::Tuple(Shared::from([first, second]))
    }

    pub fn dict(map: Map) -> Self {
        Self::Dict(Rc::new(RefCell::new(Dict { map, kind: DictKind::Plain })))
    }

    pub fn set(set: KeySet) -> Self {
        Self::Set(Rc::new(RefCell::new(set)))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::None => "NoneType",
            Self::Ellipsis => "ellipsis",
            Self::Bool(_) => "bool",
            Self::Int(_) | Self::BigInt(_) => "int",
            Self::Float(_) => "float",
            Self::Str(_) => "str",
            Self::Bytes(_) => "bytes",
            Self::List(_) => "list",
            Self::Tuple(items) => items.class().map_or("tuple", |class| class.type_name),
            Self::Dict(d) => match d.borrow().kind {
                DictKind::Plain => "dict",
                DictKind::Default(_) => "collections.defaultdict",
                DictKind::Counter => "Counter",
                DictKind::Ordered => "collections.OrderedDict",
            },
            Self::Set(_) => "set",
            Self::FrozenSet(_) => "frozenset",
            Self::Range(_) => "range",
            Self::Func(_) => "function",
            Self::Builtin(name) => super::modules::type_of_builtin(name),
            Self::Method(method) => super::modules::type_of_method(&method.0, &method.1),
            Self::Bound(_) => "method",
            Self::Module(_) => "module",
            Self::Class(class) if matches!(class.layout, Layout::Enum(_)) => "EnumType",
            Self::Type(_) | Self::ExcType(_) | Self::Class(_) => "type",
            Self::Exc(e) => e.short_name(),
            // One that cannot be borrowed is running.
            Self::Iter(iter) => iter.try_borrow().map_or("generator", |iter| iter.type_name()),
            Self::Instance(i) => i.class.type_name,
            Self::Obj(o) => o.type_name(),
            Self::Cell(_) | Self::Undef => "<internal>",
        }
    }

    /// `type(x).__name__`.
    pub fn short_type_name(&self) -> &'static str {
        let name = self.type_name();
        name.rsplit('.').next().unwrap_or(name)
    }

    /// The type's name with its module, for the messages that say it of classes written in Python.
    pub fn full_type_name(&self) -> &'static str {
        match self.type_name() {
            "Counter" => "collections.Counter",
            "PosixPath" => "pathlib.PosixPath",
            "CompletedProcess" => "subprocess.CompletedProcess",
            "DictReader" => "csv.DictReader",
            "DictWriter" => "csv.DictWriter",
            "Random" => "random.Random",
            "TemporaryDirectory" => "tempfile.TemporaryDirectory",
            "Field" => "dataclasses.Field",
            name => name,
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Self::None => false,
            Self::Bool(b) => *b,
            Self::Int(i) => *i != 0,
            Self::Float(f) => *f != 0.0,
            Self::Str(s) => !s.is_empty(),
            Self::Bytes(b) => !b.is_empty(),
            Self::List(l) => !l.borrow().is_empty(),
            Self::Tuple(t) => !t.is_empty(),
            Self::Dict(d) => !d.borrow().map.is_empty(),
            Self::Set(s) => !s.borrow().is_empty(),
            Self::FrozenSet(s) => !s.is_empty(),
            Self::Range(r) => range_nonempty(r.0, r.1, r.2),
            Self::Obj(o) => o.truthy(),
            _ => true,
        }
    }

    pub fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) | (Self::Ellipsis, Self::Ellipsis) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            // Small ints are cached by CPython; larger ones are identity-ambiguous.
            (Self::Int(a), Self::Int(b)) => a == b && (-5..=256).contains(a),
            (Self::BigInt(a), Self::BigInt(b)) => Rc::ptr_eq(a, b),
            (Self::Float(a), Self::Float(b)) => a.is_nan() && a.to_bits() == b.to_bits(),
            (Self::Str(a), Self::Str(b)) => Text::ptr_eq(a, b) || (a.is_empty() && b.is_empty()),
            (Self::List(a), Self::List(b)) => Rc::ptr_eq(a, b),
            (Self::Dict(a), Self::Dict(b)) => Rc::ptr_eq(a, b),
            (Self::Set(a), Self::Set(b)) => Rc::ptr_eq(a, b),
            (Self::Tuple(a), Self::Tuple(b)) => {
                Shared::ptr_eq(a, b) || (a.is_empty() && b.is_empty() && a.class().is_none() && b.class().is_none())
            }
            (Self::Func(a), Self::Func(b)) => Rc::ptr_eq(a, b),
            (Self::FrozenSet(a), Self::FrozenSet(b)) => Rc::ptr_eq(a, b),
            (Self::Range(a), Self::Range(b)) => Rc::ptr_eq(a, b),
            (Self::Method(a), Self::Method(b)) => Rc::ptr_eq(a, b),
            (Self::Bound(a), Self::Bound(b)) => Rc::ptr_eq(a, b),
            (Self::Type(a), Self::Type(b)) => a == b,
            (Self::ExcType(a), Self::ExcType(b)) => a == b,
            (Self::Module(a), Self::Module(b)) | (Self::Builtin(a), Self::Builtin(b)) => a == b,
            (Self::Exc(a), Self::Exc(b)) => Rc::ptr_eq(a, b),
            (Self::Obj(a), Self::Obj(b)) => super::objects::same(a, b),
            (Self::Iter(a), Self::Iter(b)) => Rc::ptr_eq(a, b),
            (Self::Class(a), Self::Class(b)) => Rc::ptr_eq(a, b),
            (Self::Instance(a), Self::Instance(b)) => Rc::ptr_eq(a, b),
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
            Self::Str(s) => s.to_string(),
            Self::Exc(e) => e.text(),
            Self::Obj(o) => o.str_string().unwrap_or_else(|| self.repr_string()),
            _ => self.repr_string(),
        }
    }

    pub fn repr_into(&self, out: &mut String, depth: usize) {
        if depth > 200 {
            out.push_str("...");
            return;
        }
        match self {
            Self::None => out.push_str("None"),
            Self::Ellipsis => out.push_str("Ellipsis"),
            Self::Bool(b) => out.push_str(if *b { "True" } else { "False" }),
            Self::Int(i) => out.push_str(itoa::Buffer::new().format(*i)),
            Self::BigInt(i) => out.push_str(&i.to_str_radix(10)),
            Self::Float(f) => float_repr(*f, out),
            Self::Str(s) => str_repr(s, out),
            Self::Bytes(b) => bytes_repr(b, out),
            Self::List(items) => {
                out.push('[');
                repr_items(&items.borrow(), out, depth);
                out.push(']');
            }
            Self::Tuple(items) if let Some((name, fields)) = items.labels() => {
                out.push_str(name);
                out.push('(');
                for (index, (field, item)) in fields.names.iter().zip(items.iter()).enumerate() {
                    repr_separator(index, out);
                    out.push_str(field);
                    out.push('=');
                    item.repr_into(out, depth.saturating_add(1));
                }
                out.push(')');
            }
            Self::Tuple(items) => {
                out.push('(');
                repr_items(items, out, depth);
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            Self::Dict(dict) => dict.borrow().repr_into(out, depth),
            Self::Set(s) => set_repr(&s.borrow(), out, depth, false),
            Self::FrozenSet(s) => set_repr(s, out, depth, true),
            Self::Range(r) => {
                if r.2 == 1 {
                    let _ = write!(out, "range({}, {})", r.0, r.1);
                } else {
                    let _ = write!(out, "range({}, {}, {})", r.0, r.1, r.2);
                }
            }
            Self::Func(f) => {
                let _ = write!(out, "<function {} at 0x7f0000000000>", f.def.name);
            }
            Self::Builtin(name) if super::numpy::is_class(name) => {
                let _ = write!(out, "<class '{name}'>");
            }
            Self::Builtin(name) => {
                let _ = write!(out, "<built-in function {name}>");
            }
            Self::Method(m) => {
                let _ = write!(out, "<built-in method {} of {} object>", m.1, m.0.type_name());
            }
            Self::Module(name) => {
                let _ = write!(out, "<module '{name}'>");
            }
            Self::Type(t) => {
                let _ = write!(out, "<class '{}'>", t.name());
            }
            Self::ExcType(kind) => {
                let _ = write!(out, "<class '{}'>", kind.name());
            }
            Self::Exc(exc) => {
                out.push_str(exc.short_name());
                out.push('(');
                repr_items(&exc.args.borrow(), out, depth);
                exc.push_keywords(out);
                out.push(')');
            }
            Self::Iter(_) => out.push_str("<iterator object>"),
            Self::Obj(o) => o.repr_into(out, depth),
            Self::Class(c) => {
                let _ = match &c.qualname {
                    Some(q) if c.module == "builtins" => write!(out, "<class '{q}'>"),
                    Some(q) => write!(out, "<class '{}.{q}'>", c.module),
                    None => write!(out, "<class '{}'>", c.name),
                };
            }
            Self::Instance(i) => {
                let _ = write!(out, "<{} object>", i.class.name);
            }
            Self::Bound(_) => out.push_str("<bound method>"),
            Self::Cell(c) => c.borrow().repr_into(out, depth),
            Self::Undef => out.push_str("<unbound>"),
        }
    }
}

fn repr_items(items: &[Value], out: &mut String, depth: usize) {
    let depth = depth.saturating_add(1);
    for (index, item) in items.iter().enumerate() {
        repr_separator(index, out);
        item.repr_into(out, depth);
    }
}

pub(super) fn repr_separator(index: usize, out: &mut String) {
    if index != 0 {
        out.push_str(", ");
    }
}

impl Dict {
    fn repr_into(&self, out: &mut String, depth: usize) {
        let depth = depth.saturating_add(1);
        let mut sorted = Vec::new();
        match &self.kind {
            DictKind::Plain => {}
            DictKind::Default(factory) => {
                out.push_str("defaultdict(");
                match factory {
                    Value::None => out.push_str("None"),
                    Value::Type(kind) => {
                        let _ = write!(out, "<class '{}'>", kind.name());
                    }
                    other => other.repr_into(out, depth),
                }
                out.push_str(", ");
            }
            DictKind::Counter | DictKind::Ordered => {
                if matches!(self.kind, DictKind::Counter) {
                    out.push_str("Counter(");
                    sorted = self.ranked();
                } else {
                    out.push_str("OrderedDict(");
                }
                if self.map.is_empty() {
                    out.push(')');
                    return;
                }
            }
        }
        out.push('{');
        if matches!(self.kind, DictKind::Counter) {
            Self::repr_entries(sorted.into_iter(), out, depth);
        } else {
            Self::repr_entries(self.map.iter(), out, depth);
        }
        out.push('}');
        if !matches!(self.kind, DictKind::Plain) {
            out.push(')');
        }
    }

    /// The entries of a counter as it shows: by descending count, and stably so.
    pub fn ranked(&self) -> Vec<(&Key, &Value)> {
        by_count(&self.map, usize::MAX).unwrap_or_else(|| {
            if !never_sorts(self.map.values()) {
                mark_unreproducible("counter display order");
            }
            self.map.iter().collect()
        })
    }

    fn repr_entries<'a>(entries: impl Iterator<Item = (&'a Key, &'a Value)>, out: &mut String, depth: usize) {
        for (index, (key, value)) in entries.enumerate() {
            repr_separator(index, out);
            key.0.repr_into(out, depth);
            out.push_str(": ");
            value.repr_into(out, depth);
        }
    }
}

/// The first `limit` entries of a counter by descending count, as `most_common` has them, if the
/// counts are numbers, strings, or tuples or lists of those, that compare.
pub(super) fn by_count(map: &Map, limit: usize) -> Option<Vec<(&Key, &Value)>> {
    let entries: Vec<_> = map.iter().collect();
    let count = |(at, (_, value)): (usize, &(&Key, &Value))| match value {
        Value::Int(count) => Some((std::cmp::Reverse(*count), at)),
        _ => None,
    };
    // Whole numbers, with the position to tell equal ones apart, need no stable sort.
    if let Some(mut counts) = entries.iter().enumerate().map(count).collect::<Option<Vec<_>>>() {
        if let Some(last) = limit.checked_sub(1).filter(|last| *last < counts.len()) {
            counts.select_nth_unstable(last);
        }
        counts.truncate(limit);
        counts.sort_unstable();
        return Some(counts.into_iter().filter_map(|(_, at)| entries.get(at).copied()).collect());
    }
    // Descending, and stable as `sorted(..., reverse=True)` is.
    let mut sorted = merge_sort(entries, &|(_, a): &(&Key, &Value), (_, b): &(&Key, &Value)| plain_order(b, a))?;
    sorted.truncate(limit);
    Some(sorted)
}

/// Whether sorting these values certainly fails: some are of kinds that do not compare, and any
/// sort comes to compare two of different kinds. Then `CPython` shows a counter as it is.
fn never_sorts<'a>(values: impl Iterator<Item = &'a Value>) -> bool {
    let kinds: Option<Vec<u8>> = values
        .map(|value| match value {
            Value::None => Some(0),
            Value::Str(_) => Some(1),
            Value::Int(_) | Value::Bool(_) | Value::BigInt(_) | Value::Float(_) => Some(2),
            Value::Tuple(items) if items.class().is_none() => Some(3),
            Value::List(_) => Some(4),
            _ => None,
        })
        .collect();
    kinds.is_some_and(|kinds| kinds.first().is_some_and(|first| *first == 0 || kinds.iter().any(|kind| kind != first)))
}

/// Sorts stably by an order that may not hold between some items; then there is no answer.
fn merge_sort<T: Copy>(items: Vec<T>, order: &impl Fn(&T, &T) -> Option<std::cmp::Ordering>) -> Option<Vec<T>> {
    if items.len() < 2 {
        return Some(items);
    }
    let mut left = items;
    let right = left.split_off(left.len() / 2);
    let (left, right) = (merge_sort(left, order)?, merge_sort(right, order)?);
    let mut out = Vec::with_capacity(left.len().saturating_add(right.len()));
    let (mut a, mut b) = (left.into_iter().peekable(), right.into_iter().peekable());
    while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
        let next = if order(y, x)?.is_lt() { b.next() } else { a.next() };
        out.extend(next);
    }
    out.extend(a.chain(b));
    Some(out)
}

/// How numbers, strings, and tuples and lists of those compare, if they do.
pub(super) fn plain_order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    let items = |a: &[Value], b: &[Value]| {
        let differ = a.iter().zip(b).find(|(a, b)| !same_or_eq(a, b));
        differ.map_or_else(|| Some(a.len().cmp(&b.len())), |(a, b)| plain_order(a, b))
    };
    match (a, b) {
        (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
        (Value::Tuple(a), Value::Tuple(b)) => items(a, b),
        (Value::List(a), Value::List(b)) => items(&a.borrow(), &b.borrow()),
        _ => number_order(a, b),
    }
}

/// How two numbers compare, if they do.
fn number_order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        (Value::Bool(a), _) => number_order(&Value::Int(i64::from(*a)), b),
        (_, Value::Bool(b)) => number_order(a, &Value::Int(i64::from(*b))),
        (Value::Int(a), _) => super::bigint::compare(&num_bigint::BigInt::from(*a), b),
        (Value::BigInt(a), _) => super::bigint::compare(a, b),
        (Value::Float(_), _) => number_order(b, a).map(std::cmp::Ordering::reverse),
        _ => None,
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
    repr_items(&set_order(set), out, depth);
    out.push('}');
    if frozen {
        out.push(')');
    }
}

thread_local! {
    /// Why some result computed so far may differ from `CPython`'s: a set displayed in an order
    /// `CPython` might not produce, or an exhausted NaN identity space. Output
    /// and side effects check it, so such a run hands off to `CPython` instead of printing a
    /// wrong answer.
    static UNREPRODUCIBLE: Cell<Option<&'static str>> = const { Cell::new(None) };
    // Values never cross threads. The two module singletons math.nan and JSON's NaN
    // use quiet-NaN payloads 0 and 1 respectively.
    static NEXT_NAN: Cell<u64> = const { Cell::new(2) };
    /// Whether `PYTHONHASHSEED` pins string hashes, which makes `CPython`'s string set order fixed.
    static SEEDED: bool = std::env::var_os("PYTHONHASHSEED").is_some_and(|v| v != "random");
}

/// Why a result computed so far may differ from `CPython`'s, if it may.
pub fn unreproducible() -> Option<&'static str> {
    UNREPRODUCIBLE.with(Cell::get)
}

pub fn mark_unreproducible(reason: &'static str) {
    UNREPRODUCIBLE.with(|flag| flag.set(Some(reason)));
}

/// NaN compares unequal even to itself, but container lookups test identity first.
/// Use the 51 quiet-NaN payload bits to distinguish allocations. Preserve the sign
/// for copysign and never depend on an FPU preserving payloads through arithmetic.
#[cold]
pub(super) fn fresh_nan(value: f64) -> f64 {
    let id = NEXT_NAN.with(|next| next.replace(next.get().saturating_add(1)));
    if id >= 1 << 51 {
        mark_unreproducible("NaN identity space exhausted");
        return value;
    }
    f64::from_bits(f64::NAN.copysign(value).to_bits() | id)
}

/// `a is b or a == b`, the equality `CPython` containers use for elements and keys.
pub fn same_or_eq(a: &Value, b: &Value) -> bool {
    a.is(b) || py_eq(a, b)
}

/// Iteration order for a set, or `None` when `CPython`'s order is deterministic but not
/// reproducible here, or when nothing can tell what it would be.
pub fn set_order_checked(set: &KeySet) -> Option<Vec<Value>> {
    set_is_ordered(set).then(|| set.iter().map(|key| key.0.clone()).collect())
}

pub fn set_is_ordered(set: &KeySet) -> bool {
    set.ordered(SEEDED.with(|seeded| *seeded))
}

fn set_order(set: &KeySet) -> Vec<Value> {
    set_order_checked(set).unwrap_or_else(|| {
        mark_unreproducible("set display order");
        set.iter().map(|k| k.0.clone()).collect()
    })
}

pub const fn range_nonempty(start: i64, stop: i64, stride: i64) -> bool {
    (stride > 0 && start < stop) || (stride < 0 && start > stop)
}

pub fn range_len(start: i64, stop: i64, stride: i64) -> i128 {
    if !range_nonempty(start, stop, stride) {
        return 0;
    }
    let steps = start.abs_diff(stop).saturating_sub(1).checked_div(stride.unsigned_abs()).unwrap_or_default();
    i128::from(steps.saturating_add(1))
}

pub fn range_value(start: i64, stride: i64, index: i128) -> i128 {
    // Python's i64 endpoints and strides bound any valid range offset to i128.
    i128::from(start).wrapping_add(index.wrapping_mul(i128::from(stride)))
}

pub const fn range_contains(start: i64, stop: i64, stride: i64, item: i64) -> bool {
    let inside = if stride > 0 { start <= item && item < stop } else { stop < item && item <= start };
    inside && item.abs_diff(start).is_multiple_of(stride.unsigned_abs())
}

pub fn float_repr(f: f64, out: &mut String) {
    write_float(f, |text| out.push_str(text));
}

pub(super) fn write_float(f: f64, mut push: impl FnMut(&str)) {
    if f.is_nan() {
        push("nan");
        return;
    }
    if f.is_infinite() {
        push(if f.is_sign_negative() { "-inf" } else { "inf" });
        return;
    }
    let mut buffer = ryu::Buffer::new();
    let text = buffer.format_finite(f);
    if let Some((mantissa, exponent)) = text.split_once('e') {
        push(mantissa);
        push("e");
        let digits = exponent.strip_prefix('-').unwrap_or(exponent);
        push(if digits.len() == exponent.len() { "+" } else { "-" });
        if digits.len() == 1 {
            push("0");
        }
        push(digits);
    } else {
        // Ryū uses fixed notation at exponent -5, where Python uses scientific notation.
        let unsigned = text.strip_prefix('-').unwrap_or(text);
        if let Some((first, rest)) = unsigned.strip_prefix("0.0000").and_then(|s| s.split_at_checked(1)) {
            if f.is_sign_negative() {
                push("-");
            }
            push(first);
            if !rest.is_empty() {
                push(".");
                push(rest);
            }
            push("e-05");
        } else {
            push(text);
        }
    }
}

pub fn str_repr(text: &str, out: &mut String) {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    quoted_repr(text.chars(), quote, super::printable::is_printable, out);
}

pub fn bytes_repr(bytes: &[u8], out: &mut String) {
    let quote = if bytes.contains(&b'\'') && !bytes.contains(&b'"') { '"' } else { '\'' };
    out.push('b');
    quoted_repr(bytes.iter().copied().map(char::from), quote, |c| (' '..='~').contains(&c), out);
}

fn quoted_repr(chars: impl Iterator<Item = char>, quote: char, printable: impl Fn(char) -> bool, out: &mut String) {
    out.push(quote);
    for ch in chars {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if printable(c) => out.push(c),
            c => {
                let code = u32::from(c);
                let _ = match code {
                    0..=0xff => write!(out, "\\x{code:02x}"),
                    0x100..=0xffff => write!(out, "\\u{code:04x}"),
                    _ => write!(out, "\\U{code:08x}"),
                };
            }
        }
    }
    out.push(quote);
}

pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::None, Value::None) | (Value::Ellipsis, Value::Ellipsis) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::BigInt(x), Value::BigInt(y)) => x == y,
        (Value::BigInt(x), Value::Float(y)) | (Value::Float(y), Value::BigInt(x)) => {
            super::bigint::compare_float(x, *y) == Some(Ordering::Equal)
        }
        (Value::Float(x), Value::Float(y)) => x.partial_cmp(y) == Some(Ordering::Equal),
        (Value::Bool(x), Value::Int(y)) | (Value::Int(y), Value::Bool(x)) => i64::from(*x) == *y,
        (Value::Int(x), Value::Float(y)) | (Value::Float(y), Value::Int(x)) => int_float_eq(*x, *y),
        (Value::Bool(x), Value::Float(y)) | (Value::Float(y), Value::Bool(x)) => int_float_eq(i64::from(*x), *y),
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Bytes(x), Value::Bytes(y)) => x == y,
        (Value::Obj(_), Value::Bytes(y)) | (Value::Bytes(y), Value::Obj(_)) => {
            super::bytearray::of(a).or_else(|| super::bytearray::of(b)).is_some_and(|x| **x.borrow() == **y)
        }
        (Value::List(x), Value::List(y)) => Rc::ptr_eq(x, y) || seq_eq(&x.borrow(), &y.borrow()),
        // Tuples of other lengths are compared as far as both go, which an `__eq__` may notice.
        (Value::Tuple(x), Value::Tuple(y)) => x.iter().zip(&**y).all(|(a, b)| same_or_eq(a, b)) && x.len() == y.len(),
        (Value::Dict(x), Value::Dict(y)) => {
            if Rc::ptr_eq(x, y) {
                return true;
            }
            let (x, y) = (x.borrow(), y.borrow());
            if matches!((&x.kind, &y.kind), (DictKind::Counter, DictKind::Counter)) {
                // Counter equality treats a missing key as a zero count.
                let zero = Value::Int(0);
                let count = |map: &Map, k: &Key| map.get(k).cloned().unwrap_or_else(|| zero.clone());
                return x.map.iter().all(|(k, v)| same_or_eq(v, &count(&y.map, k)))
                    && y.map.iter().all(|(k, v)| same_or_eq(&count(&x.map, k), v));
            }
            x.map.len() == y.map.len() && x.map.iter().all(|(k, v)| y.map.get(k).is_some_and(|w| same_or_eq(v, w)))
        }
        (Value::Set(x), Value::Set(y)) => set_eq(&x.borrow(), &y.borrow()),
        (Value::FrozenSet(x), Value::FrozenSet(y)) => set_eq(x, y),
        (Value::Obj(x), y) | (y, Value::Obj(x)) if let Some(dict) = super::proxy::behind(x) => py_eq(dict, y),
        (Value::Obj(x), y) | (y, Value::Obj(x)) if let Some(equal) = super::numpy::equal(x, y) => equal,
        (Value::Set(x), Value::FrozenSet(y)) | (Value::FrozenSet(y), Value::Set(x)) => set_eq(&x.borrow(), y),
        (Value::Range(x), Value::Range(y)) => {
            let (lx, ly) = (range_len(x.0, x.1, x.2), range_len(y.0, y.1, y.2));
            lx == ly && (lx == 0 || (x.0 == y.0 && (lx == 1 || x.2 == y.2)))
        }
        (Value::Obj(x), Value::Obj(y)) => super::objects::obj_eq(x, y),
        (Value::Obj(x), Value::Set(y)) | (Value::Set(y), Value::Obj(x)) => super::objects::view_eq_set(x, &y.borrow()),
        (Value::Obj(x), Value::FrozenSet(y)) | (Value::FrozenSet(y), Value::Obj(x)) => {
            super::objects::view_eq_set(x, y)
        }
        // Functions of one object, which `CPython` compares by identity.
        (Value::Method(x), Value::Method(y)) => x.1 == y.1 && x.0.is(&y.0),
        (Value::Bound(x), Value::Bound(y)) => x.0.is(&y.0) && x.1.is(&y.1),
        (Value::Instance(_), _) | (_, Value::Instance(_)) if let Some((a, b)) = super::enums::plain_pair(a, b) => {
            py_eq(&a, &b)
        }
        (Value::Instance(_), _) | (_, Value::Instance(_)) => {
            let alike = matches!((a, b), (Value::Instance(a), Value::Instance(b)) if Rc::ptr_eq(&a.class, &b.class));
            if defines_eq(a) || !alike && defines_eq(b) {
                super::interp::note_user_eq();
            }
            a.is(b)
        }
        _ => a.is(b),
    }
}

fn defines_eq(v: &Value) -> bool {
    match v {
        Value::Instance(i) => {
            i.class.has_special("__eq__") || i.class.dataclass_info().is_some_and(|d| d.generates(DataclassMethod::Eq))
        }
        _ => false,
    }
}

fn set_eq(x: &KeySet, y: &KeySet) -> bool {
    x.len() == y.len() && x.iter().all(|k| y.contains(k))
}

fn int_float_eq(i: i64, f: f64) -> bool {
    f.fract().partial_cmp(&0.0) == Some(Ordering::Equal) && f.to_i64() == Some(i)
}

/// The one copy of an ASCII character, as in `CPython`.
fn character(text: &str) -> Text {
    thread_local!(static ASCII: RefCell<[Option<Text>; 128]> = const { RefCell::new([const { None }; 128]) });
    ASCII.with_borrow_mut(|known| {
        let place = text.bytes().next().and_then(|byte| known.get_mut(usize::from(byte)));
        place.map_or_else(|| Text::from(text), |place| place.get_or_insert_with(|| Text::from(text)).clone())
    })
}

fn seq_eq(x: &[Value], y: &[Value]) -> bool {
    x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_or_eq(a, b))
}

/// A hashable value used as a dict key or set element.
#[derive(Clone, Debug)]
pub struct Key(pub Value);

impl Key {
    /// Wrap a value, rejecting unhashable types.
    pub fn new(value: Value) -> Result<Self, &'static str> {
        if is_hashable(&value) { Ok(Self(value)) } else { Err(value.type_name()) }
    }
}

pub fn is_hashable(value: &Value) -> bool {
    match value {
        Value::List(_) | Value::Dict(_) | Value::Set(_) | Value::Iter(_) | Value::Cell(_) | Value::Undef => false,
        Value::Tuple(items) => items.iter().all(is_hashable),
        Value::Obj(o) => o.hashable(),
        Value::Instance(object) => !matches!(super::keys::hashing(&object.class), super::keys::Hashing::Never),
        _ => true,
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        KeyRef(&self.0).equivalent(other)
    }
}

impl Eq for Key {}

pub struct KeyRef<'a>(pub &'a Value);

impl Equivalent<Key> for KeyRef<'_> {
    #[inline]
    fn equivalent(&self, key: &Key) -> bool {
        match (self.0, &key.0) {
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (value, other) => super::keys::same(value, other),
        }
    }
}

/// A string as a key.
pub(super) struct TextKey<'a>(pub &'a Text);

impl Equivalent<Key> for TextKey<'_> {
    #[inline]
    fn equivalent(&self, key: &Key) -> bool {
        match &key.0 {
            Value::Str(other) => self.0 == other,
            Value::Int(_) => false,
            other => super::keys::same(&Value::Str(self.0.clone()), other),
        }
    }
}

/// The tuple of these items as a key.
pub(super) struct TupleKey<'a>(pub &'a [Value]);

impl Equivalent<Key> for TupleKey<'_> {
    fn equivalent(&self, key: &Key) -> bool {
        match &key.0 {
            Value::Tuple(items) => super::keys::same_items(self.0, items),
            Value::Instance(_) => super::keys::same(&Value::tuple(self.0.to_vec()), &key.0),
            _ => false,
        }
    }
}

/// An integer as a key.
pub(super) struct IntKey(pub i64);

impl Equivalent<Key> for IntKey {
    #[inline]
    fn equivalent(&self, key: &Key) -> bool {
        match &key.0 {
            Value::Int(other) => self.0 == *other,
            Value::Str(_) => false,
            other => super::keys::same(&Value::Int(self.0), other),
        }
    }
}

pub(super) struct StrKey<'a>(pub &'a str);

impl Equivalent<Key> for StrKey<'_> {
    fn equivalent(&self, key: &Key) -> bool {
        match &key.0 {
            Value::Str(text) => self.0 == &**text,
            Value::Instance(inst) => matches!(super::enums::plain_of(inst), Some(Value::Str(text)) if self.0 == &*text),
            _ => false,
        }
    }
}
