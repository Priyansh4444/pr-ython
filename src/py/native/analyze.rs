//! Type inference for native regions. A region is a hot loop or a function called with
//! numeric arguments. Every name it uses natively must hold one of `int`, `float` or `bool`,
//! or a string of at most one character, for the whole region; statements that cannot run natively call back into the interpreter.

use super::super::ast::{
    Arg, BinOp, CmpOp, Comp, CompFor, CompKind, Expr, FuncDef, Module, Name, Stmt, StmtKind, UnaryOp, Var,
};
use super::super::interp::{Interp, Iter, Sources};
use super::super::objects::ViewKind;
use super::super::shared::Shared;
use super::super::value::{Function, ListItems, Map, Value};
use super::objects::Creation;
use super::standing::Tracks;
use cranelift_module::FuncId;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub mod methods;
mod objects;
pub mod stores;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    Int,
    Float,
    Bool,
    /// A string of at most one ASCII character, as its code point or [`EMPTY`].
    Char,
    /// Such a string or `None`, which is [`NONE`].
    Maybe,
}

/// The code of the empty string: before every character, as the string is.
pub const EMPTY: i64 = -1;
/// The code of `None`.
pub const NONE: i64 = -2;

impl Ty {
    /// The type of a number.
    pub const fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Int(_) => Some(Self::Int),
            Value::Float(_) => Some(Self::Float),
            Value::Bool(_) => Some(Self::Bool),
            _ => None,
        }
    }

    /// The type of a value that a variable of a region can hold.
    pub fn held(value: &Value) -> Option<Self> {
        match value {
            Value::Str(s) if s.len() <= 1 => Some(Self::Char),
            Value::None => Some(Self::Maybe),
            _ => Self::of(value),
        }
    }

    pub const fn int_like(self) -> bool {
        matches!(self, Self::Int | Self::Bool)
    }

    /// Whether it is a code point rather than a number.
    pub const fn text(self) -> bool {
        matches!(self, Self::Char | Self::Maybe)
    }

    /// Whether a variable of this type can hold an `other`.
    pub fn takes(self, other: Self) -> bool {
        self == other || (self == Self::Maybe && other == Self::Char)
    }

    /// The type of something that is one of two values.
    pub fn join(self, other: Self) -> Res<Self> {
        match (self, other) {
            (Self::Char, Self::Maybe) => Ok(Self::Maybe),
            _ if self.takes(other) => Ok(self),
            _ => Err(Reject),
        }
    }
}

/// A variable: whether it is a module global, and its slot.
pub type Key = (bool, u32);

/// What an item is to a region: a number it computes with, or any value, which it only hands on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Elem {
    Num(Ty),
    Any,
    /// One line of `str.splitlines()`, borrowed from the string the loop goes over.
    Line,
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
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Seq {
    /// A list whose elements all had this type when the region was compiled.
    List(Ty),
    /// A list of lists or strings of this kind, for reading and setting `rows[i][j]`.
    Rows(Row),
    /// An ASCII string, indexed by byte.
    Str,
    /// A dict with such keys and values, for loops over it.
    Dict(Elem, Elem),
    /// A list that only gets longer, with any elements.
    Items,
    /// A dict that is used by key, and the type of the values if they are read.
    Table(Option<Ty>),
    Set,
}

/// What the rows of a [`Seq::Rows`] all were when the region was compiled. Those without items fit
/// any kind.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Row {
    List(Ty),
    /// ASCII strings.
    Str,
}

impl Row {
    fn of(rows: &[Value]) -> Option<Self> {
        let mut known = None;
        for row in sample(rows) {
            let kind = match row {
                Value::List(row) => {
                    let row = row.try_borrow().ok()?;
                    if row.is_empty() {
                        continue;
                    }
                    Self::List(uniform(&row)?)
                }
                Value::Str(row) if row.is_ascii() => Self::Str,
                _ => return None,
            };
            if *known.get_or_insert(kind) != kind {
                return None;
            }
        }
        known
    }

    /// Whether the first and the last row still are of this kind.
    fn fits(self, rows: &[Value]) -> bool {
        [rows.first(), rows.last()].into_iter().flatten().all(|row| match (row, self) {
            (Value::List(row), Self::List(ty)) => list_fits(row, ty),
            (Value::Str(row), Self::Str) => row.is_ascii(),
            _ => false,
        })
    }
}

impl Seq {
    /// Whether `value` still fits: element types are checked again on every access.
    pub fn fits(self, value: &Value) -> bool {
        match (value, self) {
            (Value::List(items), Self::List(ty)) => list_fits(items, ty),
            (Value::List(rows), Self::Rows(row)) => rows.try_borrow().is_ok_and(|rows| row.fits(&rows)),
            (Value::Str(s), Self::Str) => s.is_ascii(),
            (Value::Dict(_), Self::Dict(..)) => Self::of(value) == Some(self),
            (Value::List(_), Self::Items) | (Value::Set(_), Self::Set) => true,
            (Value::Dict(dict), Self::Table(ty)) => dict.try_borrow().is_ok_and(|dict| stores::table_fits(&dict, ty)),
            _ => false,
        }
    }

