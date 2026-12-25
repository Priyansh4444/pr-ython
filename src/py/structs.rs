//! `struct`, and the conversions between `int` and `bytes`.

use super::builtins::{Kw, expect_index, expect_int, no_kw, take_kw};
use super::interp::{Ex, Interp, Iter, R, unsupported};
use super::shared::Shared;
use super::value::{ExcKind, Value};
use num_bigint::{BigInt, Sign};
use num_traits::AsPrimitive;
use std::ops::Range;

fn error(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::StructError, message)
}

/// One character of a format, with what was counted before it.
struct Item {
    code: u8,
    /// How many values, or the length of an `s` or `p`.
    count: usize,
    size: usize,
    /// Padding before the item.
    pad: usize,
}

struct Format {
    items: Vec<Item>,
    big_endian: bool,
    size: usize,
    /// How many values it describes.
    values: usize,
}

/// The size of a format character, or `None` if there is no such one.
const fn code_size(code: u8, native: bool) -> Option<usize> {
    Some(match code {
        b'x' | b'c' | b'b' | b'B' | b'?' | b's' | b'p' => 1,
        b'h' | b'H' | b'e' => 2,
        b'i' | b'I' | b'f' => 4,
        b'l' | b'L' if !native => 4,
        b'n' | b'N' | b'P' if !native => return None,
        b'l' | b'L' | b'q' | b'Q' | b'd' | b'n' | b'N' | b'P' => 8,
        _ => return None,
    })
}

impl Format {
    fn parse(format: &Value) -> R<Self> {
        let text = match format {
            Value::Str(text) if !text.is_ascii() => {
                return Err(Interp::exc(ExcKind::ValueError, "non-ASCII character in struct format"));
            }
            Value::Str(text) => text.as_bytes(),
            Value::Bytes(text) => text,
            _ => {
                return Err(Interp::exc_inexact(
                    ExcKind::TypeError,
                    "Struct() argument 1 must be a str or bytes object",
                ));
            }
        };
        let mut text = text.iter().copied().peekable();
        let order = text.next_if(|c| matches!(c, b'@' | b'=' | b'<' | b'>' | b'!')).unwrap_or(b'@');
        let native = order == b'@';
        let mut parsed = Self { items: Vec::new(), big_endian: matches!(order, b'>' | b'!'), size: 0, values: 0 };
        let too_long = || error("total struct size too long");
        while let Some(code) = text.next() {
            if code.is_ascii_whitespace() || code == b'\x0b' {
                continue;
            }
            let (mut code, mut count) = (code, None);
            if code.is_ascii_digit() {
                let mut number = usize::from(code.wrapping_sub(b'0'));
                while let Some(digit) = text.next_if(u8::is_ascii_digit) {
                    number = number
                        .checked_mul(10)
                        .and_then(|n| n.checked_add(usize::from(digit.wrapping_sub(b'0'))))
                        .ok_or_else(too_long)?;
                }
                count = Some(number);
                code = text.next().ok_or_else(|| error("repeat count given without format specifier"))?;
            }
            if matches!(code, b'Z' | b'F' | b'D') {
                return unsupported("complex numbers in struct");
            }
            let size = code_size(code, native).ok_or_else(|| error("bad char in struct format"))?;
            let count = count.unwrap_or(1);
            let end = if native { parsed.size.checked_next_multiple_of(size) } else { Some(parsed.size) };
            let end = end.ok_or_else(too_long)?;
            let pad = end.saturating_sub(parsed.size);
            parsed.size = size.checked_mul(count).and_then(|n| n.checked_add(end)).ok_or_else(too_long)?;
            if i64::try_from(parsed.size).is_err() {
                return Err(too_long());
            }
            parsed.values = parsed.values.saturating_add(match code {
                b'x' => 0,
                b's' | b'p' => 1,
                _ => count,
            });
            parsed.items.push(Item { code, count, size, pad });
        }
        Ok(parsed)
    }

    /// Fails unless there are as many values as the format describes.
    fn expects(&self, values: &[Value], function: &str) -> R<()> {
        if values.len() != self.values {
            return Err(error(format!("{function} expected {} items for packing (got {})", self.values, values.len())));
        }
        if self.size > 1 << 28 { unsupported("huge struct") } else { Ok(()) }
    }

