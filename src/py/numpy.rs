//! `NumPy`'s arrays, ported from `NumPy` 2.5.
//!
//! As with Pillow, only where the interpreter that a program would run on has this `NumPy` is it
//! used, see [`installed`]. Results are the same to the last bit, which is why floats are added in the order
//! in which `NumPy` adds them. Whatever else `NumPy` does hands the program to `CPython`.

mod array;
mod elementwise;
mod functions;
mod index;
mod numbers;
mod reduce;
mod show;

use super::ast::{BinOp, CmpOp, UnaryOp};
use super::builtins::Kw;
use super::extension::{Extension, Slice, cast, wrap};
use super::interp::{Ex, Interp, R, unsupported};
use super::modules::through_library;
use super::objects::Obj;
use super::pillow::{arguments, required};
use super::value::{ExcKind, TypeKind, Value};
use array::{Array, product};
use elementwise::{Op, Operand, Trouble, binary, error, unary};
pub use functions::{function, grid};
use index::{Part, Target};
use num_traits::AsPrimitive;
use numbers::{Number, Type, with_type};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;

/// The names of what arrays, their types and archives have.
#[rustfmt::skip]
pub const ATTRS: &[&str] = &[
    "T", "all", "any", "argmax", "argmin", "argsort", "astype", "bits", "clip", "cumsum", "dtype", "eps", "files", "fill",
    "flatten", "item", "itemsize", "kind", "max", "mean", "min", "nbytes", "ndim", "nonzero", "prod", "ptp", "ravel",
    "repeat", "reshape", "round", "shape", "size", "sort", "squeeze", "std", "step", "stop", "strides", "sum",
    "swapaxes", "tiny", "tobytes", "tofile", "tolist", "transpose", "var",
];

/// The version of `NumPy` ported here.
pub const VERSION: &str = "2.5.5";

/// The directory of the installed `NumPy`, once it is known to be the one ported here.
static PACKAGE: OnceLock<PathBuf> = OnceLock::new();

/// Fails unless the first `NumPy` in these directories is the one ported here, as its makers build it,
/// and this processor makes it calculate as it is ported here.
pub fn installed(directories: &[PathBuf]) -> R<()> {
    let Some(package) = directories.iter().map(|directory| directory.join("numpy")).find(|package| package.exists())
    else {
        return unsupported("module numpy is not installed");
    };
    let version = std::fs::read_to_string(package.join("version.py")).unwrap_or_default();
    if !version.contains(&format!("version = \"{VERSION}\"")) || !package.with_file_name("numpy.libs").is_dir() {
        return unsupported("another version of NumPy");
    }
    if !calculates_alike() {
        return unsupported("NumPy on this processor or system");
    }
    PACKAGE.get_or_init(|| package);
    Ok(())
}

/// Whether `NumPy` uses the functions of the C library here, and those for AVX2 where it has its own.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn calculates_alike() -> bool {
    std::arch::is_x86_feature_detected!("avx2") && !std::arch::is_x86_feature_detected!("avx512f")
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
const fn calculates_alike() -> bool {
    false
}

/// An array, or one of its numbers, which has no axes.
#[derive(Debug)]
pub struct Numbers {
    array: Array,
    scalar: bool,
}

/// A `dtype`.
#[derive(Debug)]
struct DataType(Type);

/// What `finfo` and `iinfo` tell about a type.
#[derive(Debug)]
struct Limits(Type);

// ------------------------------------------------------------------ conversions

fn of(value: &Value) -> Option<&Numbers> {
    if let Value::Obj(object) = value { cast(object) } else { None }
}

/// Whether it is one of `NumPy`'s arrays or numbers.
pub fn is_numbers(value: &Value) -> bool {
    of(value).is_some()
}

fn array_value(array: Array) -> Value {
    wrap(Numbers { array, scalar: false })
}

/// The array, or its number if it has no axes.
fn result(array: Array) -> Value {
    if array.ndim() > 0 {
        return array_value(array);
    }
    // What the number was taken from can change.
    let array = array.copy(array.kind);
    wrap(Numbers { array, scalar: true })
}

/// A number as one of Python's own.
fn plain_number(array: &Array, place: usize) -> Value {
    match array.kind {
        Type::Bool => Value::Bool(array.at(place)),
        Type::F32 | Type::F64 => Value::Float(array.at(place)),
        Type::U64 => {
            let number: u64 = array.at(place);
            i64::try_from(number).map_or_else(|_| Value::BigInt(Rc::new(number.into())), Value::Int)
        }
        _ => Value::Int(array.at(place)),
    }
}

fn plain_list(array: &Array) -> Value {
    let Some(((length, stride), inner)) = array.axes().split_first().map(|(axis, inner)| (*axis, inner.to_vec()))
    else {
        return plain_number(array, array.start());
    };
    let entries = (0..length).map(|at| array::moved(array.start(), stride, at));
    Value::list(if inner.is_empty() {
        entries.map(|place| plain_number(array, place)).collect()
    } else {
        entries.map(|start| plain_list(&array.view(start, inner.iter().copied()))).collect()
    })
}

pub fn length_value(length: usize) -> Value {
    Value::Int(length.as_())
}

fn shape_value(shape: &[usize]) -> Value {
    Value::tuple(shape.iter().map(|length| length_value(*length)).collect())
}

/// The type that a value like `np.uint8`, `float` or `"int16"` stands for.
fn type_of(value: &Value) -> Option<Type> {
    match value {
        Value::Builtin(name) => name.strip_prefix("numpy.").and_then(Type::named),
        Value::Type(TypeKind::Int) => Some(Type::I64),
        Value::Type(TypeKind::Float) => Some(Type::F64),
        Value::Type(TypeKind::Bool) => Some(Type::Bool),
        Value::Str(name) => Type::named(name),
        Value::Obj(object) => cast::<DataType>(object).map(|kind| kind.0),
        _ => None,
    }
}

