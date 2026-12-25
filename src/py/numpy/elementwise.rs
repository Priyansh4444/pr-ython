//! What is done number by number: operators and the functions `NumPy` calls ufuncs.

use super::array::{Array, inverse, joint_shape, memory_order, product};
use super::numbers::{Kind, Number, Real, Type, with_type};
use crate::py::interp::{Interp, R, unsupported};
use crate::py::value::ExcKind;
use std::cell::Ref;

/// Something to calculate with. Python's own numbers take the type of what they meet.
#[derive(Clone, Debug)]
pub enum Operand {
    Array(Array),
    Int(i64),
    Float(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    And,
    Or,
    Xor,
    ShiftLeft,
    ShiftRight,
    Max,
    Min,
    Hypot,
    Arctan2,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

impl Op {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Sub => "subtract",
            Self::Mul => "multiply",
            Self::Div => "divide",
            Self::FloorDiv => "floor_divide",
            Self::Mod => "remainder",
            Self::Pow => "power",
            Self::And => "bitwise_and",
            Self::Or => "bitwise_or",
            Self::Xor => "bitwise_xor",
            Self::ShiftLeft => "left_shift",
            Self::ShiftRight => "right_shift",
            Self::Max => "maximum",
            Self::Min => "minimum",
            Self::Hypot => "hypot",
            Self::Arctan2 => "arctan2",
            Self::Equal => "equal",
            Self::NotEqual => "not_equal",
            Self::Less => "less",
            Self::LessEqual => "less_equal",
            Self::Greater => "greater",
            Self::GreaterEqual => "greater_equal",
        }
    }

    pub const fn compares(self) -> bool {
        matches!(self, Self::Equal | Self::NotEqual | Self::Less | Self::LessEqual | Self::Greater | Self::GreaterEqual)
    }

    fn holds<T: PartialOrd>(self, a: &T, b: &T) -> bool {
        match self {
            Self::Equal => a == b,
            Self::NotEqual => a != b,
            Self::Less => a < b,
            Self::LessEqual => a <= b,
            Self::Greater => a > b,
            _ => a >= b,
        }
    }
}

/// What the processor noted while it calculated, which `NumPy` warns about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trouble {
    pub by_zero: bool,
    pub overflow: bool,
    pub invalid: bool,
}

/// The numbers of an operand, for each entry of the result.
enum Side<'a, T> {
    Shared(Ref<'a, [T]>),
    Own(Vec<T>),
    One(T),
}

impl<T: Number> Side<'_, T> {
    fn many(&self) -> Result<&[T], T> {
        match self {
            Side::Shared(values) => Ok(values),
            Side::Own(values) => Ok(values),
            Side::One(value) => Err(*value),
        }
    }
}

impl Operand {
    pub fn shape(&self) -> &[usize] {
        if let Self::Array(array) = self { &array.shape } else { &[] }
    }

    /// The type of its numbers beside others of the type `with`.
    fn kind_beside(&self, with: Option<Type>) -> Type {
        let weak = |least: Kind, own: Type| match with {
            Some(kind) if kind.kind() >= least => kind,
            _ => own,
        };
        match self {
            Self::Array(array) => array.kind,
            Self::Int(_) => weak(Kind::Unsigned, Type::I64),
            Self::Float(_) => weak(Kind::Float, Type::F64),
        }
    }

    const fn strong(&self) -> Option<Type> {
        if let Self::Array(array) = self { Some(array.kind) } else { None }
    }

    /// The numbers as those of the type `T`, once for each entry of `shape` unless there is one.
    fn side<T: Number>(&self, shape: &[usize]) -> Side<'_, T> {
        match self {
            Self::Int(value) => Side::One(T::from_int(*value)),
            Self::Float(value) => Side::One(T::from_float(*value)),
            Self::Array(array) if array.size() == 1 => Side::One(array.first()),
            Self::Array(array) if array.shape == shape => {
                array.slice::<T>().map_or_else(|| Side::Own(array.values()), Side::Shared)
            }
            Self::Array(array) => Side::Own(array.broadcast(shape).map(|array| array.values()).unwrap_or_default()),
        }
    }

    pub fn array(&self) -> Array {
        match self {
            Self::Array(array) => array.clone(),
            Self::Int(value) => Array::filled(*value, Vec::new()),
            Self::Float(value) => Array::filled(*value, Vec::new()),
        }
    }
}

