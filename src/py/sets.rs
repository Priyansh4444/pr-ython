//! The methods and operators of sets. Each visits the members in the order that `CPython`'s does,
//! since that decides the order of the result.

use super::ast::BinOp;
use super::builtins::{arity, missing_key, no_method, positional};
use super::interp::{Interp, R, unsupported};
use super::value::{DictKind, ExcKind, KeySet, Value};
use std::cell::RefCell;

/// Gives two sets to `f`, which runs no code of the program.
pub fn with<T>(a: &Value, b: &Value, f: impl FnOnce(&KeySet, &KeySet) -> T) -> R<T> {
    match (a, b) {
        (Value::Set(a), Value::Set(b)) => Ok(f(&a.borrow(), &b.borrow())),
        (Value::Set(a), Value::FrozenSet(b)) => Ok(f(&a.borrow(), b)),
        (Value::FrozenSet(a), Value::Set(b)) => Ok(f(a, &b.borrow())),
        (Value::FrozenSet(a), Value::FrozenSet(b)) => Ok(f(a, b)),
        _ => unsupported("expected set operands"),
    }
}

/// `set(value)`.
pub fn collect(interp: &mut Interp, value: &Value) -> R<KeySet> {
    let mut set = KeySet::default();
    match value {
        Value::Set(other) => set.merge(&other.borrow()),
        Value::FrozenSet(other) => set.merge(other),
        Value::Dict(dict) if matches!(dict.borrow().kind, DictKind::Plain) => set.merge_dict(&dict.borrow().map),
        Value::List(items) => {
            for item in &*items.borrow() {
                set.insert(interp.element(item.clone())?);
            }
        }
        Value::Tuple(items) => {
            for item in &**items {
                set.insert(interp.element(item.clone())?);
            }
        }
        Value::Str(_) | Value::Bytes(_) | Value::Range(_) => {
            interp.each_value(value, |interp, item| {
                set.insert(interp.element(item)?);
                Ok(())
            })?;
        }
        _ => {
            for item in interp.collect_values(value)? {
                set.insert(interp.element(item)?);
            }
        }
    }
    Ok(set)
}

/// Gives the argument of a method to `f`, as the set it is or as one made of it.
fn with_argument<T>(interp: &mut Interp, value: &Value, f: impl FnOnce(&KeySet) -> T) -> R<T> {
    match value {
        Value::Set(set) => Ok(f(&set.borrow())),
        Value::FrozenSet(set) => Ok(f(set)),
        _ => Ok(f(&collect(interp, value)?)),
    }
}

const fn is_set(value: &Value) -> bool {
    matches!(value, Value::Set(_) | Value::FrozenSet(_))
}

/// Adds everything in `source` to `set`.
fn update(interp: &mut Interp, set: &RefCell<KeySet>, source: &Value) -> R<()> {
    match source {
        Value::Set(other) if std::ptr::eq(&raw const **other, set) => {}
        Value::Set(other) => set.borrow_mut().merge(&other.borrow()),
        Value::FrozenSet(other) => set.borrow_mut().merge(other),
        Value::Dict(dict) if matches!(dict.borrow().kind, DictKind::Plain) => {
            set.borrow_mut().merge_dict(&dict.borrow().map);
        }
        _ => interp.each_value(source, |interp, item| {
            let key = interp.element(item)?;
            set.borrow_mut().insert(key);
            Ok(())
        })?,
    }
    Ok(())
}

/// Removes everything in `source` from `set`.
fn subtract(interp: &mut Interp, set: &RefCell<KeySet>, source: &Value) -> R<()> {
    match source {
        Value::Set(other) if std::ptr::eq(&raw const **other, set) => set.borrow_mut().clear(),
        Value::Set(other) => set.borrow_mut().subtract(&other.borrow()),
        Value::FrozenSet(other) => set.borrow_mut().subtract(other),
        _ => {
            interp.each_value(source, |interp, item| {
                let key = interp.element(item)?;
                set.borrow_mut().remove(&key);
                Ok(())
            })?;
            set.borrow_mut().discard_all(std::iter::empty());
        }
    }
    Ok(())
}

/// Removes what is in both from `set`, and adds the rest of `source`.
fn toggle(interp: &mut Interp, set: &RefCell<KeySet>, source: &Value) -> R<()> {
    match source {
        Value::Set(other) if std::ptr::eq(&raw const **other, set) => set.borrow_mut().clear(),
        Value::Dict(dict) if matches!(dict.borrow().kind, DictKind::Plain) => {
            let (mut set, dict) = (set.borrow_mut(), dict.borrow());
            for key in dict.map.keys() {
                if !set.remove(key) {
                    set.insert(key.clone());
                }
            }
        }
        _ => with_argument(interp, source, |other| set.borrow_mut().toggle(other))?,
    }
    Ok(())
}

fn intersection(interp: &mut Interp, set: &KeySet, source: &Value) -> R<KeySet> {
    if is_set(source) {
        return with_argument(interp, source, |other| set.intersection(other));
    }
    let mut result = KeySet::default();
    interp.each_value(source, |interp, item| {
        let key = interp.hashed(item)?;
        if set.contains(&key) {
            result.insert(key);
        }
        Ok(())
    })?;
    Ok(result)
}

