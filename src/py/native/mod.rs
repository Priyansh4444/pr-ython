//! Native tier: hot loops and functions over `int`, `float` and `bool` compile to machine
//! code with Cranelift. Compiled code follows the interpreter's semantics exactly: overflow,
//! division by zero and anything else unusual goes through the interpreter's own operators,
//! and statements outside the numeric subset run in the interpreter as callouts.

mod analyze;
mod emit;
mod objects;
pub mod standing;
mod stores;

use super::ast::{BinOp, CmpOp, Comp, CompKind, Expr, FuncDef, Module, Stmt, StmtKind};
use super::interp::{Ex, Flow, Frame, Interp, Iter, MAX_DEPTH, R};
use super::library::Trace;
use super::shared::{Shared, Text};
use super::value::{ExcKind, Function, Key as DictKey, KeySet, ListItems, Map, Seen, Value, range_len};
pub use analyze::Builtin;
use analyze::{
    Body, EMPTY, FIELDS, Guard, Key, Known, NONE, Param, Reject, Res, Scope, Seq, Session, Shape, Ty, World, addr,
    index,
};
use cranelift_codegen::Context;
use cranelift_codegen::ir::{self, AbiParam, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::Module as _;
use smallvec::SmallVec;
use standing::{Standing, Tracks};
use std::cell::RefCell;
use std::rc::Rc;

type HashMap<K, V> = std::collections::HashMap<K, V, foldhash::fast::FixedState>;
/// Argument types of a call, kept inline for the usual handful of parameters.
type Signature = SmallVec<[Param; 8]>;
/// The signatures a function was compiled for, each with its code or `None` if it would not compile,
/// and how many calls came with something that there is no code for.
type Tried = (Vec<(Signature, Option<Rc<FnEntry>>)>, u32);

/// Loop iterations interpreted before compiling the rest of the loop.
const HOT_LOOP: u32 = 200;
/// Iterations after which a `while` loop counts as long-running.
const LONG_LOOP: u32 = 2000;
/// Calls interpreted before compiling a function.
const HOT_CALLS: u32 = 50;
/// Items a comprehension goes over in the interpreter before compiling, counting those ahead.
/// That takes as long as compiling does.
const HOT_ITEMS: u32 = 10_000;
/// The interpreter is through with fewer items before compiled code has been entered.
const SHORTEST: u32 = 3;
/// Times a loop's code may run into something it was not compiled for.
const MAX_FAILURES: u32 = 8;
/// How many calls of a function make up for one that its code could not finish.
const FAILURE: u32 = 64;
/// Signatures to compile a function for.
const MAX_SIGNATURES: usize = 4;
/// Calls to interpret before compiling a function that gets a list or string.
const HOT_LISTS: u32 = 1000;
/// How many changes to lists the functions that a statement calls can undo, see [`Ctx::log`].
const MAX_LOG: usize = 1 << 22;
/// `FuncDef::native_calls`, `Comp::native_items` or `Stmt::heat` of what the native tier could not
/// compile.
const REJECTED: u32 = u32::MAX;
/// `FuncDef::native_calls` of a function that compiles on its next call, and `Stmt::heat` of a loop
/// that is compiled or will be when it next starts.
const READY: u32 = REJECTED - 1;
/// Iterations of a loop, over all its executions, before finding out what compiling it takes.
const WARM_LOOP: u32 = 2000;

/// Runs of a body of `size` expressions after which compiling it has paid for itself. Compiling
/// takes about as long as interpreting 2000 runs, and a fixed part on top that a small body takes
/// longer to repay; measured in cycles on loops and functions of 5 to 70 expressions.
const fn break_even(size: u32) -> u32 {
    match 40_000_u32.checked_div(size) {
        Some(fixed) => fixed.saturating_add(WARM_LOOP),
        None => READY,
    }
}

pub const OPS: [BinOp; 13] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::FloorDiv,
    BinOp::Mod,
    BinOp::Pow,
    BinOp::LShift,
    BinOp::RShift,
    BinOp::BitAnd,
    BinOp::BitOr,
    BinOp::BitXor,
    BinOp::MatMul,
];
pub const CMPS: [CmpOp; 8] =
    [CmpOp::Eq, CmpOp::Ne, CmpOp::Lt, CmpOp::Le, CmpOp::Gt, CmpOp::Ge, CmpOp::Is, CmpOp::IsNot];

type Binop = extern "C" fn(*mut Ctx, i64, i64, i64) -> i64;
type Compare = extern "C" fn(*mut Ctx, i64, i64, i64, i64, i64) -> i64;
type Call1 = extern "C" fn(*mut Ctx, i64, i64, i64, i64) -> i64;
type Callout = extern "C" fn(*mut Ctx, i64, i64, *mut i64) -> i64;
type Fail = extern "C" fn(*mut Ctx, i64) -> i64;
type Unwind = extern "C" fn(*mut Ctx, i64, i64) -> i64;
type ListGet = extern "C" fn(*mut Ctx, i64, i64, i64) -> i64;
type ListSet = extern "C" fn(*mut Ctx, i64, i64, i64, i64) -> i64;
type Seqs = extern "C" fn(*mut Ctx, *mut i64) -> i64;
type Hold = extern "C" fn(*mut Ctx, i64, i64) -> i64;
type NewNan = extern "C" fn(*mut Ctx, i64) -> i64;
type Pow = extern "C" fn(*mut Ctx, i64, i64) -> i64;
type Keep = extern "C" fn(*mut Ctx, i64, i64, i64) -> i64;
type Find = extern "C" fn(*mut Ctx, i64, i64, i64) -> i64;
type Emit = extern "C" fn(*mut Ctx) -> i64;
type Rounding = extern "C" fn(f64) -> f64;
type Help0 = extern "C" fn(*mut Ctx) -> i64;
type Help1 = extern "C" fn(*mut Ctx, i64) -> i64;
type Help2 = extern "C" fn(*mut Ctx, i64, i64) -> i64;
type Help3 = extern "C" fn(*mut Ctx, i64, i64, i64) -> i64;
type Help4 = extern "C" fn(*mut Ctx, i64, i64, i64, i64) -> i64;
type Help5 = extern "C" fn(*mut Ctx, i64, i64, i64, i64, i64) -> i64;
type Entry = unsafe extern "C" fn(*mut Ctx, *mut i64) -> i64;

/// State shared between native code and its helpers.
#[repr(C)]
pub struct Ctx {
    /// 1 for an error, 2 where native code gives up, 3 where it does after a statement that the
    /// interpreter ran.
    err: i64,
    depth: i64,
    limit: i64,
    ret_tag: i64,
    ret_bits: i64,
    binop: Binop,
    compare: Compare,
    call1: Call1,
    callout: Callout,
    fail: Fail,
    unwind: Unwind,
    list_get: ListGet,
    list_set: ListSet,
    seqs: Seqs,
    hold: Hold,
    new_nan: NewNan,
    pow: Pow,
    keep: Keep,
    emit: Emit,
    find: Find,
    look: Help4,
    lack: Help5,
    put: Help5,
    change: Help4,
    append: Help3,
    gather: Help5,
    pop: Help2,
    size: Help1,
    attr: Help5,
    assign: Help4,
    store: Help3,
    method: Help4,
    address: Help2,
    unpack: Help3,
    same: Help5,
    /// The next line of a string, or the last line written back into a frame slot.
    span: Help4,
    curve: Pow,
    take: Help5,
    pick: Help3,
    /// Where in [`Self::log`] the next change goes, and where that ends and starts.
    log_at: i64,
    log_end: i64,
    log_start: i64,
    grow: Help0,
    undo: Help0,
    /// The parts of the item `emit` takes, each a tag and a word.
    fields: [[i64; 2]; FIELDS],
    made: Made,
    interp: *mut Interp,
    frame: *mut Frame,
    region: *const Region,
    error: Option<Ex>,
    /// What a loop returns, if the interpreter evaluated it.
    returned: Option<Value>,
    promoted: bool,
    /// The region's sequences, held so their storage outlives every native access.
    held: SmallVec<[Value; 2]>,
    /// The dicts among those that loops go over, as they were when the loops began.
    seen: SmallVec<[Option<Seen>; 2]>,
    /// One of them has other entries in place of removed ones.
    reordered: bool,
    /// Native function frames unwound by an error, innermost first.
    frames: Vec<(&'static str, u32)>,
    /// The error is in a statement that spans several lines.
    unclear: bool,
    /// What functions changed in lists, from the start of the statement that called the first of
    /// them. Where compiled code cannot go on, they are undone and the interpreter does all of it.
    log: Vec<Change>,
}

/// An item of a list that a compiled function has set to another number of its type: where it is, and
/// its payload before.
#[repr(C)]
struct Change {
    at: usize,
    old: [u8; 8],
}

/// Field offsets in [`Ctx`] used by generated code.
pub mod field {
    pub const ERR: i32 = 0;
    pub const DEPTH: i32 = 8;
    pub const LIMIT: i32 = 16;
    pub const RET_TAG: i32 = 24;
    pub const RET_BITS: i32 = 32;
    pub const BINOP: i32 = 40;
    pub const COMPARE: i32 = 48;
    pub const CALL1: i32 = 56;
    pub const CALLOUT: i32 = 64;
    pub const FAIL: i32 = 72;
    pub const UNWIND: i32 = 80;
    pub const LIST_GET: i32 = 88;
    pub const LIST_SET: i32 = 96;
    pub const SEQS: i32 = 104;
    pub const HOLD: i32 = 112;
    pub const NEW_NAN: i32 = 120;
    pub const POW: i32 = 128;
    pub const KEEP: i32 = 136;
    pub const EMIT: i32 = 144;
    pub const FIND: i32 = 152;
    pub const LOOK: i32 = 160;
    pub const LACK: i32 = 168;
    pub const PUT: i32 = 176;
    pub const CHANGE: i32 = 184;
    pub const APPEND: i32 = 192;
    pub const GATHER: i32 = 200;
    pub const POP: i32 = 208;
    pub const SIZE: i32 = 216;
    pub const ATTR: i32 = 224;
    pub const ASSIGN: i32 = 232;
    pub const STORE: i32 = 240;
    pub const METHOD: i32 = 248;
    pub const ADDRESS: i32 = 256;
    pub const UNPACK: i32 = 264;
    pub const SAME: i32 = 272;
    pub const SPAN: i32 = 280;
    pub const CURVE: i32 = 288;
    pub const TAKE: i32 = 296;
    pub const PICK: i32 = 304;
    pub const LOG_AT: i32 = 312;
    pub const LOG_END: i32 = 320;
    pub const LOG_START: i32 = 328;
    pub const LOG: i32 = 336;
    pub const UNDO: i32 = 344;
    pub const FIELDS: i32 = 352;
}

const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(Ctx, depth) == 8 && offset_of!(Ctx, limit) == 16 && offset_of!(Ctx, ret_tag) == 24);
    assert!(offset_of!(Ctx, ret_bits) == 32 && offset_of!(Ctx, binop) == 40 && offset_of!(Ctx, compare) == 48);
    assert!(offset_of!(Ctx, call1) == 56 && offset_of!(Ctx, callout) == 64 && offset_of!(Ctx, fail) == 72);
    assert!(offset_of!(Ctx, unwind) == 80 && offset_of!(Ctx, list_get) == 88 && offset_of!(Ctx, list_set) == 96);
    assert!(offset_of!(Ctx, seqs) == 104 && offset_of!(Ctx, hold) == 112);
    assert!(offset_of!(Ctx, new_nan) == 120 && offset_of!(Ctx, pow) == 128);
    assert!(offset_of!(Ctx, keep) == 136 && offset_of!(Ctx, emit) == 144 && offset_of!(Ctx, find) == 152);
    assert!(offset_of!(Ctx, look) == 160 && offset_of!(Ctx, lack) == 168 && offset_of!(Ctx, put) == 176);
    assert!(offset_of!(Ctx, change) == 184 && offset_of!(Ctx, append) == 192 && offset_of!(Ctx, gather) == 200);
    assert!(offset_of!(Ctx, pop) == 208 && offset_of!(Ctx, size) == 216);
    assert!(offset_of!(Ctx, attr) == 224 && offset_of!(Ctx, assign) == 232 && offset_of!(Ctx, store) == 240);
    assert!(offset_of!(Ctx, method) == 248 && offset_of!(Ctx, address) == 256);
    assert!(offset_of!(Ctx, unpack) == 264 && offset_of!(Ctx, same) == 272 && offset_of!(Ctx, span) == 280);
    assert!(offset_of!(Ctx, curve) == 288 && offset_of!(Ctx, take) == 296 && offset_of!(Ctx, pick) == 304);
    assert!(offset_of!(Ctx, log_at) == 312 && offset_of!(Ctx, log_end) == 320 && offset_of!(Ctx, log_start) == 328);
    assert!(offset_of!(Ctx, grow) == 336 && offset_of!(Ctx, undo) == 344 && offset_of!(Ctx, fields) == 352);
};

