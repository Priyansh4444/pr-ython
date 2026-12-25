//! What makes one number of many: sums, means, extremes, medians and percentiles.

use super::array::{Array, Axis, product};
use super::elementwise::{Op, Operand, Trouble, binary, error, mapped, unary};
use super::numbers::{Number, Real, Type, with_type};
use crate::py::interp::{R, unsupported};
use crate::py::value::ExcKind;
use num_traits::AsPrimitive;

/// How numbers become one.
trait Fold<T> {
    fn start(&self) -> T;
    fn join(&self, a: T, b: T) -> T;

    /// All numbers of a row.
    fn row(&self, row: &[T]) -> T
    where
        T: Copy,
    {
        row.iter().fold(self.start(), |all, number| self.join(all, *number))
    }
}

struct Sum;

macro_rules! whole_sums {
    ($($number:ty)+) => {
        $(impl Fold<$number> for Sum {
            fn start(&self) -> $number {
                0
            }

            fn join(&self, a: $number, b: $number) -> $number {
                a.wrapping_add(b)
            }
        })+
    };
}

whole_sums!(i64 u64);

/// How many numbers are added in one loop, whose rounding errors add up.
const BLOCK: usize = 128;

/// The sum of floats as `NumPy` adds them: halves of halves, and eight sums side by side.
fn pairwise<F: Real>(row: &[F]) -> F {
    let size = row.len();
    if size < 8 {
        return row.iter().fold(F::neg_zero(), |sum, number| sum.plus(*number));
    }
    if size > BLOCK {
        let half = size / 2;
        let (left, right) = row.split_at(half.saturating_sub(half % 8));
        return pairwise(left).plus(pairwise(right));
    }
    let (eights, rest) = row.as_chunks::<8>();
    let mut sums = eights.iter();
    let Some(mut all) = sums.next().copied() else { return F::zero() };
    for eight in sums {
        for (sum, number) in all.iter_mut().zip(eight) {
            *sum = sum.plus(*number);
        }
    }
    let four = |[a, b, c, d]: [F; 4]| a.plus(b).plus(c.plus(d));
    let [a, b, c, d, others @ ..] = all;
    rest.iter().fold(four([a, b, c, d]).plus(four(others)), |sum, number| sum.plus(*number))
}

macro_rules! float_sums {
    ($($number:ty)+) => {
        $(impl Fold<$number> for Sum {
            fn start(&self) -> $number {
                0.0
            }

            fn join(&self, a: $number, b: $number) -> $number {
                a + b
            }

            fn row(&self, row: &[$number]) -> $number {
                pairwise(row)
            }
        })+
    };
}

float_sums!(f32 f64);

struct Product;

macro_rules! products {
    ($one:literal, |$a:ident, $b:ident| $join:expr, $($number:ty)+) => {
        $(impl Fold<$number> for Product {
            fn start(&self) -> $number {
                $one
            }

            fn join(&self, $a: $number, $b: $number) -> $number {
                $join
            }
        })+
    };
}

products!(1, |a, b| a.wrapping_mul(b), i64 u64);
products!(1.0, |a, b| a * b, f32 f64);

/// The greatest or the least number, or one that is none if there is any.
struct Extreme<T> {
    greatest: bool,
    start: T,
}

impl<T: Number> Fold<T> for Extreme<T> {
    fn start(&self) -> T {
        self.start
    }

    #[inline]
    fn join(&self, a: T, b: T) -> T {
        let first = if self.greatest { a >= b } else { a <= b };
        if first || a.partial_cmp(&a).is_none() { a } else { b }
    }
}

struct Any;

impl Fold<bool> for Any {
    fn start(&self) -> bool {
        false
    }

    fn join(&self, a: bool, b: bool) -> bool {
        a | b
    }
}

struct All;

impl Fold<bool> for All {
    fn start(&self) -> bool {
        true
    }

    fn join(&self, a: bool, b: bool) -> bool {
        a & b
    }
}

