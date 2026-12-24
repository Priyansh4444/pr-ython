//! `heapq`, following `Modules/_heapqmodule.c` step for step: how a heap is laid out in its list
//! shows when the list is printed.

use super::ast::CmpOp;
use super::builtins::{Kw, no_kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::modules::{arg, exact_args};
use super::sort::sort_pairs;
use super::value::{ExcKind, ListItems, Value};
use std::cell::RefCell;

type Heap = RefCell<ListItems>;

/// `a < b` for values whose comparison runs no Python code and cannot fail.
pub fn plain_less(a: &Value, b: &Value) -> Option<bool> {
    match (a, b) {
        (Value::Int(a), Value::Int(b)) => Some(a < b),
        (Value::Float(a), Value::Float(b)) => Some(a < b),
        (Value::Str(a), Value::Str(b)) => Some(a < b),
        (Value::Tuple(a), Value::Tuple(b)) => {
            for (a, b) in a.iter().zip(b.iter()) {
                let equal = match (a, b) {
                    (Value::Int(a), Value::Int(b)) => a == b,
                    (Value::Float(x), Value::Float(y)) if !x.is_nan() && !y.is_nan() => {
                        x.total_cmp(y).is_eq() || (*x == 0.0 && *y == 0.0)
                    }
                    (Value::Str(a), Value::Str(b)) => a == b,
                    _ => return None,
                };
                if !equal {
                    return plain_less(a, b);
                }
            }
            Some(a.len() < b.len())
        }
        _ => None,
    }
}

impl Interp {
    /// `a < b`.
    pub fn less(&mut self, a: &Value, b: &Value) -> R<bool> {
        plain_less(a, b).map_or_else(|| self.compare(CmpOp::Lt, a, b), Ok)
    }
}

fn missing() -> Ex {
    Interp::exc(ExcKind::IndexError, "index out of range")
}

/// Whether the item at `left` is less than the one at `right`. Comparing can run Python code,
/// which then finds the list as `CPython` would have left it.
fn less_at(interp: &mut Interp, heap: &Heap, left: usize, right: usize) -> R<bool> {
    let (first, second, len) = {
        let items = heap.borrow();
        let (Some(first), Some(second)) = (items.get(left), items.get(right)) else { return Err(missing()) };
        if let Some(less) = plain_less(first, second) {
            return Ok(less);
        }
        (first.clone(), second.clone(), items.len())
    };
    let less = interp.compare(CmpOp::Lt, &first, &second)?;
    if heap.borrow().len() != len {
        return Err(Interp::exc(ExcKind::RuntimeError, "list changed size during iteration"));
    }
    Ok(less)
}

/// Moves the item at `position` towards `start` until its parent is not greater.
fn sift_down(interp: &mut Interp, heap: &Heap, start: usize, mut position: usize) -> R<()> {
    while position > start {
        let parent = position.saturating_sub(1) >> 1;
        if !less_at(interp, heap, position, parent)? {
            break;
        }
        heap.borrow_mut().swap(position, parent);
        position = parent;
    }
    Ok(())
}

/// Moves the item at `start` to a leaf, its smaller children up, and then back to its place.
fn sift_up(interp: &mut Interp, heap: &Heap, start: usize) -> R<()> {
    let len = heap.borrow().len();
    let mut position = start;
    while position < len >> 1 {
        let left = position.saturating_mul(2).saturating_add(1);
        let right = left.saturating_add(1);
        let child = if right < len && !less_at(interp, heap, left, right)? { right } else { left };
        heap.borrow_mut().swap(position, child);
        position = child;
    }
    sift_down(interp, heap, start, position)
}

/// Puts `item` in the place of the smallest one, which it returns.
fn replace_first(interp: &mut Interp, heap: &Heap, item: Value) -> R<Value> {
    let first = heap.borrow_mut().first_mut().map(|first| std::mem::replace(first, item)).ok_or_else(missing)?;
    sift_up(interp, heap, 0)?;
    Ok(first)
}

fn pop(interp: &mut Interp, heap: &Heap) -> R<Value> {
    let last = heap.borrow_mut().pop().ok_or_else(missing)?;
    if heap.borrow().is_empty() { Ok(last) } else { replace_first(interp, heap, last) }
}

pub fn function(interp: &mut Interp, name: &str, args: &[Value], kw: Kw) -> R<Value> {
    if matches!(name, "nlargest" | "nsmallest") {
        return extremes(interp, name == "nlargest", args, kw);
    }
    no_kw(&kw, name)?;
    let Value::List(heap) = arg(args, 0)? else { return unsupported("a heap that is not a list") };
    match (name, args) {
        ("heappush", [_, item]) => {
            let last = heap.borrow().len();
            heap.borrow_mut().push(item.clone());
            sift_down(interp, heap, 0, last)?;
            Ok(Value::None)
        }
        ("heappop", [_]) => pop(interp, heap),
        ("heapreplace", [_, item]) => replace_first(interp, heap, item.clone()),
        ("heappushpop", [_, item]) => {
            let Some(first) = heap.borrow().first().cloned() else { return Ok(item.clone()) };
            if interp.less(&first, item)? { replace_first(interp, heap, item.clone()) } else { Ok(item.clone()) }
        }
        ("heapify", [_]) => {
            let len = heap.borrow().len();
            // Above this size CPython sifts in another order, which a user's `__lt__` can notice.
            if len > 2500 && heap.borrow().iter().any(|item| super::classes::contains_user_objects(item, 0)) {
                return unsupported("heapify of many user objects");
            }
            for start in (0..len >> 1).rev() {
                sift_up(interp, heap, start)?;
            }
            Ok(Value::None)
        }
        _ => unsupported(format!("heapq.{name} with these arguments")),
    }
}

/// Whether sorting by these keys gives what `CPython`'s heap of the best items does.
fn sorts_alike(key: &Value) -> bool {
    match key {
        Value::Int(_) | Value::BigInt(_) | Value::Bool(_) | Value::Str(_) | Value::Bytes(_) => true,
        Value::Float(x) => !x.is_nan(),
        Value::Tuple(parts) => parts.iter().all(sorts_alike),
        _ => false,
    }
}

/// `nlargest` and `nsmallest`, which are documented as the start of the sorted items.
fn extremes(interp: &mut Interp, largest: bool, args: &[Value], mut kw: Kw) -> R<Value> {
    let (head, key) = match args {
        [head @ .., key] if args.len() == 3 => (head, Some(key.clone())),
        _ => (args, take_kw(&mut kw, "key")),
    };
    no_kw(&kw, "nlargest")?;
    let [Value::Int(count), items] = exact_args(head, "nlargest")? else {
        return unsupported("heapq with a count that is no integer");
    };
    if matches!(items, Value::Set(_) | Value::FrozenSet(_)) {
        return unsupported("heapq on a set");
    }
    let Ok(count @ 1..) = usize::try_from(*count) else {
        interp.iter_value(items)?;
        return Ok(Value::list(Vec::new()));
    };
    let key = key.filter(|key| !matches!(key, Value::None));
    let mut pairs = Vec::new();
    for item in interp.collect_values(items)? {
        let key = key
            .as_ref()
            .map_or_else(|| Ok(item.clone()), |key| interp.call(key.clone(), vec![item.clone()], Vec::new()));
        // CPython mixes calls of the key function with comparisons, so another error can come first.
        match key {
            Ok(key) if sorts_alike(&key) => pairs.push((key, item)),
            _ => return unsupported("heapq on keys without a plain order"),
        }
    }
    let Ok(mut pairs) = sort_pairs(interp, pairs, largest) else {
        return unsupported("heapq on items that do not compare");
    };
    pairs.truncate(count);
    Ok(Value::list(pairs.into_iter().map(|(_, item)| item).collect()))
}