/// The result of a comprehension as it grows.
enum Made {
    Nothing,
    Items(Vec<Value>),
    /// Tuples of so many parts.
    Tuples(Vec<Value>, usize),
    Set(KeySet),
    Dict(Map),
}

impl Made {
    /// The empty result of `comp`, with room for `len` items if none are left out.
    fn new(comp: &Comp, len: usize) -> Self {
        let filtered = comp.fors.iter().any(|clause| !clause.ifs.is_empty());
        let len = if filtered { 0 } else { len.min(1 << 20) };
        match (comp.kind, &comp.elt) {
            (CompKind::List | CompKind::Gen, Expr::Tuple(parts)) => Self::Tuples(Vec::with_capacity(len), parts.len()),
            (CompKind::List | CompKind::Gen, _) => Self::Items(Vec::with_capacity(len)),
            (CompKind::Set, _) => Self::Set(KeySet::default()),
            (CompKind::Dict, _) => Self::Dict(Map::with_capacity(len)),
        }
    }

    fn finish(self) -> Option<Value> {
        match self {
            Self::Nothing => None,
            Self::Items(items) | Self::Tuples(items, _) => Some(Value::list(items)),
            Self::Set(set) => Some(Value::set(set)),
            Self::Dict(mut map) => {
                // Most keys came up more than once.
                if map.len() < map.capacity() >> 2 {
                    map.shrink_to_fit();
                }
                Some(Value::dict(map))
            }
        }
    }
}

impl Ctx {
    fn new(interp: &mut Interp, frame: *mut Frame, region: *const Region) -> Self {
        let limit = MAX_DEPTH.saturating_sub(interp.stack.len());
        Self {
            err: 0,
            depth: 0,
            limit: i64::try_from(limit).unwrap_or(0),
            ret_tag: 0,
            ret_bits: 0,
            binop: h_binop,
            compare: h_compare,
            call1: h_call1,
            callout: h_callout,
            fail: h_fail,
            unwind: h_unwind,
            list_get: h_list_get,
            list_set: h_list_set,
            seqs: h_seqs,
            hold: h_hold,
            new_nan: h_new_nan,
            pow: h_pow,
            keep: h_keep,
            emit: h_emit,
            find: h_find,
            look: stores::h_look,
            lack: stores::h_lack,
            put: stores::h_put,
            change: stores::h_change,
            append: stores::h_append,
            gather: stores::h_gather,
            pop: stores::h_pop,
            size: stores::h_size,
            attr: objects::h_attr,
            assign: objects::h_assign,
            store: stores::h_store,
            method: objects::h_method,
            address: objects::h_address,
            unpack: stores::h_unpack,
            same: stores::h_same,
            span: h_span,
            curve: h_curve,
            take: stores::h_take,
            pick: h_pick,
            log_at: 0,
            log_end: 0,
            log_start: 0,
            grow: h_log,
            undo: h_undo,
            fields: [[0; 2]; FIELDS],
            made: Made::Nothing,
            interp: std::ptr::from_mut(interp),
            frame,
            region,
            error: None,
            returned: None,
            promoted: false,
            held: SmallVec::new(),
            seen: SmallVec::new(),
            reordered: false,
            frames: Vec::new(),
            unclear: false,
            log: Vec::new(),
        }
    }

    /// Undoes what compiled functions did to lists since the log was started.
    fn roll_back(&mut self) {
        // A change takes 16 bytes.
        let changes = usize::try_from(self.log_at.wrapping_sub(self.log_start) >> 4).unwrap_or(0);
        // SAFETY: compiled code wrote that many into the room there is.
        unsafe { self.log.set_len(changes.min(self.log.capacity())) };
        for Change { at, old } in self.log.drain(..).rev() {
            // SAFETY: `at` is where an item of a list is that nothing has resized since. It holds a
            // number, as it did then, with its payload in the second word.
            unsafe {
                std::ptr::with_exposed_provenance_mut::<[u8; 8]>(at).cast::<u8>().add(8).cast::<[u8; 8]>().write(old);
            }
        }
        self.log_at = self.log_start;
    }

    fn set_error(&mut self, error: Ex) -> i64 {
        self.err = if matches!(error, Ex::Unsupported(_)) { 2 } else { 1 };
        self.error = Some(error);
        0
    }

    fn finish(&mut self, result: R<Value>, ty: i64) -> i64 {
        match result {
            Ok(value) if untag(ty).is_some_and(|ty| fits(&value, ty)) => to_bits(&value).0,
            Ok(value) => {
                self.promoted = matches!(value, Value::BigInt(_) | Value::Str(_));
                self.set_error(Ex::Unsupported("native result type".into()))
            }
            Err(error) => self.set_error(error),
        }
    }

    fn take_error(&mut self, interp: &Interp) -> Ex {
        let error = self.error.take().unwrap_or_else(|| Ex::Unsupported("native code failed".into()));
        if let Ex::Py(exc) = &error
            && !self.frames.is_empty()
            && exc.traceback.borrow().is_empty()
        {
            let mut traceback = interp.stack.clone();
            traceback.extend(self.frames.drain(..).rev());
            *exc.traceback.borrow_mut() = traceback;
        }
        if let Ex::Py(exc) = &error
            && self.unclear
        {
            exc.library.set(Trace::Unknown);
        }
        error
    }
}

/// How a `Value` is laid out, which `#[repr(u64)]` fixes: a tag whose first byte tells the
/// variants apart, and a `bool`, `int` or `float` payload at offset 8. Compiled code reads and
/// writes list elements in place with these; [`layout_ok`] checks them before the tier starts.
pub mod layout {
    use super::super::value::{Key, ListItems, Map, Value};
    use std::cell::RefCell;
    use std::rc::Rc;

    pub const SIZE: i64 = 16;
    pub const PAYLOAD: i32 = 8;
    pub const TAGS: [i64; 3] = [3, 4, 2];
    /// A tuple's payload is the address of an allocation, in which these are the number of items
    /// and the items.
    pub const TUPLE: i64 = 8;
    pub const LEN: i32 = 8;
    pub const ITEMS: i32 = 16;
    /// So is a string's, which says there whether it was found to be ASCII.
    pub const TEXT: i64 = 5;
    pub const KNOWN: i32 = 4;
    /// A list's payload is the address of an allocation too, see [`list`].
    pub const LIST: i64 = 7;

    /// Where in the allocation of a list its cell, the address of its items and their number are.
    pub fn list() -> Option<[i32; 3]> {
        let mut items = Vec::with_capacity(5);
        items.extend([const { Value::None }; 3]);
        let data = items.as_ptr().addr();
        let list = Rc::new(RefCell::new(ListItems::from(items)));
        let (value, cell, vector) = (Value::List(list.clone()), Rc::as_ptr(&list).addr(), list.as_ptr());
        // SAFETY: `Value` is `#[repr(u64)]`, so the pointer in it is its second word. A vector is
        // three words long and made of whole ones, and nothing changes this one.
        let (start, words) =
            unsafe { (std::ptr::from_ref(&value).cast::<usize>().add(1).read(), vector.cast::<[usize; 3]>().read()) };
        let place = |wanted| {
            let at = words.iter().position(|word| *word == wanted)?.checked_mul(size_of::<usize>())?;
            vector.addr().checked_add(at)
        };
        let [cell, data, len] = [Some(cell), place(data), place(3)]
            .map(|at| at?.checked_sub(start).and_then(|offset| i32::try_from(offset).ok()));
        Some([cell?, data?, len?])
    }

    /// The size of a dict's entries, and where in them the key and the value are.
    pub fn dict() -> Option<[i32; 3]> {
        let mut map = Map::with_capacity(2);
        map.extend([Value::Int(0), Value::Int(1)].map(|key| (Key(key), Value::None)));
        let start = std::ptr::from_ref(map.dense()?).cast::<u8>().addr();
        let ((first, value), (second, _)) = (map.get_index(0)?, map.get_index(1)?);
        let [size, key, value] = [(&second.0, std::ptr::from_ref(&first.0).addr()), (&first.0, start), (value, start)]
            .map(|(to, from)| std::ptr::from_ref(to).addr().checked_sub(from).and_then(|n| i32::try_from(n).ok()));
        Some([size?, key?, value?])
    }
}