/// How many numbers `NumPy` gathers before it folds them, if they do not lie side by side.
const GATHERED: usize = 8192;

/// Folds all `numbers` into one, in the pieces that `NumPy` gathers: as many entries of an axis as fit.
fn gather<T: Copy>(axes: &[(usize, bool)], numbers: &[T], out: &mut T, fold: &impl Fold<T>) {
    let [(length, _), inner @ ..] = axes else { return };
    let size = numbers.len().checked_div(*length).unwrap_or(0).max(1);
    if inner.is_empty() || numbers.len() <= GATHERED {
        *out = fold.join(*out, fold.row(numbers));
    } else if size > GATHERED {
        numbers.chunks(size).for_each(|numbers| gather(inner, numbers, out, fold));
    } else {
        let piece = GATHERED.checked_div(size).unwrap_or(1).saturating_mul(size);
        numbers.chunks(piece).for_each(|numbers| *out = fold.join(*out, fold.row(numbers)));
    }
}

/// Folds `numbers`, which lie side by side, along the axes that say so into `out`.
fn descend<T: Copy>(axes: &[(usize, bool)], numbers: &[T], out: &mut [T], fold: &impl Fold<T>) {
    match axes {
        [] => {
            if let Some((out, number)) = out.first_mut().zip(numbers.first()) {
                *out = fold.join(*out, *number);
            }
        }
        axes if axes.iter().all(|(_, folded)| *folded) => {
            if let Some(out) = out.first_mut() {
                gather(axes, numbers, out, fold);
            }
        }
        [(_, false)] => {
            for (out, number) in out.iter_mut().zip(numbers) {
                *out = fold.join(*out, *number);
            }
        }
        [(length, folded), inner @ ..] => {
            let size = numbers.len().checked_div(*length).unwrap_or(0).max(1);
            if *folded {
                numbers.chunks(size).for_each(|numbers| descend(inner, numbers, out, fold));
            } else {
                let size_out = out.len().checked_div(*length).unwrap_or(0).max(1);
                for (numbers, out) in numbers.chunks(size).zip(out.chunks_mut(size_out)) {
                    descend(inner, numbers, out, fold);
                }
            }
        }
    }
}

/// An axis, whether it is folded, and which one of the array it is.
type Walked = (Axis, bool, usize);

/// The axes in the order of the memory.
fn walk(array: &Array, folded: &[usize]) -> Vec<Walked> {
    let mut axes: Vec<Walked> =
        array.axes().into_iter().enumerate().map(|(at, axis)| (axis, folded.contains(&at), at)).collect();
    // Those of one entry stay where they are.
    let mut wide: Vec<Walked> = axes.iter().copied().filter(|((length, _), ..)| *length > 1).collect();
    wide.sort_by_key(|((_, stride), ..)| std::cmp::Reverse(stride.unsigned_abs()));
    let mut wide = wide.into_iter();
    for axis in axes.iter_mut().filter(|((length, _), ..)| *length > 1) {
        if let Some(next) = wide.next() {
            *axis = next;
        }
    }
    axes
}

/// The array folded along the axes, which are left out unless `keep` is given.
fn folded<T: Number>(array: &Array, along: &[usize], keep: bool, fold: &impl Fold<T>) -> Array {
    let axes = walk(array, along);
    let seen = array.view(array.start(), axes.iter().map(|(axis, ..)| *axis));
    let mut runs: Vec<(Axis, bool)> = Vec::new();
    for ((length, stride), along, _) in axes.iter().copied().filter(|((length, _), ..)| *length != 1) {
        match runs.last_mut() {
            Some(((outer, step), before)) if *before == along && *step == stride.wrapping_mul(length.as_()) => {
                (*outer, *step) = (outer.wrapping_mul(length), stride);
            }
            _ => runs.push(((length, stride), along)),
        }
    }
    let runs: Vec<(usize, bool)> = runs.into_iter().map(|((length, _), along)| (length, along)).collect();
    let kept: Vec<(usize, usize)> =
        axes.iter().filter(|(_, along, _)| !along).map(|((length, _), _, at)| (*length, *at)).collect();
    let shape: Vec<usize> = kept.iter().map(|(length, _)| *length).collect();
    let mut out = vec![fold.start(); product(&shape)];
    if array.size() > 0 {
        let same = seen.slice::<T>();
        let own = if same.is_some() { Vec::new() } else { seen.values::<T>() };
        crate::py::pillow::vectorised(|| descend(&runs, same.as_deref().unwrap_or(&own), &mut out, fold));
    }
    // Back to the order of the axes that the array has.
    let mut order: Vec<usize> = (0..kept.len()).collect();
    order.sort_by_key(|place| kept.get(*place).map(|(_, at)| *at));
    let made = Array::new(out, shape).permuted(&order);
    if keep { with_ones(&made, along) } else { made }
}

