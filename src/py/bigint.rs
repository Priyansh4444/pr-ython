//! Integer slow path. Only values that do not fit in an inline i64 allocate storage.
use super::ast::BinOp;
use super::interp::{Interp, R, unsupported};
use super::value::{ExcKind, Value};
use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::BigRational;
use num_traits::{FromPrimitive, One, Signed, ToPrimitive, Zero};
use std::cmp::Ordering;
use std::ops::{Add, Mul, Neg, Shl, Shr, Sub};
use std::rc::Rc;

// Stay within CPython's default decimal conversion limit. Keep shifts and powers
// bounded before allocating, including when the exponent comes from the input.
const MAX_BITS: u64 = 14_284;

pub fn narrow(n: BigInt) -> R<Value> {
    if n.bits() > MAX_BITS {
        return unsupported("integer exceeds the native digit limit");
    }
    Ok(n.to_i64().map_or_else(|| Value::BigInt(Rc::new(n)), Value::Int))
}

pub fn parse(text: &str, base: u32, negative: bool) -> R<Value> {
    if text.len() > 16_384 || (!base.is_power_of_two() && text.len() > 4300) {
        return unsupported("integer exceeds the native digit limit");
    }
    let Some(n) = BigInt::parse_bytes(text.as_bytes(), base) else {
        return unsupported("invalid integer digits");
    };
    narrow(if negative { n.neg() } else { n })
}

pub fn from_float(value: f64) -> R<Value> {
    let Some(n) = BigInt::from_f64(value) else { return unsupported("nonfinite integer conversion") };
    narrow(n)
}

/// `float.as_integer_ratio()`.
pub fn ratio(value: f64) -> R<Value> {
    if value.is_nan() {
        return Err(Interp::exc(ExcKind::ValueError, "cannot convert NaN to integer ratio"));
    }
    if value.is_infinite() {
        return Err(Interp::exc(ExcKind::OverflowError, "cannot convert Infinity to integer ratio"));
    }
    let Some(exact) = BigRational::from_float(value) else { return unsupported("float as a ratio") };
    let (numerator, denominator) = exact.into_raw();
    Ok(Value::tuple(vec![narrow(numerator)?, narrow(denominator)?]))
}

pub fn to_float(n: &BigInt) -> R<f64> {
    n.to_f64()
        .filter(|f| f.is_finite())
        .ok_or_else(|| Interp::exc(ExcKind::OverflowError, "int too large to convert to float"))
}

/// Never round an integer before comparing it with a float.
pub fn compare_float(n: &BigInt, f: f64) -> Option<Ordering> {
    if !f.is_finite() {
        return 0.0_f64.partial_cmp(&f);
    }
    match n.cmp(&BigInt::from_f64(f)?) {
        Ordering::Equal => 0.0_f64.partial_cmp(&f.fract()),
        order => Some(order),
    }
}

pub fn compare(n: &BigInt, other: &Value) -> Option<Ordering> {
    match other {
        Value::BigInt(rhs) => Some(n.cmp(rhs)),
        Value::Int(_) | Value::Bool(_) => Some(if n.is_negative() { Ordering::Less } else { Ordering::Greater }),
        Value::Float(f) => compare_float(n, *f),
        _ => None,
    }
}

pub fn integer(v: &Value) -> R<BigInt> {
    match v {
        Value::BigInt(n) => Ok((**n).clone()),
        Value::Int(n) => Ok(BigInt::from(*n)),
        Value::Bool(b) => Ok(BigInt::from(*b)),
        _ => unsupported("expected an integer"),
    }
}

/// `pow(base, exponent, modulus)` of integers.
pub fn modular_pow(base: &Value, exponent: &Value, modulus: &Value) -> R<Value> {
    let (mut base, exponent, modulus) = (integer(base)?, integer(exponent)?, integer(modulus)?);
    if modulus.is_zero() {
        return Err(Interp::exc(ExcKind::ValueError, "pow() 3rd argument cannot be 0"));
    }
    if modulus.magnitude().is_one() {
        return Ok(Value::Int(0));
    }
    if exponent.is_negative() {
        let Some(inverse) = base.modinv(&modulus) else {
            return Err(Interp::exc(ExcKind::ValueError, "base is not invertible for the given modulus"));
        };
        base = inverse;
    }
    narrow(base.modpow(&exponent.abs(), &modulus))
}

#[cold]
pub fn promote(op: BinOp, a: i64, b: i64) -> R<Value> {
    calculate(op, BigInt::from(a), BigInt::from(b))
}

pub fn calculate(op: BinOp, a: BigInt, b: BigInt) -> R<Value> {
    use BinOp::{Add, BitAnd, BitOr, BitXor, Div, FloorDiv, LShift, MatMul, Mod, Mul, Pow, RShift, Sub};
    let result = match op {
        Add => a.add(b),
        Sub => a.sub(b),
        Mul => a.mul(b),
        BitAnd => a & b,
        BitOr => a | b,
        BitXor => a ^ b,
        FloorDiv | Mod | Div if b.is_zero() => {
            return Err(Interp::exc(ExcKind::ZeroDivisionError, "division by zero"));
        }
        FloorDiv => a.div_floor(&b),
        Mod => a.mod_floor(&b),
        Div => {
            // Round the exact quotient once, even if either operand alone overflows f64.
            let quotient = BigRational::new_raw(a, b)
                .to_f64()
                .filter(|v| v.is_finite())
                .ok_or_else(|| Interp::exc(ExcKind::OverflowError, "integer division result too large for a float"))?;
            return Ok(Value::Float(quotient));
        }
        LShift | RShift if b.is_negative() => return Err(Interp::exc(ExcKind::ValueError, "negative shift count")),
        RShift => a.shr(b.to_u64().unwrap_or(MAX_BITS).min(MAX_BITS)),
        LShift if a.is_zero() => a,
        LShift => {
            let Some(bits) = b.to_u64().filter(|n| *n <= MAX_BITS) else {
                return unsupported("integer shift exceeds the native digit limit");
            };
            a.shl(bits)
        }
        Pow if b.is_negative() => return unsupported("negative exponent with a large integer"),
        Pow if b.is_zero() => return Ok(Value::Int(1)),
        Pow if a.bits() <= 1 => {
            if b.is_even() {
                a.abs()
            } else {
                a
            }
        }
        Pow => {
            let Some(exp) = b.to_u32().filter(|n| a.bits().saturating_sub(1).saturating_mul(u64::from(*n)) < MAX_BITS)
            else {
                return unsupported("power exceeds the native digit limit");
            };
            a.pow(exp)
        }
        MatMul => return unsupported("matrix multiplication with a large integer"),
    };
    narrow(result)
}
