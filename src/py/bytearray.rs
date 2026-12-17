//! `bytearray`, following `Objects/bytearrayobject.c`.

use super::ast::BinOp;
use super::builtins::{Kw, expect_index, no_kw, take_kw};
use super::interp::{Ex, Interp, Iter, R, int_like, slice_items, slice_span, unsupported};
use super::modules::exact_args;
use super::objects::Obj;
use super::shared::Shared;
use super::value::{ExcKind, Value};
use std::cell::{RefCell, RefMut};
use std::rc::Rc;

pub type Buffer = RefCell<Vec<u8>>;

pub fn of(value: &Value) -> Option<&Buffer> {
    if let Value::Obj(object) = value
        && let Obj::ByteArray(buffer) = &**object
    {
        Some(buffer)
    } else {
        None
    }
}

fn change(buffer: &Buffer) -> R<RefMut<'_, Vec<u8>>> {
    buffer.try_borrow_mut().map_err(|_| Ex::Unsupported("changing a bytearray in use".into()))
}

pub fn repr_into(bytes: &[u8], out: &mut String) {
    out.push_str("bytearray(");
    super::value::bytes_repr(bytes, out);
    out.push(')');
}

pub fn wrap(bytes: Vec<u8>) -> Value {
    Value::Obj(Rc::new(Obj::ByteArray(RefCell::new(bytes))))
}

/// The present bytes of a bytes-like object.
pub fn bytes_of(value: &Value) -> Option<Shared<u8>> {
    if let Value::Bytes(bytes) = value { Some(bytes.clone()) } else { of(value).map(|b| Shared::from(&**b.borrow())) }
}

/// The argument as `bytes` where a function reads either kind alike.
pub fn frozen(value: &Value) -> Value {
    bytes_of(value).map_or_else(|| value.clone(), Value::Bytes)
}

pub fn iter(value: &Value, backwards: bool) -> Option<Iter> {
    let len = of(value)?.borrow().len();
    let Value::Obj(object) = value else { return None };
    Some(Iter::ByteArray(object.clone(), if backwards { len } else { 0 }, backwards))
}

/// The next byte of a loop, which sees the bytes as they are by then.
pub fn advance(object: &Obj, place: &mut usize, backwards: bool) -> Option<Value> {
    let Obj::ByteArray(buffer) = object else { return None };
    let index = if backwards { place.checked_sub(1) } else { Some(*place) };
    let byte = index.and_then(|index| buffer.borrow().get(index).copied());
    *place = match (byte, backwards) {
        (Some(_), true) => index.unwrap_or_default(),
        (Some(_), false) => place.saturating_add(1),
        (None, true) => 0,
        (None, false) => usize::MAX,
    };
    byte.map(|byte| Value::Int(i64::from(byte)))
}

/// One byte given as an integer; `what` is "byte" or "bytes".
pub fn byte_value(value: &Value, what: &str) -> R<u8> {
    let range = || Interp::exc(ExcKind::ValueError, format!("{what} must be in range(0, 256)"));
    match value {
        Value::BigInt(_) => Err(range()),
        _ => u8::try_from(expect_index(value)?).map_err(|_| range()),
    }
}

fn byte_values(interp: &mut Interp, source: &Value) -> R<Vec<u8>> {
    interp.collect_values(source)?.iter().map(|item| byte_value(item, "byte")).collect()
}

pub fn construct(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.len() > 3 {
        return unsupported("bytearray() with these arguments");
    }
    let mut args = args.into_iter();
    let [source, encoding, errors] =
        ["source", "encoding", "errors"].map(|name| args.next().or_else(|| take_kw(&mut kw, name)));
    no_kw(&kw, "bytearray")?;
    let type_error = |message: &str| Err(Interp::type_error(message));
    let bytes = match source {
        Some(Value::Str(text)) => match (encoding, errors) {
            (None, None) => return type_error("string argument without an encoding"),
            (Some(encoding), None) => match super::strings::encode(&text, Some(encoding), "bytearray")? {
                Value::Bytes(bytes) => bytes.to_vec(),
                _ => return unsupported("bytearray() of this text"),
            },
            _ => return unsupported("bytearray() with an error handler"),
        },
        _ if encoding.is_some() => return type_error("encoding without a string argument"),
        _ if errors.is_some() => return type_error("errors without a string argument"),
        None => Vec::new(),
        Some(Value::BigInt(_)) => return unsupported("a bytearray of this size"),
        Some(Value::Instance(_)) => return unsupported("bytearray() of an instance"),
        Some(source) => match (bytes_of(&source), int_like(&source)) {
            (Some(bytes), _) => bytes.to_vec(),
            (_, Some(len)) => {
                let len = usize::try_from(len).map_err(|_| Interp::exc(ExcKind::ValueError, "negative count"))?;
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(len).map_err(|_| Ex::Unsupported("a bytearray of this size".into()))?;
                bytes.resize(len, 0);
                bytes
            }
            _ => byte_values(interp, &source).map_err(|error| {
                let message = format!("cannot convert '{}' object to bytearray", source.type_name());
                super::strings::not_iterable_as(error, &source, &message)
            })?,
        },
    };
    Ok(wrap(bytes))
}