fn type_argument(value: Option<&Value>) -> R<Option<Type>> {
    match value {
        None | Some(Value::None) => Ok(None),
        Some(value) => type_of(value).map(Some).ok_or_else(|| Ex::Unsupported("this dtype".into())),
    }
}

/// The entries of a sequence.
fn entries(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::List(items) => Some(items.borrow().clone()),
        Value::Tuple(items) => Some(items.to_vec()),
        Value::Range(range) => {
            let (start, end, step) = **range;
            let count = usize::try_from(super::value::range_len(start, end, step)).unwrap_or(0);
            Some((0..count).map(|at| Value::Int(start.wrapping_add(step.wrapping_mul(at.as_())))).collect())
        }
        _ => None,
    }
}

/// The parts of an array that is made of nested sequences.
#[derive(Default)]
struct Nested {
    shape: Vec<usize>,
    kind: Option<Type>,
    /// Python's own numbers and arrays, in order.
    leaves: Vec<Operand>,
}

impl Nested {
    fn joins(&mut self, kind: Type) {
        self.kind = Some(self.kind.map_or(kind, |known| known.joined(kind)));
    }

    /// Adds what is below `depth` axes, which has to have the same shape everywhere.
    fn add(&mut self, value: &Value, depth: usize) -> R<()> {
        if let Some(items) = entries(value) {
            self.expect(depth, items.len())?;
            return items.iter().try_for_each(|item| self.add(item, depth.saturating_add(1)));
        }
        let leaf = scalar_operand(value)?;
        let shape = leaf.shape().to_vec();
        for (axis, length) in (depth..).zip(&shape) {
            self.expect(axis, *length)?;
        }
        if self.shape.len() != depth.saturating_add(shape.len()) {
            return unsupported("an array of sequences with different lengths");
        }
        self.joins(match &leaf {
            Operand::Array(array) => array.kind,
            Operand::Int(_) => Type::I64,
            Operand::Float(_) => Type::F64,
        });
        self.leaves.push(leaf);
        Ok(())
    }

    fn expect(&mut self, depth: usize, length: usize) -> R<()> {
        match self.shape.get(depth) {
            None if self.leaves.is_empty() => self.shape.push(length),
            Some(known) if *known == length => {}
            _ => return unsupported("an array of sequences with different lengths"),
        }
        Ok(())
    }

    fn array(self, kind: Option<Type>) -> R<Array> {
        fn gathered<T: Number>(leaves: &[Operand], size: usize) -> Vec<T> {
            let mut values = Vec::with_capacity(size);
            for leaf in leaves {
                match leaf {
                    Operand::Array(array) => values.extend(array.values::<T>()),
                    Operand::Int(value) => values.push(T::from_int(*value)),
                    Operand::Float(value) => values.push(T::from_float(*value)),
                }
            }
            values
        }
        let kind = kind.or(self.kind).unwrap_or(Type::F64);
        for leaf in &self.leaves {
            match leaf {
                Operand::Int(value) => elementwise::fitting(*value, kind)?,
                Operand::Float(value) if !kind.is_float() && kind != Type::Bool => whole_float(*value)?,
                Operand::Array(array) if array.kind.is_float() && !kind.is_float() => {
                    return unsupported("integers from an array of floats");
                }
                _ => {}
            }
        }
        let size = product(&self.shape);
        Ok(with_type!(kind, T => Array::new(gathered::<T>(&self.leaves, size), self.shape)))
    }
}

/// Fails for a float that is no integer of 64 bits, however rounded.
fn whole_float(value: f64) -> R<()> {
    if value.abs() < 9e18 { Ok(()) } else { unsupported("a float beyond integers in an array of these") }
}

/// A number or an array to calculate with.
fn scalar_operand(value: &Value) -> R<Operand> {
    Ok(match value {
        Value::Int(number) => Operand::Int(*number),
        Value::Float(number) => Operand::Float(*number),
        Value::Bool(truth) => Operand::Array(Array::filled(*truth, Vec::new())),
        Value::Obj(object) if let Some(numbers) = cast::<Numbers>(object) => Operand::Array(numbers.array.clone()),
        Value::Obj(_) if super::pillow::is_image(value) => Operand::Array(pixels(value)?),
        _ => return unsupported(format!("an array of {}", value.type_name())),
    })
}

fn operand(value: &Value) -> R<Operand> {
    if entries(value).is_some() { new_array(value, None).map(Operand::Array) } else { scalar_operand(value) }
}

/// The pixels of an image, with an axis for its bands if there are several.
fn pixels(image: &Value) -> R<Array> {
    let (data, (width, height), bands, whole) = super::pillow::samples(image)?;
    let mut shape = vec![height, width];
    if bands > 1 {
        shape.push(bands);
    }
    Ok(if whole { Array::new(data, shape) } else { Array::new(data.iter().map(|byte| *byte != 0).collect(), shape) })
}

/// A new array with the numbers of `value`: `np.array`.
fn new_array(value: &Value, kind: Option<Type>) -> R<Array> {
    if entries(value).is_some() {
        let mut nested = Nested::default();
        nested.add(value, 0)?;
        return nested.array(kind);
    }
    match scalar_operand(value)? {
        Operand::Array(array) => Ok(array.copy(kind.unwrap_or(array.kind))),
        leaf => {
            let own = if matches!(leaf, Operand::Int(_)) { Type::I64 } else { Type::F64 };
            Nested { shape: Vec::new(), kind: Some(own), leaves: vec![leaf] }.array(kind)
        }
    }
}