pub fn error<T>(kind: ExcKind, message: impl Into<String>) -> R<T> {
    Err(Interp::exact(kind, message))
}

/// A shape as messages show it.
pub fn shown(shape: &[usize]) -> String {
    let lengths: Vec<String> = shape.iter().map(ToString::to_string).collect();
    if let [one] = lengths.as_slice() { format!("({one},)") } else { format!("({})", lengths.join(",")) }
}

/// The shape of what comes from arrays of these shapes. An error names the `others` as well.
pub fn joint(shapes: &[&[usize]], others: &[&[usize]]) -> R<Vec<usize>> {
    joint_shape(shapes).map_or_else(
        || {
            let shapes: String = shapes.iter().chain(others).map(|shape| shown(shape) + " ").collect();
            error(ExcKind::ValueError, format!("operands could not be broadcast together with shapes {shapes}"))
        },
        Ok,
    )
}

/// The type in which `op` calculates, if there is one.
pub fn result_type(op: Op, a: &Operand, b: &Operand) -> R<Type> {
    let (left, right) = (a.kind_beside(b.strong()), b.kind_beside(a.strong()));
    let joined = left.joined(right);
    Ok(match op {
        Op::Div if !joined.is_float() => Type::F64,
        Op::Hypot | Op::Arctan2 if !joined.is_float() => match joined.size() {
            1 => return unsupported("floats of 16 bits"),
            2 => Type::F32,
            _ => Type::F64,
        },
        Op::Sub if joined == Type::Bool => {
            return error(
                ExcKind::TypeError,
                "numpy boolean subtract, the `-` operator, is not supported, use the bitwise_xor, the `^` operator, \
                 or the logical_xor function instead.",
            );
        }
        Op::FloorDiv | Op::Mod | Op::Pow | Op::ShiftLeft | Op::ShiftRight if joined == Type::Bool => Type::I8,
        Op::And | Op::Or | Op::Xor | Op::ShiftLeft | Op::ShiftRight if joined.is_float() => {
            return error(
                ExcKind::TypeError,
                format!(
                    "ufunc '{}' not supported for the input types, and the inputs could not be safely coerced to any \
                     supported types according to the casting rule ''safe''",
                    op.name()
                ),
            );
        }
        _ => joined,
    })
}

/// An integer of Python's as one of type `kind`, which has to hold it.
pub fn fitting(value: i64, kind: Type) -> R<()> {
    let (least, greatest) = kind.bounds();
    if kind.is_integer() && !(least..=greatest).contains(&value.into()) {
        return error(ExcKind::OverflowError, format!("Python integer {value} out of bounds for {}", kind.name()));
    }
    Ok(())
}

/// Runs `make` on arrays whose last axis varies fastest in memory, and gives the result their order.
pub fn in_memory_order(operands: &[Operand], make: &mut dyn FnMut(&[Operand]) -> R<Array>) -> R<Array> {
    let arrays: Vec<&Array> =
        operands.iter().filter_map(|side| if let Operand::Array(array) = side { Some(array) } else { None }).collect();
    let ndim = arrays.iter().map(|array| array.ndim()).max().unwrap_or(0);
    let Some(order) = memory_order(&arrays, ndim) else { return make(operands) };
    let turned = |side: &Operand| match side {
        Operand::Array(array) => {
            let mut shape = vec![1; ndim.saturating_sub(array.ndim())];
            shape.extend(&array.shape);
            let whole = array.broadcast(&shape).unwrap_or_else(|| array.clone());
            Operand::Array(whole.permuted(&order))
        }
        other => other.clone(),
    };
    let result = make(&operands.iter().map(turned).collect::<Vec<_>>())?;
    Ok(result.permuted(&inverse(&order)))
}