fn position(index: &Value, len: usize) -> R<usize> {
    let Some(index) = int_like(index) else {
        return Err(match index {
            Value::BigInt(_) => Interp::exc(ExcKind::IndexError, "cannot fit 'int' into an index-sized integer"),
            Value::Instance(_) => Ex::Unsupported("a bytearray index with __index__".into()),
            _ => Interp::type_error(format!("bytearray indices must be integers or slices, not {}", index.type_name())),
        });
    };
    place(index, len).ok_or_else(|| Interp::exc(ExcKind::IndexError, "bytearray index out of range"))
}

fn place(index: i64, len: usize) -> Option<usize> {
    let offset = usize::try_from(index.unsigned_abs()).ok()?;
    if index < 0 { len.checked_sub(offset) } else { Some(offset) }.filter(|place| *place < len)
}

pub fn get(buffer: &Buffer, index: &Value) -> R<Value> {
    let buffer = buffer.borrow();
    let byte = buffer.get(position(index, buffer.len())?).copied().unwrap_or_default();
    Ok(Value::Int(i64::from(byte)))
}

pub fn set(buffer: &Buffer, index: &Value, value: &Value) -> R<()> {
    let mut buffer = change(buffer)?;
    // Errors of the index itself come first, then those of the byte, then a missing place.
    let found = position(index, buffer.len());
    if let Err(error) = &found
        && (int_like(index).is_none() || matches!(error, Ex::Unsupported(_)))
    {
        return found.map(|_| ());
    }
    let byte = byte_value(value, "byte")?;
    if let Some(slot) = buffer.get_mut(found?) {
        *slot = byte;
    }
    Ok(())
}

pub fn delete(buffer: &Buffer, index: &Value) -> R<()> {
    let mut buffer = change(buffer)?;
    let place = position(index, buffer.len())?;
    buffer.remove(place);
    Ok(())
}

pub fn slice(buffer: &Buffer, lo: Option<i64>, hi: Option<i64>, step: i64) -> Value {
    wrap(slice_items(&buffer.borrow(), lo, hi, step))
}

pub fn set_slice(
    interp: &mut Interp,
    buffer: &Buffer,
    lo: Option<i64>,
    hi: Option<i64>,
    step: Option<i64>,
    value: &Value,
) -> R<()> {
    if step.is_some_and(|step| step != 1) {
        return unsupported("extended slice assignment");
    }
    let bytes = match bytes_of(value) {
        Some(bytes) => bytes.to_vec(),
        None if matches!(value, Value::Str(_) | Value::Int(_) | Value::Bool(_) | Value::Float(_)) => {
            let message = "can assign only bytes, buffers, or iterables of ints in range(0, 256)";
            return Err(Interp::type_error(message));
        }
        None if matches!(value, Value::List(_) | Value::Tuple(_) | Value::Range(_) | Value::Iter(_)) => {
            byte_values(interp, value)?
        }
        None => return unsupported("assigning this to a slice of a bytearray"),
    };
    let mut buffer = change(buffer)?;
    let span = slice_span(buffer.len(), lo, hi)?;
    buffer.splice(span, bytes);
    Ok(())
}

pub fn del_slice(buffer: &Buffer, lo: Option<i64>, hi: Option<i64>, step: i64) -> R<()> {
    if step != 1 {
        return unsupported("extended slice deletion");
    }
    let mut buffer = change(buffer)?;
    let span = slice_span(buffer.len(), lo, hi)?;
    buffer.drain(span);
    Ok(())
}

pub fn contains(buffer: &Buffer, item: &Value) -> R<bool> {
    if let Some(part) = bytes_of(item) {
        return Ok(memchr::memmem::find(&buffer.borrow(), &part).is_some());
    }
    if int_like(item).is_some() || matches!(item, Value::BigInt(_)) {
        return Ok(buffer.borrow().contains(&byte_value(item, "byte")?));
    }
    if matches!(item, Value::Instance(_) | Value::Obj(_)) {
        return unsupported("looking for an object in a bytearray");
    }
    Err(Interp::type_error(format!("a bytes-like object is required, not '{}'", item.type_name())))
}

fn repeated(bytes: &[u8], count: i64) -> R<Vec<u8>> {
    let count = usize::try_from(count).unwrap_or_default();
    if bytes.len().checked_mul(count).is_none_or(|size| size > 1 << 30) {
        return unsupported("a bytearray of this size");
    }
    Ok(bytes.repeat(count))
}

fn not_bytes(value: &Value) -> Ex {
    if matches!(value, Value::Obj(_)) {
        return Ex::Unsupported("the buffer of an object".into());
    }
    Interp::type_error(format!("can't concat {} to bytearray", value.type_name()))
}