fn difference(interp: &mut Interp, set: &KeySet, source: &Value) -> R<KeySet> {
    match source {
        Value::Set(_) | Value::FrozenSet(_) => with_argument(interp, source, |other| set.difference(other)),
        Value::Dict(dict) if set.len() >> 2 <= dict.borrow().map.len() => {
            let dict = dict.borrow();
            let mut result: KeySet = set.iter().filter(|key| !dict.map.contains_key(*key)).cloned().collect();
            result.follow(set);
            Ok(result)
        }
        _ => {
            let result = RefCell::new(set.clone());
            subtract(interp, &result, source)?;
            Ok(result.into_inner())
        }
    }
}

/// The result of a method that takes any number of arguments and makes a new set.
fn combined(interp: &mut Interp, set: &KeySet, name: &str, args: &[Value]) -> R<KeySet> {
    let combine = if name == "intersection" { intersection } else { difference };
    let [first, rest @ ..] = args else { return Ok(set.clone()) };
    let mut result = combine(interp, set, first)?;
    for arg in rest {
        result = if name == "intersection" {
            intersection(interp, &result, arg)?
        } else {
            let left = RefCell::new(result);
            subtract(interp, &left, arg)?;
            left.into_inner()
        };
    }
    Ok(result)
}

/// A method that changes nothing, which frozen sets have as well.
pub fn query(interp: &mut Interp, receiver: &Value, set: &KeySet, name: &str, args: &[Value]) -> R<Value> {
    let result = match name {
        "copy" => {
            arity(args, 0, 0, name)?;
            set.clone()
        }
        "union" => {
            let result = RefCell::new(set.clone());
            let itself = |arg: &Value| match arg {
                Value::Set(other) => std::ptr::eq(other.as_ptr(), set),
                Value::FrozenSet(other) => std::ptr::eq(&raw const **other, set),
                _ => false,
            };
            for arg in args.iter().filter(|arg| !itself(arg)) {
                update(interp, &result, arg)?;
            }
            result.into_inner()
        }
        "intersection" | "difference" => combined(interp, set, name, args)?,
        "symmetric_difference" => {
            arity(args, 1, 1, name)?;
            let ([source], _) = positional(args, 1, name)?;
            let mut result = collect(interp, source)?;
            result.toggle(set);
            result
        }
        "issubset" | "issuperset" | "isdisjoint" => {
            let ([source], _) = positional(args, 1, name)?;
            if name == "issubset" && !is_set(source) {
                return Ok(Value::Bool(intersection(interp, set, source)?.len() == set.len()));
            }
            return with_argument(interp, source, |other| {
                Value::Bool(match name {
                    "issubset" => set.iter().all(|key| other.contains(key)),
                    "issuperset" => other.iter().all(|key| set.contains(key)),
                    _ => set.iter().all(|key| !other.contains(key)),
                })
            });
        }
        _ => return no_method(interp, receiver, name),
    };
    Ok(Value::set(result))
}

pub fn method(interp: &mut Interp, receiver: &Value, set: &RefCell<KeySet>, name: &str, args: &[Value]) -> R<Value> {
    match name {
        "add" => {
            let ([value], _) = positional(args, 1, name)?;
            let key = interp.element(value.clone())?;
            set.borrow_mut().insert(key);
        }
        "remove" | "discard" => {
            let ([value], _) = positional(args, 1, name)?;
            let key = interp.key_ref(value, "set element")?;
            if !set.borrow_mut().remove(&key) && name == "remove" {
                return Err(missing_key(value));
            }
        }
        "pop" => {
            arity(args, 0, 0, name)?;
            return pop(&mut set.borrow_mut());
        }
        "clear" => {
            arity(args, 0, 0, name)?;
            set.borrow_mut().clear();
        }
        "update" => args.iter().try_for_each(|arg| update(interp, set, arg))?,
        "difference_update" => args.iter().try_for_each(|arg| subtract(interp, set, arg))?,
        "intersection_update" => {
            let result = combined(interp, &set.borrow(), "intersection", args)?;
            set.replace(result);
        }
        "symmetric_difference_update" => {
            let ([source], _) = positional(args, 1, name)?;
            toggle(interp, set, source)?;
        }
        _ => return query(interp, receiver, &set.borrow(), name, args),
    }
    Ok(Value::None)
}

pub fn pop(set: &mut KeySet) -> R<Value> {
    if !super::value::set_is_ordered(set) {
        return unsupported("set.pop order");
    }
    set.pop().map(|key| key.0).ok_or_else(|| Interp::exc(ExcKind::KeyError, "pop from an empty set"))
}

/// `set op= other` with another set.
pub fn assign(interp: &mut Interp, set: &RefCell<KeySet>, op: BinOp, other: &Value) -> R<()> {
    match op {
        BinOp::BitOr => update(interp, set, other),
        BinOp::Sub => subtract(interp, set, other),
        BinOp::BitXor => toggle(interp, set, other),
        _ => {
            let result = intersection(interp, &set.borrow(), other)?;
            set.replace(result);
            Ok(())
        }
    }
}

/// `left op right` with two sets.
pub fn operate(op: BinOp, left: &Value, right: &Value) -> R<KeySet> {
    with(left, right, |left, right| match op {
        BinOp::BitOr => left.union(right),
        BinOp::BitAnd => left.intersection(right),
        BinOp::Sub => left.difference(right),
        _ => left.symmetric_difference(right),
    })
}
