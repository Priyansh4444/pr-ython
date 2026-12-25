//! Library objects: paths, files, regular expressions, subprocess results and similar.

use super::ast::BinOp;
use super::interp::{Interp, R};
use super::shared::Text;
use super::value::{
    DataclassField, Dict, DictKind, Generated, Key, KeySet, Value, mark_unreproducible, repr_separator, same_or_eq,
    str_repr,
};
use std::cell::RefCell;
use std::fmt::Write;
use std::hash::{Hash, Hasher};
use std::process::Child;
use std::rc::Rc;

#[derive(Debug)]
pub enum Obj {
    Path(Text),
    File(Box<RefCell<FileObj>>),
    /// `zipfile.ZipFile` and `ZipInfo`.
    Archive(Box<super::archive::Archive>),
    Member(Box<super::archive::Member>),
    Pattern(Rc<Pattern>),
    Match(MatchObj),
    Completed(Completed),
    DictView(ViewKind, Rc<RefCell<Dict>>),
    Stream(u8),
    Hash(Box<RefCell<HashState>>),
    Partial(Value, Vec<Value>, Vec<(Text, Value)>),
    ItemGetter(Vec<Value>),
    AttrGetter(Text),
    Namespace(RefCell<Vec<(Text, Value)>>),
    StaticMethod(Value),
    ClassMethod(Value),
    /// What a class based on a named tuple has under the name of an item, with the item's index.
    Field(usize),
    /// What `Enum` has for `name` and `value`, with the attribute of a member that they read.
    EnumField(Text),
    /// getter, setter
    Property(Value, Option<Value>),
    /// owner class, receiver
    Super(Rc<super::value::ClassObj>, Value),
    /// `functools.cached_property`: a function whose result becomes an attribute of the object.
    CachedProperty(Value),
    /// functools.cache / `lru_cache` wrapper
    Cached(Value, Box<RefCell<super::classes::Memo>>, Option<usize>),
    FieldSpec(DataclassField),
    /// dataclass(init, repr, eq, order) waiting for its class
    DataclassDecorator(Generated, bool),
    /// functools.wraps(wrapped) waiting for the wrapper
    Wraps(Value),
    CsvReader(RefCell<super::csv::Reader>),
    CsvWriter(super::csv::Writer),
    DictReader(Box<RefCell<super::csv::DictReader>>),
    DictWriter(super::csv::DictWriter),
    Random(RefCell<Box<super::random::Mt>>),
    TempDir(super::tempfile::TempDir),
    CatchWarnings(Box<super::warnings::Catch>),
    /// A logger, handler or formatter of `logging`.
    Logging(Box<super::logging::Object>),
    /// What `contextlib` makes.
    Context(Box<super::contextlib::Manager>),
    /// `warnings.WarningMessage`
    Caught(Box<super::warnings::Caught>),
    Deque(RefCell<super::deque::Deque>),
    ByteArray(super::bytearray::Buffer),
    /// The objects of `datetime` and `time`.
    Time(super::datetime::Time),
    /// `Path.parents`, as a tuple.
    Parents(Value),
    /// An `os.DirEntry`.
    Entry(Box<super::fs::Entry>),
    /// An object of an extension module.
    Extension(Box<dyn super::extension::Extension>),
}

/// Programs make many matches, dates and paths, each as large as the largest object.
const _: () = assert!(size_of::<Obj>() <= 80, "larger variants belong in a box");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewKind {
    Keys,
    Values,
    Items,
}

/// Where lines of a file end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnd {
    /// At `\n` only: binary files, translated text and `newline='\n'`.
    Newline,
    /// Also at `\r\n` and a lone `\r`: text opened with `newline=''`.
    Any,
}

/// What a file object reads from, or writes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Disk,
    /// An entry of a zip archive.
    Member,
    /// A member of a tar archive.
    Tar,
    Gzip,
    /// `BytesIO` and `StringIO`.
    Memory,
    /// An end of a pipe to a program.
    Pipe,
}

#[derive(Debug)]
pub struct FileObj {
    pub kind: FileKind,
    pub path: Text,
    pub mode: Text,
    pub binary: bool,
    pub line_end: LineEnd,
    pub reading: bool,
    /// Contents read so far in read mode, consumed from `pos`.
    pub data: Vec<u8>,
    pub pos: usize,
    /// The unread rest of a large file opened for reading before any side effect.
    pub rest: Option<Box<super::fs::Unread>>,
    pub writer: Option<std::io::BufWriter<std::fs::File>>,
    /// The open file itself, once the program asked for the number of a file that it reads.
    pub handle: Option<std::fs::File>,
    pub closed: bool,
    /// Why the contents cannot be decompressed, which the first read reports.
    pub fault: Option<Text>,
    pub origin: Origin,
}

