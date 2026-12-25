//! Arrays: views of numbers in memory, which other arrays may share.

use super::numbers::{Number, Numbers, Type, cast, with_type};
use num_traits::AsPrimitive;
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::Rc;

#[derive(Clone, Debug)]
pub struct Array {
    data: Rc<Memory>,
    pub kind: Type,
    /// Where the first number is.
    start: usize,
    pub shape: Vec<usize>,
    /// How many numbers further the next one is along each axis.
    pub strides: Vec<isize>,
    pub writable: bool,
}

/// An axis with how far its numbers are apart.
pub type Axis = (usize, isize);

/// What is done with each run of numbers: all of them, where it starts, how far apart its own are
/// and how many there are.
type Work<'a, T> = &'a mut dyn FnMut(&[T], usize, isize, usize);

/// Numbers that more than one array can refer to.
#[derive(Debug)]
struct Memory {
    numbers: RefCell<Numbers>,
    /// How many times something was written.
    changes: Cell<u64>,
}

impl Memory {
    fn change(&self) -> RefMut<'_, Numbers> {
        self.changes.set(self.changes.get().wrapping_add(1));
        self.numbers.borrow_mut()
    }
}

/// The strides of numbers that are side by side, the last axis varying fastest.
fn packed(shape: &[usize]) -> Vec<isize> {
    let mut step = 1_usize;
    let mut strides: Vec<isize> = shape
        .iter()
        .rev()
        .map(|length| {
            let stride = step.as_();
            step = step.wrapping_mul((*length).max(1));
            stride
        })
        .collect();
    strides.reverse();
    strides
}

pub fn product(shape: &[usize]) -> usize {
    shape.iter().fold(1, |size, length| size.saturating_mul(*length))
}

/// `count` steps of `stride` from `start`.
#[inline]
pub fn moved(start: usize, stride: isize, count: usize) -> usize {
    start.wrapping_add_signed(stride.wrapping_mul(count.as_()))
}

/// Axes without those of one entry, where two that lie in a row are one.
pub fn merged(axes: impl IntoIterator<Item = Axis>) -> Vec<Axis> {
    let mut kept: Vec<Axis> = Vec::new();
    for (length, stride) in axes.into_iter().filter(|(length, _)| *length != 1) {
        match kept.last_mut() {
            Some((outer, step)) if *step == stride.wrapping_mul(length.as_()) => {
                (*outer, *step) = (outer.wrapping_mul(length), stride);
            }
            _ => kept.push((length, stride)),
        }
    }
    kept
}

/// Calls `work` with every place that the axes lead to from `start`, the last axis fastest.
pub fn places(axes: &[Axis], start: usize, work: &mut impl FnMut(usize)) {
    match axes {
        [] => work(start),
        [(length, stride)] => (0..*length).for_each(|at| work(moved(start, *stride, at))),
        [(length, stride), inner @ ..] => {
            (0..*length).for_each(|at| places(inner, moved(start, *stride, at), work));
        }
    }
}

/// The shape of what comes from arrays of these shapes together.
pub fn joint_shape(shapes: &[&[usize]]) -> Option<Vec<usize>> {
    let ndim = shapes.iter().map(|shape| shape.len()).max().unwrap_or(0);
    let mut joint = vec![1; ndim];
    for shape in shapes {
        let skipped = ndim.saturating_sub(shape.len());
        for (joint, length) in joint.iter_mut().skip(skipped).zip(*shape) {
            match (*joint, *length) {
                (a, b) if a == b => {}
                (1, length) => *joint = length,
                (_, 1) => {}
                _ => return None,
            }
        }
    }
    Some(joint)
}

/// The order of axes in which the numbers of `arrays` lie in memory, if it is not the usual one:
/// `npyiter_find_best_axis_ordering`.
pub fn memory_order(arrays: &[&Array], ndim: usize) -> Option<Vec<usize>> {
    let step = |array: &Array, axis: usize| {
        let own = axis.checked_sub(ndim.saturating_sub(array.ndim()))?;
        let stride = array.strides.get(own).filter(|_| array.shape.get(own) != Some(&1))?;
        (*stride != 0).then(|| stride.unsigned_abs())
    };
    // Whether the numbers along `outer` are closer to each other than those along `inner`, if that shows.
    let swapped = |outer: usize, inner: usize| {
        let pairs = arrays.iter().filter_map(|array| step(array, outer).zip(step(array, inner)));
        pairs.map(|(outer, inner)| outer < inner).reduce(|all, one| all && one)
    };
    let mut order: Vec<usize> = Vec::with_capacity(ndim);
    // From the innermost axis to the outermost, each as far inside as it belongs.
    for axis in (0..ndim).rev() {
        let mut place = order.len();
        for (at, inner) in order.iter().enumerate().rev() {
            match swapped(axis, *inner) {
                Some(true) => place = at,
                Some(false) => break,
                None => {}
            }
        }
        order.insert(place, axis);
    }
    order.reverse();
    (!order.is_sorted()).then_some(order)
}