/// `value` as an array, which is the same one if it can be.
fn as_array(value: &Value, kind: Option<Type>) -> R<Array> {
    match of(value) {
        Some(Numbers { array, .. }) if kind.is_none_or(|kind| kind == array.kind) => Ok(array.clone()),
        _ => new_array(value, kind),
    }
}

/// Whether C cannot convert some of the numbers to integers of this type.
fn is_beyond(array: &Array, kind: Type) -> bool {
    if !array.kind.is_float() || !kind.is_integer() {
        return false;
    }
    let (least, most) = match kind {
        Type::U32 | Type::I64 => (-9_223_372_036_854_775_808.0, 9_223_372_036_854_775_808.0),
        Type::U64 => (-9_223_372_036_854_775_808.0, 18_446_744_073_709_551_616.0),
        _ => (-2_147_483_648.0, 2_147_483_648.0),
    };
    let fits = |value: f64| (value >= least || value > least - 1.0) && value < most;
    !array.values::<f64>().into_iter().fold(true, |all, value| all & fits(value))
}

fn converted(interp: &mut Interp, array: &Array, kind: Type) -> R<Array> {
    check_cast(interp, array, kind)?;
    Ok(array.copy(kind))
}

/// Warns if some of the numbers have no counterpart in this type.
fn check_cast(interp: &mut Interp, array: &Array, kind: Type) -> R<()> {
    if (array.kind, kind) == (Type::F64, Type::F32) {
        let lost = |number: f64| number.is_finite() && AsPrimitive::<f32>::as_(number).is_infinite();
        if array.values::<f64>().into_iter().fold(false, |any, number| any | lost(number)) {
            interp.runtime_warning("overflow encountered in cast")?;
        }
    } else if array.kind.is_float() && kind == Type::U64 && array.values::<f64>().iter().any(|number| *number < 0.0) {
        return unsupported("negative floats as unsigned integers");
    } else if is_beyond(array, kind) {
        interp.runtime_warning("invalid value encountered in cast")?;
    }
    Ok(())
}

fn warn(interp: &mut Interp, trouble: Trouble, name: &str) -> R<()> {
    let kinds =
        [(trouble.by_zero, "divide by zero"), (trouble.overflow, "overflow"), (trouble.invalid, "invalid value")];
    for (_, kind) in kinds.into_iter().filter(|(found, _)| *found) {
        interp.runtime_warning(&format!("{kind} encountered in {name}"))?;
    }
    Ok(())
}

/// Whether an integer that stands on its own is not what `op` gives, which only then is told.
fn overflows(op: Op, a: &Operand, b: &Operand, made: &Array) -> bool {
    let whole = |side: &Operand| match side {
        Operand::Int(value) => i128::from(*value),
        Operand::Array(array) if array.kind == Type::U64 => array.first::<u64>().into(),
        Operand::Array(array) => array.first::<i64>().into(),
        Operand::Float(_) => 0,
    };
    let (a, b) = (whole(a), whole(b));
    let exact = match op {
        Op::Add => a.checked_add(b),
        Op::Sub => a.checked_sub(b),
        Op::Mul => a.checked_mul(b),
        // Only the least number has no counterpart.
        Op::FloorDiv if b == -1 => a.checked_neg(),
        _ => return false,
    };
    made.kind.is_integer() && exact != Some(whole(&Operand::Array(made.clone())))
}

/// What `NumPy` calls `a op b` for arrays, which has functions of its own for some powers.
fn operator_name(op: Op, a: &Operand, b: &Operand) -> &'static str {
    let Operand::Array(array) = a else { return op.name() };
    match b {
        Operand::Int(2) if op == Op::Pow => "square",
        Operand::Int(-1) if op == Op::Pow && array.kind.is_float() => "reciprocal",
        Operand::Float(0.5) if op == Op::Pow && array.kind.is_float() => "sqrt",
        _ => op.name(),
    }
}

fn calculated(interp: &mut Interp, op: Op, name: &str, a: &Operand, b: &Operand) -> R<Array> {
    let single = |side: &Operand| matches!(side, Operand::Array(array) if array.kind == Type::F32);
    let wide = |side: &Operand| matches!(side, Operand::Float(value) if value.is_finite() && AsPrimitive::<f32>::as_(*value).is_infinite());
    if single(a) && wide(b) || single(b) && wide(a) {
        interp.runtime_warning("overflow encountered in cast")?;
    }
    let (made, mut trouble) = binary(op, a, b)?;
    trouble.overflow |= name.starts_with("scalar") && overflows(op, a, b, &made);
    warn(interp, trouble, name)?;
    Ok(made)
}

fn applied(interp: &mut Interp, name: &str, array: &Array) -> R<Array> {
    let (made, trouble) = unary(name, array)?;
    warn(interp, trouble, name)?;
    Ok(made)
}

// ------------------------------------------------------------------ operators

const fn operator(op: BinOp) -> Option<Op> {
    Some(match op {
        BinOp::Add => Op::Add,
        BinOp::Sub => Op::Sub,
        BinOp::Mul => Op::Mul,
        BinOp::Div => Op::Div,
        BinOp::FloorDiv => Op::FloorDiv,
        BinOp::Mod => Op::Mod,
        BinOp::Pow => Op::Pow,
        BinOp::LShift => Op::ShiftLeft,
        BinOp::RShift => Op::ShiftRight,
        BinOp::BitAnd => Op::And,
        BinOp::BitOr => Op::Or,
        BinOp::BitXor => Op::Xor,
        BinOp::MatMul => return None,
    })
}