const _: () = assert!(std::mem::size_of::<Value>() == 16);
const _: () = assert!(std::mem::size_of::<Change>() == 16 && std::mem::offset_of!(Change, old) == 8);
const _: () = assert!(super::shared::LEN == 8 && super::shared::ITEMS == 16 && super::shared::KNOWN == 4);
const _: () = assert!(std::mem::size_of::<Vec<Value>>() == 24);

/// The tag byte of a `Value` holding a `ty`.
pub const fn value_tag(ty: Ty) -> i64 {
    match ty {
        // Compiled code never finds these in memory.
        Ty::Char | Ty::Maybe => -1,
        Ty::Int => layout::TAGS[0],
        Ty::Float => layout::TAGS[1],
        Ty::Bool => layout::TAGS[2],
    }
}

/// Whether `Value` matches [`layout`]; the native tier stays off otherwise.
pub fn layout_ok() -> bool {
    let tag = |v: &Value| {
        // SAFETY: `Value` is `#[repr(u64)]`, so its first byte is part of the initialized tag.
        i64::from(unsafe { *std::ptr::from_ref(v).cast::<u8>() })
    };
    let (int, float, flag) = (Value::Int(-0x1234_5678_9abc_def0), Value::Float(-2.5), Value::Bool(true));
    let word = |v: &Value| {
        // SAFETY: as above; bytes 8..16 are the payload of an `Int` or `Float`.
        unsafe { std::ptr::from_ref(v).cast::<u8>().add(8).cast::<[u8; 8]>().read() }
    };
    let items: Shared<Value> = Shared::from([Value::None, Value::Int(1)]);
    let tuple = Value::Tuple(Shared::clone(&items));
    let allocation = usize::from_ne_bytes(word(&tuple));
    // SAFETY: as above; byte 8 is the payload of a `Bool`.
    let flag_byte = unsafe { std::ptr::from_ref(&flag).cast::<u8>().add(8).read() };
    [tag(&int), tag(&float), tag(&flag)] == layout::TAGS
        && i64::from_ne_bytes(word(&int)) == -0x1234_5678_9abc_def0
        && f64::from_ne_bytes(word(&float)).to_bits() == (-2.5f64).to_bits()
        && flag_byte == 1
        && tag(&tuple) == layout::TUPLE
        && tag(&Value::str("")) == layout::TEXT
        && tag(&Value::list(Vec::new())) == layout::LIST
        && layout::list().is_some()
        && items.as_ptr().addr().checked_sub(allocation) == Some(super::shared::ITEMS)
}

pub const fn tag(ty: Ty) -> i64 {
    match ty {
        Ty::Int => 0,
        Ty::Float => 1,
        Ty::Bool => 2,
        Ty::Char => 4,
        Ty::Maybe => 5,
    }
}

/// The tag of a part of an item that is the address of a value.
pub const KEPT: i64 = 3;

/// The tag of a returned value that the interpreter evaluated, and the kind of the callout for it.
pub const RETURNED: i64 = 6;

/// The kind of the callout for a statement that assigns variables of the region.
pub const REREAD: i64 = 2;

const fn untag(tag: i64) -> Option<Ty> {
    match tag {
        0 => Some(Ty::Int),
        1 => Some(Ty::Float),
        2 => Some(Ty::Bool),
        4 => Some(Ty::Char),
        5 => Some(Ty::Maybe),
        _ => None,
    }
}

/// Whether a variable of type `ty` can hold `value`.
fn fits(value: &Value, ty: Ty) -> bool {
    Ty::held(value).is_some_and(|held| ty.takes(held))
}

/// The address of `value`, usable later to recover a reference from generated code.
pub fn expose<T>(value: &T) -> usize {
    std::ptr::from_ref(value).expose_provenance()
}

fn to_bits(value: &Value) -> (i64, i64) {
    match value {
        Value::Int(i) => (*i, 1),
        Value::Bool(b) => (i64::from(*b), 1),
        Value::Float(x) => (x.to_bits().cast_signed(), 1),
        Value::Str(text) => (text.bytes().next().map_or(EMPTY, i64::from), 1),
        Value::None => (NONE, 1),
        _ => (0, 0),
    }
}

fn from_bits(bits: i64, ty: Option<Ty>) -> Value {
    match ty {
        Some(Ty::Char | Ty::Maybe) if bits == NONE => Value::None,
        Some(Ty::Char | Ty::Maybe) => u8::try_from(bits)
            .map_or_else(|_| Value::str(""), |byte| Value::str(char::from(byte).encode_utf8(&mut [0; 4]))),
        Some(Ty::Int) => Value::Int(bits),
        Some(Ty::Bool) => Value::Bool(bits != 0),
        Some(Ty::Float) => Value::Float(f64::from_bits(bits.cast_unsigned())),
        None => Value::None,
    }
}

fn read<'a>(globals: &'a [Value], frame: &'a Frame, key: Key) -> &'a Value {
    let slot = index(key.1);
    let value = if key.0 { globals.get(slot) } else { frame.slots.get(slot) };
    value.map_or(&Value::Undef, |value| opened(value, frame.reassigned))
}

/// What a slot holds, also where inner scopes share the variable. They read it only while the
/// interpreter runs, which has the region's variables then. If they may assign it, the region
/// has to leave the variable alone, so its cell stays closed.
fn opened(slot: &Value, reassigned: bool) -> &Value {
    match slot {
        // SAFETY: what is behind the reference is only looked at or copied before anything else
        // runs that could assign the variable.
        Value::Cell(cell) if !reassigned => unsafe { &*cell.as_ptr() },
        slot => slot,
    }
}

fn write(interp: &mut Interp, frame: &mut Frame, key: Key, value: Value) {
    let slot = index(key.1);
    let target = if key.0 { interp.globals.get_mut(slot) } else { frame.slots.get_mut(slot) };
    if let Some(target) = target {
        if let Value::Cell(cell) = target {
            *cell.borrow_mut() = value;
        } else {
            *target = value;
        }
    }
}

/// A compiled loop or comprehension, specialized for the types its variables had on entry.
pub struct Region {
    /// The builtin that reduces a generator expression.
    reduce: Option<Builtin>,
    vars: Vec<(Key, Ty)>,
    /// Sequences indexed natively, by variable.
    seqs: Vec<(Key, Seq)>,
    /// Those of them that a loop binds, which need no value on entry.
    rows: Vec<Key>,
    /// Sequence slots: the named sequences, then those the root goes over, then one for each that
    /// a nested loop does. Each holds (cell, data, length) after the variables; then comes the
    /// root's state.
    slots: usize,
    /// How many words say where the root and the nested loops are.
    words: usize,
    tracks: Tracks,
    shape: Shape,
    /// A comprehension whose items go to [`h_emit`].
    emits: bool,
    entry: Vec<Option<Ty>>,
    module_level: bool,
    guards: Vec<Guard>,
    /// The code has the addresses of these.
    _created: Vec<Rc<objects::Creation>>,
    code: Entry,
    /// Whether it may have to give up where the interpreter cannot go on.
    stuck: bool,
    /// The fewest iterations it pays off for.
    least: u32,
    /// Times the code could not finish.
    failures: std::cell::Cell<u32>,
}

impl Region {
    /// Where the root's state begins, after the variables and the slots.
    const fn state_at(&self) -> usize {
        self.vars.len().saturating_mul(2).saturating_add(self.slots.saturating_mul(3))
    }

    fn matches(&self, globals: &[Value], frame: &Frame, shape: &Shape) -> bool {
        self.shape.covers(shape)
            && self.seqs.iter().all(|(key, seq)| match read(globals, frame, *key) {
                Value::Undef => self.rows.contains(key),
                value => seq.fits(value),
            })
            && self.vars.iter().zip(&self.entry).all(|((key, ty), entry)| {
                let value = read(globals, frame, *key);
                if matches!(value, Value::Undef) { entry.is_none() } else { entry.is_some() && fits(value, *ty) }
            })
            && self.guards.iter().all(|g| g.holds(globals))
    }
}

struct FnEntry {
    code: Entry,
    ret: Ty,
    guards: Vec<Guard>,
    /// Goes up with each call that the code could not finish, and down with the others.
    failures: std::cell::Cell<u32>,
}

enum Root<'a> {
    Region { body: Body<'a>, scope: &'a Scope, order: Vec<Key> },
    Func,
}

pub struct Jit {
    module: Option<JITModule>,
    known: analyze::KnownMap,
    /// Per function: each argument signature tried.
    entries: HashMap<usize, Tried>,
    /// The room of the last [`Ctx::log`].
    log: Vec<Change>,
    /// Compiled versions of each loop, and how many compilations were attempted.
    loops: HashMap<usize, (Vec<Rc<Region>>, u32)>,
    /// Hot executions of short loops, which compile once they recur. For a loop whose body takes a
    /// bounded time, the iterations of those executions.
    visits: HashMap<usize, u32>,
    /// Compile as soon as code is hot, even if that may not pay off.
    eager: bool,
    consts: Rc<[bool]>,
    keep: Vec<Rc<Value>>,
    defs: Vec<Rc<FuncDef>>,
    builder: FunctionBuilderContext,
    /// Cranelift's working memory, kept so that each function does not allocate it again.
    context: Context,
}

impl Jit {
    pub fn new(eager: bool) -> Self {
        Self {
            eager,
            module: None,
            known: analyze::KnownMap::new(),
            entries: HashMap::default(),
            log: Vec::new(),
            loops: HashMap::default(),
            visits: HashMap::default(),
            consts: Rc::new([]),
            keep: Vec::new(),
            defs: Vec::new(),
            builder: FunctionBuilderContext::new(),
            context: Context::new(),
        }
    }

    /// Learns which variables of a module are constant. They are those from `first` on, and the
    /// last of them is the last of `globals` if the module was loaded last.
    pub fn add_module(&mut self, module: &Module, first: usize, globals: usize) {
        let mut consts = self.consts.to_vec();
        consts.resize(globals.max(consts.len()), false);
        for (known, constant) in consts.iter_mut().skip(first).zip(analyze::constant_globals(module, first, globals)) {
            *known |= constant;
        }
        self.consts = consts.into();
    }

    /// Notes variables that change in ways their modules do not show.
    pub fn add_changing(&mut self, slots: &[usize]) {
        let mut consts = self.consts.to_vec();
        for slot in slots {
            if let Some(constant) = consts.get_mut(*slot) {
                *constant = false;
            }
        }
        self.consts = consts.into();
    }