/// Where a file object comes from.
#[derive(Debug)]
pub enum Origin {
    /// The path it was opened with.
    Path,
    /// `NamedTemporaryFile`, with what deletes the file once it is closed.
    Temporary(Option<super::tempfile::Removal>),
    /// A file descriptor, which is the name of the file.
    Descriptor(i32),
    /// `os.popen`, with the program that writes to the pipe.
    Program(Child),
}

impl Drop for FileObj {
    fn drop(&mut self) {
        if self.kind == FileKind::Disk && self.reading {
            let buf = std::mem::take(&mut self.data);
            super::fs::recycle_read_buf(buf);
        }
    }
}

impl FileObj {
    /// A file object for contents that are in memory.
    pub fn in_memory(kind: FileKind, path: Text, binary: bool, data: Vec<u8>) -> Value {
        Self::new(kind, path, binary, data).into_value()
    }

    pub fn into_value(self) -> Value {
        Value::Obj(Rc::new(Obj::File(Box::new(RefCell::new(self)))))
    }

    pub fn new(kind: FileKind, path: Text, binary: bool, data: Vec<u8>) -> Self {
        Self {
            kind,
            path,
            mode: Text::from(if binary { "rb" } else { "r" }),
            binary,
            line_end: LineEnd::Newline,
            reading: true,
            data,
            pos: 0,
            rest: None,
            writer: None,
            handle: None,
            closed: false,
            fault: None,
            origin: Origin::Path,
        }
    }
}

pub type Compiled = ((super::re::Classes, Option<bool>), Rc<super::re::Matcher>);

#[derive(Debug)]
pub struct Pattern {
    pub source: Value,
    pub flags: i64,
    /// Whether the pattern may hold a class such as `\w`, which depends on the text.
    pub classes: bool,
    /// Whether it is for bytes. The source and all that it is matched with are then text whose
    /// characters have the numbers of the bytes.
    pub bytes: bool,
    /// The pattern compiled for each kind of text and way of matching it was used with.
    pub matchers: RefCell<Vec<Compiled>>,
    pub group_names: Vec<Option<Text>>,
}

#[derive(Debug)]
pub struct MatchObj {
    pub text: Text,
    /// Byte spans for each group.
    pub groups: Vec<Option<(usize, usize)>>,
    pub pattern: Rc<Pattern>,
    /// Where the search was to start and to end, in characters.
    pub pos: usize,
    pub endpos: Option<usize>,
}

impl Pattern {
    /// Part of a text or of bytes as the program sees it.
    pub fn found(&self, text: &str) -> Value {
        if self.bytes { Value::Bytes(super::re::encoded(text).into()) } else { Value::str(text) }
    }

    /// The source as the program gave it.
    pub fn shown_source(&self) -> Value {
        match &self.source {
            Value::Str(source) if self.bytes => self.found(source),
            source => source.clone(),
        }
    }
}

impl MatchObj {
    pub fn char_pos(&self, byte: usize) -> usize {
        super::strindex::char_index(&self.text, byte)
    }

    pub fn group(&self, index: usize) -> Value {
        self.groups
            .get(index)
            .copied()
            .flatten()
            .and_then(|(start, end)| self.text.get(start..end))
            .map_or(Value::None, |text| self.pattern.found(text))
    }
}

#[derive(Debug)]
pub struct Completed {
    pub args: Value,
    pub returncode: i64,
    pub stdout: Value,
    pub stderr: Value,
}

#[derive(Debug, Clone)]
pub enum HashState {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
}

