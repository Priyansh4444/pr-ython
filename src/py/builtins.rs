//! Builtin functions, constructors, and methods of the core types.

use super::ast::{BinOp, CmpOp};
use super::cursors::Backwards;
use super::interp::{Ex, GenState, Interp, Iter, R, as_float, as_int, floor_divmod, unsupported};
use super::native::Builtin as Reducer;
use super::objects::{Obj, ViewKind};
use super::shared::{Shared, Text};
use super::value::{
    Dict, DictKind, ExcKind, ExcObj, Key, KeySet, ListItems, Map, TypeKind, Value, range_contains, range_len,
    range_nonempty, range_value, same_or_eq,
};
use num_traits::{AsPrimitive, ToPrimitive};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::fmt::Write as _;
use std::rc::Rc;

pub type Kw = Vec<(Text, Value)>;

pub fn is_builtin_name(name: &str) -> bool {
    builtin_value(name).is_some()
}

fn exception_kind(name: &str) -> Option<ExcKind> {
    // Their old names.
    let name = if matches!(name, "IOError" | "EnvironmentError") { "OSError" } else { name };
    let kind = ExcKind::from_name(name)?;
    (!kind.name().contains('.')).then_some(kind)
}

/// Whether only `CPython`'s own library can do with as much of this builtin as there is.
pub fn is_for_library(name: &str) -> bool {
    matches!(name, "complex" | "frozendict" | "sentinel")
}

pub fn builtin_value(name: &str) -> Option<Value> {
    if let Some(kind) = exception_kind(name) {
        return Some(Value::ExcType(kind));
    }
    Some(Value::Type(match name {
        "str" => TypeKind::Str,
        "int" => TypeKind::Int,
        "float" => TypeKind::Float,
        "bool" => TypeKind::Bool,
        "list" => TypeKind::List,
        "dict" => TypeKind::Dict,
        "set" => TypeKind::Set,
        "frozenset" => TypeKind::FrozenSet,
        "tuple" => TypeKind::Tuple,
        "bytes" => TypeKind::Bytes,
        "bytearray" => TypeKind::ByteArray,
        "range" => TypeKind::Range,
        "object" => TypeKind::Object,
        "Ellipsis" => return Some(Value::Ellipsis),
        "complex" => return Some(Value::Builtin(&"complex")),
        "frozendict" => return Some(Value::Builtin(&"builtins.frozendict")),
        _ => return builtin_function_name(name).map(Value::Builtin),
    }))
}

pub fn take_kw(kw: &mut Kw, name: &str) -> Option<Value> {
    let index = kw.iter().position(|(k, _)| &**k == name)?;
    Some(kw.remove(index).1)
}

pub fn no_kw(kw: &Kw, function: &str) -> R<()> {
    if let Some((name, _)) = kw.first() {
        return unsupported(format!("{function}() keyword argument '{name}'"));
    }
    Ok(())
}

pub fn arity(args: &[Value], min: usize, max: usize, function: &str) -> R<()> {
    if (min..=max).contains(&args.len()) { Ok(()) } else { Err(arity_error(args.len(), min, max, function)) }
}

fn arity_error(len: usize, min: usize, max: usize, function: &str) -> Ex {
    Interp::exc_inexact(ExcKind::TypeError, format!("{function}() takes from {min} to {max} arguments ({len} given)"))
}

pub fn positional<'a, const N: usize>(args: &'a [Value], max: usize, name: &str) -> R<(&'a [Value; N], &'a [Value])> {
    if args.len() <= max
        && let Some(parts) = args.split_first_chunk()
    {
        return Ok(parts);
    }
    Err(arity_error(args.len(), N, max, name))
}

pub fn owned_args<const N: usize>(args: Vec<Value>, name: &str) -> R<[Value; N]> {
    args.try_into().map_err(|args: Vec<Value>| arity_error(args.len(), N, N, name))
}

fn missing_argument(name: &str) -> Ex {
    Ex::Unsupported(format!("missing argument for {name}"))
}

fn integer_overflow() -> Ex {
    Ex::Unsupported("integer overflow".into())
}

pub fn py_int(value: impl TryInto<i64>) -> R<Value> {
    value.try_into().map(Value::Int).map_err(|_| integer_overflow())
}

pub fn expect_str<'a>(v: &'a Value, what: &str) -> R<&'a Text> {
    match v {
        Value::Str(s) => Ok(s),
        other => Err(Interp::exc_inexact(ExcKind::TypeError, format!("{what} must be str, not {}", other.type_name()))),
    }
}

pub fn expect_int(v: &Value, what: &str) -> R<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::BigInt(_) => unsupported(format!("{what} outside the machine integer range")),
        Value::Bool(b) => Ok(i64::from(*b)),
        other => Err(Interp::exc_inexact(
            ExcKind::TypeError,
            format!("{what} must be an integer, not {}", other.type_name()),
        )),
    }
}

/// The value of an argument that stands for a position or a size.
pub fn expect_index(value: &Value) -> R<i64> {
    super::interp::int_like(value).ok_or_else(|| Interp::not_an_integer(value))
}

pub fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

pub fn char_len(s: &str) -> usize {
    if s.is_ascii() { s.len() } else { s.chars().count() }
}

/// Convert a char index to a byte offset (clamped).
pub fn byte_offset(s: &str, chars: usize) -> usize {
    if s.is_ascii() {
        return chars.min(s.len());
    }
    s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}

pub fn char_index(s: &str, byte: usize) -> usize {
    if s.is_ascii() {
        byte
    } else {
        s.get(..byte).map_or_else(|| s.char_indices().take_while(|(i, _)| *i < byte).count(), char_len)
    }
}

pub fn ascii_of(repr: &str) -> String {
    let mut out = String::new();
    for c in repr.chars() {
        let code = u32::from(c);
        if code < 0x80 {
            out.push(c);
        } else if code < 0x100 {
            let _ = write!(out, "\\x{code:02x}");
        } else if code < 0x10000 {
            let _ = write!(out, "\\u{code:04x}");
        } else {
            let _ = write!(out, "\\U{code:08x}");
        }
    }
    out
}

// ------------------------------------------------------------------ builtin functions

macro_rules! builtin_functions {
    ($interp:ident, $name:ident, $args:ident, $kw:ident; $($($function:literal)|+ => $body:expr),+ $(,)?) => {
        fn builtin_function_name(name: &str) -> Option<&'static &'static str> {
            match name {
                $($($function => Some(&$function),)+)+
                _ => None,
            }
        }

        pub fn call_builtin($interp: &mut Interp, $name: &'static str, $args: Vec<Value>, $kw: Kw) -> R<Value> {
            let (mut $args, mut $kw) = ($args, $kw);
            if let Some(result) = super::numpy::builtin($interp, $name, &$args, &$kw) {
                return result;
            }
            if super::enums::mixed()
                && matches!($name, "abs" | "round" | "divmod" | "pow" | "ord" | "chr" | "hex" | "oct" | "bin" | "open" | "exit")
                && super::enums::unwrap_args(&mut $args, &mut $kw, false)
            {
                return super::enums::unwrapped(call_builtin($interp, $name, $args, $kw));
            }
            match $name {
                $($($function)|+ => $body,)+
                _ if $name.starts_with("BaseException.") || $name.starts_with("object.") => {
                    super::classes::call_base_method($interp, $name, $args, $kw)
                }
                _ if $name.contains('.') => super::modules::call_module_function($interp, $name, $args, $kw),
                _ => unsupported(format!("builtin {}", $name)),
            }
        }
    };
}

builtin_functions! {
    interp, name, args, kw;
    "NotImplemented" => Err(Interp::type_error("'NotImplementedType' object is not callable")),
    "super" | "staticmethod" | "classmethod" | "property" => descriptor(name, args, kw),
    "slice" => super::extension::Slice::called(args, &kw),
    "sentinel" => Ok(super::extension::wrap(super::extension::Bare)),
    "compile" | "eval" | "exec" | "globals" => super::execute::function(interp, name, args, kw),
    "getattr" | "hasattr" | "setattr" | "delattr" => attribute_builtin(interp, name, &args, &kw),
    "print" => print(interp, &args, kw),
    "__import__" => {
        no_kw(&kw, name)?;
        match args.as_slice() {
            // The static check vetted literal names; other names could be shadowed by local files.
            [Value::Str(module)] => super::modules::dynamic_import(interp, module),
            _ => unsupported("__import__ with a computed name or extra arguments"),
        }
    },
    "repr" | "ascii" | "format" | "len" | "type" | "callable" | "isinstance" | "issubclass" => {
        inspect_value(interp, name, &args, &kw)
    },
    "abs" | "round" | "divmod" | "pow" | "ord" | "chr" | "hex" | "oct" | "bin" => {
        numeric_builtin(interp, name, &args, kw)
    },
    "sum" => sum(interp, &args, kw),
    "min" | "max" => min_max(interp, name == "max", args, kw),
    "any" | "all" | "sorted" => aggregate(interp, name, &args, kw),
    "reversed" | "enumerate" | "zip" | "map" | "filter" | "iter" | "next" => {
        iterator_builtin(interp, name, args, kw)
    },
    "exit" | "quit" => {
        let code = args.into_iter().next().unwrap_or(Value::None);
        let mut obj = ExcObj::new(ExcKind::SystemExit, vec![code.clone()], true);
        obj.attrs.push(("code", code));
        Err(Ex::Py(Rc::new(obj)))
    },
    "open" => super::modules::open(interp, args, kw),
    "hash" | "id" => {
        no_kw(&kw, name)?;
        let ([value], _) = positional(&args, 1, name)?;
        if name == "hash" { super::identity::hash(interp, value) } else { super::identity::id(value) }.map(Value::Int)
    },
}

fn descriptor(name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let descriptor = match name {
        "super" => {
            no_kw(&kw, name)?;
            let Ok([Value::Class(class), receiver]) = <[Value; 2]>::try_from(args) else {
                return unsupported("super() with these arguments");
            };
            let valid = match &receiver {
                Value::Class(other) => other.is_subclass(&class),
                other => super::classes::isinstance_class(other, &class),
            };
            if !valid {
                return Err(Interp::type_error("super(type, obj): obj must be an instance or subtype of type"));
            }
            Obj::Super(class, receiver)
        }
        "staticmethod" | "classmethod" => {
            no_kw(&kw, name)?;
            let [function] = owned_args(args, name)?;
            if name == "staticmethod" { Obj::StaticMethod(function) } else { Obj::ClassMethod(function) }
        }
        "property" => {
            let mut args = args.into_iter();
            let get = args.next().or_else(|| take_kw(&mut kw, "fget")).unwrap_or(Value::None);
            let set = args.next().or_else(|| take_kw(&mut kw, "fset"));
            take_kw(&mut kw, "doc");
            if args.next().is_some() || take_kw(&mut kw, "fdel").is_some() {
                return unsupported("property deleter");
            }
            no_kw(&kw, "property")?;
            if matches!(get, Value::None) {
                return unsupported("property without a getter");
            }
            Obj::Property(get, set.filter(|value| !matches!(value, Value::None)))
        }
        _ => return unsupported(format!("builtin {name}")),
    };
    Ok(Value::Obj(Rc::new(descriptor)))
}

fn attribute_builtin(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    let attribute_name = |value: &Value| match value {
        Value::Str(attr) => Ok(attr.clone()),
        other => Err(Interp::type_error(format!("attribute name must be string, not '{}'", other.type_name()))),
    };
    if name == "setattr" {
        let ([target, attr, value], _) = positional(args, 3, name)?;
        set_attr(interp, target, &attribute_name(attr)?, value.clone())?;
        return Ok(Value::None);
    }
    if name == "delattr" {
        let ([target, attr], _) = positional(args, 2, name)?;
        super::classes::delete_attr(target, &attribute_name(attr)?)?;
        return Ok(Value::None);
    }
    let getattr = name == "getattr";
    let (target, attr, default) = match args {
        [target, attr] => (target, attr, None),
        [target, attr, default] if getattr => (target, attr, Some(default)),
        _ => {
            let expected = if getattr { "2 or 3" } else { "2" };
            return Err(Interp::exc_inexact(
                ExcKind::TypeError,
                format!("{name} expected {expected} arguments, got {}", args.len()),
            ));
        }
    };
    let attr = attribute_name(attr)?;
    match super::methods::has(target, &attr) {
        Some(known) if !getattr => return Ok(Value::Bool(known)),
        Some(false) if let Some(default) = default => return Ok(default.clone()),
        _ => {}
    }
    let found = if &*attr == "__name__" {
        name_of(interp, target)
    } else if !matches!(target, Value::Tuple(items) if items.class().is_some())
        && !matches!(
            target,
            Value::Instance(_) | Value::Class(_) | Value::Exc(_) | Value::Module(_) | Value::Obj(_) | Value::Func(_)
        )
        || attr.starts_with("__")
    {
        unsupported(format!("{name}() on {}", target.type_name()))
    } else {
        interp.get_attr(target, &attr)
    };
    match found {
        Ok(value) => Ok(if getattr { value } else { Value::Bool(true) }),
        Err(Ex::Py(error)) if error.kind == ExcKind::AttributeError && error.class.is_none() => {
            if getattr {
                default.cloned().ok_or(Ex::Py(error))
            } else {
                Ok(Value::Bool(false))
            }
        }
        Err(error) => Err(error),
    }
}

/// `target.__name__` for `getattr` and `hasattr`, which libraries use to tell functions from
/// other values.
fn name_of(interp: &mut Interp, target: &Value) -> R<Value> {
    let nameless = match target {
        Value::Instance(inst) => {
            inst.dict.borrow().get("__name__").is_none()
                && inst.class.lookup("__name__").is_none()
                && inst.class.lookup("__getattr__").is_none()
        }
        Value::Obj(object) => {
            matches!(&**object, Obj::Path(_) | Obj::Namespace(_) | Obj::Pattern(_) | Obj::Partial(..) | Obj::Stream(_))
        }
        _ => false,
    };
    if nameless {
        return Err(nameless_error(target));
    }
    match target {
        Value::Func(_) | Value::Class(_) | Value::Type(_) | Value::ExcType(_) | Value::Builtin(_) => {
            interp.get_attr(target, "__name__")
        }
        Value::None
        | Value::Bool(_)
        | Value::Int(_)
        | Value::BigInt(_)
        | Value::Float(_)
        | Value::Str(_)
        | Value::Bytes(_)
        | Value::List(_)
        | Value::Tuple(_)
        | Value::Dict(_)
        | Value::Set(_)
        | Value::FrozenSet(_) => Err(nameless_error(target)),
        _ => unsupported(format!("__name__ of {}", target.type_name())),
    }
}