    fn of(value: &Value) -> Option<Self> {
        match value {
            Value::List(items) => {
                let items = items.try_borrow().ok()?;
                uniform(&items).map(Self::List).or_else(|| Row::of(&items).map(Self::Rows))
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

/// What a compiled function takes for a parameter: a number, or the address of the allocation of a
/// list or string. Its caller keeps that alive, and nothing in the function can resize it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Param {
    Num(Ty),
    Seq(Seq),
}

impl Param {
    /// What to compile a function for that is called with `value`.
    pub fn of(value: &Value) -> Option<Self> {
        Ty::held(value).map(Self::Num).or_else(|| Seq::of(value).and_then(Self::passed))
    }

    /// A sequence that functions can take.
    const fn passed(seq: Seq) -> Option<Self> {
        if matches!(seq, Seq::List(_) | Seq::Rows(_) | Seq::Str) { Some(Self::Seq(seq)) } else { None }
    }

    /// Whether code for this parameter runs with `value`.
    pub fn takes(self, value: &Value) -> bool {
        match self {
            Self::Num(ty) => Ty::held(value) == Some(ty),
            Self::Seq(seq) => seq.fits(value),
        }
    }
}

/// Some items from both ends of a list.
fn sample(items: &[Value]) -> impl Iterator<Item = &Value> {
    let tail = items.len().saturating_sub(SAMPLE).max(SAMPLE.min(items.len()));
    items.iter().take(SAMPLE).chain(items.get(tail..).unwrap_or_default())
}

/// The type of all items of a list, going by a sample: every native access checks again.
fn uniform(items: &[Value]) -> Option<Ty> {
    let ty = Ty::of(items.first()?)?;
    sample(items).all(|item| Ty::of(item) == Some(ty)).then_some(ty)
}

/// Whether a list's first and last elements have type `ty` (or it is empty).
fn list_fits(items: &RefCell<ListItems>, ty: Ty) -> bool {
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
    /// The characters of an ASCII string.
    Chars,
    /// The items of a list or tuple.
    Items(Item<Elem>),
    /// The items of a list from its end.
    Reversed(Item<Elem>),
    /// The entries of a dict.
    Dict(ViewKind, Item<Elem>),
    Enumerate(Box<Self>),
    /// Iterators side by side, and whether they must be equally long.
    Zip(Vec<Self>, bool),
    /// The lines of `str.splitlines()`, each borrowed until the loop leaves it behind.
    Lines,
}

impl Shape {
    /// What `iter` will yield, if every part of `target` gets one kind of thing and nobody else
    /// can advance the iterators inside. A range keeps its step if `steps`. Only the first and the
    /// last item are looked at: compiled code checks each one it comes to.
    pub fn of(iter: &Iter, target: &Expr, steps: bool) -> Option<Self> {
        match iter {
            Iter::Range(_, _, step) => matches!(target, Expr::Name(_)).then(|| Self::Range(steps.then_some(*step))),
            Iter::Str(text, _) => (matches!(target, Expr::Name(_)) && text.is_ascii()).then_some(Self::Chars),
            Iter::TextLines(_, _) => matches!(target, Expr::Name(_)).then_some(Self::Lines),
            Iter::List(items, at) => {
                let items = items.try_borrow().ok()?;
                item_of(target, (items.get(*at)?, items.last()?)).map(Self::Items)
            }
            Iter::Reversed(items, left) => {
                let items = items.try_borrow().ok()?;
                item_of(target, (items.get(left.checked_sub(1)?)?, items.first()?)).map(Self::Reversed)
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
            Self::Chars => Item::One(Elem::Num(Ty::Char)),
            Self::Lines => Item::One(Elem::Line),
            Self::Items(item) | Self::Reversed(item) | Self::Dict(_, item) => item.clone(),
            Self::Enumerate(inner) => Item::Many(vec![Item::One(Elem::Num(Ty::Int)), inner.item()?]),
            Self::Zip(inner, _) => Item::Many(inner.iter().map(Self::item).collect::<Option<_>>()?),
        })
    }

    /// The sequence slots it takes: one for each string, list, tuple or dict.
    pub fn slots(&self) -> usize {
        match self {
            Self::While | Self::Range(_) => 0,
            Self::Chars | Self::Lines | Self::Items(_) | Self::Reversed(_) | Self::Dict(..) => 1,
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

/// The most values that native code hands a helper at once: the parts of a tuple that a
/// comprehension makes, or those of a key and of what is stored under it.
pub const FIELDS: usize = 16;
/// Where in them the parts of a tuple to store go. Those of a key come first.
pub const ITEM: usize = FIELDS / 2;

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
    Class(u32, usize),
}

impl Guard {
    /// The global it is about.
    pub const fn slot(&self) -> u32 {
        match self {
            Self::Func(slot, _) | Self::Undef(slot) | Self::Module(slot, _) | Self::Class(slot, _) => *slot,
        }
    }

    pub fn holds(&self, globals: &[Value]) -> bool {
        let (slot, ok): (u32, fn(&Value, &Self) -> bool) = match self {
            Self::Func(slot, _) => {
                (*slot, |v, g| matches!((v, g), (Value::Func(f), Self::Func(_, a)) if addr(&*f.def) == *a))
            }
            Self::Undef(slot) => (*slot, |v, _| matches!(v, Value::Undef)),
            Self::Module(slot, _) => {
                (*slot, |v, g| matches!((v, g), (Value::Module(m), Self::Module(_, n)) if *m == n))
            }
            Self::Class(slot, _) => {
                (*slot, |v, g| matches!((v, g), (Value::Class(class), Self::Class(_, a)) if addr(&**class) == *a))
            }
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
    Ord,
    Chr,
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
            "ord" => Self::Ord,
            "chr" => Self::Chr,
            _ => return None,
        })
    }

    /// The builtin called `name` if it reduces an iterable to one of its items or a number.
    pub fn reducer(name: &str) -> Option<Self> {
        Self::named(name).filter(|b| matches!(b, Self::Min | Self::Max | Self::Sum | Self::Any | Self::All))
    }
}

/// The strings of at most one ASCII character among others.
#[derive(Default)]
pub struct Members {
    /// A bit for each character.
    pub chars: u128,
    /// Whether the empty string is one.
    pub empty: bool,
    /// They are the parts of a string, where looking for `None` is an error.
    pub text: bool,
}

impl Members {
    fn all(&mut self, container: &Value) -> Res<()> {
        match container {
            Value::Str(text) => {
                text.bytes().filter(u8::is_ascii).for_each(|byte| self.chars |= 1 << byte);
                (self.empty, self.text) = (true, true);
                Ok(())
            }
            Value::Tuple(items) => items.iter().try_for_each(|item| self.add(item)),
            Value::FrozenSet(items) => items.iter().try_for_each(|item| self.add(&item.0)),
            _ => Err(Reject),
        }
    }

    fn add(&mut self, item: &Value) -> Res<()> {
        match item {
            Value::Str(text) => match text.as_bytes() {
                [] => self.empty = true,
                [byte] => self.chars |= 1 << byte,
                _ => {}
            },
            Value::Int(_) | Value::Float(_) | Value::Bool(_) => {}
            _ => return Err(Reject),
        }
        Ok(())
    }

    /// The characters a string method like `isdigit` is true for.
    pub fn named(method: &str) -> Res<Self> {
        let test = |text: &str| super::super::strings::predicate(text, method).is_some_and(|known| known);
        if super::super::strings::predicate("", method).is_none() {
            return Err(Reject);
        }
        let mut found = Self { empty: test(""), ..Self::default() };
        for byte in 0..128_u8 {
            if test(char::from(byte).encode_utf8(&mut [0; 4])) {
                found.chars |= 1 << byte;
            }
        }
        Ok(found)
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
    /// Whether an inner scope assigns any of those.
    pub reassigned: bool,
    /// An item that a comprehension goes over.
    pub sample: Option<Value>,
}

impl World<'_> {
    pub fn global(&self, slot: u32) -> Option<&Value> {
        self.interp.globals.get(index(slot))
    }

    fn value(&self, key: Key) -> Option<&Value> {
        if key.0 {
            return self.global(key.1);
        }
        self.slots.get(index(key.1)).map(|slot| super::opened(slot, self.reassigned))
    }

    /// Whether inner scopes share a variable. They would not see a borrowed line in it.
    fn shares(&self, key: Key) -> bool {
        !key.0 && matches!(self.slots.get(index(key.1)), Some(Value::Cell(_)))
    }

    /// Whether `f` is the builtin `len`.
    pub fn is_len(&self, f: &Expr) -> bool {
        matches!(self.callee(f), Ok((Callee::Builtin(Builtin::Len), _)))
    }

    /// A read-only global with a numeric value, embedded as a constant.
    /// A global tuple bound once whose items all have one numeric type: never empty.
    pub fn const_tuple(&self, name: &Name) -> Option<(&Shared<Value>, Ty)> {
        let Var::Global(slot) = name.var.get() else { return None };
        self.consts.get(index(slot)).filter(|c| **c)?;
        let Some(Value::Tuple(items)) = self.global(slot) else { return None };
        let ty = Ty::of(items.first()?)?;
        items.iter().all(|v| Ty::of(v) == Some(ty)).then_some((items, ty))
    }

    /// The value of a global that is bound once.
    fn fixed(&self, slot: u32) -> Option<&Value> {
        self.consts.get(index(slot)).filter(|c| **c)?;
        self.global(slot)
    }

    pub fn constant(&self, slot: u32) -> Option<&Value> {
        self.fixed(slot).filter(|v| Ty::held(v).is_some())
    }

    /// The strings that `x in container` finds among those of at most one ASCII character, if
    /// that never changes.
    pub fn members(&self, container: &Expr) -> Res<(Members, Option<Guard>)> {
        let mut found = Members::default();
        match container {
            Expr::Const(value) => found.all(value)?,
            Expr::Tuple(items) | Expr::List(items) | Expr::Set(items) => {
                items
                    .iter()
                    .try_for_each(|item| if let Expr::Const(item) = item { found.add(item) } else { Err(Reject) })?;
            }
            Expr::Name(name) => {
                let Var::Global(slot) = name.var.get() else { return Err(Reject) };
                found.all(self.fixed(slot).ok_or(Reject)?)?;
            }
            Expr::Attr(module, attr) => {
                let Expr::Name(name) = &**module else { return Err(Reject) };
                let Var::Global(slot) = name.var.get() else { return Err(Reject) };
                if !matches!(self.global(slot), Some(Value::Module(m)) if **m == "string") {
                    return Err(Reject);
                }
                found.all(&super::super::modules::module_attr(self.interp, "string", &attr.id).map_err(|_| Reject)?)?;
                return Ok((found, Some(Guard::Module(slot, "string"))));
            }
            _ => return Err(Reject),
        }
        Ok((found, None))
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
                if !matches!(self.global(slot), Some(Value::Module(m)) if **m == "math") {
                    return Err(Reject);
                }
                let (name, ret) = match &*attr.id {
                    "sqrt" => ("sqrt", Ty::Float),
                    "fabs" => ("fabs", Ty::Float),
                    "floor" => ("floor", Ty::Int),
                    "ceil" => ("ceil", Ty::Int),
                    "trunc" => ("trunc", Ty::Int),
                    "isqrt" => ("isqrt", Ty::Int),
                    name => (super::CURVES.iter().find(|(known, _)| *known == name).ok_or(Reject)?.0, Ty::Float),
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
    func.closure.cells().is_empty() && func.owner.borrow().is_none() && def.vararg.is_none() && def.kwarg.is_none()
}

/// The arguments of a call in the order of the parameters, each of them given by `eval`, which is
/// called in the order that they are written in. Parameters without one get their defaults.
pub fn arranged<T>(def: &FuncDef, args: &[Arg], mut eval: impl FnMut(&Expr) -> Res<T>) -> Res<Vec<T>> {
    let mut slots = Vec::from_iter(def.params.iter().map(|_| None));
    for (at, arg) in args.iter().enumerate() {
        let (at, value) = match arg {
            Arg::Pos(value) if at < def.positional => (at, value),
            Arg::Kw(name, value) => (def.parameter(name).ok_or(Reject)?, value),
            _ => return Err(Reject),
        };
        if slots.get_mut(at).ok_or(Reject)?.replace(eval(value)?).is_some() {
            return Err(Reject);
        }
    }
    let values = slots.into_iter().zip(&def.params).map(|(slot, param)| match slot {
        Some(value) => Ok(value),
        None => eval(literal_default(param)?),
    });
    values.collect()
}

/// Whether it is known before the first of these targets has its value where all of them are: the
/// items of lists among them have indices that neither raise anything nor use an earlier target.
fn settled(targets: &[Expr]) -> bool {
    fn plain(at: &Expr, before: &[Expr]) -> bool {
        match at {
            Expr::Const(Value::Int(_)) => true,
            Expr::Name(name) => !before.iter().any(|it| matches!(it, Expr::Name(it) if it.id == name.id)),
            Expr::Unary(UnaryOp::Neg, inner) => plain(inner, before),
            Expr::Bin(BinOp::Add | BinOp::Sub | BinOp::Mul, a, b) => plain(a, before) && plain(b, before),
            _ => false,
        }
    }
    targets.iter().enumerate().all(|(i, target)| match target {
        Expr::Sub(list, at) => {
            let before = targets.get(..i).unwrap_or_default();
            matches!(**list, Expr::Name(_)) && plain(list, before) && plain(at, before)
        }
        _ => true,
    })
}

/// The items of a tuple or list of numbers that stands in the program, or of the tuples of equal
/// length in it, a column after the other.
pub fn literal(rows: &Expr) -> Res<Item<(Vec<Value>, Ty)>> {
    let (Expr::Tuple(rows) | Expr::List(rows)) = rows else { return Err(Reject) };
    let column = |items: &[&Expr]| {
        let number = |item: &&Expr| match item {
            Expr::Const(value) => Ok(value.clone()),
            Expr::Unary(UnaryOp::Neg, inner) => match &**inner {
                Expr::Const(Value::Int(n)) => n.checked_neg().map(Value::Int).ok_or(Reject),
                Expr::Const(Value::Float(x)) => Ok(Value::Float(-x)),
                _ => Err(Reject),
            },
            _ => Err(Reject),
        };
        let values = items.iter().map(number).collect::<Res<Vec<_>>>()?;
        let ty = values.first().and_then(Ty::of).filter(|ty| !ty.text()).ok_or(Reject)?;
        if values.iter().all(|value| Ty::of(value) == Some(ty)) { Ok(Item::One((values, ty))) } else { Err(Reject) }
    };
    let Some(Expr::Tuple(first)) = rows.first() else { return column(&Vec::from_iter(rows)) };
    let parts = rows.iter().map(|row| if let Expr::Tuple(parts) = row { Ok(parts) } else { Err(Reject) });
    let parts = parts.collect::<Res<Vec<_>>>()?;
    if first.is_empty() || parts.iter().any(|row| row.len() != first.len()) {
        return Err(Reject);
    }
    let columns = (0..first.len()).map(|at| column(&Vec::from_iter(parts.iter().filter_map(|row| row.get(at)))));
    columns.collect::<Res<_>>().map(Item::Many)
}

/// The parameters a positional call with `given` arguments leaves to their defaults. Only
/// numeric literals qualify: every function object made from `def` then has the same values,
/// so the guard on `def` covers them.
pub fn literal_defaults(def: &FuncDef, given: usize) -> Res<&[super::super::ast::Param]> {
    let rest = def.params.get(given..).ok_or(Reject)?;
    rest.iter().try_for_each(|param| literal_default(param).map(drop))?;
    Ok(rest)
}

fn literal_default(param: &super::super::ast::Param) -> Res<&Expr> {
    let default = param.default.as_ref().ok_or(Reject)?;
    let literal = |e: &Expr| matches!(e, Expr::Const(Value::Int(_) | Value::Float(_) | Value::Bool(_)));
    let number = if let Expr::Unary(UnaryOp::Neg, inner) = default { inner } else { default };
    if literal(number) { Ok(default) } else { Err(Reject) }
}

pub fn addr<T>(value: &T) -> usize {
    std::ptr::from_ref(value).addr()
}

pub fn index(slot: u32) -> usize {
    usize::try_from(slot).unwrap_or(usize::MAX)
}

pub fn bin_ty(op: BinOp, a: Ty, b: Ty, rhs: &Expr) -> Res<Ty> {
    use BinOp::{Add, BitAnd, BitOr, BitXor, Div, FloorDiv, MatMul, Mod, Mul, Pow, Sub};
    if a.text() || b.text() {
        return Err(Reject);
    }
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
        (UnaryOp::Invert, Ty::Float) | (_, Ty::Char | Ty::Maybe) => Err(Reject),
        (_, Ty::Float) => Ok(Ty::Float),
        _ => Ok(Ty::Int),
    }
}

pub fn call_ty(callee: &Callee, args: &[Ty]) -> Res<Option<Ty>> {
    let one = || match args {
        [t] if !t.text() => Ok(*t),
        _ => Err(Reject),
    };
    Ok(Some(match callee {
        Callee::Builtin(Builtin::Ord | Builtin::Int) if args == [Ty::Char] => Ty::Int,
        Callee::Builtin(Builtin::Chr) if one()?.int_like() => Ty::Char,
        Callee::Builtin(Builtin::Abs) => {
            if one()?.int_like() {
                Ty::Int
            } else {
                Ty::Float
            }
        }
        Callee::Builtin(Builtin::Min | Builtin::Max) => match args {
            [first, rest @ ..]
                if !rest.is_empty() && !matches!(first, Ty::Bool | Ty::Maybe) && rest.iter().all(|t| t == first) =>
            {
                *first
            }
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
            | Builtin::Zip
            | Builtin::Ord
            | Builtin::Chr,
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
        (CompKind::List | CompKind::Gen, Expr::Tuple(parts), None) if (1..=FIELDS).contains(&parts.len()) => {
            Ok(parts.iter().collect())
        }
        (_, elt, None) => Ok(vec![elt]),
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
            Var::Class(..) | Var::Unresolved => return Err(Reject),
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
        Builtin::Sum if nonempty && elt == Ty::Float => Ok(Ty::Float),
        Builtin::Any | Builtin::All => Ok(Ty::Bool),
        Builtin::Min | Builtin::Max if !matches!(elt, Ty::Bool | Ty::Maybe) => Ok(elt),
        _ => Err(Reject),
    }
}

/// Whether values of these types compare natively.
pub fn comparable(op: CmpOp, a: Ty, b: Ty) -> bool {
    match op {
        CmpOp::Eq | CmpOp::Ne => a.text() == b.text(),
        CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => a.text() == b.text() && a != Ty::Maybe && b != Ty::Maybe,
        CmpOp::In | CmpOp::NotIn | CmpOp::Is | CmpOp::IsNot => false,
    }
}

/// The type of a constant in an expression.
pub fn const_ty(value: &Value) -> Res<Ty> {
    Ty::held(value).ok_or(Reject)
}

/// The string and the method in `x.isdigit()` and the like.
pub fn text_method<'a>(f: &'a Expr, args: &[Arg]) -> Option<(&'a Expr, &'a str)> {
    let (Expr::Attr(text, attr), []) = (f, args) else { return None };
    Some((text, &attr.id))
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
    /// Those of them that assign variables of the region, which have to keep their types.
    pub rereads: HashSet<usize>,
    /// Assignments that unpack a tuple or list natively.
    pub unpacks: HashSet<usize>,
    /// Assignments that natively give an indexed variable a row of a list of lists.
    pub picks: HashSet<usize>,
    /// Indexed variables that a loop over a list of lists binds, one row after the other.
    pub rows: HashSet<Key>,
    /// Comparisons of what is no number.
    pub wholes: HashSet<usize>,
    /// What the root goes over.
    pub shape: Shape,
    /// The names of sequences that nested `for` loops go over. Each loop holds its own in a slot.
    pub loops: Vec<usize>,
    /// Loop variables with values that are no numbers, which only the interpreter reads.
    pub kept: HashSet<Key>,
    /// Names bound to a borrowed line of `str.splitlines()`.
    pub lines: HashSet<Key>,
    /// Whether the helper that makes a comprehension's result takes its items one at a time.
    pub emits: bool,
    /// Set while emitting: native code may have to give up where the interpreter cannot go on.
    pub stuck: Cell<bool>,
    /// Set while emitting: how to find out where the nested loops are, and in how many words.
    pub tracks: RefCell<Tracks>,
    pub words: Cell<usize>,
    /// Attributes read or set natively, and what they were when the region was compiled.
    pub attrs: HashMap<usize, Elem>,
    /// Calls whose functions are part of the region.
    pub inlined: HashMap<usize, methods::Inlined>,
    /// Calls that make an object of a class whose `__init__` is part of the region.
    pub created: HashMap<usize, Rc<Creation>>,
    /// Generator expressions reduced natively: their item type, and whether they are never empty.
    pub reductions: HashMap<usize, (Ty, bool)>,
    /// Calls of functions that get a list, whose items they may set.
    pub passes: HashSet<usize>,
}

impl Scope {
    /// Whether native code does anything in a loop but go around.
    pub fn gains(&self, stmt: &Stmt) -> bool {
        let any = |body: &[Stmt]| body.iter().any(|stmt| self.gains(stmt));
        match &stmt.kind {
            StmtKind::Pass | StmtKind::Break | StmtKind::Continue => false,
            StmtKind::For(_, _, body, orelse) => any(body) || any(orelse),
            StmtKind::If(cond, body, orelse) | StmtKind::While(cond, body, orelse) => {
                !self.tests.contains(&addr(cond)) || any(body) || any(orelse)
            }
            _ => !self.callouts.contains(&addr(stmt)),
        }
    }
}

/// A function compiled for one argument signature.
pub struct Plan {
    pub def: Rc<FuncDef>,
    pub sig: Vec<Param>,
    pub scope: Scope,
    /// Already compiled by an earlier session.
    pub existing: Option<FuncId>,
}

pub struct Known {
    pub id: FuncId,
    pub ret: Ty,
    pub guards: Vec<Guard>,
}

pub type KnownMap = HashMap<(usize, Vec<Param>), Known>;

#[derive(Default)]
pub struct Session {
    pub plans: Vec<Plan>,
    pub index: HashMap<(usize, Vec<Param>), usize>,
    pub guards: HashSet<Guard>,
}

impl Session {
    pub fn plan(&mut self, def: &Rc<FuncDef>, sig: Vec<Param>, known: &KnownMap) -> usize {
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
        for (i, param) in (0u32..).zip(&key.1) {
            match *param {
                Param::Num(ty) => drop(scope.types.insert((false, i), ty)),
                Param::Seq(seq) => drop(scope.seqs.insert((false, i), seq)),
            }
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
    /// What is known of the objects in some of them.
    samples: Vec<methods::Samples>,
    /// The variables whose types on entry became part of the region, in that order.
    seeded: Vec<Key>,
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
        let (levels, samples) = (Vec::new(), Vec::new());
        let mut t = Typer { session, w, scope, known, strict, changed: false, levels, samples, seeded: Vec::new() };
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
                self.sample(&clause.target);
                let Some(which) = which else {
                    let made = self.level(clause, level, |t| t.fields(comp));
                    self.samples.pop();
                    return made;
                };
                let elt = self.level(clause, level, |t| t.expr(&comp.elt));
                self.samples.pop();
                let Some(elt) = elt? else { return Ok(()) };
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
        let body = def.body.parsed().ok_or(Reject)?;
        self.block(body)?;
        if !returns(body) {
            self.gives(Ty::Maybe)?;
        }
        if self.strict && self.scope.ret.is_none() { Err(Reject) } else { Ok(()) }
    }

    fn block(&mut self, body: &[Stmt]) -> Res<()> {
        body.iter().try_for_each(|s| self.stmt(s))
    }

    /// A statement that gives a variable a value of a known type, or that the interpreter runs.
    fn typed_or_rebound(
        &mut self,
        s: &Stmt,
        target: &Expr,
        value: &Expr,
        store: impl FnOnce(&mut Self) -> Res<()>,
    ) -> Res<()> {
        let target = std::slice::from_ref(target);
        if self.scope.callouts.contains(&addr(s)) {
            return self.rebind(s, target, value);
        }
        self.attempt(store).or_else(|Reject| self.rebind(s, target, value))
    }

    fn stmt(&mut self, s: &Stmt) -> Res<()> {
        match &s.kind {
            StmtKind::Assign(targets, value) => self.assign(s, targets, value),
            StmtKind::AugAssign(target @ Expr::Name(name), op, value) => {
                if self.gathers(name, *op)? {
                    if binds_expr(value) {
                        return Err(Reject);
                    }
                    self.changed |= self.scope.callouts.insert(addr(s));
                    return Ok(());
                }
                self.typed_or_rebound(s, target, value, |t| {
                    let ty = match (t.load(name)?, t.expr(value)?) {
                        (Some(a), Some(b)) => Some(bin_ty(*op, a, b, value)?),
                        _ => None,
                    };
                    t.store(name, ty)
                })
            }
            StmtKind::AugAssign(target @ Expr::Sub(seq, at), op, value) => self.tentative(s, |t| {
                if !t.is_item(target) && t.attempt(|t| t.aug_element(seq, at, (*op, value))).is_ok() {
                    return Ok(());
                }
                t.aug_attribute(target, *op, value)
            }),
            StmtKind::AugAssign(target @ Expr::Attr(..), op, value) => {
                self.tentative(s, |t| t.aug_attribute(target, *op, value))
            }
            StmtKind::AnnAssign(target @ Expr::Name(name), Some(value), _) => {
                self.typed_or_rebound(s, target, value, |t| {
                    let ty = t.expr(value)?;
                    t.store(name, ty)
                })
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
            StmtKind::Return(None) if self.scope.module_level => Err(Reject),
            StmtKind::Return(None) if self.scope.is_loop => Ok(()),
            StmtKind::Return(None) => self.gives(Ty::Maybe),
            StmtKind::Assert(cond, ..) if !self.w.interp.optimize => {
                self.tentative(s, |t| if t.scope.is_loop { t.expr(cond).map(drop) } else { Err(Reject) })
            }
            StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Pass
            | StmtKind::Assert(..)
            | StmtKind::AnnAssign(_, None, _)
            | StmtKind::Expr(Expr::Const(_)) => Ok(()),
            // What a loop returns needs no one type.
            StmtKind::Return(Some(value)) if self.scope.is_loop && !self.scope.module_level => {
                self.tentative(s, |t| t.expr(value).map(drop))
            }
            StmtKind::Return(Some(value)) if !self.scope.module_level => self.returned(value),
            StmtKind::Expr(call @ Expr::Call(callee, ..)) => self.tentative(s, |t| {
                if stores::act(call).is_some() {
                    t.act(call)
                } else if let Some(made) = t.object_call(call, methods::Use::Nothing) {
                    made.map(drop)
                } else if matches!(&**callee, Expr::Name(_)) {
                    // A call of a function for its effects, its result dropped.
                    t.expr(call).map(drop)
                } else {
                    Err(Reject)
                }
            }),
            StmtKind::Del(targets) if let [Expr::Sub(dict, key)] = targets.as_slice() => {
                self.tentative(s, |t| t.table_set(dict, key))
            }
            StmtKind::Expr(_) | StmtKind::AugAssign(..) | StmtKind::Raise(..) => {
                if mentions_line(self.scope, s) {
                    return Err(Reject);
                }
                self.callout(s)
            }
            _ => Err(Reject),
        }
    }

    /// `seq[at] op= value`, for a sequence that the region knows.
    fn aug_element(&mut self, seq: &Expr, at: &Expr, (op, value): (BinOp, &Expr)) -> Res<()> {
        if self.is_table(seq) {
            let (elem, ty) = (self.table_item(seq, at)?, self.expr(value)?);
            return match (elem, ty) {
                (Some(a), Some(b)) if bin_ty(op, a, b, value)? != a => Err(Reject),
                _ => Ok(()),
            };
        }
        let elem = self.items(seq)?;
        // A method that is part of the region could move the items of a row meanwhile.
        if matches!(seq, Expr::Sub(..)) && self.inlines(value) {
            return Err(Reject);
        }
        let ty = self.expr(value)?.map(|ty| bin_ty(op, elem, ty, value)).transpose()?;
        self.element(seq, at, ty)
    }

    /// The branches of a returned conditional count as returns of their own: in a recursive
    /// function one of them is what gives the other its type.
    fn returned(&mut self, value: &Expr) -> Res<()> {
        if let Expr::IfExp(cond, then, other) = value {
            self.expr(cond)?;
            self.returned(then)?;
            return self.returned(other);
        }
        self.expr(value)?.map_or(Ok(()), |ty| self.gives(ty))
    }

    /// Notes that the function returns a `ty`.
    fn gives(&mut self, ty: Ty) -> Res<()> {
        let known = self.scope.ret;
        let joined = known.map_or(Ok(ty), |known| known.join(ty))?;
        self.changed |= known != Some(joined);
        self.scope.ret = Some(joined);
        Ok(())
    }

    fn assign(&mut self, s: &Stmt, targets: &[Expr], value: &Expr) -> Res<()> {
        let names = || targets.iter().filter_map(|t| if let Expr::Name(name) = t { Some(name) } else { None });
        if names().count() == targets.len()
            && (names().all(|name| self.keeps(name)) || matches!(value, Expr::Name(name) if self.keeps(name)))
            && names().all(|name| self.keep(name).is_ok())
        {
            if binds_expr(value) {
                return Err(Reject);
            }
            let simple = matches!(targets, [_]) && !self.scope.callouts.contains(&addr(s));
            if !simple || self.attempt(|t| t.item(value)).is_err() {
                self.changed |= self.scope.callouts.insert(addr(s));
            }
            return Ok(());
        }
        if self.rebinds_seqs(targets)? {
            if binds_expr(value) {
                return Err(Reject);
            }
            match self.picks(s, targets, value) {
                Some(true) => {}
                // Whether the region indexes the variable may only come out later.
                None if !self.strict => {}
                _ => {
                    self.scope.picks.remove(&addr(s));
                    self.changed |= self.scope.callouts.insert(addr(s));
                }
            }
            return Ok(());
        }
        // Its targets may have turned out to be variables of the region since.
        if self.scope.callouts.contains(&addr(s)) {
            return self.rebind(s, targets, value);
        }
        if targets.iter().any(|t| matches!(t, Expr::Sub(..))) {
            return self.tentative(s, |t| match targets {
                [target] if t.is_item(target) || t.attempt(|t| t.set_elements(targets, value)).is_err() => {
                    t.set_attribute(target, value)
                }
                [_] => Ok(()),
                _ => t.set_elements(targets, value),
            });
        }
        if let [target @ Expr::Attr(..)] = targets {
            return self.tentative(s, |t| t.set_attribute(target, value));
        }
        self.attempt(|t| t.assign_names(targets, value)).or_else(|Reject| self.rebind(s, targets, value))
    }

    /// An assignment to items of sequences that the region knows.
    fn set_elements(&mut self, targets: &[Expr], value: &Expr) -> Res<()> {
        if let [Expr::Sub(dict, key)] = targets
            && self.is_table(dict)
        {
            self.item(value)?;
            return self.thing(key);
        }
        let nested = |target: &Expr| matches!(target, Expr::Sub(seq, _) if matches!(**seq, Expr::Sub(..)));
        // What a function does to one of them is undone if it cannot go on with the next.
        if self.scope.is_loop && targets.len() > 1 && targets.iter().any(nested) {
            return Err(Reject);
        }
        let ty = self.expr(value)?;
        targets.iter().try_for_each(|target| match target {
            Expr::Name(n) => self.store(n, ty),
            Expr::Sub(seq, at) => self.element(seq, at, ty),
            _ => Err(Reject),
        })
    }

    /// An assignment of numbers to variables, or of a tuple of them to variables and items of lists.
    fn assign_names(&mut self, targets: &[Expr], value: &Expr) -> Res<()> {
        if let ([Expr::Tuple(names)], Expr::Tuple(values)) = (targets, value)
            && names.len() == values.len()
        {
            if !settled(names) {
                return Err(Reject);
            }
            let tys = values.iter().map(|v| self.expr(v)).collect::<Res<Vec<_>>>()?;
            return names.iter().zip(tys).try_for_each(|(name, ty)| self.assign_name(name, ty));
        }
        if !targets.iter().all(|target| matches!(target, Expr::Name(_))) {
            return Err(Reject);
        }
        let ty = if let Some(popped) = self.popped(value) { Some(popped?) } else { self.expr(value)? };
        targets.iter().try_for_each(|target| self.assign_name(target, ty))
    }

    fn assign_name(&mut self, target: &Expr, ty: Option<Ty>) -> Res<()> {
        match target {
            Expr::Name(name) => self.store(name, ty),
            Expr::Sub(list, at) => self.element(list, at, ty),
            _ => Err(Reject),
        }
    }

    /// Leaves an assignment to the interpreter. A variable that is a number now has to stay one of
    /// its type; what is anything else stays in the interpreter's slot.
    fn rebind(&mut self, s: &Stmt, targets: &[Expr], value: &Expr) -> Res<()> {
        if !self.scope.is_loop || binds_expr(value) || targets.iter().any(binds_expr) {
            return Err(Reject);
        }
        let mut names = Vec::new();
        for target in targets {
            target_names(target, &mut |name| names.push(name));
        }
        if targets.iter().any(|target| mentions_line_expr(self.scope, target)) || mentions_line_expr(self.scope, value)
        {
            return Err(Reject);
        }
        for name in names {
            let key = self.key(name).ok_or(Reject)?;
            if self.scope.seqs.contains_key(&key) || self.scope.kept.contains(&key) {
                continue;
            }
            let held = self.w.value(key).ok_or(Reject)?;
            let number = Ty::of(held).filter(|ty| !ty.text());
            let sequence = number.is_none() && Seq::of(held).is_some();
            if let Some(ty) = self.scope.types.get(&key).copied().or(number) {
                self.store(name, Some(ty))?;
                self.scope.rereads.insert(addr(s));
            } else if !sequence || self.strict {
                self.keep_key(key)?;
            }
        }
        if self.scope.callouts.contains(&addr(s)) {
            return Ok(());
        }
        let native = match targets {
            _ if matches!(s.kind, StmtKind::AugAssign(..)) => false,
            [Expr::Name(name)] => self.keeps(name) && self.attempt(|t| t.item(value)).is_ok(),
            [Expr::Tuple(names)] => self.unpacks(names, value),
            _ => false,
        };
        let way = if native { &mut self.scope.unpacks } else { &mut self.scope.callouts };
        self.changed |= way.insert(addr(s));
        Ok(())
    }

    /// Whether native code can take `value` apart for these targets.
    fn unpacks(&mut self, names: &[Expr], value: &Expr) -> bool {
        if names.len() > ITEM || !names.iter().all(|name| matches!(name, Expr::Name(_))) {
            return false;
        }
        match (value, self.present(value)) {
            (Expr::Tuple(values), _) => values.len() == names.len() && self.attempt(|t| t.thing(value)).is_ok(),
            (_, Some(Value::Tuple(_) | Value::List(_))) => self.attempt(|t| t.part(value)).is_ok(),
            _ => false,
        }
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
        match self.attempt(pass) {
            Ok(()) => Ok(()),
            Err(Reject) if self.scope.is_loop && !binds(s) && !mentions_line(self.scope, s) => {
                self.scope.callouts.insert(key);
                self.changed = true;
                Ok(())
            }
            Err(reject) => Err(reject),
        }
    }

    /// Runs `pass`. The region depends on nothing that one which fails came across.
    fn attempt<T>(&mut self, pass: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        let (plans, guards, seeded) = (self.session.plans.len(), self.session.guards.clone(), self.seeded.len());
        let result = pass(self);
        if result.is_err() {
            self.session.truncate(plans);
            self.session.guards = guards;
            self.unseed(seeded);
        }
        result
    }

    /// Whether an assignment only rebinds sequence variables (the interpreter runs it). Those that
    /// turn out not to be indexed natively anywhere in the region stay in the interpreter's slots.
    fn rebinds_seqs(&mut self, targets: &[Expr]) -> Res<bool> {
        let mut all = self.scope.is_loop;
        for target in targets {
            let Expr::Name(name) = target else { return Ok(false) };
            let Some(key) = seq_key(name.var.get()) else { return Ok(false) };
            if self.scope.seqs.contains_key(&key) {
                continue;
            }
            // Never a string that the region can hold in a variable of its own: its type there may
            // only come out later.
            let rebinds = |value: &Value| Ty::held(value).is_none() && Seq::of(value).is_some();
            let seq = self.w.value(key).is_some_and(rebinds);
            all &= seq;
            if seq && self.strict {
                self.keep(name)?;
            }
        }
        Ok(all)
    }

    /// Whether native code does `name = rows[at]` for a list that the region indexes. `None` as long
    /// as the region has no use for the variable.
    fn picks(&mut self, s: &Stmt, targets: &[Expr], value: &Expr) -> Option<bool> {
        let ([Expr::Name(name)], Expr::Sub(rows, _)) = (targets, value) else { return Some(false) };
        if self.scope.callouts.contains(&addr(s)) || !matches!(**rows, Expr::Name(_)) {
            return Some(false);
        }
        match seq_key(name.var.get()).and_then(|key| self.scope.seqs.get(&key)) {
            None => return None,
            Some(Seq::List(_)) => {}
            Some(_) => return Some(false),
        }
        if !matches!(self.attempt(|t| t.row(value)), Ok(Row::List(_))) {
            return Some(false);
        }
        self.changed |= self.scope.picks.insert(addr(s));
        Some(true)
    }

    /// Indexes a variable natively that a loop over a list of lists binds.
    fn row_of(&mut self, key: Key) -> Option<Seq> {
        let seq = Seq::of(self.w.value(key)?)?;
        if !matches!(seq, Seq::List(_)) || !self.scope.rows.contains(&key) {
            return None;
        }
        self.scope.kept.remove(&key);
        self.scope.seqs.insert(key, seq);
        self.changed = true;
        Some(seq)
    }

    /// The sequence `name` refers to, fixed by its value when the region is compiled.
    fn seq(&mut self, name: &Name) -> Res<Seq> {
        let Binding::Outer(var) = binding(&self.levels, name.var.get())? else { return Err(Reject) };
        let key = seq_key(var).ok_or(Reject)?;
        let known = self.scope.seqs.get(&key).copied();
        if let Some(seq) = known.filter(|seq| !seq.is_loose()) {
            return Ok(seq);
        }
        if known.is_none() && self.scope.kept.contains(&key) {
            return self.row_of(key).ok_or(Reject);
        }
        if known.is_none() && !self.free(key) {
            return Err(Reject);
        }
        let Some(seq) = self.w.value(key).and_then(Seq::of) else { return known.ok_or(Reject) };
        self.scope.seqs.insert(key, seq);
        self.changed = true;
        Ok(seq)
    }

    /// Whether a variable means nothing to the region yet.
    fn free(&self, key: Key) -> bool {
        let Scope { is_loop, types, entry, kept, lines, .. } = &self.scope;
        *is_loop
            && !types.contains_key(&key)
            && !entry.contains_key(&key)
            && !kept.contains(&key)
            && !lines.contains(&key)
    }

    /// The element type of a list subscripted by `target`.
    fn list(&mut self, target: &Expr) -> Res<Ty> {
        match target {
            Expr::Name(n) => match self.seq(n)? {
                Seq::List(ty) => Ok(ty),
                _ => Err(Reject),
            },
            _ => Err(Reject),
        }
    }

    /// The kind of `rows[at]`.
    fn row(&mut self, target: &Expr) -> Res<Row> {
        let Expr::Sub(rows, at) = target else { return Err(Reject) };
        let Expr::Name(name) = &**rows else { return Err(Reject) };
        let Seq::Rows(row) = self.seq(name)? else { return Err(Reject) };
        self.index(at)?;
        Ok(row)
    }

    /// The type of the elements of a list or a row.
    fn items(&mut self, target: &Expr) -> Res<Ty> {
        match target {
            Expr::Sub(..) => match self.row(target)? {
                Row::List(ty) => Ok(ty),
                Row::Str => Err(Reject),
            },
            _ => self.list(target),
        }
    }

    /// Whether `e` calls a method that is part of the region.
    fn inlines(&mut self, e: &Expr) -> bool {
        let mut found = false;
        visit(e, &mut |e| found |= matches!(e, Expr::Call(..)) && self.object_call(e, methods::Use::Number).is_some());
        found
    }

    /// `target[at] = <ty>`: the element type must stay the same.
    fn element(&mut self, target: &Expr, at: &Expr, ty: Option<Ty>) -> Res<()> {
        let elem = self.items(target)?;
        self.index(at)?;
        match ty {
            Some(ty) if ty != elem => Err(Reject),
            _ => self.known(ty).map(|_| ()),
        }
    }

    fn index(&mut self, at: &Expr) -> Res<()> {
        if self.expr(at)?.is_some_and(|t| !t.int_like()) { Err(Reject) } else { Ok(()) }
    }

    /// A comparison of numbers or characters, or with what a container holds.
    fn compared(&mut self, first: &Expr, rest: &[(CmpOp, Expr)]) -> Res<Option<Ty>> {
        if let [(CmpOp::Eq | CmpOp::Ne, other)] = rest
            && self.line_eq(first, other)
        {
            return Ok(Some(Ty::Bool));
        }
        if let [(op @ (CmpOp::In | CmpOp::NotIn | CmpOp::Is | CmpOp::IsNot), other)] = rest {
            return self.lookup(first, *op, other);
        }
        let mut left = self.operand(first)?;
        let mut known = left.is_some();
        for (op, operand) in rest {
            let right = self.operand(operand)?;
            if let (Some(a), Some(b)) = (left, right)
                && !comparable(*op, a, b)
            {
                return Err(Reject);
            }
            known &= right.is_some();
            left = right;
        }
        Ok(known.then_some(Ty::Bool))
    }

    /// A comparison of strings, or of what is or is not `None` or the same object.
    fn compare_whole(&mut self, e: &Expr, first: &Expr, rest: &[(CmpOp, Expr)]) -> Res<Ty> {
        let [(op, second)] = rest else { return Err(Reject) };
        if !self.scope.is_loop || matches!(op, CmpOp::In | CmpOp::NotIn) {
            return Err(Reject);
        }
        let now = |e: &Expr| if let Expr::Const(value) = e { Some(value.clone()) } else { self.present(e) };
        let known = match (now(first), now(second)) {
            (Some(Value::Str(_)), Some(Value::Str(_))) => !matches!(op, CmpOp::Is | CmpOp::IsNot),
            (Some(Value::Instance(_)), Some(Value::Instance(_))) => matches!(op, CmpOp::Is | CmpOp::IsNot),
            (Some(_), _) if matches!(second, Expr::Const(Value::None)) => matches!(op, CmpOp::Is | CmpOp::IsNot),
            _ => false,
        };
        if !known {
            return Err(Reject);
        }
        self.part(first)?;
        self.part(second)?;
        self.changed |= self.scope.wholes.insert(addr(e));
        Ok(Ty::Bool)
    }

    /// A comparison operand, which may also be a constant character that is not ASCII.
    fn operand(&mut self, e: &Expr) -> Res<Option<Ty>> {
        match e {
            Expr::Const(Value::Str(s)) if s.chars().count() == 1 => Ok(Some(Ty::Char)),
            _ => self.expr(e),
        }
    }

    /// `x in container` or `x is None`, where `x` is a string of at most one character.
    fn line_eq(&self, first: &Expr, other: &Expr) -> bool {
        match (first, other) {
            (Expr::Name(name), Expr::Const(Value::Str(_))) | (Expr::Const(Value::Str(_)), Expr::Name(name)) => {
                self.is_line(name)
            }
            _ => false,
        }
    }

    fn lookup(&mut self, x: &Expr, op: CmpOp, other: &Expr) -> Res<Option<Ty>> {
        if matches!(op, CmpOp::In | CmpOp::NotIn)
            && let Expr::Const(Value::Str(_)) = x
            && let Expr::Name(name) = other
            && self.is_line(name)
        {
            return Ok(Some(Ty::Bool));
        }
        if matches!(op, CmpOp::In | CmpOp::NotIn)
            && let Ok(found) = self.contained(x, other)
        {
            return Ok(found);
        }
        let ty = self.expr(x)?;
        if matches!(op, CmpOp::Is | CmpOp::IsNot) {
            return if matches!(other, Expr::Const(Value::None)) { Ok(ty.map(|_| Ty::Bool)) } else { Err(Reject) };
        }
        let Some(ty) = ty else { return Ok(None) };
        if !ty.text() {
            return Err(Reject);
        }
        if let Ok((found, guard)) = self.w.members(other) {
            self.session.guards.extend(guard);
            return if ty == Ty::Char || !found.text { Ok(Some(Ty::Bool)) } else { Err(Reject) };
        }
        match other {
            Expr::Name(name) if ty == Ty::Char && self.seq(name)? == Seq::Str => Ok(Some(Ty::Bool)),
            _ => Err(Reject),
        }
    }

    /// A loop or `if` test: native when possible, otherwise evaluated by the interpreter.
    fn test(&mut self, cond: &Expr) -> Res<()> {
        let key = addr(cond);
        if self.scope.tests.contains(&key) {
            return Ok(());
        }
        let (plans, guards, seeded) = (self.session.plans.len(), self.session.guards.clone(), self.seeded.len());
        match self.cond(cond) {
            Ok(()) => Ok(()),
            Err(Reject) if self.scope.is_loop && !binds_expr(cond) && !mentions_line_expr(self.scope, cond) => {
                self.session.truncate(plans);
                self.session.guards = guards;
                self.unseed(seeded);
                self.scope.tests.insert(key);
                self.changed = true;
                Ok(())
            }
            Err(reject) => Err(reject),
        }
    }

    /// An expression that only has to be true or false.
    fn cond(&mut self, e: &Expr) -> Res<()> {
        match e {
            Expr::Name(name) if self.is_line(name) => Ok(()),
            Expr::Name(name) if !self.holds_text(name) && self.store_of(e).is_ok() => Ok(()),
            Expr::Unary(UnaryOp::Not, a) => self.cond(a),
            Expr::And(a, b) | Expr::Or(a, b) => {
                self.cond(a)?;
                self.cond(b)
            }
            _ => self.expr(e).map(drop),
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
        self.keep_key(self.key(name).ok_or(Reject)?)
    }

    fn keep_key(&mut self, key: Key) -> Res<()> {
        if !self.scope.is_loop
            || self.scope.types.contains_key(&key)
            || self.scope.seqs.contains_key(&key)
            || self.scope.lines.contains(&key)
            || matches!(self.w.value(key), None | Some(Value::Cell(_)))
        {
            return Err(Reject);
        }
        self.changed |= self.scope.kept.insert(key);
        Ok(())
    }

    /// Whether `name op= value` adds to a string that is longer than a region keeps in a variable.
    /// The interpreter does that then, in its own slot.
    fn gathers(&mut self, name: &Name, op: BinOp) -> Res<bool> {
        let Some(key) = self.key(name).filter(|_| self.scope.is_loop) else { return Ok(false) };
        if self.scope.kept.contains(&key) {
            return Ok(true);
        }
        let text =
            matches!(self.w.value(key), Some(Value::Str(_))) || self.scope.types.get(&key).is_some_and(|ty| ty.text());
        if op != BinOp::Add || !text || self.scope.seqs.contains_key(&key) {
            return Ok(false);
        }
        self.scope.types.remove(&key);
        self.scope.entry.remove(&key);
        self.keep(name)?;
        Ok(true)
    }

    /// Whether the region has a string of at most one character in `name`, rather than one that it
    /// goes over.
    fn holds_text(&self, name: &Name) -> bool {
        let Ok(Binding::Outer(var)) = binding(&self.levels, name.var.get()) else { return true };
        let Some(key) = self.key_of(var) else { return false };
        if self.scope.seqs.contains_key(&key) || self.scope.kept.contains(&key) || self.scope.lines.contains(&key) {
            return false;
        }
        self.scope.types.get(&key).copied().or_else(|| self.w.value(key).and_then(Ty::held)).is_some_and(Ty::text)
    }

    /// Leaves out the variables that only an expression the interpreter evaluates reads.
    fn unseed(&mut self, from: usize) {
        for key in self.seeded.drain(from..) {
            self.scope.types.remove(&key);
            self.scope.entry.remove(&key);
        }
    }

    fn bind(&mut self, target: &Expr, item: Item<Elem>) -> Res<()> {
        targets(target, item, &mut |name, elem| match elem {
            Elem::Num(ty) => self.store(name, Some(ty)),
            Elem::Any => {
                let key = self.key(name).ok_or(Reject)?;
                self.changed |= self.scope.rows.insert(key);
                if matches!(self.scope.seqs.get(&key), Some(Seq::List(_))) { Ok(()) } else { self.keep(name) }
            }
            Elem::Line => self.bind_line(name),
        })
    }

    fn bind_line(&mut self, name: &Name) -> Res<()> {
        let key = self.key(name).ok_or(Reject)?;
        if self.scope.types.contains_key(&key)
            || self.scope.kept.contains(&key)
            || self.scope.seqs.contains_key(&key)
            || self.w.shares(key)
        {
            return Err(Reject);
        }
        self.changed |= self.scope.lines.insert(key);
        Ok(())
    }

    fn is_line(&self, name: &Name) -> bool {
        self.key(name).is_some_and(|key| self.scope.lines.contains(&key))
    }

    fn seed(&mut self, key: Key) -> Res<()> {
        if self.scope.kept.contains(&key) || self.scope.seqs.contains_key(&key) || self.scope.lines.contains(&key) {
            return Err(Reject);
        }
        if !self.scope.is_loop || self.scope.entry.contains_key(&key) {
            return Ok(());
        }
        let ty = match self.w.value(key) {
            Some(Value::Undef) => None,
            Some(v) => Some(Ty::held(v).ok_or(Reject)?),
            None => return Err(Reject),
        };
        self.seeded.push(key);
        self.scope.entry.insert(key, ty);
        if let Some(ty) = ty {
            self.scope.types.insert(key, ty);
        }
        Ok(())
    }

    fn load(&mut self, name: &Name) -> Res<Option<Ty>> {
        let var = match binding(&self.levels, name.var.get())? {
            Binding::Item(Elem::Num(ty)) => return Ok(Some(ty)),
            Binding::Item(Elem::Any | Elem::Line) => return Err(Reject),
            Binding::Outer(var) => var,
        };
        let Some(key) = self.key_of(var) else {
            let Var::Global(slot) = var else { return Err(Reject) };
            return self.w.constant(slot).and_then(Ty::held).map(Some).ok_or(Reject);
        };
        if self.scope.lines.contains(&key) {
            return Err(Reject);
        }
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
        let old = self.scope.types.get(&key).copied();
        let joined = old.map_or(Ok(ty), |old| old.join(ty))?;
        if old != Some(joined) {
            self.scope.types.insert(key, joined);
            self.changed = true;
        }
        Ok(())
    }

    const fn known(&self, ty: Option<Ty>) -> Res<Option<Ty>> {
        if ty.is_none() && self.strict { Err(Reject) } else { Ok(ty) }
    }

    fn expr(&mut self, expr: &Expr) -> Res<Option<Ty>> {
        let ty = match expr {
            Expr::Const(value) => Some(const_ty(value)?),
            Expr::Name(name) => self.load(name)?,
            Expr::Bin(op, lhs, rhs) => match (self.expr(lhs)?, self.expr(rhs)?) {
                (Some(left), Some(right)) => Some(bin_ty(*op, left, right, rhs)?),
                _ => None,
            },
            Expr::Unary(op, operand) => self.expr(operand)?.map(|ty| unary_ty(*op, ty)).transpose()?,
            Expr::And(lhs, rhs) | Expr::Or(lhs, rhs) => join(self.expr(lhs)?, self.expr(rhs)?)?,
            Expr::IfExp(cond, then, other) => {
                self.cond(cond)?;
                join(self.expr(then)?, self.expr(other)?)?
            }
            Expr::Compare(first, rest) => match self.attempt(|t| t.compared(first, rest)) {
                Ok(ty) => ty,
                Err(Reject) => self.compare_whole(expr, first, rest).map(Some)?,
            },
            Expr::Sub(..) if self.is_item(expr) => Some(self.number(expr)?),
            Expr::Sub(target, at) => match self.attempt(|t| t.subscript(target, at)) {
                Ok(ty) => ty,
                Err(Reject) => Some(self.number(expr)?),
            },
            Expr::Call(..) if let Some(get) = stores::get(expr).filter(|(dict, ..)| self.is_table(dict)) => {
                self.table_get(get)?
            }
            Expr::Call(callee, args, _) => match self.object_call(expr, methods::Use::Number) {
                Some(made) => made?,
                None => self.call(callee, args)?,
            },
            Expr::Attr(..) => Some(self.number(expr)?),
            _ => return Err(Reject),
        };
        self.known(ty)
    }

    /// `target[at]`, for a sequence that the region knows.
    fn subscript(&mut self, target: &Expr, at: &Expr) -> Res<Option<Ty>> {
        if self.is_table(target) {
            return self.table_item(target, at);
        }
        let elem = match target {
            Expr::Name(name) if let Some((_, ty)) = self.w.const_tuple(name) => ty,
            Expr::Name(name) if self.seq(name).is_ok_and(|seq| seq == Seq::Str) => Ty::Char,
            Expr::Sub(..) if self.row(target)? == Row::Str => Ty::Char,
            _ => self.items(target)?,
        };
        self.index(at)?;
        Ok(Some(elem))
    }

    fn call(&mut self, f: &Expr, args: &[Arg]) -> Res<Option<Ty>> {
        if let [Arg::Pos(Expr::Comp(comp))] = args {
            return self.reduction(f, comp);
        }
        if let Expr::Attr(text, attr) = f
            && matches!(&*attr.id, "startswith" | "endswith")
            && let Expr::Name(name) = &**text
            && self.is_line(name)
        {
            let [Arg::Pos(Expr::Const(Value::Str(_)))] = args else { return Err(Reject) };
            return Ok(Some(Ty::Bool));
        }
        if let [Arg::Pos(Expr::Name(n))] = args
            && self.w.is_len(f)
            && self.is_line(n)
        {
            self.guard(f)?;
            return Ok(Some(Ty::Int));
        }
        if let [Arg::Pos(Expr::Name(n))] = args
            && self.w.is_len(f)
        {
            self.guard(f)?;
            if self.holds_text(n) {
                return match self.load(n)? {
                    Some(Ty::Char) => Ok(Some(Ty::Int)),
                    Some(_) => Err(Reject),
                    None => Ok(None),
                };
            }
            let [Arg::Pos(of)] = args else { return Err(Reject) };
            self.store_of(of)?;
            return Ok(Some(Ty::Int));
        }
        if let [Arg::Pos(row @ Expr::Sub(..))] = args
            && self.w.is_len(f)
            && self.attempt(|t| t.row(row)).is_ok()
        {
            self.guard(f)?;
            return Ok(Some(Ty::Int));
        }
        if let Some((text, method)) = text_method(f, args) {
            let ty = if matches!(method, "lower" | "upper") {
                Ty::Char
            } else {
                Members::named(method).map(|_| Ty::Bool)?
            };
            return match self.expr(text)? {
                Some(Ty::Char) => Ok(Some(ty)),
                Some(_) => Err(Reject),
                None => Ok(None),
            };
        }
        match self.guard(f)? {
            Callee::Func(def) => {
                let sig = arranged(&def, args, |e| self.param(e))?;
                let Some(sig) = sig.into_iter().collect::<Option<Vec<_>>>() else { return Ok(None) };
                if sig.iter().any(|param| matches!(param, Param::Seq(Seq::List(_) | Seq::Rows(_)))) {
                    self.scope.passes.insert(addr(f));
                }
                let i = self.session.plan(&def, sig, self.known);
                Ok(self.session.plans.get(i).and_then(|p| p.scope.ret))
            }
            other => {
                let ty = |arg: &Arg| if let Arg::Pos(e) = arg { self.expr(e) } else { Err(Reject) };
                let tys: Option<Vec<_>> = args.iter().map(ty).collect::<Res<_>>()?;
                tys.map_or(Ok(None), |tys| call_ty(&other, &tys))
            }
        }
    }
}

impl Typer<'_, '_> {
    /// What a function gets for an argument: the list or string that a variable or a row is, or else
    /// a number.
    fn param(&mut self, e: &Expr) -> Res<Option<Param>> {
        let seq = match e {
            Expr::Name(name) if !self.holds_text(name) => self.attempt(|t| t.seq(name)).ok(),
            Expr::Sub(..) => self.attempt(|t| t.row(e)).ok().map(|row| match row {
                Row::List(ty) => Seq::List(ty),
                Row::Str => Seq::Str,
            }),
            _ => None,
        };
        match seq.and_then(Param::passed) {
            Some(param) => Ok(Some(param)),
            None => Ok(self.expr(e)?.map(Param::Num)),
        }
    }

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
        self.scope.emits = !matches!(comp.kind, CompKind::List | CompKind::Gen)
            || fields.len() > 1
            || matches!(comp.elt, Expr::Tuple(_));
        for field in fields {
            if let Expr::Name(name) = field
                && matches!(binding(&self.levels, name.var.get())?, Binding::Item(Elem::Any))
            {
                self.scope.emits = true;
                continue;
            }
            if self.whole(field)? || self.expr(field)?.is_some_and(Ty::text) {
                self.scope.emits = true;
            }
        }
        Ok(())
    }

    /// What a `for` statement in the region or a reduced generator expression goes over: its items,
    /// and whether there certainly are any. A statement holds the sequences, since its body can
    /// bind their names to others. The iterable is evaluated in the enclosing scope.
    fn source(&mut self, iter: &Expr, hold: bool) -> Res<(Item<Elem>, bool)> {
        let one = |ty| Item::One(Elem::Num(ty));
        // Nothing in a function can resize a list or bind the name of one to another.
        let hold = hold && self.scope.is_loop;
        let (f, args) = match iter {
            Expr::Name(name) if let Some((_, ty)) = self.w.const_tuple(name) => return Ok((one(ty), true)),
            Expr::Name(name) if !self.keeps(name) => {
                let item = match self.seq(name)? {
                    Seq::List(ty) => one(ty),
                    Seq::Dict(key, _) => Item::One(key),
                    Seq::Str => one(Ty::Char),
                    Seq::Rows(_) => Item::One(Elem::Any),
                    Seq::Items if hold => Item::One(Elem::Any),
                    Seq::Items | Seq::Table(_) | Seq::Set => return Err(Reject),
                };
                self.hold(iter, hold);
                return Ok((item, false));
            }
            Expr::Name(_) | Expr::Attr(..) | Expr::Sub(..) if hold => {
                self.taken(iter)?;
                self.hold(iter, hold);
                return Ok((Item::One(Elem::Any), false));
            }
            Expr::Tuple(_) | Expr::List(_) => {
                let part = |(_, ty)| one(ty);
                let item = match literal(iter)? {
                    Item::One(column) => part(column),
                    Item::Many(columns) => {
                        let part = |column| if let Item::One(column) = column { Ok(part(column)) } else { Err(Reject) };
                        Item::Many(columns.into_iter().map(part).collect::<Res<_>>()?)
                    }
                };
                return Ok((item, true));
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
        (Some(x), Some(y)) => x.join(y).map(Some),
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
        StmtKind::Return(Some(value)) => binds_expr(value),
        StmtKind::Raise(a, b) => [a, b].into_iter().flatten().any(binds_expr),
        StmtKind::Assert(a, b, _) => [Some(a), b.as_ref()].into_iter().flatten().any(binds_expr),
        StmtKind::Del(targets) => targets.iter().any(|t| target_binds(t) || binds_expr(t)),
        _ => true,
    }
}

fn mentions_line(scope: &Scope, stmt: &Stmt) -> bool {
    let hit = |expr: &Expr| mentions_line_expr(scope, expr);
    match &stmt.kind {
        StmtKind::Assign(targets, value) => targets.iter().any(hit) || hit(value),
        StmtKind::AnnAssign(target, Some(value), _) | StmtKind::AugAssign(target, _, value) => {
            hit(target) || hit(value)
        }
        StmtKind::Return(Some(value)) | StmtKind::Expr(value) => hit(value),
        StmtKind::Assert(cond, msg, _) => hit(cond) || msg.as_ref().is_some_and(hit),
        StmtKind::Del(targets) => targets.iter().any(hit),
        StmtKind::Raise(exc, cause) => exc.as_ref().is_some_and(hit) || cause.as_ref().is_some_and(hit),
        _ => false,
    }
}

fn mentions_line_expr(scope: &Scope, expr: &Expr) -> bool {
    let mut found = false;
    visit(expr, &mut |expr| {
        if let Expr::Name(name) = expr {
            let key = match name.var.get() {
                Var::Local(slot) => Some((false, slot)),
                Var::Global(slot) if scope.module_level => Some((true, slot)),
                _ => None,
            };
            found |= key.is_some_and(|key| scope.lines.contains(&key));
        }
    });
    found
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
/// `module` has those of the first `count` ones that start at `first`.
pub fn constant_globals(module: &Module, first: usize, count: usize) -> Vec<bool> {
    let count = count.saturating_sub(first);
    let index = |slot| index(slot).wrapping_sub(first);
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
            StmtKind::Import(names, _) => names.iter().for_each(|(_, n, _)| mark(n)),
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
        StmtKind::Match(subject, cases) => {
            count_expr(subject, f);
            for case in cases {
                // What a pattern evaluates are names, attributes and constants.
                case.pattern.walk(&mut |part| part.name().into_iter().for_each(&mut *f));
                case.guard.iter().for_each(|guard| count_expr(guard, f));
                count_block(&case.body, f);
            }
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
        StmtKind::Import(names, _) => names.iter().for_each(|(_, n, _)| f(n)),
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