impl Obj {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Path(_) => "PosixPath",
            Self::File(f) => {
                let file = f.borrow();
                match (file.kind, file.binary) {
                    _ if matches!(file.origin, Origin::Program(_)) => "os._wrap_close",
                    (FileKind::Memory, true) => "_io.BytesIO",
                    (FileKind::Memory, false) => "_io.StringIO",
                    (_, false) => "_io.TextIOWrapper",
                    (FileKind::Pipe, true) if !file.reading => "_io.BufferedWriter",
                    (FileKind::Disk | FileKind::Pipe, true) => "_io.BufferedReader",
                    (FileKind::Member, true) => "ZipExtFile",
                    (FileKind::Tar, true) => "ExFileObject",
                    (FileKind::Gzip, true) => "GzipFile",
                }
            }
            Self::Archive(_) => "ZipFile",
            Self::Member(_) => "ZipInfo",
            Self::Pattern(_) => "re.Pattern",
            Self::Match(_) => "re.Match",
            Self::Completed(_) => "CompletedProcess",
            Self::DictView(kind, dict) => kind.name(&dict.borrow()),
            Self::Stream(_) => "_io.TextIOWrapper",
            Self::Hash(_) => "_hashlib.HASH",
            Self::Partial(..) | Self::Wraps(_) => "functools.partial",
            Self::ItemGetter(_) => "operator.itemgetter",
            Self::AttrGetter(_) => "operator.attrgetter",
            Self::Namespace(_) => "types.SimpleNamespace",
            Self::StaticMethod(_) => "staticmethod",
            Self::ClassMethod(_) => "classmethod",
            Self::Field(_) => "_collections._tuplegetter",
            Self::EnumField(_) => "enum.property",
            Self::Property(..) => "property",
            Self::CachedProperty(_) => "cached_property",
            Self::Super(..) => "super",
            Self::Cached(..) => "functools._lru_cache_wrapper",
            Self::FieldSpec(_) => "Field",
            Self::DataclassDecorator(..) => "function",
            Self::CsvReader(_) => "_csv.reader",
            Self::CsvWriter(_) => "_csv.writer",
            Self::DictReader(_) => "DictReader",
            Self::DictWriter(_) => "DictWriter",
            Self::Random(_) => "Random",
            Self::TempDir(_) => "TemporaryDirectory",
            Self::CatchWarnings(_) => "catch_warnings",
            Self::Context(manager) => manager.type_name(),
            Self::Logging(object) => object.type_name(),
            Self::Caught(_) => "WarningMessage",
            Self::Deque(_) => "collections.deque",
            Self::ByteArray(_) => "bytearray",
            Self::Time(time) => time.type_name(),
            Self::Parents(_) => "_PathParents",
            Self::Entry(_) => "posix.DirEntry",
            Self::Extension(object) => object.type_name(),
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Self::DictView(_, d) => !d.borrow().map.is_empty(),
            Self::Deque(deque) => !deque.borrow().items.is_empty(),
            Self::ByteArray(bytes) => !bytes.borrow().is_empty(),
            Self::Time(time) => time.truthy(),
            Self::Parents(items) => items.truthy(),
            Self::Extension(object) => object.truthy(),
            _ => true,
        }
    }

    pub fn hashable(&self) -> bool {
        match self {
            Self::Path(_) | Self::Pattern(_) | Self::Time(_) | Self::Context(_) | Self::Logging(_) => true,
            Self::Extension(object) => object.hashable(),
            _ => false,
        }
    }

    /// The number that the object is too, as one of Python's own.
    pub fn plain(&self) -> Option<Value> {
        if let Self::Extension(object) = self { object.plain() } else { None }
    }

    /// Whether its `repr` shows more than an address.
    pub fn shows(&self) -> bool {
        matches!(self, Self::Extension(object) if object.show(true).is_some())
    }

    pub fn hash_into<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Pattern(p) => state.write_usize(Rc::as_ptr(p).addr()),
            Self::Path(p) => {
                state.write_u8(11);
                p.hash(state);
            }
            Self::Time(time) => time.hash(state),
            other => state.write_usize(std::ptr::from_ref(other).addr()),
        }
    }

    /// Whether any value this object shows as its content passes `test`.
    pub fn any_content(&self, mut test: impl FnMut(&Value) -> bool) -> bool {
        match self {
            Self::Deque(deque) => deque.borrow().items.iter().any(test),
            Self::DictView(ViewKind::Keys, dict) => dict.borrow().map.keys().any(|key| test(&key.0)),
            Self::DictView(ViewKind::Values, dict) => dict.borrow().map.values().any(test),
            Self::DictView(ViewKind::Items, dict) => {
                dict.borrow().map.iter().any(|(key, value)| test(&key.0) || test(value))
            }
            Self::Namespace(fields) => fields.borrow().iter().any(|(_, value)| test(value)),
            _ => false,
        }
    }

    pub fn str_string(&self) -> Option<String> {
        match self {
            Self::Path(p) => Some(p.to_string()),
            Self::Time(time) => Some(time.text()),
            Self::Caught(caught) => Some(caught.text()),
            Self::Extension(object) => object.show(false),
            _ => None,
        }
    }

    pub fn repr_into(&self, out: &mut String, depth: usize) {
        let depth = depth.saturating_add(1);
        match self {
            Self::Deque(deque) => deque.borrow().repr_into(out, depth),
            Self::ByteArray(bytes) => super::bytearray::repr_into(&bytes.borrow(), out),
            Self::Time(time) => out.push_str(&time.repr()),
            Self::Parents(_) => out.push_str("<PosixPath.parents>"),
            Self::Extension(object) if let Some(text) = object.show(true) => out.push_str(&text),
            Self::Entry(entry) => entry.repr_into(out),
            Self::TempDir(dir) => {
                out.push_str("<TemporaryDirectory ");
                str_repr(&dir.name, out);
                out.push('>');
            }
            Self::Member(member) => member.repr_into(out),
            Self::Logging(object) => object.repr_into(out),
            Self::CatchWarnings(catch) => out.push_str(catch.text()),
            Self::Caught(caught) => {
                let _ = write!(out, "<WarningMessage {}>", caught.text());
            }
            Self::Path(p) => {
                out.push_str("PosixPath(");
                str_repr(p, out);
                out.push(')');
            }
            Self::File(f) => {
                let f = f.borrow();
                out.push_str("<_io.TextIOWrapper name=");
                str_repr(&f.path, out);
                out.push_str(" mode=");
                str_repr(&f.mode, out);
                out.push_str(" encoding='UTF-8'>");
            }
            Self::Pattern(p) => {
                out.push_str("re.compile(");
                p.shown_source().repr_into(out, 0);
                if p.flags & !32 != 0 {
                    let _ = write!(out, ", re.{}", flag_names(p.flags));
                }
                out.push(')');
            }
            Self::Match(m) => {
                let (start, end) = m.groups.first().copied().flatten().unwrap_or((0, 0));
                let _ = write!(out, "<re.Match object; span=({}, {}), match=", m.char_pos(start), m.char_pos(end));
                m.pattern.found(m.text.get(start..end).unwrap_or_default()).repr_into(out, 0);
                out.push('>');
            }
            Self::Completed(c) => {
                out.push_str("CompletedProcess(args=");
                c.args.repr_into(out, 0);
                let _ = write!(out, ", returncode={}", c.returncode);
                for (name, value) in [("stdout", &c.stdout), ("stderr", &c.stderr)] {
                    if !matches!(value, Value::None) {
                        let _ = write!(out, ", {name}=");
                        value.repr_into(out, 0);
                    }
                }
                out.push(')');
            }
            Self::DictView(kind, d) => {
                out.push_str(kind.name(&d.borrow()));
                out.push_str("([");
                for (i, (k, v)) in d.borrow().map.iter().enumerate() {
                    repr_separator(i, out);
                    match kind {
                        ViewKind::Keys => k.0.repr_into(out, depth),
                        ViewKind::Values => v.repr_into(out, depth),
                        ViewKind::Items => {
                            out.push('(');
                            k.0.repr_into(out, depth);
                            out.push_str(", ");
                            v.repr_into(out, depth);
                            out.push(')');
                        }
                    }
                }
                out.push_str("])");
            }
            Self::Stream(fd) => {
                let (name, mode) = match fd {
                    0 => ("stdin", "r"),
                    1 => ("stdout", "w"),
                    _ => ("stderr", "w"),
                };
                let _ = write!(out, "<_io.TextIOWrapper name='<{name}>' mode='{mode}' encoding='utf-8'>");
            }
            Self::Namespace(fields) => {
                out.push_str("namespace(");
                for (i, (k, v)) in fields.borrow().iter().enumerate() {
                    repr_separator(i, out);
                    out.push_str(k);
                    out.push('=');
                    v.repr_into(out, depth);
                }
                out.push(')');
            }
            other => {
                let _ = write!(out, "<{} object>", other.type_name());
            }
        }
    }
}

