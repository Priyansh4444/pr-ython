//! Type inference for native regions. A region is a hot loop or a function called with
//! numeric arguments. Every name it uses natively must hold one of `int`, `float` or `bool`
//! for the whole region; statements that cannot run natively call back into the interpreter.

use super::super::ast::{
    Arg, BinOp, CmpOp, Comp, CompFor, CompKind, Expr, FuncDef, Module, Name, Stmt, StmtKind, UnaryOp, Var,
};
use super::super::interp::{Interp, Iter, Sources};
use super::super::objects::ViewKind;
use super::super::value::{Function, Map, Value};
use cranelift_module::FuncId;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    Int,
    Float,
    Bool,
}

impl Ty {
    pub const fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Int(_) => Some(Self::Int),
            Value::Float(_) => Some(Self::Float),
            Value::Bool(_) => Some(Self::Bool),
            _ => None,
        }
    }

    pub const fn int_like(self) -> bool {
        matches!(self, Self::Int | Self::Bool)
    }
}

/// A variable: whether it is a module global, and its slot.
pub type Key = (bool, u32);

/// What an item is to a region: a number it computes with, or any value, which it only hands on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Elem {
    Num(Ty),
    Any,
}

impl Elem {
    fn of(value: &Value) -> Self {
        Ty::of(value).map_or(Self::Any, Self::Num)
    }
}

/// What the target of a loop is bound to: one thing, or the parts of a tuple it unpacks.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Item<T> {
    One(T),
    Many(Vec<Self>),
}

/// Pairs each name in `target` with its part of `item`, in the order they are bound.
pub fn targets<'t, T>(target: &'t Expr, item: Item<T>, bind: &mut dyn FnMut(&'t Name, T) -> Res<()>) -> Res<()> {
    match (target, item) {
        (Expr::Name(name), Item::One(item)) => bind(name, item),
        (Expr::Tuple(names) | Expr::List(names), Item::Many(items)) if names.len() == items.len() => {
            names.iter().zip(items).try_for_each(|(name, item)| targets(name, item, bind))
        }
        _ => Err(Reject),
    }
}

/// A sequence the region indexes or iterates over natively. Its value stays in the interpreter's
/// slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Seq {
    /// A list whose elements all had this type when the region was compiled.
    List(Ty),
    /// An ASCII string, indexed by byte.
    Str,
    /// A dict with such keys and values, for loops over it.
    Dict(Elem, Elem),
}

impl Seq {
    /// Whether `value` still fits: element types are checked again on every access.
    pub fn fits(self, value: &Value) -> bool {
        match (value, self) {
            (Value::List(items), Self::List(ty)) => list_fits(items, ty),
            (Value::Str(s), Self::Str) => s.is_ascii(),
            (Value::Dict(_), Self::Dict(..)) => Self::of(value) == Some(self),
            _ => false,
        }
    }

    fn of(value: &Value) -> Option<Self> {
        match value {
            Value::List(items) => {
                let items = items.try_borrow().ok()?;
                // A sample: every native access checks its element's type again.
                let ty = Ty::of(items.first()?)?;
                let tail = items.len().saturating_sub(SAMPLE).max(SAMPLE.min(items.len()));
                let sample = items.iter().take(SAMPLE).chain(items.get(tail..).unwrap_or_default());
                sample.into_iter().all(|v| Ty::of(v) == Some(ty)).then_some(Self::List(ty))
            }
            Value::Str(s) if s.is_ascii() => Some(Self::Str),
            Value::Dict(dict) => {
                let ends = |map: &Map| {
                    let entries = map.dense()?;
                    let [first, last] = [entries.first()?.live()?, entries.last()?.live()?];
                    Some([first, last].map(|(k, v)| (Elem::of(&k.0), Elem::of(v))))
                };
                let [first, last] = ends(&dict.try_borrow().ok()?.map)?;
                (first == last).then_some(Self::Dict(first.0, first.1))
            }
            _ => None,
        }
    }
}

/// Whether a list's first and last elements have type `ty` (or it is empty).
fn list_fits(items: &RefCell<Vec<Value>>, ty: Ty) -> bool {
    items
        .try_borrow()
        .is_ok_and(|items| [items.first(), items.last()].into_iter().flatten().all(|v| Ty::of(v) == Some(ty)))
}

/// What a region's root goes over, as far as its compiled code depends on it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Shape {
    /// Nothing: the root is a `while` loop.
    #[default]
    While,
    /// A range, with its step when that is compiled in.
    Range(Option<i64>),
    /// The items of a list or tuple.
    Items(Item<Elem>),
    /// The entries of a dict.
    Dict(ViewKind, Item<Elem>),
    Enumerate(Box<Self>),
    /// Iterators side by side, and whether they must be equally long.
    Zip(Vec<Self>, bool),
}

impl Shape {
    /// What `iter` will yield, if every part of `target` gets one kind of thing and nobody else
    /// can advance the iterators inside. A range keeps its step if `steps`. Only the first and the
    /// last item are looked at: compiled code checks each one it comes to.
    pub fn of(iter: &Iter, target: &Expr, steps: bool) -> Option<Self> {
        match iter {
            Iter::Range(_, _, step) => matches!(target, Expr::Name(_)).then(|| Self::Range(steps.then_some(*step))),
            Iter::List(items, at) => {
                let items = items.try_borrow().ok()?;
                item_of(target, (items.get(*at)?, items.last()?)).map(Self::Items)
            }
            Iter::Tuple(items, at) => item_of(target, (items.get(*at)?, items.last()?)).map(Self::Items),
            Iter::Dict(dict, at, seen, kind) => {
                let dict = dict.try_borrow().ok()?;
                let (first, last) = (dict.map.get_index(*at)?, dict.map.last()?);
                let keys = |target| item_of(target, (&first.0.0, &last.0.0));
                let values = |target| item_of(target, (first.1, last.1));
                let item = match kind {
                    _ if dict.map.seen() != *seen || dict.map.dense().is_none() => return None,
                    ViewKind::Keys => keys(target)?,
                    ViewKind::Values => values(target)?,
                    ViewKind::Items => {
                        let [key, value] = parts(target)? else { return None };
                        Item::Many(vec![keys(key)?, values(value)?])
                    }
                };
                Some(Self::Dict(*kind, item))
            }
            Iter::Enumerate(inner, _) => {
                let [Expr::Name(_), item] = parts(target)? else { return None };
                Self::inner(inner, item, steps).map(|inner| Self::Enumerate(Box::new(inner)))
            }
            Iter::Zip(iters, sources) => {
                let targets = parts(target).filter(|targets| targets.len() == iters.len() && !targets.is_empty())?;
                let inner = iters.iter().zip(targets).map(|(iter, target)| Self::inner(iter, target, steps));
                inner.collect::<Option<_>>().map(|inner| Self::Zip(inner, matches!(sources, Sources::Strict)))
            }
            _ => None,
        }
    }

    fn inner(iter: &Value, target: &Expr, steps: bool) -> Option<Self> {
        let Value::Iter(iter) = iter else { return None };
        if Rc::strong_count(iter) != 1 {
            return None;
        }
        Self::of(&*iter.try_borrow().ok()?, target, steps)
    }