/// `shape` as an array that `make` makes, with its axes in memory in the order of those of `arrays`.
pub fn laid_like(arrays: &[Array], shape: &[usize], make: impl FnOnce(Vec<usize>) -> R<Array>) -> R<Array> {
    let Some(order) = memory_order(&arrays.iter().collect::<Vec<_>>(), shape.len()) else {
        return make(shape.to_vec());
    };
    let turned = order.iter().filter_map(|axis| shape.get(*axis).copied()).collect();
    Ok(make(turned)?.permuted(&inverse(&order)))
}

fn zipped<T: Number, U: Number>(a: &Side<'_, T>, b: &Side<'_, T>, size: usize, work: impl Fn(T, T) -> U) -> Vec<U> {
    crate::py::pillow::vectorised(|| match (a.many(), b.many()) {
        (Ok(a), Ok(b)) => a.iter().zip(b).map(|(a, b)| work(*a, *b)).collect(),
        (Ok(a), Err(b)) => a.iter().map(|a| work(*a, b)).collect(),
        (Err(a), Ok(b)) => b.iter().map(|b| work(a, *b)).collect(),
        (Err(a), Err(b)) => vec![work(a, b); size],
    })
}

/// `op` for numbers of one type.
trait Calculates: Number {
    fn calculate(op: Op, a: &Side<'_, Self>, b: &Side<'_, Self>, size: usize, trouble: &mut Trouble) -> R<Vec<Self>>;
}

macro_rules! integers {
    ($($number:ty)+) => {
        $(impl Calculates for $number {
            fn calculate(
                op: Op,
                a: &Side<'_, Self>,
                b: &Side<'_, Self>,
                size: usize,
                trouble: &mut Trouble,
            ) -> R<Vec<Self>> {
                let any = |side: &Side<'_, Self>, bad: &dyn Fn(Self) -> bool| match side.many() {
                    Ok(values) => values.iter().any(|value| bad(*value)),
                    Err(value) => bad(value),
                };
                match op {
                    Op::FloorDiv | Op::Mod => trouble.by_zero = any(b, &|value| value == 0),
                    Op::Pow if any(b, &|value| value < Self::default()) => {
                        return error(ExcKind::ValueError, "Integers to negative integer powers are not allowed.");
                    }
                    _ => {}
                }
                Ok(match op {
                    Op::Add => zipped(a, b, size, Self::wrapping_add),
                    Op::Sub => zipped(a, b, size, Self::wrapping_sub),
                    Op::Mul => zipped(a, b, size, Self::wrapping_mul),
                    Op::FloorDiv => zipped(a, b, size, |a, b| {
                        let quotient = a.checked_div(b).unwrap_or(if b == 0 { 0 } else { Self::MIN });
                        let inexact = a.wrapping_rem_or_zero(b) != 0;
                        let below = inexact && (a < Self::default()) != (b < Self::default());
                        quotient.wrapping_sub(below.into())
                    }),
                    Op::Mod => zipped(a, b, size, |a, b| {
                        let rest = a.wrapping_rem_or_zero(b);
                        let other = rest != 0 && (rest < Self::default()) != (b < Self::default());
                        if other { rest.wrapping_add(b) } else { rest }
                    }),
                    Op::Pow => zipped(a, b, size, |mut base, mut power| {
                        let mut result: Self = 1;
                        while power > 0 {
                            if power & 1 == 1 {
                                result = result.wrapping_mul(base);
                            }
                            power >>= 1;
                            base = base.wrapping_mul(base);
                        }
                        result
                    }),
                    Op::And => zipped(a, b, size, |a, b| a & b),
                    Op::Or => zipped(a, b, size, |a, b| a | b),
                    Op::Xor => zipped(a, b, size, |a, b| a ^ b),
                    Op::ShiftLeft => {
                        zipped(a, b, size, |a, b| u32::try_from(b).ok().and_then(|by| a.checked_shl(by)).unwrap_or(0))
                    }
                    Op::ShiftRight => zipped(a, b, size, |a, b| {
                        let gone = if a < Self::default() { Self::MAX.wrapping_add(Self::MIN) } else { 0 };
                        u32::try_from(b).ok().and_then(|by| a.checked_shr(by)).unwrap_or(gone)
                    }),
                    Op::Max => zipped(a, b, size, Ord::max),
                    Op::Min => zipped(a, b, size, Ord::min),
                    _ => return unsupported(op.name()),
                })
            }
        })+
    };
}