fn print(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let sep = take_kw(&mut kw, "sep");
    let end = take_kw(&mut kw, "end");
    let file = take_kw(&mut kw, "file");
    let flush = take_kw(&mut kw, "flush");
    no_kw(&kw, "print")?;
    let option = |value, default: &str, name| match value {
        None | Some(Value::None) => Ok(Text::from(default)),
        Some(Value::Str(s)) => Ok(s),
        Some(other) => Err(Interp::type_error(format!("{name} must be None or a string, not {}", other.type_name()))),
    };
    let sep = option(sep, " ", "sep")?;
    let end = option(end, "\n", "end")?;
    let mut text = String::new();
    let mut ends = smallvec::SmallVec::<[usize; 8]>::new();
    for (index, arg) in args.iter().enumerate() {
        if index != 0 {
            text.push_str(&sep);
            ends.push(text.len());
        }
        text.push_str(&interp.str_value(arg)?);
        ends.push(text.len());
    }
    text.push_str(&end);
    if interp.out.fits(text.len()) {
        write_to(interp, file.as_ref(), &text)?;
    } else {
        // Each part is a write of its own, and where one ends can be where a buffer does.
        let mut rest = text.as_str();
        let mut start = 0usize;
        for end in ends {
            let Some((part, tail)) = rest.split_at_checked(end.saturating_sub(start)) else { break };
            write_to(interp, file.as_ref(), part)?;
            (rest, start) = (tail, end);
        }
        write_to(interp, file.as_ref(), rest)?;
    }
    if flush.is_some_and(|value| value.truthy()) {
        let file = file.filter(|file| !matches!(file, Value::None)).unwrap_or_else(|| interp.sys_stream(1));
        match &file {
            Value::Obj(obj) if let Obj::Stream(fd) = &**obj => interp.flush(*fd)?,
            _ => drop(call_method(interp, file, "flush", Vec::new(), Vec::new())?),
        }
    }
    Ok(Value::None)
}

fn inspect_value(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    match name {
        "len" => no_kw(kw, name)?,
        "isinstance" | "issubclass" => {
            let ([value, class], _) = positional(args, 2, name)?;
            let result = if name == "isinstance" { isinstance(interp, value, class) } else { issubclass(value, class) };
            return result.map(Value::Bool);
        }
        _ => {}
    }
    let ([value], tail) = positional(args, if name == "format" { 2 } else { 1 }, name)?;
    match name {
        "len" => py_int(length(interp, value)?),
        "repr" => interp.repr(value).map(Value::string),
        "ascii" => Ok(Value::string(ascii_of(&interp.repr(value)?))),
        "format" => match tail.first() {
            None => super::format::format_value(interp, value, "").map(Value::string),
            Some(Value::Str(spec)) => match value {
                Value::Float(x) if !spec.is_empty() => super::format::float_value(*x, spec),
                _ => super::format::format_value(interp, value, spec).map(Value::string),
            },
            Some(Value::None) => Err(Interp::type_error("format() argument 2 must be str, not None")),
            Some(spec) => Err(Interp::type_error(format!("format() argument 2 must be str, not {}", spec.type_name()))),
        },
        "callable" => Ok(Value::Bool(callable(value))),
        "type" => type_of(value),
        _ => unsupported(format!("builtin {name}")),
    }
}

pub fn callable(value: &Value) -> bool {
    match value {
        Value::Builtin(name) => **name != "NotImplemented",
        Value::Func(_) | Value::Method(_) | Value::Type(_) | Value::ExcType(_) | Value::Class(_) | Value::Bound(_) => {
            true
        }
        Value::Instance(_) => super::classes::has_special(value, "__call__"),
        Value::Obj(obj) if let Obj::Context(manager) = &**obj => manager.function().is_some() || manager.is_decorator(),
        Value::Obj(obj) => matches!(
            &**obj,
            Obj::Partial(..)
                | Obj::ItemGetter(_)
                | Obj::AttrGetter(_)
                | Obj::Cached(..)
                | Obj::StaticMethod(_)
                | Obj::ClassMethod(_)
        ),
        _ => false,
    }
}

fn numeric_builtin(interp: &mut Interp, name: &str, args: &[Value], kw: Kw) -> R<Value> {
    match name {
        "round" => return round(interp, args, kw),
        "pow" => {
            no_kw(&kw, name)?;
            let ([base, exponent], tail) = positional(args, 3, name)?;
            return tail.first().map_or_else(
                || interp.binop(BinOp::Pow, base.clone(), exponent.clone()),
                |modulus| modular_pow(base, exponent, modulus),
            );
        }
        "divmod" => {
            let ([left, right], _) = positional(args, 2, name)?;
            let number =
                |value: &Value| matches!(value, Value::Int(_) | Value::Bool(_) | Value::Float(_) | Value::BigInt(_));
            if !number(left) || !number(right) {
                if matches!(left, Value::Instance(_)) || matches!(right, Value::Instance(_)) {
                    return super::classes::division(interp, left, right);
                }
                return Err(Interp::type_error(format!(
                    "unsupported operand type(s) for divmod(): '{}' and '{}'",
                    left.type_name(),
                    right.type_name()
                )));
            }
            let quotient = interp.binop(BinOp::FloorDiv, left.clone(), right.clone())?;
            let remainder = interp.binop(BinOp::Mod, left.clone(), right.clone())?;
            return Ok(Value::tuple(vec![quotient, remainder]));
        }
        _ => {}
    }
    let ([value], _) = positional(args, 1, name)?;
    match name {
        "abs" => match value {
            Value::Int(n) => {
                n.checked_abs().map_or_else(|| super::bigint::promote(BinOp::Sub, 0, *n), |v| Ok(Value::Int(v)))
            }
            Value::BigInt(n) => super::bigint::narrow(num_traits::Signed::abs(&**n)),
            Value::Bool(b) => Ok(Value::Int(i64::from(*b))),
            Value::Float(n) => Ok(Value::new_float(n.abs())),
            other => {
                if let Some(result) = super::classes::call_special(interp, other, "__abs__", [])? {
                    return Ok(result);
                }
                super::datetime::unary('|', other).unwrap_or_else(|| {
                    Err(Interp::type_error(format!("bad operand type for abs(): '{}'", other.type_name())))
                })
            }
        },
        "ord" => match value {
            Value::Str(s) => {
                let mut chars = s.chars();
                if let (Some(c), None) = (chars.next(), chars.next()) {
                    return Ok(Value::Int(i64::from(u32::from(c))));
                }
                Err(Interp::type_error(format!(
                    "ord() expected a character, but string of length {} found",
                    char_len(s)
                )))
            }
            _ if let Some(bytes) = super::bytearray::bytes_of(value) => match bytes.as_ref() {
                [byte] => Ok(Value::Int(i64::from(*byte))),
                _ => Err(Interp::type_error(format!(
                    "ord() expected a character, but string of length {} found",
                    bytes.len()
                ))),
            },
            other => {
                Err(Interp::type_error(format!("ord() expected string of length 1, but {} found", other.type_name())))
            }
        },
        "chr" => {
            let code = expect_int(value, "chr() argument")?;
            match u32::try_from(code).ok().and_then(char::from_u32) {
                Some(c) => Ok(Value::string(c.to_string())),
                None if (0xD800..0xE000).contains(&code) => unsupported("surrogate code points"),
                None => Err(Interp::exc(ExcKind::ValueError, "chr() arg not in range(0x110000)")),
            }
        }
        "hex" | "oct" | "bin" => {
            if let Value::BigInt(n) = value {
                let sign = if num_traits::Signed::is_negative(&**n) { "-" } else { "" };
                let magnitude = n.magnitude();
                return Ok(Value::string(match name {
                    "hex" => format!("{sign}0x{magnitude:x}"),
                    "oct" => format!("{sign}0o{magnitude:o}"),
                    _ => format!("{sign}0b{magnitude:b}"),
                }));
            }
            let value = expect_int(value, name)?;
            let sign = if value < 0 { "-" } else { "" };
            let magnitude = value.unsigned_abs();
            Ok(Value::string(match name {
                "hex" => format!("{sign}0x{magnitude:x}"),
                "oct" => format!("{sign}0o{magnitude:o}"),
                _ => format!("{sign}0b{magnitude:b}"),
            }))
        }
        _ => unsupported(format!("builtin {name}")),
    }
}

fn modular_pow(base: &Value, exponent: &Value, modulus: &Value) -> R<Value> {
    if let (Value::Int(base), Value::Int(exponent @ 0..), Value::Int(modulus)) = (base, exponent, modulus)
        && *modulus != 0
    {
        // Reduced i64 magnitudes have enough headroom for their products in i128.
        let modulus = i128::from(*modulus);
        let reduce = |n: i128| n.checked_rem_euclid(modulus).ok_or_else(integer_overflow);
        let (mut result, mut base, mut exponent) = (reduce(1)?, reduce(i128::from(*base))?, *exponent);
        while exponent > 0 {
            if exponent & 1 == 1 {
                result = reduce(result.wrapping_mul(base))?;
            }
            base = reduce(base.wrapping_mul(base))?;
            exponent = exponent.wrapping_shr(1);
        }
        return py_int(if modulus < 0 && result > 0 { result.wrapping_add(modulus) } else { result });
    }
    for (value, what) in [(base, "base"), (exponent, "exp"), (modulus, "mod")] {
        if !matches!(value, Value::BigInt(_)) {
            expect_int(value, what)?;
        }
    }
    super::bigint::modular_pow(base, exponent, modulus)
}

fn aggregate(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    if name == "sorted" {
        let key = take_kw(&mut kw, "key");
        let reverse = take_kw(&mut kw, "reverse").is_some_and(|v| v.truthy());
        no_kw(&kw, name)?;
        let ([source], _) = positional(args, 1, name)?;
        let items = interp.collect_unordered(source)?;
        let from_set = matches!(source, Value::Set(_) | Value::FrozenSet(_));
        return super::sort::sort_values(interp, items, key, reverse, from_set).map(Value::list);
    }
    no_kw(&kw, name)?;
    let ([source], _) = positional(args, 1, name)?;
    let want = name == "any";
    if let Value::Range(range) = source {
        let (start, end, step) = **range;
        return Ok(Value::Bool(if want {
            range_nonempty(if start == 0 { step } else { start }, end, step)
        } else {
            !range_contains(start, end, step, 0)
        }));
    }
    let whole = interp.each(source, |interp, value| Ok(interp.truthy(&value)? != want))?;
    Ok(Value::Bool(whole != want))
}

/// `reversed` of an object whose class says what that is, or that there is no such thing.
fn reversed_by_class(interp: &mut Interp, source: &Value) -> R<Value> {
    if super::classes::user_class(source).is_some_and(|class| matches!(class.lookup("__reversed__"), Some(Value::None)))
    {
        return Err(Interp::type_error(format!("'{}' object is not reversible", source.type_name())));
    }
    let result = super::classes::call_special(interp, source, "__reversed__", [])?;
    result.map_or_else(|| unsupported("reversed() of this object"), Ok)
}

fn iterator_builtin(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let iterator = match name {
        "reversed" => {
            let ([source], _) = positional(&args, 1, name)?;
            match source {
                _ if super::classes::has_special(source, "__reversed__") => return reversed_by_class(interp, source),
                Value::List(list) => Iter::Reversed(list.clone(), list.borrow().len()),
                Value::Dict(dict) => Iter::Backwards(Backwards::dict(dict, ViewKind::Keys)),
                Value::Tuple(items) => Iter::Backwards(Backwards::Tuple(items.clone(), items.len())),
                Value::Str(text) => Iter::Backwards(Backwards::Str(text.clone(), text.len())),
                Value::Bytes(bytes) => Iter::Backwards(Backwards::Bytes(bytes.clone(), bytes.len())),
                Value::Range(range) => super::cursors::range_backwards(**range)?,
                Value::Class(class) if let Some(info) = super::enums::of(class) => {
                    let mut members = info.listed();
                    members.reverse();
                    return Ok(super::enums::iter(members));
                }
                Value::Obj(object) if let Obj::DictView(kind, dict) = &**object => {
                    Iter::Backwards(Backwards::dict(dict, *kind))
                }
                Value::Instance(_) if super::classes::has_special(source, "__getitem__") => {
                    return unsupported("reversed() of an instance");
                }
                other => super::deque::iter(other, true)
                    .or_else(|| super::bytearray::iter(other, true))
                    .ok_or_else(|| Interp::type_error(format!("'{}' object is not reversible", other.type_name())))?,
            }
        }
        "enumerate" => {
            let start = take_kw(&mut kw, "start");
            no_kw(&kw, name)?;
            let ([source], tail) = positional(&args, 2, name)?;
            let start = tail.first().or(start.as_ref()).map_or(Ok(0), |v| expect_int(v, "start"))?;
            Iter::Enumerate(interp.iter_value(source)?, start)
        }
        "zip" => {
            let strict = take_kw(&mut kw, "strict").is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            let iters = args.iter().map(|value| interp.iter_value(value)).collect::<R<Vec<_>>>()?;
            let sources = super::interp::Sources::of(&iters, strict);
            Iter::Zip(iters, sources)
        }
        "map" => {
            no_kw(&kw, name)?;
            if args.len() < 2 {
                return Err(Interp::exc(ExcKind::TypeError, "map() must have at least two arguments."));
            }
            let mut args = args.into_iter();
            let function = args.next().ok_or_else(|| missing_argument(name))?;
            Iter::Map(function, args.map(|value| interp.iter_value(&value)).collect::<R<_>>()?)
        }
        "filter" => {
            no_kw(&kw, name)?;
            let [function, source] = owned_args(args, name)?;
            Iter::Filter(function, interp.iter_value(&source)?)
        }
        "iter" => {
            let ([source], _) = positional(&args, 1, name)?;
            return interp.iter_value(source);
        }
        "next" => {
            let ([source], tail) = positional(&args, 2, name)?;
            return next_value(interp, source, tail.first());
        }
        _ => return unsupported(format!("builtin {name}")),
    };
    Ok(Interp::make_iter(iterator))
}