/// The array with an axis of one entry wherever one was folded.
fn with_ones(array: &Array, along: &[usize]) -> Array {
    let mut left = array.axes().into_iter();
    let ndim = array.ndim().saturating_add(along.len());
    let axes: Vec<Axis> =
        (0..ndim).filter_map(|axis| if along.contains(&axis) { Some((1, 0)) } else { left.next() }).collect();
    array.view(array.start(), axes)
}

/// How many numbers become one.
pub fn folds(array: &Array, along: &[usize]) -> usize {
    product(&along.iter().filter_map(|axis| array.shape.get(*axis).copied()).collect::<Vec<_>>())
}

/// The type of sums of numbers of type `kind`.
const fn sum_type(kind: Type) -> Type {
    match kind {
        Type::F32 | Type::F64 => kind,
        Type::U8 | Type::U16 | Type::U32 | Type::U64 => Type::U64,
        _ => Type::I64,
    }
}

pub fn sum(array: &Array, along: &[usize], kind: Option<Type>, keep: bool) -> R<Array> {
    if array.kind == Type::F32 && kind == Some(Type::F64) {
        // What is converted goes through a buffer, whose size shows in the result.
        return unsupported("the sum of floats as those of another type");
    }
    let kind = kind.unwrap_or_else(|| sum_type(array.kind));
    Ok(match kind {
        Type::F32 => folded::<f32>(array, along, keep, &Sum),
        Type::F64 => folded::<f64>(array, along, keep, &Sum),
        Type::U64 => folded::<u64>(array, along, keep, &Sum),
        Type::I64 => folded::<i64>(array, along, keep, &Sum),
        _ if array.kind.is_float() => return unsupported("the sum of floats as integers"),
        _ => folded::<i64>(array, along, keep, &Sum).copy(kind),
    })
}

pub fn prod(array: &Array, along: &[usize], keep: bool) -> R<Array> {
    Ok(match sum_type(array.kind) {
        Type::F32 | Type::F64 => return unsupported("the product of floats"),
        Type::U64 => folded::<u64>(array, along, keep, &Product),
        _ => folded::<i64>(array, along, keep, &Product),
    })
}

pub fn any(array: &Array, along: &[usize], keep: bool) -> Array {
    folded::<bool>(array, along, keep, &Any)
}

pub fn all(array: &Array, along: &[usize], keep: bool) -> Array {
    folded::<bool>(array, along, keep, &All)
}

/// The greatest or the least numbers along the axes.
pub fn extreme(array: &Array, along: &[usize], keep: bool, greatest: bool) -> R<Array> {
    if folds(array, along) == 0 {
        let name = if greatest { "maximum" } else { "minimum" };
        let message = format!("zero-size array to reduction operation {name} which has no identity");
        return error(ExcKind::ValueError, message);
    }
    let (least, most) = array.kind.bounds();
    let end = if greatest { least } else { most };
    let start = if greatest { f64::NEG_INFINITY } else { f64::INFINITY };
    let made = with_type!(array.kind, T => {
        let start = if array.kind.is_float() { T::from_float(start) } else { T::from_int(end.as_()) };
        folded::<T>(array, along, keep, &Extreme { greatest, start })
    });
    // Which of two zeros is found first depends on the processor.
    if array.kind.is_float() && made.values::<f64>().contains(&0.0) {
        orderable(array)?;
    }
    Ok(made)
}

