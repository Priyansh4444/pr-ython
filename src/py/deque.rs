//! `collections.deque`, following `Modules/_collectionsmodule.c`.

use super::ast::BinOp;
use super::builtins::{Kw, expect_int, no_kw, positional, search as find, take_kw};
use super::interp::{Ex, Interp, Iter, R, int_like, unsupported};
use super::modules::exact_args;
use super::objects::Obj;
use super::value::{ExcKind, Value, repr_separator, same_or_eq};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt::Write;
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct Deque {
    pub items: VecDeque<Value>,
    pub maxlen: Option<usize>,
    /// How often the items moved, which ends the loops over them.
    changes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Deque {
    pub const fn empty(maxlen: Option<usize>) -> Self {
        Self { items: VecDeque::new(), maxlen, changes: 0 }
    }

    const fn changed(&mut self) {
        self.changes = self.changes.wrapping_add(1);
    }

    /// Adds an item at an end, pushing one out at the other of a full deque.
    pub fn push(&mut self, item: Value, side: Side) {
        self.changed();
        if self.maxlen == Some(self.items.len()) {
            let other = if side == Side::Left { self.items.pop_back() } else { self.items.pop_front() };
            if other.is_none() {
                return;
            }
        }
        match side {
            Side::Left => self.items.push_front(item),
            Side::Right => self.items.push_back(item),
        }
    }

    /// Removes an item from an end, if there is one.
    pub fn take(&mut self, side: Side) -> Option<Value> {
        let item = if side == Side::Left { self.items.pop_front() } else { self.items.pop_back() };
        if item.is_some() {
            self.changed();
        }
        item
    }

    fn rotate(&mut self, steps: i64) {
        let Ok(len) = i64::try_from(self.items.len()) else { return };
        if len <= 1 {
            return;
        }
        if let Some(steps) = steps.checked_rem_euclid(len).and_then(|steps| usize::try_from(steps).ok()) {
            self.items.rotate_right(steps);
        }
        self.changed();
    }

    fn insert(&mut self, index: i64, item: Value) -> R<()> {
        let len = self.items.len();
        if self.maxlen == Some(len) {
            return Err(Interp::exc(ExcKind::IndexError, "deque already at its maximum size"));
        }
        let offset = usize::try_from(index.unsigned_abs()).unwrap_or(usize::MAX).min(len);
        self.items.insert(if index < 0 { len.saturating_sub(offset) } else { offset }, item);
        self.changed();
        Ok(())
    }

    fn delete(&mut self, position: usize) {
        self.items.remove(position);
        self.changed();
    }

    pub fn repr_into(&self, out: &mut String, depth: usize) {
        out.push_str("deque([");
        for (index, item) in self.items.iter().enumerate() {
            repr_separator(index, out);
            item.repr_into(out, depth);
        }
        out.push(']');
        self.repr_end(out);
    }

    /// What follows the items of a deque on display.
    pub fn repr_end(&self, out: &mut String) {
        if let Some(maxlen) = self.maxlen {
            let _ = write!(out, ", maxlen={maxlen}");
        }
        out.push(')');
    }
}

/// Where a loop over a deque is.
pub struct Cursor {
    deque: Rc<Obj>,
    changes: u64,
    passed: usize,
    backwards: bool,
}

impl Cursor {
    pub fn next(&mut self) -> R<Option<Value>> {
        let Obj::Deque(deque) = &*self.deque else { return Ok(None) };
        let deque = deque.borrow();
        if deque.changes != self.changes {
            return Err(Interp::exc(ExcKind::RuntimeError, "deque mutated during iteration"));
        }
        let item =
            if self.backwards { deque.items.iter().rev().nth(self.passed) } else { deque.items.get(self.passed) };
        self.passed = self.passed.saturating_add(usize::from(item.is_some()));
        Ok(item.cloned())
    }

    pub const fn type_name(&self) -> &'static str {
        if self.backwards { "collections._deque_reverse_iterator" } else { "collections._deque_iterator" }
    }

    pub fn remaining(&self) -> usize {
        self.passed.abs_diff(of(&self.deque).map_or(self.passed, |deque| deque.borrow().items.len()))
    }
}