const fn comparison(op: CmpOp) -> Option<Op> {
    Some(match op {
        CmpOp::Eq => Op::Equal,
        CmpOp::Ne => Op::NotEqual,
        CmpOp::Lt => Op::Less,
        CmpOp::Le => Op::LessEqual,
        CmpOp::Gt => Op::Greater,
        CmpOp::Ge => Op::GreaterEqual,
        _ => return None,
    })
}

/// Whether every one of `NumPy`'s numbers among the operands stands on its own.
fn all_scalar(sides: [&Value; 2]) -> bool {
    sides.into_iter().all(|side| of(side).map_or_else(|| entries(side).is_none(), |numbers| numbers.scalar))
}

/// `left op right` where one of them is `NumPy`'s.
pub fn binop(interp: &mut Interp, op: BinOp, left: &Value, right: &Value) -> Option<R<Value>> {
    if !is_numbers(left) && !is_numbers(right) || matches!((op, left), (BinOp::Mod, Value::Str(_) | Value::Bytes(_))) {
        return None;
    }
    if op == BinOp::Mul {
        // A number as a count repeats a sequence.
        for (sequence, count) in [(left, right), (right, left)] {
            if let Some(numbers) = of(count).filter(|numbers| numbers.scalar && numbers.array.kind.is_integer())
                && matches!(sequence, Value::List(_) | Value::Tuple(_) | Value::Str(_) | Value::Bytes(_))
            {
                let count = plain_number(&numbers.array, numbers.array.start());
                return Some(interp.binop(op, sequence.clone(), count));
            }
        }
    }
    let Some(op) = operator(op) else { return Some(unsupported("the operator @")) };
    let (a, b) = match (operand(left), operand(right)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(error), _) | (_, Err(error)) => return Some(Err(error)),
    };
    let scalar = all_scalar([left, right]).then(|| format!("scalar {}", op.name()));
    let name = scalar.as_deref().unwrap_or_else(|| operator_name(op, &a, &b));
    Some(calculated(interp, op, name, &a, &b).map(result))
}

/// `target op= value`, which an array does in its own memory. `None` stands for a new object.
pub fn inplace(interp: &mut Interp, op: BinOp, target: &Value, value: &Value) -> Option<R<()>> {
    let numbers = of(target).filter(|numbers| !numbers.scalar)?;
    let array = &numbers.array;
    let Some(op) = operator(op) else { return Some(unsupported("the operator @=")) };
    let mut work = || {
        let other = operand(value)?;
        // The type has to fit before the shape does.
        if elementwise::result_type(op, &Operand::Array(array.clone()), &other)?.kind() > array.kind.kind() {
            return unsupported("an operator whose result does not fit in the array");
        }
        let shape = elementwise::joint(&[&array.shape, other.shape()], &[&array.shape])?;
        if shape != array.shape {
            let (own, joint) = (elementwise::shown(&array.shape), elementwise::shown(&shape));
            let message =
                format!("non-broadcastable output operand with shape {own} doesn't match the broadcast shape {joint}");
            return error(ExcKind::ValueError, message);
        }
        let own = Operand::Array(array.clone());
        let made = calculated(interp, op, operator_name(op, &own, &other), &own, &other)?;
        if !array.writable {
            return error(ExcKind::ValueError, "output array is read-only");
        }
        index::assign(array, &Target::View(array.clone()), &made)
    };
    Some(work())
}

/// `left op right` for a comparison where one of them is `NumPy`'s.
pub fn compare(interp: &mut Interp, op: CmpOp, left: &Value, right: &Value) -> Option<R<Value>> {
    if !is_numbers(left) && !is_numbers(right) {
        return None;
    }
    let op = comparison(op)?;
    let sides = operand(left).and_then(|a| Ok((a, operand(right)?)));
    Some(sides.and_then(|(a, b)| calculated(interp, op, op.name(), &a, &b)).map(result))
}

/// `object == other`, as in containers, if one of `NumPy`'s numbers or their types is the object.
pub fn equal(object: &Obj, other: &Value) -> Option<bool> {
    object.plain().map(|plain| super::value::py_eq(&plain, other)).or_else(|| same_type(object, other))
}

impl Numbers {
    /// The axes that an argument names, or all.
    fn along(&self, axis: Option<&Value>) -> R<Vec<usize>> {
        axes_argument(&self.array, axis)
    }

    fn unary_of(&self, interp: &mut Interp, op: UnaryOp) -> R<Value> {
        let name = match op {
            UnaryOp::Neg => "negative",
            UnaryOp::Pos => "positive",
            UnaryOp::Invert => "invert",
            UnaryOp::Not => return unsupported("not of an array"),
        };
        let made = applied(interp, name, &self.array)?;
        self.overflowed(interp, name, &made)?;
        Ok(result(made))
    }

    /// Warns where an integer that stands on its own has no counterpart in its type.
    fn overflowed(&self, interp: &mut Interp, name: &str, made: &Array) -> R<()> {
        let (from, to) = (self.array.first::<i64>(), made.first::<i64>());
        let signed = self.array.kind.bounds().0 < 0;
        let same = matches!(name, "negative" | "absolute") && from == to && signed || name == "negative" && !signed;
        if self.scalar && self.array.kind.is_integer() && from != 0 && same && (!signed || from < 0) {
            interp.runtime_warning(&format!("overflow encountered in scalar {name}"))?;
        }
        Ok(())
    }
}

/// `op value`, if it is `NumPy`'s.
pub fn prefixed(interp: &mut Interp, op: UnaryOp, value: &Value) -> Option<R<Value>> {
    Some(of(value)?.unary_of(interp, op))
}

