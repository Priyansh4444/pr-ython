//! What stands in the brackets after an array: which numbers it stands for.

use super::array::{Array, Axis, joint_shape, merged, moved, places, product};
use super::elementwise::{error, shown};
use super::numbers::Type;
use super::numbers::{Number, with_type};
use crate::py::interp::{R, slice_indices, unsupported};
use crate::py::value::ExcKind;
use num_traits::AsPrimitive;

/// One of the parts between the commas.
#[derive(Clone, Debug)]
pub enum Part {
    At(i64),
    Slice(Option<i64>, Option<i64>, i64),
    /// `None`, which makes an axis of one entry.
    New,
    /// `...`
    Rest,
    /// Integers that say which entries of an axis there are.
    Entries(Array),
    /// Whether each entry of as many axes as it has itself is there.
    Mask(Array),
}

/// What an index leads to.
#[derive(Debug)]
pub enum Target {
    View(Array),
    Scattered(Scattered),
}

/// Numbers that lie anywhere in the memory of an array.
#[derive(Debug)]
pub struct Scattered {
    places: Vec<usize>,
    /// Their shape in the order in which `places` has them.
    shape: Vec<usize>,
    /// Which axis of `shape` each axis of the result is.
    order: Vec<usize>,
}

/// One array of entries along an axis.
struct Chosen {
    entries: Array,
    axis: usize,
    length: usize,
    stride: isize,
}

/// The entry `at` of an axis with `length` of them, where negative ones count from the end.
fn entry(at: i64, axis: usize, length: usize) -> R<usize> {
    let from_end = if at < 0 { at.saturating_add(length.as_()) } else { at };
    match usize::try_from(from_end) {
        Ok(entry) if entry < length => Ok(entry),
        _ => error(ExcKind::IndexError, format!("index {at} is out of bounds for axis {axis} with size {length}")),
    }
}

/// Where the numbers are that are not zero, as one array of entries for each axis.
pub fn nonzero(array: &Array) -> Vec<Array> {
    let mask = array.values::<bool>();
    let count = mask.iter().filter(|set| **set).count();
    let ndim = array.ndim();
    let mut entries = Vec::with_capacity(count.saturating_mul(ndim));
    let mut found = vec![0; ndim];
    for (at, _) in mask.iter().enumerate().filter(|(_, set)| **set) {
        let mut rest = at;
        for (entry, length) in found.iter_mut().zip(&array.shape).rev() {
            *entry = rest.checked_rem(*length).unwrap_or(0).as_();
            rest = rest.checked_div(*length).unwrap_or(0);
        }
        entries.extend_from_slice(&found);
    }
    // They lie together for each number.
    let all = Array::new::<i64>(entries, vec![count, ndim]);
    (0..ndim).map(|axis| all.view(axis, [(count, ndim.as_())])).collect()
}

impl Part {
    const fn axes(&self) -> usize {
        match self {
            Self::New | Self::Rest => 0,
            Self::Mask(mask) => mask.ndim(),
            _ => 1,
        }
    }
}

/// The parts with a full slice for every axis that none of them is about.
fn complete(array: &Array, parts: &[Part]) -> R<Vec<Part>> {
    let given = parts.iter().map(Part::axes).sum();
    let Some(missing) = array.ndim().checked_sub(given) else {
        let ndim = array.ndim();
        return error(
            ExcKind::IndexError,
            format!("too many indices for array: array is {ndim}-dimensional, but {given} were indexed"),
        );
    };
    let mut all = Vec::with_capacity(array.ndim());
    let mut rests = 0_usize;
    for part in parts {
        if matches!(part, Part::Rest) {
            rests = rests.saturating_add(1);
            all.extend(std::iter::repeat_n(Part::Slice(None, None, 1), missing));
        } else {
            all.push(part.clone());
        }
    }
    match rests {
        0 => all.extend(std::iter::repeat_n(Part::Slice(None, None, 1), missing)),
        1 => {}
        _ => return error(ExcKind::IndexError, "an index can only have a single ellipsis ('...')"),
    }
    Ok(all)
}