/// The remainder, where none is left by zero.
trait Remainder {
    fn wrapping_rem_or_zero(self, divisor: Self) -> Self;
}

macro_rules! remainders {
    ($($number:ty)+) => {
        $(impl Remainder for $number {
            #[inline]
            fn wrapping_rem_or_zero(self, divisor: Self) -> Self {
                self.checked_rem(divisor).unwrap_or(0)
            }
        })+
    };
}

remainders!(i8 u8 i16 u16 i32 u32 i64 u64);
integers!(i8 u8 i16 u16 i32 u32 i64 u64);

/// The quotient, rounded down, and the remainder that has the sign of `b`: `npy_divmod`.
fn divided<F: Real>(a: F, b: F) -> (F, F) {
    let mut rest = a.remainder(b);
    if b.is_zero() {
        return (a.over(b), rest);
    }
    let mut quotient = a.minus(rest).over(b);
    if rest.is_zero() {
        rest = F::zero().copysign(b);
    } else if (b < F::zero()) != (rest < F::zero()) {
        rest = rest.plus(b);
        quotient = quotient.minus(F::one());
    }
    if quotient.is_zero() {
        return (F::zero().copysign(a.over(b)), rest);
    }
    let floor = quotient.floor();
    (if quotient.minus(floor) > F::HALF { floor.plus(F::one()) } else { floor }, rest)
}

fn powers<F: Real>(a: &Side<'_, F>, b: &Side<'_, F>, size: usize) -> Vec<F> {
    if let Err(power) = b.many() {
        if power == F::one().plus(F::one()) {
            return zipped(a, b, size, |a, _| a.times(a));
        }
        if power == F::HALF {
            return zipped(a, b, size, |a, _| a.sqrt());
        }
    }
    zipped(a, b, size, F::powf)
}

macro_rules! floats {
    ($($number:ty)+) => {
        $(impl Calculates for $number {
            fn calculate(
                op: Op,
                a: &Side<'_, Self>,
                b: &Side<'_, Self>,
                size: usize,
                trouble: &mut Trouble,
            ) -> R<Vec<Self>> {
                let out = match op {
                    Op::Add => zipped(a, b, size, |a, b| a + b),
                    Op::Sub => zipped(a, b, size, |a, b| a - b),
                    Op::Mul => zipped(a, b, size, |a, b| a * b),
                    Op::Div => zipped(a, b, size, |a, b| a / b),
                    Op::FloorDiv => zipped(a, b, size, |a, b| divided(a, b).0),
                    Op::Mod => zipped(a, b, size, |a, b| divided(a, b).1),
                    Op::Pow => powers(a, b, size),
                    Op::Hypot => zipped(a, b, size, Self::hypot),
                    Op::Arctan2 => zipped(a, b, size, Self::atan2),
                    Op::Max => return Ok(zipped(a, b, size, |a, b| if a >= b || a.is_nan() { a } else { b })),
                    Op::Min => return Ok(zipped(a, b, size, |a, b| if a <= b || a.is_nan() { a } else { b })),
                    _ => return unsupported(op.name()),
                };
                if out.iter().fold(true, |finite, value| finite & value.is_finite()) {
                    return Ok(out);
                }
                let at = |side: &Side<'_, Self>, place: usize| {
                    side.many().map_or_else(|one| one, |values| values.get(place).copied().unwrap_or_default())
                };
                for (place, value) in out.iter().enumerate() {
                    let (a, b) = (at(a, place), at(b, place));
                    if value.is_nan() {
                        trouble.invalid |= !a.is_nan() && !b.is_nan();
                    } else if value.is_infinite() && a.is_finite() && b.is_finite() {
                        let by_zero = matches!(op, Op::Div | Op::FloorDiv) && b == 0.0 || op == Op::Pow && a == 0.0;
                        trouble.by_zero |= by_zero;
                        trouble.overflow |= !by_zero;
                    }
                }
                Ok(out)
            }
        })+
    };
}