/// A built-in function of Python's whose first argument is `NumPy`'s, if it does not take that for a
/// number of Python's.
pub fn builtin(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> Option<R<Value>> {
    let numbers = of(args.first()?)?;
    let Numbers { array, scalar } = numbers;
    if !kw.is_empty() {
        return None;
    }
    Some(match (name, args) {
        ("abs", [_]) => applied(interp, "absolute", array).and_then(|made| {
            numbers.overflowed(interp, "absolute", &made)?;
            Ok(if *scalar { result(made) } else { array_value(made) })
        }),
        ("pow", [base, power]) => interp.binop(BinOp::Pow, base.clone(), power.clone()),
        ("round", [_]) if *scalar && array.kind != Type::Bool => return None,
        ("round", [_, Value::Int(decimals)]) if *scalar && array.kind.is_float() => {
            functions::round(interp, array, Some(&Value::Int(*decimals))).map(result)
        }
        ("round" | "divmod" | "pow", _) => unsupported(format!("{name}() of NumPy's numbers")),
        _ => return None,
    })
}

/// The axis that a number names, where negative ones count from the end.
fn axis_number(axis: i64, ndim: usize) -> R<usize> {
    let from_end = if axis < 0 { axis.saturating_add(ndim.as_()) } else { axis };
    match usize::try_from(from_end) {
        Ok(axis) if axis < ndim => Ok(axis),
        // `numpy.exceptions.AxisError` is a class of its own.
        _ => unsupported("an axis that the array does not have"),
    }
}

fn axes_argument(array: &Array, along: Option<&Value>) -> R<Vec<usize>> {
    let ndim = array.ndim();
    match along {
        None | Some(Value::None) => Ok((0..ndim).collect()),
        Some(Value::Int(axis)) => Ok(vec![axis_number(*axis, ndim)?]),
        Some(Value::Tuple(several)) => {
            let mut found = Vec::new();
            for axis in several.iter() {
                let Value::Int(axis) = axis else { return unsupported("an axis that is no integer") };
                found.push(axis_number(*axis, ndim)?);
            }
            found.sort_unstable();
            found.dedup();
            if found.len() == several.len() { Ok(found) } else { unsupported("an axis given twice") }
        }
        _ => unsupported("an axis that is no integer"),
    }
}

/// An integer, also one of `NumPy`'s.
fn integer(value: &Value) -> R<i64> {
    match super::enums::resolved(value).as_ref() {
        Value::Int(number) => Ok(*number),
        Value::Bool(truth) => Ok((*truth).into()),
        _ => unsupported("an argument that is no integer"),
    }
}

// ------------------------------------------------------------------ indexes

fn bound(value: &Value) -> R<Option<i64>> {
    if matches!(value, Value::None) { Ok(None) } else { integer(value).map(Some) }
}

fn part(value: &Value) -> R<Part> {
    Ok(match value {
        Value::Int(at) => Part::At(*at),
        Value::None => Part::New,
        Value::Ellipsis => Part::Rest,
        Value::Obj(object) if let Some(Slice([low, high, step])) = cast(object) => {
            let step = bound(step)?.unwrap_or(1);
            if step == 0 {
                return error(ExcKind::ValueError, "slice step cannot be zero");
            }
            Part::Slice(bound(low)?, bound(high)?, step)
        }
        Value::List(_) | Value::Tuple(_) | Value::Range(_) | Value::Obj(_) => {
            let array = as_array(value, None)?;
            match array.kind {
                Type::Bool if array.ndim() > 0 => Part::Mask(array),
                kind if kind.is_integer() && array.ndim() == 0 => Part::At(array.first()),
                kind if kind.is_integer() => Part::Entries(array),
                _ if array.size() == 0 && !is_numbers(value) => Part::Entries(array.copy(Type::I64)),
                _ => return error(ExcKind::IndexError, "arrays used as indices must be of integer (or boolean) type"),
            }
        }
        _ => {
            return error(
                ExcKind::IndexError,
                "only integers, slices (`:`), ellipsis (`...`), numpy.newaxis (`None`) and integer or boolean arrays \
                 are valid indices",
            );
        }
    })
}

fn parts(index: &Value) -> R<Vec<Part>> {
    if let Value::Tuple(items) = index { items.iter().map(part).collect() } else { part(index).map(|part| vec![part]) }
}

fn item(array: &Array, index: &Value) -> R<Value> {
    let parts = parts(index)?;
    if let [Part::Mask(mask)] = parts.as_slice()
        && let Some(picked) = index::picked(array, mask)
    {
        return Ok(array_value(picked));
    }
    Ok(match index::target(array, &parts)? {
        Target::View(view) if parts.iter().any(|part| matches!(part, Part::Rest)) => array_value(view),
        Target::View(view) => result(view),
        Target::Scattered(scattered) => array_value(scattered.get(array)),
    })
}

fn set_item(interp: &mut Interp, array: &Array, index: &Value, value: &Value) -> R<()> {
    let parts = parts(index)?;
    let target = index::target(array, &parts)?;
    let value = match operand(value)? {
        Operand::Array(value)
            if value.ndim() > 0
                && matches!(&target, Target::View(view) if view.ndim() == 0)
                && !parts.iter().any(|part| matches!(part, Part::Rest)) =>
        {
            return error(ExcKind::ValueError, "setting an array element with a sequence.");
        }
        Operand::Int(value) => {
            elementwise::fitting(value, array.kind)?;
            with_type!(array.kind, T => Array::filled(T::from_int(value), Vec::new()))
        }
        Operand::Float(value) => {
            if array.kind.is_integer() {
                whole_float(value)?;
                elementwise::fitting(value.as_(), array.kind)?;
            }
            Array::filled(value, Vec::new())
        }
        Operand::Array(value) => value,
    };
    check_cast(interp, &value, array.kind)?;
    if let [Part::Mask(mask)] = parts.as_slice()
        && mask.ndim() == array.ndim()
        && value.ndim() > 0
        && let Some(count) = index::nonzero(mask).first().map(Array::size)
    {
        let message = match value.shape.as_slice() {
            [1] => None,
            [size] if *size == count => None,
            [size] => {
                Some(format!("cannot assign {size} input values to the {count} output values where the mask is true"))
            }
            shape => Some(format!("requires a 0 or 1-dimensional input, input has {} dimensions", shape.len())),
        };
        if let Some(message) = message {
            return error(ExcKind::ValueError, format!("NumPy boolean array indexing assignment {message}"));
        }
    }
    // An operator has already written to its own memory.
    if let Target::View(view) = &target
        && view.shares(&value)
        && view.start() == value.start()
        && view.axes() == value.axes()
    {
        return Ok(());
    }
    index::assign(array, &target, &value)
}

// ------------------------------------------------------------------ methods

impl Extension for Numbers {
    fn type_name(&self) -> &'static str {
        self.class()
    }

    fn hashable(&self) -> bool {
        self.scalar
    }

    fn truth(&self) -> R<bool> {
        if self.array.size() == 1 {
            return Ok(self.array.first());
        }
        if self.array.size() == 0 {
            return error(
                ExcKind::ValueError,
                "The truth value of an empty array is ambiguous. Use `array.size > 0` to check that an array is not \
                 empty.",
            );
        }
        error(
            ExcKind::ValueError,
            "The truth value of an array with more than one element is ambiguous. Use a.any() or a.all()",
        )
    }

    fn truthy(&self) -> bool {
        self.truth().unwrap_or_else(|_| {
            super::value::mark_unreproducible("the truth of an array");
            false
        })
    }

    fn plain(&self) -> Option<Value> {
        self.scalar.then(|| plain_number(&self.array, self.array.start()))
    }

    fn show(&self, repr: bool) -> Option<String> {
        Some(match (self.scalar, repr) {
            (true, true) => show::scalar(&self.array),
            (true, false) => show::number(&self.array),
            (false, true) => show::repr(&self.array),
            (false, false) => show::str(&self.array),
        })
    }

    fn equals(&self, other: &Obj) -> bool {
        if let (Some(plain), Some(other)) = (self.plain(), other.plain()) {
            return super::value::py_eq(&plain, &other);
        }
        super::value::mark_unreproducible("comparing arrays");
        false
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        let array = &self.array;
        Ok(Some(match name {
            "shape" => shape_value(&array.shape),
            "size" => length_value(array.size()),
            "ndim" => length_value(array.ndim()),
            "itemsize" => length_value(array.kind.size()),
            "nbytes" => length_value(array.size().saturating_mul(array.kind.size())),
            "dtype" => wrap(DataType(array.kind)),
            "strides" => {
                let size: isize = array.kind.size().as_();
                Value::tuple(array.strides.iter().map(|by| Value::Int(by.wrapping_mul(size).as_())).collect())
            }
            "T" => array_value(array.permuted(&(0..array.ndim()).rev().collect::<Vec<_>>())),
            "real" => array_value(array.clone()),
            _ => return Ok(None),
        }))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        if functions::REDUCTIONS.contains(&name) {
            return through_library(functions::reduction(interp, name, &self.array, args, kw));
        }
        if let Some(value) = self.reshaped(name, &args, &kw)? {
            return Ok(value);
        }
        let array = &self.array;
        match name {
            "astype" => {
                let [kind, order, casting, _, copy] =
                    arguments(args, kw, ["dtype", "order", "casting", "subok", "copy"], name)?;
                if order.is_some() || casting.is_some() {
                    return unsupported("astype() with these arguments");
                }
                let Some(kind) = type_argument(kind.as_ref())? else { return unsupported("astype() without a type") };
                if kind == array.kind && copy.is_some_and(|copy| !copy.truthy()) {
                    return Ok(Value::Obj(this.clone()));
                }
                converted(interp, array, kind).map(|array| self.like(array))
            }
            "copy" => {
                let [] = arguments(args, kw, [], name)?;
                Ok(self.like(array.lined(array.kind)))
            }
            "tolist" | "item" => {
                let [at] = arguments(args, kw, ["at"], name)?;
                match at {
                    None if name == "tolist" || array.size() == 1 => {
                        let single = array.reshaped(if name == "item" { &[] } else { &array.shape });
                        Ok(plain_list(&single))
                    }
                    Some(Value::Int(at)) if name == "item" => {
                        let row = array.reshaped(&[array.size()]);
                        match index::target(&row, &[Part::At(at)])? {
                            Target::View(view) => Ok(plain_list(&view)),
                            Target::Scattered(_) => unsupported("this item"),
                        }
                    }
                    _ => unsupported("these arguments of an array"),
                }
            }
            "tobytes" => {
                let [] = arguments(args, kw, [], name)?;
                Ok(Value::Bytes(array.bytes().into()))
            }
            "tofile" => {
                let [file] = arguments(args, kw, ["fid"], name)?;
                functions::write_file(interp, &required(file, name)?, &array.bytes())?;
                Ok(Value::None)
            }
            "clip" => {
                let [least, most] = arguments(args, kw, ["min", "max"], name)?;
                through_library(functions::clip(interp, array, least, most).map(result))
            }
            "round" => {
                let [decimals] = arguments(args, kw, ["decimals"], name)?;
                functions::round(interp, array, decimals.as_ref()).map(result)
            }
            "nonzero" => {
                let [] = arguments(args, kw, [], name)?;
                Ok(Value::tuple(index::nonzero(array).into_iter().map(array_value).collect()))
            }
            "sort" => {
                let [axis] = arguments(args, kw, ["axis"], name)?;
                let axis = axis_number(axis.map_or(Ok(-1), |axis| integer(&axis))?, array.ndim())?;
                index::assign(array, &Target::View(array.clone()), &reduce::sort(array, Some(axis))?)?;
                Ok(Value::None)
            }
            "fill" => {
                let [value] = arguments(args, kw, ["value"], name)?;
                set_item(interp, array, &Value::Ellipsis, &required(value, name)?)?;
                Ok(Value::None)
            }
            "argsort" | "cumsum" | "repeat" => {
                let mut args = args;
                args.insert(0, Value::Obj(this.clone()));
                functions::function(interp, name, args, kw)
            }
            "is_integer" if array.kind.is_float() && self.scalar => {
                let number: f64 = array.first();
                Ok(Value::Bool(number.fract() == 0.0))
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }

    fn iterate(&self, interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        let array = &self.array;
        let Some(length) = array.shape.first() else {
            if self.scalar && self.array.kind.is_float() {
                return error(ExcKind::TypeError, format!("'{}' object is not iterable", self.type_name()));
            }
            return unsupported("iterating an array without axes");
        };
        let mut entries = Vec::with_capacity(*length);
        for at in 0..*length {
            if let Target::View(view) = index::target(array, &[Part::At(at.as_())])? {
                entries.push(result(view));
            }
        }
        interp.iter_value(&Value::list(entries))
    }

    fn item(&self, _interp: &mut Interp, index: &Value) -> R<Value> {
        if self.scalar {
            return unsupported("subscripting a number");
        }
        item(&self.array, index)
    }

    fn set_item(&self, interp: &mut Interp, index: &Value, value: &Value) -> R<()> {
        if self.scalar {
            return unsupported("item assignment on a number");
        }
        set_item(interp, &self.array, index, value)
    }

    fn slice(&self, low: Option<i64>, high: Option<i64>, step: i64) -> R<Value> {
        if self.scalar {
            return unsupported("slicing a number");
        }
        match index::target(&self.array, &[Part::Slice(low, high, step)])? {
            Target::View(view) => Ok(array_value(view)),
            Target::Scattered(_) => unsupported("this slice"),
        }
    }

    fn holds(&self, item: &Value) -> R<bool> {
        let (same, _) = binary(Op::Equal, &Operand::Array(self.array.clone()), &scalar_operand(item)?)?;
        Ok(same.values::<bool>().contains(&true))
    }

    fn len(&self) -> R<usize> {
        match self.array.shape.first() {
            Some(length) => Ok(*length),
            None if self.scalar => unsupported("len() of a number"),
            None => error(ExcKind::TypeError, "len() of unsized object"),
        }
    }
}

impl Numbers {
    /// The name of its type with the module.
    const fn class(&self) -> &'static &'static str {
        if !self.scalar {
            return &"numpy.ndarray";
        }
        match self.array.kind {
            Type::Bool => &"numpy.bool",
            Type::I8 => &"numpy.int8",
            Type::U8 => &"numpy.uint8",
            Type::I16 => &"numpy.int16",
            Type::U16 => &"numpy.uint16",
            Type::I32 => &"numpy.int32",
            Type::U32 => &"numpy.uint32",
            Type::I64 => &"numpy.int64",
            Type::U64 => &"numpy.uint64",
            Type::F32 => &"numpy.float32",
            Type::F64 => &"numpy.float64",
        }
    }

    /// What a method returns: a number if this is one.
    fn like(&self, array: Array) -> Value {
        if self.scalar { result(array) } else { array_value(array) }
    }

    /// The methods that return the same numbers in another shape.
    fn reshaped(&self, name: &str, args: &[Value], kw: &Kw) -> R<Option<Value>> {
        let array = &self.array;
        let ndim = array.ndim();
        if !matches!(name, "reshape" | "ravel" | "flatten" | "transpose" | "swapaxes" | "squeeze") {
            return Ok(None);
        }
        if !kw.is_empty() {
            return unsupported(format!("{name}() with keywords"));
        }
        let many = |args: &[Value]| match args {
            [sequence] if let Some(items) = entries(sequence) => items,
            args => args.to_vec(),
        };
        Ok(Some(array_value(match (name, args) {
            ("reshape", args) => {
                let lengths = many(args).iter().map(integer).collect::<R<Vec<_>>>()?;
                array.reshaped(&functions::whole_shape(array.size(), &lengths)?)
            }
            ("ravel", []) => array.row(),
            ("flatten", []) => array.lined(array.kind).row(),
            ("transpose", []) => array.permuted(&(0..ndim).rev().collect::<Vec<_>>()),
            ("transpose", args) => {
                let order = many(args).iter().map(|axis| axis_number(integer(axis)?, ndim)).collect::<R<Vec<_>>>()?;
                if (0..ndim).any(|axis| !order.contains(&axis)) || order.len() != ndim {
                    return error(ExcKind::ValueError, "axes don't match array");
                }
                array.permuted(&order)
            }
            ("swapaxes", [first, second]) => {
                let (first, second) = (axis_number(integer(first)?, ndim)?, axis_number(integer(second)?, ndim)?);
                let mut order: Vec<usize> = (0..ndim).collect();
                order.swap(first, second);
                array.permuted(&order)
            }
            ("squeeze", args) => {
                let along = self.along(args.first())?;
                functions::squeezed(array, args.first().map(|_| along.as_slice()))?
            }
            _ => return unsupported(format!("{name}() with these arguments")),
        })))
    }
}

impl Extension for DataType {
    fn type_name(&self) -> &'static str {
        "numpy.dtype"
    }

    fn equals(&self, other: &Obj) -> bool {
        cast::<Self>(other).is_some_and(|other| other.0 == self.0)
    }

    fn show(&self, repr: bool) -> Option<String> {
        let name = self.0.name();
        Some(if repr { format!("dtype('{name}')") } else { name.to_owned() })
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        let code = self.0.code();
        Ok(Some(match name {
            "name" => Value::str(self.0.name()),
            "str" => Value::str(code),
            "kind" => Value::str(code.get(1..2).unwrap_or_default()),
            "itemsize" => length_value(self.0.size()),
            _ => return Ok(None),
        }))
    }
}

/// Whether an object that is a type of numbers is the same as another way to name one.
fn same_type(object: &Obj, other: &Value) -> Option<bool> {
    let DataType(kind) = cast(object)?;
    Some(match other {
        Value::Builtin(_) | Value::Type(_) | Value::Str(_) => {
            let Some(other) = type_of(other) else {
                super::value::mark_unreproducible("comparing types of numbers");
                return Some(false);
            };
            other == *kind
        }
        _ => false,
    })
}

impl Extension for Limits {
    fn type_name(&self) -> &'static str {
        if self.0.is_float() { "numpy.finfo" } else { "numpy.iinfo" }
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        let kind = self.0;
        if !kind.is_float() {
            let (least, most) = kind.bounds();
            let limit =
                |value: i128| i64::try_from(value).map_or_else(|_| Value::BigInt(Rc::new(value.into())), Value::Int);
            return Ok(match name {
                "min" => Some(limit(least)),
                "max" => Some(limit(most)),
                "bits" => Some(length_value(kind.size().saturating_mul(8))),
                _ => None,
            });
        }
        let single = kind == Type::F32;
        let number = |narrow: f32, wide: f64| {
            result(if single { Array::filled(narrow, Vec::new()) } else { Array::filled(wide, Vec::new()) })
        };
        Ok(Some(match name {
            "eps" => number(f32::EPSILON, f64::EPSILON),
            "max" => number(f32::MAX, f64::MAX),
            "min" => number(f32::MIN, f64::MIN),
            "tiny" | "smallest_normal" => number(f32::MIN_POSITIVE, f64::MIN_POSITIVE),
            "bits" => length_value(kind.size().saturating_mul(8)),
            _ => return Ok(None),
        }))
    }
}

