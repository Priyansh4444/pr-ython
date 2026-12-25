//! The functions of the module `numpy`.

use super::array::{Array, product};
use super::elementwise::{Op, Operand, binary, choose, error, float_function};
use super::index::{self, Part, Target};
use super::numbers::{Number, Numbers as Row, Type, with_type};
use super::show::OPTIONS;
use super::{
    Limits, applied, array_value, as_array, axes_argument, axis_number, calculated, entries, integer, length_value,
    new_array, operand, reduce, result, type_argument,
};
use crate::py::builtins::{Kw, take_kw};
use crate::py::extension::{Extension, Slice, wrap};
use crate::py::interp::{Interp, R, unsupported};
use crate::py::modules::through_library;
use crate::py::objects::Obj;
use crate::py::pillow::{arguments, required};
use crate::py::value::{ExcKind, Value};
use num_traits::AsPrimitive;
use std::io::Write as _;
use std::rc::Rc;

/// The methods that make one number of many.
pub const REDUCTIONS: &[&str] =
    &["sum", "prod", "mean", "std", "var", "min", "max", "ptp", "any", "all", "argmax", "argmin"];

pub fn reduction(interp: &mut Interp, name: &str, array: &Array, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let keep = take_kw(&mut kw, "keepdims").is_some_and(|keep| keep.truthy());
    let less = take_kw(&mut kw, "ddof").map_or(Ok(0), |less| integer(&less))?;
    if less != 0 && !matches!(name, "std" | "var") {
        return unsupported("ddof for this function");
    }
    let [axis, kind] = arguments(args, kw, ["axis", "dtype"], name)?;
    let along = axes_argument(array, axis.as_ref())?;
    let kind = type_argument(kind.as_ref())?;
    if kind.is_some() && !matches!(name, "sum" | "mean") {
        return unsupported("a dtype for this function");
    }
    let made = match name {
        "sum" => reduce::sum(array, &along, kind, keep)?,
        "prod" => reduce::prod(array, &along, keep)?,
        "mean" => {
            if kind.is_some_and(|kind| !kind.is_float()) {
                return unsupported("a mean of integers as an integer");
            }
            reduce::mean(array, &along, kind, keep)?
        }
        "std" | "var" => reduce::variance(array, &along, less, keep, name == "std")?,
        "min" | "max" => reduce::extreme(array, &along, keep, name == "max")?,
        "ptp" => {
            let (most, least) =
                (reduce::extreme(array, &along, keep, true)?, reduce::extreme(array, &along, keep, false)?);
            calculated(interp, Op::Sub, "subtract", &Operand::Array(most), &Operand::Array(least))?
        }
        "any" => reduce::any(array, &along, keep),
        "all" => reduce::all(array, &along, keep),
        _ => {
            if along.len() > 1 && along.len() != array.ndim() {
                return unsupported("the place of an extreme along several axes");
            }
            reduce::place_of_extreme(array, &along, name == "argmax", keep)?
        }
    };
    let finite = |array: &Array| array.values::<f64>().into_iter().all(f64::is_finite);
    if made.kind.is_float() && !matches!(name, "min" | "max") && !finite(&made) && finite(array) {
        return unsupported("a sum beyond the range of floats, which warns");
    }
    Ok(result(made))
}

/// The shape that a program asks for, in which one length can be left to find out.
pub fn whole_shape(size: usize, lengths: &[i64]) -> R<Vec<usize>> {
    let known: Vec<usize> = lengths.iter().filter_map(|length| usize::try_from(*length).ok()).collect();
    let open = lengths.len().saturating_sub(known.len());
    let rest = product(&known);
    let missing = if open == 1 { size.checked_div(rest).unwrap_or(0) } else { 1 };
    if open > 1 {
        return error(ExcKind::ValueError, "can only specify one unknown dimension");
    }
    if rest.saturating_mul(missing) != size {
        let shape: Vec<String> = lengths.iter().map(ToString::to_string).collect();
        let shape = if let [one] = shape.as_slice() { format!("({one},)") } else { format!("({})", shape.join(",")) };
        return error(ExcKind::ValueError, format!("cannot reshape array of size {size} into shape {shape}"));
    }
    Ok(lengths.iter().map(|length| usize::try_from(*length).unwrap_or(missing)).collect())
}

/// The array without the axes of one entry, or without those that are named.
pub fn squeezed(array: &Array, named: Option<&[usize]>) -> R<Array> {
    let axes = array.axes();
    if named.into_iter().flatten().any(|axis| array.shape.get(*axis) != Some(&1)) {
        return error(ExcKind::ValueError, "cannot select an axis to squeeze out which has size not equal to one");
    }
    let gone = |axis: usize, length: usize| named.map_or(length == 1, |named| named.contains(&axis));
    let kept = axes.into_iter().enumerate().filter(|(axis, (length, _))| !gone(*axis, *length)).map(|(_, axis)| axis);
    Ok(array.view(array.start(), kept))
}

pub fn round(interp: &mut Interp, array: &Array, decimals: Option<&Value>) -> R<Array> {
    let decimals = decimals.map_or(Ok(0), integer)?;
    let (made, trouble) = super::elementwise::rounded(array, decimals)?;
    super::warn(interp, trouble, "multiply")?;
    Ok(made)
}

pub fn clip(interp: &mut Interp, array: &Array, least: Option<Value>, most: Option<Value>) -> R<Array> {
    let mut made = array.clone();
    let bounds = array.kind.bounds();
    for (op, limit) in [(Op::Max, least), (Op::Min, most)] {
        let Some(limit) = limit else { continue };
        let limit = operand(&limit)?;
        // A limit that all numbers of the type keep does nothing.
        let idle = matches!(&limit, Operand::Int(limit) if array.kind.is_integer()
            && if op == Op::Max { i128::from(*limit) <= bounds.0 } else { i128::from(*limit) >= bounds.1 });
        if !idle {
            made = calculated(interp, op, op.name(), &Operand::Array(made), &limit)?;
        }
    }
    Ok(if made.shares(array) { array.copy(array.kind) } else { made })
}

/// The bytes that `open` or a path gives.
fn file_bytes(interp: &Interp, file: &Value) -> R<Vec<u8>> {
    match file {
        Value::Str(_) => crate::py::fs::read_file(interp, &crate::py::fs::fspath(file)?),
        Value::Obj(object) if matches!(&**object, Obj::Path(_)) => {
            crate::py::fs::read_file(interp, &crate::py::fs::fspath(file)?)
        }
        _ => unsupported("an array from an open file"),
    }
}

pub fn write_file(_interp: &mut Interp, file: &Value, bytes: &[u8]) -> R<()> {
    let path = crate::py::fs::fspath(file)?;
    let written = std::fs::File::create(&path).and_then(|mut file| file.write_all(bytes));
    written.or_else(|_| unsupported("a file that cannot be written"))
}

/// The arrays of an `.npz` file.
#[derive(Debug)]
struct Archive(Vec<(String, Array)>);

