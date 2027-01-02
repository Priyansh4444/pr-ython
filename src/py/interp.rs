//! Tree-walking evaluator. Output is buffered until the first external side effect so
//! that any unsupported operation before that point can transparently re-run in `CPython`.

use super::ast::{
    Arg, BinOp, CmpOp, Comp, CompFor, CompKind, ExceptClause, Expr, FPart, FuncDef, Module, Name, ScopeInfo, Stmt,
    StmtKind, UnaryOp, Var,
};
use super::attrs::{AttrName, Quick};
use super::bytearray::bytes_of;
use super::classes::Attr;
use super::cursors::{Backwards, SetCursor, dict_changed};
use super::deque::{Side, deque};
use super::generator::{self, Generator, Resume};
use super::library::Trace;
use super::native::standing::{self, Standing};
use super::objects::{Obj, ViewKind};
use super::shared::{Shared, Text};
use super::sinks::Sink;
use super::value::{
    ClassObj, Dict, DictKind, ExcKind, ExcObj, Function, Key, KeyRef, KeySet, ListItems, Map, Seen, StrKey, TupleKey,
    TypeKind, Value, py_eq, range_contains, range_len, range_value, same_or_eq, set_is_ordered,
};
use num_traits::{AsPrimitive, ToPrimitive};
use smallvec::{SmallVec, smallvec};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::rc::Rc;

mod patterns;

pub enum Ex {
    Py(Rc<ExcObj>),
    Unsupported(String),
}

pub type R<T> = Result<T, Ex>;
type Keywords = Vec<(Text, Value)>;
/// The variables of enclosing functions that a function or comprehension uses. Most use none,
/// and then there is nothing to count references to.
#[derive(Clone, Debug, Default)]
pub struct Closure(Option<Rc<[Rc<RefCell<Value>>]>>);

impl Closure {
    pub fn cells(&self) -> &[Rc<RefCell<Value>>] {
        self.0.as_deref().unwrap_or_default()
    }

    fn get(&self, index: usize) -> Option<&Rc<RefCell<Value>>> {
        self.0.as_ref()?.get(index)
    }
}

/// The variables of a frame. A call's positional arguments start out as these.
type Slots = SmallVec<[Value; 3]>;
type Slice = (Option<i64>, Option<i64>, Option<i64>);

#[derive(Default)]
struct FString(SmallVec<[u8; 32]>);

impl FString {
    fn push_str(&mut self, text: &str) {
        self.0.extend_from_slice(text.as_bytes());
    }

    fn as_str(&self) -> &str {
        // All additions come from str fragments, never raw bytes.
        unsafe { std::str::from_utf8_unchecked(&self.0) }
    }
}

enum Subscript {
    Index(Value),
    Slice(Slice),
}

fn py_error(kind: ExcKind, args: Vec<Value>, exact: bool) -> Ex {
    Ex::Py(Rc::new(ExcObj::new(kind, args, exact)))
}

/// The system's description of an error, which differs between systems.
fn strerror(code: i32) -> String {
    let text = std::io::Error::from_raw_os_error(code).to_string();
    text.rsplit_once(" (os error").map(|(head, _)| head.to_string()).unwrap_or(text)
}

fn integer_overflow() -> Ex {
    Ex::Unsupported("integer overflow".into())
}

pub fn unsupported<T>(message: impl Into<String>) -> R<T> {
    Err(Ex::Unsupported(message.into()))
}

pub enum Flow {
    Normal,
    Break,
    Continue,
    Return(Value),
    /// Only in a generator function, which goes on later.
    Yield(Value),
}

pub struct Frame {
    pub slots: Slots,
    pub closure: Closure,
    /// Class that defined the running method, if that calls `super()` without arguments.
    pub owner: Option<Rc<ClassObj>>,
    /// The list, set or dict comprehension this is for, which `CPython` runs in the frame of
    /// the enclosing function.
    pub inlined: Option<Rc<Comp>>,
    /// Whether an inner scope assigns variables of this one.
    pub reassigned: bool,
    /// What a `yield` calls, unless it leaves the frame.
    pub sink: Option<Sink>,
}

impl Frame {
    #[inline]
    pub fn new(closure: Closure) -> Self {
        Self { slots: Slots::new(), closure, owner: None, inlined: None, reassigned: false, sink: None }
    }

    pub fn empty() -> Self {
        Self::new(Closure::default())
    }

    /// Makes room for all variables of a call, which costs little here where the frame stays.
    #[inline]
    fn make_room(&mut self, scope: &ScopeInfo) {
        let needed = slot_index(scope.slots.get());
        if needed > self.slots.inline_size() {
            self.slots.reserve(needed);
        }
    }
}

pub enum Iter {
    List(Rc<RefCell<ListItems>>, usize),
    Tuple(Shared<Value>, usize),
    /// Items worked out beforehand, and the name of the type they stand for.
    Values(std::vec::IntoIter<Value>, &'static str),
    Range(i64, i64, i64),
    Str(Text, usize),
    Bytes(Shared<u8>, usize),
    /// A bytearray, where the loop is, and whether it goes backwards.
    ByteArray(Rc<Obj>, usize, bool),
    /// The position to go on from, and the dict as it was at the start.
    Dict(Rc<RefCell<Dict>>, usize, Seen, ViewKind),
    Gen(Box<GenState>),
    /// A generator function's.
    Function(Box<super::generator::Generator>),
    Zip(Vec<Value>, Sources),
    Enumerate(Value, i64),
    EnumerateOverflow(Value),
    Map(Value, Vec<Value>),
    Filter(Value, Value),
    Reversed(Rc<RefCell<ListItems>>, usize),
    Backwards(Backwards),
    Set(SetCursor),
    Deque(super::deque::Cursor),
    Tool(Box<super::itertools::Tool>),
    Picks(Box<super::itertools::Picks>),
    Count(i64, i64),
    Islice(Value, i64, i64, i64, i64),
    Lines(Rc<Obj>),
    /// A `csv.reader` or `csv.DictReader`, which keeps its own position.
    Csv(Rc<Obj>),
    StdinLines(String, usize),
    Walk(Box<super::modules::WalkState>),
    /// Lines of a string from this byte offset. Only a `for` over `str.splitlines()` builds one.
    TextLines(Text, usize),
    /// `re.finditer`, matching as it goes.
    Regex(Box<super::re::Scan>),
    /// `Path.glob` under `**`, walking as it goes.
    Glob(Box<super::fs::GlobWalk>),
    /// `os.scandir`.
    Scan(Box<super::fs::Scan>),
    /// A user object implementing `__next__`.
    User(Value),
    Running,
    /// What is left of an iterator of the named type.
    Done(&'static str),
    GenDone,
}

impl Iter {
    fn next_simple(&mut self) -> Option<R<Option<Value>>> {
        let value = match self {
            Self::List(list, index) => {
                let value = list.borrow().get(*index).cloned();
                *index = if value.is_some() { index.saturating_add(1) } else { usize::MAX };
                value
            }
            Self::Tuple(items, index) => indexed_next(items, index).cloned(),
            Self::Values(items, _) => items.next(),
            Self::Range(current, end, step) => {
                if !range_active(*current, *end, *step) {
                    return Some(Ok(None));
                }
                let value = *current;
                *current = current.checked_add(*step).unwrap_or(*end);
                Some(Value::Int(value))
            }
            Self::Str(text, pos) => {
                let Some(suffix) = text.get(*pos..) else {
                    return Some(unsupported("invalid string iterator position"));
                };
                let width = match suffix.as_bytes() {
                    [] => return Some(Ok(None)),
                    [0..0x80, ..] => 1,
                    _ => suffix.chars().next().map_or(1, char::len_utf8),
                };
                *pos = pos.saturating_add(width);
                suffix.get(..width).map(Value::str)
            }
            Self::StdinLines(text, pos) => {
                let line = text.get(*pos..).and_then(|text| text.split_inclusive('\n').next());
                line.map(|line| {
                    *pos = pos.saturating_add(line.len());
                    Value::str(line)
                })
            }
            Self::Bytes(bytes, pos) => indexed_next(bytes, pos).map(|&byte| Value::Int(i64::from(byte))),
            Self::ByteArray(object, pos, backwards) => super::bytearray::advance(object, pos, *backwards),
            Self::Enumerate(..) | Self::Zip(..) | Self::Dict(.., ViewKind::Items) => {
                let mut items = Items::new();
                return Some(self.next_items(&mut items)?.map(|more| more.then(|| Value::short_tuple(&mut items))));
            }
            Self::Dict(dict, index, seen, kind) => {
                let dict = dict.borrow();
                if dict.map.seen() != *seen {
                    return Some(dict_changed(&dict, seen));
                }
                let Some((next, key, value)) = dict.map.next_from(*index) else { return Some(Ok(None)) };
                *index = next;
                Some(if matches!(kind, ViewKind::Values) { value.clone() } else { key.0.clone() })
            }
            Self::Reversed(list, index) => {
                let Some(previous) = index.checked_sub(1) else {
                    return Some(Ok(None));
                };
                *index = previous;
                list.borrow().get(previous).cloned()
            }
            Self::Count(current, step) => {
                let value = *current;
                let Some(next) = current.checked_add(*step) else { return Some(unsupported("overflow")) };
                *current = next;
                Some(Value::Int(value))
            }
            Self::Deque(cursor) => return Some(cursor.next()),
            Self::Set(cursor) => match cursor.next() {
                Ok(None) => {
                    *self = Self::Done(self.type_name());
                    None
                }
                next => return Some(next),
            },
            Self::Backwards(cursor) => match cursor.next() {
                Ok(None) => {
                    *self = Self::Done(self.type_name());
                    None
                }
                next => return Some(next),
            },
            Self::Picks(picks) => {
                let item = picks.next();
                if item.is_none() {
                    *self = Self::Done(picks.type_name());
                }
                item
            }
            Self::Done(_) | Self::GenDone => None,
            Self::Running => return Some(Err(Interp::exc(ExcKind::ValueError, "generator already executing"))),
            _ => return None,
        };
        Some(Ok(value))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::List(..) => "list_iterator",
            Self::Tuple(..) => "tuple_iterator",
            Self::Values(_, name) | Self::Done(name) => name,
            Self::Range(..) => "range_iterator",
            Self::Str(text, _) | Self::TextLines(text, _) if text.is_ascii() => "str_ascii_iterator",
            Self::Str(..) | Self::TextLines(..) => "str_iterator",
            Self::Bytes(..) => "bytes_iterator",
            Self::ByteArray(.., false) => "bytearray_iterator",
            Self::ByteArray(.., true) => "reversed",
            Self::Dict(dict, ..) if dict.borrow().kind.is_ordered() => "odict_iterator",
            Self::Dict(.., ViewKind::Keys) => "dict_keyiterator",
            Self::Dict(.., ViewKind::Values) => "dict_valueiterator",
            Self::Dict(.., ViewKind::Items) => "dict_itemiterator",
            Self::Gen(_) | Self::Function(_) | Self::Walk(_) | Self::Running | Self::GenDone => "generator",
            Self::Zip(..) => "zip",
            Self::Enumerate(..) | Self::EnumerateOverflow(_) => "enumerate",
            Self::Map(..) | Self::Glob(_) => "map",
            Self::Filter(..) => "filter",
            Self::Reversed(..) => "list_reverseiterator",
            Self::Deque(cursor) => cursor.type_name(),
            Self::Set(_) => "set_iterator",
            Self::Backwards(cursor) => cursor.type_name(),
            Self::Tool(tool) => tool.type_name(),
            Self::Picks(picks) => picks.type_name(),
            Self::Count(..) => "itertools.count",
            Self::Islice(..) => "itertools.islice",
            Self::Lines(object) | Self::Csv(object) => object.type_name(),
            Self::StdinLines(..) => "_io.TextIOWrapper",
            Self::Regex(_) => "callable_iterator",
            Self::Scan(_) => super::fs::SCAN,
            Self::User(object) => object.type_name(),
        }
    }

    pub(super) const fn is_generator(&self) -> bool {
        matches!(self, Self::Gen(_) | Self::Function(_) | Self::Running | Self::GenDone)
    }

    /// Whether `next_simple` answers, so that asking consumes nothing in vain.
    fn is_simple(&self) -> bool {
        match self {
            Self::List(..)
            | Self::Tuple(..)
            | Self::Values(..)
            | Self::Range(..)
            | Self::Str(..)
            | Self::Bytes(..)
            | Self::ByteArray(..)
            | Self::Dict(..)
            | Self::Deque(_)
            | Self::Set(_)
            | Self::Backwards(_)
            | Self::Picks(_)
            | Self::Reversed(..) => true,
            // The count cannot run out between here and the end of a zip.
            Self::Enumerate(inner, count) => *count < i64::MAX >> 1 && is_simple(inner),
            Self::Zip(_, sources) => matches!(sources, Sources::Simple),
            _ => false,
        }
    }

    /// How many items are left, where that is plain. Large ranges may well not be used up.
    fn remaining(&self) -> usize {
        match self {
            Self::List(list, index) => list.borrow().len().saturating_sub(*index),
            Self::Tuple(items, index) => items.len().saturating_sub(*index),
            Self::Dict(_, index, seen, _) => seen.len.saturating_sub(*index),
            Self::Range(start, end, step) => {
                usize::try_from(range_len(*start, *end, *step).min(1_000_000)).unwrap_or_default()
            }
            Self::Enumerate(inner, _) => remaining(inner),
            Self::Deque(cursor) => cursor.remaining(),
            Self::Set(cursor) => cursor.remaining(),
            Self::Backwards(cursor) => cursor.remaining(),
            Self::Zip(iters, _) => iters.iter().map(remaining).min().unwrap_or_default(),
            _ => 0,
        }
    }

    /// Append the items of the next tuple of an iterator over tuples, which is all a target that
    /// unpacks it needs. Reports whether there was one.
    fn next_items(&mut self, items: &mut Items) -> Option<R<bool>> {
        if !self.is_simple() {
            return None;
        }
        match self {
            Self::Dict(dict, index, seen, ViewKind::Items) => {
                let dict = dict.borrow();
                if dict.map.seen() != *seen {
                    return Some(dict_changed(&dict, seen));
                }
                let Some((next, key, value)) = dict.map.next_from(*index) else { return Some(Ok(false)) };
                *index = next;
                items.push(key.0.clone());
                items.push(value.clone());
            }
            Self::Enumerate(inner, count) => match next_of(inner)? {
                Ok(Some(value)) => {
                    let following = count.checked_add(1)?;
                    items.push(Value::Int(std::mem::replace(count, following)));
                    items.push(value);
                }
                Ok(None) => return Some(Ok(false)),
                Err(error) => return Some(Err(error)),
            },
            Self::Zip(iters, _) => {
                for iter in iters {
                    match next_of(iter)? {
                        Ok(Some(value)) => items.push(value),
                        Ok(None) => return Some(Ok(false)),
                        Err(error) => return Some(Err(error)),
                    }
                }
            }
            _ => return None,
        }
        Some(Ok(true))
    }
}

/// What a `zip` knows about its iterators.
pub enum Sources {
    Any,
    /// All of them answer `next_simple`, and go on doing so.
    Simple,
    /// They must have the same length.
    Strict,
}

impl Sources {
    pub fn of(iters: &[Value], strict: bool) -> Self {
        match strict {
            true => Self::Strict,
            false if !iters.is_empty() && iters.iter().all(is_simple) => Self::Simple,
            false => Self::Any,
        }
    }
}

/// The items of a tuple on their way to the names it unpacks into.
pub type Items = SmallVec<[Value; 3]>;

fn is_simple(iter: &Value) -> bool {
    matches!(iter, Value::Iter(iter) if iter.try_borrow().is_ok_and(|iter| iter.is_simple()))
}

fn remaining(iter: &Value) -> usize {
    match iter {
        Value::Iter(iter) => iter.try_borrow().map_or(0, |iter| iter.remaining()),
        _ => 0,
    }
}

fn next_of(iter: &Value) -> Option<R<Option<Value>>> {
    let Value::Iter(iter) = iter else { return None };
    iter.try_borrow_mut().ok()?.next_simple()
}

pub struct GenState {
    pub(super) comp: Rc<Comp>,
    pub(super) frame: Frame,
    /// Where the loop of each clause is, as far as they have started.
    pub(super) stack: SmallVec<[Cursor; 1]>,
}

impl GenState {
    /// Whether the next item of the first clause comes next.
    pub fn is_between_items(&self) -> bool {
        self.stack.len() == 1
    }
}

/// Where a dict has a key.
enum Lookup {
    At(usize),
    Absent,
    /// It takes evaluating the key or calling an `__eq__` to tell.
    Unknown,
}

/// Whether `CPython` compiles an expression to a constant.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Constant {
    No,
    Maybe,
    Surely,
}

fn is_constant(expr: &Expr) -> Constant {
    match expr {
        Expr::Const(_) => Constant::Surely,
        Expr::Tuple(items) => items.iter().map(is_constant).min().unwrap_or(Constant::Surely),
        Expr::Unary(_, item) => is_constant(item).min(Constant::Maybe),
        Expr::Bin(_, left, right) => is_constant(left).min(is_constant(right)).min(Constant::Maybe),
        Expr::FStr(parts) if parts.iter().all(|part| matches!(part, FPart::Lit(_))) => Constant::Surely,
        _ => Constant::No,
    }
}

/// What a generator expression comes to.
enum Generated {
    State(GenState),
    /// The result of the builtin that consumes it.
    Answer(Value),
}

enum LoopSource {
    Iterable(Value),
    SplitLines(Text),
}

/// An iterator private to an executing frame can keep its cursor on the stack.
pub(super) enum Cursor {
    Simple(Iter),
    Shared(Value),
    // A private, unobserved str.splitlines() result can be scanned by a reduction.
    SplitLines(Text),
}

impl Cursor {
    pub(super) fn next(&mut self, interp: &mut Interp) -> R<Option<Value>> {
        match self {
            Self::Simple(iter) => iter.next_simple().unwrap_or_else(|| unsupported("invalid private iterator")),
            Self::Shared(value) => interp.next(value),
            Self::SplitLines(text) => {
                // Ordinary iteration needs Python strings. Materialize once, then
                // retain the exact position across next(), sum() and exhaustion.
                let mut lines = super::strings::splitlines(text, false).into_iter();
                let first = lines.next();
                *self = Self::Simple(Iter::Values(lines, "list_iterator"));
                Ok(first)
            }
        }
    }

    /// Assign the next item to `target`. Reports whether there was one.
    pub(super) fn bind(&mut self, interp: &mut Interp, target: &Expr, frame: &mut Frame) -> R<bool> {
        if let Self::Shared(Value::Iter(iter)) = self
            && let Expr::Tuple(targets) | Expr::List(targets) = target
            && !targets.iter().any(|target| matches!(target, Expr::Starred(_)))
        {
            let mut items = Items::new();
            let more = iter.try_borrow_mut().ok().and_then(|mut iter| iter.next_items(&mut items));
            if let Some(more) = more {
                if !more? {
                    return Ok(false);
                }
                if items.len() != targets.len() {
                    return interp.assign(target, Value::short_tuple(&mut items), frame).map(|()| true);
                }
                for (target, item) in targets.iter().zip(items.drain(..)) {
                    interp.assign(target, item, frame)?;
                }
                return Ok(true);
            }
        }
        let Some(item) = self.next(interp)? else { return Ok(false) };
        interp.assign(target, item, frame).map(|()| true)
    }

    /// The iterator, if nothing else can advance it.
    fn private(&mut self) -> Option<&mut Iter> {
        match self {
            Self::Simple(iter) => Some(iter),
            Self::Shared(Value::Iter(iter)) => Rc::get_mut(iter).map(RefCell::get_mut),
            Self::Shared(_) | Self::SplitLines(_) => None,
        }
    }

    /// The iterator, if it is an object.
    pub(super) const fn shared(&self) -> Option<&Value> {
        match self {
            Self::Shared(value) => Some(value),
            Self::Simple(_) | Self::SplitLines(_) => None,
        }
    }

    /// A hint for unfiltered comprehensions.
    fn capacity(&self) -> usize {
        match self {
            Self::Simple(iter) => iter.remaining(),
            Self::Shared(value) => remaining(value),
            Self::SplitLines(_) => 0,
        }
    }
}

// ------------------------------------------------------------------ output

pub struct Output {
    pub strict: bool,
    pub overflowed: bool,
    log: Option<Vec<(u8, Vec<u8>)>>,
    log_size: usize,
    stdout: Stream,
    stderr: Stream,
    /// The error that ended stdout.
    pub failed_stdout: Option<i32>,
    pub failed_stderr: bool,
    /// An error of stdout that the program has yet to see as an exception.
    unreported: Option<i32>,
}

/// A standard stream as `CPython` buffers it, which decides how the two interleave in a file or
/// pipe they share: text collects in a `TextIOWrapper` until there is a chunk of it, and chunks
/// in the `BufferedWriter` below until the next does not fit.
struct Stream {
    /// What the program wrote and no system call has taken.
    data: Vec<u8>,
    /// How much of `data` has reached the `BufferedWriter`.
    buffered: usize,
    /// What makes the stream write out what it holds.
    flush: Flush,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flush {
    /// A full chunk.
    Chunk,
    /// A line end, or a full chunk.
    Line,
    /// Every write: `PYTHONUNBUFFERED`, a write-through `TextIOWrapper` over an unbuffered
    /// `FileIO`, so the two streams interleave in program order.
    Write,
}

/// `TextIOWrapper._CHUNK_SIZE`
const TEXT_CHUNK: usize = 8192;
/// `io.DEFAULT_BUFFER_SIZE`
const WRITE_BUFFER: usize = 128 << 10;
const LOG_LIMIT: usize = 64 << 20;

impl Stream {
    const fn new(flush: Flush) -> Self {
        Self { data: Vec::new(), buffered: 0, flush }
    }

    /// The size of the `BufferedWriter`, which a file system with large blocks raises.
    fn capacity(fd: u8) -> usize {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fstat fills the buffer when it returns zero.
        let block = unsafe {
            if libc::fstat(i32::from(fd), stat.as_mut_ptr()) == 0 { stat.assume_init().st_blksize } else { 0 }
        };
        usize::try_from(block).unwrap_or(0).clamp(WRITE_BUFFER, 8 << 20)
    }
}

impl Output {
    pub fn new() -> Self {
        // `PYTHONUNBUFFERED`, as `-u` makes `CPython` read it.
        let unbuffered = std::env::var_os("PYTHONUNBUFFERED").is_some_and(|value| !value.is_empty());
        Self {
            strict: false,
            overflowed: false,
            log: Some(Vec::new()),
            log_size: 0,
            stdout: Stream::new(if unbuffered {
                Flush::Write
            } else if unsafe { libc::isatty(1) } == 1 {
                Flush::Line
            } else {
                Flush::Chunk
            }),
            stderr: Stream::new(if unbuffered { Flush::Write } else { Flush::Line }),
            failed_stdout: None,
            failed_stderr: false,
            unreported: None,
        }
    }

    const fn stream(&mut self, fd: u8) -> &mut Stream {
        if fd == 1 { &mut self.stdout } else { &mut self.stderr }
    }

    /// Whether `size` more bytes of text stay in the `TextIOWrapper`, however they are split.
    pub fn fits(&self, size: usize) -> bool {
        let pending = |stream: &Stream| stream.data.len().saturating_sub(stream.buffered);
        pending(&self.stdout).max(pending(&self.stderr)).saturating_add(size) < TEXT_CHUNK
    }

    /// `sys.stdout.write(text)`, or `sys.stderr`'s.
    pub fn text(&mut self, fd: u8, text: &[u8]) {
        if self.stream(fd).flush == Flush::Write {
            self.stream(fd).data.extend_from_slice(text);
            self.flush(fd);
            return;
        }
        if text.len() >= TEXT_CHUNK {
            self.pass_chunk(fd);
        }
        let stream = self.stream(fd);
        stream.data.extend_from_slice(text);
        if stream.flush == Flush::Line && memchr::memchr2(b'\n', b'\r', text).is_some() {
            self.flush(fd);
        } else if stream.data.len().saturating_sub(stream.buffered) >= TEXT_CHUNK {
            self.pass_chunk(fd);
        }
    }

    /// Moves a chunk of text on to the `BufferedWriter`.
    fn pass_chunk(&mut self, fd: u8) {
        let stream = self.stream(fd);
        if stream.data.len() >= WRITE_BUFFER {
            let capacity = Stream::capacity(fd);
            if stream.data.len() > capacity {
                let chunk = stream.data.split_off(stream.buffered);
                let full = std::mem::replace(&mut stream.data, chunk);
                stream.buffered = 0;
                self.sink(fd, full);
            }
            // The buffer holds a chunk of its own size only in part.
            if self.stream(fd).buffered == 0 && self.stream(fd).data.len() >= capacity {
                self.flush(fd);
            }
        }
        let stream = self.stream(fd);
        stream.buffered = stream.data.len();
    }

    /// Writes out everything a stream holds.
    pub fn flush(&mut self, fd: u8) {
        let stream = self.stream(fd);
        stream.buffered = 0;
        let data = std::mem::take(&mut stream.data);
        self.sink(fd, data);
    }

    fn sink(&mut self, fd: u8, data: Vec<u8>) {
        // Output after a result that may differ from `CPython`'s is withheld.
        if data.is_empty() || self.overflowed || super::value::unreproducible().is_some() {
            return;
        }
        if let Some(log) = &mut self.log {
            self.log_size = self.log_size.saturating_add(data.len());
            if !self.strict && self.log_size > LOG_LIMIT {
                self.overflowed = true;
                return;
            }
            log.push((fd, data));
            if self.log_size > LOG_LIMIT {
                self.overflowed = !self.commit();
            }
        } else {
            self.write(fd, &data);
        }
    }

    /// Writes to a standard stream, and remembers a failure. Once stdout has failed it stays so:
    /// `CPython` keeps the output it could not write, so nothing later overtakes it.
    fn write(&mut self, fd: u8, data: &[u8]) -> bool {
        let before = self.failed_stdout.filter(|_| fd == 1);
        let Err((written, errno)) = before.map_or_else(|| write_fd(fd, data), |errno| Err((0, errno))) else {
            return false;
        };
        if fd == 1 {
            self.failed_stdout = Some(errno);
            self.unreported = Some(errno);
        } else {
            self.failed_stderr = true;
        }
        written == 0
    }

    /// Drops buffered output, which may hold an unordered set display.
    pub fn discard(&mut self) {
        (self.stdout.data, self.stderr.data) = (Vec::new(), Vec::new());
    }

    /// Writes to stderr past the unordered-display check, for pr-ython's own error message.
    pub fn stderr_unchecked(&mut self, bytes: &[u8]) {
        self.write(2, bytes);
    }

    pub const fn committed(&self) -> bool {
        self.log.is_none()
    }

    /// Emits everything logged so far; after this the run can no longer fall back. False when
    /// not one byte of it could be written: nothing has happened then, and `CPython` can still
    /// run the program and report the error where it raises it.
    #[must_use]
    pub fn commit(&mut self) -> bool {
        let Some(log) = self.log.take() else { return true };
        let mut untouched = true;
        for (fd, data) in &log {
            if self.write(*fd, data) && untouched {
                (self.failed_stdout, self.unreported, self.failed_stderr) = (None, None, false);
                self.log = Some(log);
                return false;
            }
            untouched = untouched && data.is_empty();
        }
        true
    }

    /// Emits what is logged after an effect: there is no way back then, whatever the streams do.
    fn commit_for_good(&mut self) {
        if !self.commit() {
            for (fd, data) in self.log.take().into_iter().flatten() {
                self.write(fd, &data);
            }
        }
    }

    /// Whether a stream that output waits for says that it will not take it.
    fn refused(&self) -> bool {
        self.log.iter().flatten().any(|(fd, _)| refuses(i32::from(*fd)))
    }