const fn of(object: &Obj) -> Option<&RefCell<Deque>> {
    if let Obj::Deque(deque) = object { Some(deque) } else { None }
}

pub fn deque(value: &Value) -> Option<&RefCell<Deque>> {
    if let Value::Obj(object) = value { of(object) } else { None }
}

pub fn iter(value: &Value, backwards: bool) -> Option<Iter> {
    let Value::Obj(object) = value else { return None };
    let changes = of(object)?.borrow().changes;
    Some(Iter::Deque(Cursor { deque: object.clone(), changes, passed: 0, backwards }))
}

pub fn wrap(deque: Deque) -> Value {
    Value::Obj(Rc::new(Obj::Deque(RefCell::new(deque))))
}

pub fn construct(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > 2 {
        return unsupported("deque() with these arguments");
    }
    let mut args = args.into_iter();
    let items = args.next().or_else(|| take_kw(&mut kw, "iterable"));
    let maxlen = args.next().or_else(|| take_kw(&mut kw, "maxlen"));
    no_kw(&kw, "deque")?;
    let maxlen = match maxlen {
        None | Some(Value::None) => None,
        Some(Value::BigInt(_)) => return unsupported("deque maxlen outside the machine integer range"),
        Some(value) => {
            let Some(maxlen) = int_like(&value) else { return Err(Interp::type_error("an integer is required")) };
            let maxlen =
                usize::try_from(maxlen).map_err(|_| Interp::exc(ExcKind::ValueError, "maxlen must be non-negative"))?;
            Some(maxlen)
        }
    };
    let deque = RefCell::new(Deque::empty(maxlen));
    if let Some(items) = items {
        extend(interp, &deque, &items, Side::Right)?;
    }
    Ok(wrap(deque.into_inner()))
}

/// Adds the items one at a time: those before an error stay, and a generator sees the others.
fn extend(interp: &mut Interp, target: &RefCell<Deque>, items: &Value, side: Side) -> R<()> {
    if deque(items).is_some_and(|source| std::ptr::eq(source, target)) {
        let items = target.borrow().items.clone();
        let mut target = target.borrow_mut();
        for item in items {
            target.push(item, side);
        }
        return Ok(());
    }
    let mut items = interp.item_stream(items)?;
    while let Some(item) = items.next(interp)? {
        target.borrow_mut().push(item, side);
    }
    Ok(())
}

/// `a + b` and the operators `CPython` is left to answer.
pub fn binop(interp: &mut Interp, op: BinOp, left: &Value, right: &Value) -> R<Value> {
    let (BinOp::Add, Some(first), Some(_)) = (op, deque(left), deque(right)) else {
        let repeats = |value: &Value| matches!(value, Value::Int(_) | Value::Bool(_) | Value::BigInt(_));
        let error = super::interp::sequence_error(op, left, right).filter(|_| !repeats(left) && !repeats(right));
        return error.map_or_else(|| unsupported("deque operator"), Err);
    };
    let sum = RefCell::new(first.borrow().clone());
    extend(interp, &sum, right, Side::Right)?;
    Ok(wrap(sum.into_inner()))
}

/// `target += items`.
pub fn add_to(interp: &mut Interp, target: &RefCell<Deque>, items: &Value) -> R<()> {
    extend(interp, target, items, Side::Right)
}

fn position(index: &Value, len: usize) -> R<usize> {
    let Some(index) = int_like(index) else {
        return Err(match index {
            Value::BigInt(_) => Interp::exc(ExcKind::IndexError, "cannot fit 'int' into an index-sized integer"),
            Value::Instance(_) => Ex::Unsupported("deque index with __index__".into()),
            _ => Interp::type_error(format!("sequence index must be integer, not '{}'", index.type_name())),
        });
    };
    usize::try_from(index.unsigned_abs())
        .ok()
        .and_then(|offset| if index < 0 { len.checked_sub(offset) } else { Some(offset) })
        .filter(|position| *position < len)
        .ok_or_else(|| Interp::exc(ExcKind::IndexError, "deque index out of range"))
}