    fn jit_module(&mut self) -> Res<&mut JITModule> {
        if self.module.is_none() {
            let mut flags = settings::builder();
            for (name, value) in [
                ("opt_level", "speed"),
                ("use_colocated_libcalls", "false"),
                ("is_pic", "false"),
                ("enable_verifier", "false"),
            ] {
                flags.set(name, value).map_err(|_| Reject)?;
            }
            let isa = cranelift_native::builder().map_err(|_| Reject)?;
            let isa = isa.finish(settings::Flags::new(flags)).map_err(|_| Reject)?;
            let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
            // Processors from before SSE4.1 have no instruction for these, and a static binary has
            // no table of symbols to find them in.
            let rounding: [(&str, Rounding); 3] = [("floor", h_floor), ("ceil", h_ceil), ("trunc", h_trunc)];
            for (name, function) in rounding {
                // SAFETY: both are the address of the function's code.
                builder.symbol(name, unsafe { std::mem::transmute_copy(&function) });
            }
            self.module = Some(JITModule::new(builder));
        }
        self.module.as_mut().ok_or(Reject)
    }

    /// Compiles every new function in `session`, plus the root entry.
    fn compile(&mut self, world: &World, session: &Session, root: &Root) -> Res<Entry> {
        self.jit_module()?;
        // A function given up halfway leaves its builder context unusable.
        let mut builder = std::mem::take(&mut self.builder);
        let Self { module, keep, context, known, defs, .. } = self;
        let module = module.as_mut().ok_or(Reject)?;
        let base = module.make_signature();
        let mut ids = Vec::with_capacity(session.plans.len());
        for plan in &session.plans {
            let id = if let Some(id) = plan.existing {
                id
            } else {
                let mut sig = base.clone();
                sig.params.push(AbiParam::new(types::I64));
                sig.params.extend(plan.sig.iter().map(|t| AbiParam::new(emit::passed(*t))));
                sig.returns.push(AbiParam::new(emit::clif(plan.scope.ret.ok_or(Reject)?)));
                module.declare_anonymous_function(&sig).map_err(|_| Reject)?
            };
            ids.push(id);
        }
        let mut bodies = Vec::new();
        for (plan, id) in session.plans.iter().zip(&ids) {
            if plan.existing.is_some() {
                continue;
            }
            let mut body = ir::Function::new();
            body.signature = module.declarations().get_function_decl(*id).signature.clone();
            let funcs = ids.iter().map(|id| module.declare_func_in_func(*id, &mut body)).collect();
            let shared =
                emit::Shared { world, session, funcs, keep, base: base.clone(), target: module.target_config() };
            emit::function(FunctionBuilder::new(&mut body, &mut builder), shared, plan)?;
            bodies.push((*id, body));
        }
        let mut body = ir::Function::new();
        let mut sig = base.clone();
        sig.params.extend([AbiParam::new(types::I64), AbiParam::new(types::I64)]);
        sig.returns.push(AbiParam::new(types::I64));
        body.signature = sig.clone();
        let funcs: Vec<_> = ids.iter().map(|id| module.declare_func_in_func(*id, &mut body)).collect();
        let b = FunctionBuilder::new(&mut body, &mut builder);
        match root {
            Root::Region { body, scope, order } => {
                let shared = emit::Shared { world, session, funcs, keep, base, target: module.target_config() };
                match body {
                    Body::Loop(stmt) => emit::loop_region(b, shared, scope, order.clone(), stmt)?,
                    Body::Comp(comp, which) => emit::comp_region(b, shared, scope, order.clone(), (comp, *which))?,
                }
            }
            Root::Func => {
                let plan = session.plans.first().ok_or(Reject)?;
                let callee = *funcs.first().ok_or(Reject)?;
                emit::trampoline(b, module.target_config(), callee, &plan.sig, plan.scope.ret.ok_or(Reject)?)?;
            }
        }
        let root_id = module.declare_anonymous_function(&sig).map_err(|_| Reject)?;
        bodies.push((root_id, body));
        for (id, body) in bodies {
            context.clear();
            context.func = body;
            module.define_function(id, context).map_err(|_| Reject)?;
        }
        module.finalize_definitions().map_err(|_| Reject)?;
        let guards: Vec<Guard> = session.guards.iter().cloned().collect();
        for (plan, id) in session.plans.iter().zip(&ids) {
            if plan.existing.is_none()
                && let Some(ret) = plan.scope.ret
            {
                defs.push(plan.def.clone());
                known.insert((addr(&*plan.def), plan.sig.clone()), Known { id: *id, ret, guards: guards.clone() });
            }
        }
        let code = module.get_finalized_function(root_id);
        self.builder = builder;
        // SAFETY: the root was compiled with exactly the `Entry` signature.
        Ok(unsafe { std::mem::transmute::<*const u8, Entry>(code) })
    }

    fn compile_region(
        &mut self,
        interp: &Interp,
        (body, frame): (Body, &Frame),
        module_level: bool,
        shape: Shape,
        sample: Option<Value>,
    ) -> Res<Rc<Region>> {
        let consts = self.consts.clone();
        let world = World { interp, consts: &consts, slots: &frame.slots, reassigned: frame.reassigned, sample };
        let mut session = Session::default();
        let reduce = if let Body::Comp(_, which) = body { which } else { None };
        let mut scope = Scope { module_level, is_loop: true, shape, ..Scope::default() };
        session.solve(&world, Some((body, &mut scope)), &self.known)?;
        // The interpreter goes through its own statements faster by itself.
        if let Body::Loop(stmt) = body
            && !scope.callouts.is_empty()
            && !scope.gains(stmt)
        {
            return Err(Reject);
        }
        let mut order: Vec<Key> = scope.types.keys().copied().collect();
        order.sort_unstable();
        let vars = order.iter().map(|k| scope.types.get(k).map(|t| (*k, *t)).ok_or(Reject)).collect::<Res<Vec<_>>>()?;
        let entry = order.iter().map(|k| scope.entry.get(k).copied().flatten()).collect();
        let guards = session.guards.iter().cloned().collect();
        let mut seqs: Vec<(Key, Seq)> = scope.seqs.iter().map(|(k, s)| (*k, *s)).collect();
        seqs.sort_unstable_by_key(|(k, _)| *k);
        let slots = seqs.len().saturating_add(scope.shape.slots()).saturating_add(scope.loops.len());
        let code = self.compile(&world, &session, &Root::Region { body, scope: &scope, order })?;
        Ok(Rc::new(Region {
            reduce,
            vars,
            rows: scope.rows.iter().copied().collect(),
            seqs,
            slots,
            words: scope.words.get(),
            tracks: scope.tracks.into_inner(),
            shape: scope.shape,
            emits: scope.emits,
            entry,
            module_level,
            guards,
            _created: scope.created.into_values().collect(),
            code,
            stuck: scope.stuck.get(),
            least: if scope.callouts.is_empty() { SHORTEST } else { HOT_LOOP },
            failures: std::cell::Cell::new(0),
        }))
    }

    fn compile_function(&mut self, interp: &Interp, func: &Function, sig: Vec<Param>) -> Res<Rc<FnEntry>> {
        if !analyze::eligible(func) {
            return Err(Reject);
        }
        let consts = self.consts.clone();
        let world = World { interp, consts: &consts, slots: &[], reassigned: false, sample: None };
        let mut session = Session::default();
        session.plan(&func.def, sig, &self.known);
        session.solve(&world, None, &self.known)?;
        let ret = session.plans.first().and_then(|p| p.scope.ret).ok_or(Reject)?;
        let guards = session.guards.iter().cloned().collect();
        let code = self.compile(&world, &session, &Root::Func)?;
        Ok(Rc::new(FnEntry { code, ret, guards, failures: std::cell::Cell::new(0) }))
    }
}

/// When the interpreter offers a loop to the native tier.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Visit {
    /// Before the first iteration: only code compiled earlier runs.
    Start,
    /// After [`HOT_LOOP`] iterations.
    Hot,
    /// After [`LONG_LOOP`] iterations: the loop will keep running, so compiling pays off.
    Long,
}

/// The compiler has already turned this statement down.
pub const fn abandoned(stmt: &Stmt) -> bool {
    stmt.heat.get() == REJECTED
}

impl Visit {
    /// The visit, if any, after `count` interpreted iterations.
    pub const fn after(count: u32) -> Option<Self> {
        match count {
            0 => Some(Self::Start),
            HOT_LOOP => Some(Self::Hot),
            LONG_LOOP => Some(Self::Long),
            _ => None,
        }
    }
}