    fn pack(&self, interp: &mut Interp, values: &[Value], out: &mut Vec<u8>) -> R<()> {
        let mut values = values.iter();
        let missing = || Ex::Unsupported("missing struct value".into());
        for item in &self.items {
            out.resize(out.len().saturating_add(item.pad), 0);
            let end = out.len().saturating_add(item.size.saturating_mul(item.count));
            match item.code {
                b'x' => {}
                code @ (b's' | b'p') => {
                    let value = values.next().ok_or_else(missing)?;
                    let Some(bytes) = super::bytearray::bytes_of(value) else {
                        return Err(error(format!("argument for '{}' must be a bytes object", char::from(code))));
                    };
                    let mut room = item.count;
                    if code == b'p' && room > 0 {
                        room = room.saturating_sub(1);
                        out.push(u8::try_from(bytes.len().min(room)).unwrap_or(u8::MAX));
                    }
                    out.extend(bytes.iter().take(room));
                }
                code => {
                    for value in values.by_ref().take(item.count) {
                        let start = out.len();
                        Self::pack_value(interp, code, item.size, value, out)?;
                        if self.big_endian {
                            out.get_mut(start..).unwrap_or_default().reverse();
                        }
                    }
                }
            }
            out.resize(end, 0);
        }
        Ok(())
    }

    /// Appends one value, the least significant byte first.
    fn pack_value(interp: &mut Interp, code: u8, size: usize, value: &Value, out: &mut Vec<u8>) -> R<()> {
        match code {
            b'c' => {
                let Value::Bytes(bytes) = value else {
                    return Err(error("char format requires a bytes object of length 1"));
                };
                let [byte] = **bytes else { return Err(error("char format requires a bytes object of length 1")) };
                out.push(byte);
            }
            b'?' => out.push(u8::from(interp.truthy(value)?)),
            b'd'..=b'f' => {
                let number = match value {
                    // The payload tells NaNs of this process apart; the ones of CPython have none.
                    Value::Float(number) if number.is_nan() => f64::NAN.copysign(*number),
                    Value::Float(number) => *number,
                    Value::Int(number) => number.as_(),
                    Value::Bool(number) => f64::from(u8::from(*number)),
                    Value::BigInt(number) => {
                        super::bigint::to_float(number).map_err(|_| error("int too large to convert"))?
                    }
                    Value::Instance(_) => return unsupported("__float__ in struct.pack"),
                    _ => return Err(error("required argument is not a float")),
                };
                let too_large = || {
                    if matches!(value, Value::Float(_)) {
                        let message = format!("float too large to pack with {} format", char::from(code));
                        Interp::exc(ExcKind::OverflowError, message)
                    } else {
                        error("int too large to convert")
                    }
                };
                let packed = match code {
                    b'd' => number.to_bits(),
                    b'f' => {
                        let narrow: f32 = number.as_();
                        if narrow.is_infinite() && number.is_finite() {
                            return Err(too_large());
                        }
                        u64::from(narrow.to_bits())
                    }
                    _ => u64::from(half_bits(number).ok_or_else(too_large)?),
                };
                out.extend(packed.to_le_bytes().iter().take(size));
            }
            _ => {
                let number = match value {
                    Value::Int(number) => i128::from(*number),
                    Value::Bool(number) => i128::from(*number),
                    Value::BigInt(number) => number.to_string().parse().unwrap_or(i128::MAX),
                    Value::Instance(_) => return unsupported("__index__ in struct.pack"),
                    _ => return Err(error("required argument is not an integer")),
                };
                let bits = u32::try_from(size.saturating_mul(8)).unwrap_or(64);
                let span = 1_i128.wrapping_shl(bits);
                let (low, high) = match code {
                    b'P' => (span.wrapping_neg() >> 1, span.wrapping_sub(1)),
                    _ if code.is_ascii_lowercase() => (span.wrapping_neg() >> 1, (span >> 1).wrapping_sub(1)),
                    _ => (0, span.wrapping_sub(1)),
                };
                if number < low || number > high {
                    return Err(error(if code == b'P' {
                        "int too large to convert".into()
                    } else {
                        format!("'{}' format requires {low} <= number <= {high}", char::from(code))
                    }));
                }
                out.extend(number.to_le_bytes().iter().take(size));
            }
        }
        Ok(())
    }