    /// Whether code compiled for `self` also runs `other`, which knows its steps.
    pub fn covers(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Range(None), Self::Range(_)) => true,
            (Self::Enumerate(a), Self::Enumerate(b)) => a.covers(b),
            (Self::Zip(a, strict), Self::Zip(b, other)) => {
                strict == other && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.covers(b))
            }
            _ => self == other,
        }
    }

    pub fn item(&self) -> Option<Item<Elem>> {
        Some(match self {
            Self::While => return None,
            Self::Range(_) => Item::One(Elem::Num(Ty::Int)),
            Self::Items(item) | Self::Dict(_, item) => item.clone(),
            Self::Enumerate(inner) => Item::Many(vec![Item::One(Elem::Num(Ty::Int)), inner.item()?]),
            Self::Zip(inner, _) => Item::Many(inner.iter().map(Self::item).collect::<Option<_>>()?),
        })
    }

    /// The sequence slots it takes: one for each list, tuple or dict.
    pub fn slots(&self) -> usize {
        match self {
            Self::While | Self::Range(_) => 0,
            Self::Items(_) | Self::Dict(..) => 1,
            Self::Enumerate(inner) => inner.slots(),
            Self::Zip(inner, _) => inner.iter().map(Self::slots).sum(),
        }
    }
}

/// The targets a tuple is unpacked into.
const fn parts(target: &Expr) -> Option<&[Expr]> {
    match target {
        Expr::Tuple(targets) | Expr::List(targets) => Some(targets.as_slice()),
        _ => None,
    }
}

/// What binding either of two values to `target` gives each name, if it is the same.
fn item_of(target: &Expr, (first, last): (&Value, &Value)) -> Option<Item<Elem>> {
    match (target, first, last) {
        (Expr::Name(_), ..) => {
            let elem = Elem::of(first);
            (elem == Elem::of(last)).then_some(Item::One(elem))
        }
        (Expr::Tuple(targets) | Expr::List(targets), Value::Tuple(a), Value::Tuple(b))
            if targets.len() == a.len() && a.len() == b.len() =>
        {
            let items = targets.iter().zip(a.iter().zip(b.iter())).map(|(target, ends)| item_of(target, ends));
            items.collect::<Option<_>>().map(Item::Many)
        }
        _ => None,
    }
}

/// What a region runs.
#[derive(Clone, Copy)]
pub enum Body<'a> {
    Loop(&'a Stmt),
    /// A list, set or dict comprehension, or with a builtin the reduction of a generator
    /// expression. It sees the variables it captures as its frame's slots.
    Comp(&'a Comp, Option<Builtin>),
}

/// The most parts of a tuple that a comprehension makes natively.
pub const FIELDS: usize = 8;

/// Elements checked at each end of a list when its element type is first inferred.
const SAMPLE: usize = 32;

/// The variable a sequence name refers to: locals of the frame, or module globals.
pub const fn seq_key(var: Var) -> Option<Key> {
    match var {
        Var::Local(slot) => Some((false, slot)),
        Var::Global(slot) => Some((true, slot)),
        _ => None,
    }
}

#[derive(Debug)]
pub struct Reject;
pub type Res<T> = Result<T, Reject>;

/// A global binding that compiled code relies on.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Guard {
    Func(u32, usize),
    Undef(u32),
    Module(u32, &'static str),
}

impl Guard {
    pub fn holds(&self, globals: &[Value]) -> bool {
        let (slot, ok): (u32, fn(&Value, &Self) -> bool) = match self {
            Self::Func(slot, _) => {
                (*slot, |v, g| matches!((v, g), (Value::Func(f), Self::Func(_, a)) if addr(&*f.def) == *a))
            }
            Self::Undef(slot) => (*slot, |v, _| matches!(v, Value::Undef)),
            Self::Module(slot, _) => (*slot, |v, g| matches!((v, g), (Value::Module(m), Self::Module(_, n)) if m == n)),
        };
        globals.get(index(slot)).is_some_and(|value| ok(value, self))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Builtin {
    Abs,
    Min,
    Max,
    Int,
    Float,
    Range,
    Len,
    Sum,
    Any,
    All,
    Enumerate,
    Zip,
}

impl Builtin {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "abs" => Self::Abs,
            "min" => Self::Min,
            "max" => Self::Max,
            "int" => Self::Int,
            "float" => Self::Float,
            "range" => Self::Range,
            "len" => Self::Len,
            "sum" => Self::Sum,
            "any" => Self::Any,
            "all" => Self::All,
            "enumerate" => Self::Enumerate,
            "zip" => Self::Zip,
            _ => return None,
        })
    }

    /// The builtin called `name` if it reduces an iterable to one of its items or a number.
    pub fn reducer(name: &str) -> Option<Self> {
        Self::named(name).filter(|b| matches!(b, Self::Min | Self::Max | Self::Sum | Self::Any | Self::All))
    }
}

pub enum Callee {
    Func(Rc<FuncDef>),
    Builtin(Builtin),
    /// A `math` function of one numeric argument with a known result type.
    Math(Value, Ty, &'static str),
}

/// Interpreter state the compiler reads.
pub struct World<'a> {
    pub interp: &'a Interp,
    /// Globals bound exactly once, by a top-level statement.
    pub consts: &'a [bool],
    pub slots: &'a [Value],
}

impl World<'_> {
    pub fn global(&self, slot: u32) -> Option<&Value> {
        self.interp.globals.get(index(slot))
    }

    fn value(&self, key: Key) -> Option<&Value> {
        if key.0 { self.global(key.1) } else { self.slots.get(index(key.1)) }
    }

    /// Whether `f` is the builtin `len`.
    pub fn is_len(&self, f: &Expr) -> bool {
        matches!(self.callee(f), Ok((Callee::Builtin(Builtin::Len), _)))
    }

    /// A read-only global with a numeric value, embedded as a constant.
    /// A global tuple bound once whose items all have one numeric type: never empty.
    pub fn const_tuple(&self, name: &Name) -> Option<(&Rc<[Value]>, Ty)> {
        let Var::Global(slot) = name.var.get() else { return None };
        self.consts.get(index(slot)).filter(|c| **c)?;
        let Some(Value::Tuple(items)) = self.global(slot) else { return None };
        let ty = Ty::of(items.first()?)?;
        items.iter().all(|v| Ty::of(v) == Some(ty)).then_some((items, ty))
    }

    pub fn constant(&self, slot: u32) -> Option<&Value> {
        self.consts.get(index(slot)).filter(|c| **c)?;
        self.global(slot).filter(|v| Ty::of(v).is_some())
    }

    pub fn callee(&self, f: &Expr) -> Res<(Callee, Guard)> {
        match f {
            Expr::Name(name) => {
                let Var::Global(slot) = name.var.get() else { return Err(Reject) };
                match self.global(slot) {
                    Some(Value::Func(func)) if eligible(func) => {
                        Ok((Callee::Func(func.def.clone()), Guard::Func(slot, addr(&*func.def))))
                    }
                    Some(Value::Undef) => {
                        let builtin = Builtin::named(&name.id).ok_or(Reject)?;
                        Ok((Callee::Builtin(builtin), Guard::Undef(slot)))
                    }
                    _ => Err(Reject),
                }
            }
            Expr::Attr(module, attr) => {
                let Expr::Name(name) = &**module else { return Err(Reject) };
                let Var::Global(slot) = name.var.get() else { return Err(Reject) };
                if !matches!(self.global(slot), Some(Value::Module("math"))) {
                    return Err(Reject);
                }
                let (name, ret) = match &*attr.id {
                    "sqrt" => ("sqrt", Ty::Float),
                    "fabs" => ("fabs", Ty::Float),
                    "floor" => ("floor", Ty::Int),
                    "ceil" => ("ceil", Ty::Int),
                    "trunc" => ("trunc", Ty::Int),
                    "sin" | "cos" | "tan" | "atan" | "exp" | "log" | "log2" | "log10" => ("", Ty::Float),
                    "isqrt" => ("", Ty::Int),
                    _ => return Err(Reject),
                };
                let value = super::super::modules::module_attr(self.interp, "math", &attr.id).map_err(|_| Reject)?;
                Ok((Callee::Math(value, ret, name), Guard::Module(slot, "math")))
            }
            _ => Err(Reject),
        }
    }
}