fn word(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// How many `splitlines` lines remain from `at`, counting a trailing `\n` as ending the last one.
fn line_count(text: &Text, at: usize) -> usize {
    let Some(rest) = text.get(at..) else { return 0 };
    let breaks = memchr::memchr_iter(b'\n', rest.as_bytes()).count();
    let tail = usize::from(!rest.is_empty() && !rest.ends_with('\n'));
    breaks.saturating_add(tail)
}

/// How many items `iter` has left, or 0 if native code does not go over such iterators.
fn remaining(iter: &Iter) -> usize {
    let inner = |iter: &Value| match iter {
        Value::Iter(iter) => iter.try_borrow().map_or(0, |iter| remaining(&iter)),
        _ => 0,
    };
    match iter {
        Iter::Range(cur, end, step) => usize::try_from(range_len(*cur, *end, *step)).unwrap_or(usize::MAX),
        Iter::List(items, at) => items.try_borrow().map_or(0, |items| items.len().saturating_sub(*at)),
        Iter::Tuple(items, at) => items.len().saturating_sub(*at),
        Iter::Reversed(_, left) => *left,
        Iter::Str(text, at) => text.len().saturating_sub(*at),
        Iter::TextLines(text, at) => line_count(text, *at),
        Iter::Dict(_, at, seen, _) => seen.len.saturating_sub(*at),
        Iter::Enumerate(iter, _) => inner(iter),
        Iter::Zip(iters, _) => iters.iter().map(inner).min().unwrap_or(0),
        _ => 0,
    }
}

/// The next item of an iterator over a list or tuple, if that is an object.
fn upcoming(iter: &Iter) -> Option<Value> {
    let item = match iter {
        Iter::List(items, at) => items.try_borrow().ok()?.get(*at).cloned(),
        Iter::Tuple(items, at) => items.get(*at).cloned(),
        _ => None,
    };
    item.filter(|item| matches!(item, Value::Instance(_)))
}

/// Appends the words that say where `iter` stands, and what it goes over, both in the order of
/// the parts of its [`Shape`].
fn place(iter: &Iter, state: &mut SmallVec<[i64; 16]>, held: &mut SmallVec<[Value; 2]>) {
    let mut inner = |iter: &Value, state: &mut SmallVec<[i64; 16]>| {
        if let Value::Iter(iter) = iter {
            place(&iter.borrow(), state, held);
        }
    };
    match iter {
        Iter::Range(cur, end, step) => state.extend([*cur, *end, *step]),
        Iter::List(items, at) | Iter::Reversed(items, at) => {
            state.push(word(*at));
            held.push(Value::List(Rc::clone(items)));
        }
        Iter::Tuple(items, at) => {
            state.push(word(*at));
            held.push(Value::Tuple(Shared::clone(items)));
        }
        Iter::Str(text, at) | Iter::TextLines(text, at) => {
            state.push(word(*at));
            held.push(Value::Str(Text::clone(text)));
        }
        Iter::Dict(dict, at, seen, _) => {
            state.extend([word(*at), word(seen.len)]);
            held.push(Value::Dict(Rc::clone(dict)));
        }
        Iter::Enumerate(iter, count) => {
            state.push(*count);
            inner(iter, state);
        }
        Iter::Zip(iters, _) => iters.iter().for_each(|iter| inner(iter, state)),
        _ => {}
    }
}

/// Moves `iter` to where native code left it, which wrote the same words as [`place`].
fn resume(iter: &mut Iter, state: &mut dyn Iterator<Item = i64>) {
    let mut next = || state.next().unwrap_or(i64::MAX);
    let index = |word| usize::try_from(word).unwrap_or(usize::MAX);
    match iter {
        Iter::Range(cur, ..) => (*cur, _, _) = (next(), next(), next()),
        Iter::List(_, at) | Iter::Reversed(_, at) | Iter::Tuple(_, at) | Iter::Str(_, at) | Iter::TextLines(_, at) => {
            *at = index(next());
        }
        Iter::Dict(_, at, ..) => (*at, _) = (index(next()), next()),
        Iter::Enumerate(Value::Iter(iter), count) => {
            *count = next();
            resume(&mut iter.borrow_mut(), state);
        }
        Iter::Zip(iters, _) => {
            for iter in iters {
                if let Value::Iter(iter) = iter {
                    resume(&mut iter.borrow_mut(), state);
                }
            }
        }
        _ => {}
    }
}

/// Runs a region's code from where `iter` stands and returns its status. `vars` gets the variables
/// as (value, bound) pairs with the slots and the state after them.
fn enter(
    interp: &Interp,
    region: &Region,
    frame: &Frame,
    iter: Option<&Iter>,
    ctx: &mut Ctx,
    vars: &mut SmallVec<[i64; 16]>,
) -> i64 {
    for (key, _) in &region.vars {
        vars.extend(<[i64; 2]>::from(to_bits(read(&interp.globals, frame, *key))));
    }
    vars.resize(region.state_at(), 0);
    ctx.held.resize(region.seqs.len(), Value::None);
    if let Some(iter) = iter {
        place(iter, vars, &mut ctx.held);
    }
    vars.resize(region.state_at().saturating_add(region.words), 0);
    ctx.held.resize(region.slots, Value::None);
    // SAFETY: `code` was compiled for this region's variable layout; `ctx` and `vars` outlive the call.
    unsafe { (region.code)(ctx, vars.as_mut_ptr()) }
}

/// Runs a comprehension over `source` natively once it is hot: a list, set or dict comprehension,
/// the generator expression that `reduce` consumes, or without that one's items as a list. `closure` is what it captures. `None`
/// means the interpreter should run it. Nothing has happened then: the code has no effects, and
/// what it cannot finish, errors included, is left to the interpreter.
pub fn comprehension(
    interp: &mut Interp,
    comp: &Comp,
    reduce: Option<Builtin>,
    source: &Iter,
    closure: &super::interp::Closure,
) -> Option<Value> {
    let heat = comp.native_items.get();
    if heat == REJECTED {
        return None;
    }
    let len = remaining(source);
    let items = u32::try_from(len).unwrap_or(u32::MAX);
    let heat = heat.saturating_add(items).min(REJECTED.saturating_sub(1));
    comp.native_items.set(heat);
    let jit = interp.native.as_ref()?;
    let (hot, worthwhile) = if jit.eager { (1000, 1) } else { (HOT_ITEMS, SHORTEST) };
    if heat < hot || items < worthwhile {
        return None;
    }
    let target = &comp.fors.first()?.target;
    let captured = closure.cells().iter().map(|cell| cell.borrow().clone()).collect();
    let mut frame = Frame::new(closure.clone());
    frame.slots = captured;
    let key = addr(comp);
    let (regions, attempts) = jit.loops.get(&key).map_or((&[][..], 0), |(r, n)| (r.as_slice(), *n));
    // The interpreter has to find out that a zip is uneven.
    let shape = Shape::of(source, target, true).filter(|shape| !matches!(shape, Shape::Zip(_, true)));
    let fits = |region: &Region, globals: &[Value], frame: &Frame| {
        region.reduce == reduce && shape.as_ref().is_some_and(|shape| region.matches(globals, frame, shape))
    };
    let region = match regions.iter().find(|region| fits(region, &interp.globals, &frame)) {
        Some(region) => region.clone(),
        None if attempts >= 4 => return None,
        None => {
            let compiled = shape.as_ref().and_then(|_| Shape::of(source, target, attempts == 0)).and_then(|shape| {
                let mut jit = interp.native.take()?;
                let compiled =
                    jit.compile_region(interp, (Body::Comp(comp, reduce), &frame), true, shape, upcoming(source)).ok();
                interp.native = Some(jit);
                compiled
            });
            let entry = interp.native.as_mut()?.loops.entry(key).or_default();
            entry.1 = entry.1.saturating_add(1);
            entry.0.extend(compiled.clone());
            if compiled.is_none() {
                comp.native_items.set(if entry.0.is_empty() && entry.1 >= 2 { REJECTED } else { 0 });
            }
            compiled.filter(|region| fits(region, &interp.globals, &frame))?
        }
    };
    let mut items: Vec<Value> = Vec::new();
    let mut made = Made::Nothing;
    if region.emits {
        made = Made::new(comp, len);
    } else if reduce.is_none() {
        items.try_reserve_exact(len).ok()?;
    }
    let output = i64::try_from(items.as_mut_ptr().expose_provenance()).ok()?;
    let mut ctx = Ctx::new(interp, &raw mut frame, Rc::as_ptr(&region));
    (ctx.ret_bits, ctx.made) = (output, made);
    let status = enter(interp, &region, &frame, Some(source), &mut ctx, &mut SmallVec::new());
    if status != 2 {
        ctx.roll_back();
        // Types can differ between the items of a list. Do not keep running into it.
        if region.failures.replace(region.failures.get().saturating_add(1)) >= 2 {
            comp.native_items.set(REJECTED);
        }
        return None;
    }
    if reduce.is_some() {
        return Some(from_bits(ctx.ret_bits, untag(ctx.ret_tag)));
    }
    if region.emits {
        return ctx.made.finish();
    }
    let count = usize::try_from(ctx.ret_bits).ok().filter(|count| *count <= len)?;
    // SAFETY: the code wrote `count` whole values from the start of the buffer, which has room
    // for one per source item.
    unsafe { items.set_len(count) };
    if count < len.checked_div(2)? {
        items.shrink_to_fit();
    }
    Some(Value::list(items))
}

/// Whether to compile a loop at a hot visit, given its count in `Jit::visits`.
fn worthwhile(stmt: &Stmt, iter: Option<&Iter>, visit: Visit, eager: bool, visits: &mut u32) -> bool {
    // Only running a `while` loop tells.
    let left = iter.map(|iter| u32::try_from(remaining(iter)).unwrap_or(u32::MAX));
    if let (false, Some(left), StmtKind::For(_, _, body, _)) = (eager, left, &stmt.kind)
        && let Some(size) = analyze::bounded_size(body)
    {
        if visit == Visit::Hot {
            *visits = visits.saturating_add(HOT_LOOP).saturating_add(left);
        }
        return *visits >= break_even(size);
    }
    if visit == Visit::Long || left.is_some_and(|left| left >= 1000) {
        return true;
    }
    *visits = visits.saturating_add(1);
    *visits >= 4
}

/// Whether to run or compile a loop as it starts, with `left` iterations ahead if it is a `for`.
/// Counts them, for those loops that make few at a time but start often.
fn recurs(stmt: &Stmt, left: u32, eager: bool) -> bool {
    let heat = stmt.heat.get();
    if heat >= READY {
        return heat == READY && left >= SHORTEST;
    }
    let warm = if eager { HOT_LOOP } else { WARM_LOOP };
    // It may not get far, and is offered again if it does.
    let StmtKind::For(_, _, body, _) = &stmt.kind else { return false };
    let mut next = heat.saturating_add(left.min(HOT_LOOP));
    if heat < warm && next >= warm {
        // What calls something takes longer, so compiling it pays off sooner.
        let size = if eager { None } else { analyze::bounded_size(body) };
        next = READY.saturating_sub(size.map_or(0, |size| break_even(size).saturating_sub(WARM_LOOP)));
    }
    stmt.heat.set(next.min(READY));
    false
}

/// Runs the rest of a loop natively: a `while`, or a `for` from where `iter` stands. `None` means
/// the interpreter should continue, which is there with `iter` moved to the next item.
pub fn run_loop(
    interp: &mut Interp,
    stmt: &Stmt,
    frame: &mut Frame,
    iter: Option<&mut Iter>,
    visit: Visit,
) -> Option<R<Flow>> {
    let key = addr(stmt);
    let mut left = u32::MAX;
    if visit == Visit::Start {
        let eager = interp.native.as_ref()?.eager;
        if let Some(iter) = iter.as_deref() {
            left = u32::try_from(remaining(iter)).unwrap_or(u32::MAX);
            // Short dict iterations cost more to enter compiled code and snapshot keys (`h_seqs`)
            // than to interpret directly.
            if matches!(iter, Iter::Dict(..)) && left < 16 {
                return None;
            }
        }
        if !recurs(stmt, left, eager) {
            return None;
        }
    }
    let module_level = interp.stack.len() == 1 && frame.slots.is_empty();
    // A loop seen with another step before gets a version that reads the step at run time.
    let shape = |steps| match (&stmt.kind, iter.as_deref()) {
        (StmtKind::For(target, ..), Some(iter)) => Shape::of(iter, target, steps),
        _ => Some(Shape::While),
    };
    let known = shape(true)?;
    // Without native code the interpreter finishes a loop over a tuple, whatever it comes across.
    let sure = matches!(iter, Some(Iter::Tuple(..)));
    let jit = interp.native.as_mut()?;
    let globals = &interp.globals;
    let (regions, attempts) = jit.loops.get(&key).map_or((&[][..], 0), |(r, n)| (r.as_slice(), *n));
    let mut fitting = regions.iter().filter(|region| region.matches(globals, frame, &known) && !(sure && region.stuck));
    let worn_out = |region: &&Rc<Region>| region.failures.get() >= MAX_FAILURES;
    // A version that keeps failing says nothing about another that fits as well.
    let region = match fitting.clone().find(|region| !worn_out(region)).or_else(|| fitting.next()) {
        Some(region) if worn_out(&region) || left < region.least => return None,
        Some(region) => region.clone(),
        None if attempts >= 4 || visit == Visit::Start && attempts > 0 => return None,
        None if visit != Visit::Start
            && !worthwhile(stmt, iter.as_deref(), visit, jit.eager, jit.visits.entry(key).or_insert(0)) =>
        {
            return None;
        }
        None => {
            let shape = shape(attempts == 0)?;
            let mut jit = interp.native.take()?;
            let compiled = jit.compile_region(interp, (Body::Loop(stmt), frame), module_level, shape, None).ok();
            let entry = jit.loops.entry(key).or_default();
            entry.1 = entry.1.saturating_add(1);
            entry.0.extend(compiled.clone());
            let useful = entry.0.iter().any(|region| left >= region.least);
            stmt.heat.set(if useful { READY } else { REJECTED });
            interp.native = Some(jit);
            compiled.filter(|region| {
                left >= region.least && region.matches(&interp.globals, frame, &known) && !(sure && region.stuck)
            })?
        }
    };
    let mut ctx = Ctx::new(interp, std::ptr::from_mut(frame), Rc::as_ptr(&region));
    let mut vars = SmallVec::new();
    let status = enter(interp, &region, frame, iter.as_deref(), &mut ctx, &mut vars);
    let at = if status == 3 { usize::try_from(ctx.ret_bits).unwrap_or(0) } else { 0 };
    let current = if at & standing::AFTER == 0 { region.vars.as_slice() } else { &[] };
    for (i, (key, ty)) in current.iter().enumerate() {
        let bits = vars.get(i.saturating_mul(2)).copied().unwrap_or_default();
        if vars.get(i.saturating_mul(2).saturating_add(1)).is_some_and(|bound| *bound != 0) {
            write(interp, frame, *key, from_bits(bits, Some(*ty)));
        }
    }
    Some(match status {
        0 => Ok(Flow::Normal),
        2 if let Some(value) = ctx.returned.take() => Ok(Flow::Return(value)),
        2 => Ok(Flow::Return(from_bits(ctx.ret_bits, untag(ctx.ret_tag)))),
        3 => {
            region.failures.set(region.failures.get().saturating_add(1));
            if let Some(iter) = iter {
                resume(iter, &mut vars.iter().skip(region.state_at()).copied());
            }
            let words = vars.get(region.state_at()..).unwrap_or_default();
            let (held, seen) = (std::mem::take(&mut ctx.held), std::mem::take(&mut ctx.seen));
            drop(ctx);
            let from = Standing { at, tracks: &region.tracks, words, held, seen };
            let (StmtKind::For(_, _, body, orelse) | StmtKind::While(_, body, orelse)) = &stmt.kind else {
                return None;
            };
            match interp.block_from(body, &from, frame) {
                Some(Ok(Flow::Normal | Flow::Continue)) => return None,
                Some(Ok(Flow::Break)) => Ok(Flow::Normal),
                Some(flow) => flow,
                None => return interp.block_from(orelse, &from, frame),
            }
        }
        _ => Err(ctx.take_error(interp)),
    })
}

/// Whether nothing will compile a function any more.
#[inline]
pub fn given_up(func: &Function) -> bool {
    func.def.native_calls.get() == REJECTED
}

/// Calls `func` natively once it is hot. `None` means the interpreter should run it.
pub fn call(interp: &mut Interp, func: &Function, args: &[Value]) -> Option<R<Value>> {
    let calls = func.def.native_calls.get();
    if calls < READY {
        let next = if calls == HOT_CALLS {
            // A short body needs more calls to repay compiling: start so far below `READY`.
            let eager = interp.native.as_ref()?.eager;
            let size = if eager { None } else { analyze::bounded_size(&func.def.body) };
            let lists = !eager && args.iter().any(|arg| Ty::held(arg).is_none());
            READY.saturating_sub(size.map_or(if lists { HOT_LISTS } else { 0 }, break_even))
        } else {
            calls.saturating_add(1)
        };
        func.def.native_calls.set(next);
        return None;
    }
    if calls == REJECTED {
        return None;
    }
    let def = addr(&*func.def);
    if args.len() > func.def.positional {
        return None;
    }
    // Parameters the call leaves out take their numeric default values.
    let missing = func.defaults.get(args.len()..).unwrap_or_default();
    if !missing.iter().all(|default| default.as_ref().is_some_and(|value| Ty::of(value).is_some())) {
        return None;
    }
    let values = || args.iter().chain(missing.iter().flatten());
    let (tried, misfits) =
        interp.native.as_ref()?.entries.get(&def).map_or((&[][..], 0), |(tried, misfits)| (tried.as_slice(), *misfits));
    let known = tried.iter().find(|(sig, _)| sig.iter().zip(values()).all(|(param, value)| param.takes(value)));
    let words = |sig: &[Param]| sig.iter().zip(values()).map(|(param, value)| argument(*param, value)).collect();
    let (words, entry): (Option<SmallVec<[i64; 8]>>, _) = if let Some((sig, Some(entry))) = known {
        (words(sig), entry.clone())
    } else {
        let lists = args.iter().any(|arg| Ty::held(arg).is_none());
        if misfits >= MAX_FAILURES || lists && known.is_none() && tried.len() >= MAX_SIGNATURES {
            return None;
        }
        let mut sig = if known.is_some() { None } else { values().map(Param::of).collect::<Option<Signature>>() };
        let mut jit = interp.native.take()?;
        let mut entry = sig.as_ref().and_then(|sig| jit.compile_function(interp, func, sig.to_vec()).ok());
        // Text that happens to have one character may be meant to go over.
        if let (None, Some(sig)) = (&entry, &mut sig) {
            let chars = || Param::Num(Ty::Char);
            if sig.contains(&chars()) {
                sig.iter_mut().filter(|param| **param == chars()).for_each(|param| *param = Param::Seq(Seq::Str));
                entry = jit.compile_function(interp, func, sig.to_vec()).ok();
            }
        }
        let (tried, misfits) = jit.entries.entry(def).or_default();
        let words = sig.as_deref().and_then(words);
        if let Some(sig) = sig {
            tried.push((sig, entry.clone()));
        } else {
            *misfits = misfits.saturating_add(1);
        }
        let hopeless = *misfits >= MAX_FAILURES || tried.len() >= MAX_SIGNATURES;
        if hopeless && tried.iter().all(|(_, code)| code.is_none()) {
            func.def.native_calls.set(REJECTED);
        }
        interp.native = Some(jit);
        (words, entry?)
    };
    if !entry.guards.iter().all(|g| g.holds(&interp.globals)) {
        return None;
    }
    let mut bits = words?;
    let mut ctx = Ctx::new(interp, std::ptr::null_mut(), std::ptr::null());
    // SAFETY: the trampoline reads exactly `bits.len()` arguments of the compiled signature.
    let result = unsafe { (entry.code)(&raw mut ctx, bits.as_mut_ptr()) };
    let failures = entry.failures.get();
    if ctx.err == 2 {
        // All that a function can do is set items of lists, so the interpreter can start again.
        ctx.roll_back();
        entry.failures.set(failures.saturating_add(FAILURE));
        if ctx.promoted || entry.failures.get() >= MAX_FAILURES.saturating_mul(FAILURE) {
            func.def.native_calls.set(REJECTED);
        }
    } else if failures > 0 {
        entry.failures.set(failures.saturating_sub(1));
    }
    if ctx.log.capacity() > 0
        && let Some(jit) = interp.native.as_mut()
    {
        jit.log = std::mem::take(&mut ctx.log);
    }
    match ctx.err {
        0 => Some(Ok(from_bits(result, Some(entry.ret)))),
        2 => None,
        _ => Some(Err(ctx.take_error(interp))),
    }
}

/// The word a function gets for an argument: a number, or the address of a list's or string's
/// allocation. `None` while something else uses the list.
fn argument(param: Param, value: &Value) -> Option<i64> {
    if let Param::Num(_) = param {
        return Some(to_bits(value).0);
    }
    if let Value::List(items) = value {
        drop(items.try_borrow_mut().ok()?);
    }
    // SAFETY: `Value` is `#[repr(u64)]`, so its payload is its second word. That of a list or string,
    // which are all that sequence parameters take, is a pointer.
    let pointer = unsafe { std::ptr::from_ref(value).cast::<*const u8>().add(1).read() };
    Some(word(pointer.expose_provenance()))
}

// ------------------------------------------------------------------ helpers called by native code

/// # Safety
/// `ctx` must be the live context native code was entered with.
unsafe fn parts<'a>(ctx: *mut Ctx) -> (&'a mut Ctx, &'a mut Interp) {
    // SAFETY: the caller guarantees `ctx` is live; the interpreter is exclusively lent to native code.
    unsafe {
        let ctx = &mut *ctx;
        let interp = &mut *ctx.interp;
        (ctx, interp)
    }
}

