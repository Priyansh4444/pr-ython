//! Sorting. Values that all compare as numbers, strings or tuples of those are put in order by what
//! the first 64 bits say of them, and only where those are equal by the values.

use super::ast::CmpOp;
use super::builtins::{has_nan, sort_key};
use super::interp::{Ex, Interp, R, unsupported};
use super::value::{ExcKind, Value, plain_order};
use std::cmp::Ordering;

/// Stable merge sort using only `<`, matching `CPython`'s sort for consistent orders.
pub fn sort_values(
    interp: &mut Interp,
    items: Vec<Value>,
    key: Option<Value>,
    reverse: bool,
    from_set: bool,
) -> R<Vec<Value>> {
    let key = key.filter(|v| !matches!(v, Value::None));
    let items = if key.is_none() {
        match sort_plain(items, |value| value, reverse) {
            Ok(sorted) => return Ok(sorted),
            Err(items) => items,
        }
    } else {
        items
    };
    let mut pairs = Vec::with_capacity(items.len());
    for item in items {
        let key = sort_key(interp, key.as_ref(), &item)?;
        if has_nan(&key) {
            return unsupported("sorting NaN values");
        }
        pairs.push((key, item));
    }
    let sorted = sort_pairs(interp, pairs, reverse)?;
    if from_set && key.is_some() {
        // Equal keys normally expose the set's internal order. Distinct NaNs
        // have address-dependent order and identical repr. Keep every object.
        for ((left, a), (right, b)) in sorted.iter().zip(sorted.iter().skip(1)) {
            if matches!(key, Some(Value::Builtin(&"repr")))
                && matches!((a, b), (Value::Float(x), Value::Float(y)) if x.is_nan() && y.is_nan())
            {
                continue;
            }
            if !interp.compare(CmpOp::Lt, left, right)? && !interp.compare(CmpOp::Lt, right, left)? {
                return unsupported("sorting a set with tied keys");
            }
        }
    }
    Ok(sorted.into_iter().map(|(_, value)| value).collect())
}

/// Sorts items by their keys, those with equal keys staying in order.
pub fn sort_pairs(interp: &mut Interp, pairs: Vec<(Value, Value)>, reverse: bool) -> R<Vec<(Value, Value)>> {
    let mut pairs = match sort_plain(pairs, |(key, _)| key, reverse) {
        Ok(sorted) => return Ok(sorted),
        Err(pairs) => pairs,
    };
    if reverse {
        pairs.reverse();
    }
    let mut sorted = merge_sort(interp, pairs, true)?;
    if reverse {
        sorted.reverse();
    }
    Ok(sorted)
}

/// Sorts the items stably if their keys are all of one plain type, else gives them back.
fn sort_plain<T>(items: Vec<T>, key: impl Fn(&T) -> &Value, reverse: bool) -> Result<Vec<T>, Vec<T>> {
    let Some(first) = items.first().map(&key) else { return Ok(items) };
    if !items.iter().all(|item| alike(first, key(item))) {
        return Err(items);
    }
    let exact = matches!(first, Value::Int(_) | Value::Float(_));
    let rank = |item: &T| if reverse { !rank(key(item)) } else { rank(key(item)) };
    let mut ranks: Vec<_> = items.iter().enumerate().map(|(at, item)| (rank(item), at)).collect();
    if exact {
        ranks.sort_unstable();
    } else {
        let compare = |a: usize, b: usize| {
            let order = plain_order(key(items.get(a)?), key(items.get(b)?))?;
            Some(if reverse { order.reverse() } else { order })
        };
        ranks.sort_unstable_by(|(a, i), (b, j)| {
            a.cmp(b).then_with(|| compare(*i, *j).unwrap_or(Ordering::Equal)).then(i.cmp(j))
        });
    }
    let mut items: Vec<_> = items.into_iter().map(Some).collect();
    Ok(ranks.into_iter().filter_map(|(_, at)| items.get_mut(at)?.take()).collect())
}

/// Whether both are of the same plain type, for tuples also item by item.
fn alike(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(_), Value::Int(_)) | (Value::Str(_), Value::Str(_)) => true,
        (Value::Float(a), Value::Float(b)) => !a.is_nan() && !b.is_nan(),
        (Value::Tuple(a), Value::Tuple(b)) => {
            a.class().is_none()
                && b.class().is_none()
                && a.len() == b.len()
                && a.iter().zip(b.iter()).all(|(a, b)| alike(a, b))
        }
        _ => false,
    }
}

/// A number that is less only if the value is less than another like it, and different for
/// different numbers.
fn rank(value: &Value) -> u64 {
    const SIGN: u64 = 1 << 63;
    match value {
        Value::Int(number) => number.cast_unsigned() ^ SIGN,
        Value::Float(number) => {
            // The two zeros are equal.
            let bits = (number + 0.0).to_bits();
            if bits & SIGN == 0 { bits | SIGN } else { !bits }
        }
        Value::Str(text) => {
            let bytes = text.as_bytes();
            bytes.first_chunk().map_or_else(
                || (0..8).fold(0, |rank, at| rank << 8 | u64::from(bytes.get(at).copied().unwrap_or(0))),
                |start| u64::from_be_bytes(*start),
            )
        }
        Value::Tuple(items) => items.first().map_or(0, rank),
        _ => 0,
    }
}

/// What a comparison raised that `CPython`, going through the items in another order, would do with
/// another pair of them.
#[cold]
fn other_pair(error: Ex) -> Ex {
    match error {
        Ex::Py(exc) if exc.kind == ExcKind::TypeError && exc.class.is_none() => {
            Interp::exc_inexact(ExcKind::TypeError, exc.text())
        }
        error => error,
    }
}

/// `first` says that these are the first items of the whole.
fn merge_sort(interp: &mut Interp, mut items: Vec<(Value, Value)>, first: bool) -> R<Vec<(Value, Value)>> {
    let len = items.len();
    if len <= 16 {
        // As long as the items are in order, their neighbours are compared, as by `CPython`.
        let mut in_order = first;
        for index in 1..len {
            let mut right = index;
            while let (Some(left), Some((right_key, _))) = (right.checked_sub(1), items.get(right)) {
                let Some((left_key, _)) = items.get(left) else { break };
                if !interp.less(right_key, left_key).map_err(|e| if in_order { e } else { other_pair(e) })? {
                    break;
                }
                in_order = false;
                items.swap(left, right);
                right = left;
            }
        }
        return Ok(items);
    }
    let right = items.split_off(len.wrapping_div(2));
    let mut left = merge_sort(interp, items, first)?.into_iter().peekable();
    let mut right = merge_sort(interp, right, false)?.into_iter().peekable();
    let mut sorted = Vec::with_capacity(len);
    while let (Some((left_key, _)), Some((right_key, _))) = (left.peek(), right.peek()) {
        let next = if interp.less(right_key, left_key).map_err(other_pair)? { right.next() } else { left.next() };
        sorted.extend(next);
    }
    sorted.extend(left);
    sorted.extend(right);
    Ok(sorted)
}