pub fn eligible(func: &Function) -> bool {
    let def = &func.def;
    func.closure.cells().is_empty()
        && func.owner.borrow().is_none()
        && def.vararg.is_none()
        && def.kwarg.is_none()
        && def.positional == def.params.len()
}

/// The parameters a positional call with `given` arguments leaves to their defaults. Only
/// numeric literals qualify: every function object made from `def` then has the same values,
/// so the guard on `def` covers them.
pub fn literal_defaults(def: &FuncDef, given: usize) -> Res<&[super::super::ast::Param]> {
    let rest = def.params.get(given..).ok_or(Reject)?;
    let literal = |e: &Expr| matches!(e, Expr::Const(Value::Int(_) | Value::Float(_) | Value::Bool(_)));
    let numeric = |p: &super::super::ast::Param| match &p.default {
        Some(Expr::Unary(UnaryOp::Neg, inner)) => literal(inner),
        Some(e) => literal(e),
        None => false,
    };
    if rest.iter().all(numeric) { Ok(rest) } else { Err(Reject) }
}

pub fn addr<T>(value: &T) -> usize {
    std::ptr::from_ref(value).addr()
}

pub fn index(slot: u32) -> usize {
    usize::try_from(slot).unwrap_or(usize::MAX)
}

pub fn bin_ty(op: BinOp, a: Ty, b: Ty, rhs: &Expr) -> Res<Ty> {
    use BinOp::{Add, BitAnd, BitOr, BitXor, Div, FloorDiv, MatMul, Mod, Mul, Pow, Sub};
    if a.int_like() && b.int_like() {
        return match op {
            BitAnd | BitOr | BitXor if a == Ty::Bool && b == Ty::Bool => Ok(Ty::Bool),
            Div => Ok(Ty::Float),
            Pow if matches!(rhs, Expr::Const(Value::Int(n)) if *n >= 0) => Ok(Ty::Int),
            Pow | MatMul => Err(Reject),
            _ => Ok(Ty::Int),
        };
    }
    match op {
        Add | Sub | Mul | Div | FloorDiv | Mod | Pow => Ok(Ty::Float),
        _ => Err(Reject),
    }
}

pub const fn unary_ty(op: UnaryOp, operand: Ty) -> Res<Ty> {
    match (op, operand) {
        (UnaryOp::Not, _) => Ok(Ty::Bool),
        (UnaryOp::Invert, Ty::Float) => Err(Reject),
        (_, Ty::Float) => Ok(Ty::Float),
        _ => Ok(Ty::Int),
    }
}

pub fn call_ty(callee: &Callee, args: &[Ty]) -> Res<Option<Ty>> {
    let one = || match args {
        [t] => Ok(*t),
        _ => Err(Reject),
    };
    Ok(Some(match callee {
        Callee::Builtin(Builtin::Abs) => {
            if one()?.int_like() {
                Ty::Int
            } else {
                Ty::Float
            }
        }
        Callee::Builtin(Builtin::Min | Builtin::Max) => match args {
            [first, rest @ ..] if !rest.is_empty() && *first != Ty::Bool && rest.iter().all(|t| t == first) => *first,
            _ => return Err(Reject),
        },
        Callee::Builtin(Builtin::Int) => one().map(|_| Ty::Int)?,
        Callee::Builtin(Builtin::Float) => one().map(|_| Ty::Float)?,
        Callee::Math(_, ret, _) => one().map(|_| *ret)?,
        Callee::Builtin(
            Builtin::Range
            | Builtin::Len
            | Builtin::Sum
            | Builtin::Any
            | Builtin::All
            | Builtin::Enumerate
            | Builtin::Zip,
        )
        | Callee::Func(_) => return Err(Reject),
    }))
}

/// The only `for` of a comprehension that runs as a native loop.
pub const fn single_for(comp: &Comp) -> Res<&CompFor> {
    if let [clause] = comp.fors.as_slice() { Ok(clause) } else { Err(Reject) }
}

/// A generator expression a reduction inside a region runs as a native loop: it is on one line,
/// which is the one its errors report.
pub fn reducible(comp: &Comp) -> Res<&CompFor> {
    if comp.kind == CompKind::Gen && comp.lines.0 == comp.lines.1 { single_for(comp) } else { Err(Reject) }
}

/// The loop variables of a comprehension, by their slots in its own scope.
pub fn comp_items<T>(target: &Expr, item: Item<T>) -> Res<Vec<(u32, T)>> {
    let mut items = Vec::new();
    targets(target, item, &mut |name, item| {
        let Var::Local(slot) = name.var.get() else { return Err(Reject) };
        items.push((slot, item));
        Ok(())
    })?;
    Ok(items)
}

/// What each item of a comprehension's result is made of: a tuple's parts, a key and its value,
/// or one thing, which may be a loop variable that is no number.
pub fn fields(comp: &Comp) -> Res<Vec<&Expr>> {
    match (comp.kind, &comp.elt, &comp.value) {
        (CompKind::List, Expr::Tuple(parts), None) if (1..=FIELDS).contains(&parts.len()) => Ok(parts.iter().collect()),
        (CompKind::List | CompKind::Set, elt, None) => Ok(vec![elt]),
        (CompKind::Dict, key, Some(value)) => Ok(vec![key, value]),
        _ => Err(Reject),
    }
}

/// The comprehensions native code is inside, outermost first: each one's loop variables and what
/// is known of them, and the enclosing variables it captures.
pub type Levels<T> = Vec<(Vec<(u32, T)>, Rc<[Var]>)>;

/// What a name means where the comprehensions `levels` nest.
pub enum Binding<T> {
    /// A loop variable of one of them.
    Item(T),
    /// A variable of the region. One that a comprehension captures is read directly: the
    /// comprehension runs to completion where it stands, and every other construct that
    /// captures stops native code.
    Outer(Var),
}

pub fn binding<T: Copy>(levels: &Levels<T>, mut var: Var) -> Res<Binding<T>> {
    for (items, captures) in levels.iter().rev() {
        var = match var {
            Var::Local(local) => {
                let item = items.iter().rev().find(|(slot, _)| *slot == local);
                return item.map(|(_, item)| Binding::Item(*item)).ok_or(Reject);
            }
            Var::Free(i) => *captures.get(index(i)).ok_or(Reject)?,
            Var::Global(_) => var,
            Var::Unresolved => return Err(Reject),
        };
    }
    Ok(Binding::Outer(var))
}

/// How a comprehension that is a region of its own sees what it captures: as the region's slots.
pub fn own_captures(comp: &Comp) -> Rc<[Var]> {
    (0u32..).zip(comp.scope.captures.borrow().iter()).map(|(i, _)| Var::Local(i)).collect()
}

/// The result type of `which` over items of type `elt`. A float `sum` of nothing is the int
/// 0, so float sums need items that are certainly there.
pub fn reduce_ty(which: Builtin, elt: Ty, nonempty: bool) -> Res<Ty> {
    match which {
        Builtin::Sum if elt.int_like() => Ok(Ty::Int),
        Builtin::Sum if nonempty => Ok(Ty::Float),
        Builtin::Any | Builtin::All => Ok(Ty::Bool),
        Builtin::Min | Builtin::Max if elt != Ty::Bool => Ok(elt),
        _ => Err(Reject),
    }
}