/// Divides each number by a count, in 64 bits.
fn shared(sums: &Array, count: usize) -> R<Array> {
    let count: f64 = count.as_();
    // A sum of zero numbers was warned about.
    Ok(match sums.kind {
        Type::F32 => mapped(sums, |sum: f64| AsPrimitive::<f32>::as_(sum / count))?,
        _ => mapped(sums, |sum: f64| sum / count)?,
    })
}

/// In which type means are taken.
const fn mean_type(kind: Type) -> Type {
    if matches!(kind, Type::F32) { Type::F32 } else { Type::F64 }
}

pub fn mean(array: &Array, along: &[usize], kind: Option<Type>, keep: bool) -> R<Array> {
    let count = folds(array, along);
    if count == 0 {
        return unsupported("the mean of nothing, which warns");
    }
    shared(&sum(array, along, Some(kind.unwrap_or_else(|| mean_type(array.kind))), keep)?, count)
}

/// The variance, or its root.
pub fn variance(array: &Array, along: &[usize], less: i64, keep: bool, root: bool) -> R<Array> {
    let count = folds(array, along);
    let Some(share) = usize::try_from(less).ok().and_then(|less| count.checked_sub(less)).filter(|share| *share > 0)
    else {
        return unsupported("a variance without degrees of freedom, which warns");
    };
    let means = mean(array, along, None, true)?;
    let (apart, trouble) = binary(Op::Sub, &Operand::Array(array.clone()), &Operand::Array(means))?;
    if trouble != Trouble::default() {
        return unsupported("a variance that the library warns about");
    }
    let (squares, _) = unary("square", &apart)?;
    let variance = shared(&sum(&squares, along, None, keep)?, share)?;
    if root { unary("sqrt", &variance).map(|(roots, _)| roots) } else { Ok(variance) }
}

/// The array with `along` as its last axes, and its other axes.
fn rows(array: &Array, along: &[usize]) -> (Array, Vec<usize>) {
    let mut order: Vec<usize> = (0..array.ndim()).filter(|axis| !along.contains(axis)).collect();
    let shape = order.iter().filter_map(|axis| array.shape.get(*axis).copied()).collect();
    order.extend(along);
    (array.permuted(&order), shape)
}

/// Where the first greatest or least number is along `along`.
pub fn place_of_extreme(array: &Array, along: &[usize], greatest: bool, keep: bool) -> R<Array> {
    fn first<T: Number>(row: &[T], greatest: bool) -> i64 {
        let mut best = (0, row.first().copied().unwrap_or_default());
        for (place, number) in (0..).zip(row) {
            if best.1.partial_cmp(&best.1).is_none() {
                break;
            }
            let better = if greatest { *number > best.1 } else { *number < best.1 };
            if better || number.partial_cmp(number).is_none() {
                best = (place, *number);
            }
        }
        best.0
    }
    let size = folds(array, along);
    if size == 0 {
        let name = if greatest { "argmax" } else { "argmin" };
        return error(ExcKind::ValueError, format!("attempt to get {name} of an empty sequence"));
    }
    let (seen, shape) = rows(array, along);
    let found = with_type!(array.kind, T => seen.values::<T>().chunks(size).map(|row| first(row, greatest)).collect());
    let made = Array::new::<i64>(found, shape);
    Ok(if keep { with_ones(&made, along) } else { made })
}

/// Fails where `NumPy`'s way of sorting shows in the result: the two zeros are equal.
fn orderable(array: &Array) -> R<()> {
    let zeros = |negative: bool| {
        array.values::<f64>().into_iter().any(|number| number == 0.0 && number.is_sign_negative() == negative)
    };
    if array.kind.is_float() && zeros(true) && zeros(false) {
        unsupported("sorting zeros of both signs")
    } else {
        Ok(())
    }
}