fn value(ty: i64, bits: i64) -> Value {
    from_bits(bits, untag(ty))
}

/// `code` holds the operator, the types of `a` and `b` and the result's, a byte each.
extern "C" fn h_binop(ctx: *mut Ctx, code: i64, a: i64, b: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let [op, ta, tb, tr, ..] = code.to_le_bytes();
    let [ta, tb, tr] = [ta, tb, tr].map(i64::from);
    let result = OPS.get(usize::from(op)).map_or_else(
        || Err(Ex::Unsupported("native operator".into())),
        |op| interp.binop(*op, value(ta, a), value(tb, b)),
    );
    ctx.finish(result, tr)
}

extern "C" fn h_compare(ctx: *mut Ctx, op: i64, ta: i64, a: i64, tb: i64, b: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let result = usize::try_from(op).ok().and_then(|op| CMPS.get(op)).map_or_else(
        || Err(Ex::Unsupported("native comparison".into())),
        |op| interp.compare(*op, &value(ta, a), &value(tb, b)),
    );
    match result {
        Ok(b) => i64::from(b),
        Err(error) => ctx.set_error(error),
    }
}

extern "C" fn h_call1(ctx: *mut Ctx, callee: i64, ta: i64, a: i64, tr: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let Ok(callee) = usize::try_from(callee) else { return ctx.set_error(Ex::Unsupported("native callee".into())) };
    // SAFETY: `callee` was exposed from a value the JIT keeps alive.
    let callee = unsafe { &*std::ptr::with_exposed_provenance::<Value>(callee) };
    let result = interp.call(callee.clone(), vec![value(ta, a)], Vec::new());
    ctx.finish(result, tr)
}