/// The order that undoes `order`.
pub fn inverse(order: &[usize]) -> Vec<usize> {
    let mut back = vec![0; order.len()];
    for (place, axis) in order.iter().enumerate() {
        if let Some(entry) = back.get_mut(*axis) {
            *entry = place;
        }
    }
    back
}

impl Array {
    pub fn new<T: Number>(values: Vec<T>, shape: Vec<usize>) -> Self {
        Self::of(T::wrap(values), shape)
    }

    pub fn of(numbers: Numbers, shape: Vec<usize>) -> Self {
        let (kind, strides) = (numbers.kind(), packed(&shape));
        Self {
            data: Rc::new(Memory { numbers: RefCell::new(numbers), changes: Cell::new(0) }),
            kind,
            start: 0,
            shape,
            strides,
            writable: true,
        }
    }

    pub fn filled<T: Number>(value: T, shape: Vec<usize>) -> Self {
        Self::new(vec![value; product(&shape)], shape)
    }

    pub fn size(&self) -> usize {
        product(&self.shape)
    }

    pub const fn ndim(&self) -> usize {
        self.shape.len()
    }

    pub fn axes(&self) -> Vec<Axis> {
        self.shape.iter().copied().zip(self.strides.iter().copied()).collect()
    }

    /// The same numbers seen from another place.
    pub fn view(&self, start: usize, axes: impl IntoIterator<Item = Axis>) -> Self {
        let (shape, strides) = axes.into_iter().unzip();
        Self { start, shape, strides, ..self.clone() }
    }

    pub const fn start(&self) -> usize {
        self.start
    }

    pub fn is_packed(&self) -> bool {
        self.size() == 0 || matches!(merged(self.axes()).as_slice(), [] | [(_, 1)])
    }

    /// Whether only the first axis varies fastest.
    pub fn is_turned(&self) -> bool {
        !self.is_packed() && self.permuted(&(0..self.ndim()).rev().collect::<Vec<_>>()).is_packed()
    }