/// Which numbers of `array` the parts of an index stand for.
pub fn target(array: &Array, parts: &[Part]) -> R<Target> {
    let parts = complete(array, parts)?;
    let scattered = parts.iter().any(|part| matches!(part, Part::Entries(_) | Part::Mask(_)));
    let mut left = array.axes().into_iter().enumerate();
    let mut origin = array.start();
    let mut kept: Vec<Axis> = Vec::new();
    let mut chosen: Vec<Chosen> = Vec::new();
    // Between which axes that are kept the chosen entries go, and the last part that was about them.
    let mut between: Option<(usize, usize)> = None;
    let mut apart = false;
    for (at, part) in parts.iter().enumerate() {
        if scattered && matches!(part, Part::At(_) | Part::Entries(_) | Part::Mask(_)) {
            apart |= between.is_some_and(|(_, last)| last.saturating_add(1) != at);
            between = Some((between.map_or(kept.len(), |(place, _)| place), at));
        }
        match part {
            Part::New | Part::Rest => kept.push((1, 0)),
            Part::At(index) => {
                let Some((axis, (length, stride))) = left.next() else { continue };
                origin = moved(origin, stride, entry(*index, axis, length)?);
            }
            Part::Slice(low, high, step) => {
                let Some((_, (length, stride))) = left.next() else { continue };
                let (first, end, step) = slice_indices(length, *low, *high, *step);
                let count = crate::py::value::range_len(first, end, step);
                let count = usize::try_from(count).unwrap_or(0);
                if count > 0 {
                    origin = moved(origin, stride, usize::try_from(first).unwrap_or(0));
                }
                kept.push((count, stride.wrapping_mul(step.as_())));
            }
            Part::Entries(entries) => {
                let Some((axis, (length, stride))) = left.next() else { continue };
                chosen.push(Chosen { entries: entries.clone(), axis, length, stride });
            }
            Part::Mask(mask) => {
                for (entries, size) in nonzero(mask).into_iter().zip(&mask.shape) {
                    let Some((axis, (length, stride))) = left.next() else { continue };
                    if length != *size {
                        return error(
                            ExcKind::IndexError,
                            format!(
                                "boolean index did not match indexed array along axis {axis}; size of axis is \
                                 {length} but size of corresponding boolean axis is {size}"
                            ),
                        );
                    }
                    chosen.push(Chosen { entries, axis, length, stride });
                }
            }
        }
    }
    let view = array.view(origin, kept);
    let place = between.map_or(0, |(place, _)| if apart { 0 } else { place });
    if scattered { scatter(&view, &chosen, place).map(Target::Scattered) } else { Ok(Target::View(view)) }
}

/// The numbers at the `chosen` entries, each with all that `kept` leads to. The axes of the entries
/// go before the axis `place` of those.
fn scatter(kept: &Array, chosen: &[Chosen], place: usize) -> R<Scattered> {
    let shapes: Vec<&[usize]> = chosen.iter().map(|chosen| chosen.entries.shape.as_slice()).collect();
    let Some(joint) = joint_shape(&shapes) else {
        let shapes: Vec<String> = shapes.iter().map(|shape| shown(shape)).collect();
        let message = format!(
            "shape mismatch: indexing arrays could not be broadcast together with shapes {} ",
            shapes.join(" ")
        );
        return error(ExcKind::IndexError, message);
    };
    let count = product(&joint);
    let mut starts = vec![kept.start(); count];
    for Chosen { entries, axis, length, stride } in chosen {
        let Some(entries) = entries.broadcast(&joint) else { return unsupported("these entries of an array") };
        for (start, at) in starts.iter_mut().zip(entries.values::<i64>()) {
            *start = moved(*start, *stride, entry(at, *axis, *length)?);
        }
    }
    // Those that are kept go in the order of the memory.
    let mut sorted: Vec<(usize, Axis)> = kept.axes().into_iter().enumerate().collect();
    sorted.sort_by_key(|(_, (_, stride))| std::cmp::Reverse(stride.unsigned_abs()));
    let inner = merged(sorted.iter().map(|(_, axis)| *axis));
    let found = if inner.is_empty() {
        starts
    } else {
        let mut found = Vec::with_capacity(count.saturating_mul(kept.size()));
        for start in starts {
            places(&inner, start, &mut |place| found.push(place));
        }
        found
    };
    let mut shape = joint.clone();
    shape.extend(sorted.iter().map(|(_, (length, _))| length));
    let mut order: Vec<usize> = (0..kept.ndim())
        .map(|axis| sorted.iter().position(|(from, _)| *from == axis).unwrap_or(0).saturating_add(joint.len()))
        .collect();
    let after = order.split_off(place.min(order.len()));
    order.extend(0..joint.len());
    order.extend(after);
    Ok(Scattered { places: found, shape, order })
}