/// An operator whose operands are no objects of the program and not two `bytes`. `None` when neither
/// is a bytearray.
pub fn binop(op: BinOp, left: &Value, right: &Value) -> Option<R<Value>> {
    let (bytes, other) = match (of(left), of(right)) {
        (Some(bytes), _) => (bytes, right),
        (_, Some(bytes)) if op == BinOp::Mul => (bytes, left),
        (None, Some(_)) => return Some(unsupported("bytearray operator")),
        _ => return None,
    };
    Some(match (op, int_like(other)) {
        (BinOp::Add, _) => {
            bytes_of(other).ok_or_else(|| not_bytes(other)).map(|other| wrap([&**bytes.borrow(), &*other].concat()))
        }
        (BinOp::Mul, Some(count)) => repeated(&bytes.borrow(), count).map(wrap),
        (BinOp::Mul, None) if !matches!(other, Value::BigInt(_) | Value::Obj(_)) => {
            Err(Interp::type_error(format!("can't multiply sequence by non-int of type '{}'", other.type_name())))
        }
        _ => unsupported("bytearray operator"),
    })
}

/// `target += value` and `target *= value`; the other operators make a new object.
pub fn inplace(op: BinOp, target: &Buffer, value: &Value) -> Option<R<()>> {
    match op {
        BinOp::Add if of(value).is_some_and(|source| std::ptr::eq(source, target)) => {
            Some(unsupported("adding a bytearray to itself"))
        }
        BinOp::Add => Some(
            bytes_of(value).map(|bytes| target.borrow_mut().extend_from_slice(&bytes)).ok_or_else(|| not_bytes(value)),
        ),
        BinOp::Mul => {
            let count = int_like(value)?;
            let result = repeated(&target.borrow(), count);
            Some(result.and_then(|bytes| change(target).map(|mut target| *target = bytes)))
        }
        _ => None,
    }
}

/// What a method of `bytes` gives for a bytearray.
fn thawed(value: Value) -> Value {
    match value {
        Value::Bytes(bytes) => wrap(bytes.to_vec()),
        Value::List(items) => Value::list(items.take().into_iter().map(thawed).collect()),
        Value::Tuple(items) => Value::tuple(items.iter().cloned().map(thawed).collect()),
        other => other,
    }
}

pub fn method(interp: &mut Interp, buffer: &Buffer, name: &str, args: &[Value], kw: Kw) -> R<Value> {
    if !matches!(name, "append" | "extend" | "insert" | "pop" | "remove" | "reverse" | "clear" | "copy") {
        // `join` may run code that changes the buffer, which is an error while it is in use.
        let held = buffer.borrow();
        let bytes = Shared::from(&**held);
        return super::strings::bytes_method(interp, &bytes, name, args, kw).map(thawed);
    }
    no_kw(&kw, name)?;
    match name {
        "append" => {
            let [item] = exact_args(args, name)?;
            change(buffer)?.push(byte_value(item, "byte")?);
        }
        "extend" => {
            let [items] = exact_args(args, name)?;
            let bytes = match (bytes_of(items), items) {
                (Some(bytes), _) => bytes.to_vec(),
                (_, Value::Str(_)) => {
                    return Err(Interp::type_error("expected iterable of integers; got: 'str'"));
                }
                _ => byte_values(interp, items).map_err(|error| {
                    let message = format!("can't extend bytearray with {}", items.type_name());
                    super::strings::not_iterable_as(error, items, &message)
                })?,
            };
            change(buffer)?.extend_from_slice(&bytes);
        }
        "insert" => {
            let [index, item] = exact_args(args, name)?;
            let (index, byte) = (expect_index(index)?, byte_value(item, "byte")?);
            let mut buffer = change(buffer)?;
            let len = buffer.len();
            let offset = usize::try_from(index.unsigned_abs()).unwrap_or(usize::MAX).min(len);
            buffer.insert(if index < 0 { len.saturating_sub(offset) } else { offset }, byte);
        }
        "pop" => {
            let index = match args {
                [] => -1,
                [index] => expect_index(index)?,
                _ => return unsupported("pop() with these arguments"),
            };
            let mut buffer = change(buffer)?;
            let place = place(index, buffer.len()).ok_or_else(|| {
                let message = if buffer.is_empty() { "pop from empty bytearray" } else { "pop index out of range" };
                Interp::exc(ExcKind::IndexError, message)
            })?;
            return Ok(Value::Int(i64::from(buffer.remove(place))));
        }
        "remove" => {
            let [item] = exact_args(args, name)?;
            let byte = byte_value(item, "byte")?;
            let mut buffer = change(buffer)?;
            let Some(place) = memchr::memchr(byte, &buffer) else {
                return Err(Interp::exc(ExcKind::ValueError, "value not found in bytearray"));
            };
            buffer.remove(place);
        }
        "reverse" => {
            let [] = exact_args(args, name)?;
            change(buffer)?.reverse();
        }
        "clear" => {
            let [] = exact_args(args, name)?;
            change(buffer)?.clear();
        }
        _ => {
            let [] = exact_args(args, name)?;
            return Ok(wrap(buffer.borrow().clone()));
        }
    }
    Ok(Value::None)
}