fn next_value(interp: &mut Interp, source: &Value, default: Option<&Value>) -> R<Value> {
    if matches!(source, Value::Instance(_)) && super::classes::has_special(source, "__next__") {
        return match super::classes::call_special(interp, source, "__next__", Vec::new()) {
            Ok(value) => value.ok_or_else(|| missing_argument("__next__")),
            Err(Ex::Py(error)) if error.kind == ExcKind::StopIteration => default.cloned().ok_or(Ex::Py(error)),
            Err(error) => Err(error),
        };
    }
    advance(interp, source, default)
}

/// The next item, or else the `StopIteration` with what a generator returned.
fn advance(interp: &mut Interp, source: &Value, default: Option<&Value>) -> R<Value> {
    interp.returned = Value::None;
    interp.next(source)?.or_else(|| default.cloned()).ok_or_else(|| interp.stop_iteration())
}

pub fn write_to(interp: &mut Interp, file: Option<&Value>, text: &str) -> R<()> {
    match file {
        None | Some(Value::None) if let Some(target) = interp.streams.0.clone() => {
            write_to(interp, Some(&target), text)
        }
        None | Some(Value::None) => interp.write_stdout(text),
        Some(Value::Obj(obj)) => match &**obj {
            Obj::Stream(1) => interp.write_stdout(text),
            Obj::Stream(2) => {
                interp.write_stderr(text);
                Ok(())
            }
            Obj::File(_) => super::modules::file_write(obj, &Value::str(text)).map(|_| ()),
            _ => unsupported("print to this file object"),
        },
        Some(_) => unsupported("print to this file object"),
    }
}

/// How many items a builtin container has.
#[inline]
pub fn items_in(value: &Value) -> Option<usize> {
    Some(match value {
        Value::Str(text) => super::strindex::shape(text).1,
        Value::List(items) => items.borrow().len(),
        Value::Tuple(items) => items.len(),
        Value::Dict(dict) => dict.borrow().map.len(),
        Value::Set(set) => set.borrow().len(),
        Value::Obj(_) => super::deque::deque(value)?.borrow().items.len(),
        _ => return None,
    })
}

pub fn length(interp: &mut Interp, v: &Value) -> R<usize> {
    if let Value::Instance(_) = v {
        return match super::classes::call_special(interp, v, "__len__", Vec::new())? {
            Some(Value::Int(n)) if n >= 0 => usize::try_from(n).map_err(|_| integer_overflow()),
            Some(Value::Int(_)) => Err(Interp::exc(ExcKind::ValueError, "__len__() should return >= 0")),
            Some(Value::Bool(b)) => Ok(usize::from(b)),
            Some(other) => Err(Interp::not_an_integer(&other)),
            None if let Some(len) = super::enums::flag_len(v) => Ok(len),
            None if let Some(plain) = super::enums::plain(v) => length(interp, &plain),
            None => Err(Interp::type_error(format!("object of type '{}' has no len()", v.type_name()))),
        };
    }
    if let Value::Class(class) = v
        && let Some(info) = super::enums::of(class)
    {
        return Ok(info.listed().len());
    }
    Ok(match v {
        Value::Str(s) => super::strindex::shape(s).1,
        Value::Bytes(b) => b.len(),
        Value::List(l) => l.borrow().len(),
        Value::Tuple(t) => t.len(),
        Value::Dict(d) => d.borrow().map.len(),
        Value::Set(s) => s.borrow().len(),
        Value::FrozenSet(s) => s.len(),
        Value::Iter(state) if matches!(*state.borrow(), Iter::Gen(_) | Iter::Function(_) | Iter::GenDone) => {
            return Err(Interp::type_error("object of type 'generator' has no len()"));
        }
        Value::Range(r) => usize::try_from(range_len(r.0, r.1, r.2))
            .ok()
            .filter(|len| *len <= isize::MAX.unsigned_abs())
            .ok_or_else(|| Interp::exc(ExcKind::OverflowError, "Python int too large to convert to C ssize_t"))?,
        Value::Obj(o) => match &**o {
            Obj::DictView(_, d) => d.borrow().map.len(),
            Obj::Deque(deque) => deque.borrow().items.len(),
            Obj::ByteArray(bytes) => bytes.borrow().len(),
            Obj::Parents(items) => length(interp, items)?,
            Obj::Extension(object) => object.len()?,
            _ => return unsupported(format!("len() of {}", o.type_name())),
        },
        other => {
            return Err(Interp::type_error(format!("object of type '{}' has no len()", other.type_name())));
        }
    })
}

fn float_to_int(value: f64) -> R<Value> {
    if value.is_nan() {
        Err(Interp::exc(ExcKind::ValueError, "cannot convert float NaN to integer"))
    } else if value.is_infinite() {
        Err(Interp::exc(ExcKind::OverflowError, "cannot convert float infinity to integer"))
    } else if let Some(n) = value.to_i64() {
        Ok(Value::Int(n))
    } else {
        super::bigint::from_float(value)
    }
}

fn round(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let ndigits = take_kw(&mut kw, "ndigits");
    no_kw(&kw, "round")?;
    let ([value], tail) = positional(args, 2, "round")?;
    let digits = tail.first().or(ndigits.as_ref()).filter(|v| !matches!(v, Value::None));
    match value {
        Value::BigInt(_) => {
            if digits.map_or(Ok(0), |n| expect_int(n, "ndigits"))? < 0 {
                return unsupported("rounding a large integer to negative digits");
            }
            Ok(value.clone())
        }
        Value::Int(_) | Value::Bool(_) => {
            let value = as_int(value);
            let digits = digits.map_or(Ok(0), |n| expect_int(n, "ndigits"))?;
            if digits >= 0 {
                return Ok(Value::Int(value));
            }
            if digits < -18 {
                return Ok(Value::Int(0));
            }
            let exponent = u32::try_from(digits.unsigned_abs()).map_err(|_| integer_overflow())?;
            let scale = 10i64.checked_pow(exponent).ok_or_else(integer_overflow)?;
            let (quotient, remainder) = floor_divmod(value, scale).ok_or_else(integer_overflow)?;
            let half = scale.wrapping_div(2);
            let increase = remainder > half || (remainder == half && quotient & 1 != 0);
            let rounded = quotient.wrapping_add(i64::from(increase));
            rounded.checked_mul(scale).map(Value::Int).ok_or_else(integer_overflow)
        }
        Value::Float(value) => {
            let Some(digits) = digits else {
                return float_to_int(value.round_ties_even());
            };
            let digits = expect_int(digits, "ndigits")?;
            if !value.is_finite() {
                return Ok(Value::new_float(*value));
            }
            let Ok(digits @ 0..=300) = usize::try_from(digits) else {
                return unsupported("round() with extreme ndigits");
            };
            Ok(Value::Float(super::format::round_float(*value, digits)))
        }
        other => super::classes::call_special(interp, other, "__round__", digits.cloned())?
            .ok_or_else(|| Interp::type_error(format!("type {} doesn't define __round__ method", other.type_name()))),
    }
}

/// Runs an expression that gives an `Option` on an iterator over the borrowed values of a
/// container. It must not run Python code, which could change the container.
macro_rules! over_values {
    ($source:expr, $items:ident => $result:expr) => {
        match $source {
            Value::List(list) => {
                let list = list.borrow();
                let $items = list.iter();
                $result
            }
            Value::Tuple(tuple) => {
                let $items = tuple.iter();
                $result
            }
            Value::Obj(object) => match &**object {
                Obj::DictView(ViewKind::Values, dict) => {
                    let dict = dict.borrow();
                    let $items = dict.map.values();
                    $result
                }
                Obj::DictView(ViewKind::Keys, dict) => {
                    let dict = dict.borrow();
                    let $items = dict.map.keys().map(|key| &key.0);
                    $result
                }
                Obj::Deque(deque) => {
                    let deque = deque.borrow();
                    let $items = deque.items.iter();
                    $result
                }
                _ => None,
            },
            Value::Dict(dict) => {
                let dict = dict.borrow();
                let $items = dict.map.keys().map(|key| &key.0);
                $result
            }
            _ => None,
        }
    };
}

fn sum(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let initial = take_kw(&mut kw, "start");
    no_kw(&kw, "sum")?;
    let ([source], tail) = positional(args, 2, "sum")?;
    if initial.is_some() && !tail.is_empty() {
        return Err(Interp::type_error("sum() takes at most 2 arguments (3 given)"));
    }
    let result = tail.first().cloned().or(initial).unwrap_or(Value::Int(0));
    if super::bytearray::of(&result).is_some() {
        return unsupported("sum() of bytearrays");
    }
    if matches!(result, Value::Str(_) | Value::Bytes(_)) {
        // Constructing the iterator precedes the type check and may itself raise.
        interp.cursor(source.clone())?;
        if matches!(result, Value::Bytes(_)) {
            return Err(Interp::type_error("sum() can't sum bytes [use b''.join(seq) instead]"));
        }
        return Err(Interp::type_error("sum() can't sum strings [use ''.join(seq) instead]"));
    }
    if let (Value::Range(range), Value::Int(initial)) = (source, &result) {
        let (start, end, step) = **range;
        let count = range_len(start, end, step);
        if count == 0 {
            return Ok(result);
        }
        let last = range_value(start, step, count.saturating_sub(1));
        let endpoints = i128::from(start).wrapping_add(last);
        let (count, endpoints) =
            if count & 1 == 0 { (count.wrapping_div(2), endpoints) } else { (count, endpoints.wrapping_div(2)) };
        let total = count.checked_mul(endpoints).and_then(|sum| sum.checked_add(i128::from(*initial)));
        return py_int(total.ok_or_else(integer_overflow)?);
    }
    if let Some(total) = Interp::with_generator(source, |items| sum_at_once(interp, items, &result)) {
        return total;
    }
    if let (Some(bytes), Value::Int(initial)) = (super::bytearray::bytes_of(source), &result) {
        let total = bytes.iter().map(|&byte| i64::from(byte)).sum::<i64>();
        return super::bigint::promote(BinOp::Add, total, *initial);
    }
    if let Some(total) = over_values!(source, items => plain_sum(items, &result)) {
        return Ok(total);
    }
    if matches!(source, Value::Set(_) | Value::FrozenSet(_)) {
        let mut sum = Sum::new(result);
        for item in interp.collect_unordered(source)? {
            if matches!((&sum, &item), (Sum::Float(_), _) | (_, Value::Float(_))) {
                return unsupported("float sum over a set");
            }
            sum.add(interp, item)?;
        }
        return sum.finish();
    }
    let mut sum = Sum::new(result);
    interp.each(source, |interp, item| sum.add(interp, item).map(|()| true))?;
    sum.finish()
}

/// The sum of a generator's items, for those that need not run to find it.
fn sum_at_once(interp: &mut Interp, items: &GenState, start: &Value) -> Option<R<Value>> {
    if let Value::Int(initial) = start
        && let Some(total) =
            Interp::sum_range_projection(items, *initial).or_else(|| interp.sum_string_matches(items, *initial))
    {
        return Some(total);
    }
    if !matches!(start, Value::Int(_) | Value::Float(_) | Value::Bool(_)) {
        return None;
    }
    let reduce = |rows: &mut dyn Iterator<Item = R<Value>>| {
        let mut sum = Sum::new(start.clone());
        for item in rows {
            sum.add(interp, item?)?;
        }
        sum.finish()
    };
    Interp::sum_row_fields(items, reduce).map(Ok)
}

/// Calls a builtin whose only argument is a generator expression written in the call.
pub fn reduce(interp: &mut Interp, builtin: Reducer, items: GenState) -> R<Value> {
    if matches!(builtin, Reducer::Sum)
        && let Some(total) = sum_at_once(interp, &items, &Value::Int(0))
    {
        return total;
    }
    let items = Interp::make_iter(Iter::Gen(Box::new(items)));
    match builtin {
        Reducer::Sum => {
            let mut sum = Sum::Int(0);
            interp.each(&items, |interp, item| sum.add(interp, item).map(|()| true))?;
            sum.finish()
        }
        Reducer::Min | Reducer::Max => {
            let (name, op) = if matches!(builtin, Reducer::Max) { ("max", CmpOp::Gt) } else { ("min", CmpOp::Lt) };
            let mut best = None;
            interp.each(&items, |interp, item| {
                if best.as_ref().map_or(Ok(true), |best| interp.compare(op, &item, best))? {
                    best = Some(item);
                }
                Ok(true)
            })?;
            best.ok_or_else(|| Interp::exc(ExcKind::ValueError, format!("{name}() iterable argument is empty")))
        }
        _ => {
            let want = matches!(builtin, Reducer::Any);
            let whole = interp.each(&items, |interp, value| Ok(interp.truthy(&value)? != want))?;
            Ok(Value::Bool(whole != want))
        }
    }
}

/// A guard failure leaves the original sequence untouched for the normal, possibly mutating
/// iterator.
fn plain_sum<'a>(mut items: impl Iterator<Item = &'a Value>, start: &Value) -> Option<Value> {
    let first = match *start {
        Value::Int(mut total) => loop {
            match items.next() {
                Some(Value::Int(n)) => total = total.checked_add(*n)?,
                Some(Value::Bool(b)) => total = total.checked_add(i64::from(*b))?,
                Some(Value::Float(x)) => {
                    let prefix: f64 = total.as_();
                    break prefix + x;
                }
                Some(_) => return None,
                None => return Some(Value::Int(total)),
            }
        },
        Value::Float(x) => x,
        _ => return None,
    };
    let mut sum = FloatSum::new(first);
    for item in items {
        match item {
            Value::Float(x) => sum.add(*x),
            Value::Int(n) => sum.add(n.as_()),
            _ => return None,
        }
    }
    Some(Value::new_float(sum.finish()))
}

struct FloatSum {
    total: f64,
    compensation: f64,
}

impl FloatSum {
    const fn new(total: f64) -> Self {
        Self { total, compensation: 0.0 }
    }

    fn add(&mut self, next: f64) {
        let total = self.total;
        let sum = total + next;
        self.compensation += if total.abs() >= next.abs() { (total - sum) + next } else { (next - sum) + total };
        self.total = sum;
    }

    fn finish(&self) -> f64 {
        if self.compensation.is_finite() && !matches!(self.compensation.classify(), std::num::FpCategory::Zero) {
            self.total + self.compensation
        } else {
            self.total
        }
    }
}

/// What `sum` has added up so far.
enum Sum {
    Int(i64),
    Float(FloatSum),
    /// Up to `CPython` 3.15.2 a bool is added to a float like any int. Later releases finish the
    /// compensation there and add plainly from then on, which is the second number.
    AfterBool(FloatSum, f64),
    Other(Value),
}