    /// The values in `data`, which has the size of the format.
    fn unpack(&self, data: &[u8]) -> R<Value> {
        let mut values = Vec::with_capacity(self.values.min(data.len()).saturating_add(1));
        let mut rest = data;
        let short = || Ex::Unsupported("short struct data".into());
        for item in &self.items {
            rest = rest.get(item.pad..).ok_or_else(short)?;
            let (field, tail) = rest.split_at_checked(item.size.saturating_mul(item.count)).ok_or_else(short)?;
            rest = tail;
            match item.code {
                b'x' => {}
                b's' => values.push(Value::Bytes(Shared::from(field))),
                b'p' => {
                    let (length, text) = field.split_first().map_or((0, field), |(n, text)| (usize::from(*n), text));
                    values.push(Value::Bytes(Shared::from(text.get(..length).unwrap_or(text))));
                }
                _ if item.count == 0 => {}
                code => {
                    for bytes in field.chunks_exact(item.size) {
                        values.push(self.unpack_value(code, bytes)?);
                    }
                }
            }
        }
        Ok(Value::tuple(values))
    }

    fn unpack_value(&self, code: u8, bytes: &[u8]) -> R<Value> {
        if code == b'c' {
            return Ok(Value::Bytes(Shared::from(bytes)));
        }
        let mut word = [0_u8; 8];
        for (index, slot) in word.iter_mut().take(bytes.len()).enumerate() {
            let at = if self.big_endian { bytes.len().saturating_sub(index).saturating_sub(1) } else { index };
            *slot = bytes.get(at).copied().unwrap_or_default();
        }
        let bits = u64::from_le_bytes(word);
        let wide = u32::try_from(64_usize.saturating_sub(bytes.len().saturating_mul(8))).unwrap_or_default();
        Ok(match code {
            b'?' => Value::Bool(bits != 0),
            b'e' | b'f' => {
                let single = if code == b'f' {
                    f32::from_bits(bits.as_())
                } else {
                    half_value(u16::try_from(bits).unwrap_or_default())
                };
                if single.is_nan() && single.to_bits() << 1 != f32::NAN.to_bits() << 1 {
                    return unsupported("the payload of a NaN");
                }
                Value::new_float(f64::from(single))
            }
            b'd' => {
                let double = f64::from_bits(bits);
                if double.is_nan() && bits << 1 != f64::NAN.to_bits() << 1 {
                    return unsupported("the payload of a NaN");
                }
                Value::new_float(double)
            }
            _ if code.is_ascii_lowercase() => Value::Int(bits.wrapping_shl(wide).cast_signed().wrapping_shr(wide)),
            _ => unsigned(bits)?,
        })
    }
}

fn unsigned(bits: u64) -> R<Value> {
    i64::try_from(bits).map_or_else(|_| super::bigint::narrow(BigInt::from(bits)), |n| Ok(Value::Int(n)))
}

/// The half-precision number nearest to `value`, or `None` when that is out of range.
fn half_bits(value: f64) -> Option<u16> {
    let sign = if value.is_sign_negative() { 0x8000 } else { 0 };
    let magnitude = value.abs();
    if value.is_nan() {
        return Some(sign | 0x7e00);
    }
    if value.is_infinite() {
        return Some(sign | 0x7c00);
    }
    if magnitude >= 65520.0 {
        return None;
    }
    // Subnormals and the smallest normals are multiples of 2**-24. Above them, the spacing
    // doubles with each power of two.
    let exponent = i32::try_from(magnitude.to_bits() >> 52).unwrap_or_default().saturating_sub(1023).max(-14);
    let scaled = magnitude * 2_f64.powi(10_i32.saturating_sub(exponent));
    let units: u16 = scaled.round_ties_even().as_();
    let biased = u16::try_from(exponent.saturating_add(14)).unwrap_or_default();
    Some(sign | (biased << 10).saturating_add(units))
}

fn half_value(bits: u16) -> f32 {
    let fraction = f32::from(bits & 0x3ff);
    let magnitude = match i32::from((bits >> 10) & 31) {
        0 => fraction * 2_f32.powi(-24),
        31 => match bits & 0x3ff {
            0 => f32::INFINITY,
            0x200 => f32::NAN,
            // Some other payload.
            _ => f32::from_bits(0x7f80_0001),
        },
        exponent => (1024.0 + fraction) * 2_f32.powi(exponent.saturating_sub(25)),
    };
    if bits & 0x8000 == 0 { magnitude } else { -magnitude }
}

/// What `work` makes of the bytes in a buffer, which it reads in place.
fn with_buffer<T>(value: &Value, work: impl FnOnce(&[u8]) -> R<T>) -> R<T> {
    match value {
        Value::Bytes(bytes) => work(bytes),
        _ if let Some(bytes) = super::bytearray::of(value) => work(&bytes.borrow()),
        _ if let Some(file) = super::mapping::of(value) => work(file.data()?),
        Value::Obj(_) | Value::Instance(_) => unsupported("the buffer of an object"),
        other => Err(Interp::type_error(format!("a bytes-like object is required, not '{}'", other.type_name()))),
    }
}