pub fn get(deque: &RefCell<Deque>, index: &Value) -> R<Value> {
    let deque = deque.borrow();
    let position = position(index, deque.items.len())?;
    deque.items.get(position).cloned().ok_or_else(|| Ex::Unsupported("invalid deque index".into()))
}

pub fn set(deque: &RefCell<Deque>, index: &Value, value: Value) -> R<()> {
    let mut deque = deque.borrow_mut();
    let position = position(index, deque.items.len())?;
    if let Some(slot) = deque.items.get_mut(position) {
        *slot = value;
    }
    Ok(())
}

pub fn delete(deque: &RefCell<Deque>, index: &Value) -> R<()> {
    let mut deque = deque.borrow_mut();
    let position = position(index, deque.items.len())?;
    deque.delete(position);
    Ok(())
}

/// Where `index` and `count` find their argument. Comparing may read the deque itself.
fn search(deque: &RefCell<Deque>, name: &str, args: &[Value]) -> R<Value> {
    deque.borrow_mut().items.make_contiguous();
    let ([needle], bounds) = positional(args, if name == "count" { 1 } else { 3 }, name)?;
    let same = |value: &Value| Ok(same_or_eq(value, needle));
    find(deque.borrow().items.as_slices().0, name, bounds, "deque", same)
}

pub fn method(interp: &mut Interp, deque: &RefCell<Deque>, name: &str, args: Vec<Value>, kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match name {
        "append" | "appendleft" => {
            let Ok([item]) = <[Value; 1]>::try_from(args) else {
                return unsupported("deque append with these arguments");
            };
            deque.borrow_mut().push(item, if name == "append" { Side::Right } else { Side::Left });
        }
        "pop" | "popleft" => {
            let [] = exact_args(&args, name)?;
            let item = deque.borrow_mut().take(if name == "pop" { Side::Right } else { Side::Left });
            return item.ok_or_else(|| Interp::exc(ExcKind::IndexError, "pop from an empty deque"));
        }
        "extend" | "extendleft" => {
            let [items] = exact_args(&args, name)?;
            extend(interp, deque, items, if name == "extend" { Side::Right } else { Side::Left })?;
        }
        "clear" => {
            let [] = exact_args(&args, name)?;
            let mut deque = deque.borrow_mut();
            if !deque.items.is_empty() {
                deque.changed();
                deque.items.clear();
            }
        }
        "copy" => {
            let [] = exact_args(&args, name)?;
            return Ok(wrap(deque.borrow().clone()));
        }
        "count" | "index" => return search(deque, name, &args),
        "remove" => {
            let [_] = exact_args(&args, name)?;
            match search(deque, "index", &args) {
                Ok(found) => delete(deque, &found)?,
                Err(Ex::Py(_)) => {
                    return Err(Interp::exc(ExcKind::ValueError, "deque.remove(x): x not in deque"));
                }
                Err(other) => return Err(other),
            }
        }
        "insert" => {
            let [index, item] = exact_args(&args, name)?;
            deque.borrow_mut().insert(expect_int(index, "index")?, item.clone())?;
        }
        "reverse" => {
            let [] = exact_args(&args, name)?;
            deque.borrow_mut().items.make_contiguous().reverse();
        }
        "rotate" => {
            let steps = match args.as_slice() {
                [] => 1,
                [steps] => expect_int(steps, "steps")?,
                _ => return unsupported("rotate() with these arguments"),
            };
            deque.borrow_mut().rotate(steps);
        }
        _ => return unsupported(format!("deque method {name}")),
    }
    Ok(Value::None)
}