impl ViewKind {
    /// The name of the type of such a view of `dict`.
    pub const fn name(self, dict: &Dict) -> &'static str {
        match (self, matches!(dict.kind, DictKind::Ordered)) {
            (Self::Keys, false) => "dict_keys",
            (Self::Values, false) => "dict_values",
            (Self::Items, false) => "dict_items",
            (Self::Keys, true) => "odict_keys",
            (Self::Values, true) => "odict_values",
            (Self::Items, true) => "odict_items",
        }
    }
}

fn flag_names(flags: i64) -> String {
    [(2, "IGNORECASE"), (8, "MULTILINE"), (16, "DOTALL"), (64, "VERBOSE"), (256, "ASCII")]
        .into_iter()
        .filter_map(|(bit, name)| (flags & bit != 0).then_some(name))
        .collect::<Vec<_>>()
        .join("|re.")
}

/// Whether this is a view of a dict's keys or items, which takes set operators.
pub fn is_set_view(value: &Value) -> bool {
    matches!(value, Value::Obj(object) if matches!(**object, Obj::DictView(ViewKind::Keys | ViewKind::Items, _)))
}

/// `a | b`, `a & b`, `a - b` or `a ^ b` where one is such a view and the other any iterable.
pub fn view_binop(interp: &mut Interp, op: BinOp, left: &Value, right: &Value) -> R<Value> {
    let keys = |interp: &mut Interp, value: &Value| {
        interp.collect_unordered(value)?.into_iter().map(|item| interp.element(item)).collect::<R<KeySet>>()
    };
    if op == BinOp::BitAnd {
        // Keys of the operand that is not looked up need not be hashable one by one.
        let (view, other) = if is_set_view(left) { (left, right) } else { (right, left) };
        if let Value::Set(set) = other
            && interp.collect_unordered(view)?.len() <= set.borrow().len()
        {
            // Here `set.intersection` looks up the items of the view.
            keys(interp, view)?;
        }
        let mut result = KeySet::default();
        for item in interp.collect_unordered(other)? {
            if interp.contains(view, &item)? {
                result.insert(interp.element(item)?);
            }
        }
        result.disorder();
        return Ok(Value::set(result));
    }
    let (lhs, rhs) = (keys(interp, left)?, keys(interp, right)?);
    let mut result = match op {
        BinOp::BitOr => lhs.union(&rhs),
        BinOp::Sub => lhs.difference(&rhs),
        _ => lhs.symmetric_difference(&rhs),
    };
    result.disorder();
    Ok(Value::set(result))
}