pub const fn native_compare(op: CmpOp) -> bool {
    matches!(op, CmpOp::Eq | CmpOp::Ne | CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge)
}

/// The variables of one region, with their types.
#[derive(Default, Clone)]
pub struct Scope {
    pub types: HashMap<Key, Ty>,
    /// Loop regions: each variable's type on entry (`None` when unbound).
    pub entry: HashMap<Key, Option<Ty>>,
    pub module_level: bool,
    pub is_loop: bool,
    pub ret: Option<Ty>,
    /// Loop and `if` tests evaluated by the interpreter.
    pub tests: HashSet<usize>,
    /// Sequences indexed natively (loop regions only).
    pub seqs: HashMap<Key, Seq>,
    /// Statements that store into sequences or rebind them, run by the interpreter.
    pub callouts: HashSet<usize>,
    /// What the root goes over.
    pub shape: Shape,
    /// The names of sequences that nested `for` loops go over. Each loop holds its own in a slot.
    pub loops: Vec<usize>,
    /// Loop variables with values that are no numbers, which only the interpreter reads.
    pub kept: HashSet<Key>,
    /// Whether the helper that makes a comprehension's result takes its items one at a time.
    pub emits: bool,
    /// Set while emitting: native code may have to give up where the interpreter cannot go on.
    pub stuck: Cell<bool>,
    /// Generator expressions reduced natively: their item type, and whether they are never empty.
    pub reductions: HashMap<usize, (Ty, bool)>,
}

/// A function compiled for one argument signature.
pub struct Plan {
    pub def: Rc<FuncDef>,
    pub sig: Vec<Ty>,
    pub scope: Scope,
    /// Already compiled by an earlier session.
    pub existing: Option<FuncId>,
}

pub struct Known {
    pub id: FuncId,
    pub ret: Ty,
    pub guards: Vec<Guard>,
}

pub type KnownMap = HashMap<(usize, Vec<Ty>), Known>;

#[derive(Default)]
pub struct Session {
    pub plans: Vec<Plan>,
    pub index: HashMap<(usize, Vec<Ty>), usize>,
    pub guards: HashSet<Guard>,
}

impl Session {
    pub fn plan(&mut self, def: &Rc<FuncDef>, sig: Vec<Ty>, known: &KnownMap) -> usize {
        let key = (addr(&**def), sig);
        if let Some(&i) = self.index.get(&key) {
            return i;
        }
        let mut scope = Scope::default();
        let existing = known.get(&key).map(|k| {
            self.guards.extend(k.guards.iter().cloned());
            scope.ret = Some(k.ret);
            k.id
        });
        for (i, ty) in (0u32..).zip(&key.1) {
            scope.types.insert((false, i), *ty);
        }
        let i = self.plans.len();
        self.plans.push(Plan { def: def.clone(), sig: key.1.clone(), scope, existing });
        self.index.insert(key, i);
        i
    }

    fn truncate(&mut self, len: usize) {
        for plan in self.plans.drain(len..) {
            self.index.remove(&(addr(&*plan.def), plan.sig));
        }
    }

    /// Infers every plan (and the loop root, if any) to a fixed point, then verifies.
    pub fn solve(&mut self, w: &World, mut root: Option<(Body, &mut Scope)>, known: &KnownMap) -> Res<()> {
        for strict in [false, true] {
            for _ in 0..32 {
                let mut changed = false;
                if let Some((body, scope)) = root.as_mut() {
                    changed |= Typer::run(self, w, scope, known, strict, |t| t.root(*body))?;
                }
                let mut i = 0;
                while let Some(plan) = self.plans.get_mut(i) {
                    if plan.existing.is_none() {
                        let mut scope = plan.scope.clone();
                        let def = plan.def.clone();
                        let result = Typer::run(self, w, &mut scope, known, strict, |t| t.function(&def));
                        if let Some(plan) = self.plans.get_mut(i) {
                            plan.scope = scope;
                        }
                        changed |= result?;
                    }
                    i = i.saturating_add(1);
                }
                if !changed || strict {
                    break;
                }
            }
        }
        Ok(())
    }
}

struct Typer<'a, 'w> {
    session: &'a mut Session,
    w: &'a World<'w>,
    scope: &'a mut Scope,
    known: &'a KnownMap,
    strict: bool,
    changed: bool,
    levels: Levels<Elem>,
}

impl Typer<'_, '_> {
    /// Runs `pass` until the region's own types stop changing; reports whether anything changed.
    fn run(
        session: &mut Session,
        w: &World,
        scope: &mut Scope,
        known: &KnownMap,
        strict: bool,
        mut pass: impl FnMut(&mut Typer) -> Res<()>,
    ) -> Res<bool> {
        let mut t = Typer { session, w, scope, known, strict, changed: false, levels: Vec::new() };
        let mut any = false;
        loop {
            t.changed = false;
            pass(&mut t)?;
            any |= t.changed;
            if !t.changed || strict {
                return Ok(any);
            }
        }
    }

    fn root(&mut self, body: Body) -> Res<()> {
        let item = self.scope.shape.item();
        let stmt = match body {
            Body::Loop(stmt) => stmt,
            Body::Comp(comp, which) => {
                let clause = single_for(comp)?;
                let level = (comp_items(&clause.target, item.ok_or(Reject)?)?, own_captures(comp));
                let Some(which) = which else { return self.level(clause, level, |t| t.fields(comp)) };
                let Some(elt) = self.level(clause, level, |t| t.expr(&comp.elt))? else { return Ok(()) };
                self.scope.reductions.insert(addr(comp), (elt, true));
                return reduce_ty(which, elt, true).map(drop);
            }
        };
        match &stmt.kind {
            StmtKind::For(target, _, body, orelse) => {
                self.bind(target, item.ok_or(Reject)?)?;
                self.block(body)?;
                self.block(orelse)
            }
            StmtKind::While(cond, body, orelse) => {
                self.test(cond)?;
                self.block(body)?;
                self.block(orelse)
            }
            _ => Err(Reject),
        }
    }

    fn function(&mut self, def: &FuncDef) -> Res<()> {
        self.block(&def.body)?;
        if self.strict && (self.scope.ret.is_none() || !returns(&def.body)) {
            return Err(Reject);
        }
        Ok(())
    }

    fn block(&mut self, body: &[Stmt]) -> Res<()> {
        body.iter().try_for_each(|s| self.stmt(s))
    }

    fn stmt(&mut self, s: &Stmt) -> Res<()> {
        match &s.kind {
            StmtKind::Assign(targets, value) => self.assign(s, targets, value),
            StmtKind::AugAssign(Expr::Name(name), op, value) => {
                let ty = match (self.load(name)?, self.expr(value)?) {
                    (Some(a), Some(b)) => Some(bin_ty(*op, a, b, value)?),
                    _ => None,
                };
                self.store(name, ty)
            }
            StmtKind::AugAssign(Expr::Sub(seq, at), op, value) => self.tentative(s, |t| {
                let elem = t.list(seq)?;
                let ty = t.expr(value)?.map(|ty| bin_ty(*op, elem, ty, value)).transpose()?;
                t.element(seq, at, ty)
            }),
            StmtKind::AnnAssign(Expr::Name(name), Some(value), _) => {
                let ty = self.expr(value)?;
                self.store(name, ty)
            }
            StmtKind::If(cond, body, orelse) | StmtKind::While(cond, body, orelse) => {
                self.test(cond)?;
                self.block(body)?;
                self.block(orelse)
            }
            StmtKind::For(target, iter, body, orelse) => {
                let (item, _) = self.source(iter, true)?;
                self.bind(target, item)?;
                self.block(body)?;
                self.block(orelse)
            }
            StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Pass
            | StmtKind::AnnAssign(_, None, _)
            | StmtKind::Expr(Expr::Const(_)) => Ok(()),
            StmtKind::Return(Some(value)) if !self.scope.module_level => self.returned(value),
            StmtKind::Expr(_) | StmtKind::AugAssign(..) => self.callout(s),
            _ => Err(Reject),
        }
    }