impl Sum {
    fn new(start: Value) -> Self {
        match start {
            Value::Int(total) => Self::Int(total),
            Value::Float(total) => Self::Float(FloatSum::new(total)),
            other => Self::Other(other),
        }
    }

    fn add(&mut self, interp: &mut Interp, item: Value) -> R<()> {
        let number = matches!(item, Value::Float(_) | Value::Int(_) | Value::BigInt(_) | Value::Bool(_));
        match (&mut *self, &item) {
            (Self::Int(total), Value::Int(_) | Value::Bool(_)) => {
                let item = as_int(&item);
                match total.checked_add(item) {
                    Some(sum) => *total = sum,
                    None => *self = Self::new(super::bigint::promote(BinOp::Add, *total, item)?),
                }
                return Ok(());
            }
            (Self::Float(sum), Value::Float(item)) => {
                sum.add(*item);
                return Ok(());
            }
            (Self::Float(sum), Value::Bool(item)) => {
                let item = f64::from(*item);
                let plain = sum.finish() + item;
                sum.add(item);
                *self = Self::AfterBool(std::mem::replace(sum, FloatSum::new(0.0)), plain);
                return Ok(());
            }
            (Self::Float(sum), _) if number => {
                sum.add(as_float(&item)?);
                return Ok(());
            }
            (Self::AfterBool(sum, plain), _) if number => {
                let item = as_float(&item)?;
                *plain += item;
                sum.add(item);
                return Ok(());
            }
            _ => {}
        }
        // Only what starts out as integers may go on as floats.
        let ints = matches!(self, Self::Int(_));
        let total = std::mem::replace(self, Self::Int(0)).finish()?;
        let total = interp.binop(BinOp::Add, total, item)?;
        *self = if ints { Self::new(total) } else { Self::Other(total) };
        Ok(())
    }

    fn finish(self) -> R<Value> {
        Ok(match self {
            Self::Int(total) => Value::Int(total),
            Self::Float(sum) => Value::new_float(sum.finish()),
            Self::AfterBool(sum, plain) if plain.to_bits() != sum.finish().to_bits() && !plain.is_nan() => {
                return unsupported("a float sum that CPython releases round differently");
            }
            Self::AfterBool(_, plain) => Value::new_float(plain),
            Self::Other(total) => total,
        })
    }
}