fn sorted<T: Number>(row: &mut [T]) {
    // Numbers that are none go last.
    row.sort_unstable_by(|a, b| {
        a.partial_cmp(b).unwrap_or_else(|| a.partial_cmp(a).is_none().cmp(&b.partial_cmp(b).is_none()))
    });
}

/// The array with the numbers of each row along the last axis in order.
pub fn sort(array: &Array, along: Option<usize>) -> R<Array> {
    let Some(along) = along else { return Ok(array.copy(array.kind)) };
    orderable(array)?;
    let (seen, _) = rows(array, &[along]);
    let size = seen.shape.last().copied().unwrap_or(1).max(1);
    let made = with_type!(array.kind, T => {
        let mut values = seen.values::<T>();
        values.chunks_mut(size).for_each(sorted);
        Array::new(values, seen.shape.clone())
    });
    let mut order: Vec<usize> = (0..array.ndim().saturating_sub(1)).collect();
    order.insert(along.min(order.len()), order.len());
    Ok(if array.ndim() == 1 { made } else { made.permuted(&order).ordered_like(array, array.kind) })
}

pub fn median(array: &Array, along: &[usize], keep: bool) -> R<Array> {
    fn middle<T: Number, F: Real>(row: &mut [T]) -> F {
        sorted(row);
        if let Some(last) = row.last().filter(|last| last.partial_cmp(last).is_none()) {
            return F::from_float(last.float());
        }
        let half = row.len() / 2;
        let at = |place: usize| F::from_float(row.get(place).copied().unwrap_or_default().float());
        // A mean starts from zero, which takes the sign of another.
        if row.len() % 2 == 1 {
            at(half).plus(F::zero())
        } else {
            at(half.saturating_sub(1)).plus(at(half)).over(F::one().plus(F::one()))
        }
    }
    let size = folds(array, along);
    if size == 0 {
        return unsupported("the median of nothing, which warns");
    }
    orderable(array)?;
    let (seen, shape) = rows(array, along);
    let made = with_type!(array.kind, T => {
        let mut values = seen.values::<T>();
        if array.kind == Type::F32 {
            Array::new::<f32>(values.chunks_mut(size).map(middle::<T, f32>).collect(), shape)
        } else {
            Array::new::<f64>(values.chunks_mut(size).map(middle::<T, f64>).collect(), shape)
        }
    });
    let kept = (0..made.ndim()).filter_map(|axis| seen.axes().get(axis).copied());
    let made = made.ordered_like(&seen.view(seen.start(), kept), made.kind);
    Ok(if keep { with_ones(&made, along) } else { made })
}

/// `percentile(array, asked)`, where the axes of `asked` come first. A `weak` one is Python's own number.
pub fn percentile(array: &Array, asked: &Array, along: &[usize], weak: bool, keep: bool) -> R<Array> {
    let size = folds(array, along);
    if asked.ndim() > 1 || size == 0 || keep {
        return unsupported("these percentiles");
    }
    orderable(array)?;
    let shares: Vec<f64> = asked.values::<f64>().into_iter().map(|percent| percent / 100.0).collect();
    if !shares.iter().all(|share| (0.0..=1.0).contains(share)) {
        return error(ExcKind::ValueError, "Percentiles must be in the range [0, 100]");
    }
    if array.kind == Type::Bool {
        return binary(Op::Sub, &Operand::Array(array.clone()), &Operand::Array(array.clone())).map(|(made, _)| made);
    }
    let (seen, shape) = rows(array, along);
    let narrow = array.kind == Type::F32 && weak;
    let mut found: Vec<Vec<f64>> = shares.iter().map(|_| Vec::with_capacity(product(&shape))).collect();
    with_type!(array.kind, T => {
        let mut values = seen.values::<T>();
        for row in values.chunks_mut(size) {
            sorted(row);
            let apart = row.last().copied().unwrap_or_default().float() - row.first().copied().unwrap_or_default().float();
            let most: f64 = if array.kind.is_float() { f64::MAX } else { array.kind.bounds().1.as_() };
            if apart.is_nan() || apart > most {
                return unsupported("percentiles of numbers without a bound");
            }
            for (found, share) in found.iter_mut().zip(&shares) {
                found.push(between(row, *share, narrow));
            }
        }
    });
    let mut whole = asked.shape.clone();
    whole.extend(shape);
    let made = Array::new(found.into_iter().flatten().collect(), whole);
    Ok(if narrow { made.copy(Type::F32) } else { made })
}

