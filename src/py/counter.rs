//! `collections.Counter`'s multiset operators, following `collections/__init__.py`: which keys
//! a result keeps, and in what order. Counts must be integers; anything else goes to `CPython`.

use super::ast::{BinOp, CmpOp};
use super::interp::{Ex, R, unsupported};
use super::value::{Dict, DictKind, Key, Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

pub fn is_counter(value: &Value) -> bool {
    matches!(value, Value::Dict(d) if matches!(d.borrow().kind, DictKind::Counter))
}

/// Each key with its count, in order.
fn counts(dict: &RefCell<Dict>) -> R<Vec<(Key, i64)>> {
    dict.borrow()
        .map
        .iter()
        .map(|(key, value)| match value {
            Value::Int(n) => Ok((key.clone(), *n)),
            Value::Bool(b) => Ok((key.clone(), i64::from(*b))),
            _ => unsupported("Counter arithmetic on non-integer counts"),
        })
        .collect()
}

/// The count of `key`, zero when missing: what `Counter.__missing__` returns.
fn count_of(map: &Map, key: &Key) -> i64 {
    match map.get(key) {
        Some(Value::Int(n)) => *n,
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

fn overflow() -> Ex {
    Ex::Unsupported("Counter count overflow".into())
}

fn counter(map: Map) -> Value {
    Value::Dict(Rc::new(RefCell::new(Dict { map, kind: DictKind::Counter })))
}

/// `a + b`, `a - b`, `a | b` and `a & b` for two Counters.
pub fn binop(op: BinOp, a: &RefCell<Dict>, b: &RefCell<Dict>) -> R<Value> {
    let (x, y) = (counts(a)?, counts(b)?);
    let (x_map, y_map) = (a.borrow().map.clone(), b.borrow().map.clone());
    let mut out = Map::default();
    for (key, count) in &x {
        let other = count_of(&y_map, key);
        let new = match op {
            BinOp::Add => count.checked_add(other).ok_or_else(overflow)?,
            BinOp::Sub => count.checked_sub(other).ok_or_else(overflow)?,
            BinOp::BitOr => (*count).max(other),
            BinOp::BitAnd => (*count).min(other),
            _ => return unsupported("Counter operator"),
        };
        if new > 0 {
            out.insert(key.clone(), Value::Int(new));
        }
    }
    if op != BinOp::BitAnd {
        for (key, count) in &y {
            if x_map.contains_key(key) {
                continue;
            }
            let new = if op == BinOp::Sub { count.checked_neg().ok_or_else(overflow)? } else { *count };
            if new > 0 {
                out.insert(key.clone(), Value::Int(new));
            }
        }
    }
    Ok(counter(out))
}

/// `+c` keeps the positive counts, `-c` negates the negative ones.
pub fn unary(negate: bool, a: &RefCell<Dict>) -> R<Value> {
    let mut out = Map::default();
    for (key, count) in counts(a)? {
        let new = if negate { count.checked_neg().ok_or_else(overflow)? } else { count };
        if new > 0 {
            out.insert(key, Value::Int(new));
        }
    }
    Ok(counter(out))
}

/// `a += b`, `a -= b`, `a |= b` and `a &= b`: update `a` in place, then drop counts that are
/// not positive.
pub fn inplace(op: BinOp, target: &RefCell<Dict>, source: &RefCell<Dict>) -> R<()> {
    let mine = counts(target)?;
    let theirs = counts(source)?;
    let mut dict = target.try_borrow_mut().map_err(|_| Ex::Unsupported("Counter in use".into()))?;
    match op {
        BinOp::Add | BinOp::Sub | BinOp::BitOr => {
            for (key, other) in theirs {
                let count = count_of(&dict.map, &key);
                let new = match op {
                    BinOp::Add => count.checked_add(other).ok_or_else(overflow)?,
                    BinOp::Sub => count.checked_sub(other).ok_or_else(overflow)?,
                    _ if other > count => other,
                    _ => continue,
                };
                dict.map.insert(key, Value::Int(new));
            }
        }
        BinOp::BitAnd => {
            let their_map: Map = theirs.into_iter().map(|(key, count)| (key, Value::Int(count))).collect();
            for (key, count) in mine {
                let other = count_of(&their_map, &key);
                if other < count {
                    dict.map.insert(key, Value::Int(other));
                }
            }
        }
        _ => return unsupported("Counter operator"),
    }
    dict.map.retain(|_, value| matches!(value, Value::Int(count) if *count > 0) || matches!(value, Value::Bool(true)));
    Ok(())
}

/// Multiset comparison: every key of either Counter, a missing key counting as zero.
pub fn compare(op: CmpOp, a: &RefCell<Dict>, b: &RefCell<Dict>) -> R<bool> {
    let (x, y) = (counts(a)?, counts(b)?);
    let (x_map, y_map) = (a.borrow().map.clone(), b.borrow().map.clone());
    let all = |test: &dyn Fn(i64, i64) -> bool| {
        x.iter().all(|(k, n)| test(*n, count_of(&y_map, k))) && y.iter().all(|(k, n)| test(count_of(&x_map, k), *n))
    };
    let equal = all(&|l, r| l == r);
    Ok(match op {
        CmpOp::Le => all(&|l, r| l <= r),
        CmpOp::Lt => all(&|l, r| l <= r) && !equal,
        CmpOp::Ge => all(&|l, r| l >= r),
        CmpOp::Gt => all(&|l, r| l >= r) && !equal,
        CmpOp::Eq => equal,
        CmpOp::Ne => !equal,
        _ => return unsupported("Counter comparison"),
    })
}