/// Compare only like scalar types while borrowing the input.
/// A strict improvement keeps the first tie and never replaces a leading NaN.
fn plain_extremum<'a>(mut items: impl Iterator<Item = &'a Value>, is_max: bool) -> Option<Value> {
    let mut best = items.next()?;
    let better = if is_max { Ordering::Greater } else { Ordering::Less };
    for item in items {
        let order = match (item, best) {
            (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
            (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
            (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
            _ => return None,
        };
        if order == Some(better) {
            best = item;
        }
    }
    Some(best.clone())
}

fn min_max(interp: &mut Interp, is_max: bool, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let name = if is_max { "max" } else { "min" };
    let key = take_kw(&mut kw, "key");
    let default = take_kw(&mut kw, "default");
    no_kw(&kw, name)?;
    let empty = || Interp::exc(ExcKind::ValueError, format!("{name}() iterable argument is empty"));
    let plain = key.as_ref().is_none_or(|key| matches!(key, Value::None));
    if let [Value::Range(range)] = args.as_slice()
        && plain
    {
        let (start, end, step) = **range;
        if !range_nonempty(start, end, step) {
            return default.ok_or_else(empty);
        }
        if is_max == (step > 0) {
            return py_int(range_value(start, step, range_len(start, end, step).saturating_sub(1)));
        }
        return Ok(Value::Int(start));
    }
    if let [source] = args.as_slice()
        && plain
        && let Some(best) = over_values!(source, items => plain_extremum(items, is_max))
    {
        return Ok(best);
    }
    let op = if is_max { CmpOp::Gt } else { CmpOp::Lt };
    let mut best: Option<(Value, Value)> = None;
    let mut visit = |interp: &mut Interp, item: Value| {
        let item_key = sort_key(interp, key.as_ref().filter(|v| !matches!(v, Value::None)), &item)?;
        match &best {
            Some((best_key, _)) if !interp.compare(op, &item_key, best_key)? => {}
            _ => best = Some((item_key, item)),
        }
        Ok(())
    };
    match args.as_slice() {
        [] => return Err(Interp::type_error(format!("{name} expected at least 1 argument, got 0"))),
        [source @ (Value::Set(_) | Value::FrozenSet(_))] => {
            let items =
                if key.is_some() { interp.collect_values(source)? } else { interp.collect_unordered(source)? };
            // A leading NaN stays the winner while a later one loses. For a set the
            // first item can depend on an address-based hash in CPython.
            if items.len() > 1 && items.iter().any(has_nan) {
                return unsupported("min/max of a set containing NaN");
            }
            for item in items {
                visit(interp, item)?;
            }
        }
        [source] => {
            interp.each(source, |interp, item| visit(interp, item).map(|()| true))?;
        }
        _ if default.is_some() => {
            return Err(Interp::type_error(format!(
                "Cannot specify a default for {name}() with multiple positional arguments"
            )));
        }
        _ => {
            for item in args {
                visit(interp, item)?;
            }
        }
    }
    best.map(|(_, item)| item).or(default).ok_or_else(empty)
}

pub(super) fn sort_key(interp: &mut Interp, key: Option<&Value>, item: &Value) -> R<Value> {
    key.map_or_else(|| Ok(item.clone()), |function| interp.call_one(function.clone(), item.clone()))
}

pub(super) fn has_nan(v: &Value) -> bool {
    match v {
        Value::Float(f) => f.is_nan(),
        Value::Tuple(t) => t.iter().any(has_nan),
        Value::List(l) => l.borrow().iter().any(has_nan),
        _ => false,
    }
}

pub fn isinstance(_interp: &mut Interp, v: &Value, t: &Value) -> R<bool> {
    instance_of(v, t)
}

fn instance_of(v: &Value, t: &Value) -> R<bool> {
    match t {
        Value::Tuple(types) => {
            for class in types.iter() {
                if instance_of(v, class)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Value::Type(TypeKind::Object) => Ok(true),
        Value::Type(kind) if let Some(float) = super::numpy::is_python_float(v) => {
            Ok(float && *kind == TypeKind::Float)
        }
        Value::Builtin(name) if let Some(name) = name.strip_prefix("numpy.") => super::numpy::is_instance(v, name),
        Value::Type(kind) if let Some(plain) = super::enums::plain(v) => {
            Ok(builtin_type(&plain).is_some_and(|own| own == *kind))
        }
        Value::Type(TypeKind::Int) => Ok(matches!(v, Value::Int(_) | Value::BigInt(_) | Value::Bool(_))),
        Value::Type(TypeKind::Dict) => Ok(matches!(v, Value::Dict(_))),
        Value::Type(TypeKind::Path) => Ok(builtin_type(v) == Some(TypeKind::PosixPath)),
        Value::Type(kind) => {
            let own = builtin_type(v);
            Ok(own == Some(*kind) || (*kind, own) == (TypeKind::Date, Some(TypeKind::DateTime)))
        }
        Value::ExcType(kind) => Ok(matches!(v, Value::Exc(e) if e.kind.is_subclass(*kind))),
        Value::Class(c) if c.module == "collections.abc" => super::abcs::isinstance(v, c),
        Value::Class(c) => {
            let registered = c.registered.borrow();
            Ok(super::classes::isinstance_class(v, c)
                || registered.iter().any(|other| matches!(instance_of(v, other), Ok(true))))
        }
        // There are none.
        Value::Builtin(name) if **name == "complex" => Ok(false),
        Value::Builtin(name) if **name == "type" && !matches!(v, Value::Builtin(_)) => {
            Ok(matches!(v, Value::Class(_) | Value::Type(_) | Value::ExcType(_)))
        }
        Value::Builtin(name) if **name == "PIL.Image.Image" => Ok(super::pillow::is_image(v)),
        Value::Builtin(name) if **name == "os.PathLike" => {
            Ok(builtin_type(v) == Some(TypeKind::PosixPath) || super::classes::has_special(v, "__fspath__"))
        }
        _ => unsupported("isinstance with a non-builtin class"),
    }
}

pub fn issubclass(a: &Value, t: &Value) -> R<bool> {
    if let Value::Tuple(types) = t {
        for t in types.iter() {
            if issubclass(a, t)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    match (a, t) {
        (_, Value::Class(abc)) if abc.module == "collections.abc" => super::abcs::issubclass(a, abc),
        (_, Value::Class(abc)) if !abc.registered.borrow().is_empty() => {
            for other in abc.registered.borrow().iter() {
                if a.is(other) || issubclass(a, other)? {
                    return Ok(true);
                }
            }
            Ok(matches!(a, Value::Class(class) if class.is_subclass(abc)))
        }
        (Value::Class(x), Value::Class(y)) => Ok(x.is_subclass(y)),
        (Value::Class(_), Value::Type(TypeKind::Object)) => Ok(true),
        (Value::Class(class), Value::Type(kind)) if let Some(info) = super::enums::of(class) => {
            Ok(info.mixin == Some(*kind))
        }
        (Value::Class(class), Value::Type(kind)) if !matches!(class.layout, super::named::Layout::Object) => {
            Ok(*kind == TypeKind::Tuple)
        }
        (Value::Class(x), Value::ExcType(k)) => Ok(x.exc_base.is_some_and(|b| b.is_subclass(*k))),
        (Value::ExcType(x), Value::ExcType(y)) => Ok(x.is_subclass(*y)),
        (Value::ExcType(_) | Value::Type(_), Value::Class(_))
        | (Value::Type(_), Value::ExcType(_))
        | (Value::Class(_), Value::Type(_)) => Ok(false),
        (Value::ExcType(_), Value::Type(kind)) => Ok(*kind == TypeKind::Object),
        (Value::Type(kind), Value::Type(base)) => Ok(kind == base
            || matches!(
                (kind, base),
                (_, TypeKind::Object)
                    | (TypeKind::Bool, TypeKind::Int)
                    | (TypeKind::Counter | TypeKind::DefaultDict | TypeKind::OrderedDict, TypeKind::Dict)
                    | (TypeKind::DateTime, TypeKind::Date)
                    | (TypeKind::PosixPath, TypeKind::Path)
            )),
        (Value::Type(_) | Value::ExcType(_) | Value::Class(_) | Value::Builtin(_), _) => {
            unsupported("issubclass with these types")
        }
        _ => Err(Interp::type_error("issubclass() arg 1 must be a class")),
    }
}

pub fn type_of(v: &Value) -> R<Value> {
    match v {
        Value::Exc(error) => {
            Ok(error.class.as_ref().map_or_else(|| Value::ExcType(error.kind), |class| Value::Class(class.clone())))
        }
        Value::Instance(instance) => Ok(Value::Class(instance.class.clone())),
        Value::Tuple(items) if let Some(class) = items.class() => Ok(Value::Class(class.clone())),
        _ if let Some(class) = super::numpy::class_of(v) => Ok(class),
        _ => builtin_type(v).map(Value::Type).ok_or_else(|| Ex::Unsupported("type() of this object".into())),
    }
}

pub(super) fn builtin_type(v: &Value) -> Option<TypeKind> {
    Some(match v {
        Value::Int(_) | Value::BigInt(_) => TypeKind::Int,
        Value::Bool(_) => TypeKind::Bool,
        Value::Float(_) => TypeKind::Float,
        Value::Str(_) => TypeKind::Str,
        Value::List(_) => TypeKind::List,
        Value::Tuple(_) => TypeKind::Tuple,
        Value::Dict(d) => match d.borrow().kind {
            DictKind::Plain => TypeKind::Dict,
            DictKind::Default(_) => TypeKind::DefaultDict,
            DictKind::Counter => TypeKind::Counter,
            DictKind::Ordered => TypeKind::OrderedDict,
        },
        Value::Set(_) => TypeKind::Set,
        Value::FrozenSet(_) => TypeKind::FrozenSet,
        Value::Bytes(_) => TypeKind::Bytes,
        Value::None => TypeKind::NoneType,
        // Enumerations of Pillow's are modules here.
        Value::Module(name) if !name.starts_with("PIL.Image.") => TypeKind::Module,
        Value::Range(_) => TypeKind::Range,
        Value::Obj(o) if matches!(&**o, Obj::Path(_)) => TypeKind::PosixPath,
        Value::Obj(o) if matches!(&**o, Obj::Deque(_)) => TypeKind::Deque,
        Value::Obj(o) if matches!(&**o, Obj::ByteArray(_)) => TypeKind::ByteArray,
        _ if let Some(time) = super::datetime::of(v) => return time.kind(),
        _ => return None,
    })
}

pub fn construct(interp: &mut Interp, kind: TypeKind, mut args: Vec<Value>, mut kw: Kw) -> R<Value> {
    use TypeKind::{Bytes, Date, DateTime, Float, Int, Path, PosixPath, Range, TimeDelta, TimeZone};
    if super::enums::mixed()
        && matches!(kind, Bytes | Date | DateTime | Float | Int | Path | PosixPath | Range | TimeDelta | TimeZone)
        && super::enums::unwrap_args(&mut args, &mut kw, false)
    {
        return super::enums::unwrapped(construct(interp, kind, args, kw));
    }
    match kind {
        TypeKind::Str => {
            if args.len() >= 2 || !kw.is_empty() {
                let encoding = args.get(1).cloned().or_else(|| take_kw(&mut kw, "encoding"));
                let errors = args.get(2).cloned().or_else(|| take_kw(&mut kw, "errors"));
                no_kw(&kw, "str")?;
                let Some(bytes) = args.first().and_then(super::bytearray::bytes_of) else {
                    return unsupported("str() with encoding of non-bytes");
                };
                return decode_bytes(&bytes, encoding, errors, "str");
            }
            args.first().map_or_else(|| Ok(Value::str("")), |v| str_from_value(interp, v))
        }
        TypeKind::Int => {
            if let [value @ Value::Instance(_)] = args.as_slice()
                && let Some(result) = super::classes::call_special(interp, value, "__int__", [])?
            {
                let whole = matches!(result, Value::Int(_) | Value::BigInt(_));
                return if whole { Ok(result) } else { unsupported("an __int__ that returns something else") };
            }
            construct_int(&args, kw)
        }
        TypeKind::Float => {
            no_kw(&kw, "float")?;
            arity(&args, 0, 1, "float")?;
            let Some(value) = args.first() else { return Ok(Value::Float(0.0)) };
            match super::classes::call_special(interp, value, "__float__", [])? {
                Some(result @ Value::Float(_)) => Ok(result),
                Some(_) => unsupported("a __float__ that returns something else"),
                None => float_from_value(value),
            }
        }
        TypeKind::Bool => {
            arity(&args, 0, 1, "bool")?;
            args.first().map_or(Ok(false), |v| interp.truthy(v)).map(Value::Bool)
        }
        TypeKind::List | TypeKind::Tuple | TypeKind::Set | TypeKind::FrozenSet => {
            construct_collection(interp, kind, &args, &kw)
        }
        TypeKind::Counter => {
            super::modules::through_library(interp.in_library_call(|interp| construct_mapping(interp, kind, args, kw)))
        }
        TypeKind::Dict | TypeKind::OrderedDict | TypeKind::DefaultDict => construct_mapping(interp, kind, args, kw),
        TypeKind::Bytes => {
            let encoding = take_kw(&mut kw, "encoding");
            no_kw(&kw, "bytes")?;
            construct_bytes(interp, args.first(), args.get(1).or(encoding.as_ref()))
        }
        TypeKind::Range => {
            no_kw(&kw, "range")?;
            construct_range(&args)
        }
        TypeKind::Path | TypeKind::PosixPath => super::modules::through_library(super::modules::path_new(args, kw)),
        TypeKind::Deque => super::deque::construct(interp, args, kw),
        TypeKind::ByteArray => super::bytearray::construct(interp, args, kw),
        TypeKind::DateTime | TypeKind::Date | TypeKind::TimeDelta | TypeKind::TimeZone => {
            super::datetime::construct(kind, args, kw)
        }
        TypeKind::Object if args.is_empty() && kw.is_empty() => Ok(super::extension::wrap(super::extension::Bare)),
        TypeKind::Object | TypeKind::NoneType | TypeKind::Module => unsupported("making an object of this type"),
    }
}

pub(super) fn str_from_value(interp: &mut Interp, value: &Value) -> R<Value> {
    match value {
        Value::Int(n) => Ok(Value::str(itoa::Buffer::new().format(*n))),
        Value::Str(s) => Ok(Value::Str(s.clone())),
        value => interp.str_value(value).map(Value::string),
    }
}

pub(super) fn float_from_value(value: &Value) -> R<Value> {
    match value {
        Value::Float(_) | Value::Int(_) | Value::BigInt(_) | Value::Bool(_) => as_float(value).map(Value::Float),
        Value::Instance(_) | Value::Obj(_) if let Some(plain) = super::enums::plain(value) => {
            super::enums::unwrapped(float_from_value(&plain))
        }
        _ if super::numpy::is_numbers(value) => unsupported("float() of an array"),
        Value::Str(s) => parse_float(s),
        _ if let Some(bytes) = super::bytearray::bytes_of(value) => {
            let invalid = || {
                let message = format!("could not convert string to float: {}", value.repr_string());
                Interp::exc(ExcKind::ValueError, message)
            };
            match parse_float(std::str::from_utf8(&bytes).map_err(|_| invalid())?) {
                Err(Ex::Py(_)) => Err(invalid()),
                result => result,
            }
        }
        other => Err(Interp::type_error(format!(
            "float() argument must be a string or a real number, not '{}'",
            other.type_name(),
        ))),
    }
}

fn construct_int(args: &[Value], mut kw: Kw) -> R<Value> {
    let base = take_kw(&mut kw, "base");
    no_kw(&kw, "int")?;
    arity(args, 0, 2, "int")?;
    let Some(value) = args.first() else {
        return base.map_or(Ok(Value::Int(0)), |_| {
            Err(Interp::exc_inexact(ExcKind::TypeError, "int() missing string argument"))
        });
    };
    if base.is_some() && args.len() > 1 {
        return Err(Interp::exc_inexact(ExcKind::TypeError, "int() takes at most 2 arguments"));
    }
    if let Some(base) = args.get(1).or(base.as_ref()) {
        let base = if matches!(base, Value::BigInt(_)) { -1 } else { expect_int(base, "base")? };
        if base != 0 && !(2..=36).contains(&base) {
            return Err(Interp::exc(ExcKind::ValueError, "int() base must be >= 2 and <= 36, or 0"));
        }
        return match value {
            Value::Str(text) => parse_int(text, base),
            _ if let Some(bytes) = super::bytearray::bytes_of(value) => int_from_bytes(&bytes, base),
            _ => Err(Interp::type_error("int() can't convert non-string with explicit base")),
        };
    }
    int_from_value(value)
}

pub(super) fn int_from_value(value: &Value) -> R<Value> {
    match value {
        Value::BigInt(_) => Ok(value.clone()),
        Value::Int(_) | Value::Bool(_) => Ok(Value::Int(as_int(value))),
        Value::Float(value) => float_to_int(value.trunc()),
        Value::Instance(_) | Value::Obj(_) if let Some(plain) = super::enums::plain(value) => {
            super::enums::unwrapped(int_from_value(&plain))
        }
        _ if super::numpy::is_numbers(value) => unsupported("int() of an array"),
        Value::Str(s) => parse_int(s, 10),
        _ if let Some(bytes) = super::bytearray::bytes_of(value) => int_from_bytes(&bytes, 10),
        other => Err(Interp::type_error(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            other.type_name(),
        ))),
    }
}

fn int_from_bytes(bytes: &Shared<u8>, base: i64) -> R<Value> {
    let invalid = || {
        // CPython shows at most 200 characters.
        let shown: String = Value::Bytes(bytes.clone()).repr_string().chars().take(200).collect();
        Interp::exc(ExcKind::ValueError, format!("invalid literal for int() with base {base}: {shown}"))
    };
    match parse_int(std::str::from_utf8(bytes).map_err(|_| invalid())?, base) {
        Err(Ex::Py(_)) => Err(invalid()),
        result => result,
    }
}

fn construct_collection(interp: &mut Interp, kind: TypeKind, args: &[Value], kw: &Kw) -> R<Value> {
    let name = if kind == TypeKind::FrozenSet { "set" } else { kind.name() };
    no_kw(kw, name)?;
    arity(args, 0, 1, name)?;
    let source = args.first();
    match kind {
        TypeKind::List | TypeKind::Tuple => {
            if kind == TypeKind::Tuple
                && let Some(value @ Value::Tuple(items)) = source
                && items.class().is_none()
            {
                return Ok(value.clone());
            }
            let items = source.map_or_else(|| Ok(Vec::new()), |value| interp.collect_values(value))?;
            Ok(if kind == TypeKind::List { Value::list(items) } else { Value::tuple(items) })
        }
        TypeKind::Set | TypeKind::FrozenSet => {
            if kind == TypeKind::FrozenSet
                && let Some(value @ Value::FrozenSet(_)) = source
            {
                return Ok(value.clone());
            }
            let set = source.map_or_else(|| Ok(KeySet::default()), |value| super::sets::collect(interp, value))?;
            Ok(if kind == TypeKind::Set { Value::set(set) } else { Value::FrozenSet(Rc::new(set)) })
        }
        _ => unsupported(format!("{name}() constructor")),
    }
}

fn construct_mapping(interp: &mut Interp, kind: TypeKind, args: Vec<Value>, kw: Kw) -> R<Value> {
    let dict = |map, kind| Value::Dict(Rc::new(RefCell::new(Dict { map, kind })));
    if kind == TypeKind::Counter {
        arity(&args, 0, 1, "Counter")?;
        let counter = dict(Map::default(), DictKind::Counter);
        if let Some(init) = args.first() {
            counter_update(interp, &counter, init, 1)?;
        }
        if !kw.is_empty() {
            let mut map = Map::default();
            map.extend(keyword_items(kw));
            counter_update(interp, &counter, &Value::dict(map), 1)?;
        }
        return Ok(counter);
    }
    let mut args = args.into_iter();
    let kind = match kind {
        TypeKind::DefaultDict => {
            no_kw(&kw, "defaultdict")?;
            let factory = args.next().unwrap_or(Value::None);
            if !matches!(factory, Value::None) && !callable(&factory) {
                return Err(Interp::type_error("first argument must be callable or None"));
            }
            DictKind::Default(factory)
        }
        TypeKind::Dict | TypeKind::OrderedDict => {
            arity(args.as_slice(), 0, 1, "dict")?;
            if kind == TypeKind::OrderedDict { DictKind::Ordered } else { DictKind::Plain }
        }
        _ => return unsupported("mapping constructor"),
    };
    let mut map = Map::default();
    if let Some(init) = args.next() {
        add_items(interp, &kind, &init, &mut |key, value| {
            map.insert(key, value);
        })?;
    }
    map.extend(keyword_items(kw));
    Ok(dict(map, kind))
}

/// Hands on the items of `source` for a dict of this kind.
fn add_items(interp: &mut Interp, kind: &DictKind, source: &Value, add: &mut dyn FnMut(Key, Value)) -> R<()> {
    if !matches!(kind, DictKind::Ordered) {
        return interp.each_mapping_item(source, add);
    }
    // The C code of OrderedDict words errors in other ways, and asks for an attribute `items`.
    if let Value::Instance(_) = source {
        return unsupported("OrderedDict of an instance");
    }
    interp.each_mapping_item(source, add).map_err(|error| match error {
        Ex::Py(error) if error.class.is_none() => Interp::exc_inexact(error.kind, error.text()),
        error => error,
    })
}

fn keyword_items(kw: Kw) -> impl Iterator<Item = (Key, Value)> {
    kw.into_iter().map(|(key, value)| (Key(Value::Str(key)), value))
}

fn construct_bytes(interp: &mut Interp, source: Option<&Value>, encoding: Option<&Value>) -> R<Value> {
    let bytes = match (source, encoding) {
        (None, _) => Shared::from([]),
        (Some(Value::Str(s)), Some(encoding)) => return super::strings::encode(s, Some(encoding.clone()), "bytes"),
        (Some(value @ (Value::Int(_) | Value::Bool(_))), None) => {
            let len = usize::try_from(as_int(value)).map_err(|_| Interp::exc(ExcKind::ValueError, "negative count"))?;
            Shared::zeroed(len)
        }
        (Some(value), None) if let Some(bytes) = super::bytearray::bytes_of(value) => bytes,
        (Some(value @ (Value::List(_) | Value::Tuple(_) | Value::Range(_) | Value::Iter(_))), None) => {
            let bytes = interp.collect_values(value)?;
            let bytes = bytes.iter().map(|item| super::bytearray::byte_value(item, "bytes"));
            Shared::from(bytes.collect::<R<Vec<_>>>()?)
        }
        // The library only asks which bytes are there.
        (Some(value @ Value::FrozenSet(_)), None) if interp.imports.in_library(interp.line()) => {
            let list = Value::list(interp.collect_values(value)?);
            return construct_bytes(interp, Some(&list), None);
        }
        _ => return unsupported("bytes() constructor form"),
    };
    Ok(Value::Bytes(bytes))
}

fn construct_range(args: &[Value]) -> R<Value> {
    let bound = |value: &Value| match value {
        Value::Int(_) | Value::Bool(_) => Ok(as_int(value)),
        other => Err(Interp::not_an_integer(other)),
    };
    let (start, end, step) = match args {
        [end] => (0, bound(end)?, 1),
        [start, end] => (bound(start)?, bound(end)?, 1),
        [start, end, step] => (bound(start)?, bound(end)?, bound(step)?),
        [] => return Err(Interp::type_error("range expected at least 1 argument, got 0")),
        _ => {
            for value in args {
                bound(value)?;
            }
            return Err(Interp::type_error("range expected at most 3 arguments"));
        }
    };
    if step == 0 {
        return Err(Interp::exc(ExcKind::ValueError, "range() arg 3 must not be zero"));
    }
    Ok(Value::Range(Rc::new((start, end, step))))
}

pub fn parse_int(s: &str, base: i64) -> R<Value> {
    let invalid = || {
        // CPython shows at most 200 characters.
        let shown: String = Value::str(s).repr_string().chars().take(200).collect();
        Interp::exc(ExcKind::ValueError, format!("invalid literal for int() with base {base}: {shown}"))
    };
    if !(base == 0 || (2..=36).contains(&base)) {
        return Err(Interp::exc(ExcKind::ValueError, "int() base must be >= 2 and <= 36, or 0"));
    }
    let t = s.trim_matches(py_isspace);
    if base == 10
        && let Ok(value) = t.parse::<i64>()
    {
        return Ok(Value::Int(value));
    }
    let negative = t.starts_with('-');
    let mut digits = t.strip_prefix(['-', '+']).unwrap_or(t);
    let mut base = u32::try_from(base).map_err(|_| invalid())?;
    for (prefix, b) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if (base == b || base == 0) && digits.get(..2).is_some_and(|head| head.eq_ignore_ascii_case(prefix)) {
            digits = digits.get(2..).ok_or_else(invalid)?;
            digits = digits.strip_prefix('_').unwrap_or(digits);
            base = b;
            break;
        }
    }
    if base == 0 {
        if digits.len() > 1 && digits.starts_with('0') && digits.bytes().any(|b| b != b'0' && b != b'_') {
            return Err(invalid());
        }
        base = 10;
    }
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
        || !digits.is_ascii()
    {
        if !digits.is_ascii() && digits.chars().all(char::is_numeric) {
            return unsupported("non-ASCII digits");
        }
        return Err(invalid());
    }
    let clean = if digits.contains('_') { std::borrow::Cow::Owned(digits.replace('_', "")) } else { digits.into() };
    match i64::from_str_radix(&clean, base) {
        Ok(v) if negative => v.checked_neg().map(Value::Int).ok_or_else(integer_overflow),
        Ok(v) => Ok(Value::Int(v)),
        Err(e) if matches!(e.kind(), std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow) => {
            super::bigint::parse(&clean, base, negative)
        }
        Err(_) => Err(invalid()),
    }
}

pub fn parse_float(s: &str) -> R<Value> {
    let t = s.trim_matches(py_isspace);
    let unsigned = t.strip_prefix(['+', '-']).unwrap_or(t);
    if unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && let Ok(value) = fast_float2::parse::<f64, _>(t)
    {
        return Ok(Value::Float(value));
    }
    let negative = t.starts_with('-');
    if unsigned.eq_ignore_ascii_case("inf") || unsigned.eq_ignore_ascii_case("infinity") {
        return Ok(Value::Float(if negative { f64::NEG_INFINITY } else { f64::INFINITY }));
    }
    if unsigned.eq_ignore_ascii_case("nan") {
        return Ok(Value::new_float(if negative { -f64::NAN } else { f64::NAN }));
    }
    let valid_underscores = !t.starts_with('_')
        && !t.ends_with('_')
        && t.as_bytes().windows(3).all(|window| match window {
            [left, b'_', right] => left.is_ascii_digit() && right.is_ascii_digit(),
            _ => true,
        });
    let clean: String = t.chars().filter(|c| *c != '_').collect();
    let ok_chars = clean.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
    if valid_underscores
        && ok_chars
        && !clean.is_empty()
        && let Ok(v) = clean.parse::<f64>()
    {
        return Ok(Value::Float(v));
    }
    if !t.is_ascii() {
        return unsupported("non-ASCII float literal");
    }
    Err(Interp::exc(ExcKind::ValueError, format!("could not convert string to float: {}", Value::str(s).repr_string())))
}

/// The error for an `encoding` or `errors` argument that is not a string.
pub fn codec_argument(function: &str, argument: &str, value: &Value) -> Ex {
    let given = match value {
        _ if function == "str" => value.full_type_name(),
        Value::None => "None",
        _ => value.type_name(),
    };
    Interp::type_error(format!("{function}() argument '{argument}' must be str, not {given}"))
}

pub fn decode_bytes(b: &[u8], encoding: Option<Value>, errors: Option<Value>, function: &str) -> R<Value> {
    let encoding = match encoding {
        None => "utf-8".to_string(),
        Some(Value::Str(s)) => s.to_ascii_lowercase().replace('_', "-"),
        Some(other) => return Err(codec_argument(function, "encoding", &other)),
    };
    let errors = match errors {
        None => "strict".to_string(),
        Some(Value::Str(s)) => s.to_string(),
        Some(other) => return Err(codec_argument(function, "errors", &other)),
    };
    match encoding.as_str() {
        "utf-8" | "utf8" => match std::str::from_utf8(b) {
            Ok(s) => Ok(Value::str(s)),
            Err(_) if errors == "replace" => Ok(Value::string(String::from_utf8_lossy(b).into_owned())),
            Err(_) if errors == "ignore" => Ok(Value::string(b.utf8_chunks().map(|chunk| chunk.valid()).collect())),
            Err(e) => {
                if errors != "strict" {
                    return unsupported("decode error handler");
                }
                let pos = e.valid_up_to();
                let byte = *b.get(pos).ok_or_else(|| Ex::Unsupported("invalid decode offset".into()))?;
                let reason = if (0x80..0xC2).contains(&byte) || byte > 0xF4 {
                    "invalid start byte"
                } else if e.error_len().is_none() {
                    "unexpected end of data"
                } else {
                    "invalid continuation byte"
                };
                Err(Interp::exc_inexact(
                    ExcKind::UnicodeDecodeError,
                    format!("'utf-8' codec can't decode byte 0x{byte:02x} in position {pos}: {reason}"),
                ))
            }
        },
        "ascii" | "us-ascii" if b.is_ascii() => {
            std::str::from_utf8(b).map(Value::str).map_err(|_| Ex::Unsupported("non-ASCII bytes".into()))
        }
        "latin-1" | "latin1" | "iso-8859-1" | "iso8859-1" => {
            Ok(Value::string(b.iter().copied().map(char::from).collect()))
        }
        _ => unsupported(format!("codec {encoding}")),
    }
}

pub fn counter_update(interp: &mut Interp, counter: &Value, source: &Value, sign: i64) -> R<()> {
    let Value::Dict(d) = counter else {
        return unsupported("counter update");
    };
    match source {
        Value::None => {}
        Value::Dict(other) => {
            let pairs: Vec<(Key, Value)> = other.borrow().map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            // An empty counter takes the counts as they are.
            if sign > 0 && d.borrow().map.is_empty() {
                d.borrow_mut().map.extend(pairs);
                return Ok(());
            }
            for (k, v) in pairs {
                let current = d.borrow().map.get(&k).cloned().unwrap_or(Value::Int(0));
                let new = if sign < 0 {
                    interp.binop(BinOp::Sub, current, v)?
                } else {
                    interp.binop(BinOp::Add, v, current)?
                };
                d.borrow_mut().map.insert(k, new);
            }
        }
        other => {
            if super::abcs::is_mapping(other) {
                return unsupported("a Counter of this mapping");
            }
            interp.each_value(other, |interp, item| {
                let key = if sign < 0 { interp.key(item) } else { interp.hashed(item) }?;
                d.borrow_mut().map.update(key, Value::Int(0), |count| {
                    *count = match count {
                        Value::Int(_) | Value::Bool(_) => {
                            Value::Int(as_int(count).checked_add(sign).ok_or_else(integer_overflow)?)
                        }
                        _ => interp.binop(BinOp::Add, count.clone(), Value::Int(sign))?,
                    };
                    Ok(())
                })
            })?;
        }
    }
    Ok(())
}

pub fn call_object(interp: &mut Interp, obj: &Rc<Obj>, args: Vec<Value>, kw: Kw) -> R<Value> {
    match &**obj {
        Obj::Partial(func, pre, pre_kw) => {
            let mut all = pre.clone();
            all.extend(args);
            let mut all_kw = pre_kw.clone();
            for (k, v) in kw {
                all_kw.retain(|(name, _)| *name != k);
                all_kw.push((k, v));
            }
            interp.call(func.clone(), all, all_kw)
        }
        Obj::ItemGetter(keys) => {
            let ([target], _) = positional(&args, 1, "itemgetter")?;
            if let [key] = keys.as_slice() {
                return interp.get_item(target, key);
            }
            keys.iter().map(|key| interp.get_item(target, key)).collect::<R<_>>().map(Value::tuple)
        }
        Obj::AttrGetter(name) => {
            let [target] = owned_args(args, "attrgetter")?;
            name.split('.').try_fold(target, |value, attr| interp.get_attr(&value, attr))
        }
        Obj::StaticMethod(f) => interp.call(f.clone(), args, kw),
        Obj::Cached(f, cache, maxsize) => super::classes::cached_call(interp, f, cache, *maxsize, args, kw),
        Obj::Context(manager) => super::contextlib::call(interp, manager, args, kw),
        Obj::DataclassDecorator(generated, slots) => {
            no_kw(&kw, "dataclass")?;
            match args.into_iter().next() {
                Some(Value::Class(c)) => super::classes::apply_dataclass(c, *generated, *slots),
                _ => unsupported("dataclass on a non-class"),
            }
        }
        Obj::Wraps(wrapped) => {
            no_kw(&kw, "wraps")?;
            let [function] = owned_args(args, "wraps")?;
            let Value::Func(f) = &function else {
                return unsupported("functools.wraps on a non-function");
            };
            if let Value::Func(wrapped) = wrapped
                && !Rc::ptr_eq(f, wrapped)
            {
                f.attrs.borrow_mut().update(&wrapped.attrs.borrow());
            }
            *f.wrapped.borrow_mut() = Some(wrapped.clone());
            Ok(function)
        }
        _ => Err(Interp::type_error(format!("'{}' object is not callable", obj.type_name()))),
    }
}

// ------------------------------------------------------------------ attributes

pub fn get_attr(interp: &mut Interp, obj: &Value, name: &str) -> R<Value> {
    match obj {
        Value::None => {
            if name.starts_with("__") {
                return if name == "__class__" { type_of(obj) } else { unsupported(format!("attribute {name}")) };
            }
            return Err(Interp::no_attribute(obj, name));
        }
        Value::Exc(error) => return exception_attr(interp, obj, error, name),
        Value::Type(kind) if name == "__name__" => {
            let full = kind.name();
            return Ok(Value::str(full.rsplit('.').next().unwrap_or(full)));
        }
        Value::Type(kind) if let Some(value) = super::datetime::type_attr(*kind, name) => return Ok(value),
        Value::ExcType(kind) if name == "__name__" => return Ok(Value::str(kind.short_name())),
        Value::Func(function) => return function_attr(interp, function, name),
        Value::Bound(b) => {
            return match name {
                "__self__" => Ok(b.0.clone()),
                "__func__" => Ok(b.1.clone()),
                "__name__" => interp.get_attr(&b.1, name),
                _ => unsupported(format!("bound method attribute {name}")),
            };
        }
        Value::Builtin(n) if name == "__name__" && **n != "NotImplemented" => {
            return Ok(Value::str(n.rsplit('.').next().unwrap_or(n)));
        }
        Value::Iter(_) if name == "__next__" => return Ok(bound_method(obj, name)),
        Value::Builtin(function) if **function == "itertools.chain" && name == "from_iterable" => {
            return Ok(Value::Builtin(&"itertools.chain.from_iterable"));
        }
        Value::Dict(d) if name == "default_factory" => {
            if let DictKind::Default(factory) = &d.borrow().kind {
                return Ok(factory.clone());
            }
        }
        Value::Int(i) => match name {
            "real" | "numerator" => return Ok(Value::Int(*i)),
            "imag" => return Ok(Value::Int(0)),
            "denominator" => return Ok(Value::Int(1)),
            _ => {}
        },
        Value::Float(f) => match name {
            "real" => return Ok(Value::Float(*f)),
            "imag" => return Ok(Value::Float(0.0)),
            _ => {}
        },
        Value::Obj(o) => {
            match &**o {
                Obj::Super(owner, receiver) => {
                    let (owner, receiver) = (owner.clone(), receiver.clone());
                    return super::classes::super_attr(interp, &owner, &receiver, name);
                }
                Obj::Property(get, _) => {
                    return match name {
                        "setter" | "getter" => Ok(bound_method(obj, name)),
                        "fget" => Ok(get.clone()),
                        _ => unsupported(format!("property attribute {name}")),
                    };
                }
                Obj::Cached(f, ..) => {
                    return match name {
                        "cache_clear" | "cache_info" => Ok(bound_method(obj, name)),
                        "__wrapped__" => Ok(f.clone()),
                        _ => interp.get_attr(&f.clone(), name),
                    };
                }
                Obj::StaticMethod(f) | Obj::ClassMethod(f) if name == "__func__" => return Ok(f.clone()),
                Obj::Context(manager) => return super::contextlib::attr(interp, manager, name),
                Obj::Logging(object) => return super::logging::attr(obj, object, name),
                Obj::Extension(object) => {
                    if let Some(value) = object.attr(interp, name)? {
                        return Ok(value);
                    }
                }
                Obj::CsvReader(_) | Obj::DictReader(_) | Obj::DictWriter(_) => {
                    if let Some(value) = super::csv::attr(interp, o, name)? {
                        return Ok(value);
                    }
                }
                _ => {}
            }
            if let Some(v) = super::modules::object_attr(interp, o, name)? {
                return Ok(v);
            }
        }
        _ => {}
    }
    // A member of an enumeration can be a string or number with attributes of its own.
    let lacks = match obj {
        Value::Range(_) => !name.starts_with("__") && !matches!(name, "count" | "index" | "start" | "stop" | "step"),
        _ => super::methods::has(obj, name) == Some(false) && !super::enums::mixed(),
    };
    if lacks {
        return Err(Interp::no_attribute(obj, name));
    }
    let function = matches!(obj, Value::Builtin(function) if !function.contains('.'));
    if function || name.starts_with("__") || DATA_ATTRS.binary_search(&name).is_ok() || !super::attr_supported(name) {
        return unsupported(format!("attribute {name}"));
    }
    Ok(bound_method(obj, name))
}

/// Attributes that are no methods, whichever object has them.
const DATA_ATTRS: &[&str] = &[
    "CRC",
    "anchor",
    "args",
    "closed",
    "cmd",
    "colno",
    "comment",
    "compress_size",
    "compress_type",
    "create_system",
    "date_time",
    "day",
    "days",
    "default_factory",
    "doc",
    "drive",
    "encoding",
    "endpos",
    "errno",
    "external_attr",
    "extra",
    "fieldnames",
    "file_size",
    "filename",
    "filename2",
    "flag_bits",
    "flags",
    "fold",
    "header_offset",
    "hour",
    "lastgroup",
    "lastindex",
    "line_num",
    "lineno",
    "max",
    "maxlen",
    "microsecond",
    "microseconds",
    "min",
    "minute",
    "mode",
    "month",
    "msg",
    "name",
    "orig_filename",
    "output",
    "parent",
    "parents",
    "parts",
    "pattern",
    "pos",
    "re",
    "restkey",
    "restval",
    "returncode",
    "root",
    "second",
    "seconds",
    "st_mode",
    "st_mtime",
    "st_size",
    "stderr",
    "stdout",
    "stem",
    "strerror",
    "string",
    "suffix",
    "suffixes",
    "timeout",
    "tm_hour",
    "tm_isdst",
    "tm_mday",
    "tm_min",
    "tm_mon",
    "tm_sec",
    "tm_wday",
    "tm_yday",
    "tm_year",
    "tzinfo",
    "utc",
    "value",
    "year",
];

pub fn bound_method(obj: &Value, name: &str) -> Value {
    Value::Method(Rc::new((obj.clone(), Text::from(name))))
}

fn exception_attr(interp: &mut Interp, obj: &Value, error: &Rc<ExcObj>, name: &str) -> R<Value> {
    if error.class.is_some()
        && name != "args"
        && let Some(value) = super::classes::exception_attr(interp, obj, error, name)?
    {
        return Ok(value);
    }
    match name {
        "args" if error.exact => Ok(Value::tuple(error.args.borrow().clone())),
        "args" => unsupported("args of an approximated exception"),
        "__class__" => Ok(Value::ExcType(error.kind)),
        "add_note" | "with_traceback" => Ok(bound_method(obj, name)),
        "__cause__" => Ok(error.cause.borrow().clone().map_or(Value::None, Value::Exc)),
        "__context__" => Ok(error.context.borrow().clone().map_or(Value::None, Value::Exc)),
        "value" if error.kind == ExcKind::StopIteration => {
            Ok(error.args.borrow().first().cloned().unwrap_or(Value::None))
        }
        _ if let Some((_, value)) = error.dict.borrow().iter().find(|(known, _)| **known == *name) => Ok(value.clone()),
        _ if name == "__notes__"
            || (error.class.is_some() || name.starts_with("sqlite_") && error.attr(name).is_none())
                && !name.starts_with("__") =>
        {
            Err(Interp::lacking(obj, name, format!("'{}' object has no attribute '{name}'", error.short_name())))
        }
        "errno" | "strerror" | "filename" | "filename2"
            if error.kind.is_subclass(ExcKind::OSError)
                && error.attr(name).is_none()
                && error.args.borrow().len() < 2 =>
        {
            Ok(Value::None)
        }
        _ => error
            .attr(if name == "output" { "stdout" } else { name })
            .ok_or_else(|| Ex::Unsupported(format!("exception attribute {name}"))),
    }
}

fn function_attr(interp: &mut Interp, function: &Rc<super::value::Function>, name: &str) -> R<Value> {
    if !name.starts_with("__") {
        if let Some(value) = function.attrs.borrow().get(name) {
            return Ok(value.clone());
        }
        if !matches!(&*function.wrapped.borrow(), None | Some(Value::Func(_))) {
            return unsupported("an attribute that functools.wraps may have copied");
        }
        return Err(Interp::no_attribute(&Value::Func(function.clone()), name));
    }
    if !matches!(name, "__name__" | "__qualname__" | "__doc__" | "__wrapped__" | "__module__") {
        return unsupported(format!("function attribute {name}"));
    }
    if let Some(value) = function.attrs.borrow().get(name) {
        return Ok(value.clone());
    }
    if let Some(wrapped) = function.wrapped.borrow().clone() {
        return if name == "__wrapped__" { Ok(wrapped) } else { interp.get_attr(&wrapped, name) };
    }
    match name {
        "__name__" => Ok(Value::Str(function.def.name.clone())),
        "__module__" => {
            let Some(line) = function.def.body.line() else { return unsupported("the module of a lambda") };
            Ok(Value::str(interp.module_name(line)))
        }
        "__qualname__" => function
            .owner
            .borrow()
            .as_ref()
            .and_then(std::rc::Weak::upgrade)
            .and_then(|class| class.qualname.clone())
            .map(|owner| Value::string(format!("{owner}.{}", function.def.name)))
            .ok_or_else(|| Ex::Unsupported("function __qualname__".into())),
        "__doc__" => {
            interp.parse_body(&function.def)?;
            Ok(super::ast::docstring(&function.def.body).unwrap_or(Value::None))
        }
        _ => Err(Interp::no_attribute(&Value::Func(function.clone()), name)),
    }
}

pub fn set_attr(interp: &mut Interp, obj: &Value, name: &Text, value: Value) -> R<()> {
    match obj {
        Value::Instance(inst) => {
            let inst = inst.clone();
            super::classes::set_instance_attr(interp, &inst, obj, name, value)
        }
        Value::Class(c) => super::classes::set_class_attr(c, name, value),
        Value::Module(module) => interp.set_module_attr(module, name, value),
        Value::Tuple(items) if let Some(class) = items.class() => {
            super::named::set_attr(interp, obj, class, name, value)
        }
        Value::Exc(e) => super::classes::set_exception_attr(e, name, value),
        Value::Func(function) if !name.starts_with("__") || matches!(&**name, "__name__" | "__doc__") => {
            function.attrs.borrow_mut().insert(name, value);
            Ok(())
        }
        Value::Obj(o) => match &**o {
            Obj::Namespace(fields) => {
                let mut fields = fields.borrow_mut();
                match fields.iter_mut().find(|(k, _)| k == name) {
                    Some(slot) => slot.1 = value,
                    None => fields.push((name.clone(), value)),
                }
                Ok(())
            }
            Obj::Logging(object) => super::logging::set_attr(object, name, &value),
            Obj::Extension(object) => object.set_attr(interp, name, value),
            _ => unsupported("attribute assignment on library objects"),
        },
        Value::None
        | Value::Int(_)
        | Value::Str(_)
        | Value::Float(_)
        | Value::Bool(_)
        | Value::List(_)
        | Value::Dict(_)
        | Value::Tuple(_) => Err(Interp::no_new_attribute(obj, name)),
        _ => unsupported("attribute assignment"),
    }
}

// ------------------------------------------------------------------ methods

pub fn call_method(interp: &mut Interp, receiver: Value, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let resolve = match &receiver {
        Value::Instance(_) | Value::Class(_) | Value::Bound(_) | Value::Func(_) => true,
        Value::Exc(error) => error.class.as_ref().is_some_and(|class| class.lookup(name).is_some()),
        Value::Tuple(items) => items.class().is_some_and(|class| class.lookup(name).is_some()),
        Value::Obj(obj) => match &**obj {
            Obj::Super(..) => true,
            Obj::Property(get, set) => {
                no_kw(&kw, name)?;
                let [function] = owned_args(args, name)?;
                return Ok(Value::Obj(Rc::new(match name {
                    "setter" => Obj::Property(get.clone(), Some(function)),
                    "getter" => Obj::Property(function, set.clone()),
                    _ => return unsupported(format!("property.{name}")),
                })));
            }
            Obj::Cached(_, cache, limit) => match name {
                "cache_clear" => {
                    cache.borrow_mut().clear();
                    return Ok(Value::None);
                }
                "cache_info" => return cache.borrow().info(*limit),
                _ => true,
            },
            _ => false,
        },
        _ => false,
    };
    if resolve {
        let callee = interp.get_attr(&receiver, name)?;
        return interp.call(callee, args, kw);
    }
    method_result(name, call_method_builtin(interp, receiver, name, args, kw))
}

pub(super) fn method_result(name: &str, result: R<Value>) -> R<Value> {
    if super::interp::take_user_eq() {
        return unsupported(format!("method {name} comparing user objects with __eq__"));
    }
    result
}

fn call_method_builtin(interp: &mut Interp, receiver: Value, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    if super::enums::mixed() {
        return call_with_members(interp, receiver, name, args, kw);
    }
    call_plain(interp, receiver, name, args, kw)
}

/// `call_plain` where an argument may be a member of an enumeration that is a number or string.
/// Containers keep it, and what else has methods takes its value.
fn call_with_members(interp: &mut Interp, receiver: Value, name: &str, mut args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let keeps = match &receiver {
        Value::Str(_) => name == "format",
        Value::Bytes(_) | Value::Int(_) | Value::Float(_) => false,
        Value::Obj(object) => {
            matches!(
                &**object,
                Obj::Deque(_) | Obj::CsvWriter(_) | Obj::DictWriter(_) | Obj::Random(_) | Obj::Logging(_)
            )
        }
        _ if super::numpy::is_numbers(&receiver) => true,
        Value::List(_) if matches!(name, "insert" | "pop") => {
            super::enums::unwrap_args(args.get_mut(..1).unwrap_or_default(), &mut kw, false);
            true
        }
        _ => true,
    };
    if !keeps {
        if name == "join"
            && let Some(Value::Iter(_) | Value::Class(_) | Value::Dict(_) | Value::Set(_) | Value::Obj(_)) =
                args.first()
        {
            args = args.iter().map(|items| interp.collect_values(items).map(Value::list)).collect::<R<_>>()?;
        }
        if super::enums::unwrap_args(&mut args, &mut kw, matches!(name, "join" | "joinpath" | "writelines")) {
            return super::enums::unwrapped(call_plain(interp, receiver, name, args, kw));
        }
    }
    call_plain(interp, receiver, name, args, kw)
}

fn call_plain(interp: &mut Interp, receiver: Value, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match &receiver {
        Value::Str(s) => super::strings::str_method(interp, s, name, &args, kw),
        Value::Bytes(b) => super::strings::bytes_method(interp, b, name, &args, kw),
        Value::List(list) => list_method(interp, list, name, args, kw),
        Value::Dict(dict) => {
            // Counter's own methods are Python code: their frames show in a traceback.
            let counter = matches!(dict.borrow().kind, DictKind::Counter)
                && matches!(name, "most_common" | "elements" | "update" | "subtract" | "total");
            if !counter {
                return dict_method(interp, &receiver, dict, name, &args, kw);
            }
            super::modules::through_library(
                interp.in_library_call(|interp| dict_method(interp, &receiver, dict, name, &args, kw)),
            )
        }
        Value::Set(set) => {
            no_kw(&kw, name)?;
            super::sets::method(interp, &receiver, set, name, &args)
        }
        Value::FrozenSet(_) if name == "copy" && args.is_empty() && kw.is_empty() => Ok(receiver),
        Value::FrozenSet(set) => {
            no_kw(&kw, name)?;
            Ok(match super::sets::query(interp, &receiver, set, name, &args)? {
                Value::Set(set) => Value::FrozenSet(Rc::new(set.take())),
                other => other,
            })
        }
        Value::Tuple(tuple) if matches!(name, "index" | "count") => {
            no_kw(&kw, name)?;
            sequence_search(interp, &receiver, name, &args)
        }
        Value::Int(_) | Value::Float(_) if name == "is_integer" && (!args.is_empty() || !kw.is_empty()) => {
            unsupported("is_integer() with arguments")
        }
        Value::Int(_) | Value::Bool(_) if name == "as_integer_ratio" && args.is_empty() => {
            Ok(Value::tuple(vec![Value::Int(as_int(&receiver)), Value::Int(1)]))
        }
        Value::Int(n) => match name {
            "bit_length" if !args.is_empty() || !kw.is_empty() => unsupported("bit_length() with arguments"),
            "bit_length" => Ok(Value::Int(64i64.saturating_sub(i64::from(n.unsigned_abs().leading_zeros())))),
            "is_integer" => Ok(Value::Bool(true)),
            "to_bytes" => super::structs::int_to_bytes(&receiver, &args, kw),
            _ => no_method(interp, &receiver, name),
        },
        Value::BigInt(_) | Value::Bool(_) if name == "to_bytes" => super::structs::int_to_bytes(&receiver, &args, kw),
        Value::Float(n) if name == "as_integer_ratio" && args.is_empty() => super::bigint::ratio(*n),
        Value::Float(n) if name == "is_integer" => {
            Ok(Value::Bool(n.is_finite() && n.fract().partial_cmp(&0.0) == Some(Ordering::Equal)))
        }
        Value::Type(kind) => call_type_method(interp, &receiver, *kind, name, args, kw),
        Value::Obj(obj) => super::modules::object_method(interp, obj, name, args, kw),
        Value::Exc(_) if name == "with_traceback" => {
            no_kw(&kw, name)?;
            match args.as_slice() {
                [Value::None] => Ok(receiver),
                [_] => unsupported("with_traceback()"),
                _ => Err(Interp::exc_inexact(ExcKind::TypeError, "with_traceback() takes exactly one argument")),
            }
        }
        Value::Exc(error) if name == "add_note" => {
            no_kw(&kw, name)?;
            match <[Value; 1]>::try_from(args) {
                Ok([note @ Value::Str(_)]) if error.add_note(note.clone()) => Ok(Value::None),
                Ok([Value::Str(_)]) => unsupported("notes that are not a list"),
                Ok([note]) => {
                    Err(Interp::type_error(format!("add_note() argument must be str, not {}", note.type_name())))
                }
                Err(_) => unsupported("add_note() without one argument"),
            }
        }
        Value::Exc(error) if error.kind == ExcKind::HttpError && error.class.is_none() => {
            super::http::error_method(interp, error, name, args, kw)
        }
        Value::Exc(_) if name == "check_returncode" => unsupported("exception method"),
        Value::Iter(_) if name == "__next__" && args.is_empty() => advance(interp, &receiver, None),
        Value::Iter(entries)
            if name == "close" && args.is_empty() && entries.borrow().type_name() == super::fs::SCAN =>
        {
            *entries.borrow_mut() = Iter::Done(super::fs::SCAN);
            Ok(Value::None)
        }
        Value::Iter(_)
            if kw.is_empty()
                && let Some(result) = interp.generator_method(&receiver, name, &args) =>
        {
            result
        }
        Value::None if !name.starts_with("__") => Err(Interp::no_attribute(&receiver, name)),
        Value::Builtin(function) if **function == "itertools.chain" && name == "from_iterable" => {
            super::itertools::function(interp, name, &args, kw)
        }
        Value::Module(module) => {
            interp.finish_lazy_import(module)?;
            let callee = super::modules::module_attr(interp, module, name)?;
            interp.call(callee, args, kw)
        }
        _ => no_method(interp, &receiver, name),
    }
}

fn call_type_method(
    interp: &mut Interp,
    receiver: &Value,
    kind: TypeKind,
    name: &str,
    args: Vec<Value>,
    mut kw: Kw,
) -> R<Value> {
    let mut args = args;
    if let Some(result) = super::datetime::type_method(interp, kind, name, &mut args, &mut kw) {
        return result;
    }
    match (kind, name) {
        (TypeKind::Dict, "fromkeys") => {
            no_kw(&kw, name)?;
            let ([keys], value) = positional(&args, 2, name)?;
            let value = value.first().unwrap_or(&Value::None);
            let mut map = match keys {
                Value::List(items) => {
                    let items = items.borrow();
                    let mut map = Map::with_capacity(items.len());
                    for key in items.iter() {
                        map.insert(interp.key(key.clone())?, value.clone());
                    }
                    return Ok(Value::dict(map));
                }
                Value::Tuple(items) => {
                    let mut map = Map::with_capacity(items.len());
                    for key in items.iter() {
                        map.insert(interp.key(key.clone())?, value.clone());
                    }
                    return Ok(Value::dict(map));
                }
                Value::Set(set) => {
                    let set = set.borrow();
                    let mut map = Map::with_capacity(set.len());
                    for key in set.iter() {
                        map.insert(key.clone(), value.clone());
                    }
                    return Ok(Value::dict(map));
                }
                Value::FrozenSet(set) => {
                    let mut map = Map::with_capacity(set.len());
                    for key in set.iter() {
                        map.insert(key.clone(), value.clone());
                    }
                    return Ok(Value::dict(map));
                }
                Value::Dict(dict) => {
                    let dict = dict.borrow();
                    let mut map = Map::with_capacity(dict.map.len());
                    for key in dict.map.keys() {
                        map.insert(key.clone(), value.clone());
                    }
                    return Ok(Value::dict(map));
                }
                _ => Map::default(),
            };
            for key in interp.collect_values(keys)? {
                map.insert(interp.key(key)?, value.clone());
            }
            Ok(Value::dict(map))
        }
        (TypeKind::Path | TypeKind::PosixPath, "home") => super::modules::path_home(interp),
        (TypeKind::Path | TypeKind::PosixPath, "cwd") => super::modules::path_cwd(),
        (TypeKind::Int, "from_bytes") => super::structs::int_from_bytes(interp, &args, kw),
        (TypeKind::Bytes | TypeKind::ByteArray, "fromhex") => {
            no_kw(&kw, name)?;
            let bytes = super::strings::bytes_fromhex(&args)?;
            Ok(if kind == TypeKind::Bytes { Value::Bytes(Shared::from(bytes)) } else { super::bytearray::wrap(bytes) })
        }
        (TypeKind::Object, "__setattr__") => {
            let [Value::Instance(object), Value::Str(name), value] = args.as_slice() else {
                return unsupported("object.__setattr__() with these arguments");
            };
            super::classes::set_directly(object, name, value.clone()).map(|()| Value::None)
        }
        (TypeKind::Object, "__new__") => super::classes::call_base_method(interp, "object.__new__", args, kw),
        (TypeKind::Str, "maketrans") => super::strings::maketrans(args),
        _ => {
            if args.is_empty() || name.starts_with("__") {
                return unsupported("unbound method without receiver");
            }
            let instance = args.remove(0);
            if !isinstance(interp, &instance, receiver)? {
                return unsupported("unbound method with a foreign receiver");
            }
            call_method(interp, instance, name, args, kw)
        }
    }
}

fn nameless_error(target: &Value) -> Ex {
    Interp::lacking(target, "__name__", format!("'{}' object has no attribute '__name__'", target.short_type_name()))
}

pub fn no_method(interp: &Interp, receiver: &Value, name: &str) -> R<Value> {
    if interp.has_attribute(receiver, name) == Some(false) && !super::enums::mixed() {
        let kind = receiver.short_type_name();
        return Err(match receiver {
            Value::Exc(_) => Interp::lacking(receiver, name, format!("'{kind}' object has no attribute '{name}'")),
            _ => Interp::no_attribute(receiver, name),
        });
    }
    unsupported(format!("method {}.{name}", receiver.type_name()))
}

const fn relative_index(index: i64, len: i64) -> i64 {
    if index < 0 { index.saturating_add(len) } else { index }
}

/// `index` and `count` of a list or tuple.
fn sequence_search(interp: &mut Interp, sequence: &Value, name: &str, args: &[Value]) -> R<Value> {
    let ([needle], bounds) = positional(args, if name == "count" { 1 } else { 3 }, name)?;
    let same = |value: &Value| Ok(same_or_eq(value, needle));
    let found = match sequence {
        Value::List(items) => search(&items.borrow(), name, bounds, "list", same),
        Value::Tuple(items) => search(items, name, bounds, "tuple", same),
        _ => return unsupported(format!("method {name}")),
    };
    if !super::interp::take_user_eq() {
        return found;
    }
    let items = interp.collect_values(sequence)?;
    search(&items, name, bounds, sequence.type_name(), |value| interp.same(value, needle))
}

/// `index` between two bounds, or `count`, of the items that are the `same`.
pub fn search(
    items: &[Value],
    name: &str,
    bounds: &[Value],
    kind: &str,
    mut same: impl FnMut(&Value) -> R<bool>,
) -> R<Value> {
    if name == "count" {
        let mut count = 0_i64;
        for value in items {
            count = count.saturating_add(same(value)?.into());
        }
        return Ok(Value::Int(count));
    }
    let len = i64::try_from(items.len()).map_err(|_| integer_overflow())?;
    let bound = |arg: Option<&Value>, default, name| {
        let index = arg.map_or(Ok(default), |value| expect_int(value, name))?;
        usize::try_from(relative_index(index, len).clamp(0, len)).map_err(|_| integer_overflow())
    };
    let start = bound(bounds.first(), 0, "start")?;
    let end = bound(bounds.get(1), len, "end")?;
    for (index, value) in items.iter().enumerate().take(end).skip(start) {
        if same(value)? {
            return py_int(index);
        }
    }
    Err(Interp::exc(ExcKind::ValueError, format!("{kind}.index(x): x not in {kind}")))
}

fn list_method(
    interp: &mut Interp,
    list: &Rc<RefCell<ListItems>>,
    name: &str,
    args: Vec<Value>,
    mut kw: Kw,
) -> R<Value> {
    if name != "sort" {
        no_kw(&kw, name)?;
    }
    if matches!(name, "reverse" | "copy" | "clear") {
        arity(&args, 0, 0, name)?;
    }
    match name {
        "append" => {
            let [value] = owned_args(args, name)?;
            list.borrow_mut().push(value);
        }
        "extend" => {
            let ([source], _) = positional(&args, 1, name)?;
            interp.extend_list(list, source)?;
        }
        "insert" => {
            let [index, value] = owned_args(args, name)?;
            let index = expect_int(&index, "index")?;
            let len = i64::try_from(list.borrow().len()).map_err(|_| integer_overflow())?;
            let index = usize::try_from(relative_index(index, len).clamp(0, len)).map_err(|_| integer_overflow())?;
            list.borrow_mut().insert(index, value);
        }
        "pop" => {
            arity(&args, 0, 1, name)?;
            let len = i64::try_from(list.borrow().len()).map_err(|_| integer_overflow())?;
            let index = args.first().map_or(Ok(-1), expect_index)?;
            if len == 0 {
                return Err(Interp::exc(ExcKind::IndexError, "pop from empty list"));
            }
            let index = relative_index(index, len);
            if !(0..len).contains(&index) {
                return Err(Interp::exc(ExcKind::IndexError, "pop index out of range"));
            }
            let index = usize::try_from(index).map_err(|_| integer_overflow())?;
            return Ok(list.borrow_mut().remove(index));
        }
        "remove" => {
            let ([needle], _) = positional(&args, 1, name)?;
            let mut place = list.borrow().iter().position(|value| same_or_eq(value, needle));
            if super::interp::take_user_eq() {
                place = None;
                for (index, value) in list.borrow().clone().iter().enumerate() {
                    if interp.same(value, needle)? {
                        place = Some(index);
                        break;
                    }
                }
                if place.is_some_and(|place| place >= list.borrow().len()) {
                    return unsupported("a list that an __eq__ changes");
                }
            }
            let index = place.ok_or_else(|| Interp::exc(ExcKind::ValueError, "list.remove(x): x not in list"))?;
            list.borrow_mut().remove(index);
        }
        "index" | "count" => return sequence_search(interp, &Value::List(list.clone()), name, &args),
        "sort" => {
            let key = take_kw(&mut kw, "key");
            let reverse = take_kw(&mut kw, "reverse").is_some_and(|v| v.truthy());
            no_kw(&kw, name)?;
            if !args.is_empty() {
                return Err(Interp::type_error("sort() takes no positional arguments"));
            }
            let items = std::mem::take(&mut *list.borrow_mut());
            match super::sort::sort_values(interp, items.clone(), key, reverse, false) {
                Ok(sorted) => **list.borrow_mut() = sorted,
                Err(error) => {
                    *list.borrow_mut() = items;
                    return Err(error);
                }
            }
        }
        "reverse" => list.borrow_mut().reverse(),
        "copy" => return Ok(Value::list(list.borrow().clone())),
        "clear" => list.borrow_mut().clear(),
        _ => return no_method(interp, &Value::List(list.clone()), name),
    }
    Ok(Value::None)
}

pub fn missing_key(key: &Value) -> Ex {
    Ex::Py(Rc::new(ExcObj::new(ExcKind::KeyError, vec![key.clone()], true)))
}

/// What the methods of an `OrderedDict` raise: `KeyError(*key)` where the key is a tuple.
fn missing_ordered_key(key: &Value) -> Ex {
    match key {
        Value::None | Value::Tuple(_) => Ex::Unsupported("KeyError of an OrderedDict".into()),
        _ => missing_key(key),
    }
}

pub(super) fn dict_get(interp: &mut Interp, dict: &RefCell<Dict>, key: &Value, default: Option<&Value>) -> R<Value> {
    let key = interp.key_ref(key, "dict key")?;
    Ok(dict.borrow().map.get(&key).or(default).cloned().unwrap_or(Value::None))
}

/// The methods of an `OrderedDict` that choose an end: `popitem(last=True)` and
/// `move_to_end(key, last=True)`.
fn ordered_method(interp: &mut Interp, dict: &RefCell<Dict>, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    let (key, args) = match args.split_first() {
        Some((key, rest)) if name == "move_to_end" => (Some(key), rest),
        _ => (None, args),
    };
    let last = match (args, kw.as_slice()) {
        ([], []) => true,
        ([last], []) => interp.truthy(last)?,
        ([], [(keyword, last)]) if &**keyword == "last" => interp.truthy(last)?,
        _ => return unsupported(format!("arguments of OrderedDict.{name}()")),
    };
    if name == "popitem" {
        let map = &mut dict.borrow_mut().map;
        let entry = if last { map.pop() } else { map.pop_first() };
        return entry
            .map(|(key, value)| Value::tuple(vec![key.0, value]))
            .ok_or_else(|| Interp::exc(ExcKind::KeyError, "dictionary is empty"));
    }
    let Some(key) = key else { return unsupported("OrderedDict.move_to_end() without a key") };
    if !last {
        return unsupported("OrderedDict.move_to_end(last=False)");
    }
    let own = interp.key(key.clone())?;
    let map = &mut dict.borrow_mut().map;
    // The key that was there first stays.
    let Some((_, old, _)) = map.get_full(&own) else { return Err(missing_ordered_key(key)) };
    if map.last().is_some_and(|(last, _)| std::ptr::eq(last, old)) {
        return Ok(Value::None);
    }
    let old = Key(old.0.clone());
    if let Some(value) = map.remove(&own) {
        map.insert(old, value);
    }
    Ok(Value::None)
}

fn dict_method(
    interp: &mut Interp,
    receiver: &Value,
    dict: &Rc<RefCell<Dict>>,
    name: &str,
    args: &[Value],
    kw: Kw,
) -> R<Value> {
    if matches!(name, "popitem" | "move_to_end") && dict.borrow().kind.is_ordered() {
        return ordered_method(interp, dict, name, args, &kw);
    }
    if !matches!(name, "update" | "subtract") {
        no_kw(&kw, name)?;
    }
    match name {
        "get" => {
            let ([key], tail) = positional(args, 2, name)?;
            dict_get(interp, dict, key, tail.first())
        }
        "setdefault" | "pop" => {
            let ([value], tail) = positional(args, 2, name)?;
            let default = tail.first();
            if name == "pop" && dict.borrow().map.is_empty() {
                let missing = if dict.borrow().kind.is_ordered() { missing_ordered_key } else { missing_key };
                return default.cloned().ok_or_else(|| missing(value));
            }
            let key = interp.key(value.clone())?;
            if name == "setdefault" {
                let default = default.cloned().unwrap_or(Value::None);
                return Ok(dict.borrow_mut().map.update(key, default, |value| value.clone()));
            }
            let mut dict = dict.borrow_mut();
            dict.map
                .remove(&key)
                .or_else(|| default.cloned())
                .ok_or_else(|| if dict.kind.is_ordered() { missing_ordered_key(value) } else { missing_key(value) })
        }
        "keys" | "values" | "items" => {
            arity(args, 0, 0, name)?;
            let kind = match name {
                "keys" => ViewKind::Keys,
                "values" => ViewKind::Values,
                _ => ViewKind::Items,
            };
            Ok(Value::Obj(Rc::new(Obj::DictView(kind, dict.clone()))))
        }
        "popitem" | "copy" | "clear" | "total" | "elements" if !args.is_empty() => {
            Err(Interp::exc_inexact(ExcKind::TypeError, format!("{name}() takes no arguments")))
        }
        "popitem" => {
            arity(args, 0, 0, name)?;
            let entry = dict.borrow_mut().map.pop();
            entry
                .map(|(key, value)| Value::tuple(vec![key.0, value]))
                .ok_or_else(|| Interp::exc(ExcKind::KeyError, "popitem(): dictionary is empty"))
        }
        "update" if !matches!(dict.borrow().kind, DictKind::Counter) => {
            arity(args, 0, 1, name)?;
            if let Some(source) = args.first() {
                let kind = dict.borrow().kind.clone();
                // Each is there before the next is made, and stays when that fails.
                add_items(interp, &kind, source, &mut |key, value| {
                    dict.borrow_mut().map.insert(key, value);
                })?;
            }
            dict.borrow_mut().map.extend(keyword_items(kw));
            Ok(Value::None)
        }
        "copy" => Ok(Value::Dict(Rc::new(RefCell::new(dict.borrow().clone())))),
        "clear" => {
            dict.borrow_mut().map.clear();
            Ok(Value::None)
        }
        _ if matches!(dict.borrow().kind, DictKind::Counter) => counter_method(interp, receiver, dict, name, args, kw),
        _ => no_method(interp, receiver, name),
    }
}

fn counter_method(
    interp: &mut Interp,
    receiver: &Value,
    dict: &Rc<RefCell<Dict>>,
    name: &str,
    args: &[Value],
    kw: Kw,
) -> R<Value> {
    match name {
        "update" | "subtract" => {
            arity(args, 0, 1, name)?;
            let sign = if name == "update" { 1 } else { -1 };
            if let Some(source) = args.first() {
                counter_update(interp, receiver, source, sign)?;
            }
            if !kw.is_empty() {
                counter_update(interp, receiver, &Value::dict(keyword_items(kw).collect::<Map>()), sign)?;
            }
            Ok(Value::None)
        }
        "most_common" => {
            arity(args, 0, 1, name)?;
            let dict = dict.borrow();
            let limit = match args.first() {
                Some(Value::None) | None => usize::MAX,
                Some(value) => usize::try_from(expect_int(value, "n")?.max(0)).map_err(|_| integer_overflow())?,
            };
            let Some(entries) = super::value::by_count(&dict.map, limit) else {
                return unsupported("most_common with counts that are no numbers");
            };
            Ok(Value::list(entries.into_iter().map(|(key, count)| Value::pair(key.0.clone(), count.clone())).collect()))
        }
        "total" => {
            // Snapshot before addition can invoke user code and mutate the counter.
            let values = Vec::from_iter(dict.borrow().map.values().cloned());
            values.into_iter().try_fold(Value::Int(0), |total, value| interp.binop(BinOp::Add, total, value))
        }
        "elements" => {
            let items = interp.iter_value(&Value::Obj(Rc::new(Obj::DictView(ViewKind::Items, dict.clone()))))?;
            Ok(super::itertools::repeated(items))
        }
        _ => no_method(interp, receiver, name),
    }
}