impl Scattered {
    pub fn get(&self, array: &Array) -> Array {
        with_type!(array.kind, T => Array::new(array.gather::<T>(&self.places), self.shape.clone()))
            .permuted(&self.order)
    }

    /// Writes numbers, for each entry in the order of the result.
    fn set(&self, array: &Array, value: &Array) -> R<()> {
        let result: Vec<usize> = self.order.iter().filter_map(|axis| self.shape.get(*axis).copied()).collect();
        let Ok(value) = fitted(value, &result) else {
            let (from, to) = (shown(&value.shape), shown(&result));
            let message = format!(
                "shape mismatch: value array of shape {from} could not be broadcast to indexing result of shape {to}"
            );
            return error(ExcKind::ValueError, message);
        };
        let mut back = vec![0; self.order.len()];
        for (axis, from) in self.order.iter().enumerate() {
            if let Some(entry) = back.get_mut(*from) {
                *entry = axis;
            }
        }
        let value = value.permuted(&back);
        with_type!(value.kind, T => array.scatter(&self.places, &mut value.values::<T>().into_iter()));
        Ok(())
    }
}

/// `value` as many times as `shape` has entries.
fn fitted(value: &Array, shape: &[usize]) -> R<Array> {
    // Axes of one entry in front do not count.
    let extra = value.ndim().saturating_sub(shape.len());
    let extra = value.shape.iter().take(extra).take_while(|length| **length == 1).count();
    let bare = value.view(value.start(), value.axes().into_iter().skip(extra));
    bare.broadcast(shape).map_or_else(
        || {
            error(
                ExcKind::ValueError,
                format!(
                    "could not broadcast input array from shape {} into shape {}",
                    shown(&bare.shape),
                    shown(shape)
                ),
            )
        },
        Ok,
    )
}

/// `array[target] = value`, whose numbers take the type of the array.
pub fn assign(array: &Array, target: &Target, value: &Array) -> R<()> {
    if !array.writable {
        return error(ExcKind::ValueError, "assignment destination is read-only");
    }
    // What is read must not have changed yet.
    let value = if array.shares(value) { value.copy(value.kind) } else { value.clone() };
    match target {
        Target::Scattered(scattered) => scattered.set(array, &value),
        Target::View(view) => {
            if value.size() == 1 {
                fitted(&value, &view.shape)?;
                with_type!(view.kind, T => view.fill(&mut std::iter::repeat(value.first::<T>())));
                return Ok(());
            }
            let value = fitted(&value, &view.shape)?;
            with_type!(value.kind, T => view.fill(&mut value.values::<T>().into_iter()));
            Ok(())
        }
    }
}

/// What a mask picks is a new row, also of an array with several axes: the common case, done in one
/// pass.
pub fn picked(array: &Array, mask: &Array) -> Option<Array> {
    fn picked<T: Number>(array: &Array, mask: &[bool]) -> Option<Array> {
        let numbers = array.slice::<T>()?;
        let found: Vec<T> = numbers.iter().zip(mask).filter(|(_, set)| **set).map(|(number, _)| *number).collect();
        let shape = vec![found.len()];
        Some(Array::new(found, shape))
    }
    if array.shape != mask.shape || mask.kind != Type::Bool {
        return None;
    }
    let mask = mask.slice::<bool>()?;
    with_type!(array.kind, T => picked::<T>(array, &mask))
}