/// `type(value)`, if it is `NumPy`'s.
pub fn class_of(value: &Value) -> Option<Value> {
    of(value).map(|numbers| Value::Builtin(numbers.class()))
}

/// Whether this is the full name of one of `NumPy`'s classes.
pub fn is_class(name: &str) -> bool {
    let is_type = |name: &str| Type::ALL.iter().any(|(_, known, _)| *known == name);
    name.strip_prefix("numpy.").is_some_and(|name| matches!(name, "ndarray" | "dtype") || is_type(name))
}

/// Whether the type of `value` is `name`, one of `NumPy`'s, or belongs to it.
pub fn is_instance(value: &Value, name: &str) -> R<bool> {
    let numbers = of(value);
    let scalar = numbers.filter(|numbers| numbers.scalar).map(|numbers| numbers.array.kind);
    Ok(match name {
        "ndarray" => numbers.is_some_and(|numbers| !numbers.scalar),
        "generic" => scalar.is_some(),
        "number" => scalar.is_some_and(|kind| kind != Type::Bool),
        "integer" => scalar.is_some_and(Type::is_integer),
        "floating" => scalar.is_some_and(Type::is_float),
        name => {
            let Some(kind) = Type::named(name) else { return unsupported("isinstance with this class of NumPy's") };
            scalar == Some(kind)
        }
    })
}