/// Runs a statement (`kind` 0 or [`REREAD`]), a test (1) or the expression of a `return` ([`RETURNED`]) in the
/// interpreter.
extern "C" fn h_callout(ctx: *mut Ctx, node: i64, kind: i64, vars: *mut i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let fail = |ctx: &mut Ctx, code: i64, message: &str| {
        ctx.set_error(Ex::Unsupported(message.into()));
        ctx.err = code;
        0
    };
    // SAFETY: loop regions always carry their frame and region.
    let (frame, region) = unsafe { (&mut *ctx.frame, &*ctx.region) };
    // SAFETY: `vars` holds a (value, bound) pair per region variable.
    let vars = unsafe { std::slice::from_raw_parts_mut(vars, region.vars.len().saturating_mul(2)) };
    let (pairs, _) = vars.as_chunks_mut::<2>();
    for ((key, ty), pair) in region.vars.iter().zip(pairs.iter()) {
        if let [bits, 1] = pair {
            write(interp, frame, *key, from_bits(*bits, Some(*ty)));
        }
    }
    stores::forget(ctx);
    let Ok(node) = usize::try_from(node) else { return fail(ctx, 1, "native callout") };
    let result = if matches!(kind, 0 | REREAD) {
        // SAFETY: `node` was exposed from a statement of the program, which outlives native code.
        let stmt = unsafe { &*std::ptr::with_exposed_provenance::<Stmt>(node) };
        interp.stmt(stmt, frame).map(|_| 0)
    } else {
        // SAFETY: as above, for an expression.
        let expr = unsafe { &*std::ptr::with_exposed_provenance::<Expr>(node) };
        interp.eval(expr, frame).and_then(|value| {
            if kind == RETURNED {
                ctx.returned = Some(value);
                return Ok(0);
            }
            interp.truthy(&value).map(i64::from)
        })
    };
    let result = match result {
        Ok(r) => r,
        Err(error) => {
            ctx.set_error(error);
            ctx.err = 1;
            return 0;
        }
    };
    if interp.out.overflowed {
        return fail(ctx, 1, "native output buffer limit exceeded");
    }
    if ctx.returned.is_some() {
        return 0;
    }
    if !region.guards.iter().all(|g| g.holds(&interp.globals)) {
        return fail(ctx, 3, "native global binding changed");
    }
    if region.module_level || kind == REREAD {
        for ((key, ty), pair) in region.vars.iter().zip(pairs) {
            let value = read(&interp.globals, frame, *key);
            if matches!(value, Value::Undef) {
                *pair = [0, 0];
            } else if fits(value, *ty) {
                *pair = [to_bits(value).0, 1];
            } else {
                return fail(ctx, 3, "native variable changed type");
            }
        }
    }
    result
}

extern "C" fn h_new_nan(_: *mut Ctx, bits: i64) -> i64 {
    super::value::fresh_nan(f64::from_bits(bits.cast_unsigned())).to_bits().cast_signed()
}

const extern "C" fn h_floor(value: f64) -> f64 {
    value.floor()
}

const extern "C" fn h_ceil(value: f64) -> f64 {
    value.ceil()
}

const extern "C" fn h_trunc(value: f64) -> f64 {
    value.trunc()
}

extern "C" fn h_pow(_: *mut Ctx, base: i64, exponent: i64) -> i64 {
    let [base, exponent] = [base, exponent].map(|bits| f64::from_bits(bits.cast_unsigned()));
    base.powf(exponent).to_bits().cast_signed()
}

/// The functions of `math` that regions call without the interpreter.
type Curve = (&'static str, fn(f64) -> f64);

pub const CURVES: &[Curve] = &[
    ("sin", f64::sin),
    ("cos", f64::cos),
    ("tan", f64::tan),
    ("atan", f64::atan),
    ("exp", f64::exp),
    ("log", f64::ln),
    ("log2", f64::log2),
    ("log10", f64::log10),
];

extern "C" fn h_curve(_: *mut Ctx, curve: i64, x: i64) -> i64 {
    let curve = usize::try_from(curve).ok().and_then(|index| CURVES.get(index));
    curve.map_or(f64::NAN, |(_, curve)| curve(f64::from_bits(x.cast_unsigned()))).to_bits().cast_signed()
}

extern "C" fn h_fail(ctx: *mut Ctx, code: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    let error = match code {
        9 => {
            stores::forget(ctx);
            return stores::give_up(ctx);
        }
        0 => Ex::Unsupported("native read of an unbound variable".into()),
        1 => Ex::Unsupported("recursion depth beyond the native limit".into()),
        2 => Interp::exc(ExcKind::ValueError, "range() arg 3 must not be zero"),
        3 => Interp::exc(ExcKind::IndexError, "string index out of range"),
        5 => Interp::exc(ExcKind::ValueError, "min() iterable argument is empty"),
        6 => Interp::exc(ExcKind::ValueError, "max() iterable argument is empty"),
        7 => Interp::exc(ExcKind::IndexError, "tuple index out of range"),
        8 if !ctx.reordered => Interp::exc(ExcKind::RuntimeError, "dictionary changed size during iteration"),
        _ => Ex::Unsupported("native sequence changed".into()),
    };
    ctx.set_error(error)
}

/// Makes room for more changes in the log.
extern "C" fn h_log(ctx: *mut Ctx) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let mut log = std::mem::take(&mut ctx.log);
    if let Some(jit) = interp.native.as_mut().filter(|_| log.capacity() == 0) {
        log = std::mem::take(&mut jit.log);
        log.clear();
    } else {
        // SAFETY: compiled code has filled all of it, or it would not need more.
        unsafe { log.set_len(log.capacity()) };
    }
    if log.len() >= MAX_LOG {
        ctx.log = log;
        return ctx.set_error(Ex::Unsupported("too many changes to undo".into()));
    }
    if log.capacity() == log.len() {
        log.reserve_exact(log.len().max(256));
    }
    let start = log.as_mut_ptr().expose_provenance();
    let place = |changes: usize| word(start.saturating_add(changes.saturating_mul(size_of::<Change>())));
    (ctx.log_start, ctx.log_at, ctx.log_end) = (word(start), place(log.len()), place(log.capacity()));
    ctx.log = log;
    0
}

extern "C" fn h_undo(ctx: *mut Ctx) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    ctx.roll_back();
    0
}

extern "C" fn h_unwind(ctx: *mut Ctx, def: i64, line: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    ctx.unclear |= line < 0;
    let line = u32::try_from(line.unsigned_abs()).unwrap_or(0);
    if def == emit::GENEXPR {
        ctx.frames.push(("<genexpr>", line));
        return 0;
    }
    match usize::try_from(def) {
        Ok(0) | Err(_) => {
            if let Some(top) = interp.stack.last_mut() {
                top.1 = line;
            }
        }
        Ok(def) => {
            // SAFETY: `def` was exposed from a function definition the JIT keeps alive.
            let def = unsafe { &*std::ptr::with_exposed_provenance::<FuncDef>(def) };
            ctx.frames.push((def.label, line));
        }
    }
    0
}

/// The value at an address that native code read off a list, tuple or dict.
fn kept<'a>(at: i64) -> &'a Value {
    let at = usize::try_from(at).unwrap_or(0);
    // SAFETY: the address is that of an item in a value the context holds, which has not changed
    // since native code found the item there.
    unsafe { &*std::ptr::with_exposed_provenance::<Value>(at) }
}

/// Binds a loop variable that native code does not read.
extern "C" fn h_keep(ctx: *mut Ctx, at: i64, global: i64, slot: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    // SAFETY: loop regions always carry their frame.
    let frame = unsafe { &mut *ctx.frame };
    write(interp, frame, (global != 0, u32::try_from(slot).unwrap_or(u32::MAX)), kept(at).clone());
    0
}

/// Adds the item in [`Ctx::fields`] to a comprehension's result.
extern "C" fn h_emit(ctx: *mut Ctx) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    let mut parts =
        ctx.fields.iter().map(|[tag, word]| if *tag == KEPT { kept(*word).clone() } else { value(*tag, *word) });
    let mut next = || parts.next().unwrap_or(Value::None);
    match &mut ctx.made {
        Made::Nothing => {}
        Made::Items(items) => items.push(next()),
        Made::Tuples(items, 2) => items.push(Value::pair(next(), next())),
        Made::Tuples(items, count) => items.push(Value::short_tuple(&mut parts.take(*count).collect())),
        Made::Set(set) => {
            set.insert(DictKey(next()));
        }
        Made::Dict(map) => {
            map.insert(DictKey(next()), next());
        }
    }
    0
}

/// The list behind an address from [`h_seqs`]; `None` when the variable no longer holds one.
fn list_at<'a>(list: i64) -> Option<&'a RefCell<ListItems>> {
    let list = usize::try_from(list).ok().filter(|l| *l != 0)?;
    // SAFETY: nonzero addresses come from `h_seqs`, which holds the list in `Ctx::held`.
    Some(unsafe { &*std::ptr::with_exposed_provenance::<RefCell<ListItems>>(list) })
}

/// A Python index into a sequence of `len` items.
fn position(at: i64, len: usize) -> Option<usize> {
    let len = i64::try_from(len).ok()?;
    let at = if at < 0 { at.checked_add(len)? } else { at };
    usize::try_from(at).ok().filter(|_| at < len)
}

fn changed() -> Ex {
    Ex::Unsupported("native sequence changed".into())
}

/// The next line of a string, a copy of one line into a frame slot, or a test of that line.
///
/// Mode 0 reads the line at `c` in the `b` bytes at `a` and returns the next offset, -1 at the
/// end, or -2 when the break is one the interpreter has to take. The line's byte length and its
/// length in characters land in the first two fields.
/// Mode 1 copies the line packed into `b` out of sequence slot `a` into frame slot `c`.
/// Modes 2 to 5 test that line against the string in the third field: a prefix, a suffix, a
/// substring, or the whole line. They return 1, 0, or -2.
extern "C" fn h_span(ctx: *mut Ctx, a: i64, b: i64, c: i64, mode: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    match mode {
        0 => next_span(ctx, a, b, c),
        1 => publish_span(ctx, interp, a, b, c),
        2..=5 => line_test(ctx, a, b, c, mode),
        _ => -2,
    }
}

fn next_span(ctx: &mut Ctx, data: i64, len: i64, at: i64) -> i64 {
    let (Some(text), Ok(at)) = (exposed_str(data, len), usize::try_from(at)) else { return -2 };
    match super::strings::line_step(text, at) {
        Some(super::strings::LineStep::Line { line, next, chars }) => {
            let (Ok(next), Ok(bytes), Ok(chars)) =
                (i64::try_from(next), i64::try_from(line.len()), i64::try_from(chars))
            else {
                return -2;
            };
            if let Some(word) = ctx.fields.first_mut().and_then(|field| field.get_mut(1)) {
                *word = bytes;
            }
            if let Some(word) = ctx.fields.get_mut(1).and_then(|field| field.get_mut(1)) {
                *word = chars;
            }
            next
        }
        Some(super::strings::LineStep::Other) => -2,
        None => -1,
    }
}