    /// Writes what is left, as [`Self::commit`] does.
    #[must_use]
    pub fn finish(&mut self) -> bool {
        self.flush(1);
        self.flush(2);
        self.commit()
    }
}

/// Whether a file descriptor is closed, a pipe without a reader, or a device that is always full.
fn refuses(fd: i32) -> bool {
    let mut state = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
    // SAFETY: `state` is one descriptor's entry, and a write of nothing reads nothing.
    let failed = unsafe { libc::poll(&raw mut state, 1, 0) < 0 || libc::write(fd, (&raw const state).cast(), 0) < 0 };
    failed || state.revents & (libc::POLLERR | libc::POLLNVAL) != 0
}

/// Writes all of `data`, or returns how much was written before which error.
fn write_fd(fd: u8, data: &[u8]) -> Result<(), (usize, i32)> {
    let mut written = 0usize;
    while let Some(rest) = data.get(written..).filter(|rest| !rest.is_empty()) {
        // SAFETY: the pointer and length describe the live slice `rest`.
        let count = unsafe { libc::write(i32::from(fd), rest.as_ptr().cast(), rest.len()) };
        if let Ok(count) = usize::try_from(count) {
            written = written.saturating_add(count);
        } else {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err((written, error.raw_os_error().unwrap_or(libc::EIO)));
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ interpreter

pub struct Interp {
    pub strict: bool,
    pub globals: Vec<Value>,
    pub global_names: Vec<Text>,
    /// The builtin each global name refers to while it is unassigned.
    builtins: Vec<Option<Value>>,
    pub out: Output,
    pub stack: Vec<(&'static str, u32)>,
    /// The empty tuple.
    no_items: Shared<Value>,
    pub handling: Vec<Rc<ExcObj>>,
    /// How many frames of generators are not in `stack` while their consumers run.
    pub waiting_frames: usize,
    /// What the iterator returned that ended last, for whoever asks right after that.
    pub returned: Value,
    pub argv: Value,
    /// `os.environ`, copied from the process environment on first use.
    environ: std::cell::OnceCell<Value>,
    pub optimize: bool,
    pub regex_cache: HashMap<(Text, i64), Rc<super::objects::Pattern>, super::value::Hasher64>,
    pub last_regex: Option<(Text, i64, Rc<super::objects::Pattern>)>,
    pub json_subsets: HashMap<usize, Rc<super::json::SubsetPlan>, super::value::Hasher64>,
    pub active_json_keys: Option<Rc<super::json::SubsetPlan>>,
    module_defs: ModuleDefs,
    /// What `atexit` runs at the end, last first.
    pub at_exit: Vec<(Value, Vec<Value>, super::builtins::Kw)>,
    /// The Python files the program imports.
    pub imports: super::imports::Imports,
    /// The program as tracebacks name it: a path, or `<stdin>` or `<string>`.
    pub file: String,
    pub warnings: super::warnings::State,
    /// What `sys.stdout` and `sys.stderr` are while they are redirected.
    pub streams: (Option<Value>, Option<Value>),
    pub stdin_consumed: bool,
    pub stdin_buffer: Option<(String, usize)>,
    /// Run subprocesses, writes and stdin reads natively in automatic mode.
    effects: Effects,
    /// Machine-code tier for hot numeric loops and functions.
    pub native: Option<Box<super::native::Jit>>,
    /// The generator behind the `random` module's functions, seeded on first use.
    pub rng: Option<Box<super::random::Mt>>,
    /// Files opened for reading whose rest is read on demand.
    lazy_files: Vec<std::rc::Weak<super::objects::Obj>>,
    writers: Vec<std::rc::Weak<Obj>>,
    temp_dirs: Vec<std::rc::Weak<super::objects::Obj>>,
    /// Every connection to a database.
    pub connections: Vec<std::rc::Weak<super::objects::Obj>>,
}

enum ModuleDefs {
    None,
    Present,
}

enum Effects {
    Native,
    Cpython,
}

pub const MAX_DEPTH: usize = 900;

impl Drop for Interp {
    fn drop(&mut self) {
        // Early returns after a committed effect also need cleanup.
        self.finalize();
    }
}

impl Interp {
    pub fn new(global_names: &[Text], argv: Vec<String>) -> Self {
        Self {
            strict: false,
            globals: vec![Value::Undef; global_names.len()],
            builtins: global_names.iter().map(|name| super::builtins::builtin_value(name)).collect(),
            global_names: global_names.to_vec(),
            out: Output::new(),
            stack: Vec::new(),
            no_items: Shared::from([]),
            handling: Vec::new(),
            waiting_frames: 0,
            returned: Value::None,
            argv: Value::list(argv.into_iter().map(Value::string).collect()),
            environ: std::cell::OnceCell::new(),
            optimize: false,
            regex_cache: HashMap::default(),
            last_regex: None,
            json_subsets: HashMap::default(),
            at_exit: Vec::new(),
            active_json_keys: None,
            module_defs: ModuleDefs::None,
            imports: super::imports::Imports::default(),
            file: String::new(),
            warnings: super::warnings::State::default(),
            streams: (None, None),
            stdin_consumed: false,
            stdin_buffer: None,
            native: None,
            rng: None,
            lazy_files: Vec::new(),
            writers: Vec::new(),
            temp_dirs: Vec::new(),
            connections: Vec::new(),
            effects: if std::env::var_os("PR_YTHON_EFFECTS").is_some_and(|v| v == "cpython") {
                Effects::Cpython
            } else {
                Effects::Native
            },
        }
    }

    /// Makes room for the variables of an imported module.
    pub fn add_globals(&mut self, names: &[Text]) {
        self.globals.resize(self.globals.len().saturating_add(names.len()), Value::Undef);
        self.builtins.extend(names.iter().map(|name| super::builtins::builtin_value(name)));
    }

    /// `os.environ`: the process environment as it was when the program first looked.
    pub fn environ(&self) -> &Value {
        self.environ.get_or_init(|| {
            let mut environ = Map::default();
            for (key, value) in std::env::vars_os() {
                if let (Some(k), Some(v)) = (key.to_str(), value.to_str()) {
                    environ.insert(Key(Value::str(k)), Value::str(v));
                }
            }
            Value::dict(environ)
        })
    }

    /// A strong reference would delay the normal flush on last assignment.
    pub fn track_writer(&mut self, obj: &Rc<Obj>) {
        if self.writers.len() == self.writers.capacity() {
            self.writers.retain(|file| file.strong_count() > 0);
        }
        self.writers.push(Rc::downgrade(obj));
    }

    pub fn track_temp_dir(&mut self, obj: &Rc<Obj>) {
        self.temp_dirs.retain(|dir| dir.strong_count() > 0);
        self.temp_dirs.push(Rc::downgrade(obj));
    }

    /// Flush even writers held in cycles before removing temporary directories.
    pub fn finalize(&mut self) {
        for writer in std::mem::take(&mut self.writers) {
            if let Some(obj) = writer.upgrade()
                && let Obj::File(cell) = &*obj
                && let Ok(mut file) = cell.try_borrow_mut()
                && file.writer.is_some()
                && let Err(error) = super::fs::close_file(&mut file)
            {
                self.out
                    .stderr_unchecked(format!("Exception ignored while closing {:?}: {error}\n", file.path).as_bytes());
            }
        }
        for connection in std::mem::take(&mut self.connections) {
            if let Some(connection) = connection.upgrade() {
                super::sqlite::close_at_exit(&connection);
            }
        }
        for dir in std::mem::take(&mut self.temp_dirs) {
            if let Some(obj) = dir.upgrade()
                && let Obj::TempDir(dir) = &*obj
                && dir.delete
            {
                let _ = dir.cleanup();
            }
        }
    }

    fn may_commit(&mut self) -> R<()> {
        if generator::any_waits() && !self.out.committed() {
            return unsupported("a side effect while a generator waits to clean up");
        }
        if self.out.overflowed {
            return unsupported("native output buffer limit exceeded");
        }
        if let Some(reason) = super::value::unreproducible() {
            return unsupported(reason);
        }
        if !self.strict && matches!(self.effects, Effects::Cpython) {
            return unsupported("external side effect delegated by PR_YTHON_EFFECTS=cpython");
        }
        self.settle_imports()?;
        // Whatever a partly read file holds must be known before the first effect: a decoding
        // problem found later could no longer go to CPython.
        for file in std::mem::take(&mut self.lazy_files) {
            if let Some(obj) = file.upgrade()
                && let super::objects::Obj::File(file) = &*obj
            {
                let mut file = file.try_borrow_mut().map_err(|_| Ex::Unsupported("file in use".into()))?;
                super::fs::load_rest(&mut file)?;
            }
        }
        Ok(())
    }

    /// Remembers a file whose rest is read on demand, to read it in full before an effect.
    pub fn track_lazy_file(&mut self, obj: &Rc<super::objects::Obj>) {
        self.lazy_files.retain(|file| file.strong_count() > 0);
        self.lazy_files.push(Rc::downgrade(obj));
    }

    pub fn commit(&mut self) -> R<()> {
        self.may_commit()?;
        if !self.out.commit() {
            return unsupported("output that cannot be written");
        }
        self.check_stdout()
    }

    /// Runs `operation`, which takes full effect or none, and commits only once it succeeds: a
    /// failure leaves nothing to undo, so the program can still go to `CPython`, whose traceback
    /// shows the library frames pr-ython does not. `spec/Handoff.tla` shows that no operation runs
    /// twice this way, not even where the output cannot be written.
    pub fn commit_after<T>(&mut self, operation: impl FnOnce() -> R<T>) -> R<T> {
        self.may_commit()?;
        if self.out.refused() {
            return unsupported("output that cannot be written");
        }
        let value = operation()?;
        self.out.commit_for_good();
        self.check_stdout()?;
        Ok(value)
    }

    /// Raises the error of a write to stdout that failed since the last call.
    pub fn check_stdout(&mut self) -> R<()> {
        self.out.unreported.take().map_or(Ok(()), |errno| Err(Self::stdout_error(errno)))
    }

    pub fn stdout_error(errno: i32) -> Ex {
        Self::os_error_bare(&std::io::Error::from_raw_os_error(errno))
    }

    /// `sys.stdout.flush()`, or `sys.stderr`'s.
    pub fn flush(&mut self, fd: u8) -> R<()> {
        self.out.flush(fd);
        self.commit()?;
        self.check_stdout()
    }

    // -------------------------------------------------------------- errors

    pub fn exc(kind: ExcKind, message: impl Into<String>) -> Ex {
        Self::doubtful(kind).unwrap_or_else(|| Self::exact(kind, message))
    }

    /// What a type error becomes where it may be about a member of an enumeration that is a
    /// number or string, which not every function knows.
    fn doubtful(kind: ExcKind) -> Option<Ex> {
        (kind == ExcKind::TypeError && super::enums::doubtful())
            .then(|| Ex::Unsupported("a type error where enum members can be numbers or strings".into()))
    }

    /// `exc` for a message that is certain even where members of enumerations can be numbers or strings.
    pub fn exact(kind: ExcKind, message: impl Into<String>) -> Ex {
        py_error(kind, vec![Value::string(message.into())], true)
    }

    pub fn exc_inexact(kind: ExcKind, message: impl Into<String>) -> Ex {
        Self::doubtful(kind).unwrap_or_else(|| py_error(kind, vec![Value::string(message.into())], false))
    }

    /// The error for a value used where only an integer will do. One that does have an integer
    /// value, but beyond 64 bits or behind `__index__`, is left to `CPython`.
    pub fn not_an_integer(value: &Value) -> Ex {
        match value {
            Value::BigInt(_) => Ex::Unsupported("an integer argument beyond 64 bits".into()),
            Value::Instance(_) => Ex::Unsupported("__index__ on an instance".into()),
            _ => Self::type_error(format!("'{}' object cannot be interpreted as an integer", value.type_name())),
        }
    }

    pub fn key_error(key: Value) -> Ex {
        py_error(ExcKind::KeyError, vec![key], true)
    }

    pub fn type_error(message: impl Into<String>) -> Ex {
        Self::exc(ExcKind::TypeError, message)
    }

    pub fn os_error(error: &std::io::Error, path: &str) -> Ex {
        Self::os_error2(error, path, None)
    }

    pub fn os_error2(error: &std::io::Error, path: &str, path2: Option<&str>) -> Ex {
        Self::os_error_value(error, Value::str(path), path2.map(Value::str))
    }

    /// An `OSError` about no file, such as `os.kill`'s: `[Errno 3] No such process`.
    pub fn os_error_bare(error: &std::io::Error) -> Ex {
        Self::os_error_value(error, Value::None, None)
    }

    /// An `OSError` whose `filename` is the object the caller passed, such as a `PosixPath`.
    pub fn os_error_value(error: &std::io::Error, path: Value, path2: Option<Value>) -> Ex {
        let Some(code) = error.raw_os_error() else {
            return Ex::Unsupported(format!("I/O error without errno: {error}"));
        };
        let kind = match code {
            libc::ENOENT => ExcKind::FileNotFoundError,
            libc::EEXIST => ExcKind::FileExistsError,
            libc::EISDIR => ExcKind::IsADirectoryError,
            libc::ENOTDIR => ExcKind::NotADirectoryError,
            libc::EACCES | libc::EPERM => ExcKind::PermissionError,
            libc::ESRCH => ExcKind::ProcessLookupError,
            libc::ECHILD => ExcKind::ChildProcessError,
            libc::EINTR => ExcKind::InterruptedError,
            libc::EAGAIN | libc::EALREADY | libc::EINPROGRESS => ExcKind::BlockingIOError,
            libc::EPIPE | libc::ESHUTDOWN => ExcKind::BrokenPipeError,
            libc::ECONNREFUSED => ExcKind::ConnectionRefusedError,
            libc::ECONNRESET => ExcKind::ConnectionResetError,
            libc::ECONNABORTED => ExcKind::ConnectionAbortedError,
            libc::ETIMEDOUT => ExcKind::TimeoutError,
            _ => ExcKind::OSError,
        };
        let strerror = strerror(code);
        let mut message = format!("[Errno {code}] {strerror}");
        if !matches!(path, Value::None) {
            message.push_str(": ");
            message.push_str(&path.repr_string());
        }
        if let Some(other) = &path2 {
            message.push_str(" -> ");
            message.push_str(&other.repr_string());
        }
        let mut obj = ExcObj::new(kind, vec![Value::Int(i64::from(code)), Value::string(strerror.clone())], true);
        obj.attrs = vec![
            ("errno", Value::Int(i64::from(code))),
            ("strerror", Value::string(strerror)),
            ("filename", path),
            ("filename2", path2.unwrap_or(Value::None)),
        ];
        obj.message = Some(Text::from(message));
        Ex::Py(Rc::new(obj))
    }

    // -------------------------------------------------------------- variables

    fn direct_slot<'a>(&'a self, name: &Name, f: &'a Frame) -> Option<&'a Value> {
        match name.var.get() {
            Var::Local(slot) => f.slots.get(slot_index(slot)),
            Var::Global(slot) => self.globals.get(slot_index(slot)),
            _ => None,
        }
    }

    /// The global in a slot, or else the builtin of that name.
    fn load_global(&self, slot: u32, name: &Name) -> R<Value> {
        let slot = slot_index(slot);
        match self.globals.get(slot) {
            Some(Value::Undef) => {
                if let Some(Some(builtin)) = self.builtins.get(slot) {
                    return Ok(builtin.clone());
                }
                if self.imports.in_library(self.line()) {
                    return unsupported(format!("name '{}' in the library", name.id));
                }
                Err(Self::exc(ExcKind::NameError, format!("name '{}' is not defined", name.id)))
            }
            Some(other) => Ok(other.clone()),
            None => unsupported("invalid global slot"),
        }
    }

    pub fn load(&self, name: &Name, f: &Frame) -> R<Value> {
        let value = match name.var.get() {
            Var::Local(slot) => match f.slots.get(slot_index(slot)) {
                Some(Value::Cell(cell)) => cell.borrow().clone(),
                Some(other) => other.clone(),
                None => return unsupported("invalid local slot"),
            },
            Var::Free(index) => f
                .closure
                .get(slot_index(index))
                .ok_or_else(|| Ex::Unsupported("invalid free slot".into()))?
                .borrow()
                .clone(),
            Var::Global(slot) => return self.load_global(slot, name),
            Var::Class(slot, global) => {
                return match f.slots.get(usize::from(slot)) {
                    None | Some(Value::Undef) => self.load_global(u32::from(global), name),
                    Some(value) => Ok(value.clone()),
                };
            }
            Var::Unresolved => return unsupported("unresolved name"),
        };
        if matches!(value, Value::Undef) {
            let mut var = name.var.get();
            if let (Var::Free(index), Some(comp)) = (var, &f.inlined) {
                var = comp.scope.captures.borrow().get(slot_index(index)).copied().unwrap_or(Var::Unresolved);
                if !matches!(var, Var::Local(_)) {
                    return unsupported("a comprehension's unbound variable from further out");
                }
            }
            return Err(match var {
                Var::Free(_) => Self::exc(
                    ExcKind::NameError,
                    format!(
                        "cannot access free variable '{}' where it is not associated with a value in enclosing scope",
                        name.id
                    ),
                ),
                _ => Self::exc(
                    ExcKind::UnboundLocalError,
                    format!("cannot access local variable '{}' where it is not associated with a value", name.id),
                ),
            });
        }
        Ok(value)
    }

    pub fn store(&mut self, name: &Name, value: Value, f: &mut Frame) {
        match name.var.get() {
            Var::Class(slot, _) => put_slot(f, usize::from(slot), value),
            Var::Local(slot) => put_slot(f, slot_index(slot), value),
            Var::Free(index) => {
                if let Some(cell) = f.closure.get(slot_index(index)) {
                    *cell.borrow_mut() = value;
                }
            }
            Var::Global(slot) => {
                if let Some(target) = self.globals.get_mut(slot_index(slot)) {
                    *target = value;
                }
            }
            Var::Unresolved => {}
        }
    }

    /// `a, b = x, y`, which makes no tuple.
    fn assign_side_by_side(&mut self, targets: &[Expr], values: &[Expr], f: &mut Frame) -> Option<R<()>> {
        if targets.len() != values.len() || targets.iter().chain(values).any(|e| matches!(e, Expr::Starred(_))) {
            return None;
        }
        let values = values.iter().map(|value| self.eval(value, f)).collect::<R<Items>>();
        Some(values.and_then(|values| {
            targets.iter().zip(values).try_for_each(|(target, value)| self.assign(target, value, f))
        }))
    }

    fn assign_stmt(&mut self, targets: &[Expr], value: &Expr, frame: &mut Frame) -> R<()> {
        let value = self.eval(value, frame)?;
        targets.iter().try_for_each(|target| self.assign(target, value.clone(), frame))
    }

    /// Borrow the key for both sides of a callback-free counter assignment.
    fn increment_dict(&self, dict: &RefCell<Dict>, dest: &Name, key: &Expr, value: &Expr, frame: &Frame) -> Option<()> {
        let Expr::Bin(op @ (BinOp::Add | BinOp::Sub), call, increment) = value else { return None };
        let Expr::Call(method, args, _) = &**call else { return None };
        let Expr::Attr(receiver, method) = &**method else { return None };
        let Expr::Name(receiver) = &**receiver else { return None };
        if &*method.id != "get" || receiver.var.get() != dest.var.get() {
            return None;
        }
        let [Arg::Pos(lookup), Arg::Pos(default)] = args.as_slice() else { return None };
        let Value::Int(default) = self.simple_operand(default, frame)? else { return None };
        let Value::Int(increment) = self.simple_operand(increment, frame)? else { return None };
        let field;
        let key = match (key, lookup) {
            (Expr::Name(a), Expr::Name(b)) if a.var.get() == b.var.get() => self.direct_slot(a, frame)?,
            (Expr::Const(a @ Value::Str(left)), Expr::Const(Value::Str(right))) if left == right => a,
            (Expr::Sub(a, ai), Expr::Sub(b, bi)) => {
                let (Expr::Name(a), Expr::Const(Value::Str(ai))) = (&**a, &**ai) else { return None };
                let (Expr::Name(b), Expr::Const(Value::Str(bi))) = (&**b, &**bi) else { return None };
                if a.var.get() != b.var.get() || ai != bi {
                    return None;
                }
                field = dict_item_hint(self.direct_slot(a, frame)?, ai, a)?;
                &field
            }
            _ => return None,
        };
        let Value::Str(key) = key else { return None };
        let mut dict = dict.borrow_mut();
        if !matches!(dict.kind, DictKind::Plain) {
            return None;
        }
        let update = |n: i64| {
            if *op == BinOp::Add { n.checked_add(*increment) } else { n.checked_sub(*increment) }
        };
        match dict.map.get_mut(&StrKey(key)) {
            Some(Value::Int(old)) => *old = update(*old)?,
            Some(_) => return None,
            None => {
                dict.map.insert(Key(Value::Str(key.clone())), Value::Int(update(*default)?));
            }
        }
        Some(())
    }

    fn delete(&mut self, name: &Name, f: &mut Frame) -> R<()> {
        self.load(name, f)?;
        self.store(name, Value::Undef, f);
        Ok(())
    }

    /// The variable in a place of the table of globals, if it has a value.
    pub fn global(&self, slot: u32) -> Option<Value> {
        self.globals.get(slot_index(slot)).filter(|value| !matches!(value, Value::Undef)).cloned()
    }

    pub fn set_slot(&mut self, slot: u32, value: Option<Value>) {
        if let Some(global) = self.globals.get_mut(slot_index(slot)) {
            *global = value.unwrap_or(Value::Undef);
        }
    }

    pub fn set_global(&mut self, name: &str, value: Value) {
        if let Some(index) = self.global_names.iter().position(|n| &**n == name)
            && let Some(global) = self.globals.get_mut(index)
        {
            *global = value;
        }
    }

    // -------------------------------------------------------------- statements

    pub fn run_module(&mut self, module: &Module, has_jit_sites: bool) -> R<()> {
        let mut frame = Frame::empty();
        if has_jit_sites || self.imports.jit_sites {
            self.start_native_code(Some(module));
        }
        self.stack.push(("<module>", 0));
        if !self.imports.shares_variables() {
            self.json_subsets = super::json::find_subset_loads(&module.body);
        }
        self.module_defs =
            if super::json::has_user_defs(&module.body) { ModuleDefs::Present } else { ModuleDefs::None };
        let result = self.block(&module.body, &mut frame);
        if generator::any_waits() {
            super::value::mark_unreproducible("a generator that still waits to clean up at the end");
        }
        match result? {
            Flow::Normal => Ok(()),
            _ => unsupported("unexpected control flow at module level"),
        }
    }

    /// Runs what the program registered with `atexit`.
    pub fn run_at_exit(&mut self) -> Result<(), String> {
        while let Some((function, args, kw)) = self.at_exit.pop() {
            match self.call(function, args, kw) {
                Ok(_) => {}
                Err(Ex::Py(_)) => return Err("an exception in a function that runs at the end".into()),
                Err(Ex::Unsupported(reason)) => return Err(reason),
            }
        }
        Ok(())
    }

    /// Starts the native tier for the program and the modules loaded so far.
    pub fn start_native_code(&mut self, program: Option<&Module>) {
        let mode = std::env::var_os("PR_YTHON_JIT");
        if mode.as_ref().is_some_and(|mode| mode == "0")
            || !super::native::layout_ok()
            || self.imports.shares_variables()
        {
            return;
        }
        let mut native = super::native::Jit::new(mode.is_some_and(|mode| mode == "eager"));
        for (module, first) in program.map(|module| (module, 0)).into_iter().chain(self.imports.bodies()) {
            native.add_module(module, first, self.globals.len());
        }
        native.add_changing(self.imports.submodules());
        self.native = Some(Box::new(native));
    }

    pub fn block(&mut self, body: &[Stmt], f: &mut Frame) -> R<Flow> {
        for stmt in body {
            if self.out.overflowed {
                return unsupported("native output buffer limit exceeded");
            }
            match self.stmt(stmt, f) {
                Ok(Flow::Normal) => {}
                Ok(flow) => return Ok(flow),
                Err(error) => return Err(self.leave(stmt, error)),
            }
        }
        Ok(Flow::Normal)
    }

    /// Runs `body` from where compiled code stands, if that is anywhere in there.
    pub fn block_from(&mut self, body: &[Stmt], from: &Standing, f: &mut Frame) -> Option<R<Flow>> {
        let after = from.at & standing::AFTER;
        body.iter().enumerate().find_map(|(i, stmt)| {
            let rest = |skip| body.get(i.saturating_add(skip)..).unwrap_or_default();
            if std::ptr::from_ref(stmt).addr() | after == from.at {
                return Some(self.block(rest(after), f));
            }
            Some(match self.stmt_from(stmt, from, f)? {
                Ok(Flow::Normal) => self.block(rest(1), f),
                Ok(flow) => Ok(flow),
                Err(error) => Err(self.leave(stmt, error)),
            })
        })
    }

    /// Runs what is left of a statement that has others in it, if compiled code stands there.
    fn stmt_from(&mut self, stmt: &Stmt, from: &Standing, f: &mut Frame) -> Option<R<Flow>> {
        match &stmt.kind {
            StmtKind::If(_, then, orelse) => {
                self.block_from(then, from, f).or_else(|| self.block_from(orelse, from, f))
            }
            StmtKind::While(_, body, orelse) => match self.block_from(body, from, f) {
                Some(Ok(Flow::Normal | Flow::Continue)) => Some(self.stmt(stmt, f)),
                Some(Ok(Flow::Break)) => Some(Ok(Flow::Normal)),
                None => self.block_from(orelse, from, f),
                flow => flow,
            },
            StmtKind::For(target, _, body, orelse) => {
                let at = std::ptr::from_ref(stmt).addr();
                let next = at | standing::NEXT == from.at;
                match if next { Some(Ok(Flow::Normal)) } else { self.block_from(body, from, f) } {
                    Some(Ok(Flow::Normal | Flow::Continue)) => {
                        let Some(iter) = from.iterator(at) else { return Some(unsupported("loop position")) };
                        Some(self.for_items(stmt, target, &mut Cursor::Shared(iter), (body, orelse), f))
                    }
                    Some(Ok(Flow::Break)) => Some(Ok(Flow::Normal)),
                    None => self.block_from(orelse, from, f),
                    flow => flow,
                }
            }
            _ => None,
        }
    }

    /// Notes that an error leaves `stmt`.
    #[cold]
    pub(super) fn leave(&self, stmt: &Stmt, error: Ex) -> Ex {
        if let Ex::Py(exc) = &error {
            exc.failed_in(self.stack.len(), std::ptr::from_ref(stmt).addr());
            self.record(exc);
        }
        error
    }

    /// Runs the rest of a loop as compiled code, which does not know what fails in it.
    fn run_compiled(
        &mut self,
        stmt: &Stmt,
        f: &mut Frame,
        iter: Option<&mut Iter>,
        visit: super::native::Visit,
    ) -> Option<R<Flow>> {
        let result = super::native::run_loop(self, stmt, f, iter, visit);
        if let Some(Err(Ex::Py(exc))) = &result {
            exc.failed_in(self.stack.len(), 0);
        }
        result
    }

    /// Notes that an error leaves the expression, which failed unless something inside of it did.
    #[cold]
    fn leave_expression(&self, expr: &Expr, error: Ex) -> Ex {
        if let Ex::Py(exc) = &error {
            exc.failed_in(self.stack.len(), std::ptr::from_ref(expr).addr());
        }
        error
    }

    /// Borrow operands directly for updates that cannot call Python or raise.
    /// All guards precede the store. If any fails, normal dispatch still has
    /// the original operands, line information and exception handlers.
    fn simple_update(&mut self, stmt: &Stmt, f: &mut Frame) -> Option<()> {
        use BinOp::{Add, Mul, Sub};
        let stmt = match &stmt.kind {
            StmtKind::Try { body, orelse, finally, .. } if orelse.is_empty() && finally.is_empty() => {
                let [inner] = body.as_slice() else { return None };
                inner
            }
            _ => stmt,
        };
        match &stmt.kind {
            StmtKind::AugAssign(Expr::Name(name), op @ (Add | Sub | Mul), rhs) => {
                let a = self.direct_slot(name, f)?;
                let b = self.simple_operand(rhs, f)?;
                let result = if let (Some(a), Some(b)) = (int_like(a), int_like(b)) {
                    Value::Int(match op {
                        Add => a.checked_add(b)?,
                        Sub => a.checked_sub(b)?,
                        _ => a.checked_mul(b)?,
                    })
                } else {
                    let float = |v: &Value| -> Option<f64> {
                        match v {
                            Value::Float(x) => Some(*x),
                            _ => Some(int_like(v)?.as_()),
                        }
                    };
                    let (a, b) = (float(a)?, float(b)?);
                    Value::new_float(match op {
                        Add => a + b,
                        Sub => a - b,
                        _ => a * b,
                    })
                };
                self.store(name, result, f);
            }
            StmtKind::Assign(targets, rhs) => {
                let [Expr::Sub(obj, index)] = targets.as_slice() else { return None };
                match self.simple_operand(obj, f)? {
                    Value::List(items) => {
                        let index = usize::try_from(int_like(self.simple_operand(index, f)?)?).ok()?;
                        let value = self.simple_operand(rhs, f)?;
                        *items.borrow_mut().get_mut(index)? = value.clone();
                    }
                    Value::Dict(dict) => {
                        let Expr::Name(dest) = &**obj else { return None };
                        self.increment_dict(dict, dest, index, rhs, f)?;
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
        self.set_line(stmt.line);
        Some(())
    }

    fn simple_operand<'a>(&'a self, expr: &'a Expr, f: &'a Frame) -> Option<&'a Value> {
        match expr {
            Expr::Const(value) => Some(value),
            Expr::Name(name) => self.direct_slot(name, f).filter(|v| !matches!(v, Value::Undef | Value::Cell(_))),
            _ => None,
        }
    }

    /// `look` at the value of a name, constant or attribute where reading it can neither fail nor
    /// run code. `None` has changed nothing: the caller evaluates the expression as usual.
    #[inline]
    fn peek<T>(&self, expr: &Expr, f: &Frame, look: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        match expr {
            Expr::Const(value) => look(value),
            Expr::Name(name) => self.peek_name(name, f, look),
            Expr::Attr(object, attr) => {
                let Expr::Name(name) = &**object else { return None };
                self.peek_name(name, f, |object| peek_attr(object, attr, look))
            }
            _ => None,
        }
    }

    /// Whether `peek` can see this expression without cloning a nested value.
    fn simple_peek(expr: &Expr) -> bool {
        match expr {
            Expr::Const(_) | Expr::Name(_) => true,
            Expr::Attr(object, _) => matches!(&**object, Expr::Name(_)),
            _ => false,
        }
    }

    /// `look` at a value at hand, including an item, a nested attribute, or arithmetic.
    fn peek_hand<T>(&self, expr: &Expr, f: &Frame, look: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        if Self::simple_peek(expr) {
            return self.peek(expr, f, look);
        }
        look(&self.peek_value(expr, f)?)
    }

    /// The value of a peekable expression, cloned.
    fn peek_value(&self, expr: &Expr, f: &Frame) -> Option<Value> {
        match expr {
            Expr::Const(value) => Some(value.clone()),
            Expr::Name(name) => self.peek_name(name, f, |value| Some(value.clone())),
            Expr::Attr(object, attr) => {
                let object = self.peek_value(object, f)?;
                peek_attr(&object, attr, |value| Some(value.clone()))
            }
            Expr::Bin(op, a, b) => self.peek_arithmetic(*op, a, b, f),
            Expr::Sub(object, index) => self.peek_item(object, index, f),
            _ => None,
        }
    }

    #[inline]
    fn peek_name<T>(&self, name: &Name, f: &Frame, look: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        let cell = match name.var.get() {
            Var::Local(slot) => match f.slots.get(slot_index(slot))? {
                Value::Undef => return None,
                Value::Cell(cell) => cell,
                value => return look(value),
            },
            Var::Global(slot) => {
                let slot = slot_index(slot);
                return match self.globals.get(slot)? {
                    Value::Undef => look(self.builtins.get(slot)?.as_ref()?),
                    value => look(value),
                };
            }
            Var::Free(index) => f.closure.get(slot_index(index))?,
            Var::Class(..) | Var::Unresolved => return None,
        };
        let value = cell.borrow();
        if matches!(&*value, Value::Undef) { None } else { look(&value) }
    }

    /// A comparison of plain values that are at hand.
    fn peek_compare(&self, first: &Expr, rest: &[(CmpOp, Expr)], f: &Frame) -> Option<bool> {
        let [(op, second)] = rest else { return None };
        if let (Expr::Tuple(parts), CmpOp::In | CmpOp::NotIn) = (first, op) {
            return self.peek_member(parts, second, f).map(|found| found == (*op == CmpOp::In));
        }
        let compare = |a: &Value, b: &Value| {
            let result = plain_compare(*op, a, b)?;
            feedback!("compare {op:?} {} {}", shape!(a), shape!(b));
            Some(result)
        };
        if Self::simple_peek(first) && Self::simple_peek(second) {
            return self.peek(first, f, |a| self.peek(second, f, |b| compare(a, b)));
        }
        self.peek_hand(first, f, |a| self.peek_hand(second, f, |b| compare(a, b)))
    }

    /// Arithmetic on numbers that are at hand.
    fn peek_arithmetic(&self, op: BinOp, a: &Expr, b: &Expr, f: &Frame) -> Option<Value> {
        let arith = |a: &Value, b: &Value| {
            let result = arithmetic(op, a, b)?;
            feedback!("binop {op:?} {} {}", shape!(a), shape!(b));
            Some(result)
        };
        if Self::simple_peek(a) && Self::simple_peek(b) {
            return self.peek(a, f, |a| self.peek(b, f, |b| arith(a, b)));
        }
        self.peek_hand(a, f, |a| self.peek_hand(b, f, |b| arith(a, b)))
    }

    /// An integer that is at hand, or the result of simple arithmetic on two.
    fn peek_int(&self, expr: &Expr, f: &Frame) -> Option<i64> {
        let int = |value: &Value| if let Value::Int(n) = value { Some(*n) } else { None };
        match expr {
            Expr::Bin(op, a, b) => int(&self.peek_arithmetic(*op, a, b, f)?),
            _ => self.peek(expr, f, int).or_else(|| self.peek_hand(expr, f, int)),
        }
    }

    /// A number at hand, possibly in a list, tuple or dict, or the result of arithmetic on two.
    fn peek_number(&self, expr: &Expr, f: &Frame) -> Option<Value> {
        let number = |value: &Value| matches!(value, Value::Int(_) | Value::Float(_)).then(|| value.clone());
        match expr {
            Expr::Bin(op, a, b) => self.peek_arithmetic(*op, a, b, f),
            Expr::Sub(object, index) => self.peek_item(object, index, f).as_ref().and_then(number),
            _ => self.peek_hand(expr, f, number),
        }
    }

    /// The integers and strings that make up a tuple, all at hand.
    fn peek_parts(&self, parts: &[Expr], f: &Frame) -> Option<SmallVec<[Value; 3]>> {
        let text = |value: &Value| matches!(value, Value::Str(_)).then(|| value.clone());
        parts.iter().map(|part| self.peek_int(part, f).map(Value::Int).or_else(|| self.peek(part, f, text))).collect()
    }

    /// Finds a key made of integers and strings at hand.
    fn peek_key(&self, map: &Map, key: &Expr, f: &Frame) -> Lookup {
        let place = match key {
            Expr::Tuple(parts) => self.peek_parts(parts, f).map(|parts| map.get_index_of(&TupleKey(&parts))),
            Expr::Bin(..) => self.peek_int(key, f).map(|key| map.get_index_of(&KeyRef(&Value::Int(key)))),
            _ => self.peek(key, f, |key| match key {
                Value::Str(text) => Some(map.get_index_of(&StrKey(text))),
                Value::Int(_) => Some(map.get_index_of(&KeyRef(key))),
                _ => None,
            }),
        };
        match place {
            Some(place) if !take_user_eq() => place.map_or(Lookup::Absent, Lookup::At),
            _ => Lookup::Unknown,
        }
    }

    /// Whether a dict or set at hand has a tuple of integers and strings at hand.
    fn peek_member(&self, parts: &[Expr], container: &Expr, f: &Frame) -> Option<bool> {
        self.peek(container, f, |container| {
            let found = match container {
                Value::Set(set) => {
                    let parts = self.peek_parts(parts, f)?;
                    set.borrow().contains(&TupleKey(&parts))
                }
                Value::Dict(dict) => {
                    let parts = self.peek_parts(parts, f)?;
                    dict.borrow().map.contains_key(&TupleKey(&parts))
                }
                _ => return None,
            };
            if take_user_eq() { None } else { Some(found) }
        })
    }

    /// Changes a number in a list or dict at hand by one at hand.
    fn update_item(&self, (object, index): (&Expr, &Expr), op: BinOp, by: &Expr, f: &Frame) -> Option<()> {
        self.peek_hand(object, f, |object| {
            // Resolve the index and the addend before borrowing: either may itself be an item of
            // this container, and a nested peek must not meet a mutable borrow.
            let by = self.peek_number(by, f)?;
            match object {
                Value::List(items) => {
                    // A constant or name index cannot read this list, so it can be resolved under the borrow.
                    let nested = (!matches!(index, Expr::Const(_) | Expr::Name(_))).then(|| self.peek_int(index, f)).flatten();
                    if !matches!(index, Expr::Const(_) | Expr::Name(_)) && nested.is_none() {
                        return None;
                    }
                    let mut items = items.borrow_mut();
                    let index = nested.or_else(|| self.peek_int(index, f))?;
                    let place = item_place(index, items.len())?;
                    let number = items.get_mut(place)?;
                    *number = arithmetic(op, number, &by)?;
                }
                Value::Dict(dict) => {
                    let Lookup::At(place) = self.peek_key(&dict.borrow().map, index, f) else { return None };
                    let mut dict = dict.borrow_mut();
                    let number = dict.map.value_at(place)?;
                    *number = arithmetic(op, number, &by)?;
                }
                _ => return None,
            }
            Some(())
        })
    }

    /// An item of a list, tuple, dict or ASCII string at hand.
    fn peek_item(&self, object: &Expr, index: &Expr, f: &Frame) -> Option<Value> {
        self.peek_hand(object, f, |object| {
            let item = match object {
                Value::List(items) => {
                    let nested = (!matches!(index, Expr::Const(_) | Expr::Name(_))).then(|| self.peek_int(index, f)).flatten();
                    if !matches!(index, Expr::Const(_) | Expr::Name(_)) && nested.is_none() {
                        return None;
                    }
                    let items = items.borrow();
                    let index = nested.or_else(|| self.peek_int(index, f))?;
                    items.get(item_place(index, items.len())?).cloned()?
                }
                Value::Tuple(items) => {
                    let index = self.peek_int(index, f)?;
                    items.get(item_place(index, items.len())?).cloned()?
                }
                Value::Dict(dict) => {
                    let Lookup::At(place) = self.peek_key(&dict.borrow().map, index, f) else { return None };
                    dict.borrow().map.get_index(place)?.1.clone()
                }
                Value::Str(text) => {
                    let place = item_place(self.peek_int(index, f)?, text.len())?;
                    let (true, _) = super::strindex::shape(text) else { return None };
                    Value::str(text.get(place..=place)?)
                }
                _ => return None,
            };
            feedback!("subscript {} at hand", shape!(object));
            Some(item)
        })
    }

    /// Replaces an item of a list at hand, taking `value`.
    fn replace_item(&self, object: &Expr, index: &Expr, value: &mut Option<Value>, f: &Frame) -> Option<()> {
        self.peek_hand(object, f, |object| match object {
            Value::List(items) => {
                let nested = (!matches!(index, Expr::Const(_) | Expr::Name(_))).then(|| self.peek_int(index, f)).flatten();
                if !matches!(index, Expr::Const(_) | Expr::Name(_)) && nested.is_none() {
                    return None;
                }
                let mut items = items.borrow_mut();
                let index = nested.or_else(|| self.peek_int(index, f))?;
                let place = item_place(index, items.len())?;
                let slot = items.get_mut(place)?;
                *slot = value.take()?;
                Some(())
            }
            Value::Dict(dict) => self.with_key(index, f, |key| {
                dict.borrow_mut().map.set(key, value.take()?);
                Some(())
            }),
            _ => None,
        })
    }

    /// Gives `look` the value of `key` if that is an integer or a string at hand.
    #[inline]
    fn with_key<T>(&self, key: &Expr, f: &Frame, look: impl FnOnce(&KeyRef<'_>) -> Option<T>) -> Option<T> {
        if matches!(key, Expr::Bin(..)) {
            return look(&KeyRef(&Value::Int(self.peek_int(key, f)?)));
        }
        if matches!(key, Expr::Sub(..)) {
            let key = self.peek_value(key, f)?;
            return if matches!(key, Value::Int(_) | Value::Str(_)) { look(&KeyRef(&key)) } else { None };
        }
        self.peek(key, f, |key| if matches!(key, Value::Int(_) | Value::Str(_)) { look(&KeyRef(key)) } else { None })
    }

    /// A method of a dict or set at hand that takes an integer or a string at hand, if it does
    /// not fail. A default has to be a constant or a variable.
    #[inline]
    fn keyed_value(&self, object: &Value, quick: Quick, args: &[Arg], f: &Frame) -> Option<Value> {
        if matches!(object, Value::Instance(_) | Value::Class(_) | Value::Module(_) | Value::List(_)) {
            return None;
        }
        if let Value::Str(text) = object {
            return self.peek_search(text, quick, args, f);
        }
        let [Arg::Pos(key), rest @ ..] = args else { return None };
        let default = match rest {
            [] => None,
            [Arg::Pos(default @ (Expr::Const(_) | Expr::Name(_)))] => {
                Some(self.peek(default, f, |value| Some(value.clone()))?)
            }
            _ => return None,
        };
        match (object, quick) {
            (Value::Dict(dict), Quick::Get) => self.with_key(key, f, |key| {
                let dict = dict.borrow();
                Some(dict.map.get(key).cloned().or(default).unwrap_or(Value::None))
            }),
            (Value::Dict(dict), Quick::Pop) => {
                self.with_key(key, f, |key| dict.borrow_mut().map.remove(key).or(default))
            }
            (Value::Set(set), Quick::Add) if default.is_none() => self.with_key(key, f, |key| {
                set.borrow_mut().insert(Key(key.0.clone()));
                Some(Value::None)
            }),
            (Value::Set(set), Quick::Discard | Quick::Remove) if default.is_none() => self.with_key(key, f, |key| {
                let found = set.borrow_mut().remove(key);
                (found || quick == Quick::Discard).then_some(Value::None)
            }),
            _ => None,
        }
    }

    /// What `text.find(part, start, end)` and its like return where all of it is at hand.
    fn peek_search(&self, text: &Text, quick: Quick, args: &[Arg], f: &Frame) -> Option<Value> {
        let [Arg::Pos(part), bounds @ ..] = args else { return None };
        let anywhere = bounds.is_empty() && matches!(quick, Quick::StartsWith | Quick::EndsWith | Quick::Count);
        if bounds.len() > 2 || !(anywhere || text.is_ascii()) {
            return None;
        }
        let mut range = [0, text.len()];
        for (slot, bound) in range.iter_mut().zip(bounds) {
            let Arg::Pos(bound) = bound else { return None };
            *slot = usize::try_from(self.peek_int(bound, f)?).ok()?;
        }
        let [start, end] = range;
        let hay = text.as_bytes().get(start..end.min(text.len()))?;
        self.peek(part, f, |part| match part {
            Value::Str(part) => super::strings::quick_search(quick, hay, start, part.as_bytes()),
            _ => None,
        })
    }

    /// Deletes an item of a dict at hand by a key at hand, if it is there.
    fn delete_item(&self, object: &Expr, index: &Expr, f: &Frame) -> Option<()> {
        self.peek(object, f, |object| {
            let Value::Dict(dict) = object else { return None };
            self.with_key(index, f, |key| dict.borrow_mut().map.remove(key)).map(|_| ())
        })
    }

    /// The exception being handled, which is the context of one raised now.
    pub(super) fn handled(&self) -> Option<Rc<ExcObj>> {
        self.handling.last().cloned()
    }

    /// Records where a new exception was raised and which one was being handled then.
    pub(super) fn record(&self, exc: &Rc<ExcObj>) {
        if !exc.traceback.borrow().is_empty() {
            return;
        }
        exc.traceback.borrow_mut().clone_from(&self.stack);
        if let Some(current) = self.handling.last()
            && !Rc::ptr_eq(current, exc)
            && exc.context.borrow().is_none()
        {
            *exc.context.borrow_mut() = Some(current.clone());
        }
    }

    /// Starts handling an exception in the current frame, where its traceback now begins.
    pub(super) fn handle(&mut self, exc: &Rc<ExcObj>) {
        let mut traceback = exc.traceback.borrow_mut();
        let outer = self.stack.len().saturating_sub(1).min(traceback.len());
        traceback.drain(..outer);
        drop(traceback);
        exc.drop_frames(outer);
        self.handling.push(exc.clone());
    }

    /// An exception raised again: below `frames` of the current ones comes the traceback it had.
    pub(super) fn raise_again(&self, exc: &Rc<ExcObj>, frames: usize) {
        let mut traceback = exc.traceback.borrow_mut();
        if !traceback.is_empty() {
            let outer = self.stack.get(..frames).unwrap_or_default();
            traceback.splice(..0, outer.iter().copied());
            exc.add_frames(outer.len());
        }
    }

    pub(super) fn line(&self) -> u32 {
        self.stack.last().map_or(0, |(_, line)| *line)
    }

    /// The line the current frame runs.
    pub(super) fn set_line(&mut self, line: u32) {
        if let Some(top) = self.stack.last_mut() {
            top.1 = line;
        }
    }

    /// Runs the statements that are short and frequent without the frame of the others.
    #[inline]
    pub fn stmt(&mut self, stmt: &Stmt, f: &mut Frame) -> R<Flow> {
        match &stmt.kind {
            StmtKind::Return(Some(value)) => {
                self.set_line(stmt.line);
                self.eval(value, f).map(Flow::Return)
            }
            StmtKind::Return(None) => Ok(Flow::Return(Value::None)),
            StmtKind::Expr(value) => {
                self.set_line(stmt.line);
                self.eval(value, f).map(|_| Flow::Normal)
            }
            StmtKind::If(cond, body, orelse) => {
                self.set_line(stmt.line);
                let body = if self.test(cond, f)? { body } else { orelse };
                if body.is_empty() { Ok(Flow::Normal) } else { self.block(body, f) }
            }
            StmtKind::Assign(targets, value) if let [target] = targets.as_slice() => {
                if matches!(target, Expr::Sub(..)) && self.simple_update(stmt, f).is_some() {
                    return Ok(Flow::Normal);
                }
                self.set_line(stmt.line);
                if let (Expr::Tuple(targets), Expr::Tuple(values)) = (target, value)
                    && let Some(result) = self.assign_side_by_side(targets, values, f)
                {
                    return result.map(|()| Flow::Normal);
                }
                if let (Expr::Name(name), Expr::Bin(BinOp::Add, left, right)) = (target, value)
                    && let Expr::Name(added) = &**left
                    && added.var.get() == name.var.get()
                    && let Some(text) = self.peek_name(name, f, |held| match held {
                        Value::Str(text) => Some(text.clone()),
                        _ => None,
                    })
                {
                    let result = match self.eval(right, f)? {
                        Value::Str(more) => return self.append_text(name, text, more, f).map(|()| Flow::Normal),
                        other => self.binop(BinOp::Add, Value::Str(text), other)?,
                    };
                    self.store(name, result, f);
                    return Ok(Flow::Normal);
                }
                let simple_json_arg = |expr: &Expr| -> bool {
                    match expr {
                        Expr::Call(_, args, _) => match args.as_slice() {
                            [Arg::Pos(Expr::Name(_))] => true,
                            [Arg::Pos(Expr::Call(callee, inner, _))] => {
                                inner.is_empty()
                                    && matches!(callee.as_ref(), Expr::Attr(recv, _) if matches!(recv.as_ref(), Expr::Name(_)))
                            }
                            _ => false,
                        },
                        _ => false,
                    }
                };
                let value = if !self.json_subsets.is_empty()
                    && let Some(keys) = self.json_subsets.get(&std::ptr::from_ref(stmt).addr()).cloned()
                    && simple_json_arg(value)
                {
                    let prev = self.active_json_keys.replace(keys);
                    let res = self.eval(value, f);
                    self.active_json_keys = prev;
                    res?
                } else {
                    self.eval(value, f)?
                };
                self.assign(target, value, f).map(|()| Flow::Normal)
            }
            StmtKind::AugAssign(..) | StmtKind::Try { .. } if self.simple_update(stmt, f).is_some() => Ok(Flow::Normal),
            StmtKind::Pass => Ok(Flow::Normal),
            StmtKind::Continue => Ok(Flow::Continue),
            StmtKind::Break => Ok(Flow::Break),
            StmtKind::Yield { targets, value, from } => {
                self.set_line(stmt.line);
                let Some(sent) = self.yield_into(value.as_ref(), *from, f)? else {
                    return Ok(Flow::Return(Value::None));
                };
                targets.iter().try_for_each(|target| self.assign(target, sent.clone(), f))?;
                Ok(Flow::Normal)
            }
            _ => self.other_stmt(stmt, f),
        }
    }

    #[inline(never)]
    fn other_stmt(&mut self, stmt: &Stmt, f: &mut Frame) -> R<Flow> {
        self.set_line(stmt.line);
        match &stmt.kind {
            StmtKind::Assign(targets, value) => self.assign_stmt(targets, value, f)?,
            StmtKind::AugAssign(target, op, value) => self.aug_assign(target, *op, value, f)?,
            StmtKind::AnnAssign(target, Some(value), _) => {
                let value = self.eval(value, f)?;
                self.assign(target, value, f)?;
            }
            StmtKind::While(cond, body, orelse) => {
                return self.while_loop(stmt, cond, body, orelse, f);
            }
            StmtKind::For(target, iter, body, orelse) => {
                let blocks = (body.as_slice(), orelse.as_slice());
                return match self.loop_source(iter, f)? {
                    LoopSource::SplitLines(text) => self.line_loop(stmt, target, &text, blocks, f),
                    LoopSource::Iterable(Value::Range(range)) => self.range_loop(stmt, target, *range, blocks, f),
                    LoopSource::Iterable(Value::List(items)) => self.list_loop(stmt, target, &items, blocks, f),
                    LoopSource::Iterable(Value::Dict(dict)) if matches!(dict.borrow().kind, DictKind::Plain) => {
                        self.dict_loop(stmt, target, &dict, ViewKind::Keys, blocks, f)
                    }
                    LoopSource::Iterable(value) => {
                        if matches!(iter, Expr::Call(..)) {
                            if let Some(flow) = self.try_jsonl_file_loop(stmt, target, &value, body, orelse, f) {
                                return flow;
                            }
                            self.try_attach_glob_skip_parts(target, &value, body, f);
                        }
                        if let Value::Obj(object) = &value
                            && let Obj::DictView(kind, dict) = &**object
                            && matches!(dict.borrow().kind, DictKind::Plain)
                        {
                            return self.dict_loop(stmt, target, dict, *kind, blocks, f);
                        }
                        self.for_stmt(stmt, target, value, blocks, f)
                    }
                };
            }
            StmtKind::Match(subject, cases) => {
                let case = self.matching_case(subject, cases, f)?.and_then(|at| cases.get(at));
                return case.map_or(Ok(Flow::Normal), |case| self.block(&case.body, f));
            }
            StmtKind::Return(_)
            | StmtKind::Expr(_)
            | StmtKind::If(..)
            | StmtKind::Pass
            | StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Yield { .. } => return self.stmt(stmt, f),
            StmtKind::Raise(exc, cause) => {
                return Err(self.raise(exc.as_ref(), cause.as_ref(), f)?);
            }
            StmtKind::Try { body, handlers, orelse, finally } => {
                return self.try_stmt(body, handlers, orelse, finally, f);
            }
            StmtKind::With(items, body) => return self.with_stmt(items, body, f),
            StmtKind::Def(name, def, decorators) => {
                let func = self.decorated_function(def, decorators, f)?;
                self.store(name, func, f);
            }
            StmtKind::Class(name, def) => {
                let class = super::classes::define_class(self, def, f)?;
                self.store(name, class, f);
            }
            StmtKind::Import(names, lazy) => {
                for (module, bound, full) in names {
                    if *lazy && let Some(value) = self.import_lazily(module)? {
                        self.store(bound, value, f);
                        continue;
                    }
                    let whole = self.import(module)?;
                    let value = match module.split_once('.') {
                        Some((head, _)) if !full => self.import(head)?,
                        Some((head, rest)) => self.imported_as(head, rest, whole)?,
                        None => whole,
                    };
                    self.store(bound, value, f);
                }
            }
            StmtKind::ImportFrom(module, names) => self.import_from(module, names, f)?,
            StmtKind::Del(targets) => {
                for target in targets {
                    self.del_target(target, f)?;
                }
            }
            StmtKind::Assert(test, msg) if !self.optimize => {
                if !self.test(test, f)? {
                    let args = match msg {
                        Some(m) => vec![self.eval(m, f)?],
                        None => Vec::new(),
                    };
                    self.set_line(stmt.line);
                    return Err(py_error(ExcKind::AssertionError, args, true));
                }
            }
            StmtKind::Global(_) | StmtKind::Nonlocal(_) | StmtKind::AnnAssign(_, None, _) | StmtKind::Assert(..) => {}
        }
        Ok(Flow::Normal)
    }

    fn import_from(&mut self, module: &str, names: &[(Text, Name)], f: &mut Frame) -> R<()> {
        let value = self.import(module)?;
        if names.first().is_some_and(|(attr, _)| attr.is_empty()) {
            for (_, bound) in names {
                if let Some(item) = self.star_member(module, &bound.id)? {
                    self.store(bound, item, f);
                }
            }
            return self.all_known(module, names);
        }
        self.import_submodules(module, names.iter().map(|(name, _)| &**name))?;
        for (attr, bound) in names {
            let item = self.import_member(&value, attr)?;
            self.store(bound, item, f);
        }
        Ok(())
    }

    fn while_loop(&mut self, stmt: &Stmt, cond: &Expr, body: &[Stmt], orelse: &[Stmt], f: &mut Frame) -> R<Flow> {
        let mut count = 0;
        loop {
            if let Some(visit) = super::native::Visit::after(count)
                && let Some(result) = self.run_compiled(stmt, f, None, visit)
            {
                return result;
            }
            count = count.saturating_add(1);
            self.set_line(stmt.line);
            if !self.test(cond, f)? {
                return self.block(orelse, f);
            }
            match self.block(body, f)? {
                Flow::Break => return Ok(Flow::Normal),
                result @ Flow::Return(_) => return Ok(result),
                _ => {}
            }
        }
    }

    fn range_loop(
        &mut self,
        stmt: &Stmt,
        target: &Expr,
        (mut cur, end, step): (i64, i64, i64),
        (body, orelse): (&[Stmt], &[Stmt]),
        f: &mut Frame,
    ) -> R<Flow> {
        let mut count = 0;
        let local = match target {
            Expr::Name(name) if let Var::Local(slot) = name.var.get() => Some(slot_index(slot)),
            _ => None,
        };
        while range_active(cur, end, step) {
            if let Some(visit) = super::native::Visit::after(count) {
                let mut iter = Iter::Range(cur, end, step);
                if let Some(result) = self.run_compiled(stmt, f, Some(&mut iter), visit) {
                    return result;
                }
                if let Iter::Range(next, ..) = iter {
                    cur = next;
                }
                if !range_active(cur, end, step) {
                    break;
                }
            }
            count = count.saturating_add(1);
            self.set_line(stmt.line);
            if let Some(Value::Int(counter)) = local.and_then(|slot| f.slots.get_mut(slot)) {
                *counter = cur;
            } else {
                self.assign(target, Value::Int(cur), f)?;
            }
            match self.block(body, f)? {
                Flow::Break => return Ok(Flow::Normal),
                result @ Flow::Return(_) => return Ok(result),
                _ => {}
            }
            let Some(next) = cur.checked_add(step) else { break };
            cur = next;
        }
        self.block(orelse, f)
    }

    /// The generator in a local variable that nothing reads after this, moved out of there.
    fn last_use(expr: &Expr, f: &mut Frame) -> Option<Value> {
        let Expr::Name(name) = expr else { return None };
        let (true, Var::Local(slot)) = (name.only.get(), name.var.get()) else { return None };
        let held = f.slots.get_mut(slot_index(slot))?;
        let Value::Iter(iter) = held else { return None };
        let plain = iter.try_borrow().is_ok_and(|iter| match &*iter {
            Iter::Function(generator) => generator.is_plain(),
            Iter::Gen(_) => true,
            _ => false,
        });
        plain.then(|| std::mem::replace(held, Value::Undef))
    }

    /// Only a private result from the built-in str method may skip building the list.
    /// Evaluate receivers exactly once, including instances with custom methods.
    fn loop_source(&mut self, expr: &Expr, f: &mut Frame) -> R<LoopSource> {
        if let Some(generator) = Self::last_use(expr, f) {
            return Ok(LoopSource::Iterable(generator));
        }
        if let Expr::Call(method, args, line) = expr
            && args.is_empty()
            && let Expr::Attr(obj, attr) = &**method
            && &*attr.id == "splitlines"
        {
            let receiver = self.eval(obj, f)?;
            feedback!("method {}.splitlines", shape!(&receiver));
            if let Value::Str(text) = receiver {
                return Ok(LoopSource::SplitLines(text));
            }
            return self.eval_method(receiver, attr, args, *line, f).map(LoopSource::Iterable);
        }
        if let Expr::Set(items) = expr {
            return Ok(LoopSource::Iterable(Value::set(self.eval_set(items, true, f)?)));
        }
        self.eval(expr, f).map(LoopSource::Iterable)
    }

    fn line_loop(
        &mut self,
        stmt: &Stmt,
        target: &Expr,
        text: &Text,
        blocks: (&[Stmt], &[Stmt]),
        f: &mut Frame,
    ) -> R<Flow> {
        let line = stmt.line;
        if super::native::abandoned(stmt) {
            return self.lines_from(line, target, text, 0, blocks, f);
        }
        let (body, orelse) = blocks;
        let mut at = 0;
        let mut count = 0;
        loop {
            if super::native::abandoned(stmt) {
                return self.lines_from(line, target, text, at, blocks, f);
            }
            if let Some(visit) = super::native::Visit::after(count) {
                let mut iter = Iter::TextLines(text.clone(), at);
                if let Some(result) = self.run_compiled(stmt, f, Some(&mut iter), visit) {
                    return result;
                }
                let Iter::TextLines(_, next) = iter else { return unsupported("line cursor") };
                at = next;
                if super::native::abandoned(stmt) {
                    return self.lines_from(line, target, text, at, blocks, f);
                }
            }
            let Some((part, next)) = super::strings::next_line(text, at) else {
                return self.block(orelse, f);
            };
            count = count.saturating_add(1);
            at = next;
            self.set_line(line);
            self.assign(target, Value::str(part), f)?;
            match self.block(body, f)? {
                Flow::Break => return Ok(Flow::Normal),
                result @ Flow::Return(_) => return Ok(result),
                _ => {}
            }
        }
    }

    /// The lines from byte `at` on, scanned the same way as `str.splitlines()`.
    fn lines_from(
        &mut self,
        line: u32,
        target: &Expr,
        text: &str,
        at: usize,
        (body, orelse): (&[Stmt], &[Stmt]),
        f: &mut Frame,
    ) -> R<Flow> {
        let flow = super::strings::try_visit_lines_from(text, at, false, |part| {
            self.set_line(line);
            match self.assign(target, Value::str(part), f).and_then(|()| self.block(body, f)) {
                Ok(Flow::Normal | Flow::Continue) => ControlFlow::Continue(()),
                Ok(Flow::Break) => ControlFlow::Break(Ok(Flow::Normal)),
                exit => ControlFlow::Break(exit),
            }
        });
        flow.break_value().unwrap_or_else(|| self.block(orelse, f))
    }

    /// A `for` over a list, which reads the length on every iteration like the list iterator.
    fn list_loop(
        &mut self,
        stmt: &Stmt,
        target: &Expr,
        items: &Rc<RefCell<ListItems>>,
        (body, orelse): (&[Stmt], &[Stmt]),
        f: &mut Frame,
    ) -> R<Flow> {
        let (mut at, mut count) = (0, 0);
        loop {
            if let Some(visit) = super::native::Visit::after(count) {
                let mut iter = Iter::List(items.clone(), at);
                if let Some(result) = self.run_compiled(stmt, f, Some(&mut iter), visit) {
                    return result;
                }
                if let Iter::List(_, next) = iter {
                    at = next;
                }
            }
            count = count.saturating_add(1);
            let Some(item) = items.borrow().get(at).cloned() else { break };
            at = at.saturating_add(1);
            self.set_line(stmt.line);
            self.assign(target, item, f)?;
            match self.block(body, f)? {
                Flow::Break => return Ok(Flow::Normal),
                result @ Flow::Return(_) => return Ok(result),
                _ => {}
            }
        }
        self.block(orelse, f)
    }

    /// A loop over a plain dict or one of its views, without building an iterator object.
    fn dict_loop(
        &mut self,
        stmt: &Stmt,
        target: &Expr,
        dict: &Rc<RefCell<Dict>>,
        kind: ViewKind,
        (body, orelse): (&[Stmt], &[Stmt]),
        f: &mut Frame,
    ) -> R<Flow> {
        let (mut at, mut count) = (0, 0);
        let mut seen = dict.borrow().map.seen();
        loop {
            if let Some(visit) = super::native::Visit::after(count) {
                let mut iter = Iter::Dict(dict.clone(), at, seen, kind);
                if let Some(result) = self.run_compiled(stmt, f, Some(&mut iter), visit) {
                    return result;
                }
                if let Iter::Dict(_, next, next_seen, _) = iter {
                    at = next;
                    seen = next_seen;
                }
            }
            count = count.saturating_add(1);
            let next = {
                let held = dict.borrow();
                if held.map.seen() != seen {
                    dict_changed::<()>(&held, &mut seen)?;
                }
                held.map.next_from(at).map(|(next, key, value)| (next, key.0.clone(), value.clone()))
            };
            let Some((next, key, value)) = next else { break };
            at = next;
            self.set_line(stmt.line);
            match (kind, target) {
                (ViewKind::Items, Expr::Tuple(targets) | Expr::List(targets))
                    if targets.len() == 2 && !targets.iter().any(|target| matches!(target, Expr::Starred(_))) =>
                {
                    if let [first, second] = targets.as_slice() {
                        self.assign(first, key, f)?;
                        self.assign(second, value, f)?;
                    } else {
                        self.assign(target, Value::tuple(vec![key, value]), f)?;
                    }
                }
                (ViewKind::Values, _) => self.assign(target, value, f)?,
                (ViewKind::Items, _) => self.assign(target, Value::tuple(vec![key, value]), f)?,
                (ViewKind::Keys, _) => self.assign(target, key, f)?,
            }
            match self.block(body, f)? {
                Flow::Break => return Ok(Flow::Normal),
                result @ Flow::Return(_) => return Ok(result),
                _ => {}
            }
        }
        self.block(orelse, f)
    }

    /// Zero-copy, parallel pre-scanned JSONL loop for `for line in <file_call>: obj = json.loads(line); ...`.
    /// Validates skipped JSON subtrees in parallel across the persistent worker pool and avoids
    /// per-line `String`/`Text` allocation while preserving exact `CPython` output and errors.
    /// Recognizes `if any(seg in target.parts for seg in ("a", "b", ...)): continue` as the
    /// first statement of a `for target in path.glob(...)` loop and attaches monotonic subtree
    /// pruning to the [`super::fs::GlobWalk`] iterator.
    fn try_attach_glob_skip_parts(&self, target: &Expr, value: &Value, body: &[Stmt], f: &Frame) {
        let Expr::Name(loop_var) = target else { return };
        let Value::Iter(cell) = value else { return };
        let Some(first) = body.first() else { return };
        let StmtKind::If(cond, then_body, else_body) = &first.kind else { return };
        if !else_body.is_empty() || !matches!(then_body.as_slice(), [Stmt { kind: StmtKind::Continue, .. }]) {
            return;
        }
        let Expr::Call(callee, args, _) = cond else { return };
        let Expr::Name(any_name) = callee.as_ref() else { return };
        if any_name.id.as_ref() != "any" {
            return;
        }
        if self.peek_name(any_name, f, |v| matches!(v, Value::Builtin(_)).then_some(())).is_none() {
            return;
        }
        let [Arg::Pos(Expr::Comp(comp))] = args.as_slice() else { return };
        if comp.kind != CompKind::Gen {
            return;
        }
        let [clause] = comp.fors.as_slice() else { return };
        if !clause.ifs.is_empty() {
            return;
        }
        let Expr::Name(seg_var) = &clause.target else { return };
        let Expr::Compare(left, ops) = &comp.elt else { return };
        if !matches!(left.as_ref(), Expr::Name(n) if n.id == seg_var.id) {
            return;
        }
        let [(CmpOp::In, Expr::Attr(parts_recv, parts_attr))] = ops.as_slice() else { return };
        if parts_attr.id.as_ref() != "parts" || !matches!(parts_recv.as_ref(), Expr::Name(n) if n.id == loop_var.id) {
            return;
        }
        let (Expr::List(elts) | Expr::Tuple(elts) | Expr::Set(elts)) = &clause.iter else { return };
        let mut skip = Vec::with_capacity(elts.len());
        for elt in elts {
            let Expr::Const(Value::Str(s)) = elt else { return };
            if s.is_empty() || s.contains('/') || matches!(s.as_ref(), "." | "..") {
                return;
            }
            skip.push(s.as_bytes().to_vec().into_boxed_slice());
        }
        if let Ok(mut iter) = cell.try_borrow_mut()
            && let Iter::Glob(walk) = &mut *iter
        {
            walk.set_skip_parts(skip);
        }
    }

    fn try_jsonl_file_loop(
        &mut self,
        stmt: &Stmt,
        target: &Expr,
        value: &Value,
        body: &[Stmt],
        orelse: &[Stmt],
        f: &mut Frame,
    ) -> Option<R<Flow>> {
        let Expr::Name(line_var) = target else { return None };
        let Value::Obj(file_obj) = value else { return None };
        if !matches!(&**file_obj, Obj::File(_)) {
            return None;
        }
        let matched = super::json::match_jsonl_loop(body, &line_var.id, &self.json_subsets)?;
        // When `line_var` is a global, ensure no user-defined functions or classes exist that
        // could observe the unmaterialized global via a custom dunder method.
        if matches!(self.module_defs, ModuleDefs::Present) && !matches!(line_var.var.get(), Var::Local(_)) {
            return None;
        }
        self.peek_name(matched.mod_name, f, |v| matches!(v, Value::Module(m) if **m == "json").then_some(()))?;
        for builtin in &matched.safe_builtins {
            self.peek_name(builtin, f, |v| matches!(v, Value::Builtin(_)).then_some(()))?;
        }
        let (data, start_pos, check_utf8, reject_cr) = super::fs::take_text_data_for_scan(file_obj)?;
        let Some(chunks) = super::json::prescan_jsonl(&data, start_pos, &matched.plan, check_utf8, reject_cr) else {
            super::fs::restore_text_data(file_obj, data, start_pos);
            return None;
        };
        let mut jsonl = super::json::ActiveJsonl {
            data,
            chunks,
            chunk_idx: 0,
            line_idx: 0,
            plan: matched.plan.clone(),
            last_dict_cap: std::cell::Cell::new(6),
        };
        let mut last_line: Option<(usize, usize)> = None;
        let mut final_pos = start_pos;
        let outcome = (|| -> R<Flow> {
            while jsonl.advance() {
                self.set_line(stmt.line);
                if let Some(cur) = jsonl.current_line() {
                    let ls = usize::try_from(cur.line_start).unwrap_or(0);
                    let le = usize::try_from(cur.line_end).unwrap_or(0);
                    last_line = Some((ls, le));
                    final_pos = le;
                }
                self.set_line(matched.load_line);
                if jsonl.current_line_is_fallback()
                    && let Some(line_text) = jsonl.current_line_str()
                {
                    self.store(line_var, Value::str(line_text), f);
                }
                let decoded = jsonl.decode_current()?;
                self.assign(matched.obj_target, decoded, f)?;
                jsonl.line_idx = jsonl.line_idx.saturating_add(1);
                match self.block(matched.rest, f)? {
                    Flow::Break => return Ok(Flow::Normal),
                    result @ Flow::Return(_) => return Ok(result),
                    _ => {}
                }
            }
            self.block(orelse, f)
        })();
        if let Some((ls, le)) = last_line
            && let Some(slice) = jsonl.data.get(ls..le)
            && let Ok(text) = std::str::from_utf8(slice)
        {
            self.store(line_var, Value::str(text), f);
        }
        super::fs::restore_text_data(file_obj, jsonl.data, final_pos);
        Some(outcome)
    }

    fn for_stmt(
        &mut self,
        stmt: &Stmt,
        target: &Expr,
        iterable: Value,
        (body, orelse): (&[Stmt], &[Stmt]),
        f: &mut Frame,
    ) -> R<Flow> {
        feedback!("for {}", shape!(&iterable));
        let mut it = self.cursor(iterable)?;
        let result = self.for_items(stmt, target, &mut it, (body, orelse), f);
        if generator::any_waits() { self.give_up(&it, result) } else { result }
    }

    #[inline]
    fn for_items(
        &mut self,
        stmt: &Stmt,
        target: &Expr,
        it: &mut Cursor,
        (body, orelse): (&[Stmt], &[Stmt]),
        f: &mut Frame,
    ) -> R<Flow> {
        if let Some(source) = it.shared()
            && let Some(result) = self.loop_into(stmt, target, source, (body, orelse), f)
        {
            return result;
        }
        let mut count = 0;
        loop {
            if let Some(visit) = super::native::Visit::after(count)
                && let Some(iter) = it.private()
                && let Some(result) = self.run_compiled(stmt, f, Some(iter), visit)
            {
                return result;
            }
            count = count.saturating_add(1);
            self.set_line(stmt.line);
            if !it.bind(self, target, f)? {
                break;
            }
            match self.block(body, f)? {
                Flow::Break => return Ok(Flow::Normal),
                result @ Flow::Return(_) => return Ok(result),
                _ => {}
            }
        }
        self.block(orelse, f)
    }

    fn raise(&mut self, exc: Option<&Expr>, cause: Option<&Expr>, f: &mut Frame) -> R<Ex> {
        let Some(exc) = exc else {
            let Some(current) = self.handled() else {
                return Ok(Self::exc(ExcKind::RuntimeError, "No active exception to reraise"));
            };
            // The frame of a bare `raise` is not shown again.
            self.raise_again(&current, self.stack.len().saturating_sub(1));
            return Ok(Ex::Py(current));
        };
        let line = self.line();
        let value = self.eval(exc, f)?;
        let obj = self.normalize_exception(value)?;
        if let Some(cause) = cause {
            let cause = self.eval(cause, f)?;
            let cause = match cause {
                Value::None => None,
                Value::Exc(_) | Value::ExcType(_) => Some(self.normalize_exception(cause)?),
                Value::Class(ref class) if class.exc_base.is_some() => Some(self.normalize_exception(cause)?),
                _ => return Err(Self::type_error("exception causes must derive from BaseException")),
            };
            *obj.cause.borrow_mut() = cause;
            obj.suppress_context.set(true);
        }
        if let Some(current) = self.handling.last()
            && !Rc::ptr_eq(current, &obj)
        {
            *obj.context.borrow_mut() = Some(current.clone());
        }
        // The calls that made the exception may stand on later lines.
        self.set_line(line);
        self.raise_again(&obj, self.stack.len());
        Ok(Ex::Py(obj))
    }

    pub(super) fn normalize_exception(&mut self, value: Value) -> R<Rc<ExcObj>> {
        match value {
            Value::Exc(e) => Ok(e),
            Value::ExcType(kind) if kind.is_subclass(ExcKind::SyntaxError) => {
                unsupported("a SyntaxError without a message")
            }
            Value::ExcType(kind) => Ok(Rc::new(ExcObj::new(kind, Vec::new(), true))),
            Value::Class(c) if c.exc_base.is_some() => {
                match super::classes::instantiate(self, &c, Vec::new(), Vec::new())? {
                    Value::Exc(e) => Ok(e),
                    _ => unsupported("invalid exception constructor result"),
                }
            }
            _ => Err(Self::type_error("exceptions must derive from BaseException")),
        }
    }

    fn try_stmt(
        &mut self,
        body: &[Stmt],
        handlers: &[ExceptClause],
        orelse: &[Stmt],
        finally: &[Stmt],
        f: &mut Frame,
    ) -> R<Flow> {
        let mut result = self.block(body, f);
        if let Err(Ex::Py(exc)) = &result {
            let exc = exc.clone();
            if let Some(at) = self.handler(handlers, &exc, f)?
                && let Some(handler) = handlers.get(at)
            {
                let outcome = self.block(&handler.body, f);
                self.handling.pop();
                if let Some(name) = &handler.name {
                    self.store(name, Value::Undef, f);
                }
                result = outcome;
            }
        } else if matches!(result, Ok(Flow::Normal)) {
            result = self.block(orelse, f);
        }
        if matches!(result, Err(Ex::Unsupported(_))) || finally.is_empty() {
            return result;
        }
        let pending = match &result {
            Err(Ex::Py(e)) => Some(e.clone()),
            _ => None,
        };
        if let Some(e) = &pending {
            self.handle(e);
        }
        let final_flow = self.block(finally, f);
        if pending.is_some() {
            self.handling.pop();
        }
        match final_flow {
            Ok(Flow::Normal) => {
                if let Some(e) = &pending {
                    self.raise_again(e, self.stack.len().saturating_sub(1));
                }
                result
            }
            other => other,
        }
    }

    /// Finds the handler for an exception and starts handling it there.
    pub(super) fn handler(&mut self, handlers: &[ExceptClause], exc: &Rc<ExcObj>, f: &mut Frame) -> R<Option<usize>> {
        for (at, handler) in handlers.iter().enumerate() {
            if let Some(kind) = &handler.kind {
                let kind = self.eval(kind, f)?;
                if !Self::exception_matches(exc, &kind)? {
                    continue;
                }
            }
            if let Some(name) = &handler.name {
                self.store(name, Value::Exc(exc.clone()), f);
            }
            self.handle(exc);
            return Ok(Some(at));
        }
        Ok(None)
    }

    pub(super) fn exception_matches(exc: &Rc<ExcObj>, kind: &Value) -> R<bool> {
        match kind {
            Value::ExcType(k) => Ok(exc.kind.is_subclass(*k)),
            Value::Class(c) if c.exc_base.is_some() => Ok(super::classes::exception_class_matches(exc, c)),
            Value::Tuple(items) => {
                for item in items.iter() {
                    if Self::exception_matches(exc, item)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => unsupported("except clause with a non-builtin exception class"),
        }
    }

    fn with_stmt(&mut self, items: &[(Expr, Option<Expr>)], body: &[Stmt], f: &mut Frame) -> R<Flow> {
        let Some(((context, target), rest)) = items.split_first() else {
            return self.block(body, f);
        };
        let manager = self.eval(context, f)?;
        let line = self.line();
        let entered = self.enter_manager(&manager)?;
        let result = target.as_ref().map_or(Ok(()), |target| self.assign(target, entered, f));
        let result = result.and_then(|()| self.with_stmt(rest, body, f));
        self.leave_manager(&manager, result, line)
    }

    /// What a `with` statement assigns to its target.
    pub(super) fn enter_manager(&mut self, manager: &Value) -> R<Value> {
        match manager {
            Value::Obj(obj) if matches!(&**obj, Obj::File(_) | Obj::Stream(_) | Obj::Archive(_)) => Ok(manager.clone()),
            Value::Obj(obj) if let Obj::TempDir(dir) = &**obj => Ok(Value::Str(dir.name.clone())),
            Value::Obj(obj) if let Obj::CatchWarnings(catch) = &**obj => self.catch_warnings(catch),
            Value::Obj(obj) if let Obj::Context(context) = &**obj => self.enter_context(context),
            Value::Obj(obj) if let Obj::Extension(object) = &**obj => object.enter().map(|()| manager.clone()),
            Value::Iter(iter) if iter.borrow().type_name() == super::fs::SCAN => Ok(manager.clone()),
            Value::Instance(_) | Value::Exc(_)
                if super::classes::has_special(manager, "__exit__")
                    && let Some(entered) = super::classes::call_special(self, manager, "__enter__", [])? =>
            {
                Ok(entered)
            }
            Value::Instance(_) => Err(Self::exc_inexact(
                ExcKind::TypeError,
                format!("'{}' object does not support the context manager protocol", manager.type_name()),
            )),
            _ => unsupported(format!("context manager of type {}", manager.type_name())),
        }
    }

    /// Ends a `with` block on `line` that ended in `result`.
    pub(super) fn leave_manager(&mut self, manager: &Value, result: R<Flow>, line: u32) -> R<Flow> {
        if let Value::Iter(entries) = manager {
            *entries.borrow_mut() = Iter::Done(super::fs::SCAN);
            return result;
        }
        if let Value::Obj(obj) = manager {
            return match &**obj {
                Obj::TempDir(dir) if dir.delete => {
                    let cleaned = dir.cleanup();
                    if result.is_ok() { cleaned.and(result) } else { result }
                }
                Obj::CatchWarnings(catch) => {
                    self.restore_warnings(catch);
                    result
                }
                Obj::Context(context) => self.leave_context(context, result, line),
                Obj::Extension(object) => {
                    self.set_line(line);
                    object.leave(self, result.is_err())?;
                    result
                }
                _ => Self::leave_file(manager, result),
            };
        }
        match result {
            Err(Ex::Py(exc)) => {
                let kind = exc.class.as_ref().map_or(Value::ExcType(exc.kind), |class| Value::Class(class.clone()));
                self.handle(&exc);
                self.set_line(line);
                let details = [kind, Value::Exc(exc.clone()), Value::None];
                let suppress = super::classes::call_special(self, manager, "__exit__", details);
                self.handling.pop();
                let suppress = suppress?.unwrap_or(Value::None);
                if self.truthy(&suppress)? {
                    Ok(Flow::Normal)
                } else {
                    self.raise_again(&exc, self.stack.len().saturating_sub(1));
                    Err(Ex::Py(exc))
                }
            }
            Err(other) => Err(other),
            Ok(flow) => {
                self.set_line(line);
                super::classes::call_special(self, manager, "__exit__", [Value::None, Value::None, Value::None])?;
                Ok(flow)
            }
        }
    }

    /// Closes a file after a `with` block that ended in `result`.
    fn leave_file(manager: &Value, result: R<Flow>) -> R<Flow> {
        if let Value::Obj(obj) = manager
            && let Obj::Archive(archive) = &**obj
        {
            archive.close();
        }
        if let Value::Obj(obj) = manager
            && let Obj::File(file) = &**obj
        {
            let mut file = file.borrow_mut();
            if let Err(error) = super::modules::close_file(&mut file)
                && result.is_ok()
            {
                return Err(super::fs::file_error(&file, &error));
            }
        }
        result
    }

    fn decorated_function(&mut self, def: &Rc<FuncDef>, decorators: &[Expr], f: &mut Frame) -> R<Value> {
        let decorators = decorators.iter().map(|deco| self.eval(deco, f)).collect::<R<Vec<_>>>()?;
        let func = self.make_function(def, f)?;
        decorators.into_iter().rev().try_fold(func, |func, deco| self.call(deco, vec![func], Vec::new()))
    }

    pub fn make_function(&mut self, def: &Rc<FuncDef>, f: &mut Frame) -> R<Value> {
        let defaults = def
            .params
            .iter()
            .map(|param| param.default.as_ref().map(|expr| self.eval(expr, f)).transpose())
            .collect::<R<Vec<_>>>()?;
        let closure = Self::capture(&def.scope, f);
        Ok(Value::Func(Rc::new(Function {
            def: def.clone(),
            defaults,
            closure,
            owner: RefCell::new(None),
            wrapped: RefCell::new(None),
            attrs: RefCell::default(),
        })))
    }

    pub fn capture(scope: &ScopeInfo, f: &Frame) -> Closure {
        let captures = scope.captures.borrow();
        if captures.is_empty() {
            return Closure::default();
        }
        let cells = captures
            .iter()
            .map(|source| {
                match *source {
                    Var::Local(slot) => match f.slots.get(slot_index(slot)) {
                        Some(Value::Cell(cell)) => Some(cell),
                        _ => None,
                    },
                    Var::Free(index) => f.closure.get(slot_index(index)),
                    _ => None,
                }
                .cloned()
                .unwrap_or_else(|| Rc::new(RefCell::new(Value::Undef)))
            })
            .collect();
        Closure(Some(cells))
    }

    pub fn new_frame(scope: &ScopeInfo, closure: Closure) -> Frame {
        let mut frame = Frame::new(closure);
        Self::fill_slots(scope, &mut frame);
        frame
    }

    /// Adds the variables without a value yet, and moves those that inner scopes capture to cells.
    #[inline]
    fn fill_slots(scope: &ScopeInfo, frame: &mut Frame) {
        frame.reassigned = scope.reassigned.get();
        let needed = slot_index(scope.slots.get());
        if frame.slots.len() < needed {
            frame.slots.resize(needed, Value::Undef);
        }
        let cells = scope.cells.borrow();
        if cells.is_empty() {
            return;
        }
        for &cell in cells.iter() {
            if let Some(slot) = frame.slots.get_mut(slot_index(cell)) {
                let value = std::mem::replace(slot, Value::Undef);
                *slot = Value::Cell(Rc::new(RefCell::new(value)));
            }
        }
    }

    /// Calls a function of two arguments, as a special method of a user class is.
    pub(super) fn invoke_pair(&mut self, func: &Function, receiver: Value, arg: Value) -> R<Value> {
        let def = &func.def;
        if def.params.len() == 2 && def.positional == 2 && !def.collects() {
            let mut frame = Frame::new(func.closure.clone());
            frame.make_room(&def.scope);
            frame.slots.push(receiver);
            frame.slots.push(arg);
            return self.enter(func, &mut frame);
        }
        self.invoke(func, Some(receiver), [arg], Vec::new())
    }

    /// Calls a function with a receiver, if any, before its other arguments.
    pub(super) fn invoke(
        &mut self,
        func: &Function,
        receiver: Option<Value>,
        args: impl IntoIterator<Item = Value>,
        kwargs: Keywords,
    ) -> R<Value> {
        let args = args.into_iter();
        let mut frame = Frame::new(func.closure.clone());
        frame.make_room(&func.def.scope);
        let bound = receiver.is_some();
        if let Some(receiver) = receiver {
            frame.slots.push(receiver);
        }
        frame.slots.extend(args);
        self.invoke_frame(func, bound, &mut frame, kwargs)
    }

    fn invoke_frame(&mut self, func: &Function, bound: bool, frame: &mut Frame, kwargs: Keywords) -> R<Value> {
        let slots = &mut frame.slots;
        if !bound
            && kwargs.is_empty()
            && self.native.is_some()
            && let Some(result) = self.call_compiled(func, slots)
        {
            return result;
        }
        let def = &func.def;
        if slots.len() != def.params.len() || slots.len() != def.positional || def.collects() || !kwargs.is_empty() {
            self.bind_arguments(func, slots, kwargs)?;
        }
        self.enter(func, frame)
    }

    /// The result of a call with numbers and single characters alone, if the function is compiled for them.
    #[inline]
    fn call_compiled(&mut self, func: &Function, args: &[Value]) -> Option<R<Value>> {
        let scalar = |arg: &Value| match arg {
            Value::Int(_) | Value::Float(_) | Value::Bool(_) => true,
            Value::Str(text) => text.len() <= 1,
            _ => false,
        };
        if args.is_empty() || !args.iter().all(scalar) { None } else { super::native::call(self, func, args) }
    }

    /// Runs a function, its arguments at the start of the slots.
    #[inline]
    fn enter(&mut self, func: &Function, frame: &mut Frame) -> R<Value> {
        let def = &*func.def;
        if self.stack.len() >= MAX_DEPTH {
            return unsupported("recursion depth beyond the native limit");
        }
        let body = if let Some(body) = def.body.parsed() {
            body
        } else {
            self.parse_body(def)?;
            &*def.body
        };
        if def.scope.calls_super.get() {
            frame.owner = func.owner.borrow().as_ref().and_then(std::rc::Weak::upgrade);
        }
        Self::fill_slots(&def.scope, frame);
        if def.generator {
            let frame = std::mem::replace(frame, Frame::empty());
            return Ok(Self::make_iter(Iter::Function(Box::new(Generator::new(func.def.clone(), frame)))));
        }
        // Many a function only returns something.
        if let [stmt] = body
            && let StmtKind::Return(Some(value)) = &stmt.kind
            && !self.out.overflowed
        {
            self.stack.push((def.label, stmt.line));
            let result = self.eval(value, frame);
            let result = result.map_err(|error| self.leave(stmt, error));
            self.stack.pop();
            return result;
        }
        if !self.out.overflowed
            && let Some(result) = self.enter_if_return(def, body, frame)
        {
            return result;
        }
        self.stack.push((def.label, 0));
        let result = self.block(body, frame);
        self.stack.pop();
        match result? {
            Flow::Return(value) => Ok(value),
            _ => Ok(Value::None),
        }
    }

    /// A body that is an `if` with a single `return` in each branch it takes, as recursion often is.
    fn enter_if_return(&mut self, def: &FuncDef, body: &[Stmt], frame: &mut Frame) -> Option<R<Value>> {
        let (if_stmt, cond, then_stmt, then_val, else_stmt, else_val) = match body {
            [if_stmt, else_stmt] => {
                let StmtKind::If(cond, then, orelse) = &if_stmt.kind else { return None };
                if !orelse.is_empty() {
                    return None;
                }
                let [then_stmt] = then.as_slice() else { return None };
                let StmtKind::Return(Some(then_val)) = &then_stmt.kind else { return None };
                let StmtKind::Return(Some(else_val)) = &else_stmt.kind else { return None };
                (if_stmt, cond, then_stmt, then_val, else_stmt, else_val)
            }
            [if_stmt] => {
                let StmtKind::If(cond, then, orelse) = &if_stmt.kind else { return None };
                let [then_stmt] = then.as_slice() else { return None };
                let [else_stmt] = orelse.as_slice() else { return None };
                let StmtKind::Return(Some(then_val)) = &then_stmt.kind else { return None };
                let StmtKind::Return(Some(else_val)) = &else_stmt.kind else { return None };
                (if_stmt, cond, then_stmt, then_val, else_stmt, else_val)
            }
            _ => return None,
        };
        self.stack.push((def.label, if_stmt.line));
        self.set_line(if_stmt.line);
        let taken = self.test(cond, frame).map_err(|error| self.leave(if_stmt, error));
        let result = taken.and_then(|taken| {
            let (stmt, value) = if taken { (then_stmt, then_val) } else { (else_stmt, else_val) };
            self.set_line(stmt.line);
            self.eval(value, frame).map_err(|error| self.leave(stmt, error))
        });
        self.stack.pop();
        Some(result)
    }

    /// The arguments from `at` on, as the tuple for `*args`.
    fn take_rest(&self, slots: &mut Slots, at: usize) -> Shared<Value> {
        let rest = match slots.get_mut(at..) {
            None | Some([]) => return self.no_items.clone(),
            Some(rest) => rest.iter_mut().map(|value| std::mem::replace(value, Value::Undef)).collect(),
        };
        slots.truncate(at);
        rest
    }

    /// Fills the slots of all parameters, given the positional arguments at the start.
    fn bind_arguments(&self, func: &Function, slots: &mut Slots, kwargs: Keywords) -> R<()> {
        let def = &func.def;
        if slots.len() > def.positional && def.vararg.is_none() {
            return Err(Self::exc_inexact(
                ExcKind::TypeError,
                format!("{}() takes {} positional arguments but more were given", def.name, def.positional),
            ));
        }
        let rest = def.vararg.is_some().then(|| self.take_rest(slots, def.positional));
        let provided = slots.len();
        slots.resize(slot_index(def.scope.slots.get()), Value::Undef);
        let mut extra = Map::default();
        for (name, value) in kwargs {
            if let Some(index) = def.parameter(&name) {
                let slot = slots.get_mut(index).ok_or_else(|| Ex::Unsupported("invalid parameter slot".into()))?;
                if !matches!(slot, Value::Undef) {
                    return Err(Self::exc_inexact(
                        ExcKind::TypeError,
                        format!("{}() got multiple values for argument '{name}'", def.name),
                    ));
                }
                *slot = value;
            } else if def.kwarg.is_some() {
                extra.insert(Key(Value::Str(name)), value);
            } else {
                return Err(Self::exc_inexact(
                    ExcKind::TypeError,
                    format!("{}() got an unexpected keyword argument '{name}'", def.name),
                ));
            }
        }
        for (slot, (param, default)) in slots.iter_mut().zip(def.params.iter().zip(&func.defaults)).skip(provided) {
            if matches!(slot, Value::Undef) {
                let Some(value) = default else {
                    return Err(Self::exc_inexact(
                        ExcKind::TypeError,
                        format!("{}() missing required argument: '{}'", def.name, param.name.id),
                    ));
                };
                *slot = value.clone();
            }
        }
        let collected = rest.map(Value::Tuple).into_iter().chain(def.kwarg.is_some().then(|| Value::dict(extra)));
        for (slot, value) in slots.iter_mut().skip(def.params.len()).zip(collected) {
            *slot = value;
        }
        Ok(())
    }

    // -------------------------------------------------------------- assignment

    #[inline]
    pub fn assign(&mut self, target: &Expr, value: Value, f: &mut Frame) -> R<()> {
        if let Expr::Name(name) = target {
            self.store(name, value, f);
            return Ok(());
        }
        self.assign_part(target, value, f)
    }

    /// Assigns to what is not a name.
    fn assign_part(&mut self, target: &Expr, value: Value, f: &mut Frame) -> R<()> {
        match target {
            Expr::Tuple(items) | Expr::List(items) => self.unpack(items, &value, f),
            Expr::Sub(obj, index) => self.assign_sub(obj, index, value, f),
            Expr::Attr(obj, name) => self.assign_attr(obj, name, value, f),
            _ => unsupported("assignment target"),
        }
    }

    #[inline(never)]
    fn assign_sub(&mut self, obj: &Expr, index: &Expr, value: Value, f: &mut Frame) -> R<()> {
        let mut value = Some(value);
        self.replace_item(obj, index, &mut value, f);
        let Some(value) = value else { return Ok(()) };
        let obj = self.eval(obj, f)?;
        match self.eval_subscript(&obj, index, f)? {
            Subscript::Index(index) => self.set_item(&obj, index, value),
            Subscript::Slice((lo, hi, step)) => self.set_slice(&obj, lo, hi, step, &value),
        }
    }

    fn assign_attr(&mut self, obj: &Expr, name: &AttrName, mut value: Value, f: &mut Frame) -> R<()> {
        let written = self.peek(obj, f, |obj| match obj {
            Value::Instance(instance) => instance.write(name, &mut value),
            _ => None,
        });
        if written.is_some() {
            return Ok(());
        }
        let obj = self.eval(obj, f)?;
        self.write_attr(&obj, name, value)
    }

    fn unpack(&mut self, targets: &[Expr], value: &Value, f: &mut Frame) -> R<()> {
        match (value, targets) {
            (Value::Tuple(items), [a, b])
                if !matches!((a, b), (Expr::Starred(_), _) | (_, Expr::Starred(_)))
                    && let [x, y] = items.as_ref() =>
            {
                self.assign(a, x.clone(), f)?;
                return self.assign(b, y.clone(), f);
            }
            (Value::Tuple(items), [a, b, c])
                if !matches!(
                    (a, b, c),
                    (Expr::Starred(_), _, _) | (_, Expr::Starred(_), _) | (_, _, Expr::Starred(_))
                ) && let [x, y, z] = items.as_ref() =>
            {
                self.assign(a, x.clone(), f)?;
                self.assign(b, y.clone(), f)?;
                return self.assign(c, z.clone(), f);
            }
            (Value::List(list), [a, b]) if !matches!((a, b), (Expr::Starred(_), _) | (_, Expr::Starred(_))) => {
                let pair = {
                    let borrowed = list.borrow();
                    if let [x, y] = borrowed.as_slice() { Some((x.clone(), y.clone())) } else { None }
                };
                if let Some((x, y)) = pair {
                    self.assign(a, x, f)?;
                    return self.assign(b, y, f);
                }
            }
            _ => {}
        }
        self.unpack_slow(targets, value, f)
    }

    #[inline(never)]
    fn unpack_slow(&mut self, targets: &[Expr], value: &Value, f: &mut Frame) -> R<()> {
        let star = targets.iter().position(|target| matches!(target, Expr::Starred(_)));
        if let Value::Tuple(items) = value
            && star.is_none()
            && items.len() == targets.len()
        {
            return targets
                .iter()
                .zip(items.iter().cloned())
                .try_for_each(|(target, item)| self.assign(target, item, f));
        }
        if let Value::List(list) = value
            && star.is_none()
            && list.borrow().len() == targets.len()
        {
            let items: Items = list.borrow().iter().cloned().collect();
            return targets.iter().zip(items).try_for_each(|(target, item)| self.assign(target, item, f));
        }
        if not_iterable(value) {
            return Err(Self::type_error(format!("cannot unpack non-iterable {} object", value.type_name())));
        }
        let Some(star) = star else {
            // Others than these are asked for one item too many at most, and not for their length.
            let sized = matches!(value.type_name(), "list" | "tuple" | "dict");
            let items = if sized { self.collect_values(value)? } else { self.first(value, targets.len())? };
            if items.len() != targets.len() {
                let many = items.len() > targets.len();
                let amount = if many { "too many" } else { "not enough" };
                let got = if many && !sized { String::new() } else { format!(", got {}", items.len()) };
                return Err(Self::exc(
                    ExcKind::ValueError,
                    format!("{amount} values to unpack (expected {}{got})", targets.len()),
                ));
            }
            return targets.iter().zip(items).try_for_each(|(target, item)| self.assign(target, item, f));
        };
        let mut items = self.collect_values(value)?;
        let required = targets.len().saturating_sub(1);
        if items.len() < required {
            return Err(Self::exc(
                ExcKind::ValueError,
                format!("not enough values to unpack (expected at least {required}, got {})", items.len()),
            ));
        }
        let Some((head, [Expr::Starred(inner), tail @ ..])) = targets.split_at_checked(star) else {
            return unsupported("invalid starred assignment");
        };
        let suffix = items.split_off(items.len().saturating_sub(tail.len()));
        let middle = items.split_off(head.len());
        for (target, item) in head.iter().zip(items) {
            self.assign(target, item, f)?;
        }
        self.assign(inner, Value::list(middle), f)?;
        tail.iter().zip(suffix).try_for_each(|(target, item)| self.assign(target, item, f))
    }

    fn aug_assign(&mut self, target: &Expr, op: BinOp, value: &Expr, f: &mut Frame) -> R<()> {
        match target {
            Expr::Name(name) => {
                let current = self.load(name, f)?;
                let rhs = self.eval(value, f)?;
                let result = match (op, current, rhs) {
                    (BinOp::Add, Value::Str(text), Value::Str(more)) => return self.append_text(name, text, more, f),
                    (_, current, rhs) => self.inplace(op, current, rhs)?,
                };
                self.store(name, result, f);
            }
            Expr::Sub(obj, index) => {
                if self.update_item((obj, index), op, value, f).is_some() {
                    return Ok(());
                }
                let obj = self.eval(obj, f)?;
                if matches!(**index, Expr::Slice(..)) && !super::numpy::is_numbers(&obj) {
                    return unsupported("augmented slice assignment");
                }
                let index = self.eval(index, f)?;
                let current = self.get_item(&obj, &index)?;
                let rhs = self.eval(value, f)?;
                let result = match (op, current, rhs) {
                    (BinOp::Add, Value::Str(text), Value::Str(more)) => {
                        let Some(text) = grow_item(&obj, &index, text, &more) else { return Ok(()) };
                        self.binop(op, Value::Str(text), Value::Str(more))?
                    }
                    (_, current, rhs) => self.inplace(op, current, rhs)?,
                };
                self.set_item(&obj, index, result)?;
            }
            Expr::Attr(obj, name) => {
                if let Some(result) = self.peek_arithmetic(op, target, value, f) {
                    return self.assign_part(target, result, f);
                }
                let obj = self.eval(obj, f)?;
                let current = self.read_attr(&obj, name)?;
                let rhs = self.eval(value, f)?;
                let result = match (op, current, rhs) {
                    (BinOp::Add, Value::Str(text), Value::Str(more)) => {
                        let mut left = Some(text);
                        if let Value::Instance(object) = &obj {
                            object.amend(name, |held| left = left.take().and_then(|text| grow(held, text, &more)));
                        }
                        let Some(text) = left else { return Ok(()) };
                        self.binop(op, Value::Str(text), Value::Str(more))?
                    }
                    (_, current, rhs) => self.inplace(op, current, rhs)?,
                };
                self.write_attr(&obj, name, result)?;
            }
            _ => return unsupported("augmented assignment target"),
        }
        Ok(())
    }

    /// Assigns `text + more` to `name`, which had `text`. If nothing else does, the text grows.
    fn append_text(&mut self, name: &Name, text: Text, more: Text, f: &mut Frame) -> R<()> {
        let slot = match name.var.get() {
            Var::Local(slot) => f.slots.get_mut(slot_index(slot)),
            Var::Global(slot) => self.globals.get_mut(slot_index(slot)),
            Var::Free(_) | Var::Class(..) | Var::Unresolved => None,
        };
        let left = match slot {
            Some(Value::Cell(cell)) => grow(&mut cell.borrow_mut(), text, &more),
            Some(held) => grow(held, text, &more),
            None => Some(text),
        };
        if let Some(text) = left {
            let result = self.binop(BinOp::Add, Value::Str(text), Value::Str(more))?;
            self.store(name, result, f);
        }
        Ok(())
    }

    fn inplace(&mut self, op: BinOp, current: Value, rhs: Value) -> R<Value> {
        if super::classes::is_user(&current)
            && let Some(result) = super::classes::call_special(self, &current, inplace_method(op), [rhs.clone()])?
            && !super::classes::is_not_implemented(&result)
        {
            return Ok(result);
        }
        if let Value::List(_) = current
            && matches!(op, BinOp::Add | BinOp::Mul)
            && super::classes::is_user(&rhs)
        {
            // list has no in-place number slot, so the right operand's __radd__ or __rmul__ goes
            // first.
            let name = if op == BinOp::Add { "__radd__" } else { "__rmul__" };
            if let Some(result) = super::classes::call_special(self, &rhs, name, vec![current.clone()])?
                && !super::classes::is_not_implemented(&result)
            {
                return Ok(result);
            }
        }
        match (&current, op) {
            _ if let Some(done) = super::numpy::inplace(self, op, &current, &rhs) => done?,
            (Value::List(list), BinOp::Add) if !super::numpy::is_numbers(&rhs) => {
                self.extend_list(list, &rhs)?;
            }
            (Value::Obj(_), BinOp::Add) if let Some(deque) = super::deque::deque(&current) => {
                super::deque::add_to(self, deque, &rhs)?;
            }
            (Value::Obj(_), _)
                if let Some(bytes) = super::bytearray::of(&current)
                    && !super::classes::is_user(&rhs)
                    && let Some(result) = super::bytearray::inplace(op, bytes, &rhs) =>
            {
                result?;
            }
            (Value::List(list), BinOp::Mul) if let Value::Int(n) = rhs => {
                let count = usize::try_from(n.max(0)).map_err(|_| integer_overflow())?;
                let items = repeat_items(&list.borrow(), count)?;
                **list.borrow_mut() = items;
            }
            (Value::Set(set), BinOp::BitOr | BinOp::BitAnd | BinOp::Sub | BinOp::BitXor)
                if matches!(rhs, Value::Set(_) | Value::FrozenSet(_)) =>
            {
                super::sets::assign(self, set, op, &rhs)?;
            }
            (Value::Dict(dict), BinOp::Add | BinOp::Sub | BinOp::BitOr | BinOp::BitAnd | BinOp::BitXor)
                if super::counter::is_counter(&current) =>
            {
                let Value::Dict(other) = &rhs else { return unsupported("Counter in-place operator") };
                if !super::counter::is_counter(&rhs) {
                    return unsupported("Counter in-place operator with another mapping");
                }
                super::counter::inplace(op, dict, other)?;
            }
            // The error names different types from CPython 3.15.3 on.
            (_, BinOp::Mul)
                if !matches!(
                    current,
                    Value::Int(_)
                        | Value::Float(_)
                        | Value::Bool(_)
                        | Value::BigInt(_)
                        | Value::None
                        | Value::Bytes(_)
                        | Value::Str(_)
                        | Value::List(_)
                        | Value::Tuple(_)
                ) && super::deque::deque(&current).is_none()
                    && (matches!(rhs, Value::Str(_) | Value::List(_) | Value::Tuple(_) | Value::Bytes(_))
                        || super::deque::deque(&rhs).is_some()) =>
            {
                return unsupported("*= of a sequence onto an object that does not repeat it");
            }
            (Value::Dict(dict), BinOp::BitOr) => {
                // dict |= accepts any mapping or iterable of pairs, with update()'s errors.
                if !matches!(rhs, Value::Dict(_)) {
                    return unsupported("dict |= with a non-dict");
                }
                let pairs = self.mapping_items(&rhs)?;
                dict.borrow_mut().map.extend(pairs);
            }
            _ => return self.binop(op, current, rhs).map_err(|error| inplace_error(error, op)),
        }
        Ok(current)
    }

    fn del_target(&mut self, target: &Expr, f: &mut Frame) -> R<()> {
        match target {
            Expr::Name(name) => self.delete(name, f),
            Expr::Tuple(items) | Expr::List(items) => {
                for item in items {
                    self.del_target(item, f)?;
                }
                Ok(())
            }
            Expr::Sub(obj, index) if self.delete_item(obj, index, f).is_some() => Ok(()),
            Expr::Sub(obj, index) => {
                let obj = self.eval(obj, f)?;
                match self.eval_subscript(&obj, index, f)? {
                    Subscript::Index(index) => self.del_item(&obj, &index),
                    Subscript::Slice((lo, hi, step)) => Self::del_slice(&obj, lo, hi, step),
                }
            }
            Expr::Attr(object, name) => {
                let object = self.eval(object, f)?;
                super::classes::delete_attr(&object, &name.id)
            }
            _ => unsupported("del target"),
        }
    }

    // -------------------------------------------------------------- expressions

    #[inline]
    /// The truth value of `e`, as `if` and `while` see it. `and`, `or`, `not` and comparisons
    /// yield it directly instead of building the values they would produce: their results are
    /// only tested once, so the outcome is the same.
    pub fn test(&mut self, e: &Expr, f: &mut Frame) -> R<bool> {
        match e {
            Expr::Compare(first, rest) => {
                if let Some(result) = self.peek_compare(first, rest, f) {
                    return Ok(result);
                }
                self.test_compare(first, rest, f).map_err(|error| self.leave_expression(e, error))
            }
            Expr::And(a, b) => Ok(self.test(a, f)? && self.test(b, f)?),
            Expr::Or(a, b) => Ok(self.test(a, f)? || self.test(b, f)?),
            Expr::Unary(UnaryOp::Not, operand) => Ok(!self.test(operand, f)?),
            _ => {
                if let Some(truth) = self.peek_regex_test(e, f) {
                    return Ok(truth);
                }
                if let Some(truth) = self.peek(e, f, plain_truth) {
                    return Ok(truth);
                }
                let value = self.eval(e, f)?;
                self.truthy(&value).map_err(|error| self.leave_expression(e, error))
            }
        }
    }

    fn test_compare(&mut self, first: &Expr, rest: &[(CmpOp, Expr)], f: &mut Frame) -> R<bool> {
        let mut left = self.eval(first, f)?;
        for (op, right) in rest {
            let right = self.eval(right, f)?;
            if !self.compare(*op, &left, &right)? {
                return Ok(false);
            }
            left = right;
        }
        Ok(true)
    }

    /// Fast boolean path for `pat.search(s)` / `pat.match(s)` / `pat.fullmatch(s)` and
    /// `re.search(pat, s)` / `re.match(pat, s)` / `re.fullmatch(pat, s)` in boolean contexts.
    /// Avoids allocating `args`, `kw`, `Spans`, and `Match` objects when only truthiness is used.
    fn peek_regex_test(&mut self, e: &Expr, f: &Frame) -> Option<bool> {
        let Expr::Call(callee, args, _) = e else { return None };
        let Expr::Attr(recv, attr) = callee.as_ref() else { return None };
        let name = attr.id.as_ref();
        if !matches!(name, "search" | "match" | "fullmatch") {
            return None;
        }
        let peek_str = |this: &Self, expr: &Expr| -> Option<Text> {
            match expr {
                Expr::Const(Value::Str(s)) => Some(s.clone()),
                _ => this.peek(expr, f, |v| match v {
                    Value::Str(s) => Some(s.clone()),
                    _ => None,
                }),
            }
        };
        match args.as_slice() {
            [Arg::Pos(text_expr)] => {
                let text = peek_str(self, text_expr)?;
                let pat = self.peek(recv, f, |v| match v {
                    Value::Obj(o) => match &**o {
                        Obj::Pattern(p) => Some(p.clone()),
                        _ => None,
                    },
                    _ => None,
                })?;
                super::re::pattern_is_match(&pat, name, &text)
            }
            [Arg::Pos(pat_expr), Arg::Pos(text_expr)] => {
                self.peek(recv, f, |v| matches!(v, Value::Module(m) if **m == "re").then_some(()))?;
                // Zero-clone fast path when `last_regex` already matches `pat_expr`.
                let hit = match (pat_expr, text_expr) {
                    (Expr::Const(Value::Str(pat)), Expr::Const(Value::Str(text))) => {
                        super::re::last_regex_is_match(self, name, pat, text)
                    }
                    (Expr::Const(Value::Str(pat)), _) => self.peek(text_expr, f, |v| match v {
                        Value::Str(text) => super::re::last_regex_is_match(self, name, pat, text),
                        _ => None,
                    }),
                    _ => None,
                };
                if hit.is_some() {
                    return hit;
                }
                let pat = peek_str(self, pat_expr)?;
                let text = peek_str(self, text_expr)?;
                super::re::module_is_match(self, name, &pat, &text)
            }
            _ => None,
        }
    }

    #[inline]
    pub fn truthy(&mut self, value: &Value) -> R<bool> {
        match value {
            Value::Bool(b) => Ok(*b),
            Value::Int(i) => Ok(*i != 0),
            Value::None => Ok(false),
            _ => self.truthy_slow(value),
        }
    }

    fn truthy_slow(&mut self, value: &Value) -> R<bool> {
        match value {
            Value::Builtin(name) if **name == "NotImplemented" => {
                Err(Self::type_error("NotImplemented should not be used in a boolean context"))
            }
            Value::Obj(object) if let Obj::Extension(object) = &**object => object.truth(),
            Value::Iter(_) | Value::Func(_) | Value::Builtin(_) | Value::Method(_) => Ok(true),
            Value::Instance(_) => {
                if let Some(v) = super::classes::call_special(self, value, "__bool__", Vec::new())? {
                    return match v {
                        Value::Bool(b) => Ok(b),
                        other => Err(Self::type_error(format!(
                            "__bool__ should return bool, returned {}",
                            other.type_name()
                        ))),
                    };
                }
                if super::classes::has_special(value, "__len__") {
                    return Ok(super::builtins::length(self, value)? > 0);
                }
                if let Some(truth) = super::enums::truth(value) {
                    return Ok(truth);
                }
                Ok(true)
            }
            other => Ok(other.truthy()),
        }
    }

    #[inline]
    pub fn eval(&mut self, e: &Expr, f: &mut Frame) -> R<Value> {
        match e {
            Expr::Const(v) => Ok(v.clone()),
            Expr::Name(name) => {
                if let Some(value) = self.direct_slot(name, f)
                    && !matches!(value, Value::Undef | Value::Cell(_))
                {
                    return Ok(value.clone());
                }
                self.load(name, f).map_err(|error| self.leave_expression(e, error))
            }
            _ => match self.eval_complex(e, f) {
                Err(error) => Err(self.leave_expression(e, error)),
                value => value,
            },
        }
    }

    /// Tuple, list, set and dict displays and f-strings.
    #[inline(never)]
    fn eval_display(&mut self, e: &Expr, f: &mut Frame) -> R<Value> {
        match e {
            Expr::Tuple(items) => match items.as_slice() {
                [a, b] if !matches!((a, b), (Expr::Starred(_), _) | (_, Expr::Starred(_))) => {
                    let a = self.eval(a, f)?;
                    Ok(Value::pair(a, self.eval(b, f)?))
                }
                [first, second, third] if !items.iter().any(|item| matches!(item, Expr::Starred(_))) => {
                    let items = [self.eval(first, f)?, self.eval(second, f)?, self.eval(third, f)?];
                    Ok(Value::Tuple(Shared::from(items)))
                }
                items => Ok(Value::tuple(self.eval_items(items, f)?)),
            },
            Expr::List(items) => Ok(Value::list(self.eval_items(items, f)?)),
            Expr::Set(items) => Ok(Value::set(self.eval_set(items, false, f)?)),
            Expr::Dict(items) => self.eval_dict(items, f),
            Expr::FStr(parts) => {
                let mut out = FString::default();
                self.fstring(parts, f, &mut out)?;
                Ok(Value::str(out.as_str()))
            }
            _ => unsupported("expression"),
        }
    }

    /// A set display. `CPython` makes a frozen set of one with constants only, which a `for`
    /// statement goes over and anything else copies, so that it may have another order.
    fn eval_set(&mut self, items: &[Expr], direct: bool, f: &mut Frame) -> R<KeySet> {
        let mut set = KeySet::default();
        for item in items {
            if let Expr::Starred(inner) = item {
                let value = self.eval(inner, f)?;
                for value in self.collect_values(&value)? {
                    set.insert(self.element(value)?);
                }
            } else {
                set.insert({
                    let item = self.eval(item, f)?;
                    self.element(item)?
                });
            }
        }
        // The compiler adds the items of a longer display one by one.
        if !(5..=30).contains(&items.len()) {
            return Ok(set);
        }
        match items.iter().map(is_constant).min() {
            Some(Constant::Surely) if super::imports::place(self.line()).0.is_none() => {
                Ok(if direct { set } else { set.clone() })
            }
            Some(Constant::No) => Ok(set),
            _ => {
                // Compiled files keep frozen sets in an order of their own.
                set.disorder();
                Ok(set)
            }
        }
    }

    /// Every kind of expression has a function of its own, so that none pays for the stack frame
    /// of another.
    fn eval_complex(&mut self, e: &Expr, f: &mut Frame) -> R<Value> {
        match e {
            Expr::Const(value) => Ok(value.clone()),
            Expr::Name(name) => self.load(name, f),
            Expr::Attr(obj, name) => self.eval_attr(obj, name, f),
            Expr::Sub(obj, index) => self.eval_item(obj, index, f),
            Expr::Slice(lo, hi, step) => {
                let mut part =
                    |part: &Option<Box<Expr>>| part.as_ref().map_or(Ok(Value::None), |part| self.eval(part, f));
                Ok(super::extension::wrap(super::extension::Slice([part(lo)?, part(hi)?, part(step)?])))
            }
            Expr::Call(func, args, line) => match &**func {
                Expr::Attr(obj, attr) => self.eval_attr_call(obj, attr, args, *line, f),
                func => self.eval_call(func, args, *line, f),
            },
            Expr::Bin(op, a, b) => self.eval_bin(*op, a, b, f),
            Expr::Compare(first, rest) => self.eval_compare(first, rest, f),
            Expr::Comp(comp) => self.eval_comp(comp, f),
            Expr::IfExp(..) | Expr::Unary(..) | Expr::And(..) | Expr::Or(..) => self.eval_logic(e, f),
            Expr::Tuple(_) | Expr::List(_) | Expr::Set(_) | Expr::Dict(_) | Expr::FStr(_) => self.eval_display(e, f),
            Expr::Lambda(def) => self.make_function(def, f),
            Expr::Starred(_) => unsupported("starred expression"),
            Expr::Walrus(name, value) => {
                let v = self.eval(value, f)?;
                self.store(name, v.clone(), f);
                Ok(v)
            }
        }
    }

    #[inline(never)]
    fn eval_attr(&mut self, obj: &Expr, name: &AttrName, f: &mut Frame) -> R<Value> {
        match self.peek_hand(obj, f, |obj| super::classes::plain_attr(obj, name)) {
            Some(Attr::Value(value)) => Ok(value),
            Some(Attr::Getter(getter, receiver)) => self.eval_function(&getter, Some(receiver), &[], 0, f),
            None => {
                let obj = self.eval(obj, f)?;
                self.read_attr(&obj, name)
            }
        }
    }

    #[inline(never)]
    fn eval_bin(&mut self, op: BinOp, a: &Expr, b: &Expr, f: &mut Frame) -> R<Value> {
        if let Some(result) = self.peek_arithmetic(op, a, b, f) {
            return Ok(result);
        }
        let a = self.eval(a, f)?;
        let b = self.eval(b, f)?;
        feedback!("binop {op:?} {} {}", shape!(&a), shape!(&b));
        if let Some(result) = arithmetic(op, &a, &b) {
            return Ok(result);
        }
        if matches!(&a, Value::Instance(_)) && matches!(&b, Value::Instance(_)) {
            return super::classes::binop(self, op, a, b);
        }
        match (op, a, b) {
            (BinOp::Add, Value::Int(a), Value::Int(b)) => {
                a.checked_add(b).map_or_else(|| super::bigint::promote(op, a, b), |v| Ok(Value::Int(v)))
            }
            (BinOp::Sub, Value::Int(a), Value::Int(b)) => {
                a.checked_sub(b).map_or_else(|| super::bigint::promote(op, a, b), |v| Ok(Value::Int(v)))
            }
            (BinOp::Mul, Value::Int(a), Value::Int(b)) => {
                a.checked_mul(b).map_or_else(|| super::bigint::promote(op, a, b), |v| Ok(Value::Int(v)))
            }
            (op, a, b) => self.binop(op, a, b),
        }
    }

    #[inline(never)]
    fn eval_logic(&mut self, e: &Expr, f: &mut Frame) -> R<Value> {
        match e {
            Expr::Unary(op, operand) => {
                let value = self.eval(operand, f)?;
                self.unary(*op, value)
            }
            Expr::And(a, b) | Expr::Or(a, b) => {
                let left = self.eval(a, f)?;
                if self.truthy(&left)? == matches!(e, Expr::And(..)) { self.eval(b, f) } else { Ok(left) }
            }
            Expr::IfExp(cond, a, b) => {
                let chosen = if self.test(cond, f)? { a } else { b };
                self.eval(chosen, f)
            }
            _ => unsupported("expression"),
        }
    }

    #[inline(never)]
    fn eval_item(&mut self, obj: &Expr, index: &Expr, f: &mut Frame) -> R<Value> {
        if let (Expr::Name(name), Expr::Const(Value::Str(key))) = (obj, index)
            && let Some(obj) = self.direct_slot(name, f)
            && let Some(value) = dict_item_hint(obj, key, name)
        {
            return Ok(value);
        }
        if let Some(item) = self.peek_item(obj, index, f) {
            return Ok(item);
        }
        if let Some(value) = self.split_item(obj, index, f) {
            return value;
        }
        let obj = self.eval(obj, f)?;
        match index {
            Expr::Const(index) => self.get_item(&obj, index),
            // A class of the program's gets the slice itself.
            Expr::Slice(..) if super::classes::has_special(&obj, "__getitem__") => {
                let slice = self.eval(index, f)?;
                self.get_item(&obj, &slice)
            }
            Expr::Slice(lo, hi, step) => {
                let (lo, hi, step) = self.slice_parts(lo.as_deref(), hi.as_deref(), step.as_deref(), f, Some(&obj))?;
                Self::get_slice(&obj, lo, hi, step)
            }
            index => {
                let index = self.eval(index, f)?;
                self.get_item(&obj, &index)
            }
        }
    }

    fn unary(&mut self, op: UnaryOp, value: Value) -> R<Value> {
        use UnaryOp::{Invert, Neg, Not, Pos};
        use Value::{Bool, Float, Int};
        match (op, value) {
            (Not, value) => Ok(Bool(!self.truthy(&value)?)),
            (Neg, Int(n)) => n.checked_neg().map_or_else(|| super::bigint::promote(BinOp::Sub, 0, n), |v| Ok(Int(v))),
            (Neg, Value::BigInt(n)) => super::bigint::narrow(std::ops::Neg::neg(&*n)),
            (Invert, Value::BigInt(n)) => super::bigint::narrow(!&*n),
            (Neg, Bool(b)) => Ok(Int(if b { -1 } else { 0 })),
            (Neg, Float(n)) => Ok(Value::new_float(-n)),
            (Pos, value @ (Int(_) | Value::BigInt(_) | Float(_))) => Ok(value),
            (Pos, Bool(b)) => Ok(Int(i64::from(b))),
            (Invert, Int(n)) => Ok(Int(!n)),
            (Invert, Bool(_)) => unsupported("~ on a bool, which warns"),
            (Neg | Pos, Value::Dict(dict)) if matches!(dict.borrow().kind, DictKind::Counter) => {
                super::counter::unary(op == Neg, &dict)
            }
            (op, other) => {
                if let Some(result) = super::numpy::prefixed(self, op, &other) {
                    return result;
                }
                if op == Invert
                    && let Some(result) = super::enums::inverted(self, &other)?
                {
                    return Ok(result);
                }
                if let Some(plain) = super::enums::plain(&other) {
                    return self.unary(op, plain);
                }
                let (symbol, method) = match op {
                    Neg => ("-", "__neg__"),
                    Pos => ("+", "__pos__"),
                    Invert => ("~", "__invert__"),
                    Not => return unsupported("invalid unary operation"),
                };
                if let Some(result) = super::classes::call_special(self, &other, method, [])? {
                    return Ok(result);
                }
                if op != Invert
                    && let Some(result) = super::datetime::unary(if op == Neg { '-' } else { '+' }, &other)
                {
                    return result;
                }
                Err(Self::type_error(format!("bad operand type for unary {symbol}: '{}'", other.type_name())))
            }
        }
    }

    fn split_item(&self, obj: &Expr, index: &Expr, frame: &Frame) -> Option<R<Value>> {
        let (receiver, split) = SplitItem::parse(obj, index)?;
        let Value::Str(text) = self.direct_slot(receiver, frame)? else { return None };
        Some(split.select(text).map(Value::str))
    }

    fn eval_dict(&mut self, items: &[(Option<Expr>, Expr)], f: &mut Frame) -> R<Value> {
        let mut map = Map::default();
        for (key, value) in items {
            if let Some(key) = key {
                let key = self.eval(key, f)?;
                let value = self.eval(value, f)?;
                map.insert(self.key(key)?, value);
            } else {
                let other = self.eval(value, f)?;
                let message = || format!("'{}' object is not a mapping", other.full_type_name());
                map.extend(self.unpacked_mapping(&other, message)?);
            }
        }
        Ok(Value::dict(map))
    }

    fn fstring_text<'a>(&'a self, expr: &Expr, frame: &'a Frame) -> Option<&'a str> {
        match expr {
            Expr::Name(name) => match self.direct_slot(name, frame)? {
                Value::Str(text) => Some(text),
                _ => None,
            },
            Expr::Sub(receiver, slice) => {
                let Expr::Name(name) = &**receiver else { return None };
                let Expr::Slice(None, Some(stop), None) = &**slice else { return None };
                let Expr::Const(Value::Int(stop)) = &**stop else { return None };
                let Value::Str(text) = self.direct_slot(name, frame)? else { return None };
                let end = super::builtins::byte_offset(text, usize::try_from(*stop).ok()?);
                text.get(..end)
            }
            _ => None,
        }
    }

    fn fstring(&mut self, parts: &[FPart], f: &mut Frame, out: &mut FString) -> R<()> {
        for part in parts {
            match part {
                FPart::Lit(text) => out.push_str(text),
                FPart::Field { expr, conversion, spec, debug } => {
                    if let Some(text) = debug {
                        out.push_str(text);
                    }
                    if spec.is_none()
                        && conversion.is_none()
                        && let Some(text) = self.fstring_text(expr, f)
                    {
                        out.push_str(text);
                        continue;
                    }
                    let value = self.eval(expr, f)?;
                    let value = match conversion {
                        Some('r') => Value::string(self.repr(&value)?),
                        Some('s') => Value::string(self.str_value(&value)?),
                        Some('a') => Value::string(super::builtins::ascii_of(&self.repr(&value)?)),
                        _ => value,
                    };
                    match spec {
                        Some(spec_parts) => {
                            let mut spec_text = FString::default();
                            self.fstring(spec_parts, f, &mut spec_text)?;
                            out.push_str(&super::format::format_value(self, &value, spec_text.as_str())?);
                        }
                        None => match &value {
                            Value::Int(n) => out.push_str(itoa::Buffer::new().format(*n)),
                            Value::Float(n) => super::value::write_float(*n, |text| out.push_str(text)),
                            Value::Str(s) => out.push_str(s),
                            _ => out.push_str(&super::format::format_value(self, &value, "")?),
                        },
                    }
                }
            }
        }
        Ok(())
    }

    fn eval_items(&mut self, items: &[Expr], f: &mut Frame) -> R<Vec<Value>> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Expr::Starred(inner) = item {
                let v = self.eval(inner, f)?;
                out.extend(self.unpacked_values(&v)?);
            } else {
                out.push(self.eval(item, f)?);
            }
        }
        Ok(out)
    }

    /// The values of `*value` in a display or a call.
    fn unpacked_values(&mut self, value: &Value) -> R<Vec<Value>> {
        let message = || format!("Value after * must be an iterable, not {}", value.type_name());
        self.collect_values(value).map_err(|error| super::strings::not_iterable_as(error, value, &message()))
    }

    /// The subscript of `obj` that a statement changes or deletes.
    fn eval_subscript(&mut self, obj: &Value, index: &Expr, f: &mut Frame) -> R<Subscript> {
        match index {
            // To others the slice itself is a key, if they take any.
            Expr::Slice(..) if super::numpy::is_numbers(obj) || matches!(obj, Value::Instance(_)) => {
                self.eval(index, f).map(Subscript::Index)
            }
            Expr::Slice(..) if !matches!(obj, Value::List(_)) && super::bytearray::of(obj).is_none() => {
                unsupported("changing a slice of no list")
            }
            Expr::Slice(lo, hi, step) => {
                self.slice_parts(lo.as_deref(), hi.as_deref(), step.as_deref(), f, None).map(Subscript::Slice)
            }
            index => self.eval(index, f).map(Subscript::Index),
        }
    }

    /// The bounds of a slice, of `sliced` if it is known at this point.
    fn slice_parts(
        &mut self,
        lo: Option<&Expr>,
        hi: Option<&Expr>,
        step: Option<&Expr>,
        f: &mut Frame,
        sliced: Option<&Value>,
    ) -> R<Slice> {
        let mut part = |expr: Option<&Expr>, seen: usize| match expr.map(|e| self.eval(e, f)).transpose()? {
            None | Some(Value::None) => Ok(None),
            Some(value) => {
                let bound = int_like(&value).or_else(|| int_like(&super::enums::plain(&value)?));
                bound.map(Some).ok_or_else(|| self.invalid_slice(&value, [hi, step], seen, f, sliced))
            }
        };
        Ok((part(lo, 0)?, part(hi, 1)?, part(step, 2)?))
    }

    /// The error for `bound` in a slice, whose other parts are evaluated before it is raised.
    #[cold]
    fn invalid_slice(
        &mut self,
        bound: &Value,
        rest: [Option<&Expr>; 2],
        seen: usize,
        f: &mut Frame,
        sliced: Option<&Value>,
    ) -> Ex {
        let rest = rest.into_iter().skip(seen).flatten().try_for_each(|part| self.eval(part, f).map(drop));
        rest.err().unwrap_or_else(|| Self::slice_error(sliced, bound))
    }

    #[cold]
    fn slice_error(sliced: Option<&Value>, index: &Value) -> Ex {
        if let Some(Err(error)) = sliced.map(|value| Self::get_slice(value, None, None, None)) {
            return error;
        }
        match index {
            Value::BigInt(_) => Ex::Unsupported("a slice index beyond 64 bits".into()),
            Value::Instance(_) => Ex::Unsupported("__index__ on an instance".into()),
            _ if matches!(sliced, Some(Value::Range(_))) => {
                Self::type_error("slice indices must be integers or None or have an __index__ method")
            }
            _ => Self::type_error("slice indices must be integers or have an __index__ method"),
        }
    }

    fn trimmed_str<'a>(&'a self, expr: &Expr, frame: &'a Frame) -> Option<&'a str> {
        let Expr::Call(method, args, _) = expr else { return None };
        let Expr::Attr(receiver, name) = &**method else { return None };
        let Expr::Name(receiver) = &**receiver else { return None };
        if !args.is_empty() || !matches!(&*name.id, "strip" | "lstrip" | "rstrip") {
            return None;
        }
        let Value::Str(text) = self.direct_slot(receiver, frame)? else { return None };
        Some(super::strings::trim(text, &name.id, super::builtins::py_isspace))
    }

    /// Exact strings can be measured in place. Case conversion preserves length
    /// for ASCII; for Unicode the ordinary call handles expansions like ß to SS.
    fn borrowed_str_len(&self, expr: &Expr, frame: &Frame) -> Option<usize> {
        if let Expr::Name(name) = expr {
            let Value::Str(text) = self.direct_slot(name, frame)? else { return None };
            return Some(super::strindex::shape(text).1);
        }
        let Expr::Call(method, args, _) = expr else { return None };
        let Expr::Attr(receiver, name) = &**method else { return None };
        if !args.is_empty() {
            return None;
        }
        if !matches!(&*name.id, "lower" | "upper" | "casefold" | "swapcase" | "title" | "capitalize") {
            return self.trimmed_str(expr, frame).map(super::builtins::char_len);
        }
        let text = match &**receiver {
            Expr::Name(name) => {
                let Value::Str(text) = self.direct_slot(name, frame)? else { return None };
                &**text
            }
            other => self.trimmed_str(other, frame)?,
        };
        text.is_ascii().then_some(text.len())
    }

    /// Calls a method that adds an item to a list, deque or set or takes one from its end. `None`
    /// has changed nothing.
    fn quick_method(
        &mut self,
        (quick, receiver): (Quick, &Value),
        args: &[Arg],
        line: u32,
        f: &mut Frame,
    ) -> Option<R<Value>> {
        match args {
            [] => match (quick, receiver) {
                (Quick::Pop, Value::List(list)) => list.borrow_mut().pop(),
                (Quick::Pop, Value::Obj(_)) => deque(receiver)?.borrow_mut().take(Side::Right),
                (Quick::PopLeft, Value::Obj(_)) => deque(receiver)?.borrow_mut().take(Side::Left),
                (Quick::PopItem, Value::Dict(dict)) => {
                    dict.borrow_mut().map.pop().map(|(key, value)| Value::tuple(vec![key.0, value]))
                }
                (Quick::Pop, Value::Set(set)) => return Some(super::sets::pop(&mut set.borrow_mut())),
                _ => None,
            }
            .map(Ok),
            [Arg::Pos(arg)] => {
                let mut push = |add: &dyn Fn(Value)| {
                    Some(self.eval(arg, f).map(|item| {
                        add(item);
                        Value::None
                    }))
                };
                match (quick, receiver) {
                    (Quick::Append, Value::List(list)) => push(&|item| list.borrow_mut().push(item)),
                    (Quick::Append | Quick::AppendLeft, Value::Obj(_)) => {
                        let deque = deque(receiver)?;
                        let side = if quick == Quick::Append { Side::Right } else { Side::Left };
                        push(&|item| deque.borrow_mut().push(item, side))
                    }
                    (Quick::Add, Value::Set(set)) => Some(self.eval(arg, f).and_then(|item| {
                        self.invocation(line, |interp| {
                            let added = interp.element(item).map(|key| set.borrow_mut().insert(key));
                            super::builtins::method_result("add", added.map(|_| Value::None))
                        })
                    })),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `append`, `pop` and their like on a list, deque or dict that is at hand.
    fn peek_container_call(
        &mut self,
        obj: &Expr,
        quick: Quick,
        args: &[Arg],
        f: &mut Frame,
    ) -> Option<R<Value>> {
        match (quick, args) {
            (Quick::Append | Quick::AppendLeft, [Arg::Pos(arg)]) => {
                enum Dest {
                    List(Rc<RefCell<ListItems>>),
                    Deque(Rc<Obj>, super::deque::Side),
                }
                let dest = self.peek_hand(obj, f, |receiver| match (quick, receiver) {
                    (Quick::Append, Value::List(list)) => Some(Dest::List(list.clone())),
                    (Quick::Append, Value::Obj(object)) => {
                        super::deque::deque(receiver)?;
                        Some(Dest::Deque(object.clone(), super::deque::Side::Right))
                    }
                    (Quick::AppendLeft, Value::Obj(object)) => {
                        super::deque::deque(receiver)?;
                        Some(Dest::Deque(object.clone(), super::deque::Side::Left))
                    }
                    _ => None,
                })?;
                Some(self.eval(arg, f).map(|item| {
                    match dest {
                        Dest::List(list) => list.borrow_mut().push(item),
                        Dest::Deque(object, side) => {
                            if let Some(deque) = super::deque::deque(&Value::Obj(object)) {
                                deque.borrow_mut().push(item, side);
                            }
                        }
                    }
                    Value::None
                }))
            }
            (Quick::Pop, []) => self
                .peek_hand(obj, f, |receiver| match receiver {
                    Value::List(list) => list.borrow_mut().pop(),
                    other => super::deque::deque(other)?.borrow_mut().take(super::deque::Side::Right),
                })
                .map(Ok),
            (Quick::PopLeft, []) => self
                .peek_hand(obj, f, |receiver| super::deque::deque(receiver)?.borrow_mut().take(super::deque::Side::Left))
                .map(Ok),
            (Quick::PopItem, []) => self
                .peek_hand(obj, f, |receiver| {
                    let Value::Dict(dict) = receiver else { return None };
                    dict.borrow_mut().map.pop().map(|(key, value)| Value::tuple(vec![key.0, value]))
                })
                .map(Ok),
            _ => None,
        }
    }

    #[inline(never)]
    fn eval_attr_call(&mut self, obj: &Expr, attr: &AttrName, args: &[Arg], line: u32, f: &mut Frame) -> R<Value> {
        enum CallTarget {
            Value(Value),
            Method(Rc<Function>, Option<Value>),
        }
        if let Some(quick) = attr.quick {
            if let Some(result) = self.peek_container_call(obj, quick, args, f) {
                return result;
            }
            let found = self.peek_hand(obj, f, |receiver| {
                let value = match args {
                    [] => text_method(receiver, quick),
                    _ => self.keyed_value(receiver, quick, args, f),
                };
                if let Some(value) = value {
                    return Some(CallTarget::Value(value));
                }
                super::classes::method(receiver, attr).map(|(method, first)| CallTarget::Method(method, first))
            });
            match found {
                Some(CallTarget::Value(value)) => return Ok(value),
                Some(CallTarget::Method(method, first)) => return self.eval_function(&method, first, args, line, f),
                None => return self.eval_attr_call_slow(obj, attr, args, line, f),
            }
        }
        if let Some((method, first)) = self.peek_hand(obj, f, |receiver| super::classes::method(receiver, attr)) {
            return self.eval_function(&method, first, args, line, f);
        }
        self.eval_attr_call_slow(obj, attr, args, line, f)
    }

    #[inline(never)]
    fn eval_attr_call_slow(&mut self, obj: &Expr, attr: &AttrName, args: &[Arg], line: u32, f: &mut Frame) -> R<Value> {
        let name = &attr.id;
        if let Expr::Call(callee, none, _) = obj
            && none.is_empty()
            && self.is_super(callee)
            && let Some(owner) = &f.owner
            && let Some(first) = first_argument(f)
            && let Some(method) = super::classes::super_method(owner, &first, attr)
        {
            return self.eval_function(&method, Some(first), args, line, f);
        }
        if args.is_empty()
            && &**name == "lower"
            && let Some(text) = self.trimmed_str(obj, f)
        {
            let result = super::strings::case_convert(text, "lower");
            return super::builtins::method_result(name, result);
        }
        let receiver = self.eval(obj, f)?;
        feedback!("method {}.{name}", shape!(&receiver));
        if let Some(quick) = attr.quick
            && let Some(result) = self.quick_method((quick, &receiver), args, line, f)
        {
            return result;
        }
        // A missing method raises before arguments that could raise or act otherwise.
        if !args.iter().all(|arg| matches!(arg, Arg::Pos(Expr::Const(_) | Expr::Name(_))))
            && super::methods::lacks(&receiver, attr)
        {
            return Err(Self::no_attribute(&receiver, name));
        }
        if let Value::Str(text) = &receiver {
            let mut pos = SmallVec::<[Value; 3]>::new();
            if args.iter().all(|arg| matches!(arg, Arg::Pos(_))) {
                for arg in args {
                    if let Arg::Pos(expr) = arg {
                        pos.push(if &**name == "join" { self.eval_whole(expr, f)? } else { self.eval(expr, f)? });
                    }
                }
                return self.invocation(line, |this| {
                    if super::enums::mixed() {
                        return super::builtins::call_method(this, receiver.clone(), name, pos.to_vec(), Vec::new());
                    }
                    let result = super::strings::str_method(this, text, name, &pos, Vec::new());
                    super::builtins::method_result(name, result)
                });
            }
        }
        if let Value::Dict(dict) = &receiver
            && &**name == "get"
            && let [Arg::Pos(key), tail @ ..] = args
            && matches!(tail, [] | [Arg::Pos(_)])
        {
            let place = match tail {
                [] | [Arg::Pos(Expr::Const(_) | Expr::Name(_))] => self.peek_key(&dict.borrow().map, key, f),
                _ => Lookup::Unknown,
            };
            if !matches!(place, Lookup::Unknown) {
                let default = match tail {
                    [Arg::Pos(default)] => self.eval(default, f)?,
                    _ => Value::None,
                };
                let dict = dict.borrow();
                let found = if let Lookup::At(place) = place { dict.map.get_index(place) } else { None };
                return Ok(found.map_or(default, |(_, value)| value.clone()));
            }
            let key = self.eval(key, f)?;
            let default = match tail {
                [Arg::Pos(default)] => Some(self.eval(default, f)?),
                _ => None,
            };
            return self.invocation(line, |interp| {
                let result = super::builtins::dict_get(interp, dict, &key, default.as_ref());
                super::builtins::method_result(name, result)
            });
        }
        self.eval_method(receiver, attr, args, line, f)
    }

    #[inline(never)]
    fn eval_call(&mut self, func: &Expr, args: &[Arg], line: u32, f: &mut Frame) -> R<Value> {
        if let Expr::Name(name) = func {
            enum Direct {
                Func(Rc<Function>),
                Class(Rc<ClassObj>, Rc<Function>),
                Len,
            }
            let direct = self.peek_name(name, f, |callee| match callee {
                Value::Func(func) if args.len() != 1 || !func.def.returns_item => Some(Direct::Func(func.clone())),
                Value::Class(class) => {
                    let init = plain_init(class).filter(|init| fits(init, args, 1))?;
                    Some(Direct::Class(class.clone(), init))
                }
                &Value::Builtin(&"len") if &*name.id == "len" && args.len() == 1 => Some(Direct::Len),
                _ => None,
            });
            match direct {
                Some(Direct::Func(func)) => return self.eval_function(&func, None, args, line, f),
                Some(Direct::Class(class, init)) => return self.construct(&class, &init, args, line, f),
                Some(Direct::Len) => {
                    if let [Arg::Pos(arg)] = args
                        && let Some(len) = self.peek(arg, f, super::builtins::items_in)
                    {
                        return i64::try_from(len).map(Value::Int).map_err(|_| integer_overflow());
                    }
                }
                None => {}
            }
        }
        if args.is_empty() && self.is_super(func) {
            return super::classes::make_super(self, f.owner.clone(), first_argument(f));
        }
        let callee = self.eval(func, f)?;
        match &callee {
            Value::Func(func) if args.len() != 1 || !func.def.returns_item => {
                return self.eval_function(func, None, args, line, f);
            }
            Value::Class(_) | Value::Bound(_) => return self.eval_callee(callee, args, line, f),
            _ => {}
        }
        if let [Arg::Pos(arg)] = args {
            if matches!(callee, Value::Builtin(&"len"))
                && let Some(n) = self.borrowed_str_len(arg, f)
            {
                return self.invocation(line, |_| i64::try_from(n).map(Value::Int).map_err(|_| integer_overflow()));
            }
            let value = match (&callee, arg) {
                (Value::Builtin(name), Expr::Comp(comp)) if comp.kind == CompKind::Gen => {
                    let reducer = super::native::Builtin::reducer(name);
                    match (self.generator(comp, f, reducer, false)?, reducer) {
                        (Generated::Answer(answer), _) => return self.invocation(line, |_| Ok(answer)),
                        (Generated::State(items), Some(reducer)) => {
                            return self.invocation(line, |this| super::builtins::reduce(this, reducer, items));
                        }
                        (Generated::State(items), None) => Self::make_iter(Iter::Gen(Box::new(items))),
                    }
                }
                (
                    Value::Type(
                        TypeKind::List | TypeKind::Tuple | TypeKind::Set | TypeKind::FrozenSet | TypeKind::Dict,
                    ),
                    Expr::Comp(_),
                ) => self.eval_whole(arg, f)?,
                (Value::Builtin(name), Expr::Comp(_)) if **name == "sorted" => self.eval_whole(arg, f)?,
                _ => self.eval(arg, f)?,
            };
            return self.invocation(line, |this| this.call_one(callee, value));
        }
        if let (Value::Builtin(name), [Arg::Pos(a), Arg::Pos(b)]) = (&callee, args)
            && matches!(**name, "min" | "max" | "isinstance")
        {
            let (a, b) = (self.eval(a, f)?, self.eval(b, f)?);
            if **name == "isinstance" {
                return self.invocation(line, |this| super::builtins::isinstance(this, &a, &b).map(Value::Bool));
            }
            if let (Value::Int(a), Value::Int(b)) = (&a, &b) {
                return Ok(Value::Int(if **name == "max" { *a.max(b) } else { *a.min(b) }));
            }
            return self.invocation(line, |this| this.call(callee, vec![a, b], Vec::new()));
        }
        let mut pos = Vec::with_capacity(args.len());
        let kw = self.eval_args(args, &mut pos, f)?;
        self.invocation(line, |this| this.call(callee, pos, kw))
    }

    /// Whether `callee` names the builtin `super`.
    fn is_super(&self, callee: &Expr) -> bool {
        matches!(callee, Expr::Name(name) if &*name.id == "super"
            && matches!(name.var.get(), Var::Global(slot)
                if matches!(self.globals.get(slot_index(slot)), Some(Value::Undef))))
    }

    fn eval_method(&mut self, receiver: Value, attr: &AttrName, args: &[Arg], line: u32, f: &mut Frame) -> R<Value> {
        let name = &attr.id;
        if let Some((method, first)) = super::classes::method(&receiver, attr) {
            return self.eval_function(&method, first, args, line, f);
        }
        if let Value::Module(module) = receiver
            && let Some(function) = attr.function_of(module)
        {
            let mut pos = Vec::with_capacity(args.len());
            let kw = self.eval_args(args, &mut pos, f)?;
            return self.invocation(line, |this| super::modules::call_function_of(this, module, function, pos, kw));
        }
        // Descriptors can run code and arguments can rebind the method.
        if matches!(receiver, Value::Module(_) | Value::Instance(_) | Value::Class(_) | Value::None)
            || matches!(&receiver, Value::Obj(obj) if matches!(&**obj, Obj::Super(..)))
            || matches!(&receiver, Value::Tuple(items) if items.class().is_some())
        {
            let callee = self.read_attr(&receiver, attr)?;
            return self.eval_callee(callee, args, line, f);
        }
        let mut pos = Vec::with_capacity(args.len());
        let kw = self.eval_args(args, &mut pos, f)?;
        self.invocation(line, |this| super::builtins::call_method(this, receiver, name, pos, kw))
    }

    /// The value of an argument whose items the callee takes all at once: those of a generator
    /// expression may come as a list.
    fn eval_whole(&mut self, arg: &Expr, f: &mut Frame) -> R<Value> {
        match arg {
            Expr::Comp(comp) if comp.kind == CompKind::Gen => Ok(match self.generator(comp, f, None, true)? {
                Generated::State(items) => Self::make_iter(Iter::Gen(Box::new(items))),
                Generated::Answer(items) => items,
            }),
            _ => self.eval(arg, f),
        }
    }

    /// Calls what is most often a user's function or class.
    fn eval_callee(&mut self, callee: Value, args: &[Arg], line: u32, f: &mut Frame) -> R<Value> {
        match &callee {
            Value::Func(func) => return self.eval_function(func, None, args, line, f),
            Value::Bound(bound) if let Value::Func(func) = &bound.1 => {
                return self.eval_function(func, Some(bound.0.clone()), args, line, f);
            }
            Value::Class(class) if let Some(init) = plain_init(class).filter(|init| fits(init, args, 1)) => {
                return self.construct(class, &init, args, line, f);
            }
            _ => {}
        }
        let mut pos = Vec::with_capacity(args.len());
        let kw = self.eval_args(args, &mut pos, f)?;
        self.invocation(line, |this| this.call(callee, pos, kw))
    }

    fn construct(&mut self, class: &Rc<ClassObj>, init: &Function, args: &[Arg], line: u32, f: &mut Frame) -> R<Value> {
        let instance = super::classes::blank_instance(class);
        let receiver = Value::Instance(instance.clone());
        let def = &init.def;
        let positional = args.len().saturating_add(1);
        let result = if positional == def.positional
            && positional == def.params.len()
            && args.iter().all(|arg| matches!(arg, Arg::Pos(_)))
        {
            self.call_in_place(init, Some(receiver.clone()), args, line, f)?
        } else {
            self.eval_function(init, Some(receiver.clone()), args, line, f)?
        };
        super::classes::init_returned(&result)?;
        class.instance_size.set(instance.dict.borrow().len());
        Ok(receiver)
    }

    #[inline]
    fn eval_function(
        &mut self,
        func: &Function,
        receiver: Option<Value>,
        args: &[Arg],
        line: u32,
        f: &mut Frame,
    ) -> R<Value> {
        let def = &func.def;
        let bound = usize::from(receiver.is_some());
        let positional = args.len().saturating_add(bound);
        if positional == def.positional
            && positional == def.params.len()
            && args.iter().all(|arg| matches!(arg, Arg::Pos(_)))
        {
            return self.call_in_place(func, receiver, args, line, f);
        }
        match fit_call(func, args, bound) {
            CallFit::Keywords(kw_slots) => {
                return self.call_keywords_in_place(func, receiver, args, &kw_slots, line, f);
            }
            CallFit::General => return self.call_in_place(func, receiver, args, line, f),
            CallFit::No => {}
        }
        let mut frame = Frame::new(func.closure.clone());
        frame.make_room(&func.def.scope);
        frame.slots.extend(receiver);
        let kw = self.eval_args(args, &mut frame.slots, f)?;
        self.invocation(line, |this| this.invoke_frame(func, bound != 0, &mut frame, kw))
    }

    /// Calls a non-collecting function whose keyword arguments already matched `kw_slots`.
    fn call_keywords_in_place(
        &mut self,
        func: &Function,
        receiver: Option<Value>,
        args: &[Arg],
        kw_slots: &[usize; 8],
        line: u32,
        f: &mut Frame,
    ) -> R<Value> {
        let def = &func.def;
        let mut frame = Frame::new(func.closure.clone());
        frame.make_room(&def.scope);
        let slots = &mut frame.slots;
        let free = receiver.is_none();
        if let Some(receiver) = receiver {
            slots.push(receiver);
        }
        let mut kw_start = 0usize;
        for (i, arg) in args.iter().enumerate() {
            let Arg::Pos(expr) = arg else {
                kw_start = i;
                break;
            };
            slots.push(self.eval(expr, f)?);
            kw_start = i.saturating_add(1);
        }
        let provided = slots.len();
        slots.resize(slot_index(def.scope.slots.get()), Value::Undef);
        for (k, arg) in args.iter().skip(kw_start).enumerate() {
            if let (Arg::Kw(_, expr), Some(&slot_idx)) = (arg, kw_slots.get(k)) {
                let value = self.eval(expr, f)?;
                if let Some(slot) = slots.get_mut(slot_idx) {
                    *slot = value;
                }
            }
        }
        for (slot, default) in slots.iter_mut().zip(&func.defaults).skip(provided) {
            if let (Value::Undef, Some(default)) = (&*slot, default) {
                *slot = default.clone();
            }
        }
        let count = def.params.len();
        self.invocation(line, |this| {
            if free
                && this.native.is_some()
                && !matches!(args.last(), Some(Arg::Kw(..)))
                && let Some(result) = this.call_compiled(func, frame.slots.get(..count).unwrap_or_default())
            {
                return result;
            }
            this.enter(func, &mut frame)
        })
    }

    /// Calls a function these arguments `fits`, evaluating them into its frame.
    fn call_in_place(
        &mut self,
        func: &Function,
        receiver: Option<Value>,
        args: &[Arg],
        line: u32,
        f: &mut Frame,
    ) -> R<Value> {
        let def = &func.def;
        // Made where it stays: a call costs little more than this.
        let mut frame = Frame::new(func.closure.clone());
        frame.make_room(&def.scope);
        let slots = &mut frame.slots;
        let free = receiver.is_none();
        if let Some(receiver) = receiver {
            slots.push(receiver);
        }
        for arg in args {
            let Arg::Pos(arg) = arg else { break };
            slots.push(self.eval(arg, f)?);
        }
        let given = slots.len();
        if given != def.params.len() || def.collects() {
            self.fill_parameters(func, slots, args, f)?;
        }
        self.invocation(line, |this| {
            if free
                && this.native.is_some()
                && !def.collects()
                && !matches!(args.last(), Some(Arg::Kw(..)))
                && let Some(result) = this.call_compiled(func, frame.slots.get(..given).unwrap_or_default())
            {
                return result;
            }
            this.enter(func, &mut frame)
        })
    }

    /// Evaluates the keyword arguments of a call that `fits` into the slots of its parameters,
    /// and gives the others their defaults.
    fn fill_parameters(&mut self, func: &Function, slots: &mut Slots, args: &[Arg], f: &mut Frame) -> R<()> {
        let def = &func.def;
        if !def.collects() {
            let provided = slots.len();
            slots.resize(slot_index(def.scope.slots.get()), Value::Undef);
            for arg in args {
                if let Arg::Kw(name, value) = arg {
                    let value = self.eval(value, f)?;
                    if let Some(slot) = def.parameter(name).and_then(|index| slots.get_mut(index)) {
                        *slot = value;
                    }
                }
            }
            for (slot, default) in slots.iter_mut().zip(&func.defaults).skip(provided) {
                if let (Value::Undef, Some(default)) = (&*slot, default) {
                    *slot = default.clone();
                }
            }
            return Ok(());
        }
        let rest = def.vararg.is_some().then(|| self.take_rest(slots, def.positional));
        let provided = slots.len();
        for _ in provided..slot_index(def.scope.slots.get()) {
            slots.push(Value::Undef);
        }
        let capacity = if def.kwarg.is_some() { args.len() } else { 0 };
        let mut extra = Map::with_capacity(capacity);
        for arg in args {
            let Arg::Kw(name, value) = arg else { continue };
            let value = self.eval(value, f)?;
            if let Some(slot) = def.parameter(name).and_then(|index| slots.get_mut(index)) {
                *slot = value;
            } else {
                extra.insert(Key(Value::Str(name.clone())), value);
            }
        }
        for (slot, default) in slots.iter_mut().zip(&func.defaults).skip(provided) {
            if let (Value::Undef, Some(default)) = (&*slot, default) {
                *slot = default.clone();
            }
        }
        let collected = rest.map(Value::Tuple).into_iter().chain(def.kwarg.is_some().then(|| Value::dict(extra)));
        for (slot, value) in slots.iter_mut().skip(def.params.len()).zip(collected) {
            *slot = value;
        }
        Ok(())
    }

    /// Runs a call, its arguments evaluated, so that an error out of it names `line`.
    fn invocation(&mut self, line: u32, call: impl FnOnce(&mut Self) -> R<Value>) -> R<Value> {
        if line != 0 {
            self.set_line(line);
        }
        call(self)
    }

    /// Adds the positional arguments to `pos` and gives the others.
    fn eval_args(&mut self, args: &[Arg], pos: &mut impl Extend<Value>, f: &mut Frame) -> R<Keywords> {
        let mut kw = Vec::new();
        for arg in args {
            match arg {
                Arg::Pos(e) => pos.extend([self.eval(e, f)?]),
                Arg::Star(e) => {
                    let v = self.eval(e, f)?;
                    match &v {
                        Value::Tuple(items) => pos.extend(items.iter().cloned()),
                        Value::List(items) => pos.extend(items.borrow().iter().cloned()),
                        _ => pos.extend(self.unpacked_values(&v)?),
                    }
                }
                Arg::Kw(name, e) => kw.push((name.clone(), self.eval(e, f)?)),
                Arg::StarStar(e) => {
                    let v = self.eval(e, f)?;
                    let message = || format!("Value after ** must be a mapping, not {}", v.full_type_name());
                    for (k, v) in self.unpacked_mapping(&v, message)? {
                        match k.0 {
                            Value::Str(s) if kw.iter().any(|(name, _)| *name == s) => {
                                let message = format!("got multiple values for keyword argument '{s}'");
                                return Err(Self::exc_inexact(ExcKind::TypeError, message));
                            }
                            Value::Str(s) => kw.push((s, v)),
                            _ => return Err(Self::type_error("keywords must be strings")),
                        }
                    }
                }
            }
        }
        Ok(kw)
    }

    pub(super) fn call_one(&mut self, callee: Value, value: Value) -> R<Value> {
        match callee {
            Value::Func(func) => {
                if self.stack.len() < MAX_DEPTH
                    && func.def.returns_item
                    && let [param] = func.def.params.as_slice()
                    && func.def.positional == 1
                    && let [stmt] = &*func.def.body
                    && let StmtKind::Return(Some(Expr::Sub(obj, key))) = &stmt.kind
                    && let (Expr::Name(name), Expr::Const(Value::Str(key))) = (&**obj, &**key)
                    && name.var.get() == param.name.var.get()
                    && let Some(result) = dict_item_hint(&value, key, name)
                {
                    return Ok(result);
                }
                self.invoke(&func, None, [value], Vec::new())
            }
            Value::Type(TypeKind::Str) => super::builtins::str_from_value(self, &value),
            Value::Type(TypeKind::Int) if !matches!(value, Value::Instance(_)) => {
                super::builtins::int_from_value(&value)
            }
            Value::Type(TypeKind::Float) if !matches!(value, Value::Instance(_)) => {
                super::builtins::float_from_value(&value)
            }
            callee => self.call(callee, vec![value], Vec::new()),
        }
    }

    pub fn call(&mut self, callee: Value, mut args: Vec<Value>, kwargs: Keywords) -> R<Value> {
        feedback!(
            "call {}",
            match &callee {
                Value::Builtin(name) => name,
                other => other.type_name(),
            }
        );
        match callee {
            Value::Func(func) => self.invoke(&func, None, args, kwargs),
            Value::Builtin(name) => super::builtins::call_builtin(self, name, args, kwargs),
            Value::Method(m) => {
                let (receiver, name) = (m.0.clone(), m.1.clone());
                super::builtins::call_method(self, receiver, &name, args, kwargs)
            }
            Value::Type(kind) => super::builtins::construct(self, kind, args, kwargs),
            Value::ExcType(kind) => {
                if !kwargs.is_empty() {
                    return unsupported("exception keyword arguments");
                }
                if matches!(
                    kind,
                    ExcKind::CalledProcessError
                        | ExcKind::TimeoutExpired
                        | ExcKind::JSONDecodeError
                        | ExcKind::TomlDecodeError
                        | ExcKind::UnicodeDecodeError
                        | ExcKind::UrlError
                        | ExcKind::HttpError
                ) || kind.is_subclass(ExcKind::OSError) && args.len() > 1
                    || kind.is_subclass(ExcKind::SyntaxError) && args.len() != 1
                {
                    return unsupported("constructing this exception type");
                }
                let mut obj = ExcObj::new(kind, args, true);
                if kind == ExcKind::SystemExit {
                    let code = obj.args.borrow().first().cloned().unwrap_or(Value::None);
                    obj.attrs.push(("code", code));
                }
                if kind.is_subclass(ExcKind::SyntaxError) {
                    let message = obj.args.borrow().first().cloned().unwrap_or(Value::None);
                    let place = ["filename", "lineno", "offset", "text", "end_lineno", "end_offset"];
                    obj.attrs.push(("msg", message));
                    obj.attrs.extend(place.map(|name| (name, Value::None)));
                }
                Ok(Value::Exc(Rc::new(obj)))
            }
            Value::Obj(obj) => super::builtins::call_object(self, &obj, args, kwargs),
            Value::Class(class) => super::classes::instantiate(self, &class, args, kwargs),
            Value::Bound(bound) => {
                let (receiver, func) = (bound.0.clone(), bound.1.clone());
                if let Value::Func(method) = func {
                    return self.invoke(&method, Some(receiver), args, kwargs);
                }
                args.insert(0, receiver);
                match func {
                    Value::Builtin(name) if name.starts_with("BaseException.") || name.starts_with("object.") => {
                        super::classes::call_base_method(self, name, args, kwargs)
                    }
                    other => self.call(other, args, kwargs),
                }
            }
            Value::Instance(ref inst) if let Some(method) = inst.class.lookup_special("__call__") => {
                if let Value::Func(method) = method {
                    return self.invoke(&method, Some(callee), args, kwargs);
                }
                args.insert(0, callee);
                self.call(method, args, kwargs)
            }
            other => Err(Self::type_error(format!("'{}' object is not callable", other.type_name()))),
        }
    }

    // -------------------------------------------------------------- comprehension & iteration

    /// Only a generator immediately consumed by any/all may ignore the set's iteration
    /// order. The target and predicates must be free of effects and unable to raise.
    fn unordered_reduction(&self, comp: &Comp, frame: &Frame, source: &Value) -> bool {
        let [clause] = comp.fors.as_slice() else { return false };
        let Expr::Name(target) = &clause.target else { return false };
        let scalar_set = |set: &KeySet| set.iter().all(|key| scalar_key(&key.0));
        match source {
            Value::Set(set) if scalar_set(&set.borrow()) => {}
            Value::FrozenSet(set) if scalar_set(set) => {}
            _ => return false,
        }
        let pure = |expr| self.scalar_predicate(expr, target.var.get(), frame);
        matches!(target.var.get(), Var::Local(_)) && pure(&comp.elt) && clause.ifs.iter().all(pure)
    }

    fn scalar_predicate(&self, expr: &Expr, target: Var, frame: &Frame) -> bool {
        let simple = |expr| self.scalar_predicate(expr, target, frame);
        match expr {
            Expr::Const(value) => scalar_key(value),
            Expr::Name(name) => name.var.get() == target,
            Expr::And(a, b) | Expr::Or(a, b) => simple(a) && simple(b),
            Expr::Unary(UnaryOp::Not, arg) => simple(arg),
            Expr::Compare(first, rest) => {
                simple(first) && rest.iter().all(|(op, arg)| matches!(op, CmpOp::Eq | CmpOp::Ne) && simple(arg))
            }
            Expr::Call(func, args, _) => {
                let Expr::Name(func) = &**func else { return false };
                let [Arg::Pos(arg), Arg::Pos(Expr::Name(kind))] = args.as_slice() else { return false };
                matches!(self.load(func, frame), Ok(Value::Builtin(&"isinstance")))
                    && matches!(self.load(kind, frame), Ok(Value::Type(_)))
                    && simple(arg)
            }
            _ => false,
        }
    }

    /// The generator a generator expression makes. When what consumes it at once is the builtin
    /// `reduce`, native code may answer instead, or with a list if it takes the `whole`.
    fn generator(
        &mut self,
        comp: &Rc<Comp>,
        f: &mut Frame,
        reduce: Option<super::native::Builtin>,
        whole: bool,
    ) -> R<Generated> {
        use super::native::Builtin::{All, Any};
        let first = comp.fors.first().ok_or_else(|| Ex::Unsupported("empty comprehension".into()))?;
        let source = match &first.iter {
            iter @ Expr::Set(_) => LoopSource::Iterable(self.eval(iter, f)?),
            iter => self.loop_source(iter, f)?,
        };
        let frame = Self::new_frame(&comp.scope, Self::capture(&comp.scope, f));
        let mut cursor = match source {
            LoopSource::SplitLines(text) => Cursor::SplitLines(text),
            LoopSource::Iterable(iterable)
                if matches!(reduce, Some(Any | All)) && self.unordered_reduction(comp, &frame, &iterable) =>
            {
                Cursor::Simple(Iter::Set(SetCursor::new(&iterable, false)?))
            }
            LoopSource::Iterable(iterable) => self.cursor(iterable)?,
        };
        if (reduce.is_some() || whole && comp.fors.len() == 1)
            && let Some(source) = cursor.private()
            && let Some(answer) = super::native::comprehension(self, comp, reduce, source, &frame.closure)
        {
            return Ok(Generated::Answer(answer));
        }
        Ok(Generated::State(GenState { comp: comp.clone(), frame, stack: smallvec![cursor] }))
    }

    #[inline(never)]
    fn eval_comp(&mut self, comp: &Rc<Comp>, f: &mut Frame) -> R<Value> {
        if comp.kind == CompKind::Gen {
            return Ok(match self.generator(comp, f, None, false)? {
                Generated::State(state) => Self::make_iter(Iter::Gen(Box::new(state))),
                Generated::Answer(value) => value,
            });
        }
        let first = comp.fors.first().ok_or_else(|| Ex::Unsupported("empty comprehension".into()))?;
        let iterable = match Self::last_use(&first.iter, f) {
            Some(generator) => generator,
            None => self.eval(&first.iter, f)?,
        };
        if comp.kind == CompKind::List
            && let [clause] = comp.fors.as_slice()
            && let Some(values) = plain_attr_comp(clause, &comp.elt, &iterable)
        {
            return Ok(Value::list(values));
        }
        let mut frame = Self::new_frame(&comp.scope, Self::capture(&comp.scope, f));
        frame.inlined = Some(comp.clone());
        if let [clause] = comp.fors.as_slice() {
            if comp.kind == CompKind::List
                && let Some(values) = self
                    .int_comp(clause, &comp.elt, &iterable, &frame)
                    .or_else(|| string_comp(clause, &comp.elt, &iterable))
            {
                return Ok(Value::list(values));
            }
            let mut cursor = self.cursor(iterable)?;
            if let Some(source) = cursor.private()
                && let Some(made) = super::native::comprehension(self, comp, None, source, &frame.closure)
            {
                return Ok(made);
            }
            let capacity = if clause.ifs.is_empty() { cursor.capacity() } else { 0 };
            return self.materialize_comp(comp, &mut frame, capacity, &mut cursor);
        }
        let mut cursor = self.cursor(iterable)?;
        self.materialize_comp(comp, &mut frame, 0, &mut cursor)
    }

    fn int_comp(&self, clause: &CompFor, elt: &Expr, iterable: &Value, frame: &Frame) -> Option<Vec<Value>> {
        let Expr::Name(target) = &clause.target else { return None };
        let same_target = |expr: &Expr| matches!(expr, Expr::Name(name) if name.var.get() == target.var.get());
        if !clause.ifs.is_empty() || !matches!(target.var.get(), Var::Local(_)) {
            return None;
        }
        match elt {
            Expr::Bin(op, left, right) => {
                let apply = match op {
                    BinOp::Add => i64::checked_add,
                    BinOp::Sub => i64::checked_sub,
                    BinOp::Mul => i64::checked_mul,
                    _ => return None,
                };
                match (&**left, &**right) {
                    (source, Expr::Const(Value::Int(right))) if same_target(source) => {
                        map_ints(iterable, |n| apply(n, *right).map(Value::Int))
                    }
                    (Expr::Const(Value::Int(left)), source) if same_target(source) => {
                        map_ints(iterable, |n| apply(*left, n).map(Value::Int))
                    }
                    _ => None,
                }
            }
            Expr::Call(callee, args, _) if matches!(args.as_slice(), [Arg::Pos(arg)] if same_target(arg)) => {
                let Expr::Name(callee) = &**callee else { return None };
                // The exact conversion has no Python callbacks and cannot rebind the callable.
                match self.load(callee, frame).ok()? {
                    Value::Type(TypeKind::Str) => {
                        map_ints(iterable, |n| Some(Value::str(itoa::Buffer::new().format(n))))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Lets `consume` use up a generator that nothing else refers to, or leave it as it is.
    pub(super) fn with_generator<T>(source: &Value, consume: impl FnOnce(&GenState) -> Option<T>) -> Option<T> {
        let Value::Iter(cell) = source else { return None };
        if Rc::strong_count(cell) != 1 {
            return None;
        }
        let mut iter = cell.try_borrow_mut().ok()?;
        let Iter::Gen(generator) = &*iter else { return None };
        let result = consume(generator)?;
        *iter = Iter::GenDone;
        Some(result)
    }

    /// Sum a pure integer projection over a private range, with k counting from zero.
    pub(super) fn sum_range_projection(source: &GenState, initial: i64) -> Option<R<Value>> {
        let [Cursor::Simple(Iter::Range(start, end, step))] = *source.stack.as_slice() else { return None };
        let [clause] = source.comp.fors.as_slice() else { return None };
        let Expr::Name(target) = &clause.target else { return None };
        if !clause.ifs.is_empty() || !matches!(target.var.get(), Var::Local(_)) {
            return None;
        }
        let [a, b, c] = quadratic(&source.comp.elt, target.var.get(), [i128::from(start), i128::from(step), 0])?;
        let n = range_len(start, end, step);
        // Sum a + b*k + c*k² for 0 <= k < n. Factor out n/6 to keep division exact.
        let slope = b.checked_mul(3)?.checked_add(c.checked_mul(n.checked_mul(2)?.checked_sub(1)?)?)?;
        let scaled = a.checked_mul(6)?.checked_add(slope.checked_mul(n.checked_sub(1)?)?)?;
        let total = scaled.checked_mul(n)?.checked_div(6)?.checked_add(i128::from(initial))?;
        Some(i64::try_from(total).map_or_else(|_| super::bigint::narrow(total.into()), |n| Ok(Value::Int(n))))
    }

    /// Reduce a constant integer projection over strings without making a Python object per match.
    pub(super) fn sum_string_matches(&mut self, source: &GenState, initial: i64) -> Option<R<Value>> {
        let ([clause], [items]) = (source.comp.fors.as_slice(), source.stack.as_slice()) else { return None };
        let Expr::Const(Value::Int(increment)) = &source.comp.elt else { return None };
        let [condition] = clause.ifs.as_slice() else { return None };
        let count = with_string_filter(&clause.target, condition, |test| count_strings(items, test))?;
        // A file may have been consumed. Propagate read failures and promote
        // the result instead of ever retrying an exhausted iterator.
        Some(self.in_generator(source.comp.lines, |_| count).and_then(|count| {
            let count = i128::try_from(count).map_err(|_| integer_overflow())?;
            // An i64 times a count of at most 64 bits plus an i64 fits i128.
            let total = i128::from(*increment).wrapping_mul(count).wrapping_add(i128::from(initial));
            i64::try_from(total).map_or_else(|_| super::bigint::narrow(total.into()), |n| Ok(Value::Int(n)))
        }))
    }

    /// Project numeric fields from dictionary rows, preserving the sum builtin's numeric reduction.
    pub(super) fn sum_row_fields(
        source: &GenState,
        reduce: impl FnOnce(&mut dyn Iterator<Item = R<Value>>) -> R<Value>,
    ) -> Option<Value> {
        let [Cursor::Simple(Iter::List(items, 0))] = source.stack.as_slice() else { return None };
        let items = items.borrow();
        let [clause] = source.comp.fors.as_slice() else { return None };
        let Expr::Name(target) = &clause.target else { return None };
        let (key, name) = row_field(&source.comp.elt, target)?;
        let filter = match clause.ifs.as_slice() {
            [] => None,
            [condition] => Some(row_field(condition, target)?),
            _ => return None,
        };
        let mut values = items.iter().filter_map(|item| {
            let Value::Dict(row) = item else { return Some(unsupported("non-dictionary row")) };
            let row = row.borrow();
            if let Some((key, name)) = &filter {
                match dict_field(&row.map, key, name) {
                    Some(Value::Bool(true)) => {}
                    Some(Value::Bool(false)) => return None,
                    _ => return Some(unsupported("non-boolean row filter")),
                }
            }
            Some(match dict_field(&row.map, &key, name) {
                Some(n @ (Value::Int(_) | Value::Bool(_) | Value::Float(_))) => Ok(n.clone()),
                _ => unsupported("non-numeric row field"),
            })
        });
        reduce(&mut values).ok()
    }

    fn materialize_comp(&mut self, comp: &Comp, frame: &mut Frame, capacity: usize, cursor: &mut Cursor) -> R<Value> {
        match comp.kind {
            CompKind::List => {
                let mut out = Vec::with_capacity(capacity);
                self.comp_items(&comp.fors, cursor, frame, &mut |this, frame| {
                    out.push(this.eval(&comp.elt, frame)?);
                    Ok(true)
                })?;
                Ok(Value::list(out))
            }
            CompKind::Set => {
                let mut out = KeySet::default();
                self.comp_items(&comp.fors, cursor, frame, &mut |this, frame| {
                    let item = this.eval(&comp.elt, frame)?;
                    out.insert(this.element(item)?);
                    Ok(true)
                })?;
                Ok(Value::set(out))
            }
            CompKind::Dict => {
                let capacity = capacity.min(1 << 20);
                let mut out = Map::with_capacity(capacity);
                let value = comp.value.as_ref().ok_or_else(|| Ex::Unsupported("missing comprehension value".into()))?;
                self.comp_items(&comp.fors, cursor, frame, &mut |this, frame| {
                    let key = this.eval(&comp.elt, frame)?;
                    let value = this.eval(value, frame)?;
                    out.insert(this.key(key)?, value);
                    Ok(true)
                })?;
                // Most keys came up more than once.
                if out.len() < capacity >> 2 {
                    out.shrink_to_fit();
                }
                Ok(Value::dict(out))
            }
            CompKind::Gen => unsupported("materializing a generator expression"),
        }
    }

    fn comp_item(&mut self, clause: &CompFor, elt: &Expr, cursor: &mut Cursor, frame: &mut Frame) -> R<Option<Value>> {
        while cursor.bind(self, &clause.target, frame)? {
            if self.comp_conditions(clause, frame)? {
                return self.eval(elt, frame).map(Some);
            }
        }
        Ok(None)
    }

    pub(super) fn comp_conditions(&mut self, clause: &CompFor, frame: &mut Frame) -> R<bool> {
        for cond in &clause.ifs {
            if !self.test(cond, frame)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The next item of a generator expression, which runs in a frame of its own as in `CPython`.
    pub(super) fn gen_next(&mut self, g: &mut GenState) -> R<Option<Value>> {
        self.in_generator(g.comp.lines, |this| this.gen_item(g))
    }

    fn gen_item(&mut self, g: &mut GenState) -> R<Option<Value>> {
        if let [clause] = g.comp.fors.as_slice()
            && let Some(cursor) = g.stack.first_mut()
        {
            self.comp_item(clause, &g.comp.elt, cursor, &mut g.frame)
        } else {
            self.nested_comp_item(&g.comp, &mut g.frame, &mut g.stack)
        }
    }

    pub(super) fn in_generator<T>(&mut self, (start, end): (u32, u32), run: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        self.stack.push(("<genexpr>", start));
        let result = run(self).map_err(|error| self.escape(error));
        if let Err(Ex::Py(exc)) = &result {
            if exc.traceback.borrow().is_empty() {
                exc.traceback.borrow_mut().clone_from(&self.stack);
            }
            // CPython reports the line of the part that failed.
            if start != end && exc.place(self.stack.len()).is_none() {
                exc.library.set(Trace::Unknown);
            }
        }
        self.stack.pop();
        result
    }

    fn nested_comp_item(
        &mut self,
        comp: &Comp,
        frame: &mut Frame,
        stack: &mut SmallVec<[Cursor; 1]>,
    ) -> R<Option<Value>> {
        while let (level, Some(cursor)) = (stack.len().saturating_sub(1), stack.last_mut()) {
            let Some([clause, rest @ ..]) = comp.fors.get(level..) else {
                return unsupported("invalid comprehension level");
            };
            if !cursor.bind(self, &clause.target, frame)? {
                stack.pop();
                continue;
            }
            if !self.comp_conditions(clause, frame)? {
                continue;
            }
            let Some(next) = rest.first() else {
                return self.eval(&comp.elt, frame).map(Some);
            };
            let iterable = self.eval(&next.iter, frame)?;
            stack.push(self.cursor(iterable)?);
        }
        Ok(None)
    }

    fn simple_iter(value: &Value) -> Option<Iter> {
        Some(match value {
            Value::List(list) => Iter::List(list.clone(), 0),
            Value::Tuple(items) => Iter::Tuple(items.clone(), 0),
            Value::Str(text) => Iter::Str(text.clone(), 0),
            Value::Bytes(bytes) => Iter::Bytes(bytes.clone(), 0),
            Value::Range(range) => Iter::Range(range.0, range.1, range.2),
            Value::Dict(dict) => dict_iter(dict, ViewKind::Keys),
            _ => return super::deque::iter(value, false).or_else(|| super::bytearray::iter(value, false)),
        })
    }

    /// Where a loop over `value` starts. It is the only one to refer to a new iterator, whose
    /// reference the caller gives up.
    pub(super) fn cursor(&mut self, value: Value) -> R<Cursor> {
        if matches!(value, Value::Iter(_)) {
            return Ok(Cursor::Shared(value));
        }
        if matches!(value, Value::Set(_) | Value::FrozenSet(_)) {
            return Ok(Cursor::Simple(Iter::Set(SetCursor::new(&value, true)?)));
        }
        Self::simple_iter(&value)
            .map_or_else(|| self.iter_value(&value).map(Cursor::Shared), |iter| Ok(Cursor::Simple(iter)))
    }

    pub fn make_iter(iter: Iter) -> Value {
        Value::Iter(Rc::new(RefCell::new(iter)))
    }

    /// Return an iterator value for any iterable.
    pub fn iter_value(&mut self, value: &Value) -> R<Value> {
        if let Some(iter) = Self::simple_iter(value) {
            return Ok(Self::make_iter(iter));
        }
        let iter = match value {
            Value::Iter(_) => return Ok(value.clone()),
            Value::Set(_) | Value::FrozenSet(_) => Iter::Set(SetCursor::new(value, true)?),
            Value::Obj(obj) => match &**obj {
                Obj::DictView(kind, dict) => dict_iter(dict, *kind),
                Obj::Parents(items) => return self.iter_value(items),
                Obj::File(file) => {
                    super::fs::check_open(file)?;
                    Iter::Lines(obj.clone())
                }
                Obj::CsvReader(_) | Obj::DictReader(_) => Iter::Csv(obj.clone()),
                Obj::Extension(object) => return object.iterate(self, obj),
                Obj::Stream(0) => Iter::StdinLines(super::modules::read_stdin(self)?, 0),
                Obj::Match(_) | Obj::Completed(_) => {
                    return Err(Self::type_error(format!("'{}' object is not iterable", obj.type_name())));
                }
                _ => return unsupported(format!("iterating {}", obj.type_name())),
            },
            Value::Instance(_) => return self.user_iter(value),
            Value::Class(class) if let Some(info) = super::enums::of(class) => {
                return Ok(super::enums::iter(info.listed()));
            }
            other => return Err(Self::type_error(format!("'{}' object is not iterable", other.type_name()))),
        };
        Ok(Self::make_iter(iter))
    }

    fn user_iter(&mut self, value: &Value) -> R<Value> {
        match super::classes::call_special(self, value, "__iter__", Vec::new())? {
            Some(Value::Instance(instance)) if instance.class.has_special("__next__") => {
                Ok(Self::make_iter(Iter::User(Value::Instance(instance))))
            }
            Some(it @ Value::Iter(_)) => Ok(it),
            Some(other) => {
                self.iter_value(&other)?;
                Err(Self::type_error(format!("iter() returned non-iterator of type '{}'", other.type_name())))
            }
            None if super::classes::has_special(value, "__getitem__") => unsupported("iteration through __getitem__"),
            None if let Some(members) = super::enums::flags_in(value) => Ok(super::enums::iter(members)),
            None if let Some(plain) = super::enums::plain(value) => self.iter_value(&plain),
            None => Err(Self::type_error(format!("'{}' object is not iterable", value.type_name()))),
        }
    }

    pub fn next(&mut self, it: &Value) -> R<Option<Value>> {
        let Value::Iter(cell) = it else {
            if let Value::Obj(obj) = it {
                if super::csv::is_reader(it) {
                    return super::csv::next(self, obj);
                }
                // A file is its own iterator.
                if matches!(&**obj, Obj::File(_)) {
                    return super::modules::file_readline(obj);
                }
                if let Obj::Extension(object) = &**obj {
                    return object.next(self, obj);
                }
            }
            return Err(Self::type_error(format!("'{}' object is not an iterator", it.type_name())));
        };
        let mut state = {
            let mut state = cell.borrow_mut();
            if let Some(result) = state.next_simple() {
                return result;
            }
            std::mem::replace(&mut *state, Iter::Running)
        };
        // A Python callback may try to resume this iterator while it is running.
        let result = match state {
            Iter::Walk(walk) => {
                // `os.walk` is a Python generator: its frames show in a traceback.
                let (result, next) = super::modules::walk_next(self, walk);
                state = next;
                super::modules::through_library(result)
            }
            _ => self.advance(&mut state),
        };
        *cell.borrow_mut() = if matches!(result, Ok(Some(_))) {
            state
        } else {
            match state {
                Iter::Gen(_) | Iter::Function(_) => Iter::GenDone,
                // These ask their sources again after the end or an error.
                Iter::Zip(..)
                | Iter::Enumerate(..)
                | Iter::EnumerateOverflow(_)
                | Iter::Map(..)
                | Iter::Filter(..)
                | Iter::Tool(_)
                | Iter::User(_) => state,
                _ => Iter::Done(state.type_name()),
            }
        };
        result
    }

    fn advance(&mut self, state: &mut Iter) -> R<Option<Value>> {
        match state {
            Iter::Gen(g) => self.gen_next(g),
            Iter::Function(generator) => self.resume(generator, Resume::Next),
            Iter::Zip(iters, sources) => {
                if iters.is_empty() {
                    return Ok(None);
                }
                Ok(self
                    .next_many(iters, matches!(sources, Sources::Strict))?
                    .map(|items| Value::short_tuple(&mut items.into())))
            }
            Iter::Enumerate(inner, count) => {
                let Some(value) = self.next(inner)? else {
                    return Ok(None);
                };
                let item = Value::pair(Value::Int(*count), value);
                if let Some(next) = count.checked_add(1) {
                    *count = next;
                } else {
                    *state = Iter::EnumerateOverflow(inner.clone());
                }
                Ok(Some(item))
            }
            Iter::EnumerateOverflow(inner) => {
                if self.next(inner)?.is_some() {
                    Err(integer_overflow())
                } else {
                    Ok(None)
                }
            }
            Iter::Map(func, iters) => {
                let Some(args) = self.next_many(iters, false)? else {
                    return Ok(None);
                };
                self.call(func.clone(), args, Vec::new()).map(Some)
            }
            Iter::Filter(func, inner) => {
                while let Some(value) = self.next(inner)? {
                    let keep = if matches!(func, Value::None) {
                        self.truthy(&value)?
                    } else {
                        let test = self.call(func.clone(), vec![value.clone()], Vec::new())?;
                        self.truthy(&test)?
                    };
                    if keep {
                        return Ok(Some(value));
                    }
                }
                Ok(None)
            }
            Iter::Tool(tool) => tool.next(self),
            Iter::Islice(inner, position, next, end, step) => {
                while *end < 0 || *next < *end {
                    let Some(value) = self.next(inner)? else {
                        break;
                    };
                    let emit = *position == *next;
                    *position = position.saturating_add(1);
                    if emit {
                        *next = next.checked_add(*step).ok_or_else(integer_overflow)?;
                        return Ok(Some(value));
                    }
                }
                Ok(None)
            }
            Iter::Lines(obj) => super::modules::file_readline(obj),
            Iter::Csv(obj) => super::csv::next(self, obj),
            Iter::Regex(scan) => scan.next_value(),
            Iter::Glob(walk) => walk.next_value(),
            Iter::Scan(scan) => scan.next_value(),
            Iter::User(obj) => match super::classes::call_special(self, obj, "__next__", Vec::new()) {
                Ok(Some(value)) => Ok(Some(value)),
                Ok(None) => Err(Self::type_error(format!("'{}' object is not an iterator", obj.type_name()))),
                Err(Ex::Py(e)) if e.kind == ExcKind::StopIteration => {
                    self.returned = e.args.borrow().first().cloned().unwrap_or(Value::None);
                    Ok(None)
                }
                Err(e) => Err(e),
            },
            _ => unsupported("iterator state"),
        }
    }

    fn next_many(&mut self, iters: &[Value], strict: bool) -> R<Option<Vec<Value>>> {
        let mut values = Vec::with_capacity(iters.len());
        let mut iters = iters.iter();
        while let Some(it) = iters.next() {
            if let Some(value) = self.next(it)? {
                values.push(value);
                continue;
            }
            if strict {
                if !values.is_empty() {
                    return unsupported("zip strict length mismatch");
                }
                for other in iters {
                    if self.next(other)?.is_some() {
                        return unsupported("zip strict length mismatch");
                    }
                }
            }
            return Ok(None);
        }
        Ok(Some(values))
    }

    /// Hands on the values of an iterable. Those that code of the program may make come one by
    /// one, so that it sees what became of the ones before, and an error leaves them in place.
    pub fn each_value(&mut self, value: &Value, mut add: impl FnMut(&mut Self, Value) -> R<()>) -> R<()> {
        if !matches!(value, Value::Iter(_) | Value::Instance(_)) {
            return self.collect_values(value)?.into_iter().try_for_each(|item| add(self, item));
        }
        self.each(value, |this, item| add(this, item).map(|()| true)).map(drop)
    }

    pub fn extend_list(&mut self, list: &RefCell<ListItems>, source: &Value) -> R<()> {
        if matches!(source, Value::Iter(_) | Value::Instance(_)) {
            return self.each_value(source, |_, item| {
                list.borrow_mut().push(item);
                Ok(())
            });
        }
        let items = self.collect_values(source)?;
        list.borrow_mut().extend(items);
        Ok(())
    }

    /// Collect an iterable into a vector.
    pub fn collect_values(&mut self, value: &Value) -> R<Vec<Value>> {
        match value {
            Value::List(l) => Ok(l.borrow().clone()),
            Value::Tuple(t) => Ok(t.to_vec()),
            Value::Range(r) => {
                let (start, end, step) = **r;
                let n = range_len(start, end, step);
                if n > 50_000_000 {
                    return unsupported("range too large to materialize");
                }
                let mut values = Vec::with_capacity(usize::try_from(n).map_err(|_| integer_overflow())?);
                values.extend(range_iter(start, end, step).map(Value::Int));
                Ok(values)
            }
            Value::Str(text) => {
                if text.is_ascii() {
                    Ok(text.as_bytes().iter().map(|&byte| ascii_char(byte)).collect())
                } else {
                    Ok(text.chars().map(char_value).collect())
                }
            }
            Value::Bytes(bytes) => Ok(bytes.iter().map(|&byte| Value::Int(i64::from(byte))).collect()),
            Value::Obj(object) if let Obj::Deque(deque) = &**object => {
                Ok(deque.borrow().items.iter().cloned().collect())
            }
            Value::Dict(dict) => Ok(dict.borrow().map.keys().map(|key| key.0.clone()).collect()),
            Value::Set(_) | Value::FrozenSet(_) => {
                SetCursor::new(value, true)?;
                self.collect_unordered(value)
            }
            Value::Obj(object) if let Obj::DictView(kind, dict) = &**object => {
                let map = &dict.borrow().map;
                Ok(match kind {
                    ViewKind::Keys => map.keys().map(|key| key.0.clone()).collect(),
                    ViewKind::Values => map.values().cloned().collect(),
                    ViewKind::Items => {
                        map.iter().map(|(key, value)| Value::pair(key.0.clone(), value.clone())).collect()
                    }
                })
            }
            _ => {
                let mut out = Vec::new();
                self.each(value, |_, item| {
                    out.push(item);
                    Ok(true)
                })?;
                Ok(out)
            }
        }
    }

    /// The first `count` items of an iterable, and the next if there is one.
    fn first(&mut self, value: &Value, count: usize) -> R<Vec<Value>> {
        let mut items = Vec::with_capacity(count);
        self.each(value, |_, item| {
            items.push(item);
            Ok(items.len() <= count)
        })?;
        Ok(items)
    }

    /// Collect an iterable whose order the caller does not observe.
    pub fn collect_unordered(&mut self, value: &Value) -> R<Vec<Value>> {
        match value {
            Value::Set(s) => Ok(s.borrow().iter().map(|k| k.0.clone()).collect()),
            Value::FrozenSet(s) => Ok(s.iter().map(|k| k.0.clone()).collect()),
            _ => self.collect_values(value),
        }
    }

    /// The entries of `**value`, which must be a mapping.
    fn unpacked_mapping(&mut self, value: &Value, message: impl Fn() -> String) -> R<Vec<(Key, Value)>> {
        match value {
            Value::Dict(dict) => {
                Ok(dict.borrow().map.iter().map(|(key, value)| (key.clone(), value.clone())).collect())
            }
            _ if has_keys(value) => self.mapping_items(value),
            Value::Instance(_) => unsupported("** of a user mapping"),
            _ if is_mapping_class(value) => unsupported("** of a class with a method keys"),
            _ => Err(Self::type_error(message())),
        }
    }

    /// Hands on the items of an object with a method `keys`.
    fn items_by_keys(&mut self, mapping: &Value, add: &mut dyn FnMut(Key, Value)) -> R<()> {
        let keys = super::builtins::call_method(self, mapping.clone(), "keys", Vec::new(), Vec::new())?;
        let iterable = match &keys {
            Value::Instance(_) => super::classes::has_special(&keys, "__iter__"),
            Value::Obj(object) => matches!(**object, Obj::DictView(..)),
            _ => matches!(keys, Value::List(_) | Value::Tuple(_) | Value::Dict(_) | Value::Set(_) | Value::Iter(_)),
        };
        if !iterable {
            return unsupported("what this method keys returns");
        }
        for key in self.collect_values(&keys)? {
            let value = self.get_item(mapping, &key)?;
            add(self.key(key)?, value);
        }
        Ok(())
    }

    pub fn mapping_items(&mut self, value: &Value) -> R<Vec<(Key, Value)>> {
        if let Value::Dict(dict) = value {
            return Ok(dict.borrow().map.iter().map(|(key, value)| (key.clone(), value.clone())).collect());
        }
        let mut items = Vec::new();
        self.each_mapping_item(value, &mut |key, value| items.push((key, value)))?;
        Ok(items)
    }

    /// Hands on the items of a mapping, or of an iterable of pairs, one by one as they come.
    pub fn each_mapping_item(&mut self, value: &Value, add: &mut dyn FnMut(Key, Value)) -> R<()> {
        if let Value::Dict(_) = value {
            self.mapping_items(value)?.into_iter().for_each(|(key, value)| add(key, value));
            return Ok(());
        }
        if has_keys(value) {
            return self.items_by_keys(value, add);
        }
        if is_mapping_class(value) {
            return unsupported("a class with a method keys as a mapping");
        }
        let mut index = 0usize;
        self.each(value, |this, item| {
            let items = super::strings::iterable_of(this, &item, "object is not iterable").inspect_err(|error| {
                if let Ex::Py(exc) = error
                    && exc.kind.is_subclass(ExcKind::TypeError)
                {
                    let note = format!("Cannot convert dictionary update sequence element #{index} to a sequence");
                    exc.add_note(Value::string(note));
                }
            })?;
            let [key, value] = <[Value; 2]>::try_from(items).map_err(|items| {
                let message =
                    format!("dictionary update sequence element #{index} has length {}; 2 is required", items.len());
                Self::exc(ExcKind::ValueError, message)
            })?;
            add(this.key(key)?, value);
            index = index.saturating_add(1);
            Ok(true)
        })
        .map(drop)
    }

    // -------------------------------------------------------------- conversions

    pub fn str_value(&mut self, value: &Value) -> R<String> {
        match value {
            Value::Str(s) => Ok(s.to_string()),
            Value::Exc(e) if !e.exact => unsupported("message of an approximated exception"),
            Value::Exc(e) if e.class.is_some() => {
                super::classes::to_str(self, value)?.map_or_else(|| self.exception_text(e), Ok)
            }
            Value::Exc(e) => self.exception_text(e),
            Value::Instance(_) | Value::Class(_) | Value::Bound(_) => {
                super::classes::to_str(self, value)?.map_or_else(|| super::classes::repr(self, value), Ok)
            }
            // Only `python -b` warns about bytes, and that flag (like PYTHONWARNINGS) goes to CPython.
            Value::Tuple(items) if items.class().is_some() => {
                super::classes::to_str(self, value)?.map_or_else(|| self.repr(value), Ok)
            }
            Value::List(_)
            | Value::Tuple(_)
            | Value::Dict(_)
            | Value::Set(_)
            | Value::FrozenSet(_)
            | Value::Bytes(_)
            | Value::Module(_) => self.repr(value),
            Value::Obj(object) if object.any_content(|_| true) => self.repr(value),
            other if address_repr(other) => unsupported("str() of an object with an address"),
            _ => Ok(value.str_string()),
        }
    }

    /// What `BaseException.__str__` and `KeyError.__str__` answer.
    pub fn exception_text(&mut self, exc: &ExcObj) -> R<String> {
        let args = exc.args.borrow().clone();
        match args.as_slice() {
            _ if exc.message.is_some() => Ok(exc.text()),
            [] | [Value::Str(_)] => Ok(exc.text()),
            [single] if exc.kind == ExcKind::KeyError => self.repr(single),
            [single] => self.str_value(single),
            _ => self.repr(&Value::tuple(args)),
        }
    }

    pub fn repr(&mut self, value: &Value) -> R<String> {
        match value {
            Value::Exc(e) if !e.exact => unsupported("repr of an approximated exception"),
            Value::Exc(e) if e.class.is_some() || e.holds_objects() || e.kind == ExcKind::HttpError => {
                super::classes::exception_repr(self, value, e)
            }
            Value::Instance(_) | Value::Class(_) | Value::Bound(_) => super::classes::repr(self, value),
            Value::Module(module) => self.module_repr(module),
            Value::Builtin(name) if **name == "NotImplemented" => Ok("NotImplemented".into()),
            // `argparse` makes one in case a function has no name.
            other if address_repr(other) && self.imports.in_library(self.line()) => Ok(value.repr_string()),
            other if address_repr(other) => unsupported("repr() of an object with an address"),
            Value::Set(s) if !set_is_ordered(&s.borrow()) => unsupported("set display order"),
            Value::FrozenSet(s) if !set_is_ordered(s) => unsupported("set display order"),
            Value::List(_) | Value::Tuple(_) | Value::Dict(_) | Value::Set(_) | Value::FrozenSet(_) | Value::Obj(_) => {
                if contains_opaque(value, 0) {
                    return unsupported("repr() of a container with opaque objects");
                }
                if super::classes::contains_user_objects(value, 0) {
                    let mut out = String::new();
                    super::classes::repr_container(self, value, &mut out, 0)?;
                    return Ok(out);
                }
                Ok(value.repr_string())
            }
            _ => Ok(value.repr_string()),
        }
    }

    pub fn write_stdout(&mut self, text: &str) -> R<()> {
        self.out.text(1, text.as_bytes());
        self.check_stdout()
    }

    pub fn write_stderr(&mut self, text: &str) {
        self.out.text(2, text.as_bytes());
    }

    // -------------------------------------------------------------- operators

    pub fn binop(&mut self, op: BinOp, left: Value, right: Value) -> R<Value> {
        use BinOp::{Add, BitAnd, BitOr, BitXor, Div, Mod, Mul, Sub};
        use Value::{Bool, Bytes, Dict, Float, FrozenSet, Int, List, Set, Str, Tuple};
        if let (Some(lhs), Some(rhs)) = (int_like(&left), int_like(&right)) {
            if matches!((&left, &right), (Bool(_), Bool(_))) && matches!(op, BitAnd | BitOr | BitXor) {
                return Self::int_binop(op, lhs, rhs).map(|value| Bool(as_int(&value) != 0));
            }
            return if op == BinOp::MatMul {
                Err(Self::binop_type_error("@", &left, &right))
            } else {
                Self::int_binop(op, lhs, rhs)
            };
        }
        let number = |value: &Value| matches!(value, Value::BigInt(_) | Int(_) | Bool(_) | Float(_));
        if matches!((&left, &right), (Value::BigInt(_), _) | (_, Value::BigInt(_))) && number(&left) && number(&right) {
            if matches!(left, Float(_)) || matches!(right, Float(_)) {
                return Self::float_binop(op, &left, &right);
            }
            return super::bigint::calculate(op, super::bigint::integer(&left)?, super::bigint::integer(&right)?);
        }
        if matches!(left, Int(_) | Bool(_) | Float(_)) && matches!(right, Int(_) | Bool(_) | Float(_)) {
            return Self::float_binop(op, &left, &right);
        }
        if matches!((&left, &right), (Value::Obj(_), _) | (_, Value::Obj(_)))
            && let Some(result) = super::numpy::binop(self, op, &left, &right)
        {
            return result;
        }
        match (op, &left, &right) {
            (Add, Str(lhs), Str(rhs)) => Ok(Value::string([lhs.as_ref(), rhs.as_ref()].concat())),
            (Add, List(lhs), List(rhs)) => Ok(Value::list([lhs.borrow().as_slice(), rhs.borrow().as_slice()].concat())),
            (_, Tuple(_), _) | (_, _, Tuple(_)) if super::classes::any_user(&left, &right) => {
                super::classes::binop(self, op, left, right)
            }
            (Add, Tuple(lhs), Tuple(rhs)) => Ok(Value::tuple([lhs.as_ref(), rhs.as_ref()].concat())),
            (Add, Bytes(a), _) if let Some(b) = bytes_of(&right) => Ok(Bytes(Shared::from([&**a, &*b].concat()))),
            (Add | Mul, Str(_) | List(_) | Tuple(_) | Bytes(_), other)
                if !super::classes::is_user(other) && !matches!((op, other), (Mul, Int(_) | Bool(_))) =>
            {
                sequence_error(op, &left, &right)
                    .map_or_else(|| Err(Self::binop_type_error(binop_symbol(op), &left, &right)), Err)
            }
            (Mul, seq @ (Str(_) | List(_) | Tuple(_) | Bytes(_)), n @ (Int(_) | Bool(_)))
            | (Mul, n @ (Int(_) | Bool(_)), seq @ (Str(_) | List(_) | Tuple(_) | Bytes(_))) => {
                repeat_sequence(seq, as_int(n))
            }
            (Mod, Bytes(_), _) => unsupported("bytes % formatting"),
            (Mod, Str(fmt), _) => super::format::percent_format(self, fmt, &right).map(Value::string),
            (Div, _, _)
                if !super::classes::is_user(&right)
                    && (is_path(&left) || matches!(left, Str(_)) && is_path(&right)) =>
            {
                super::modules::path_join(&left, &right)
            }
            (BitOr | BitAnd | Sub | BitXor, Set(_) | FrozenSet(_), Set(_) | FrozenSet(_)) => {
                let result = super::sets::operate(op, &left, &right)?;
                Ok(if matches!(left, FrozenSet(_)) { FrozenSet(Rc::new(result)) } else { Value::set(result) })
            }
            (Add | Sub | BitOr | BitAnd, Dict(lhs), Dict(rhs))
                if super::counter::is_counter(&left) && super::counter::is_counter(&right) =>
            {
                super::counter::binop(op, lhs, rhs)
            }
            (Add | Sub | BitOr | BitAnd | BitXor, Dict(_), Dict(_))
                if super::counter::is_counter(&left) || super::counter::is_counter(&right) =>
            {
                unsupported("Counter operator with another mapping")
            }
            (BitOr, Dict(lhs), Dict(rhs)) => {
                let (lhs, rhs) = (lhs.borrow(), rhs.borrow());
                let mut map = lhs.map.clone();
                map.extend(rhs.map.iter().map(|(key, value)| (key.clone(), value.clone())));
                // A dict subclass on the right takes over through its __ror__.
                let kind = if matches!(lhs.kind, DictKind::Plain) { rhs.kind.clone() } else { lhs.kind.clone() };
                Ok(Value::Dict(Rc::new(RefCell::new(super::value::Dict { map, kind }))))
            }
            (BitOr | BitAnd | Sub | BitXor, _, _)
                if super::objects::is_set_view(&left)
                    || super::objects::is_set_view(&right) && !super::classes::is_user(&left) =>
            {
                super::objects::view_binop(self, op, &left, &right)
            }
            (BitOr, Value::Type(_) | Value::Class(_) | Value::ExcType(_), _)
            | (BitOr, _, Value::Type(_) | Value::Class(_) | Value::ExcType(_)) => unsupported("type union"),
            (BitOr, Value::Builtin(name), _) | (BitOr, _, Value::Builtin(name))
                if super::modules::type_of_builtin(name) == "type" =>
            {
                unsupported("type union")
            }
            _ if super::classes::any_user(&left, &right) => super::classes::binop(self, op, left, right),
            _ if super::datetime::of(&left).is_some() || super::datetime::of(&right).is_some() => {
                super::datetime::binop(op, &left, &right)
            }
            _ if let Some(result) = super::bytearray::binop(op, &left, &right) => result,
            _ if super::deque::deque(&left).is_some() || super::deque::deque(&right).is_some() => {
                super::deque::binop(self, op, &left, &right)
            }
            (Mul, other, Str(_) | List(_) | Tuple(_) | Bytes(_)) if !matches!(other, Value::Obj(_)) => {
                sequence_error(op, &left, &right).map_or_else(|| Err(Self::binop_type_error("*", &left, &right)), Err)
            }
            _ => Err(Self::binop_type_error(binop_symbol(op), &left, &right)),
        }
    }

    fn int_binop(op: BinOp, lhs: i64, rhs: i64) -> R<Value> {
        use BinOp::{Add, BitAnd, BitOr, BitXor, Div, FloorDiv, LShift, MatMul, Mod, Mul, Pow, RShift, Sub};
        let value = match op {
            Add => lhs.checked_add(rhs),
            Sub => lhs.checked_sub(rhs),
            Mul => lhs.checked_mul(rhs),
            FloorDiv | Mod | Div if rhs == 0 => return Err(Self::exc(ExcKind::ZeroDivisionError, "division by zero")),
            FloorDiv | Mod => floor_divmod(lhs, rhs).map(|(q, r)| if op == FloorDiv { q } else { r }),
            Div => {
                if !exact_float_int(lhs) || !exact_float_int(rhs) {
                    return super::bigint::promote(op, lhs, rhs);
                }
                let lhs: f64 = lhs.as_();
                let rhs: f64 = rhs.as_();
                return Ok(Value::Float(lhs / rhs));
            }
            Pow if rhs < 0 => {
                if lhs == 0 {
                    return Err(Self::exc(ExcKind::ZeroDivisionError, "zero to a negative power"));
                }
                if !exact_float_int(lhs) {
                    return unsupported("inexact power");
                }
                let base: f64 = lhs.as_();
                return Ok(Value::Float(base.powf(rhs.as_())));
            }
            Pow => u32::try_from(rhs).ok().and_then(|exponent| lhs.checked_pow(exponent)),
            LShift | RShift => {
                if rhs < 0 {
                    return Err(Self::exc(ExcKind::ValueError, "negative shift count"));
                }
                if op == RShift {
                    u32::try_from(rhs.min(63)).ok().and_then(|bits| lhs.checked_shr(bits))
                } else if rhs >= 63 {
                    (lhs == 0).then_some(0)
                } else {
                    let bits = u32::try_from(rhs).map_err(|_| integer_overflow())?;
                    lhs.checked_shl(bits).filter(|shifted| shifted.checked_shr(bits) == Some(lhs))
                }
            }
            BitAnd => Some(lhs & rhs),
            BitOr => Some(lhs | rhs),
            BitXor => Some(lhs ^ rhs),
            MatMul => return unsupported("invalid integer operation"),
        };
        value.map_or_else(|| super::bigint::promote(op, lhs, rhs), |n| Ok(Value::Int(n)))
    }

    fn float_binop(op: BinOp, left: &Value, right: &Value) -> R<Value> {
        use BinOp::{Add, Div, FloorDiv, Mod, Mul, Pow, Sub};
        // The operator is wrong before an int is too large for it.
        if !matches!(op, Add | Sub | Mul | Div | FloorDiv | Mod | Pow) {
            return Err(Self::binop_type_error(binop_symbol(op), left, right));
        }
        let lhs = as_float(left)?;
        let rhs = as_float(right)?;
        let value = match op {
            Add => lhs + rhs,
            Sub => lhs - rhs,
            Mul => lhs * rhs,
            Div | FloorDiv | Mod if float_zero(rhs) => {
                return Err(Self::exc(ExcKind::ZeroDivisionError, "division by zero"));
            }
            Div => lhs / rhs,
            FloorDiv | Mod => {
                let (quotient, remainder) = float_divmod(lhs, rhs);
                if op == FloorDiv { quotient } else { remainder }
            }
            Pow => {
                if float_zero(lhs) && rhs < 0.0 && rhs.is_finite() {
                    return Err(Self::exc(ExcKind::ZeroDivisionError, "zero to a negative power"));
                }
                if lhs < 0.0 && !float_zero(rhs.fract()) {
                    return unsupported("complex result");
                }
                let power = lhs.powf(rhs);
                if power.is_infinite() && lhs.is_finite() && rhs.is_finite() {
                    let args = vec![Value::Int(i64::from(libc::ERANGE)), Value::string(strerror(libc::ERANGE))];
                    return Err(py_error(ExcKind::OverflowError, args, true));
                }
                power
            }
            _ => return Err(Self::binop_type_error(binop_symbol(op), left, right)),
        };
        Ok(Value::new_float(value))
    }

    fn binop_type_error(symbol: &str, a: &Value, b: &Value) -> Ex {
        if matches!(a, Value::Obj(_)) || matches!(b, Value::Obj(_)) {
            return Ex::Unsupported(format!("operator {symbol} on library objects"));
        }
        let message = format!("unsupported operand type(s) for {symbol}: '{}' and '{}'", a.type_name(), b.type_name());
        Self::exact(ExcKind::TypeError, message)
    }

    /// A comparison chain's value: it stops at the first false link and evaluates to it.
    #[inline(never)]
    fn eval_compare(&mut self, first: &Expr, rest: &[(CmpOp, Expr)], f: &mut Frame) -> R<Value> {
        if let Some(result) = self.peek_compare(first, rest, f) {
            return Ok(Value::Bool(result));
        }
        let mut left = self.eval(first, f)?;
        let mut result = Value::Bool(true);
        for (index, (op, right)) in rest.iter().enumerate() {
            let right = self.eval(right, f)?;
            feedback!("compare {op:?} {} {}", shape!(&left), shape!(&right));
            result = self.compare_value(*op, &left, &right)?;
            let is_last = index.saturating_add(1) == rest.len();
            if !is_last && !matches!(result, Value::Bool(true)) && !self.truthy(&result)? {
                return Ok(result);
            }
            left = right;
        }
        Ok(result)
    }

    /// `a op b` as an expression's value: a user class's rich comparison can return anything.
    fn compare_value(&mut self, op: CmpOp, a: &Value, b: &Value) -> R<Value> {
        if !matches!(op, CmpOp::Is | CmpOp::IsNot | CmpOp::In | CmpOp::NotIn)
            && (super::classes::is_user(a) || super::classes::is_user(b))
        {
            return super::classes::rich_compare_value(self, op, a, b);
        }
        if let Some(result) = super::numpy::compare(self, op, a, b) {
            return result;
        }
        self.compare(op, a, b).map(Value::Bool)
    }

    pub fn compare(&mut self, op: CmpOp, a: &Value, b: &Value) -> R<bool> {
        let numbers = match (a, b) {
            (Value::Int(a), Value::Int(b)) => ordered(op, a, b),
            (Value::Float(a), Value::Float(b)) => ordered(op, a, b),
            _ => None,
        };
        if let Some(result) = numbers {
            return Ok(result);
        }
        if let Some(result) = super::numpy::compare(self, op, a, b) {
            return self.truthy(&result?);
        }
        match op {
            CmpOp::Eq | CmpOp::Ne => {
                let eq = py_eq(a, b);
                if take_user_eq() {
                    return super::classes::rich_compare(self, op, a, b);
                }
                Ok(eq == (op == CmpOp::Eq))
            }
            CmpOp::Is => Ok(identity(a, b)?),
            CmpOp::IsNot => Ok(!identity(a, b)?),
            CmpOp::In => self.contains(b, a),
            CmpOp::NotIn => Ok(!self.contains(b, a)?),
            CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
                if super::classes::is_user(a) || super::classes::is_user(b) {
                    return super::classes::rich_compare(self, op, a, b);
                }
                if let (Value::Dict(x), Value::Dict(y)) = (a, b)
                    && super::counter::is_counter(a)
                    && super::counter::is_counter(b)
                {
                    return super::counter::compare(op, x, y);
                }
                Ok(self.order(a, b, op)?.is_some_and(|order| match op {
                    CmpOp::Lt => order.is_lt(),
                    CmpOp::Le => order.is_le(),
                    CmpOp::Gt => order.is_gt(),
                    _ => order.is_ge(),
                }))
            }
        }
    }

    /// How two builtin values compare as far as `op` asks: `None` when it does not hold.
    fn order(&mut self, a: &Value, b: &Value, op: CmpOp) -> R<Option<Ordering>> {
        use Value::{Bool, Bytes, Float, FrozenSet, Func, Int, Iter, List, Obj, Set, Str, Tuple};
        match (a, b) {
            (Int(lhs), Int(rhs)) => Ok(Some(lhs.cmp(rhs))),
            (Value::BigInt(n), Int(_) | Bool(_) | Float(_) | Value::BigInt(_)) => Ok(super::bigint::compare(n, b)),
            (Int(_) | Bool(_) | Float(_), Value::BigInt(n)) => Ok(super::bigint::compare(n, a).map(Ordering::reverse)),
            (Int(n), Float(f)) if !exact_float_int(*n) => Ok(super::bigint::compare_float(&(*n).into(), *f)),
            (Float(f), Int(n)) if !exact_float_int(*n) => {
                Ok(super::bigint::compare_float(&(*n).into(), *f).map(Ordering::reverse))
            }
            (Int(_) | Bool(_) | Float(_), Int(_) | Bool(_) | Float(_)) => {
                if let (Some(lhs), Some(rhs)) = (int_like(a), int_like(b)) {
                    return Ok(Some(lhs.cmp(&rhs)));
                }
                Ok(as_float(a)?.partial_cmp(&as_float(b)?))
            }
            (Str(lhs), Str(rhs)) => Ok(Some(lhs.cmp(rhs))),
            (Bytes(lhs), Bytes(rhs)) => Ok(Some(lhs.cmp(rhs))),
            (List(lhs), List(rhs)) => {
                let lhs = lhs.borrow().clone();
                let rhs = rhs.borrow().clone();
                self.order_sequence(&lhs, &rhs, op)
            }
            (Tuple(lhs), Tuple(rhs)) => self.order_sequence(lhs, rhs, op),
            (Set(_) | FrozenSet(_), Set(_) | FrozenSet(_)) => super::sets::with(a, b, |lhs, rhs| {
                let within = |a: &KeySet, b: &KeySet| a.iter().all(|key| b.contains(key));
                match op {
                    CmpOp::Lt => (lhs.len() < rhs.len() && within(lhs, rhs)).then_some(Ordering::Less),
                    CmpOp::Le => (lhs.len() <= rhs.len() && within(lhs, rhs)).then_some(Ordering::Less),
                    CmpOp::Gt => (lhs.len() > rhs.len() && within(rhs, lhs)).then_some(Ordering::Greater),
                    _ => (lhs.len() >= rhs.len() && within(rhs, lhs)).then_some(Ordering::Greater),
                }
            }),
            _ if super::datetime::of(a).is_some() || super::datetime::of(b).is_some() => {
                super::datetime::order(a, b, op)
            }
            (Obj(_), _) | (_, Obj(_)) if let Some((a, b)) = super::enums::plain_pair(a, b) => {
                super::enums::unwrapped(self.order(&a, &b, op))
            }
            (Obj(_), _) | (_, Obj(_)) if let (Some(lhs), Some(rhs)) = (bytes_of(a), bytes_of(b)) => {
                Ok(Some(lhs.cmp(&rhs)))
            }
            (Obj(lhs), Obj(rhs)) => match (&**lhs, &**rhs) {
                (super::objects::Obj::Path(lhs), super::objects::Obj::Path(rhs)) => {
                    Ok(Some(super::modules::path_parts(lhs).cmp(&super::modules::path_parts(rhs))))
                }
                _ => unsupported("ordering library objects"),
            },
            _ if matches!(a, Obj(_) | Iter(_) | Func(_)) || matches!(b, Obj(_) | Iter(_) | Func(_)) => {
                unsupported("ordering library objects")
            }
            _ => {
                let symbol = match op {
                    CmpOp::Lt => "<",
                    CmpOp::Le => "<=",
                    CmpOp::Gt => ">",
                    _ => ">=",
                };
                Err(Self::exact(
                    ExcKind::TypeError,
                    format!(
                        "'{symbol}' not supported between instances of '{}' and '{}'",
                        a.type_name(),
                        b.type_name()
                    ),
                ))
            }
        }
    }

    fn order_sequence(&mut self, lhs: &[Value], rhs: &[Value], op: CmpOp) -> R<Option<Ordering>> {
        for (left, right) in lhs.iter().zip(rhs) {
            let equal = same_or_eq(left, right);
            let equal =
                if take_user_eq() { super::classes::rich_compare(self, CmpOp::Eq, left, right)? } else { equal };
            if !equal {
                if super::classes::is_user(left) || super::classes::is_user(right) {
                    let holds = super::classes::rich_compare(self, op, left, right)?;
                    let order = if matches!(op, CmpOp::Lt | CmpOp::Le) { Ordering::Less } else { Ordering::Greater };
                    return Ok(holds.then_some(order));
                }
                return self.order(left, right, op);
            }
        }
        Ok(Some(lhs.len().cmp(&rhs.len())))
    }

    pub fn contains(&mut self, container: &Value, item: &Value) -> R<bool> {
        if let Value::Instance(_) = container {
            if let Some(r) = super::classes::call_special(self, container, "__contains__", [item.clone()])? {
                return self.truthy(&r);
            }
            if let Some(found) = super::enums::flag_holds(container, item) {
                return found;
            }
            if let Some(plain) = super::enums::plain(container) {
                return self.contains(&plain, item);
            }
            if !super::classes::has_special(container, "__iter__")
                && !super::classes::has_special(container, "__getitem__")
            {
                return Err(Self::exc_inexact(
                    ExcKind::TypeError,
                    format!("argument of type '{}' is not a container or iterable", container.type_name()),
                ));
            }
            let it = self.iter_value(container)?;
            return self.iter_contains(&it, item, true);
        }
        if let Value::List(_) | Value::Tuple(_) = container
            && super::classes::is_user(item)
        {
            let items = self.collect_values(container)?;
            for v in &items {
                if self.same(v, item)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if let Value::Class(class) = container
            && let Some(info) = super::enums::of(class)
        {
            return super::enums::holds(self, class, info, item);
        }
        let found = self.contains_builtin(container, &super::enums::resolved(item))?;
        if take_user_eq() {
            return unsupported("membership test calling a user __eq__");
        }
        Ok(found)
    }

    fn iter_contains(&mut self, iter: &Value, item: &Value, user_equality: bool) -> R<bool> {
        while let Some(value) = self.next(iter)? {
            if value.is(item)
                || if user_equality {
                    super::classes::rich_compare(self, CmpOp::Eq, &value, item)?
                } else {
                    same_or_eq(&value, item)
                }
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn contains_builtin(&mut self, container: &Value, item: &Value) -> R<bool> {
        match container {
            Value::Str(s) => match item {
                Value::Str(sub) => Ok(s.contains(&**sub)),
                other => Err(Self::type_error(format!(
                    "'in <string>' requires string as left operand, not {}",
                    other.type_name()
                ))),
            },
            Value::List(l) => Ok(l.borrow().iter().any(|v| same_or_eq(v, item))),
            Value::Tuple(t) => Ok(t.iter().any(|v| same_or_eq(v, item))),
            Value::Dict(d) => {
                let key = self.key_ref(item, "dict key")?;
                Ok(d.borrow().map.contains_key(&key))
            }
            Value::Set(s) => {
                let key = self.key_ref(item, "set element")?;
                Ok(s.borrow().contains(&key))
            }
            Value::FrozenSet(s) => {
                let key = self.key_ref(item, "set element")?;
                Ok(s.contains(&key))
            }
            Value::Range(r) => {
                let (start, end, step) = **r;
                match item {
                    _ if let Some(needle) = int_like(item) => Ok(range_contains(start, end, step, needle)),
                    // Other values compare against each element: only an integral float can match.
                    Value::Float(x) => {
                        Ok(x.fract() == 0.0
                            && x.to_i64().is_some_and(|needle| range_contains(start, end, step, needle)))
                    }
                    Value::Instance(_) | Value::Obj(_) => unsupported("range membership of an object"),
                    _ => Ok(false),
                }
            }
            Value::Bytes(b) => match &super::bytearray::frozen(item) {
                Value::Bytes(sub) => Ok(match sub.as_ref() {
                    [] => true,
                    &[byte] => memchr::memchr(byte, b).is_some(),
                    sub => memchr::memmem::find(b, sub).is_some(),
                }),
                Value::Int(needle) => {
                    let byte = u8::try_from(*needle)
                        .map_err(|_| Self::exc(ExcKind::ValueError, "byte must be in range(0, 256)"))?;
                    Ok(memchr::memchr(byte, b).is_some())
                }
                Value::Bool(needle) => Ok(memchr::memchr(u8::from(*needle), b).is_some()),
                Value::BigInt(_) => Err(Self::exc(ExcKind::ValueError, "byte must be in range(0, 256)")),
                Value::Instance(_) => unsupported("bytes membership of an object"),
                other => Err(Self::type_error(format!("a bytes-like object is required, not '{}'", other.type_name()))),
            },
            Value::Obj(o) => match &**o {
                Obj::DictView(ViewKind::Keys, d) => {
                    let key = self.key_ref(item, "dict key")?;
                    Ok(d.borrow().map.contains_key(&key))
                }
                Obj::DictView(ViewKind::Values, d) => Ok(d.borrow().map.values().any(|v| same_or_eq(v, item))),
                Obj::DictView(ViewKind::Items, d) => {
                    let Value::Tuple(pair) = item else { return Ok(false) };
                    let [key, value] = &**pair else { return Ok(false) };
                    let key = self.key_ref(key, "dict key")?;
                    Ok(d.borrow().map.get(&key).is_some_and(|item| same_or_eq(item, value)))
                }
                Obj::Deque(deque) => Ok(deque.borrow().items.iter().any(|v| same_or_eq(v, item))),
                Obj::Extension(object) => object.holds(item),
                Obj::ByteArray(bytes) => super::bytearray::contains(bytes, item),
                Obj::Parents(items) => self.contains_builtin(items, item),
                _ => unsupported("membership test on library object"),
            },
            Value::Iter(_) => self.iter_contains(container, item, false),
            other => Err(Self::type_error(format!(
                "argument of type '{}' is not a container or iterable",
                other.type_name()
            ))),
        }
    }

    // -------------------------------------------------------------- subscripts

    pub fn get_item(&mut self, obj: &Value, index: &Value) -> R<Value> {
        feedback!("subscript {} {}", shape!(obj), shape!(index));
        if let Value::Instance(_) = obj {
            if let Some(plain) = super::enums::plain(obj) {
                return super::enums::unwrapped(self.get_item(&plain, index));
            }
            return super::classes::call_special(self, obj, "__getitem__", [index.clone()])?
                .ok_or_else(|| Self::type_error(format!("'{}' object is not subscriptable", obj.type_name())));
        }
        if let Value::Class(class) = obj {
            if let Some(info) = super::enums::of(class) {
                return super::enums::named(self, info, index);
            }
            return unsupported("class subscription");
        }
        match obj {
            Value::List(_) | Value::Tuple(_) | Value::Str(_) | Value::Bytes(_) | Value::Range(_)
                if let Some(plain) = super::enums::plain(index) =>
            {
                self.get_item(obj, &plain)
            }
            Value::List(_) | Value::Tuple(_) | Value::Str(_) | Value::Bytes(_) | Value::Range(_)
                if let Value::Obj(object) = index
                    && let Some(slice) = super::extension::cast::<super::extension::Slice>(object) =>
            {
                let [lo, hi, step] = slice.parts()?;
                Self::get_slice(obj, lo, hi, step)
            }
            Value::List(list) => Self::sequence_item(&list.borrow(), index, "list").cloned(),
            Value::Tuple(tuple) => Self::sequence_item(tuple, index, "tuple").cloned(),
            Value::Str(text) => {
                let (ascii, chars) = super::strindex::shape(text);
                let pos = Self::seq_index(index, chars, "string")?;
                let character = if ascii { text.get(pos..=pos) } else { super::strindex::char_at(text, pos) };
                character.map(Value::str).ok_or_else(|| Ex::Unsupported("invalid string index".into()))
            }
            Value::Bytes(bytes) => Self::sequence_item(bytes, index, "index").map(|&byte| Value::Int(i64::from(byte))),
            Value::Range(range) => {
                let (start, end, step) = **range;
                let len = usize::try_from(range_len(start, end, step))
                    .map_err(|_| Ex::Unsupported("range length exceeds native indexing".into()))?;
                let pos = Self::seq_index(index, len, "range object")?;
                let pos = i128::try_from(pos).map_err(|_| integer_overflow())?;
                i64::try_from(range_value(start, step, pos)).map(Value::Int).map_err(|_| integer_overflow())
            }
            Value::Dict(d) => {
                let key = self.key_ref(index, "dict key")?;
                if let Some(v) = d.borrow().map.get(&key) {
                    return Ok(v.clone());
                }
                let kind = d.borrow().kind.clone();
                match kind {
                    DictKind::Default(factory) if !matches!(factory, Value::None) => {
                        let v = self.call(factory, Vec::new(), Vec::new())?;
                        d.borrow_mut().map.insert(Key(index.clone()), v.clone());
                        Ok(v)
                    }
                    DictKind::Counter => Ok(Value::Int(0)),
                    _ => Err(py_error(ExcKind::KeyError, vec![index.clone()], true)),
                }
            }
            Value::Obj(o) => match &**o {
                Obj::Match(m) => super::modules::match_group(m, index),
                Obj::Deque(deque) => super::deque::get(deque, index),
                Obj::ByteArray(bytes) => super::bytearray::get(bytes, index),
                Obj::Extension(object) => object.item(self, index),
                Obj::Parents(items) => self.get_item(items, index).map_err(|error| match error {
                    Ex::Py(exc) if exc.kind == ExcKind::IndexError => Self::exc_inexact(exc.kind, exc.text()),
                    _ => Ex::Unsupported("an index of Path.parents".into()),
                }),
                _ => unsupported(format!("subscripting {}", o.type_name())),
            },
            // Only the library gets to see it, as a base of its classes.
            Value::Builtin(name) if **name == "typing.Generic" => Ok(obj.clone()),
            other => Err(Self::not_subscriptable(other)),
        }
    }

    #[cold]
    fn not_subscriptable(value: &Value) -> Ex {
        match value {
            Value::Type(_) | Value::Builtin(_) | Value::Class(_) => Ex::Unsupported("generic alias subscript".into()),
            Value::ExcType(kind) => Self::type_error(format!("type '{}' is not subscriptable", kind.short_name())),
            other => Self::type_error(format!("'{}' object is not subscriptable", other.type_name())),
        }
    }

    fn sequence_item<'a, T>(items: &'a [T], index: &Value, what: &str) -> R<&'a T> {
        let pos = Self::seq_index(index, items.len(), what)?;
        items.get(pos).ok_or_else(|| Ex::Unsupported("invalid sequence index".into()))
    }

    fn seq_index(index: &Value, len: usize, what: &str) -> R<usize> {
        let Some(index) = int_like(index) else {
            let given = index.type_name();
            return Err(match (index, what) {
                (Value::BigInt(_), "range object") => Self::exc(ExcKind::IndexError, "range object index out of range"),
                (Value::BigInt(_), _) => Self::exc(ExcKind::IndexError, "cannot fit 'int' into an index-sized integer"),
                (_, "string") => Self::type_error(format!("string indices must be integers, not '{given}'")),
                (_, "range object") => {
                    Self::type_error(format!("range indices must be integers or slices, not {given}"))
                }
                (_, "index") => Self::type_error(format!("byte indices must be integers or slices, not {given}")),
                _ => Self::type_error(format!("{what} indices must be integers or slices, not {given}")),
            });
        };
        usize::try_from(index.unsigned_abs())
            .ok()
            .and_then(|offset| if index < 0 { len.checked_sub(offset) } else { Some(offset) })
            .filter(|&pos| pos < len)
            .ok_or_else(|| match what {
                "index" => Self::exc(ExcKind::IndexError, "index out of range"),
                _ => Self::exc(ExcKind::IndexError, format!("{what} index out of range")),
            })
    }

    pub fn get_slice(obj: &Value, lo: Option<i64>, hi: Option<i64>, step: Option<i64>) -> R<Value> {
        if step == Some(0) {
            return Err(Self::zero_step(obj));
        }
        let step = step.unwrap_or(1);
        match obj {
            Value::List(list) => Ok(Value::list(slice_items(&list.borrow(), lo, hi, step))),
            Value::Tuple(tuple) => Ok(Value::tuple(slice_items(tuple, lo, hi, step))),
            Value::Bytes(bytes) => Ok(Value::Bytes(Shared::from(slice_items(bytes, lo, hi, step)))),
            Value::Str(text) if step == 1 => {
                let (ascii, chars) = super::strindex::shape(text);
                let (start, end, _) = slice_indices(chars, lo, hi, step);
                let mut span = contiguous_slice(start, end)?;
                if !ascii {
                    span = super::strindex::byte_offset(text, span.start)..super::strindex::byte_offset(text, span.end);
                }
                text.get(span).map(Value::str).ok_or_else(|| Ex::Unsupported("invalid string slice".into()))
            }
            Value::Str(text) if text.is_ascii() => {
                let bytes = slice_items(text.as_bytes(), lo, hi, step);
                String::from_utf8(bytes).map(Value::string).map_err(|_| Ex::Unsupported("invalid ASCII slice".into()))
            }
            Value::Str(text) => {
                let chars: Vec<_> = text.chars().collect();
                Ok(Value::string(slice_items(&chars, lo, hi, step).into_iter().collect()))
            }
            Value::Range(range) => {
                let (start, end, stride) = **range;
                let overflow = || Ex::Unsupported("range slice exceeds native integers".into());
                let len = usize::try_from(range_len(start, end, stride))
                    .ok()
                    .filter(|&len| isize::try_from(len).is_ok())
                    .ok_or_else(|| Ex::Unsupported("range length exceeds native slicing".into()))?;
                let (first, end, _) = slice_indices(len, lo, hi, step);
                let first = i64::try_from(range_value(start, stride, i128::from(first))).map_err(|_| overflow())?;
                let end = i64::try_from(range_value(start, stride, i128::from(end))).map_err(|_| overflow())?;
                let step = stride.checked_mul(step).ok_or_else(overflow)?;
                Ok(Value::Range(Rc::new((first, end, step))))
            }
            Value::Obj(obj) => match &**obj {
                Obj::ByteArray(bytes) => Ok(super::bytearray::slice(bytes, lo, hi, step)),
                Obj::Parents(items) => Self::get_slice(items, lo, hi, Some(step)),
                Obj::Extension(object) => object.slice(lo, hi, step),
                _ => unsupported(format!("slicing {}", obj.type_name())),
            },
            // The slice itself is the key.
            Value::Dict(_) => unsupported("a slice as a key"),
            Value::Instance(_) if super::classes::has_special(obj, "__getitem__") => unsupported("a slice as a key"),
            Value::Instance(_) if let Some(plain) = super::enums::plain(obj) => {
                Self::get_slice(&plain, lo, hi, Some(step))
            }
            other => Err(Self::not_subscriptable(other)),
        }
    }

    /// The error for a step of zero, unless `obj` takes no slices at all.
    #[cold]
    fn zero_step(obj: &Value) -> Ex {
        let error = Self::exc(ExcKind::ValueError, "slice step cannot be zero");
        Self::get_slice(obj, None, None, None).err().unwrap_or(error)
    }

    fn slice_step(step: Option<i64>) -> R<i64> {
        match step.unwrap_or(1) {
            0 => Err(Self::exc(ExcKind::ValueError, "slice step cannot be zero")),
            step => Ok(step),
        }
    }

    fn list_assignment_index(index: &Value, len: usize) -> R<usize> {
        Self::seq_index(index, len, "list").map_err(|error| match error {
            Ex::Py(e) if e.kind == ExcKind::IndexError && !matches!(index, Value::BigInt(_)) => {
                Self::exc(ExcKind::IndexError, "list assignment index out of range")
            }
            other => other,
        })
    }

    pub fn set_item(&mut self, obj: &Value, index: Value, value: Value) -> R<()> {
        if let Value::Instance(_) = obj {
            let large = matches!(index, Value::BigInt(_));
            return match super::classes::call_special(self, obj, "__setitem__", [index, value])? {
                Some(_) => Ok(()),
                None if large => unsupported("an index beyond 64 bits"),
                None if super::classes::has_special(obj, "__delitem__") => unsupported("a class without __setitem__"),
                None => Err(Self::type_error(format!("'{}' object does not support item assignment", obj.type_name()))),
            };
        }
        match obj {
            Value::List(_) if let Some(plain) = super::enums::plain(&index) => self.set_item(obj, plain, value),
            Value::List(list) => {
                let mut list = list.borrow_mut();
                let pos = Self::list_assignment_index(&index, list.len())?;
                let Some(slot) = list.get_mut(pos) else {
                    return unsupported("invalid list assignment index");
                };
                *slot = value;
                Ok(())
            }
            Value::Dict(d) => {
                let key = self.key(index)?;
                d.borrow_mut().map.insert(key, value);
                Ok(())
            }
            _ if let Some(deque) = super::deque::deque(obj) => super::deque::set(deque, &index, value),
            _ if let Some(bytes) = super::bytearray::of(obj) => super::bytearray::set(bytes, &index, &value),
            Value::Obj(object) => match &**object {
                Obj::Extension(object) => object.set_item(self, &index, &value),
                _ => unsupported("item assignment on library object"),
            },
            _ if matches!(index, Value::BigInt(_)) => unsupported("an index beyond 64 bits"),
            other => Err(Self::type_error(format!("'{}' object does not support item assignment", other.type_name()))),
        }
    }

    fn set_slice(&mut self, obj: &Value, lo: Option<i64>, hi: Option<i64>, step: Option<i64>, value: &Value) -> R<()> {
        if let Some(bytes) = super::bytearray::of(obj) {
            return super::bytearray::set_slice(self, bytes, (lo, hi, Self::slice_step(step)?), value);
        }
        let Value::List(l) = obj else {
            return unsupported("slice assignment");
        };
        let step = Self::slice_step(step)?;
        if step != 1
            && let Value::List(source) = value
            && !Rc::ptr_eq(source, l)
        {
            return assign_stepped(&mut l.borrow_mut(), (lo, hi, step), source.borrow().iter().cloned(), "sequence");
        }
        let items = self
            .collect_values(value)
            .map_err(|error| super::strings::not_iterable_as(error, value, "must assign iterable to extended slice"))?;
        let mut list = l.borrow_mut();
        if step != 1 {
            return assign_stepped(&mut list, (lo, hi, step), items.into_iter(), "sequence");
        }
        let (start, end, _) = slice_indices(list.len(), lo, hi, 1);
        list.splice(contiguous_slice(start, end)?, items);
        Ok(())
    }

    fn del_item(&mut self, obj: &Value, index: &Value) -> R<()> {
        match obj {
            Value::List(_) if let Some(plain) = super::enums::plain(index) => self.del_item(obj, &plain),
            Value::List(list) => {
                let mut list = list.borrow_mut();
                let pos = Self::list_assignment_index(index, list.len())?;
                list.remove(pos);
                Ok(())
            }
            Value::Dict(d) => {
                let key = self.key(index.clone())?;
                let mut dict = d.borrow_mut();
                if dict.map.remove(&key).is_none() && !matches!(dict.kind, DictKind::Counter) {
                    return Err(py_error(ExcKind::KeyError, vec![index.clone()], true));
                }
                Ok(())
            }
            _ if let Some(deque) = super::deque::deque(obj) => super::deque::delete(deque, index),
            _ if let Some(bytes) = super::bytearray::of(obj) => super::bytearray::delete(bytes, index),
            Value::Obj(_) => unsupported("item deletion on library object"),
            other if super::classes::has_special(other, "__delitem__") => {
                super::classes::call_special(self, other, "__delitem__", [index.clone()]).map(|_| ())
            }
            other if super::classes::has_special(other, "__setitem__") => unsupported("a class without __delitem__"),
            other => Err(Self::no_deletion(other, index)),
        }
    }

    /// The error for `del obj[index]` where it has no items to delete.
    #[cold]
    fn no_deletion(obj: &Value, index: &Value) -> Ex {
        if matches!(index, Value::BigInt(_)) {
            return Ex::Unsupported("an index beyond 64 bits".into());
        }
        // A class of the program has the slots of a sequence too, which an index gets to.
        let sequence = matches!(
            obj,
            Value::Str(_)
                | Value::Bytes(_)
                | Value::Tuple(_)
                | Value::Set(_)
                | Value::FrozenSet(_)
                | Value::Range(_)
                | Value::Instance(_)
        ) || matches!(obj, Value::Exc(exc) if exc.class.is_some())
            || matches!(obj, Value::Iter(_)) && obj.type_name().contains('.');
        let not = if sequence && int_like(index).is_some() { "doesn't" } else { "does not" };
        Self::type_error(format!("'{}' object {not} support item deletion", obj.type_name()))
    }

    fn del_slice(obj: &Value, lo: Option<i64>, hi: Option<i64>, step: Option<i64>) -> R<()> {
        if let Some(bytes) = super::bytearray::of(obj) {
            return super::bytearray::del_slice(bytes, (lo, hi, Self::slice_step(step)?));
        }
        let Value::List(l) = obj else {
            return unsupported("slice deletion");
        };
        let step = Self::slice_step(step)?;
        let mut list = l.borrow_mut();
        delete_slice(&mut list, (lo, hi, step))
    }

    /// `get_attr` for a name spelled out in the program.
    fn read_attr(&mut self, obj: &Value, name: &AttrName) -> R<Value> {
        if let Value::Instance(inst) = obj {
            feedback!("attr {}.{}", obj.type_name(), name.id);
            return super::classes::read_attr(self, obj, inst, name);
        }
        if !matches!(obj, Value::Str(_) | Value::List(_) | Value::Set(_) | Value::Bytes(_)) || name.special {
            return self.get_attr(obj, &name.id);
        }
        let kind = Some(std::mem::discriminant(obj));
        if name.had_by.get() == kind {
            return Ok(Value::Method(Rc::new((obj.clone(), name.id.clone()))));
        }
        let value = self.get_attr(obj, &name.id)?;
        if matches!(value, Value::Method(_)) {
            name.had_by.set(kind);
        }
        Ok(value)
    }

    /// `set_attr` for a name spelled out in the program.
    fn write_attr(&mut self, obj: &Value, name: &AttrName, value: Value) -> R<()> {
        if let Value::Instance(inst) = obj {
            return super::classes::write_attr(self, inst, obj, name, value);
        }
        super::builtins::set_attr(self, obj, &name.id, value)
    }

    pub fn get_attr(&mut self, obj: &Value, name: &str) -> R<Value> {
        feedback!("attr {}.{name}", obj.type_name());
        if super::attrs::is_snapshot(name) {
            return super::classes::snapshot(obj);
        }
        match obj {
            Value::Module(m) => {
                self.finish_lazy_import(m)?;
                super::modules::module_attr(self, m, name)
            }
            Value::Instance(inst) => super::classes::instance_attr(self, obj, inst, name),
            Value::Class(class) => super::classes::class_attr(class, name),
            Value::Tuple(items) if let Some(class) = items.class() => super::named::attr(self, obj, class, name),
            _ => super::builtins::get_attr(self, obj, name),
        }
    }
}

thread_local! {
    /// Set by `py_eq` when it compared a user object whose class defines equality.
    static USER_EQ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn note_user_eq() {
    USER_EQ.with(|f| f.set(true));
}

pub fn take_user_eq() -> bool {
    USER_EQ.with(|f| f.replace(false))
}

const fn is_mapping_class(value: &Value) -> bool {
    matches!(value, Value::Type(TypeKind::Dict | TypeKind::DefaultDict | TypeKind::Counter | TypeKind::OrderedDict))
}

/// Whether a mapping is made from this object through its method `keys`.
fn has_keys(value: &Value) -> bool {
    match value {
        Value::Instance(_) => super::classes::has_special(value, "keys"),
        Value::Obj(obj) => matches!(&**obj, Obj::Extension(object) if object.is_mapping()),
        _ => false,
    }
}

/// Whether the `repr` of a value shows an address, or a path or name that is not known here.
fn address_repr(value: &Value) -> bool {
    match value {
        Value::Func(_) | Value::Iter(_) | Value::Method(_) | Value::Module(_) => true,
        Value::Builtin(name) => !super::numpy::is_class(name),
        Value::Obj(obj) => {
            matches!(
                &**obj,
                Obj::File(_)
                    | Obj::Archive(_)
                    | Obj::Hash(_)
                    | Obj::Partial(..)
                    | Obj::ItemGetter(_)
                    | Obj::AttrGetter(_)
                    | Obj::CsvReader(_)
                    | Obj::CsvWriter(_)
                    | Obj::DictReader(_)
                    | Obj::DictWriter(_)
                    | Obj::Random(_)
                    | Obj::Context(_)
            ) || matches!(&**obj, Obj::Extension(_)) && !obj.shows()
        }
        _ => false,
    }
}

fn contains_opaque(value: &Value, depth: usize) -> bool {
    if depth > 50 {
        return true;
    }
    match value {
        Value::Func(_) | Value::Iter(_) | Value::Method(_) | Value::Module(_) => true,
        Value::Builtin(name) => !super::numpy::is_class(name),
        Value::Exc(e) => !e.exact,
        Value::Obj(o) => match &**o {
            Obj::File(_)
            | Obj::Archive(_)
            | Obj::Hash(_)
            | Obj::Partial(..)
            | Obj::ItemGetter(_)
            | Obj::AttrGetter(_)
            | Obj::Context(_) => true,
            Obj::Extension(_) => !o.shows(),
            object => object.any_content(|v| contains_opaque(v, depth.saturating_add(1))),
        },
        Value::List(l) => l.borrow().iter().any(|v| contains_opaque(v, depth.saturating_add(1))),
        Value::Tuple(t) => t.iter().any(|v| contains_opaque(v, depth.saturating_add(1))),
        Value::Dict(d) => {
            let d = d.borrow();
            matches!(&d.kind, DictKind::Default(factory) if contains_opaque(factory, depth.saturating_add(1)))
                || d.map.iter().any(|(k, v)| {
                    contains_opaque(&k.0, depth.saturating_add(1)) || contains_opaque(v, depth.saturating_add(1))
                })
        }
        Value::Set(s) => !set_is_ordered(&s.borrow()),
        Value::FrozenSet(s) => !set_is_ordered(s),
        _ => false,
    }
}

/// Whether `value` certainly has no iterator.
fn not_iterable(value: &Value) -> bool {
    match value {
        Value::None
        | Value::Ellipsis
        | Value::Bool(_)
        | Value::Int(_)
        | Value::BigInt(_)
        | Value::Float(_)
        | Value::Func(_)
        | Value::Builtin(_)
        | Value::Method(_)
        | Value::Bound(_)
        | Value::Module(_)
        | Value::Type(_)
        | Value::ExcType(_)
        | Value::Exc(_) => true,
        Value::Class(class) => super::enums::of(class).is_none(),
        Value::Obj(object) => matches!(**object, Obj::Match(_)),
        Value::Instance(_) if super::enums::is_member(value) => false,
        Value::Instance(_) => !["__iter__", "__getitem__"].iter().any(|name| super::classes::has_special(value, name)),
        _ => false,
    }
}

fn dict_iter(dict: &Rc<RefCell<Dict>>, kind: ViewKind) -> Iter {
    Iter::Dict(dict.clone(), 0, dict.borrow().map.seen(), kind)
}

const fn scalar_key(value: &Value) -> bool {
    matches!(value, Value::None | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) | Value::Bytes(_))
}

fn indexed_next<'a, T>(items: &'a [T], index: &mut usize) -> Option<&'a T> {
    let value = items.get(*index);
    *index = index.saturating_add(1);
    value
}

fn dict_item_hint(obj: &Value, key: &str, name: &Name) -> Option<Value> {
    let Value::Dict(dict) = obj else { return None };
    dict_field(&dict.borrow().map, &StrKey(key), name).cloned()
}

#[inline]
fn dict_field<'a>(map: &'a Map, key: &StrKey<'_>, name: &Name) -> Option<&'a Value> {
    // Each name occurrence can remember a candidate slot. A new dictionary can
    // have a different key order, so the key still needs checking on every hit.
    if let Some((stored, value)) = map.get_index(name.dict_index.get())
        && indexmap::Equivalent::equivalent(key, stored)
    {
        return Some(value);
    }
    let (index, _, value) = map.get_full(key)?;
    name.dict_index.set(index);
    Some(value)
}

/// A method of a string that takes no arguments, for the cases that need no more than its bytes.
fn text_method(object: &Value, quick: Quick) -> Option<Value> {
    let Value::Str(text) = object else { return None };
    match quick {
        Quick::Lower | Quick::Upper if text.is_ascii() => super::strings::ascii_case(text, quick == Quick::Upper),
        Quick::Strip => {
            let inner = super::strings::trim(text, "strip", super::builtins::py_isspace);
            Some(if inner.len() == text.len() { object.clone() } else { Value::str(inner) })
        }
        _ => None,
    }
}

#[inline]
fn peek_attr<T>(object: &Value, name: &AttrName, look: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
    let Value::Instance(instance) = object else { return None };
    instance.peek(name, look)
}

fn ordered<T: PartialOrd + ?Sized>(op: CmpOp, a: &T, b: &T) -> Option<bool> {
    Some(match op {
        CmpOp::Eq => a == b,
        CmpOp::Ne => a != b,
        CmpOp::Lt => a < b,
        CmpOp::Le => a <= b,
        CmpOp::Gt => a > b,
        CmpOp::Ge => a >= b,
        CmpOp::Is | CmpOp::IsNot | CmpOp::In | CmpOp::NotIn => return None,
    })
}

/// `a op b` for common operands whose comparison runs no code.
pub fn plain_compare(op: CmpOp, a: &Value, b: &Value) -> Option<bool> {
    match (a, b) {
        (Value::Int(a), Value::Int(b)) => ordered(op, a, b),
        (Value::Float(a), Value::Float(b)) => ordered(op, a, b),
        (Value::Str(a), Value::Str(b)) => match op {
            CmpOp::Eq if Text::ptr_eq(a, b) => Some(true),
            _ => ordered(op, &**a, &**b),
        },
        (Value::Int(_) | Value::Str(_), Value::Set(_) | Value::Dict(_)) if matches!(op, CmpOp::In | CmpOp::NotIn) => {
            let key = KeyRef(a);
            let found = match b {
                Value::Set(set) => set.borrow().contains(&key),
                Value::Dict(dict) => dict.borrow().map.contains_key(&key),
                _ => return None,
            };
            if take_user_eq() { None } else { Some(found == (op == CmpOp::In)) }
        }
        (Value::None, _) | (_, Value::None) | (Value::Instance(_), Value::Instance(_)) => match op {
            CmpOp::Is => Some(a.is(b)),
            CmpOp::IsNot => Some(!a.is(b)),
            _ => None,
        },
        _ => None,
    }
}

/// A float, or an int or bool that becomes one, for mixed arithmetic.
fn arith_float(value: &Value) -> Option<f64> {
    match value {
        Value::Float(number) => Some(*number),
        _ => Some(int_like(value)?.as_()),
    }
}

/// The result of an operation on two numbers that cannot fail and is as small.
fn arithmetic(op: BinOp, a: &Value, b: &Value) -> Option<Value> {
    if !matches!(a, Value::Int(_) | Value::Bool(_) | Value::Float(_))
        || !matches!(b, Value::Int(_) | Value::Bool(_) | Value::Float(_))
    {
        return None;
    }
    Some(match (op, a, b) {
        (BinOp::Add, Value::Int(a), Value::Int(b)) => Value::Int(a.checked_add(*b)?),
        (BinOp::Sub, Value::Int(a), Value::Int(b)) => Value::Int(a.checked_sub(*b)?),
        (BinOp::Mul, Value::Int(a), Value::Int(b)) => Value::Int(a.checked_mul(*b)?),
        (BinOp::Add, a, b) if int_like(a).is_some() && int_like(b).is_some() => {
            Value::Int(int_like(a)?.checked_add(int_like(b)?)?)
        }
        (BinOp::Sub, a, b) if int_like(a).is_some() && int_like(b).is_some() => {
            Value::Int(int_like(a)?.checked_sub(int_like(b)?)?)
        }
        (BinOp::Mul, a, b) if int_like(a).is_some() && int_like(b).is_some() => {
            Value::Int(int_like(a)?.checked_mul(int_like(b)?)?)
        }
        (BinOp::BitAnd, Value::Int(a), Value::Int(b)) => Value::Int(a & b),
        (BinOp::BitOr, Value::Int(a), Value::Int(b)) => Value::Int(a | b),
        (BinOp::BitXor, Value::Int(a), Value::Int(b)) => Value::Int(a ^ b),
        (BinOp::FloorDiv, Value::Int(a), Value::Int(b @ 1..)) => Value::Int(a.checked_div_euclid(*b)?),
        (BinOp::Mod, Value::Int(a), Value::Int(b @ 1..)) => Value::Int(a.checked_rem_euclid(*b)?),
        (BinOp::Add, Value::Float(a), Value::Float(b)) => Value::new_float(a + b),
        (BinOp::Sub, Value::Float(a), Value::Float(b)) => Value::new_float(a - b),
        (BinOp::Mul, Value::Float(a), Value::Float(b)) => Value::new_float(a * b),
        (BinOp::Add | BinOp::Sub | BinOp::Mul, a, b)
            if matches!(a, Value::Float(_)) || matches!(b, Value::Float(_)) =>
        {
            let (lhs, rhs) = (arith_float(a)?, arith_float(b)?);
            Value::new_float(match op {
                BinOp::Add => lhs + rhs,
                BinOp::Sub => lhs - rhs,
                _ => lhs * rhs,
            })
        }
        _ => return None,
    })
}

/// The truth value of what has no method to ask for it.
fn plain_truth(value: &Value) -> Option<bool> {
    match value {
        Value::Instance(_) | Value::Class(_) | Value::Obj(_) | Value::Builtin(_) => None,
        value => Some(value.truthy()),
    }
}

/// The first argument of the running function, as `super()` finds it.
fn first_argument(f: &Frame) -> Option<Value> {
    match f.slots.first() {
        Some(Value::Cell(cell)) => Some(cell.borrow().clone()),
        Some(Value::Undef) | None => None,
        Some(value) => Some(value.clone()),
    }
}

/// Where the item `index` of a sequence is, if there is one.
fn item_place(index: i64, len: usize) -> Option<usize> {
    usize::try_from(index).ok().or_else(|| len.checked_sub(usize::try_from(index.unsigned_abs()).ok()?))
}

fn slot_index(index: u32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

fn put_slot(frame: &mut Frame, index: usize, value: Value) {
    if let Some(slot) = frame.slots.get_mut(index) {
        write_slot(slot, value);
    }
}

/// The Python `__init__` of a plain object class.
pub(super) fn plain_init(class: &ClassObj) -> Option<Rc<Function>> {
    if !matches!(class.layout, super::named::Layout::Object)
        || class.exc_base.is_some()
        || class.abstracts.as_deref().is_some_and(|names| !names.is_empty())
        || class.has_special("__new__")
    {
        return None;
    }
    let Value::Func(init) = class.lookup_cached("__init__", &class.init)? else { return None };
    Some(init)
}

enum CallFit {
    Keywords([usize; 8]),
    General,
    No,
}

/// Checks non-trivial calls in a single pass, resolving keyword slots for simple signatures.
#[inline(never)]
fn fit_call(func: &Function, args: &[Arg], bound: usize) -> CallFit {
    let def = &func.def;
    let given = args.iter().take_while(|arg| matches!(arg, Arg::Pos(_))).count();
    let positional = given.saturating_add(bound);
    if positional > def.positional && def.vararg.is_none() || def.params.len() > 64 {
        return CallFit::No;
    }
    let simple = !def.collects() && args.len() <= 8;
    let positional = positional.min(def.positional);
    let mut named = 0u64;
    let mut kw_slots = [0usize; 8];
    for (k, arg) in args.iter().skip(given).enumerate() {
        let Arg::Kw(name, _) = arg else { return CallFit::No };
        match def.parameter(name) {
            Some(index) if index < positional || named & (1 << index) != 0 => return CallFit::No,
            Some(index) => {
                named |= 1 << index;
                if simple && let Some(out) = kw_slots.get_mut(k) {
                    *out = index;
                }
            }
            None if def.kwarg.is_none() => return CallFit::No,
            None => {}
        }
    }
    let mut rest = func.defaults.iter().enumerate().skip(positional);
    if !rest.all(|(index, default)| default.is_some() || named & (1 << index) != 0) {
        return CallFit::No;
    }
    if simple { CallFit::Keywords(kw_slots) } else { CallFit::General }
}

/// For a short list comprehension `[x.attr for x in list]`, read plain attributes without a frame.
fn plain_attr_comp(clause: &CompFor, elt: &Expr, iterable: &Value) -> Option<Vec<Value>> {
    if !clause.ifs.is_empty() {
        return None;
    }
    let Expr::Name(target) = &clause.target else { return None };
    let Expr::Attr(obj, attr) = elt else { return None };
    let Expr::Name(obj_name) = &**obj else { return None };
    if obj_name.var.get() != target.var.get() {
        return None;
    }
    let Value::List(list) = iterable else { return None };
    let items = list.try_borrow().ok()?;
    if items.len() > 16 {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items.iter() {
        match super::classes::plain_attr(item, attr)? {
            super::classes::Attr::Value(value) => out.push(value),
            super::classes::Attr::Getter(..) => return None,
        }
    }
    Some(out)
}

/// Whether these arguments, after `bound` others, can be evaluated straight into the frame of a
/// call: positional ones, then keywords, that together are just what the function takes.
#[inline]
fn fits(func: &Function, args: &[Arg], bound: usize) -> bool {
    let def = &func.def;
    let positional = args.len().saturating_add(bound);
    positional == def.positional && positional == def.params.len() && args.iter().all(|arg| matches!(arg, Arg::Pos(_)))
        || fits_otherwise(func, args, bound)
}

#[inline(never)]
fn fits_otherwise(func: &Function, args: &[Arg], bound: usize) -> bool {
    let def = &func.def;
    let given = args.iter().take_while(|arg| matches!(arg, Arg::Pos(_))).count();
    let positional = given.saturating_add(bound);
    if positional > def.positional && def.vararg.is_none() || def.params.len() > 64 {
        return false;
    }
    // The others go to `*args`.
    let positional = positional.min(def.positional);
    let mut named = 0u64;
    for arg in args.iter().skip(given) {
        let Arg::Kw(name, _) = arg else { return false };
        match def.parameter(name) {
            Some(index) if index < positional || named & (1 << index) != 0 => return false,
            Some(index) => named |= 1 << index,
            None if def.kwarg.is_none() => return false,
            None => {}
        }
    }
    let mut rest = func.defaults.iter().enumerate().skip(positional);
    rest.all(|(index, default)| default.is_some() || named & (1 << index) != 0)
}

/// Adds `more` to what `held` holds in place if that is `text`, which has no other owners. Gives
/// the text back if it is not.
fn grow(held: &mut Value, text: Text, more: &str) -> Option<Text> {
    match held {
        Value::Str(held) if held.ptr_eq(&text) => {
            drop(text);
            (!held.extend(more)).then(|| held.clone())
        }
        _ => Some(text),
    }
}

/// [`grow`] for an item of a list or dict.
fn grow_item(object: &Value, index: &Value, text: Text, more: &str) -> Option<Text> {
    match (object, index) {
        (Value::List(items), Value::Int(at)) => {
            let mut items = items.borrow_mut();
            let place = item_place(*at, items.len());
            let Some(held) = place.and_then(|place| items.get_mut(place)) else { return Some(text) };
            grow(held, text, more)
        }
        (Value::Dict(dict), Value::Int(_) | Value::Str(_)) => {
            let mut dict = dict.borrow_mut();
            let Some(held) = dict.map.get_mut(&KeyRef(index)) else { return Some(text) };
            grow(held, text, more)
        }
        _ => Some(text),
    }
}

fn write_slot(slot: &mut Value, value: Value) {
    if let Value::Cell(cell) = slot {
        *cell.borrow_mut() = value;
    } else {
        *slot = value;
    }
}

/// Coefficients in ascending powers of the iteration index. Only the loop variable
/// and exact integer literals are allowed, so a failed proof cannot run Python code.
fn quadratic(expr: &Expr, target: Var, index: [i128; 3]) -> Option<[i128; 3]> {
    let sub = |expr| quadratic(expr, target, index);
    match expr {
        Expr::Name(name) if name.var.get() == target => Some(index),
        Expr::Const(Value::Int(n)) => Some([i128::from(*n), 0, 0]),
        Expr::Unary(UnaryOp::Neg, arg) => {
            let [a, b, c] = sub(arg)?;
            Some([a.checked_neg()?, b.checked_neg()?, c.checked_neg()?])
        }
        Expr::Bin(op, left, right) => {
            let [a0, a1, a2] = sub(left)?;
            let [b0, b1, b2] = sub(right)?;
            match op {
                BinOp::Add => Some([a0.checked_add(b0)?, a1.checked_add(b1)?, a2.checked_add(b2)?]),
                BinOp::Sub => Some([a0.checked_sub(b0)?, a1.checked_sub(b1)?, a2.checked_sub(b2)?]),
                BinOp::Pow if [b0, b1, b2] == [2, 0, 0] && a2 == 0 => {
                    Some([a0.checked_mul(a0)?, a0.checked_mul(a1)?.checked_mul(2)?, a1.checked_mul(a1)?])
                }
                BinOp::Mul if (a2 == 0 && b2 == 0) || [a1, a2] == [0, 0] || [b1, b2] == [0, 0] => Some([
                    a0.checked_mul(b0)?,
                    a0.checked_mul(b1)?.checked_add(a1.checked_mul(b0)?)?,
                    a0.checked_mul(b2)?.checked_add(a1.checked_mul(b1)?)?.checked_add(a2.checked_mul(b0)?)?,
                ]),
                _ => None,
            }
        }
        _ => None,
    }
}

fn row_field<'a>(expr: &'a Expr, target: &Name) -> Option<(StrKey<'a>, &'a Name)> {
    let Expr::Sub(obj, key) = expr else { return None };
    let (Expr::Name(name), Expr::Const(Value::Str(key))) = (&**obj, &**key) else { return None };
    (name.var.get() == target.var.get()).then_some((StrKey(key), name))
}

struct SplitItem<'a> {
    sep: &'a str,
    reverse: bool,
    /// `None` splits on every separator. A negative maxsplit is unlimited in Python, and
    /// converting it to `usize` fails, so that case is `None` as well.
    maxsplit: Option<usize>,
    index: &'a Value,
}

fn list_index_error() -> Ex {
    Interp::exc(ExcKind::IndexError, "list index out of range")
}

impl<'a> SplitItem<'a> {
    fn parse(obj: &'a Expr, index: &'a Expr) -> Option<(&'a Name, Self)> {
        let Expr::Const(index @ Value::Int(_)) = index else { return None };
        let Expr::Call(method, args, _) = obj else { return None };
        let Expr::Attr(receiver, name) = &**method else { return None };
        let Expr::Name(receiver) = &**receiver else { return None };
        // Only constants: evaluating a separator or limit could have a side effect.
        // An empty separator is a ValueError, left to the ordinary call.
        let (sep, maxsplit) = match args.as_slice() {
            [Arg::Pos(Expr::Const(Value::Str(sep)))] => (sep, None),
            [Arg::Pos(Expr::Const(Value::Str(sep))), Arg::Pos(Expr::Const(Value::Int(n)))] => {
                (sep, usize::try_from(*n).ok())
            }
            _ => return None,
        };
        if sep.is_empty() {
            return None;
        }
        let reverse = match &*name.id {
            "split" => false,
            "rsplit" => true,
            _ => return None,
        };
        Some((receiver, Self { sep, reverse, maxsplit, index }))
    }

    fn select<'b>(&self, text: &'b str) -> R<&'b str> {
        // The one-separator form already had a measured path. Keep it, including a
        // negative index, instead of gathering pieces it never needed.
        if self.maxsplit == Some(1) {
            let pair = if self.reverse { text.rsplit_once(self.sep) } else { text.split_once(self.sep) };
            return pair.map_or_else(
                || Interp::sequence_item(&[text], self.index, "list").copied(),
                |parts| Interp::sequence_item(&<[&str; 2]>::from(parts), self.index, "list").copied(),
            );
        }
        let Value::Int(index) = *self.index else {
            return Err(list_index_error());
        };
        if !self.reverse && index >= 0 {
            return self.forward_field(text, index);
        }
        self.listed(text)
    }

    /// `text.split(sep, maxsplit)[index]` for a non-negative index. Walks only as far
    /// as that field, so the pieces the subscript drops are never allocated.
    fn forward_field<'b>(&self, text: &'b str, index: i64) -> R<&'b str> {
        let Ok(at) = usize::try_from(index) else {
            return Err(list_index_error());
        };
        if self.maxsplit.is_some_and(|limit| at > limit) {
            return Err(list_index_error());
        }
        let mut rest = text;
        for _ in 0..at {
            let Some((_, tail)) = rest.split_once(self.sep) else {
                return Err(list_index_error());
            };
            rest = tail;
        }
        // Once maxsplit cuts are done, the remainder is one field, separators and all.
        let part =
            if self.maxsplit == Some(at) { rest } else { rest.split_once(self.sep).map_or(rest, |(head, _)| head) };
        Ok(part)
    }

    /// Reverse splits, and negative indexes, need the piece list. The entries are
    /// borrows of `text`, not new strings; only the selected field is copied.
    fn listed<'b>(&self, text: &'b str) -> R<&'b str> {
        let limit = self.maxsplit.unwrap_or(usize::MAX);
        let mut parts: SmallVec<[&str; 8]> = SmallVec::new();
        let mut rest = text;
        if self.reverse {
            let mut tails: SmallVec<[&str; 8]> = SmallVec::new();
            while tails.len() < limit {
                let Some((head, tail)) = rest.rsplit_once(self.sep) else { break };
                tails.push(tail);
                rest = head;
            }
            parts.push(rest);
            while let Some(part) = tails.pop() {
                parts.push(part);
            }
        } else {
            while parts.len() < limit {
                let Some((head, tail)) = rest.split_once(self.sep) else { break };
                parts.push(head);
                rest = tail;
            }
            parts.push(rest);
        }
        Interp::sequence_item(parts.as_slice(), self.index, "list").copied()
    }
}

fn with_string_filter<T>(
    target: &Expr,
    condition: &Expr,
    run: impl FnOnce(&dyn Fn(&str) -> bool) -> Option<T>,
) -> Option<T> {
    let Expr::Name(target) = target else { return None };
    if !matches!(target.var.get(), Var::Local(_)) {
        return None;
    }
    let is_target = |expr: &Expr| matches!(expr, Expr::Name(name) if name.var.get() == target.var.get());
    match condition {
        Expr::Compare(needle, tail) => {
            let Expr::Const(Value::Str(needle)) = &**needle else { return None };
            let [(op @ (CmpOp::In | CmpOp::NotIn), expr)] = tail.as_slice() else { return None };
            if !is_target(expr) {
                return None;
            }
            let finder = memchr::memmem::Finder::new(needle.as_bytes());
            run(&|text: &str| finder.find(text.as_bytes()).is_some() == (*op == CmpOp::In))
        }
        Expr::Call(method, args, _) => {
            let Expr::Attr(receiver, name) = &**method else { return None };
            let [Arg::Pos(Expr::Const(Value::Str(needle)))] = args.as_slice() else { return None };
            if !is_target(receiver) {
                return None;
            }
            match &*name.id {
                "startswith" => run(&|text: &str| text.starts_with(&**needle)),
                "endswith" => run(&|text: &str| text.ends_with(&**needle)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Borrow each input and any intermediate slice. A failed guard can restart
/// the comprehension because these operations cannot invoke Python callbacks.
fn string_comp(clause: &CompFor, elt: &Expr, iterable: &Value) -> Option<Vec<Value>> {
    enum Part<'a> {
        Whole,
        Trim(&'a str),
        Split(SplitItem<'a>),
    }
    let Expr::Name(target) = &clause.target else { return None };
    if !matches!(target.var.get(), Var::Local(_)) {
        return None;
    }
    let (inner, case) = if let Expr::Call(method, args, _) = elt
        && args.is_empty()
        && let Expr::Attr(obj, name) = &**method
        && matches!(&*name.id, "lower" | "upper")
    {
        (&**obj, Some(&*name.id))
    } else {
        (elt, None)
    };
    let (source, projection) = match inner {
        Expr::Name(name) => (name, Part::Whole),
        Expr::Sub(obj, index) => {
            let (name, split) = SplitItem::parse(obj, index)?;
            (name, Part::Split(split))
        }
        Expr::Call(method, args, _) if args.is_empty() => {
            let Expr::Attr(obj, name) = &**method else { return None };
            let Expr::Name(source) = &**obj else { return None };
            if !matches!(&*name.id, "strip" | "lstrip" | "rstrip") {
                return None;
            }
            (source, Part::Trim(&name.id))
        }
        _ => return None,
    };
    if source.var.get() != target.var.get() {
        return None;
    }
    let map = |items: &[Value], test: &dyn Fn(&str) -> bool| {
        let mut out = if clause.ifs.is_empty() { Vec::with_capacity(items.len()) } else { Vec::new() };
        for item in items {
            let Value::Str(text) = item else { return None };
            if !test(text) {
                continue;
            }
            let part = match &projection {
                Part::Whole => &**text,
                Part::Trim(method) => super::strings::trim(text, method, super::builtins::py_isspace),
                Part::Split(split) => split.select(text).ok()?,
            };
            out.push(if let Some(method) = case {
                super::strings::case_convert(part, method).ok()?
            } else if part.len() == text.len() {
                item.clone()
            } else {
                Value::str(part)
            });
        }
        Some(out)
    };
    let run = |test: &dyn Fn(&str) -> bool| match iterable {
        Value::List(items) => map(items.try_borrow().ok()?.as_slice(), test),
        Value::Tuple(items) => map(items, test),
        _ => None,
    };
    match clause.ifs.as_slice() {
        [] => run(&|_| true),
        [condition] => with_string_filter(&clause.target, condition, run),
        _ => None,
    }
}

fn count_strings(cursor: &Cursor, mut matches: impl FnMut(&str) -> bool) -> Option<R<usize>> {
    if let Cursor::SplitLines(text) = cursor {
        let mut count = 0usize;
        super::strings::visit_lines(text, false, |line| count = count.wrapping_add(usize::from(matches(line))));
        return Some(Ok(count));
    }
    if let Cursor::Shared(Value::Iter(cell)) = cursor {
        let mut iter = cell.try_borrow_mut().ok()?;
        let Iter::Lines(file) = &*iter else { return None };
        let count = super::fs::count_text_lines(file, matches)?;
        *iter = Iter::Done("_io.TextIOWrapper");
        return Some(count);
    }
    let Cursor::Simple(Iter::List(items, 0)) = cursor else { return None };
    let mut count = 0usize;
    for item in items.borrow().iter() {
        let Value::Str(text) = item else { return None };
        count = count.wrapping_add(usize::from(matches(text)));
    }
    Some(Ok(count))
}

fn map_ints(iterable: &Value, mut apply: impl FnMut(i64) -> Option<Value>) -> Option<Vec<Value>> {
    let mut map_slice = |items: &[Value]| {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let Value::Int(item) = item else { return None };
            out.push(apply(*item)?);
        }
        Some(out)
    };
    match iterable {
        Value::List(items) => map_slice(&items.borrow()),
        Value::Tuple(items) => map_slice(items),
        Value::Range(range) => {
            if range_len(range.0, range.1, range.2) > 1_000_000 {
                return None;
            }
            range_iter(range.0, range.1, range.2).map(apply).collect()
        }
        _ => None,
    }
}

fn range_iter(start: i64, end: i64, step: i64) -> impl Iterator<Item = i64> {
    std::iter::successors(Some(start), move |current| current.checked_add(step))
        .take_while(move |current| range_active(*current, end, step))
}

const fn range_active(current: i64, end: i64, step: i64) -> bool {
    (step > 0 && current < end) || (step < 0 && current > end)
}

fn identity(a: &Value, b: &Value) -> R<bool> {
    match (a, b) {
        (Value::BigInt(x), Value::BigInt(y)) if !Rc::ptr_eq(x, y) && x == y => {
            unsupported("identity of equal integers")
        }
        (Value::Int(x), Value::Int(y)) if x == y && !(-5..=256).contains(x) => {
            unsupported("identity of large integers")
        }
        (Value::Float(x), Value::Float(y)) if !x.is_nan() && !y.is_nan() => unsupported("identity of floats"),
        (Value::Str(x), Value::Str(y)) if !Text::ptr_eq(x, y) && x == y => unsupported("identity of equal strings"),
        (Value::Bytes(x), Value::Bytes(y)) if x == y => {
            if Shared::ptr_eq(x, y) || x.len() <= 1 {
                Ok(true)
            } else {
                unsupported("identity of equal bytes")
            }
        }
        (Value::Tuple(x), Value::Tuple(y)) if !a.is(b) && !Shared::ptr_eq(x, y) => {
            // No two of a class of their own are one constant.
            if x.class().is_none() && y.class().is_none() && py_eq(a, b) {
                unsupported("identity of equal tuples")
            } else {
                Ok(false)
            }
        }
        _ => Ok(a.is(b)),
    }
}

pub fn as_int(v: &Value) -> i64 {
    int_like(v).unwrap_or_default()
}

pub fn int_like(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

pub fn as_float(v: &Value) -> R<f64> {
    match v {
        Value::Float(value) => Ok(*value),
        Value::Int(value) => Ok(value.as_()),
        Value::BigInt(value) => super::bigint::to_float(value),
        Value::Bool(value) => Ok(f64::from(u8::from(*value))),
        _ => unsupported("float conversion"),
    }
}

const fn exact_float_int(value: i64) -> bool {
    value.unsigned_abs() <= (1 << 53)
}

fn float_zero(value: f64) -> bool {
    value.classify() == std::num::FpCategory::Zero
}

pub fn floor_divmod(x: i64, y: i64) -> Option<(i64, i64)> {
    let q = x.checked_div(y)?;
    let r = x.checked_rem(y)?;
    if r != 0 && (r < 0) != (y < 0) { Some((q.checked_sub(1)?, r.checked_add(y)?)) } else { Some((q, r)) }
}

pub fn float_divmod(x: f64, y: f64) -> (f64, f64) {
    let mut m = x % y;
    let mut div = (x - m) / y;
    if float_zero(m) {
        m = 0.0_f64.copysign(y);
    } else if (y < 0.0) != (m < 0.0) {
        m += y;
        div -= 1.0;
    }
    let floordiv = if float_zero(div) {
        0.0_f64.copysign(x / y)
    } else {
        let mut f = div.floor();
        if div - f > 0.5 {
            f += 1.0;
        }
        f
    };
    (floordiv, m)
}

fn is_path(value: &Value) -> bool {
    matches!(value, Value::Obj(obj) if matches!(&**obj, Obj::Path(_)))
}

fn ascii_char(byte: u8) -> Value {
    thread_local! {
        static ASCII: [Text; 128] = std::array::from_fn(|i| {
            let b = u8::try_from(i).unwrap_or(0);
            let s = [b];
            // SAFETY: `b < 128`, so `[b]` is valid single-byte UTF-8.
            Text::from(unsafe { std::str::from_utf8_unchecked(&s) })
        });
    }
    ASCII.with(|table| {
        table.get(usize::from(byte)).map_or_else(
            || {
                let mut buf = [0_u8; 4];
                Value::str(char::from(byte).encode_utf8(&mut buf))
            },
            |text| Value::Str(text.clone()),
        )
    })
}

fn char_value(c: char) -> Value {
    if c.is_ascii()
        && let Ok(byte) = u8::try_from(u32::from(c))
    {
        ascii_char(byte)
    } else {
        let mut buf = [0_u8; 4];
        Value::str(c.encode_utf8(&mut buf))
    }
}

fn repeat_sequence(seq: &Value, count: i64) -> R<Value> {
    let count = usize::try_from(count.max(0)).map_err(|_| integer_overflow())?;
    match seq {
        Value::Str(text) => {
            if text.len().saturating_mul(count) > 1 << 30 {
                return unsupported("huge string");
            }
            Ok(Value::string(text.repeat(count)))
        }
        Value::Bytes(bytes) => repeat_items(bytes, count).map(|bytes| Value::Bytes(Shared::from(bytes))),
        Value::List(list) => repeat_values(&list.borrow(), count).map(Value::list),
        Value::Tuple(tuple) => repeat_values(tuple, count).map(Value::tuple),
        _ => unsupported("invalid sequence repetition"),
    }
}

fn repeat_values(items: &[Value], count: usize) -> R<Vec<Value>> {
    if items.is_empty() || count == 0 {
        return Ok(Vec::new());
    }
    if items.iter().all(is_plain_value) {
        let size = items.len().checked_mul(count).ok_or_else(integer_overflow)?;
        let mut out = Vec::new();
        out.try_reserve_exact(size).map_err(|_| Ex::Unsupported("sequence repetition too large".into()))?;
        // SAFETY: every element is a trivially copyable value with no Drop glue, and `out` has
        // exact capacity for `size` items. Copy once, then double filled prefix with memcpy.
        unsafe {
            std::ptr::copy_nonoverlapping(items.as_ptr(), out.as_mut_ptr(), items.len());
            let mut filled = items.len();
            while filled < size {
                let copy = filled.min(size.saturating_sub(filled));
                std::ptr::copy_nonoverlapping(out.as_ptr(), out.as_mut_ptr().add(filled), copy);
                filled = filled.saturating_add(copy);
            }
            out.set_len(size);
        }
        return Ok(out);
    }
    repeat_items(items, count)
}

const fn is_plain_value(item: &Value) -> bool {
    matches!(item, Value::None | Value::Ellipsis | Value::Bool(_) | Value::Int(_) | Value::Float(_))
}

fn repeat_items<T: Clone>(items: &[T], count: usize) -> R<Vec<T>> {
    let mut result = Vec::new();
    if !items.is_empty() {
        let size = items.len().checked_mul(count).ok_or_else(integer_overflow)?;
        result.try_reserve_exact(size).map_err(|_| Ex::Unsupported("sequence repetition too large".into()))?;
        if let [item] = items {
            result.resize(size, item.clone());
        } else {
            for _ in 0..count {
                result.extend_from_slice(items);
            }
        }
    }
    Ok(result)
}

/// The error of `+` or `*` with a builtin sequence that cannot take the other operand.
pub fn sequence_error(op: BinOp, left: &Value, right: &Value) -> Option<Ex> {
    use Value::{Bytes, List, Str, Tuple};
    let sequence =
        |value: &Value| matches!(value, Str(_) | List(_) | Tuple(_) | Bytes(_)) || super::deque::deque(value).is_some();
    let message = match (op, left, right) {
        (BinOp::Add, Bytes(_), other) => format!("can't concat {} to bytes", other.type_name()),
        (BinOp::Add, Str(_) | List(_) | Tuple(_), other) => {
            let name = if let Tuple(_) = left { "tuple" } else { left.type_name() };
            format!("can only concatenate {name} (not \"{}\") to {name}", other.type_name())
        }
        (BinOp::Add, left, other) if super::deque::deque(left).is_some() => {
            format!("can only concatenate deque (not \"{}\") to deque", other.type_name())
        }
        (BinOp::Mul, _, _) => {
            // The sequence on the left repeats when both are sequences.
            let other = if sequence(left) {
                right
            } else if sequence(right) {
                left
            } else {
                return None;
            };
            if matches!(other, Value::BigInt(_)) {
                let message = "cannot fit 'int' into an index-sized integer";
                return Some(Interp::exc(ExcKind::OverflowError, message));
            }
            format!("can't multiply sequence by non-int of type '{}'", other.type_name())
        }
        _ => return None,
    };
    Some(Interp::type_error(message))
}

/// `x op= y` fails with the augmented operator in the message: "for +=:", "for **=:".
const fn inplace_method(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "__iadd__",
        BinOp::Sub => "__isub__",
        BinOp::Mul => "__imul__",
        BinOp::Div => "__itruediv__",
        BinOp::FloorDiv => "__ifloordiv__",
        BinOp::Mod => "__imod__",
        BinOp::Pow => "__ipow__",
        BinOp::MatMul => "__imatmul__",
        BinOp::BitOr => "__ior__",
        BinOp::BitAnd => "__iand__",
        BinOp::BitXor => "__ixor__",
        BinOp::LShift => "__ilshift__",
        BinOp::RShift => "__irshift__",
    }
}

fn inplace_error(error: Ex, op: BinOp) -> Ex {
    let Ex::Py(exc) = &error else { return error };
    let prefix = format!("unsupported operand type(s) for {}: ", binop_symbol(op));
    if exc.kind == ExcKind::TypeError
        && exc.exact
        && let Some(Value::Str(message)) = exc.args.borrow().first().cloned()
        && let Some(rest) = message.strip_prefix(&prefix)
    {
        let symbol = if op == BinOp::Pow { "**" } else { binop_symbol(op) };
        return Interp::type_error(format!("unsupported operand type(s) for {symbol}=: {rest}"));
    }
    error
}

pub(super) const fn binop_symbol(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::FloorDiv => "//",
        BinOp::Mod => "%",
        BinOp::Pow => "** or pow()",
        BinOp::LShift => "<<",
        BinOp::RShift => ">>",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::MatMul => "@",
    }
}

/// Normalize slice bounds like `CPython`'s `PySlice_AdjustIndices`.
pub fn slice_indices(len: usize, lo: Option<i64>, hi: Option<i64>, step: i64) -> (i64, i64, i64) {
    let len = i64::try_from(len).unwrap_or(i64::MAX);
    let (lower, upper, first, last) = if step > 0 {
        (0, len, 0, len)
    } else {
        let end = len.saturating_sub(1);
        (-1, end, end, -1)
    };
    let adjust = |value: i64| {
        if value < 0 { value.saturating_add(len).max(lower) } else { value.min(upper) }
    };
    (lo.map_or(first, adjust), hi.map_or(last, adjust), step)
}

/// The bounds and the step of a slice as the program gives them.
pub type Stepped = (Option<i64>, Option<i64>, i64);

/// `items[lo:hi:step] = values` for a step that is not 1. `what` the values are is for the error.
pub fn assign_stepped<T>(
    items: &mut [T],
    (lo, hi, step): Stepped,
    values: impl ExactSizeIterator<Item = T>,
    what: &str,
) -> R<()> {
    let (start, end, step) = slice_indices(items.len(), lo, hi, step);
    let count = range_len(start, end, step);
    if i128::try_from(values.len()) != Ok(count) {
        let message = format!("attempt to assign {what} of size {} to extended slice of size {count}", values.len());
        return Err(Interp::exc(ExcKind::ValueError, message));
    }
    let (span, stride) = stepped_span((start, end, step));
    let Some(items) = items.get_mut(span) else { return Ok(()) };
    if step > 0 {
        items.iter_mut().step_by(stride).zip(values).for_each(|(item, value)| *item = value);
    } else {
        items.iter_mut().rev().step_by(stride).zip(values).for_each(|(item, value)| *item = value);
    }
    Ok(())
}

/// `del items[lo:hi:step]`.
pub fn delete_slice<T>(items: &mut Vec<T>, (lo, hi, step): Stepped) -> R<()> {
    let (start, end, step) = slice_indices(items.len(), lo, hi, step);
    if step == 1 {
        items.drain(contiguous_slice(start, end)?);
        return Ok(());
    }
    let mut at = 0_i64;
    items.retain(|_| {
        let keep = !range_contains(start, end, step, at);
        at = at.saturating_add(1);
        keep
    });
    Ok(())
}

/// The part of a sequence that a slice is of, which begins or ends with its first item, and how far
/// apart its items are.
fn stepped_span((start, end, step): (i64, i64, i64)) -> (std::ops::Range<usize>, usize) {
    let (first, after) = if step > 0 { (start, end) } else { (end.saturating_add(1), start.saturating_add(1)) };
    let place = |at: i64| usize::try_from(at).unwrap_or_default();
    let stride = usize::try_from(step.unsigned_abs()).unwrap_or(usize::MAX);
    (place(first)..place(after.max(first)), stride)
}

fn contiguous_slice(start: i64, end: i64) -> R<std::ops::Range<usize>> {
    let span = || Ex::Unsupported("invalid slice bounds".into());
    let end = usize::try_from(end.max(start)).map_err(|_| span())?;
    let start = usize::try_from(start).map_err(|_| span())?;
    Ok(start..end)
}

/// The places of `[lo:hi]` in a sequence of `len` items.
pub fn slice_span(len: usize, lo: Option<i64>, hi: Option<i64>) -> R<std::ops::Range<usize>> {
    let (start, end, _) = slice_indices(len, lo, hi, 1);
    contiguous_slice(start, end)
}

pub fn slice_items<T: Copies>(items: &[T], lo: Option<i64>, hi: Option<i64>, step: i64) -> Vec<T> {
    let indices = slice_indices(items.len(), lo, hi, step);
    if step == 1
        && let Ok(range) = contiguous_slice(indices.0, indices.1)
        && let Some(slice) = items.get(range)
    {
        return T::copies(slice);
    }
    let (span, stride) = stepped_span(indices);
    let items = items.get(span).unwrap_or_default();
    if step > 0 {
        items.iter().step_by(stride).cloned().collect()
    } else {
        items.iter().rev().step_by(stride).cloned().collect()
    }
}

/// Elements of sequences, which are mostly copied in bulk.
pub trait Copies: Clone {
    fn copies(items: &[Self]) -> Vec<Self> {
        items.to_vec()
    }
}

impl Copies for u8 {}
impl Copies for char {}
impl Copies for Value {
    fn copies(items: &[Self]) -> Vec<Self> {
        let plain =
            |item: &Self| matches!(item, Self::None | Self::Ellipsis | Self::Bool(_) | Self::Int(_) | Self::Float(_));
        if items.iter().all(plain) {
            let mut out = Vec::with_capacity(items.len());
            // SAFETY: every element is a trivially copyable value carrying no ownership or Drop glue.
            unsafe {
                std::ptr::copy_nonoverlapping(items.as_ptr(), out.as_mut_ptr(), items.len());
                out.set_len(items.len());
            }
            return out;
        }
        items.iter().map(|item| if let Self::Int(n) = item { Self::Int(*n) } else { item.clone() }).collect()
    }
}

pub fn split_lines_keep(text: &str) -> Vec<String> {
    text.split_inclusive('\n').map(str::to_owned).collect()
}

impl std::fmt::Debug for Iter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<iterator>")
    }
}