/// Whether two values are one object. Compiled patterns are shared by the regex cache.
pub fn same(a: &Rc<Obj>, b: &Rc<Obj>) -> bool {
    use super::datetime::{Time, same_zone};
    Rc::ptr_eq(a, b)
        || match (&**a, &**b) {
            (Obj::Pattern(a), Obj::Pattern(b)) => Rc::ptr_eq(a, b),
            (Obj::Time(Time::Zone(a)), Obj::Time(Time::Zone(b))) => same_zone(a, b),
            _ => false,
        }
}

/// Whether a set holds the same items as a view of a dict's keys or items.
pub fn view_eq_set(object: &Obj, set: &KeySet) -> bool {
    match object {
        Obj::DictView(ViewKind::Keys, dict) => {
            let dict = dict.borrow();
            dict.map.len() == set.len() && dict.map.keys().all(|key| set.contains(key))
        }
        Obj::DictView(ViewKind::Items, dict) => {
            let dict = dict.borrow();
            dict.map.len() == set.len()
                && dict.map.iter().all(|(key, value)| {
                    let item = Key::new(Value::tuple(vec![key.0.clone(), value.clone()]));
                    if item.is_err() {
                        mark_unreproducible("comparing unhashable items");
                    }
                    item.is_ok_and(|item| set.contains(&item))
                })
        }
        _ => false,
    }
}

pub fn obj_eq(a: &Rc<Obj>, b: &Rc<Obj>) -> bool {
    if same(a, b) {
        return true;
    }
    match (&**a, &**b) {
        (Obj::Path(x), Obj::Path(y)) => x == y,
        (Obj::Extension(x), y) => x.equals(y),
        (Obj::Time(x), Obj::Time(y)) => x == y,
        (Obj::ByteArray(x), Obj::ByteArray(y)) => x == y,
        (Obj::Deque(x), Obj::Deque(y)) => {
            let (x, y) = (&x.borrow().items, &y.borrow().items);
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_or_eq(x, y))
        }
        (Obj::DictView(ViewKind::Keys, x), Obj::DictView(ViewKind::Keys, y)) => {
            let (x, y) = (x.borrow(), y.borrow());
            x.map.len() == y.map.len() && x.map.keys().all(|k| y.map.contains_key(k))
        }
        (Obj::DictView(ViewKind::Items, x), Obj::DictView(ViewKind::Items, y)) => {
            let (x, y) = (x.borrow(), y.borrow());
            x.map.len() == y.map.len() && x.map.iter().all(|(k, v)| y.map.get(k).is_some_and(|w| same_or_eq(v, w)))
        }
        (Obj::Namespace(x), Obj::Namespace(y)) => {
            let (x, y) = (x.borrow(), y.borrow());
            x.len() == y.len() && x.iter().all(|(k, v)| y.iter().any(|(name, w)| name == k && same_or_eq(v, w)))
        }
        _ => false,
    }
}