pub fn function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    let Some((format, rest)) = args.split_first() else {
        return Err(Interp::exc_inexact(ExcKind::TypeError, format!("{name} expected at least 1 argument, got 0")));
    };
    if name == "unpack_from" {
        let data = rest.first().cloned().or_else(|| take_kw(&mut kw, "buffer"));
        let offset = rest.get(1).cloned().or_else(|| take_kw(&mut kw, "offset"));
        no_kw(&kw, name)?;
        let (Some(data), None) = (data, rest.get(2)) else { return unsupported("unpack_from arguments") };
        let format = Format::parse(format)?;
        let offset = offset.map_or(Ok(0), |offset| expect_int(&offset, "offset"))?;
        return with_buffer(&data, |data| unpack_from(&format, data, offset));
    }
    no_kw(&kw, name)?;
    let format = Format::parse(format)?;
    if name == "pack" {
        format.expects(rest, name)?;
        let mut packed = Vec::with_capacity(format.size);
        format.pack(interp, rest, &mut packed)?;
        return Ok(Value::Bytes(Shared::from(packed)));
    }
    if name == "pack_into" {
        return pack_into(interp, &format, rest);
    }
    match (name, rest) {
        ("calcsize", []) => i64::try_from(format.size).map(Value::Int).map_err(|_| error("total struct size too long")),
        ("unpack", [data]) => with_buffer(data, |data| {
            if data.len() != format.size {
                return Err(error(format!("unpack requires a buffer of {} bytes", format.size)));
            }
            format.unpack(data)
        }),
        ("iter_unpack", [data]) => with_buffer(data, |data| {
            if format.size == 0 {
                return Err(error("cannot iteratively unpack with a struct of length 0"));
            }
            if !data.len().is_multiple_of(format.size) {
                return Err(error(format!(
                    "iterative unpacking requires a buffer of a multiple of {} bytes",
                    format.size
                )));
            }
            let rows = data.chunks_exact(format.size).map(|chunk| format.unpack(chunk)).collect::<R<Vec<_>>>()?;
            Ok(Interp::make_iter(Iter::Values(rows.into_iter(), "_struct.unpack_iterator")))
        }),
        _ => unsupported(format!("struct.{name} arguments")),
    }
}

fn unpack_from(format: &Format, data: &[u8], offset: i64) -> R<Value> {
    let place = place_at(format.size, data.len(), offset, ["not enough data to unpack", "unpack_from", "unpacking"])?;
    data.get(place).map_or_else(|| unsupported("a place outside a buffer"), |data| format.unpack(data))
}

/// `pack_into(format, buffer, offset, *values)`.
fn pack_into(interp: &mut Interp, format: &Format, args: &[Value]) -> R<Value> {
    let [target, offset, values @ ..] = args else {
        let given = args.len().saturating_add(1);
        return Err(Interp::type_error(format!("pack_into expected at least 3 arguments, got {given}")));
    };
    format.expects(values, "pack_into")?;
    let Some(target) = super::bytearray::of(target) else {
        return Err(Interp::type_error(format!(
            "pack_into() argument 2 must be read-write bytes-like object, not {}",
            target.type_name()
        )));
    };
    let offset = expect_index(offset)?;
    let length = target.borrow().len();
    let place = place_at(format.size, length, offset, ["no space to pack", "pack_into", "packing"])?;
    let mut packed = Vec::with_capacity(format.size);
    let result = format.pack(interp, values, &mut packed);
    if let Err(Ex::Unsupported(_)) = result {
        return result.map(|()| Value::None);
    }
    // A value that does not fit leaves zeros from its place on.
    packed.resize(format.size, 0);
    if let Some(place) = super::bytearray::change(target)?.get_mut(place) {
        place.copy_from_slice(&packed);
    }
    result.map(|()| Value::None)
}