floats!(f32 f64);

impl Calculates for bool {
    fn calculate(op: Op, a: &Side<'_, Self>, b: &Side<'_, Self>, size: usize, _: &mut Trouble) -> R<Vec<Self>> {
        Ok(match op {
            Op::Add | Op::Or | Op::Max => zipped(a, b, size, |a, b| a | b),
            Op::Mul | Op::And | Op::Min => zipped(a, b, size, |a, b| a & b),
            Op::Xor => zipped(a, b, size, |a, b| a ^ b),
            _ => return unsupported(op.name()),
        })
    }
}

/// `a op b`, and what was wrong with some of the numbers.
pub fn binary(op: Op, a: &Operand, b: &Operand) -> R<(Array, Trouble)> {
    let kind = result_type(op, a, b)?;
    joint(&[a.shape(), b.shape()], &[])?;
    let mut trouble = Trouble::default();
    for (side, other) in [(a, b), (b, a)] {
        let Operand::Int(value) = side else { continue };
        if fitting(*value, kind).is_ok() {
            continue;
        }
        if !op.compares() {
            fitting(*value, kind)?;
        }
        // No number of the array is as large, or as small.
        let mirrored = if std::ptr::eq(side, a) { op.holds(value, &0) } else { op.holds(&0, value) };
        return Ok((Array::filled(mirrored, other.shape().to_vec()), trouble));
    }
    let made = in_memory_order(&[a.clone(), b.clone()], &mut |sides| {
        let [a, b] = sides else { return unsupported(op.name()) };
        let shape = joint_shape(&[a.shape(), b.shape()]).unwrap_or_default();
        let size = product(&shape);
        with_type!(kind, T => {
            let (a, b) = (a.side::<T>(&shape), b.side::<T>(&shape));
            // One for each entry, also where an array of one number has several axes.
            if op.compares() {
                return Ok(Array::new(zipped(&a, &b, size, |a, b| op.holds(&a, &b)), shape));
            }
            T::calculate(op, &a, &b, size, &mut trouble).map(|values| Array::new(values, shape))
        })
    })?;
    Ok((made, trouble))
}

/// Functions of one number that have a float for a result.
pub fn float_function(name: &str) -> Option<fn(f64) -> f64> {
    Some(match name {
        "sqrt" => f64::sqrt,
        "exp" => f64::exp,
        "log" => f64::ln,
        "log2" => f64::log2,
        "log10" => f64::log10,
        "log1p" => f64::ln_1p,
        "expm1" => f64::exp_m1,
        "arctan" => f64::atan,
        "arcsin" => f64::asin,
        "arccos" => f64::acos,
        "tan" => f64::tan,
        "sinh" => f64::sinh,
        "cosh" => f64::cosh,
        "rint" => f64::round_ties_even,
        "radians" | "deg2rad" => |degrees| degrees * (std::f64::consts::PI / 180.0),
        "degrees" | "rad2deg" => |radians| radians * (180.0 / std::f64::consts::PI),
        _ => return None,
    })
}

fn float_function_of_32(name: &str) -> Option<fn(f32) -> f32> {
    Some(match name {
        "sqrt" => f32::sqrt,
        "log2" => f32::log2,
        "log10" => f32::log10,
        "log1p" => f32::ln_1p,
        "rint" => f32::round_ties_even,
        _ => return None,
    })
}