    /// The branches of a returned conditional count as returns of their own: in a recursive
    /// function one of them is what gives the other its type.
    fn returned(&mut self, value: &Expr) -> Res<()> {
        if let Expr::IfExp(cond, then, other) = value {
            self.expr(cond)?;
            self.returned(then)?;
            return self.returned(other);
        }
        let ty = self.expr(value)?;
        match (ty, self.scope.ret) {
            (Some(t), Some(r)) if t != r => Err(Reject),
            (Some(t), None) => {
                self.scope.ret = Some(t);
                self.changed = true;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn assign(&mut self, s: &Stmt, targets: &[Expr], value: &Expr) -> Res<()> {
        if let ([Expr::Tuple(names)], Expr::Tuple(values)) = (targets, value)
            && names.len() == values.len()
        {
            let tys = values.iter().map(|v| self.expr(v)).collect::<Res<Vec<_>>>()?;
            for (name, ty) in names.iter().zip(tys) {
                let Expr::Name(name) = name else { return Err(Reject) };
                self.store(name, ty)?;
            }
            return Ok(());
        }
        let names = || targets.iter().filter_map(|t| if let Expr::Name(name) = t { Some(name) } else { None });
        if names().count() == targets.len()
            && (names().all(|name| self.keeps(name)) || matches!(value, Expr::Name(name) if self.keeps(name)))
        {
            names().try_for_each(|name| self.keep(name))?;
            if binds_expr(value) {
                return Err(Reject);
            }
            self.changed |= self.scope.callouts.insert(addr(s));
            return Ok(());
        }
        if self.rebinds_seqs(targets)? {
            if binds_expr(value) {
                return Err(Reject);
            }
            self.changed |= self.scope.callouts.insert(addr(s));
            return Ok(());
        }
        if targets.iter().any(|t| matches!(t, Expr::Sub(..))) {
            return self.tentative(s, |t| {
                let ty = t.expr(value)?;
                targets.iter().try_for_each(|target| match target {
                    Expr::Name(n) => t.store(n, ty),
                    Expr::Sub(seq, at) => t.element(seq, at, ty),
                    _ => Err(Reject),
                })
            });
        }
        if !targets.iter().all(|t| matches!(t, Expr::Name(_))) {
            return self.callout(s);
        }
        let ty = self.expr(value)?;
        targets.iter().try_for_each(|t| if let Expr::Name(n) = t { self.store(n, ty) } else { Err(Reject) })
    }

    fn callout(&self, s: &Stmt) -> Res<()> {
        if self.scope.is_loop && !binds(s) { Ok(()) } else { Err(Reject) }
    }

    /// Types a statement natively when possible, otherwise leaves it to the interpreter.
    fn tentative(&mut self, s: &Stmt, pass: impl FnOnce(&mut Self) -> Res<()>) -> Res<()> {
        let key = addr(s);
        if self.scope.callouts.contains(&key) {
            return Ok(());
        }
        let (plans, guards) = (self.session.plans.len(), self.session.guards.clone());
        match pass(self) {
            Ok(()) => Ok(()),
            Err(Reject) if self.scope.is_loop && !binds(s) => {
                self.session.truncate(plans);
                self.session.guards = guards;
                self.scope.callouts.insert(key);
                self.changed = true;
                Ok(())
            }
            Err(reject) => Err(reject),
        }
    }

    /// Whether an assignment only rebinds sequence variables (the interpreter runs it).
    /// Verification requires each of them to be indexed natively somewhere in the region.
    fn rebinds_seqs(&self, targets: &[Expr]) -> Res<bool> {
        let mut all = self.scope.is_loop;
        for target in targets {
            let key = match target {
                Expr::Name(n) => seq_key(n.var.get()),
                _ => None,
            };
            let seq = key.is_some_and(|key| {
                self.scope.seqs.contains_key(&key)
                    || (!self.scope.types.contains_key(&key) && self.w.value(key).and_then(Seq::of).is_some())
            });
            all &= seq;
            if seq && self.strict && !key.is_some_and(|key| self.scope.seqs.contains_key(&key)) {
                return Err(Reject);
            }
        }
        Ok(all)
    }

    /// The sequence `name` refers to, fixed by its value when the region is compiled.
    fn seq(&mut self, name: &Name) -> Res<Seq> {
        let Binding::Outer(var) = binding(&self.levels, name.var.get())? else { return Err(Reject) };
        let key = seq_key(var).ok_or(Reject)?;
        if let Some(seq) = self.scope.seqs.get(&key) {
            return Ok(*seq);
        }
        if !self.scope.is_loop
            || self.scope.types.contains_key(&key)
            || self.scope.entry.contains_key(&key)
            || self.scope.kept.contains(&key)
        {
            return Err(Reject);
        }
        let seq = self.w.value(key).and_then(Seq::of).ok_or(Reject)?;
        self.scope.seqs.insert(key, seq);
        self.changed = true;
        Ok(seq)
    }

    /// The element type of a list subscripted by `target`.
    fn list(&mut self, target: &Expr) -> Res<Ty> {
        match target {
            Expr::Name(n) => match self.seq(n)? {
                Seq::List(ty) => Ok(ty),
                Seq::Str | Seq::Dict(..) => Err(Reject),
            },
            _ => Err(Reject),
        }
    }

    /// `target[at] = <ty>`: the element type must stay the same.
    fn element(&mut self, target: &Expr, at: &Expr, ty: Option<Ty>) -> Res<()> {
        let elem = self.list(target)?;
        self.index(at)?;
        match ty {
            Some(ty) if ty != elem => Err(Reject),
            _ => self.known(ty).map(|_| ()),
        }
    }

    fn index(&mut self, at: &Expr) -> Res<()> {
        if self.expr(at)?.is_some_and(|t| !t.int_like()) { Err(Reject) } else { Ok(()) }
    }

    /// A comparison operand: `true` for a one-character string (an indexed ASCII string or
    /// a one-character constant), compared by code point.
    fn operand(&mut self, e: &Expr) -> Res<(bool, Option<Ty>)> {
        match e {
            Expr::Sub(target, at) if matches!(&**target, Expr::Name(n) if self.seq(n).is_ok_and(|s| s == Seq::Str)) => {
                self.index(at)?;
                Ok((true, Some(Ty::Int)))
            }
            Expr::Const(Value::Str(s)) if s.chars().count() == 1 => Ok((true, Some(Ty::Int))),
            _ => Ok((false, self.expr(e)?)),
        }
    }

    /// A loop or `if` test: native when possible, otherwise evaluated by the interpreter.
    fn test(&mut self, cond: &Expr) -> Res<()> {
        let key = addr(cond);
        if self.scope.tests.contains(&key) {
            return Ok(());
        }
        let (plans, guards) = (self.session.plans.len(), self.session.guards.clone());
        match self.expr(cond) {
            Ok(_) => Ok(()),
            Err(Reject) if self.scope.is_loop && !binds_expr(cond) => {
                self.session.truncate(plans);
                self.session.guards = guards;
                self.scope.tests.insert(key);
                self.changed = true;
                Ok(())
            }
            Err(reject) => Err(reject),
        }
    }

    fn guard(&mut self, f: &Expr) -> Res<Callee> {
        // A variable of the region can change without the guard noticing.
        if let Expr::Name(name) = if let Expr::Attr(module, _) = f { module } else { f }
            && self.key(name).is_some_and(|key| self.scope.types.contains_key(&key) || self.scope.kept.contains(&key))
        {
            return Err(Reject);
        }
        let (callee, guard) = self.w.callee(f)?;
        self.session.guards.insert(guard);
        Ok(callee)
    }

    const fn key(&self, name: &Name) -> Option<Key> {
        self.key_of(name.var.get())
    }

    const fn key_of(&self, var: Var) -> Option<Key> {
        match var {
            Var::Local(slot) => Some((false, slot)),
            Var::Global(slot) if self.scope.module_level => Some((true, slot)),
            _ => None,
        }
    }

    fn keeps(&self, name: &Name) -> bool {
        self.key(name).is_some_and(|key| self.scope.kept.contains(&key))
    }

    /// Leaves a variable in the interpreter's slot, for values that are no numbers.
    fn keep(&mut self, name: &Name) -> Res<()> {
        let key = self.key(name).filter(|_| self.scope.is_loop).ok_or(Reject)?;
        if self.scope.types.contains_key(&key)
            || self.scope.seqs.contains_key(&key)
            || matches!(self.w.value(key), None | Some(Value::Cell(_)))
        {
            return Err(Reject);
        }
        self.changed |= self.scope.kept.insert(key);
        Ok(())
    }

    fn bind(&mut self, target: &Expr, item: Item<Elem>) -> Res<()> {
        targets(target, item, &mut |name, elem| match elem {
            Elem::Num(ty) => self.store(name, Some(ty)),
            Elem::Any => self.keep(name),
        })
    }

    fn seed(&mut self, key: Key) -> Res<()> {
        if self.scope.kept.contains(&key) {
            return Err(Reject);
        }
        if !self.scope.is_loop || self.scope.entry.contains_key(&key) {
            return Ok(());
        }
        let value = if key.0 { self.w.global(key.1) } else { self.w.slots.get(index(key.1)) };
        let ty = match value {
            Some(Value::Undef) => None,
            Some(v) => Some(Ty::of(v).ok_or(Reject)?),
            None => return Err(Reject),
        };
        self.scope.entry.insert(key, ty);
        if let Some(ty) = ty {
            self.scope.types.insert(key, ty);
        }
        Ok(())
    }

    fn load(&mut self, name: &Name) -> Res<Option<Ty>> {
        let var = match binding(&self.levels, name.var.get())? {
            Binding::Item(Elem::Num(ty)) => return Ok(Some(ty)),
            Binding::Item(Elem::Any) => return Err(Reject),
            Binding::Outer(var) => var,
        };
        let Some(key) = self.key_of(var) else {
            let Var::Global(slot) = var else { return Err(Reject) };
            return self.w.constant(slot).and_then(Ty::of).map(Some).ok_or(Reject);
        };
        self.seed(key)?;
        let ty = self.scope.types.get(&key).copied();
        if ty.is_none() && self.strict { Err(Reject) } else { Ok(ty) }
    }

    fn store(&mut self, name: &Name, ty: Option<Ty>) -> Res<()> {
        let key = self.key(name).ok_or(Reject)?;
        self.seed(key)?;
        let Some(ty) = ty else {
            return if self.strict { Err(Reject) } else { Ok(()) };
        };
        match self.scope.types.get(&key) {
            Some(old) if *old == ty => Ok(()),
            Some(_) => Err(Reject),
            None => {
                self.scope.types.insert(key, ty);
                self.changed = true;
                Ok(())
            }
        }
    }

    const fn known(&self, ty: Option<Ty>) -> Res<Option<Ty>> {
        if ty.is_none() && self.strict { Err(Reject) } else { Ok(ty) }
    }

    fn expr(&mut self, expr: &Expr) -> Res<Option<Ty>> {
        let ty = match expr {
            Expr::Const(value) => Some(Ty::of(value).ok_or(Reject)?),
            Expr::Name(name) => self.load(name)?,
            Expr::Bin(op, lhs, rhs) => match (self.expr(lhs)?, self.expr(rhs)?) {
                (Some(left), Some(right)) => Some(bin_ty(*op, left, right, rhs)?),
                _ => None,
            },
            Expr::Unary(op, operand) => self.expr(operand)?.map(|ty| unary_ty(*op, ty)).transpose()?,
            Expr::And(lhs, rhs) | Expr::Or(lhs, rhs) => join(self.expr(lhs)?, self.expr(rhs)?)?,
            Expr::IfExp(cond, then, other) => {
                self.expr(cond)?;
                join(self.expr(then)?, self.expr(other)?)?
            }
            Expr::Compare(first, rest) => {
                let (mut chars, ty) = self.operand(first)?;
                let mut known = ty.is_some();
                for (op, operand) in rest {
                    if !native_compare(*op) {
                        return Err(Reject);
                    }
                    let (is_char, ty) = self.operand(operand)?;
                    if is_char != chars {
                        return Err(Reject);
                    }
                    chars = is_char;
                    known &= ty.is_some();
                }
                known.then_some(Ty::Bool)
            }
            Expr::Sub(target, at) => {
                let elem = match &**target {
                    Expr::Name(name) if let Some((_, ty)) = self.w.const_tuple(name) => ty,
                    _ => self.list(target)?,
                };
                self.index(at)?;
                Some(elem)
            }
            Expr::Call(callee, args, _) => self.call(callee, args)?,
            _ => return Err(Reject),
        };
        self.known(ty)
    }

    fn call(&mut self, f: &Expr, args: &[Arg]) -> Res<Option<Ty>> {
        if let [Arg::Pos(Expr::Comp(comp))] = args {
            return self.reduction(f, comp);
        }
        if let [Arg::Pos(Expr::Name(n))] = args
            && self.w.is_len(f)
        {
            self.seq(n)?;
            self.guard(f)?;
            return Ok(Some(Ty::Int));
        }
        let mut tys = Vec::with_capacity(args.len());
        for arg in args {
            let Arg::Pos(e) = arg else { return Err(Reject) };
            if let Some(t) = self.expr(e)? {
                tys.push(t);
            }
        }
        let callee = self.guard(f)?;
        if tys.len() != args.len() {
            return Ok(None);
        }
        match callee {
            Callee::Func(def) => {
                for param in literal_defaults(&def, tys.len())? {
                    let Some(default) = &param.default else { return Err(Reject) };
                    tys.push(self.expr(default)?.ok_or(Reject)?);
                }
                let i = self.session.plan(&def, tys, self.known);
                Ok(self.session.plans.get(i).and_then(|p| p.scope.ret))
            }
            other => call_ty(&other, &tys),
        }
    }
}

impl Typer<'_, '_> {
    /// `sum`, `any`, `all`, `min` or `max` of a generator expression, run as a native loop.
    fn reduction(&mut self, f: &Expr, comp: &Comp) -> Res<Option<Ty>> {
        let Callee::Builtin(which) = self.guard(f)? else { return Err(Reject) };
        let clause = reducible(comp)?;
        let (item, nonempty) = self.source(&clause.iter, false)?;
        let level = (comp_items(&clause.target, item)?, comp.scope.captures.borrow().as_slice().into());
        let Some(elt) = self.level(clause, level, |t| t.expr(&comp.elt))? else { return Ok(None) };
        let nonempty = nonempty && clause.ifs.is_empty();
        self.scope.reductions.insert(addr(comp), (elt, nonempty));
        reduce_ty(which, elt, nonempty).map(Some)
    }

    /// Types a comprehension's conditions, then `made` from its items, with its loop variables and
    /// captures in `level`.
    fn level<T>(
        &mut self,
        clause: &CompFor,
        level: (Vec<(u32, Elem)>, Rc<[Var]>),
        made: impl FnOnce(&mut Self) -> Res<T>,
    ) -> Res<T> {
        self.levels.push(level);
        let made = clause.ifs.iter().try_for_each(|c| self.expr(c).map(drop)).and_then(|()| made(self));
        self.levels.pop();
        made
    }

    /// The items of a list, set or dict comprehension. A loop variable that is no number can only
    /// be part of one as it is.
    fn fields(&mut self, comp: &Comp) -> Res<()> {
        let fields = fields(comp)?;
        self.scope.emits =
            !matches!(comp.kind, CompKind::List) || fields.len() > 1 || matches!(comp.elt, Expr::Tuple(_));
        for field in fields {
            if let Expr::Name(name) = field
                && matches!(binding(&self.levels, name.var.get())?, Binding::Item(Elem::Any))
            {
                self.scope.emits = true;
            } else {
                self.expr(field)?;
            }
        }
        Ok(())
    }

    /// What a `for` statement in the region or a reduced generator expression goes over: its items,
    /// and whether there certainly are any. A statement holds the sequences, since its body can
    /// bind their names to others. The iterable is evaluated in the enclosing scope.
    fn source(&mut self, iter: &Expr, hold: bool) -> Res<(Item<Elem>, bool)> {
        let one = |ty| Item::One(Elem::Num(ty));
        let (f, args) = match iter {
            Expr::Name(name) => {
                if let Some((_, ty)) = self.w.const_tuple(name) {
                    return Ok((one(ty), true));
                }
                let item = match self.seq(name)? {
                    Seq::List(ty) => one(ty),
                    Seq::Dict(key, _) => Item::One(key),
                    Seq::Str => return Err(Reject),
                };
                self.hold(iter, hold);
                return Ok((item, false));
            }
            Expr::Call(f, args, _) => (&**f, args.as_slice()),
            _ => return Err(Reject),
        };
        if let Some((dict, view)) = dict_view(f, args) {
            let Expr::Name(name) = dict else { return Err(Reject) };
            let Seq::Dict(key, value) = self.seq(name)? else { return Err(Reject) };
            self.hold(dict, hold);
            return Ok((view_item(view, Item::One(key), Item::One(value)), false));
        }
        match (self.guard(f)?, args) {
            (Callee::Builtin(Builtin::Range), args) if (1..=3).contains(&args.len()) => {
                for arg in args {
                    let Arg::Pos(e) = arg else { return Err(Reject) };
                    self.index(e)?;
                }
                Ok((one(Ty::Int), false))
            }
            (Callee::Builtin(Builtin::Enumerate), [Arg::Pos(iter), start @ ..]) => {
                let (inner, some) = self.source(iter, hold)?;
                if let Some(start) = enumerate_start(start)?
                    && self.expr(start)?.is_some_and(|ty| ty != Ty::Int)
                {
                    return Err(Reject);
                }
                Ok((Item::Many(vec![one(Ty::Int), inner]), some))
            }
            (Callee::Builtin(Builtin::Zip), args) if !args.is_empty() => {
                let (mut items, mut some) = (Vec::with_capacity(args.len()), true);
                for arg in args {
                    let Arg::Pos(iter) = arg else { return Err(Reject) };
                    let (item, nonempty) = self.source(iter, hold)?;
                    some &= nonempty;
                    items.push(item);
                }
                Ok((Item::Many(items), some))
            }
            _ => Err(Reject),
        }
    }

    fn hold(&mut self, name: &Expr, hold: bool) {
        if hold && !self.scope.loops.contains(&addr(name)) {
            self.scope.loops.push(addr(name));
        }
    }
}

/// The dict and the view in `d.items()`, `d.keys()` or `d.values()`.
pub fn dict_view<'a>(f: &'a Expr, args: &[Arg]) -> Option<(&'a Expr, ViewKind)> {
    let (Expr::Attr(dict, attr), []) = (f, args) else { return None };
    let view = match &*attr.id {
        "items" => ViewKind::Items,
        "keys" => ViewKind::Keys,
        "values" => ViewKind::Values,
        _ => return None,
    };
    Some((dict, view))
}

/// What a view of a dict yields, from what its keys and values are.
pub fn view_item<T>(view: ViewKind, key: Item<T>, value: Item<T>) -> Item<T> {
    match view {
        ViewKind::Keys => key,
        ViewKind::Values => value,
        ViewKind::Items => Item::Many(vec![key, value]),
    }
}

/// The start in the arguments of `enumerate` after the first.
pub fn enumerate_start(args: &[Arg]) -> Res<Option<&Expr>> {
    match args {
        [] => Ok(None),
        [Arg::Pos(start)] => Ok(Some(start)),
        [Arg::Kw(name, start)] if &**name == "start" => Ok(Some(start)),
        _ => Err(Reject),
    }
}

fn join(a: Option<Ty>, b: Option<Ty>) -> Res<Option<Ty>> {
    match (a, b) {
        (Some(x), Some(y)) if x != y => Err(Reject),
        (Some(x), Some(_)) => Ok(Some(x)),
        _ => Ok(None),
    }
}

/// Whether control can never fall off the end of `body`.
fn returns(body: &[Stmt]) -> bool {
    match body.last().map(|s| &s.kind) {
        Some(StmtKind::Return(_)) => true,
        Some(StmtKind::If(_, a, b)) => returns(a) && returns(b),
        _ => false,
    }
}

/// Whether a statement run by the interpreter could bind a name of the region.
fn binds(s: &Stmt) -> bool {
    let target_binds = |t: &Expr| {
        let mut found = false;
        target_names(t, &mut |_| found = true);
        found
    };
    match &s.kind {
        StmtKind::Expr(e) => binds_expr(e),
        StmtKind::Assign(targets, value) => {
            targets.iter().any(|t| target_binds(t) || binds_expr(t)) || binds_expr(value)
        }
        StmtKind::AugAssign(target, _, value) => target_binds(target) || binds_expr(target) || binds_expr(value),
        _ => true,
    }
}

pub fn binds_expr(e: &Expr) -> bool {
    let mut found = false;
    visit(e, &mut |e| found |= matches!(e, Expr::Walrus(..)));
    found
}

/// The expressions one run of `body` evaluates at most, or `None` if a loop, a call or another
/// construct in it can take any amount of time.
pub fn bounded_size(body: &[Stmt]) -> Option<u32> {
    let mut size = 0_u32;
    let mut bounded = true;
    let mut count = |e: &Expr| {
        visit(e, &mut |e| {
            size = size.saturating_add(1);
            bounded &= matches!(
                e,
                Expr::Const(_)
                    | Expr::Name(_)
                    | Expr::Sub(..)
                    | Expr::Bin(..)
                    | Expr::Unary(..)
                    | Expr::And(..)
                    | Expr::Or(..)
                    | Expr::Compare(..)
                    | Expr::IfExp(..)
                    | Expr::Tuple(_)
            );
        });
    };
    let mut rest: Vec<&Stmt> = body.iter().collect();
    while let Some(stmt) = rest.pop() {
        match &stmt.kind {
            StmtKind::Expr(e) | StmtKind::Return(Some(e)) => count(e),
            StmtKind::Assign(targets, value) => targets.iter().chain([value]).for_each(&mut count),
            StmtKind::AugAssign(target, _, value) => [target, value].into_iter().for_each(&mut count),
            StmtKind::If(cond, then, orelse) => {
                count(cond);
                rest.extend(then.iter().chain(orelse));
            }
            StmtKind::Break | StmtKind::Continue | StmtKind::Pass | StmtKind::Return(None) => {}
            _ => return None,
        }
    }
    bounded.then_some(size)
}

/// Calls `visitor` on `expr` and every subexpression evaluated in the same scope or a comprehension.
pub fn visit(expr: &Expr, visitor: &mut dyn FnMut(&Expr)) {
    visitor(expr);
    let mut go = |child: &Expr| visit(child, visitor);
    match expr {
        Expr::Const(_) | Expr::Name(_) | Expr::Lambda(_) => {}
        Expr::Attr(operand, _) | Expr::Unary(_, operand) | Expr::Starred(operand) | Expr::Walrus(_, operand) => {
            go(operand);
        }
        Expr::Sub(lhs, rhs) | Expr::Bin(_, lhs, rhs) | Expr::And(lhs, rhs) | Expr::Or(lhs, rhs) => {
            go(lhs);
            go(rhs);
        }
        Expr::Slice(start, end, step) => {
            for bound in [start, end, step].into_iter().flatten() {
                go(bound);
            }
        }
        Expr::Call(callee, args, _) => {
            go(callee);
            for arg in args {
                let (Arg::Pos(value) | Arg::Star(value) | Arg::Kw(_, value) | Arg::StarStar(value)) = arg;
                go(value);
            }
        }
        Expr::Compare(first, rest) => {
            go(first);
            for (_, operand) in rest {
                go(operand);
            }
        }
        Expr::IfExp(cond, then, other) => {
            go(cond);
            go(then);
            go(other);
        }
        Expr::Tuple(items) | Expr::List(items) | Expr::Set(items) => items.iter().for_each(go),
        Expr::Dict(items) => items.iter().for_each(|(k, v)| {
            if let Some(k) = k {
                go(k);
            }
            go(v);
        }),
        Expr::Comp(comp) => {
            go(&comp.elt);
            if let Some(v) = &comp.value {
                go(v);
            }
            for clause in &comp.fors {
                go(&clause.target);
                go(&clause.iter);
                clause.ifs.iter().for_each(&mut go);
            }
        }
        Expr::FStr(parts) => visit_parts(parts, &mut go),
    }
}

fn visit_parts(parts: &[super::super::ast::FPart], go: &mut dyn FnMut(&Expr)) {
    for part in parts {
        if let super::super::ast::FPart::Field { expr, spec, .. } = part {
            go(expr);
            if let Some(spec) = spec {
                visit_parts(spec, go);
            }
        }
    }
}

fn target_names<'e>(t: &'e Expr, f: &mut dyn FnMut(&'e Name)) {
    match t {
        Expr::Name(n) => f(n),
        Expr::Tuple(items) | Expr::List(items) => items.iter().for_each(|i| target_names(i, f)),
        Expr::Starred(inner) => target_names(inner, f),
        _ => {}
    }
}

/// Globals bound exactly once, by an unconditional top-level statement.
pub fn constant_globals(module: &Module, count: usize) -> Vec<bool> {
    let mut stores = vec![0u32; count];
    let mut top = vec![false; count];
    for stmt in &module.body {
        let mut mark = |name: &Name| {
            if let Var::Global(slot) = name.var.get()
                && let Some(t) = top.get_mut(index(slot))
            {
                *t = true;
            }
        };
        match &stmt.kind {
            StmtKind::Assign(targets, _) if targets.iter().all(|t| matches!(t, Expr::Name(_))) => {
                for target in targets {
                    target_names(target, &mut mark);
                }
            }
            StmtKind::AnnAssign(Expr::Name(n), Some(_), _) | StmtKind::Def(n, ..) => mark(n),
            StmtKind::Import(names) => names.iter().for_each(|(_, n, _)| mark(n)),
            StmtKind::ImportFrom(_, names) => names.iter().for_each(|(_, n)| mark(n)),
            _ => {}
        }
    }
    count_block(&module.body, &mut |name| {
        if let Var::Global(slot) = name.var.get()
            && let Some(n) = stores.get_mut(index(slot))
        {
            *n = n.saturating_add(1);
        }
    });
    stores.iter().zip(top).map(|(n, t)| *n == 1 && t).collect()
}

fn count_block(body: &[Stmt], f: &mut dyn FnMut(&Name)) {
    for stmt in body {
        count_stmt(stmt, f);
    }
}

fn count_expr(e: &Expr, f: &mut dyn FnMut(&Name)) {
    visit(e, &mut |e| match e {
        Expr::Walrus(n, _) => f(n),
        Expr::Lambda(def) => count_block(&def.body, f),
        _ => {}
    });
}

fn count_stmt(stmt: &Stmt, f: &mut dyn FnMut(&Name)) {
    let targets = |t: &Expr, f: &mut dyn FnMut(&Name)| {
        target_names(t, f);
        count_expr(t, f);
    };
    match &stmt.kind {
        StmtKind::Assign(ts, value) => {
            for target in ts {
                targets(target, f);
            }
            count_expr(value, f);
        }
        StmtKind::AugAssign(t, _, value) | StmtKind::AnnAssign(t, Some(value), _) => {
            targets(t, f);
            count_expr(value, f);
        }
        StmtKind::AnnAssign(t, None, _) => targets(t, f),
        StmtKind::Yield { targets: ts, value, .. } => {
            for target in ts {
                targets(target, f);
            }
            if let Some(value) = value {
                count_expr(value, f);
            }
        }
        StmtKind::If(c, a, b) | StmtKind::While(c, a, b) => {
            count_expr(c, f);
            count_block(a, f);
            count_block(b, f);
        }
        StmtKind::For(t, iter, a, b) => {
            targets(t, f);
            count_expr(iter, f);
            count_block(a, f);
            count_block(b, f);
        }
        StmtKind::Expr(e) | StmtKind::Return(Some(e)) | StmtKind::Raise(Some(e), None) => count_expr(e, f),
        StmtKind::Raise(a, b) => [a, b].into_iter().flatten().for_each(|e| count_expr(e, f)),
        StmtKind::Try { body, handlers, orelse, finally } => {
            count_block(body, f);
            for h in handlers {
                if let Some(n) = &h.name {
                    f(n);
                }
                if let Some(k) = &h.kind {
                    count_expr(k, f);
                }
                count_block(&h.body, f);
            }
            count_block(orelse, f);
            count_block(finally, f);
        }
        StmtKind::With(items, body) => {
            for (e, t) in items {
                count_expr(e, f);
                if let Some(t) = t {
                    targets(t, f);
                }
            }
            count_block(body, f);
        }
        StmtKind::Def(n, def, decorators) => {
            f(n);
            for decorator in decorators {
                count_expr(decorator, f);
            }
            def.params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| count_expr(d, f));
            count_block(&def.body, f);
        }
        StmtKind::Class(n, class) => {
            f(n);
            class.bases.iter().for_each(|b| count_expr(b, f));
            class.decorators.iter().for_each(|d| count_expr(d, f));
            count_block(&class.body, f);
        }
        StmtKind::Import(names) => names.iter().for_each(|(_, n, _)| f(n)),
        StmtKind::ImportFrom(_, names) => names.iter().for_each(|(_, n)| f(n)),
        StmtKind::Del(ts) => ts.iter().for_each(|t| targets(t, f)),
        StmtKind::Assert(a, b, _) => {
            count_expr(a, f);
            if let Some(b) = b {
                count_expr(b, f);
            }
        }
        StmtKind::Return(None)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Pass
        | StmtKind::Global(_)
        | StmtKind::Nonlocal(_) => {}
    }
}