/// Where in a buffer the `size` bytes at `offset` are. The texts are those of the errors.
fn place_at(size: usize, length: usize, offset: i64, [short, function, work]: [&str; 3]) -> R<Range<usize>> {
    let start = if offset < 0 {
        let back = usize::try_from(offset.unsigned_abs()).unwrap_or(usize::MAX);
        if back < size {
            return Err(error(format!("{short} {size} bytes at offset {offset}")));
        }
        let Some(start) = length.checked_sub(back) else {
            return Err(error(format!("offset {offset} out of range for {length}-byte buffer")));
        };
        start
    } else {
        usize::try_from(offset).unwrap_or(usize::MAX)
    };
    let end = start.saturating_add(size);
    if end > length {
        return Err(error(format!(
            "{function} requires a buffer of at least {end} bytes for {work} {size} bytes at offset {start} (actual \
             buffer size is {length})"
        )));
    }
    Ok(start..end)
}

/// The `byteorder` argument of the conversions below: whether the most significant byte comes
/// first.
fn big_endian(order: Option<&Value>) -> R<bool> {
    match order {
        None => Ok(true),
        Some(Value::Str(order)) => match &**order {
            "big" => Ok(true),
            "little" => Ok(false),
            _ => Err(Interp::exc(ExcKind::ValueError, "byteorder must be either 'little' or 'big'")),
        },
        Some(_) => unsupported("a byteorder that is not a str"),
    }
}

/// `int.from_bytes(bytes, byteorder='big', *, signed=False)`.
pub fn int_from_bytes(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let data = args.first().cloned().or_else(|| take_kw(&mut kw, "bytes"));
    let order = args.get(1).cloned().or_else(|| take_kw(&mut kw, "byteorder"));
    let signed = take_kw(&mut kw, "signed").is_some_and(|signed| signed.truthy());
    no_kw(&kw, "from_bytes")?;
    let (Some(data), None) = (data, args.get(2)) else { return unsupported("from_bytes arguments") };
    let big = big_endian(order.as_ref())?;
    let data = match &data {
        _ if let Some(bytes) = super::bytearray::bytes_of(&data) => bytes,
        Value::List(_) | Value::Tuple(_) | Value::Range(_) | Value::Iter(_) => {
            let Value::Bytes(bytes) =
                super::builtins::construct(interp, super::value::TypeKind::Bytes, vec![data.clone()], Vec::new())?
            else {
                return unsupported("from_bytes argument");
            };
            bytes
        }
        Value::Str(_) | Value::Int(_) | Value::Float(_) | Value::None | Value::Bool(_) => {
            return Err(Interp::type_error(format!("cannot convert '{}' object to bytes", data.type_name())));
        }
        _ => return unsupported("from_bytes argument"),
    };
    super::bigint::narrow(match (big, signed) {
        (true, false) => BigInt::from_bytes_be(Sign::Plus, &data),
        (false, false) => BigInt::from_bytes_le(Sign::Plus, &data),
        (true, true) => BigInt::from_signed_bytes_be(&data),
        (false, true) => BigInt::from_signed_bytes_le(&data),
    })
}

/// `int.to_bytes(length=1, byteorder='big', *, signed=False)`.
pub fn int_to_bytes(number: &Value, args: &[Value], mut kw: Kw) -> R<Value> {
    let length = args.first().cloned().or_else(|| take_kw(&mut kw, "length"));
    let order = args.get(1).cloned().or_else(|| take_kw(&mut kw, "byteorder"));
    let signed = take_kw(&mut kw, "signed").is_some_and(|signed| signed.truthy());
    no_kw(&kw, "to_bytes")?;
    if args.len() > 2 {
        return unsupported("to_bytes arguments");
    }
    let length = length.map_or(Ok(1), |length| expect_int(&length, "length"))?;
    let Ok(length) = usize::try_from(length) else {
        return Err(Interp::exc(ExcKind::ValueError, "length cannot be negative"));
    };
    let big = big_endian(order.as_ref())?;
    if length > 1 << 28 {
        return unsupported("huge to_bytes length");
    }
    let number = super::bigint::integer(number)?;
    let negative = number.sign() == Sign::Minus;
    if negative && !signed {
        return Err(Interp::exc(ExcKind::OverflowError, "can't convert negative int to unsigned"));
    }
    let mut bytes = if signed { number.to_signed_bytes_le() } else { number.to_bytes_le().1 };
    let fill = if negative { u8::MAX } else { 0 };
    if number.sign() == Sign::NoSign {
        bytes.clear();
    }
    if bytes.len() > length {
        return Err(Interp::exc(ExcKind::OverflowError, "int too big to convert"));
    }
    bytes.resize(length, fill);
    if big {
        bytes.reverse();
    }
    Ok(Value::Bytes(Shared::from(bytes)))
}