/// `work` of every number.
pub fn mapped<T: Number, U: Number>(array: &Array, work: impl Fn(T) -> U) -> R<Array> {
    in_memory_order(&[Operand::Array(array.clone())], &mut |sides| {
        let [Operand::Array(array)] = sides else { return unsupported("a function of no array") };
        let values = array.slice::<T>().map_or_else(
            || array.values::<T>().into_iter().map(&work).collect(),
            |values| crate::py::pillow::vectorised(|| values.iter().map(|value| work(*value)).collect()),
        );
        Ok(Array::new(values, array.shape.clone()))
    })
}

/// What is wrong with some of the results of a function.
fn trouble_of<F: Real>(name: &str, from: &Array, to: &Array) -> Trouble {
    let mut trouble = Trouble::default();
    let finite = |array: &Array| {
        array.slice::<F>().is_some_and(|values| values.iter().fold(true, |finite, value| finite & value.is_finite()))
    };
    if finite(to) {
        return trouble;
    }
    for (from, to) in from.values::<F>().into_iter().zip(to.values::<F>()) {
        trouble.invalid |= to.is_nan() && !from.is_nan();
        if to.is_infinite() && from.is_finite() {
            let pole = name.starts_with("log");
            trouble.by_zero |= pole;
            trouble.overflow |= !pole;
        }
    }
    trouble
}

/// `name` of every number.
pub fn unary(name: &str, array: &Array) -> R<(Array, Trouble)> {
    let same = |made: R<Array>| made.map(|made| (made, Trouble::default()));
    let kind = array.kind;
    match name {
        "sign" if kind == Type::Bool => return unsupported("the sign of truth"),
        "square" if kind == Type::Bool => return Ok((array.copy(Type::I8), Trouble::default())),
        "isnan" => return same(mapped(array, |value: f64| value.is_nan())),
        "isinf" => return same(mapped(array, |value: f64| value.is_infinite())),
        "isfinite" => return same(mapped(array, |value: f64| value.is_finite())),
        "logical_not" => return same(mapped(array, |value: bool| !value)),
        "positive" | "floor" | "ceil" | "trunc" if !kind.is_float() => {
            return Ok((array.copy(kind), Trouble::default()));
        }
        "invert" if kind.is_float() => {
            return error(
                ExcKind::TypeError,
                "ufunc 'invert' not supported for the input types, and the inputs could not be safely coerced to any \
                 supported types according to the casting rule ''safe''",
            );
        }
        "negative" if kind == Type::Bool => {
            return error(
                ExcKind::TypeError,
                "The numpy boolean negative, the `-` operator, is not supported, use the `~` operator or the \
                 logical_not function instead.",
            );
        }
        "invert" if kind == Type::Bool => return same(mapped(array, |value: bool| !value)),
        "absolute" if kind == Type::Bool => return same(mapped(array, |value: bool| value)),
        "absolute" | "negative" | "sign" | "square" | "invert" if !kind.is_float() => {
            return same(whole_function(name, array));
        }
        "absolute" | "negative" | "sign" | "square" | "positive" | "floor" | "ceil" | "trunc" => {
            let made = if kind == Type::F32 {
                plain_function::<f32>(name, array)
            } else {
                plain_function::<f64>(name, array)
            }?;
            let trouble = if name == "square" && kind == Type::F64 {
                trouble_of::<f64>(name, array, &made)
            } else {
                Trouble::default()
            };
            return Ok((made, trouble));
        }
        _ => {}
    }
    if kind.size() < 2 {
        return unsupported("floats of 16 bits");
    }
    if kind == Type::F32 || kind.size() == 2 {
        let array = &if kind == Type::F32 { array.clone() } else { array.copy(Type::F32) };
        let Some(function) = float_function_of_32(name) else { return unsupported(format!("{name} of 32 bits")) };
        let made = mapped(array, function)?;
        let trouble = trouble_of::<f32>(name, array, &made);
        return Ok((made, trouble));
    }
    let Some(function) = float_function(name) else { return unsupported(name) };
    let from = if kind == Type::F64 { array.clone() } else { array.copy(Type::F64) };
    let made = mapped(&from, function)?;
    let trouble = trouble_of::<f64>(name, &from, &made);
    Ok((made, trouble))
}