/// The number at the part `share` of a sorted row, between two of its numbers: `_lerp`.
fn between<T: Number>(row: &[T], share: f64, narrow: bool) -> f64 {
    let last = row.len().saturating_sub(1);
    let place = AsPrimitive::<f64>::as_(last) * share;
    let end = place >= last.as_();
    let below: usize = if end { last } else { place.floor().as_() };
    // One before the first stands for the last.
    let part = if end { place + 1.0 } else { place - place.floor() };
    let at = |at: usize| row.get(at).copied().unwrap_or_default();
    let (low, high) = (at(below), at(if end { last } else { below.saturating_add(1) }));
    if T::TYPE == Type::F32 {
        let (low, high): (f32, f32) = (low.float().as_(), high.float().as_());
        let apart = high - low;
        if narrow {
            let single = |number: f64| AsPrimitive::<f32>::as_(number);
            let (down, up) = (apart * single(1.0 - part), apart * single(part));
            return f64::from(if part >= 0.5 { high - down } else { low + up });
        }
        let (low, high, apart) = (f64::from(low), f64::from(high), f64::from(apart));
        let (down, up) = (apart * (1.0 - part), apart * part);
        return if part >= 0.5 { high - down } else { low + up };
    }
    let apart = if T::TYPE.is_float() {
        high.float() - low.float()
    } else {
        T::from_int(high.int().wrapping_sub(low.int())).float()
    };
    let (down, up) = (apart * (1.0 - part), apart * part);
    if part >= 0.5 { high.float() - down } else { low.float() + up }
}

/// The numbers of an array without repetition, in order, and for each the first place that has it,
/// and how many have it.
pub fn unique(array: &Array) -> R<(Array, Array, Array, Array)> {
    fn unique<T: Number>(array: &Array) -> (Array, Array, Array, Array) {
        let values = array.values::<T>();
        let mut order: Vec<usize> = (0..values.len()).collect();
        let at = |place: &usize| values.get(*place).copied().unwrap_or_default();
        order.sort_by(|a, b| {
            let (a, b) = (at(a), at(b));
            a.partial_cmp(&b).unwrap_or_else(|| a.partial_cmp(&a).is_none().cmp(&b.partial_cmp(&b).is_none()))
        });
        let (mut found, mut first, mut counts): (Vec<T>, Vec<i64>, Vec<i64>) = Default::default();
        let mut inverse = vec![0_i64; values.len()];
        for place in &order {
            let value = at(place);
            let is_none = |number: &T| number.partial_cmp(number).is_none();
            let same = found.last().is_some_and(|last| *last == value || is_none(last) && is_none(&value));
            if !same {
                found.push(value);
                first.push((*place).as_());
                counts.push(0);
            }
            if let Some(count) = counts.last_mut() {
                *count = count.saturating_add(1);
            }
            if let Some(entry) = inverse.get_mut(*place) {
                *entry = counts.len().saturating_sub(1).as_();
            }
        }
        let row = |numbers: Vec<i64>| {
            let shape = vec![numbers.len()];
            Array::new(numbers, shape)
        };
        let shape = vec![found.len()];
        (Array::new(found, shape), row(first), Array::new(inverse, array.shape.clone()), row(counts))
    }
    orderable(array)?;
    Ok(with_type!(array.kind, T => unique::<T>(array)))
}