    /// Whether both can hold the same numbers.
    pub fn shares(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.data, &other.data)
    }

    /// How many times something was written to the memory.
    pub fn changes(&self) -> u64 {
        self.data.changes.get()
    }

    /// The numbers if they are side by side and of the type `T`.
    pub fn slice<T: Number>(&self) -> Option<Ref<'_, [T]>> {
        if self.kind != T::TYPE || !self.is_packed() {
            return None;
        }
        let end = self.start.checked_add(self.size())?;
        Ref::filter_map(self.data.numbers.borrow(), |numbers| T::all(numbers).get(self.start..end)).ok()
    }

    /// Calls `work` with the numbers in runs along the last axes: how many, and how far apart.
    pub fn runs<T: Number>(&self, work: Work<'_, T>) {
        let mut axes = merged(self.axes());
        let (length, stride) = axes.pop().unwrap_or((1, 1));
        if self.size() == 0 {
            return;
        }
        let data = self.data.numbers.borrow();
        let all = T::all(&data);
        places(&axes, self.start, &mut |start| work(all, start, stride, length));
    }

    /// All numbers as those of another type, the last axis varying fastest.
    pub fn values<T: Number>(&self) -> Vec<T> {
        fn gathered<A: Number, T: Number>(array: &Array) -> Vec<T> {
            let mut out: Vec<T> = Vec::with_capacity(array.size());
            array.runs(&mut |all: &[A], start, stride, length| {
                if stride == 1 {
                    let run = all.get(start..start.wrapping_add(length)).unwrap_or_default();
                    out.extend(run.iter().map(|value| cast::<A, T>(*value)));
                } else if let Ok(step @ 2..) = usize::try_from(stride) {
                    let run = all.get(start..).unwrap_or_default().iter().step_by(step).take(length);
                    out.extend(run.map(|value| cast::<A, T>(*value)));
                } else {
                    let at = |at| all.get(moved(start, stride, at)).copied().unwrap_or_default();
                    out.extend((0..length).map(|place| cast::<A, T>(at(place))));
                }
            });
            out
        }
        if let Some(same) = self.slice::<T>() {
            return same.to_vec();
        }
        with_type!(self.kind, A => gathered::<A, T>(self))
    }

    /// The first number, which is the only one of an array without axes.
    pub fn first<T: Number>(&self) -> T {
        self.at(self.start)
    }

    /// The number at a place of the memory.
    pub fn at<T: Number>(&self, place: usize) -> T {
        let data = self.data.numbers.borrow();
        with_type!(self.kind, A => A::all(&data).get(place).copied().map(cast::<A, T>).unwrap_or_default())
    }

    /// An array of its own with the same numbers, in the same order in memory.
    pub fn copy(&self, kind: Type) -> Self {
        self.ordered_like(self, kind)
    }

    /// An array of its own with the same numbers, in the order in memory that `other` has.
    pub fn ordered_like(&self, other: &Self, kind: Type) -> Self {
        memory_order(&[other], self.ndim())
            .map_or_else(|| self.lined(kind), |order| self.permuted(&order).lined(kind).permuted(&inverse(&order)))
    }

    /// An array of its own with the same numbers, the last axis varying fastest.
    pub fn lined(&self, kind: Type) -> Self {
        with_type!(kind, T => Self::new(self.values::<T>(), self.shape.clone()))
    }

    /// The array as one of this shape, whose missing entries repeat.
    pub fn broadcast(&self, shape: &[usize]) -> Option<Self> {
        let skipped = shape.len().checked_sub(self.ndim())?;
        let mut axes: Vec<Axis> = shape.iter().map(|length| (*length, 0)).collect();
        for ((length, stride), (own, step)) in axes.iter_mut().skip(skipped).zip(self.axes()) {
            match own {
                own if own == *length => *stride = if own == 1 { 0 } else { step },
                1 => {}
                _ => return None,
            }
        }
        Some(self.view(self.start, axes))
    }

    /// Writes `values`, one for each entry, at the places of this array.
    pub fn fill<T: Number>(&self, values: &mut dyn Iterator<Item = T>) {
        fn fill<A: Number, T: Number>(array: &Array, values: &mut dyn Iterator<Item = T>) {
            let axes = merged(array.axes());
            let mut data = array.data.change();
            let all = A::all_mut(&mut data);
            places(&axes, array.start, &mut |place| {
                if let (Some(to), Some(value)) = (all.get_mut(place), values.next()) {
                    *to = cast(value);
                }
            });
        }
        if self.size() != 0 {
            with_type!(self.kind, A => fill::<A, T>(self, values));
        }
    }

    /// Writes numbers at places of the memory.
    pub fn scatter<T: Number>(&self, places: &[usize], values: &mut dyn Iterator<Item = T>) {
        fn scatter<A: Number, T: Number>(data: &mut Numbers, places: &[usize], values: &mut dyn Iterator<Item = T>) {
            let all = A::all_mut(data);
            for (place, value) in places.iter().zip(values) {
                if let Some(to) = all.get_mut(*place) {
                    *to = cast(value);
                }
            }
        }
        let mut data = self.data.change();
        with_type!(self.kind, A => scatter::<A, T>(&mut data, places, values));
    }

    /// The numbers at places of the memory.
    pub fn gather<T: Number>(&self, places: &[usize]) -> Vec<T> {
        let data = self.data.numbers.borrow();
        let all = T::all(&data);
        places.iter().map(|place| all.get(*place).copied().unwrap_or_default()).collect()
    }

    /// The array with its axes in another order.
    pub fn permuted(&self, order: &[usize]) -> Self {
        let axes = self.axes();
        self.view(self.start, order.iter().filter_map(|axis| axes.get(*axis).copied()))
    }

    /// The same numbers in another shape, in memory of their own if no view has that.
    pub fn reshaped(&self, shape: &[usize]) -> Self {
        if let Some(axes) = self.divided(shape) {
            return self.view(self.start, axes);
        }
        let from = if self.is_packed() { self.clone() } else { self.lined(self.kind) };
        let axes: Vec<Axis> = shape.iter().copied().zip(packed(shape)).collect();
        from.view(from.start, axes)
    }

    /// The axes of `shape` as parts of those that the array has, if they are.
    fn divided(&self, shape: &[usize]) -> Option<Vec<Axis>> {
        let mut own = merged(self.axes()).into_iter().rev();
        let (mut left, mut stride) = own.next().unwrap_or((1, 1));
        let mut axes = Vec::with_capacity(shape.len());
        for length in shape.iter().rev() {
            if left == 1 && *length != 1 {
                (left, stride) = own.next()?;
            }
            axes.push((*length, stride));
            left = left.checked_div(*length).filter(|parts| parts.checked_mul(*length) == Some(left))?;
            stride = stride.wrapping_mul(length.as_());
        }
        axes.reverse();
        Some(axes)
    }

    /// All numbers in one row, side by side.
    pub fn row(&self) -> Self {
        let from = if self.is_packed() { self.clone() } else { self.lined(self.kind) };
        from.reshaped(&[self.size()])
    }

    /// The bytes of all numbers in order.
    pub fn bytes(&self) -> Vec<u8> {
        if let Some(bytes) = self.slice::<u8>() {
            return bytes.to_vec();
        }
        let mut out = Vec::with_capacity(self.size().saturating_mul(self.kind.size()));
        with_type!(self.kind, T => self.values::<T>().into_iter().for_each(|value| value.put(&mut out)));
        out
    }
}