/// Whether a number of `NumPy`'s is one of Python's floats too.
pub fn is_python_float(value: &Value) -> Option<bool> {
    of(value).map(|numbers| numbers.scalar && numbers.array.kind == Type::F64)
}

/// The numbers for `Image.fromarray`: their bytes, or whether each is set, and their array.
pub fn image_samples(value: &Value) -> R<(Vec<u8>, Shown)> {
    let Some(Numbers { array, scalar: false }) = of(value) else { return unsupported("an image of no array") };
    let samples = match array.kind {
        Type::U8 => array.bytes(),
        Type::Bool => array.values::<bool>().into_iter().map(|set| if set { 255 } else { 0 }).collect(),
        _ => return unsupported("an image of these numbers"),
    };
    // Pillow gets the bytes of numbers that are not side by side, which nothing changes.
    let array = if array.is_packed() { array.clone() } else { array.lined(array.kind) };
    Ok((samples, Shown { changes: Cell::new(array.changes()), array }))
}

/// An array whose memory an image shows.
#[derive(Debug)]
pub struct Shown {
    array: Array,
    /// How many changes of it the image has.
    changes: Cell<u64>,
}

impl Shown {
    pub fn shape(&self) -> &[usize] {
        &self.array.shape
    }

    pub fn is_whole(&self) -> bool {
        self.array.kind == Type::U8
    }

    /// The numbers, if they are others than the image has.
    pub fn news(&self) -> Option<Vec<u8>> {
        let changes = self.array.changes();
        (self.changes.replace(changes) != changes).then(|| self.array.bytes())
    }
}