impl Extension for Archive {
    fn type_name(&self) -> &'static str {
        "numpy.lib.npyio.NpzFile"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn item(&self, _interp: &mut Interp, index: &Value) -> R<Value> {
        let Value::Str(name) = index else { return unsupported("this key of an archive") };
        match self.0.iter().find(|(known, _)| *known == **name) {
            Some((_, array)) => Ok(array_value(array.copy(array.kind))),
            None => unsupported("an archive without this array"),
        }
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok((name == "files").then(|| self.names()))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, _args: Vec<Value>, _kw: Kw) -> R<Value> {
        match name {
            "close" => Ok(Value::None),
            _ => crate::py::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }

    fn iterate(&self, interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        interp.iter_value(&self.names())
    }

    fn holds(&self, item: &Value) -> R<bool> {
        Ok(matches!(item, Value::Str(name) if self.0.iter().any(|(known, _)| *known == **name)))
    }

    fn enter(&self) -> R<()> {
        Ok(())
    }
}

impl Archive {
    fn names(&self) -> Value {
        Value::list(self.0.iter().map(|(name, _)| Value::str(name)).collect())
    }
}

/// The array in the bytes of an `.npy` file.
fn parse_file(data: &[u8]) -> Option<Array> {
    let version = *data.strip_prefix(b"\x93NUMPY")?.first()?;
    let (size, start) = if version == 1 {
        (usize::from(u16::from_le_bytes(*data.get(8..)?.first_chunk()?)), 10_usize)
    } else {
        (u32::from_le_bytes(*data.get(8..)?.first_chunk()?).as_(), 12)
    };
    let end = start.checked_add(size)?;
    let header = std::str::from_utf8(data.get(start..end)?).ok()?;
    let after = |name: &str| header.split_once(name).map(|(_, rest)| rest.trim_start_matches([':', ' ']));
    let kind = after("'descr'")?.strip_prefix('\'')?.split_once('\'')?.0;
    let kind = Type::ALL.into_iter().find(|(_, _, code)| *code == kind)?.0;
    let shape = after("'shape'")?.strip_prefix('(')?.split_once(')')?.0;
    let lengths = shape.split(',').map(str::trim).filter(|length| !length.is_empty());
    let shape: Vec<usize> = lengths.map(|length| length.parse().ok()).collect::<Option<_>>()?;
    let bytes = product(&shape).checked_mul(kind.size())?;
    let numbers = Row::from_bytes(kind, data.get(end..)?.get(..bytes)?);
    if after("'fortran_order'")?.starts_with("True") {
        let turned: Vec<usize> = shape.iter().rev().copied().collect();
        let order: Vec<usize> = (0..shape.len()).rev().collect();
        return Some(Array::of(numbers, turned).permuted(&order));
    }
    Some(Array::of(numbers, shape))
}

fn load(interp: &Interp, file: &Value) -> R<Value> {
    let data = file_bytes(interp, file)?;
    if data.starts_with(b"\x93NUMPY") {
        return parse_file(&data)
            .map_or_else(|| unsupported("a file of other numbers"), |array| Ok(array_value(array)));
    }
    let mut arrays = Vec::new();
    for (name, bytes) in crate::py::archive::entries_of(data)? {
        let Some(array) = parse_file(&bytes) else { return unsupported("an archive of other things") };
        arrays.push((name.trim_end_matches(".npy").to_owned(), array));
    }
    Ok(wrap(Archive(arrays)))
}

/// `frombuffer` and `fromfile`, whose numbers are side by side in `data`.
fn from_bytes(data: &[u8], kind: Type, count: Option<i64>, offset: usize, whole: bool) -> R<Array> {
    let Some(data) = data.get(offset..) else {
        return error(
            ExcKind::ValueError,
            format!("offset must be non-negative and no greater than buffer length ({})", data.len()),
        );
    };
    let count = count.and_then(|count| usize::try_from(count).ok());
    let size = kind.size();
    if count.is_none() && whole && !data.len().is_multiple_of(size) {
        return error(ExcKind::ValueError, "buffer size must be a multiple of element size");
    }
    let wanted = count.map_or(data.len(), |count| count.saturating_mul(size));
    let Some(data) = data.get(..wanted.min(if whole { usize::MAX } else { data.len() })) else {
        return error(ExcKind::ValueError, "buffer is smaller than requested size");
    };
    let row = Row::from_bytes(kind, data);
    let length = data.len().checked_div(size).unwrap_or(0);
    Ok(Array::of(row, vec![length]))
}

fn shape_argument(value: &Value) -> R<Vec<usize>> {
    let lengths = match entries(value) {
        Some(items) => items.iter().map(integer).collect::<R<Vec<_>>>()?,
        None => vec![integer(value)?],
    };
    let shape = lengths.iter().map(|length| usize::try_from(*length).ok()).collect::<Option<Vec<_>>>();
    match shape.filter(|shape| product(shape) < 1 << 40) {
        Some(shape) => Ok(shape),
        None if lengths.iter().any(|length| *length < 0) => {
            error(ExcKind::ValueError, "negative dimensions are not allowed")
        }
        None => unsupported("an array of that many numbers"),
    }
}

/// A new array that is `value` everywhere.
fn filled(shape: Vec<usize>, value: &Operand, kind: Type) -> R<Array> {
    match value {
        Operand::Int(value) => super::elementwise::fitting(*value, kind)?,
        Operand::Float(value) if kind.is_integer() => super::whole_float(*value)?,
        Operand::Array(array) if array.size() != 1 => return unsupported("filling an array with an array"),
        _ => {}
    }
    Ok(with_type!(kind, T => Array::filled(match value {
        Operand::Int(value) => T::from_int(*value),
        Operand::Float(value) => T::from_float(*value),
        Operand::Array(array) => array.first(),
    }, shape)))
}

/// An array of one number that has the shape and the order in memory of another.
fn like(array: &Array, value: &Operand, kind: Type) -> R<Array> {
    super::elementwise::laid_like(std::slice::from_ref(array), &array.shape, |shape| filled(shape, value, kind))
}

const fn own_type(value: &Operand) -> Type {
    match value {
        Operand::Array(array) => array.kind,
        Operand::Int(_) => Type::I64,
        Operand::Float(_) => Type::F64,
    }
}

/// The functions that make new arrays.
fn constructed(interp: &Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Option<Value>> {
    Ok(Some(array_value(match name {
        "array" | "asarray" | "ascontiguousarray" => {
            let copy = take_kw(&mut kw, "copy");
            let [value, kind] = arguments(args, kw, ["object", "dtype"], name)?;
            if copy.is_some_and(|copy| !copy.truthy()) {
                return unsupported("array() that must not copy");
            }
            let (value, kind) = (required(value, name)?, type_argument(kind.as_ref())?);
            if name == "array" {
                new_array(&value, kind)?
            } else {
                let mut array = as_array(&value, kind)?;
                if name == "ascontiguousarray" && !array.is_packed() {
                    array = array.lined(array.kind);
                }
                // The bytes of an image belong to it.
                array.writable &= !(crate::py::pillow::is_image(&value) && kind.is_none_or(|kind| kind == Type::U8));
                array
            }
        }
        "zeros" | "ones" | "empty" => {
            let [shape, kind] = arguments(args, kw, ["shape", "dtype"], name)?;
            let kind = type_argument(kind.as_ref())?.unwrap_or(Type::F64);
            filled(shape_argument(&required(shape, name)?)?, &Operand::Int((name == "ones").into()), kind)?
        }
        "full" => {
            let [shape, value, kind] = arguments(args, kw, ["shape", "fill_value", "dtype"], name)?;
            let value = operand(&required(value, name)?)?;
            let kind = type_argument(kind.as_ref())?.unwrap_or_else(|| own_type(&value));
            filled(shape_argument(&required(shape, name)?)?, &value, kind)?
        }
        "zeros_like" | "ones_like" | "empty_like" => {
            let [array, kind] = arguments(args, kw, ["a", "dtype"], name)?;
            let array = as_array(&required(array, name)?, None)?;
            let kind = type_argument(kind.as_ref())?.unwrap_or(array.kind);
            like(&array, &Operand::Int((name == "ones_like").into()), kind)?
        }
        "full_like" => {
            let [array, value, kind] = arguments(args, kw, ["a", "fill_value", "dtype"], name)?;
            let array = as_array(&required(array, name)?, None)?;
            let kind = type_argument(kind.as_ref())?.unwrap_or(array.kind);
            like(&array, &operand(&required(value, name)?)?, kind)?
        }
        "eye" | "identity" => {
            let [size, kind] = arguments(args, kw, ["N", "dtype"], name)?;
            let size = shape_argument(&required(size, name)?)?;
            let [size] = size[..] else { return unsupported("an identity of this shape") };
            let on = |at: usize| at.checked_rem(size.saturating_add(1)) == Some(0);
            let ones = (0..size.saturating_mul(size)).map(on).collect::<Vec<bool>>();
            Array::new(ones, vec![size, size]).copy(type_argument(kind.as_ref())?.unwrap_or(Type::F64))
        }
        "arange" => arange(args, kw)?,
        "linspace" => linspace(args, kw)?,
        "frombuffer" => {
            let [data, kind, count, offset] = arguments(args, kw, ["buffer", "dtype", "count", "offset"], name)?;
            let data = required(data, name)?;
            let Some(bytes) = crate::py::bytearray::bytes_of(&data) else { return unsupported("this buffer") };
            let count = count.map(|count| integer(&count)).transpose()?.filter(|count| *count >= 0);
            let offset = usize::try_from(offset.map_or(Ok(0), |offset| integer(&offset))?).unwrap_or(usize::MAX);
            let kind = type_argument(kind.as_ref())?.unwrap_or(Type::F64);
            let mut array = from_bytes(&bytes, kind, count, offset, true)?;
            if !matches!(data, Value::Bytes(_)) {
                return unsupported("an array in the memory of another object");
            }
            array.writable = false;
            array
        }
        "fromfile" => {
            let [file, kind, count, _, offset] =
                arguments(args, kw, ["file", "dtype", "count", "sep", "offset"], name)?;
            let kind = type_argument(kind.as_ref())?.unwrap_or(Type::F64);
            let count = count.map(|count| integer(&count)).transpose()?.filter(|count| *count >= 0);
            let offset = usize::try_from(offset.map_or(Ok(0), |offset| integer(&offset))?).unwrap_or(usize::MAX);
            from_bytes(&file_bytes(interp, &required(file, name)?)?, kind, count, offset, false)?
        }
        _ => return Ok(None),
    })))
}

fn arange(args: Vec<Value>, kw: Kw) -> R<Array> {
    let mut args = args;
    if args.len() == 1 && !kw.iter().any(|(name, _)| &**name == "stop") {
        args.insert(0, Value::Int(0));
    }
    let [low, high, step, kind] = arguments(args, kw, ["start", "stop", "step", "dtype"], "arange")?;
    let kind = type_argument(kind.as_ref())?;
    let low = operand(&low.unwrap_or(Value::Int(0)))?;
    let high = operand(&required(high, "arange")?)?;
    let step = operand(&step.unwrap_or(Value::Int(1)))?;
    let numbers = [low, high, step].map(|number| number.array());
    if numbers.iter().any(|number| number.ndim() > 0) {
        return unsupported("arange() of arrays");
    }
    if numbers.iter().any(|number| number.kind.is_float()) {
        let [low, high, step] = numbers.map(|number| number.first::<f64>());
        let length = ((high - low) / step).ceil();
        if step == 0.0 || !length.is_finite() || length > 1e10 {
            return unsupported("arange() without an end");
        }
        let length: usize = length.max(0.0).as_();
        let apart = (low + step) - low;
        let at = |at: usize| match at {
            0 => low,
            1 => low + step,
            at => {
                let far = AsPrimitive::<f64>::as_(at) * apart;
                low + far
            }
        };
        let row = Array::new((0..length).map(at).collect(), vec![length]);
        return match kind {
            None | Some(Type::F64) => Ok(row),
            Some(_) => unsupported("arange() of floats as another type"),
        };
    }
    let own = numbers.iter().fold(Type::I64, |own, number| own.joined(number.kind));
    let [low, high, step] = numbers.map(|number| number.first::<i64>());
    if step == 0 {
        return error(ExcKind::ZeroDivisionError, "division by zero");
    }
    let count = usize::try_from(crate::py::value::range_len(low, high, step)).unwrap_or(0);
    let numbers = (0..count).map(|at| low.wrapping_add(step.wrapping_mul(at.as_()))).collect();
    Ok(Array::new::<i64>(numbers, vec![count]).copy(kind.unwrap_or(own)))
}

fn linspace(args: Vec<Value>, mut kw: Kw) -> R<Array> {
    let kind = type_argument(take_kw(&mut kw, "dtype").as_ref())?;
    let [low, high, count, closed] = arguments(args, kw, ["start", "stop", "num", "endpoint"], "linspace")?;
    let end = |value: Option<Value>| -> R<f64> {
        let array = operand(&required(value, "linspace")?)?.array();
        if array.ndim() == 0 && array.kind != Type::F32 {
            Ok(array.first())
        } else {
            unsupported("linspace() of arrays")
        }
    };
    let (low, high) = (end(low)?, end(high)?);
    let count = usize::try_from(count.map_or(Ok(50), |count| integer(&count))?).unwrap_or(0);
    let closed = closed.is_none_or(|closed| closed.truthy());
    let parts = if closed { count.saturating_sub(1) } else { count };
    let apart = high - low;
    let step = apart / AsPrimitive::<f64>::as_(parts);
    let at = |at: usize| -> f64 {
        let at: f64 = at.as_();
        let far = if parts == 0 {
            at * apart
        } else if step == 0.0 {
            at / AsPrimitive::<f64>::as_(parts) * apart
        } else {
            at * step
        };
        far + low
    };
    let mut numbers: Vec<f64> = (0..count).map(at).collect();
    if closed
        && count > 1
        && let Some(last) = numbers.last_mut()
    {
        *last = high;
    }
    let floors = kind.is_some_and(|kind| !kind.is_float());
    if floors {
        for number in &mut numbers {
            *number = number.floor();
        }
    }
    Ok(Array::new(numbers, vec![count]).copy(kind.unwrap_or(Type::F64)))
}

/// The arrays one after the other along an axis.
fn concatenated(arrays: &[Array], axis: usize) -> R<Array> {
    let Some(first) = arrays.first() else {
        return error(ExcKind::ValueError, "need at least one array to concatenate");
    };
    let others = |array: &Array| -> Vec<usize> {
        array.shape.iter().enumerate().filter(|(at, _)| *at != axis).map(|(_, length)| *length).collect()
    };
    if arrays.iter().any(|array| array.ndim() != first.ndim() || others(array) != others(first)) || first.ndim() == 0 {
        return unsupported("joining arrays of different shapes");
    }
    let kind = arrays.iter().fold(first.kind, |kind, array| kind.joined(array.kind));
    let mut shape = first.shape.clone();
    if let Some(length) = shape.get_mut(axis) {
        *length = arrays.iter().filter_map(|array| array.shape.get(axis)).sum();
    }
    let made = super::elementwise::laid_like(arrays, &shape, |shape| filled(shape, &Operand::Int(0), kind))?;
    let mut start = 0_i64;
    for array in arrays {
        let end = start.saturating_add(array.shape.get(axis).copied().unwrap_or(0).as_());
        let mut parts = vec![Part::Slice(None, None, 1); axis];
        parts.push(Part::Slice(Some(start), Some(end), 1));
        index::assign(&made, &index::target(&made, &parts)?, array)?;
        start = end;
    }
    Ok(made)
}

/// The array with a new axis of one entry.
fn expanded(array: &Array, place: usize) -> Array {
    let mut axes = array.axes();
    axes.insert(place.min(axes.len()), (1, 0));
    array.view(array.start(), axes)
}

fn joined(name: &str, args: Vec<Value>, kw: Kw) -> R<Array> {
    let [arrays, axis] = arguments(args, kw, ["arrays", "axis"], name)?;
    let arrays = match required(arrays, name)? {
        array if super::is_numbers(&array) => {
            let array = as_array(&array, None)?;
            let rows = |at: usize| match index::target(&array, &[Part::At(at.as_())])? {
                Target::View(view) => Ok(view),
                Target::Scattered(_) => unsupported("rows of this array"),
            };
            (0..array.shape.first().copied().unwrap_or(0)).map(rows).collect::<R<Vec<_>>>()?
        }
        arrays => {
            let Some(arrays) = entries(&arrays) else { return unsupported("joining something else than arrays") };
            arrays.iter().map(|array| as_array(array, None)).collect::<R<Vec<_>>>()?
        }
    };
    let number = axis.map_or(Ok(0), |axis| integer(&axis))?;
    let ndim = arrays.first().map_or(0, Array::ndim);
    let at_least = |array: &Array, wanted: usize| {
        let mut array = array.clone();
        while array.ndim() < wanted {
            array = if wanted == 3 && array.ndim() == 2 { expanded(&array, 2) } else { expanded(&array, 0) };
        }
        array
    };
    match name {
        "concatenate" => concatenated(&arrays, axis_number(number, ndim)?),
        "vstack" => concatenated(&arrays.iter().map(|array| at_least(array, 2)).collect::<Vec<_>>(), 0),
        "hstack" => {
            let arrays: Vec<Array> = arrays.iter().map(|array| at_least(array, 1)).collect();
            concatenated(&arrays, usize::from(arrays.first().is_some_and(|array| array.ndim() > 1)))
        }
        "dstack" => {
            let deep =
                |array: &Array| if array.ndim() == 1 { expanded(&at_least(array, 2), 2) } else { at_least(array, 3) };
            concatenated(&arrays.iter().map(deep).collect::<Vec<_>>(), 2)
        }
        "column_stack" => {
            let column = |array: &Array| if array.ndim() < 2 { expanded(array, 1) } else { array.clone() };
            concatenated(&arrays.iter().map(column).collect::<Vec<_>>(), 1)
        }
        _ => {
            let axis = axis_number(number, ndim.saturating_add(1))?;
            if arrays.iter().any(|array| Some(&array.shape) != arrays.first().map(|first| &first.shape)) {
                return through_library(error(ExcKind::ValueError, "all input arrays must have the same shape"));
            }
            concatenated(&arrays.iter().map(|array| expanded(array, axis)).collect::<Vec<_>>(), axis)
        }
    }
}

/// The entries `places` along an axis.
fn taken(array: &Array, places: Vec<i64>, axis: usize) -> R<Array> {
    let length = places.len();
    let mut parts = vec![Part::Slice(None, None, 1); axis];
    parts.push(Part::Entries(Array::new(places, vec![length])));
    match index::target(array, &parts)? {
        Target::Scattered(scattered) => Ok(scattered.get(array).lined(array.kind)),
        Target::View(_) => unsupported("these entries"),
    }
}

fn pad(args: Vec<Value>, kw: Kw) -> R<Array> {
    let [array, widths, mode, border] = arguments(args, kw, ["array", "pad_width", "mode", "constant_values"], "pad")?;
    let mut array = as_array(&required(array, "pad")?, None)?;
    let widths = as_array(&required(widths, "pad")?, None)?;
    if !widths.kind.is_integer() || widths.ndim() == 1 && widths.size() != 2 && widths.size() != 1 {
        return unsupported("these widths of a margin");
    }
    let Some(widths) = widths.broadcast(&[array.ndim(), 2]) else { return unsupported("these widths of a margin") };
    let widths = widths.values::<i64>();
    // Columns that lie side by side stay so.
    let across: Vec<usize> = (0..array.ndim()).rev().collect();
    let turned = array.is_turned();
    let laid = |array: &Array| {
        if turned { array.permuted(&across).lined(array.kind).permuted(&across) } else { array.clone() }
    };
    let mode = match &mode {
        None => "constant",
        Some(Value::Str(mode)) => mode,
        Some(_) => return unsupported("this kind of margin"),
    };
    if widths.iter().any(|width| *width < 0) || border.is_some() && mode != "constant" {
        return unsupported("this margin");
    }
    for (axis, widths) in widths.as_chunks::<2>().0.iter().enumerate() {
        let [before, after] = *widths;
        let length: i64 = array.shape.get(axis).copied().unwrap_or(0).as_();
        let range = before.saturating_neg()..length.saturating_add(after);
        if mode == "constant" {
            continue;
        }
        let last = length.saturating_sub(1);
        if length == 0 {
            return unsupported("a margin of nothing");
        }
        // Each place outside stands for one inside.
        let mirrored = |at: i64, period: i64, shift: i64| {
            let at = at.checked_rem_euclid(period.max(1)).unwrap_or(0);
            if at > last { period.saturating_sub(shift).saturating_sub(at) } else { at }
        };
        let places = match mode {
            "edge" => range.map(|at| at.clamp(0, last)).collect(),
            "reflect" => range.map(|at| mirrored(at, last.saturating_mul(2), 0)).collect(),
            "symmetric" => range.map(|at| mirrored(at, length.saturating_mul(2), 1)).collect(),
            "wrap" => range.map(|at| at.checked_rem_euclid(length).unwrap_or(0)).collect(),
            _ => return unsupported("this kind of margin"),
        };
        array = taken(&array, places, axis)?;
    }
    if mode != "constant" {
        return Ok(laid(&array));
    }
    let border = border.map_or(Ok(Operand::Int(0)), |border| operand(&border))?;
    let wide = |(length, widths): (&usize, &[i64; 2])| {
        length.saturating_add(widths.iter().sum::<i64>().to_owned().unsigned_abs().as_())
    };
    let shape = array.shape.iter().zip(widths.as_chunks::<2>().0).map(wide).collect();
    let framed = filled(shape, &border, array.kind)?;
    let inside = array
        .shape
        .iter()
        .zip(widths.as_chunks::<2>().0)
        .map(|(length, [before, _])| Part::Slice(Some(*before), Some(before.saturating_add((*length).as_())), 1));
    index::assign(&framed, &index::target(&framed, &inside.collect::<Vec<_>>())?, &array)?;
    Ok(laid(&framed))
}

/// `interp(x, places, values)`: values between those at places in rising order.
fn interpolated(args: Vec<Value>, kw: Kw) -> R<Array> {
    let [at, places, values, left, right] = arguments(args, kw, ["x", "xp", "fp", "left", "right"], "interp")?;
    let floats =
        |value: Option<Value>| -> R<Array> { Ok(as_array(&required(value, "interp")?, None)?.copy(Type::F64)) };
    let (at, places, values) = (floats(at)?, floats(places)?, floats(values)?);
    let (places, values) = (places.values::<f64>(), values.values::<f64>());
    if places.len() != values.len() || places.is_empty() {
        return error(
            ExcKind::ValueError,
            if places.is_empty() { "array of sample points is empty" } else { "fp and xp are not of the same length." },
        );
    }
    if left.is_some() || right.is_some() || values.iter().chain(&places).any(|value| !value.is_finite()) {
        return unsupported("interp() with these arguments");
    }
    let get = |row: &[f64], at: usize| row.get(at).copied().unwrap_or_default();
    let last = places.len().saturating_sub(1);
    let one = |x: f64| {
        if x.is_nan() {
            return x;
        }
        let after = places.partition_point(|place| *place <= x);
        let Some(before) = after.checked_sub(1) else { return get(&values, 0) };
        if before >= last {
            return get(&values, last);
        }
        let rise = get(&values, after) - get(&values, before);
        let slope = rise / (get(&places, after) - get(&places, before));
        let far = slope * (x - get(&places, before));
        far + get(&values, before)
    };
    Ok(Array::new(at.values::<f64>().into_iter().map(one).collect(), at.shape))
}

/// `isin(numbers, wanted)`: which of the numbers are among those that are wanted.
fn contained(args: Vec<Value>, mut kw: Kw) -> R<Array> {
    let inverted = take_kw(&mut kw, "invert").is_some_and(|on| on.truthy());
    let [numbers, wanted] = arguments(args, kw, ["element", "test_elements"], "isin")?;
    let (numbers, wanted) = (as_array(&required(numbers, "isin")?, None)?, as_array(&required(wanted, "isin")?, None)?);
    let kind = numbers.kind.joined(wanted.kind);
    if kind == Type::U64 {
        return unsupported("isin() of numbers of 64 bits without a sign");
    }
    let found: Vec<bool> = if kind.is_float() {
        let mut wanted = wanted.values::<f64>();
        wanted.sort_by(f64::total_cmp);
        // Both zeros are the same number, and what is none is not even itself.
        let has = |number: f64| wanted.binary_search_by(|have| have.total_cmp(&number)).is_ok();
        let one = |number: f64| if number == 0.0 { has(0.0) || has(-0.0) } else { !number.is_nan() && has(number) };
        numbers.values::<f64>().into_iter().map(|number| one(number) != inverted).collect()
    } else {
        let mut wanted = wanted.values::<i64>();
        wanted.sort_unstable();
        numbers.values::<i64>().iter().map(|number| wanted.binary_search(number).is_ok() != inverted).collect()
    };
    Ok(Array::new(found, numbers.shape))
}

fn searched(args: Vec<Value>, kw: Kw) -> R<Array> {
    let [row, wanted, side] = arguments(args, kw, ["a", "v", "side"], "searchsorted")?;
    let (row, wanted) = (operand(&required(row, "searchsorted")?)?, operand(&required(wanted, "searchsorted")?)?);
    let right = matches!(&side, Some(Value::Str(side)) if &**side == "right");
    let (row, wanted) = (row.array(), wanted.array());
    if row.ndim() != 1 || row.kind.joined(wanted.kind) == Type::U64 {
        return unsupported("searching this array");
    }
    if !row.kind.is_float() && !wanted.kind.is_float() {
        let row = row.values::<i64>();
        let place =
            |wanted: i64| row.partition_point(|have| if right { *have <= wanted } else { *have < wanted }).as_();
        return Ok(Array::new::<i64>(wanted.values::<i64>().into_iter().map(place).collect(), wanted.shape));
    }
    let row = row.values::<f64>();
    let places = wanted.values::<f64>();
    if row.iter().chain(&places).any(|number| number.is_nan()) {
        return unsupported("searching for what is no number");
    }
    let place = |wanted: f64| row.partition_point(|have| if right { *have <= wanted } else { *have < wanted }).as_();
    Ok(Array::new::<i64>(places.into_iter().map(place).collect(), wanted.shape))
}

/// The differences between entries that follow each other along an axis.
fn differences(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Array> {
    let [array, times, axis] = arguments(args, kw, ["a", "n", "axis"], "diff")?;
    let mut array = as_array(&required(array, "diff")?, None)?;
    let axis = axis_number(axis.map_or(Ok(-1), |axis| integer(&axis))?, array.ndim())?;
    for _ in 0..times.map_or(Ok(1), |times| integer(&times))? {
        let side = |low: Option<i64>, high: Option<i64>| -> R<Operand> {
            let mut parts = vec![Part::Slice(None, None, 1); axis];
            parts.push(Part::Slice(low, high, 1));
            match index::target(&array, &parts)? {
                Target::View(view) => Ok(Operand::Array(view)),
                Target::Scattered(_) => unsupported("differences of this array"),
            }
        };
        let op = if array.kind == Type::Bool { Op::NotEqual } else { Op::Sub };
        array = calculated(interp, op, op.name(), &side(Some(1), None)?, &side(None, Some(-1))?)?;
    }
    Ok(array)
}

fn unique(args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut wants = ["return_index", "return_inverse", "return_counts"]
        .map(|name| take_kw(&mut kw, name).is_some_and(|on| on.truthy()));
    let [array, axis] = arguments(args, kw, ["ar", "axis"], "unique")?;
    let array = as_array(&required(array, "unique")?, None)?;
    let (found, first, inverse, counts) = match axis {
        None => reduce::unique(&array)?,
        Some(Value::Int(0)) if array.ndim() == 2 && !array.kind.is_float() && !wants[1] => {
            let (rows, first, counts) = unique_rows(&array);
            wants[1] = false;
            (rows, first, counts.clone(), counts)
        }
        Some(_) => return unsupported("unique() along this axis"),
    };
    let extras: Vec<Value> = wants
        .into_iter()
        .zip([first, inverse, counts])
        .filter(|(wanted, _)| *wanted)
        .map(|(_, extra)| array_value(extra))
        .collect();
    if extras.is_empty() {
        return Ok(array_value(found));
    }
    Ok(Value::tuple(std::iter::once(array_value(found)).chain(extras).collect()))
}

/// The rows of integers that are different, in order, with the first place of each and how many there are.
fn unique_rows(array: &Array) -> (Array, Array, Array) {
    let values = if array.kind == Type::U64 { array.copy(Type::U64) } else { array.copy(Type::I64) }.values::<i64>();
    let width = array.shape.get(1).copied().unwrap_or(1).max(1);
    let mut rows: Vec<(&[i64], i64)> = values.chunks(width).zip(0..).collect();
    rows.sort();
    let (mut found, mut first, mut counts): (Vec<i64>, Vec<i64>, Vec<i64>) = Default::default();
    let mut last: Option<&[i64]> = None;
    for (row, place) in rows {
        if last != Some(row) {
            found.extend(row);
            first.push(place);
            counts.push(0);
            last = Some(row);
        }
        if let Some(count) = counts.last_mut() {
            *count = count.saturating_add(1);
        }
    }
    let size = counts.len();
    let row = |numbers| Array::new::<i64>(numbers, vec![size]);
    (Array::new(found, vec![size, width]).copy(array.kind), row(first), row(counts))
}

/// The same numbers along other axes.
fn turned(name: &str, array: Array, args: Vec<Value>, kw: Kw) -> R<Array> {
    let ndim = array.ndim();
    Ok(match name {
        "reshape" => {
            let [shape] = arguments(args, kw, ["shape"], name)?;
            let shape = required(shape, name)?;
            let lengths = entries(&shape).unwrap_or_else(|| vec![shape]);
            array.reshaped(&whole_shape(array.size(), &lengths.iter().map(integer).collect::<R<Vec<_>>>()?)?)
        }
        "expand_dims" => {
            let [axis] = arguments(args, kw, ["axis"], name)?;
            let mut shape = array.shape.clone();
            shape.insert(axis_number(integer(&required(axis, name)?)?, ndim.saturating_add(1))?, 1);
            array.reshaped(&shape)
        }
        "flip" | "fliplr" | "flipud" => {
            let [axis] = arguments(args, kw, ["axis"], name)?;
            let along = match name {
                "fliplr" => vec![1],
                "flipud" => vec![0],
                _ => axes_argument(&array, axis.as_ref())?,
            };
            let part = |axis| Part::Slice(None, None, if along.contains(&axis) { -1 } else { 1 });
            match index::target(&array, &(0..ndim).map(part).collect::<Vec<_>>())? {
                Target::View(view) => view,
                Target::Scattered(_) => return unsupported("turning this array"),
            }
        }
        "moveaxis" => {
            let [from, to] = arguments(args, kw, ["source", "destination"], name)?;
            let axis = |axis: Option<Value>| axis_number(integer(&required(axis, name)?)?, ndim);
            let (from, to) = (axis(from)?, axis(to)?);
            let mut order: Vec<usize> = (0..ndim).filter(|axis| *axis != from).collect();
            order.insert(to.min(order.len()), from);
            array.permuted(&order)
        }
        "atleast_1d" | "atleast_2d" => {
            let mut array = array;
            while array.ndim() < if name == "atleast_1d" { 1 } else { 2 } {
                array = expanded(&array, 0);
            }
            array
        }
        _ => return unsupported(format!("numpy.{name}")),
    })
}

/// Entries of an array, some of them again.
fn repeated(name: &str, array: Array, args: Vec<Value>, kw: Kw) -> R<Array> {
    let ndim = array.ndim();
    let whole = |axis: Option<Value>| axis.map(|axis| axis_number(integer(&axis)?, ndim)).transpose();
    Ok(match name {
        "roll" => {
            let [by, axis] = arguments(args, kw, ["shift", "axis"], name)?;
            let (by, axis) = (integer(&required(by, name)?)?, whole(axis)?);
            let row = if axis.is_none() { array.reshaped(&[array.size()]) } else { array.clone() };
            let axis = axis.unwrap_or(0);
            let length: i64 = row.shape.get(axis).copied().unwrap_or(0).as_();
            let places = (0..length).map(|at| at.wrapping_sub(by).checked_rem_euclid(length).unwrap_or(0)).collect();
            let rolled = taken(&row, places, axis)?;
            rolled.reshaped(&array.shape)
        }
        "tile" => {
            let [times] = arguments(args, kw, ["reps"], name)?;
            let mut times = shape_argument(&required(times, name)?)?;
            let ndim = ndim.max(times.len());
            times.splice(0..0, vec![1; ndim.saturating_sub(times.len())]);
            let mut tiled = array;
            while tiled.ndim() < ndim {
                tiled = expanded(&tiled, 0);
            }
            for (axis, times) in times.into_iter().enumerate() {
                let length: i64 = tiled.shape.get(axis).copied().unwrap_or(0).as_();
                tiled = taken(&tiled, (0..times).flat_map(|_| 0..length).collect(), axis)?;
            }
            tiled
        }
        "repeat" => {
            let [times, axis] = arguments(args, kw, ["repeats", "axis"], name)?;
            let axis = whole(axis)?;
            let row = if axis.is_none() { array.reshaped(&[array.size()]) } else { array };
            let axis = axis.unwrap_or(0);
            let length = row.shape.get(axis).copied().unwrap_or(0);
            let times = as_array(&required(times, name)?, None)?;
            let Some(times) = times.broadcast(&[length]).filter(|times| times.kind.is_integer()) else {
                return unsupported("repeating entries this many times");
            };
            let count = |times: i64| usize::try_from(times).unwrap_or(0);
            let places = times
                .values::<i64>()
                .into_iter()
                .zip(0..)
                .flat_map(|(times, at)| std::iter::repeat_n(at, count(times)));
            taken(&row, places.collect(), axis)?
        }
        "take" => {
            let [places, axis] = arguments(args, kw, ["indices", "axis"], name)?;
            let places = as_array(&required(places, name)?, None)?;
            let axis = whole(axis)?;
            let row = if axis.is_none() { array.reshaped(&[array.size()]) } else { array };
            if places.ndim() != 1 || !places.kind.is_integer() {
                return unsupported("taking these entries");
            }
            taken(&row, places.values(), axis.unwrap_or(0))?
        }
        _ => return unsupported(format!("numpy.{name}")),
    })
}

/// What is found by looking through all numbers.
fn found(name: &str, array: Array, args: Vec<Value>, mut kw: Kw) -> R<Array> {
    let ndim = array.ndim();
    let whole = |axis: Option<Value>| axis.map(|axis| axis_number(integer(&axis)?, ndim)).transpose();
    Ok(match name {
        "sort" | "argsort" => {
            let kind = take_kw(&mut kw, "kind");
            let [axis] = arguments(args, kw, ["axis"], name)?;
            let axis = axis_number(axis.map_or(Ok(-1), |axis| integer(&axis))?, ndim)?;
            if name == "sort" { reduce::sort(&array, Some(axis))? } else { order_of(&array, kind.is_some(), axis)? }
        }
        "cumsum" => {
            let [axis] = arguments(args, kw, ["axis"], name)?;
            let axis = whole(axis)?;
            running_sum(&if axis.is_none() { array.reshaped(&[array.size()]) } else { array }, axis.unwrap_or(0))
        }
        "argwhere" => {
            let found: Vec<Array> = index::nonzero(&array).iter().map(|entries| expanded(entries, 0)).collect();
            if found.is_empty() {
                return unsupported("the places in a number");
            }
            concatenated(&found, 0)?.permuted(&[1, 0])
        }
        "flatnonzero" => {
            let mut found = index::nonzero(&array.reshaped(&[array.size()]));
            found.swap_remove(0)
        }
        "bincount" => {
            let [_, least] = arguments(args, kw, ["weights", "minlength"], name)?;
            let numbers = array.values::<i64>();
            if ndim != 1 || !array.kind.is_integer() || numbers.iter().any(|number| !(0..1 << 32).contains(number)) {
                return unsupported("counting these numbers");
            }
            let least = least.map_or(Ok(0), |least| integer(&least))?;
            let length = numbers.iter().max().map_or(0, |most| most.saturating_add(1)).max(least);
            let mut counts = vec![0_i64; usize::try_from(length).unwrap_or(0)];
            for number in numbers {
                if let Some(count) = usize::try_from(number).ok().and_then(|at| counts.get_mut(at)) {
                    *count = count.saturating_add(1);
                }
            }
            let length = counts.len();
            Array::new(counts, vec![length])
        }
        _ => return unsupported(format!("numpy.{name}")),
    })
}

/// A group of functions that take an array first and return one.
type Reshaping = fn(&str, Array, Vec<Value>, Kw) -> R<Array>;

/// The rest of the functions, which take an array first.
fn shaped(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Option<Value>> {
    let work: Option<Reshaping> = match name {
        "reshape" | "expand_dims" | "flip" | "fliplr" | "flipud" | "moveaxis" | "atleast_1d" | "atleast_2d" => {
            Some(turned)
        }
        "roll" | "tile" | "repeat" | "take" => Some(repeated),
        "sort" | "argsort" | "cumsum" | "argwhere" | "flatnonzero" | "bincount" => Some(found),
        "ravel" | "transpose" | "squeeze" | "swapaxes" | "copy" | "median" | "percentile" | "quantile" | "nonzero"
        | "count_nonzero" | "round" | "around" | "clip" | "shape" | "ndim" | "size" => None,
        _ => return Ok(None),
    };
    let mut args = args.into_iter();
    let first = args.next().or_else(|| take_kw(&mut kw, "a")).or_else(|| take_kw(&mut kw, "m"));
    let array = as_array(&required(first, name)?, None)?;
    let args: Vec<Value> = args.collect();
    match name {
        "ravel" | "transpose" | "squeeze" | "swapaxes" | "copy" => {
            let this = array_value(array);
            crate::py::builtins::call_method(interp, this, name, args, kw).map(Some)
        }
        "median" => {
            let keep = take_kw(&mut kw, "keepdims").is_some_and(|keep| keep.truthy());
            let [axis] = arguments(args, kw, ["axis"], name)?;
            through_library(reduce::median(&array, &axes_argument(&array, axis.as_ref())?, keep)).map(result).map(Some)
        }
        "percentile" | "quantile" => {
            let [asked, axis] = arguments(args, kw, ["q", "axis"], name)?;
            let asked = required(asked, name)?;
            let weak = matches!(asked, Value::Int(_) | Value::Float(_));
            let along = axes_argument(&array, axis.as_ref())?;
            let asked = as_array(&asked, None)?;
            if name == "quantile" {
                return unsupported("quantile()");
            }
            through_library(reduce::percentile(&array, &asked, &along, weak, false)).map(result).map(Some)
        }
        "nonzero" => Ok(Some(Value::tuple(index::nonzero(&array).into_iter().map(array_value).collect()))),
        "count_nonzero" => {
            let [axis] = arguments(args, kw, ["axis"], name)?;
            let along = axes_argument(&array, axis.as_ref())?;
            let counts = reduce::sum(&array.copy(Type::Bool), &along, None, false)?;
            Ok(Some(if axis.is_none() { result(counts) } else { array_value(counts) }))
        }
        "round" | "around" => {
            let [decimals] = arguments(args, kw, ["decimals"], name)?;
            round(interp, &array, decimals.as_ref()).map(result).map(Some)
        }
        "clip" => {
            let [least, most] = arguments(args, kw, ["a_min", "a_max"], name)?;
            through_library(clip(interp, &array, least, most)).map(result).map(Some)
        }
        "shape" => Ok(Some(super::shape_value(&array.shape))),
        "ndim" => Ok(Some(length_value(array.ndim()))),
        "size" => Ok(Some(length_value(array.size()))),
        _ => work.map(|work| work(name, array, args, kw).map(array_value)).transpose(),
    }
}

/// The places of the numbers of each row in rising order.
fn order_of(array: &Array, stable: bool, axis: usize) -> R<Array> {
    if array.ndim() != 1 || axis != 0 {
        return unsupported("the order of rows");
    }
    let numbers = array.values::<f64>();
    let at =
        |place: &i64| usize::try_from(*place).ok().and_then(|place| numbers.get(place)).copied().unwrap_or_default();
    if numbers.iter().any(|number| number.is_nan() || number.abs() > 9e15) {
        return unsupported("the order of these numbers");
    }
    let mut order: Vec<i64> = (0..numbers.len().as_()).collect();
    order.sort_by(|a, b| at(a).total_cmp(&at(b)));
    if stable || order.is_sorted_by(|a, b| at(a) < at(b)) {
        return Ok(Array::new(order, array.shape.clone()));
    }
    unsupported("the order of equal numbers")
}

fn running_sum(array: &Array, axis: usize) -> Array {
    fn sums<T: Number>(array: &Array, axis: usize, add: impl Fn(T, T) -> T) -> Array {
        let mut order: Vec<usize> = (0..array.ndim()).filter(|other| *other != axis).collect();
        order.push(axis);
        let seen = array.permuted(&order);
        let mut values = seen.values::<T>();
        for row in values.chunks_mut(seen.shape.last().copied().unwrap_or(1).max(1)) {
            let mut sum: Option<T> = None;
            for number in row {
                *number = sum.map_or(*number, |sum| add(sum, *number));
                sum = Some(*number);
            }
        }
        let mut back: Vec<usize> = (0..array.ndim().saturating_sub(1)).collect();
        back.insert(axis.min(back.len()), back.len());
        let made = Array::new(values, seen.shape).permuted(&back);
        if array.ndim() == 1 { made } else { made.ordered_like(array, made.kind) }
    }
    match array.kind {
        Type::F32 => sums::<f32>(array, axis, |a, b| a + b),
        Type::F64 => sums::<f64>(array, axis, |a, b| a + b),
        Type::U8 | Type::U16 | Type::U32 | Type::U64 => sums::<u64>(array, axis, u64::wrapping_add),
        _ => sums::<i64>(array, axis, i64::wrapping_add),
    }
}

const BINARY: &[(&str, Op)] = &[
    ("add", Op::Add),
    ("subtract", Op::Sub),
    ("multiply", Op::Mul),
    ("divide", Op::Div),
    ("true_divide", Op::Div),
    ("floor_divide", Op::FloorDiv),
    ("mod", Op::Mod),
    ("remainder", Op::Mod),
    ("power", Op::Pow),
    ("maximum", Op::Max),
    ("hypot", Op::Hypot),
    ("arctan2", Op::Arctan2),
    ("minimum", Op::Min),
    ("equal", Op::Equal),
    ("not_equal", Op::NotEqual),
    ("less", Op::Less),
    ("less_equal", Op::LessEqual),
    ("greater", Op::Greater),
    ("greater_equal", Op::GreaterEqual),
    ("bitwise_and", Op::And),
    ("bitwise_or", Op::Or),
    ("bitwise_xor", Op::Xor),
    ("logical_and", Op::And),
    ("logical_or", Op::Or),
    ("logical_xor", Op::Xor),
];

/// The functions that work number by number.
fn ufunc(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Option<Value>> {
    let two = BINARY.iter().find(|(known, _)| *known == name);
    let one = match name {
        "abs" => "absolute",
        "bitwise_not" => "invert",
        name => name,
    };
    let known = float_function(one).is_some()
        || matches!(
            one,
            "absolute"
                | "negative"
                | "positive"
                | "sign"
                | "square"
                | "floor"
                | "ceil"
                | "trunc"
                | "isnan"
                | "isinf"
                | "isfinite"
                | "logical_not"
                | "invert"
        );
    if two.is_none() && !known {
        return Ok(None);
    }
    if !kw.is_empty() {
        return unsupported(format!("{name}() with keywords"));
    }
    Ok(Some(match (two, args) {
        (Some((_, op)), [a, b]) => {
            let (mut a, mut b) = (operand(a)?, operand(b)?);
            if name.starts_with("logical") {
                for side in [&mut a, &mut b] {
                    *side = Operand::Array(side.array().copy(Type::Bool));
                }
            }
            result(calculated(interp, *op, op.name(), &a, &b)?)
        }
        (None, [value]) => result(applied(interp, one, &operand(value)?.array())?),
        _ => return unsupported(format!("{name}() with these arguments")),
    }))
}

/// `mgrid[…]`, whose slices say which numbers there are along each axis. A `sparse` one, `ogrid`,
/// has them only once.
#[derive(Debug)]
struct Grid {
    sparse: bool,
}

impl Extension for Grid {
    fn type_name(&self) -> &'static str {
        if self.sparse { "numpy.lib._index_tricks_impl.OGridClass" } else { "numpy.lib._index_tricks_impl.MGridClass" }
    }

    fn in_python(&self) -> bool {
        true
    }

    fn item(&self, _interp: &mut Interp, index: &Value) -> R<Value> {
        let Value::Tuple(slices) = index else { return unsupported("a grid of one axis") };
        let mut rows = Vec::new();
        for slice in slices.iter() {
            let bounds =
                if let Value::Obj(object) = slice { crate::py::extension::cast::<Slice>(object) } else { None };
            let Some(Slice([low, high, step])) = bounds else { return unsupported("a grid of no slices") };
            let bound =
                |value: &Value, other: i64| if matches!(value, Value::None) { Ok(other) } else { integer(value) };
            let args = vec![Value::Int(bound(low, 0)?), high.clone(), Value::Int(bound(step, 1)?)];
            rows.push(arange(args, Vec::new())?);
        }
        if self.sparse {
            let count = rows.len();
            let alone = |(axis, row): (usize, &Array)| {
                let axes = (0..count).map(|other| if other == axis { (row.size(), 1) } else { (1, 0) });
                array_value(row.view(0, axes))
            };
            return Ok(Value::tuple(rows.iter().enumerate().map(alone).collect()));
        }
        let grid = meshed(&rows, false)?.iter().map(|array| expanded(array, 0)).collect::<Vec<_>>();
        concatenated(&grid, 0).map(array_value)
    }

    fn slice(&self, low: Option<i64>, high: Option<i64>, step: i64) -> R<Value> {
        let args = vec![Value::Int(low.unwrap_or(0)), high.map_or(Value::None, Value::Int), Value::Int(step)];
        arange(args, Vec::new()).map(array_value)
    }
}

/// `mgrid` or `ogrid` itself.
pub fn grid(sparse: bool) -> Value {
    wrap(Grid { sparse })
}

/// Each row as often as the others need, where the first two are swapped for `crossed` ones.
fn meshed(rows: &[Array], crossed: bool) -> R<Vec<Array>> {
    let mut shape: Vec<usize> = rows.iter().map(Array::size).collect();
    let place = |axis: usize| if crossed && axis < 2 && rows.len() > 1 { 1_usize.saturating_sub(axis) } else { axis };
    if crossed && shape.len() > 1 {
        shape.swap(0, 1);
    }
    let mut made = Vec::new();
    for (axis, row) in rows.iter().enumerate() {
        let mut lengths = vec![1; rows.len()];
        if let Some(length) = lengths.get_mut(place(axis)) {
            *length = row.size();
        }
        let Some(whole) = row.reshaped(&lengths).broadcast(&shape) else { return unsupported("this grid") };
        made.push(whole.copy(row.kind));
    }
    Ok(made)
}

fn set_options(args: &[Value], mut kw: Kw) -> R<()> {
    let mut options = OPTIONS.get();
    let mut number = |name: &str, old: usize| -> R<usize> {
        match take_kw(&mut kw, name) {
            None | Some(Value::None) => Ok(old),
            Some(value) => match super::super::enums::resolved(&value).as_ref() {
                Value::Int(value) => usize::try_from(*value).or_else(|_| unsupported("this option")),
                Value::Float(value) if *value > 1e15 => Ok(usize::MAX),
                _ => unsupported("this option"),
            },
        }
    };
    options.precision = number("precision", options.precision)?;
    options.threshold = number("threshold", options.threshold)?;
    options.edge = number("edgeitems", options.edge)?;
    options.width = number("linewidth", options.width)?;
    if let Some(suppress) = take_kw(&mut kw, "suppress") {
        options.suppress = suppress.truthy();
    }
    if !args.is_empty() || !kw.is_empty() {
        return unsupported("these options for showing arrays");
    }
    OPTIONS.set(options);
    Ok(())
}

/// Whether numbers are the same but for a small part of them: `isclose`.
fn close(a: &Operand, b: &Operand, relative: f64, absolute: f64) -> R<Array> {
    let (a, b) = (a.array().copy(Type::F64), b.array().copy(Type::F64));
    if a.values::<f64>().iter().chain(&b.values::<f64>()).any(|number| !number.is_finite()) {
        return unsupported("comparing numbers without a bound");
    }
    let (a, b) = (Operand::Array(a), Operand::Array(b));
    let apart = super::unary("absolute", &binary(Op::Sub, &a, &b)?.0)?.0;
    let share = binary(Op::Mul, &Operand::Float(relative), &Operand::Array(super::unary("absolute", &b.array())?.0))?.0;
    let most = binary(Op::Add, &Operand::Float(absolute), &Operand::Array(share))?.0;
    Ok(binary(Op::LessEqual, &Operand::Array(apart), &Operand::Array(most))?.0)
}

fn compared(name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let [a, b, relative, absolute] = arguments(args, kw, ["a", "b", "rtol", "atol"], name)?;
    let (a, b) = (operand(&required(a, name)?)?, operand(&required(b, name)?)?);
    if name == "array_equal" {
        if a.shape() != b.shape() {
            return Ok(Value::Bool(false));
        }
        let (same, _) = binary(Op::Equal, &a, &b)?;
        return Ok(Value::Bool(same.values::<bool>().into_iter().all(|same| same)));
    }
    let share = |value: Option<Value>, other: f64| match value {
        None => Ok(other),
        Some(Value::Float(value)) => Ok(value),
        Some(Value::Int(value)) => Ok(value.as_()),
        Some(_) => unsupported("this tolerance"),
    };
    let same = close(&a, &b, share(relative, 1e-5)?, share(absolute, 1e-8)?)?;
    Ok(if name == "allclose" { Value::Bool(same.values::<bool>().into_iter().all(|same| same)) } else { result(same) })
}

/// The length of vectors: `linalg.norm`.
fn norm(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    let [array, order, axis] = arguments(args, kw, ["x", "ord", "axis"], "norm")?;
    let array = as_array(&required(array, "norm")?, None)?;
    if order.is_some() {
        return unsupported("this kind of length");
    }
    let array = if array.kind.is_float() { array } else { array.copy(Type::F64) };
    let along = match &axis {
        Some(Value::Tuple(_)) => return unsupported("the length of a matrix"),
        axis => axes_argument(&array, axis.as_ref())?,
    };
    let squares = calculated(interp, Op::Mul, "multiply", &Operand::Array(array.clone()), &Operand::Array(array))?;
    if axis.is_none() {
        // The library for vectors adds them in an order of its own, which shows unless all sums are exact.
        let whole = |square: f64| square.fract() == 0.0 && square.abs() < 1e15;
        let numbers = squares.values::<f64>();
        let most = if squares.kind == Type::F32 { 16_777_216.0 } else { 9e15 };
        if !numbers.iter().all(|square| whole(*square)) || numbers.iter().sum::<f64>() > most {
            return unsupported("the length of a vector of fractions");
        }
    }
    let sums = reduce::sum(&squares, &along, None, false)?;
    applied(interp, "sqrt", &sums).map(result)
}

/// A function of the module `numpy`, or of `numpy.linalg`.
pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let bare = match name {
        "amax" => "max",
        "amin" => "min",
        name => name,
    };
    if REDUCTIONS.contains(&bare) {
        let mut args = args;
        let mut kw = kw;
        let first = if args.is_empty() { take_kw(&mut kw, "a") } else { Some(args.remove(0)) };
        let array = as_array(&required(first, name)?, None)?;
        return through_library(reduction(interp, bare, &array, args, kw));
    }
    if let Some(value) = ufunc(interp, name, &args, &kw)? {
        return Ok(value);
    }
    if Type::named(name).is_some() {
        return converted_number(interp, name, &args, &kw);
    }
    match name {
        "where" => {
            let [condition, a, b] = arguments(args, kw, ["condition", "x", "y"], name)?;
            let condition = as_array(&required(condition, name)?, None)?;
            match (a, b) {
                (Some(a), Some(b)) => {
                    let condition = condition.copy(Type::Bool);
                    let made = choose(&condition, &operand(&a)?, &operand(&b)?)?;
                    // One without axes stays an array.
                    Ok(array_value(made))
                }
                (None, None) => Ok(Value::tuple(index::nonzero(&condition).into_iter().map(array_value).collect())),
                _ => error(ExcKind::ValueError, "either both or neither of x and y should be given"),
            }
        }
        "concatenate" | "vstack" | "hstack" | "dstack" | "column_stack" | "stack" => {
            joined(name, args, kw).map(array_value)
        }
        "pad" => through_library(pad(args, kw)).map(array_value),
        "interp" => through_library(interpolated(args, kw)).map(result),
        "isin" => through_library(contained(args, kw)).map(array_value),
        "searchsorted" => through_library(searched(args, kw)).map(result),
        "diff" => through_library(differences(interp, args, kw)).map(array_value),
        "unique" => through_library(unique(args, kw)),
        "load" => kw.iter().all(|(name, _)| &**name == "allow_pickle").then_some(()).map_or_else(
            || unsupported("load() with these arguments"),
            |()| through_library(load(interp, &required(args.first().cloned(), name)?)),
        ),
        "dtype" => {
            let [kind] = arguments(args, kw, ["dtype"], name)?;
            let Some(kind) = type_argument(kind.as_ref())? else { return unsupported("the type of nothing") };
            Ok(wrap(super::DataType(kind)))
        }
        "finfo" | "iinfo" => {
            let [kind] = arguments(args, kw, ["dtype"], name)?;
            match type_argument(kind.as_ref())? {
                Some(kind) if kind.is_float() == (name == "finfo") && kind != Type::Bool => Ok(wrap(Limits(kind))),
                _ => unsupported("the limits of this type"),
            }
        }
        "meshgrid" => {
            if !kw.is_empty() {
                return unsupported("meshgrid() with keywords");
            }
            let rows = args.iter().map(|row| as_array(row, None)).collect::<R<Vec<_>>>()?;
            Ok(Value::tuple(meshed(&rows, true)?.into_iter().map(array_value).collect()))
        }
        "broadcast_to" => {
            let [array, shape] = arguments(args, kw, ["array", "shape"], name)?;
            let shape = shape_argument(&required(shape, name)?)?;
            match as_array(&required(array, name)?, None)?.broadcast(&shape) {
                Some(mut array) => {
                    array.writable = false;
                    Ok(array_value(array))
                }
                None => unsupported("an array that cannot take this shape"),
            }
        }
        "set_printoptions" => set_options(&args, kw).map(|()| Value::None),
        "array_equal" | "allclose" | "isclose" => compared(name, args, kw),
        "norm" => through_library(norm(interp, args, kw)),
        _ => {
            if let Some(value) = constructed(interp, name, args.clone(), kw.clone())? {
                return Ok(value);
            }
            shaped(interp, name, args, kw)?.map_or_else(|| unsupported(format!("numpy.{name}")), Ok)
        }
    }
}

/// `np.uint8(value)`.
fn converted_number(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    let ([value], true) = (args, kw.is_empty()) else { return unsupported("a number of nothing") };
    let Some(kind) = Type::named(name) else { return unsupported("this type of numbers") };
    if let Value::Str(_) = value {
        return unsupported("a number from a string");
    }
    let array = if super::is_numbers(value) {
        super::converted(interp, &as_array(value, None)?, kind)?
    } else {
        new_array(value, Some(kind))?
    };
    Ok(result(array))
}