fn publish_span(ctx: &Ctx, interp: &mut Interp, slot: i64, packed: i64, dest: i64) -> i64 {
    let (Some(text), Some((start, bytes)), Some(key)) = (held_text(ctx, slot), unpack_span(packed), frame_key(dest))
    else {
        return -2;
    };
    let Some(line) = text.get(start..start.saturating_add(bytes)) else { return -2 };
    let value = Value::str(line);
    // SAFETY: a loop region always carries the frame it was entered with.
    let frame = unsafe { &mut *ctx.frame };
    write(interp, frame, key, value);
    0
}

fn line_test(ctx: &Ctx, data: i64, start: i64, bytes: i64, mode: i64) -> i64 {
    let Some(at) = data.checked_add(start) else { return -2 };
    let (Some(line), Some(needle)) = (exposed_str(at, bytes), field_str(ctx, 2)) else {
        return -2;
    };
    let found = match mode {
        2 => line.starts_with(needle),
        3 => line.ends_with(needle),
        4 => line.contains(needle),
        _ => line == needle,
    };
    i64::from(found)
}

fn held_text(ctx: &Ctx, slot: i64) -> Option<Text> {
    let index = usize::try_from(slot).ok()?;
    match ctx.held.get(index)? {
        Value::Str(text) => Some(Text::clone(text)),
        _ => None,
    }
}

fn unpack_span(packed: i64) -> Option<(usize, usize)> {
    let packed = u64::try_from(packed).ok()?;
    let bytes = usize::try_from(packed & 0xffff_ffff).ok()?;
    let start = usize::try_from(packed >> 32).ok()?;
    Some((start, bytes))
}

fn frame_key(dest: i64) -> Option<Key> {
    let raw = u64::try_from(dest).ok()?;
    Some((raw & 1 == 1, u32::try_from(raw >> 1).ok()?))
}

/// The string of `len` bytes at `data`. Empty is `""` even when `data` is not an address.
///
/// The bytes are a string the caller is already holding, so this does not check UTF-8 again.
/// Checking the whole text on every line made a long `splitlines` loop scan it once per line.
fn exposed_str(data: i64, len: i64) -> Option<&'static str> {
    let len = usize::try_from(len).ok()?;
    if len == 0 {
        return Some("");
    }
    let data = usize::try_from(data).ok()?;
    // SAFETY: `data`/`len` address a `Text` (or a char-aligned piece of one) held for this call,
    // so the bytes are valid UTF-8 and live as long as the returned reference is used.
    let bytes = unsafe { std::slice::from_raw_parts(std::ptr::with_exposed_provenance::<u8>(data), len) };
    Some(unsafe { std::str::from_utf8_unchecked(bytes) })
}

fn field_str(ctx: &Ctx, index: usize) -> Option<&'static str> {
    let [data, len] = ctx.fields.get(index).copied()?;
    exposed_str(data, len)
}

/// Whether the `len` bytes of an ASCII string at `data` have the character `code`, or it is
/// empty.
extern "C" fn h_find(_: *mut Ctx, data: i64, len: i64, code: i64) -> i64 {
    let (Ok(data), Ok(len)) = (usize::try_from(data), usize::try_from(len)) else { return 0 };
    // SAFETY: the address and the length are those of a string in `Ctx::held`.
    let text = unsafe { std::slice::from_raw_parts(std::ptr::with_exposed_provenance::<u8>(data), len) };
    i64::from(u8::try_from(code).map_or(code == EMPTY, |byte| memchr::memchr(byte, text).is_some()))
}

extern "C" fn h_list_get(ctx: *mut Ctx, list: i64, at: i64, ty: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    let Some(items) = list_at(list).and_then(|l| l.try_borrow().ok()) else { return ctx.set_error(changed()) };
    match position(at, items.len()).and_then(|i| items.get(i)) {
        Some(item) if Ty::of(item) == untag(ty) => to_bits(item).0,
        Some(_) => ctx.set_error(Ex::Unsupported("native list element type changed".into())),
        None => ctx.set_error(Interp::exc(ExcKind::IndexError, "list index out of range")),
    }
}

extern "C" fn h_list_set(ctx: *mut Ctx, list: i64, at: i64, ty: i64, bits: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    let Some(mut items) = list_at(list).and_then(|l| l.try_borrow_mut().ok()) else {
        return ctx.set_error(changed());
    };
    let len = items.len();
    let Some(item) = position(at, len).and_then(|i| items.get_mut(i)) else {
        return ctx.set_error(Interp::exc(ExcKind::IndexError, "list assignment index out of range"));
    };
    // Overwrite numbers in place: replacing them would run the general drop.
    match (item, untag(ty)) {
        (Value::Int(old), Some(Ty::Int)) => *old = bits,
        (Value::Bool(old), Some(Ty::Bool)) => *old = bits != 0,
        (Value::Float(old), Some(Ty::Float)) => *old = f64::from_bits(bits.cast_unsigned()),
        // A function can only undo the change of a number to another of its type.
        (_, Some(Ty::Maybe)) => return ctx.set_error(Ex::Unsupported("native list element type changed".into())),
        (item, _) => *item = value(ty, bits),
    }
    0
}

/// Reads each named sequence of the region from its variable and holds it, then writes every
/// slot's (cell, data, length) after them in `vars`. Compiled code reads and writes
/// elements through `data` until the next callout, the only place a list can be resized or
/// rebound; then it calls this again. A cell of 0 means the slot holds no fitting sequence.
extern "C" fn h_seqs(ctx: *mut Ctx, vars: *mut i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    // SAFETY: loop regions always carry their frame and region.
    let (frame, region) = unsafe { (&*ctx.frame, &*ctx.region) };
    for ((key, seq), held) in region.seqs.iter().zip(&mut ctx.held) {
        let current = read(&interp.globals, frame, *key);
        let same = match (current, &*held) {
            (Value::List(a), Value::List(b)) => Rc::ptr_eq(a, b),
            (Value::Str(a), Value::Str(b)) => Text::ptr_eq(a, b),
            (Value::Dict(a), Value::Dict(b)) => Rc::ptr_eq(a, b),
            (Value::Set(a), Value::Set(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        if !same {
            let fits = match (current, seq) {
                (Value::List(_), Seq::List(_) | Seq::Rows(_) | Seq::Items)
                | (Value::Dict(_), Seq::Dict(..) | Seq::Table(_))
                | (Value::Set(_), Seq::Set) => true,
                (Value::Str(s), Seq::Str) => s.is_ascii(),
                _ => false,
            };
            *held = if fits { current.clone() } else { Value::None };
        }
    }
    let base = region.vars.len().saturating_mul(2);
    // SAFETY: `vars` holds the variable pairs, then three words per slot.
    let out = unsafe { std::slice::from_raw_parts_mut(vars.add(base), region.slots.saturating_mul(3)) };
    let (out, _) = out.as_chunks_mut::<3>();
    ctx.seen.resize(ctx.held.len(), None);
    for (i, ((held, slot), seen)) in ctx.held.iter().zip(out).zip(&mut ctx.seen).enumerate() {
        // Those go by what is held.
        let keyed = region.seqs.get(i).is_some_and(|(_, seq)| matches!(seq, Seq::Table(_) | Seq::Set));
        let [cell, data, len] = match held {
            Value::Dict(_) | Value::Set(_) if keyed => [1, 0, 0],
            Value::List(items) => items
                .try_borrow_mut()
                .map_or([0; 3], |mut list| [expose(&**items), list.as_mut_ptr().expose_provenance(), list.len()]),
            Value::Str(s) => [s.as_ptr().expose_provenance(), s.as_ptr().expose_provenance(), s.len()],
            Value::Tuple(items) => {
                [items.as_ptr().expose_provenance(), items.as_ptr().expose_provenance(), items.len()]
            }
            Value::Dict(dict) => dict.try_borrow().map_or([0; 3], |entries| {
                let now = entries.map.seen();
                let before = *seen.get_or_insert(now);
                // A named dict is not gone over in its own slot while anything changes.
                let moved = i >= region.seqs.len() && now.removed_since(before);
                ctx.reordered |= moved && now.len == before.len;
                let Some(all) = entries.map.dense().filter(|_| !moved) else { return [0; 3] };
                [expose(&**dict), std::ptr::from_ref(all).cast::<u8>().expose_provenance(), all.len()]
            }),
            _ => [0; 3],
        };
        *slot = [cell, data, len].map(|word| i64::try_from(word).unwrap_or(0));
    }
    0
}

/// Gives a variable that the region indexes the value at `at`, which a list or tuple has there, and
/// leaves its (cell, data, length) in the fields. What is no list gets a cell of 0.
extern "C" fn h_pick(ctx: *mut Ctx, at: i64, to: i64, slot: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let value = kept(at).clone();
    let list = if matches!(value, Value::List(_)) { value.clone() } else { Value::None };
    let words = match &list {
        Value::List(items) => items
            .try_borrow_mut()
            .map_or([0; 3], |mut list| [expose(&**items), list.as_mut_ptr().expose_provenance(), list.len()]),
        _ => [0; 3],
    };
    for (word, field) in words.into_iter().zip(ctx.fields.as_flattened_mut()) {
        *field = i64::try_from(word).unwrap_or(0);
    }
    if let Some(held) = usize::try_from(slot).ok().and_then(|slot| ctx.held.get_mut(slot)) {
        *held = list;
    }
    // SAFETY: loop regions always carry their frame.
    let frame = unsafe { &mut *ctx.frame };
    write(interp, frame, (to & 1 != 0, u32::try_from(to >> 1).unwrap_or(u32::MAX)), value);
    0
}

/// Holds the string, list or dict that sequence `seq` currently refers to in `slot`, for a nested loop over it.
/// Compiled code refreshes the slots afterwards.
extern "C" fn h_hold(ctx: *mut Ctx, slot: i64, seq: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    let (Ok(slot), Ok(seq)) = (usize::try_from(slot), usize::try_from(seq)) else { return ctx.set_error(changed()) };
    let list = match ctx.held.get(seq) {
        Some(list @ (Value::List(_) | Value::Dict(_) | Value::Str(_))) => list.clone(),
        _ => Value::None,
    };
    let Some(held) = ctx.held.get_mut(slot) else { return ctx.set_error(changed()) };
    if let Some(seen) = ctx.seen.get_mut(slot) {
        *seen = None;
    }
    *held = list;
    0
}