fn plain_function<F: Real>(name: &str, array: &Array) -> R<Array> {
    match name {
        "absolute" => mapped(array, F::abs),
        "negative" => mapped(array, F::neg),
        "square" => mapped(array, |value: F| value.times(value)),
        "floor" => mapped(array, F::floor),
        "ceil" => mapped(array, F::ceil),
        "trunc" => mapped(array, F::trunc),
        "sign" => mapped(array, |value: F| if value.is_zero() || value.is_nan() { value } else { value.signum() }),
        _ => Ok(array.copy(F::TYPE)),
    }
}

/// A function of integers, whose results wrap around in their type.
fn whole_function(name: &str, array: &Array) -> R<Array> {
    let work = |value: i64| match name {
        "absolute" if array.kind != Type::U64 => value.wrapping_abs(),
        "negative" => value.wrapping_neg(),
        "sign" if array.kind == Type::U64 => i64::from(value != 0),
        "sign" => value.signum(),
        "square" => value.wrapping_mul(value),
        "invert" => !value,
        _ => value,
    };
    with_type!(array.kind, T => mapped(array, |value: T| T::from_int(work(value.int()))))
}

/// `round(array, decimals)`, which scales the numbers instead of rounding what they are exactly.
pub fn rounded(array: &Array, decimals: i64) -> R<(Array, Trouble)> {
    if !array.kind.is_float() {
        if decimals < 0 || array.kind == Type::Bool {
            return unsupported("rounding integers to tens");
        }
        return Ok((array.copy(array.kind), Trouble::default()));
    }
    let rint = |array: &Array| unary("rint", array);
    if decimals == 0 {
        return rint(array);
    }
    let scale = Operand::Float(10_f64.powi(i32::try_from(decimals.saturating_abs()).unwrap_or(i32::MAX)));
    let (to, back) = if decimals > 0 { (Op::Mul, Op::Div) } else { (Op::Div, Op::Mul) };
    let (scaled, trouble) = binary(to, &Operand::Array(array.clone()), &scale)?;
    let (rounded, _) = rint(&scaled)?;
    let (made, _) = binary(back, &Operand::Array(rounded), &scale)?;
    Ok((if array.is_turned() || made.is_packed() { made } else { made.lined(array.kind) }, trouble))
}

/// `where(condition, a, b)`.
pub fn choose(condition: &Array, a: &Operand, b: &Operand) -> R<Array> {
    let kind = a.kind_beside(b.strong()).joined(b.kind_beside(a.strong()));
    for side in [a, b] {
        if let Operand::Int(value) = side {
            fitting(*value, kind)?;
        }
    }
    joint(&[&condition.shape, a.shape(), b.shape()], &[])?;
    in_memory_order(&[Operand::Array(condition.clone()), a.clone(), b.clone()], &mut |sides| {
        let [Operand::Array(condition), a, b] = sides else { return unsupported("this choice") };
        let shape = joint_shape(&[&condition.shape, a.shape(), b.shape()]).unwrap_or_default();
        let Some(condition) = condition.broadcast(&shape) else { return unsupported("this condition") };
        let chosen = condition.values::<bool>();
        Ok(with_type!(kind, T => {
        let (a, b) = (a.side::<T>(&shape), b.side::<T>(&shape));
        let at = |side: &Side<'_, T>, place: usize| {
            side.many().map_or_else(|one| one, |values| values.get(place).copied().unwrap_or_default())
        };
        let pick = |(place, chosen): (usize, &bool)| if *chosen { at(&a, place) } else { at(&b, place) };
        Array::new(chosen.iter().enumerate().map(pick).collect(), shape)
        }))
    })
}
