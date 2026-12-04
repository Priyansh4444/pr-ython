//! Builtin functions, constructors, and methods of the core types.

use super::interp::{Ex, Interp, Iter, R, as_float, as_int, floor_divmod, unsupported};
use super::objects::{Obj, ViewKind};
use super::value::{
    Dict, DictKind, ExcKind, ExcObj, Key, KeySet, Map, TypeKind, Value, py_eq, range_contains, range_len,
    range_nonempty, range_value,
};
use std::cell::RefCell;
use std::rc::Rc;

pub type Kw = Vec<(Rc<str>, Value)>;

const BUILTINS: &[&str] = &[
    "print",
    "len",
    "str",
    "int",
    "float",
    "bool",
    "list",
    "dict",
    "set",
    "frozenset",
    "tuple",
    "range",
    "enumerate",
    "zip",
    "sorted",
    "reversed",
    "sum",
    "min",
    "max",
    "abs",
    "round",
    "any",
    "all",
    "isinstance",
    "map",
    "filter",
    "open",
    "repr",
    "ord",
    "chr",
    "divmod",
    "next",
    "iter",
    "hex",
    "oct",
    "bin",
    "pow",
    "callable",
    "type",
    "exit",
    "quit",
    "format",
    "bytes",
    "ascii",
    "issubclass",
    "object",
    "NotImplemented",
    "Ellipsis",
    "super",
    "staticmethod",
    "classmethod",
    "property",
    "getattr",
    "setattr",
    "hasattr",
];

pub fn is_builtin_name(name: &str) -> bool {
    BUILTINS.contains(&name) || exception_kind(name).is_some()
}

fn exception_kind(name: &str) -> Option<ExcKind> {
    let kind = ExcKind::from_name(name)?;
    // Module-qualified exceptions are not builtins.
    (!kind.name().contains('.')).then_some(kind)
}

pub fn builtin_value(name: &str) -> Option<Value> {
    if let Some(kind) = exception_kind(name) {
        return Some(Value::ExcType(kind));
    }
    Some(match name {
        "str" => Value::Type(TypeKind::Str),
        "int" => Value::Type(TypeKind::Int),
        "float" => Value::Type(TypeKind::Float),
        "bool" => Value::Type(TypeKind::Bool),
        "list" => Value::Type(TypeKind::List),
        "dict" => Value::Type(TypeKind::Dict),
        "set" => Value::Type(TypeKind::Set),
        "frozenset" => Value::Type(TypeKind::FrozenSet),
        "tuple" => Value::Type(TypeKind::Tuple),
        "bytes" => Value::Type(TypeKind::Bytes),
        "range" => Value::Type(TypeKind::Range),
        "object" => Value::Type(TypeKind::Object),
        "Ellipsis" => Value::Ellipsis,
        "NotImplemented" => Value::Builtin("NotImplemented"),
        other => {
            let name = BUILTINS.iter().find(|n| **n == other)?;
            Value::Builtin(name)
        }
    })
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

pub fn arity(interp: &Interp, args: &[Value], min: usize, max: usize, function: &str) -> R<()> {
    if args.len() < min || args.len() > max {
        return Err(interp.exc_inexact(
            ExcKind::TypeError,
            format!("{function}() takes from {min} to {max} arguments ({} given)", args.len()),
        ));
    }
    Ok(())
}

pub fn expect_str<'a>(interp: &Interp, v: &'a Value, what: &str) -> R<&'a Rc<str>> {
    match v {
        Value::Str(s) => Ok(s),
        other => Err(interp.exc_inexact(ExcKind::TypeError, format!("{what} must be str, not {}", other.type_name()))),
    }
}

pub fn expect_int(interp: &Interp, v: &Value, what: &str) -> R<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(i64::from(*b)),
        other => {
            Err(interp.exc_inexact(ExcKind::TypeError, format!("{what} must be an integer, not {}", other.type_name())))
        }
    }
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
    if s.is_ascii() { byte } else { s[..byte].chars().count() }
}

pub fn ascii_of(repr: &str) -> String {
    let mut out = String::new();
    for c in repr.chars() {
        let code = c as u32;
        if code < 0x80 {
            out.push(c);
        } else if code < 0x100 {
            out.push_str(&format!("\\x{code:02x}"));
        } else if code < 0x10000 {
            out.push_str(&format!("\\u{code:04x}"));
        } else {
            out.push_str(&format!("\\U{code:08x}"));
        }
    }
    out
}

// ------------------------------------------------------------------ builtin functions

pub fn call_builtin(interp: &mut Interp, name: &'static str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if name.contains('.') {
        if name.starts_with("BaseException.") || name.starts_with("object.") {
            return super::classes::call_base_method(interp, name, args, kw);
        }
        return super::modules::call_module_function(interp, name, args, kw);
    }
    match name {
        "NotImplemented" => Err(interp.type_error("'NotImplementedType' object is not callable")),
        "super" => {
            no_kw(&kw, "super")?;
            match <[Value; 2]>::try_from(args) {
                Ok([Value::Class(c), receiver]) => {
                    let ok = match &receiver {
                        Value::Class(r) => r.is_subclass(&c),
                        other => super::classes::isinstance_class(other, &c),
                    };
                    if !ok {
                        return Err(interp.type_error("super(type, obj): obj must be an instance or subtype of type"));
                    }
                    Ok(Value::Obj(Rc::new(Obj::Super(c, receiver))))
                }
                _ => unsupported("super() with these arguments"),
            }
        }
        "staticmethod" | "classmethod" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let f = args.into_iter().next().unwrap();
            Ok(Value::Obj(Rc::new(if name == "staticmethod" { Obj::StaticMethod(f) } else { Obj::ClassMethod(f) })))
        }
        "property" => {
            let mut args = args.into_iter();
            let fget = args.next().or_else(|| take_kw(&mut kw, "fget")).unwrap_or(Value::None);
            let fset = args.next().or_else(|| take_kw(&mut kw, "fset"));
            take_kw(&mut kw, "doc");
            if args.next().is_some() || take_kw(&mut kw, "fdel").is_some() {
                return unsupported("property deleter");
            }
            no_kw(&kw, "property")?;
            if matches!(fget, Value::None) {
                return unsupported("property without a getter");
            }
            Ok(Value::Obj(Rc::new(Obj::Property(fget, fset.filter(|v| !matches!(v, Value::None))))))
        }
        "getattr" | "hasattr" => {
            no_kw(&kw, name)?;
            let max = if name == "getattr" { 3 } else { 2 };
            if args.len() < 2 || args.len() > max {
                return Err(interp.exc_inexact(
                    ExcKind::TypeError,
                    format!(
                        "{name} expected {} arguments, got {}",
                        if name == "getattr" { "2 or 3" } else { "2" },
                        args.len()
                    ),
                ));
            }
            let attr = match &args[1] {
                Value::Str(s) => s.clone(),
                other => {
                    return Err(
                        interp.type_error(format!("attribute name must be string, not '{}'", other.type_name()))
                    );
                }
            };
            if !matches!(
                &args[0],
                Value::Instance(_) | Value::Class(_) | Value::Exc(_) | Value::Module(_) | Value::Obj(_)
            ) || attr.starts_with("__")
            {
                return unsupported(format!("{name}() on {}", args[0].type_name()));
            }
            match interp.get_attr(&args[0], &attr) {
                Ok(v) if name == "getattr" => Ok(v),
                Ok(_) => Ok(Value::Bool(true)),
                Err(Ex::Py(e)) if e.kind == ExcKind::AttributeError && e.class.is_none() => {
                    if name == "hasattr" {
                        Ok(Value::Bool(false))
                    } else if let Some(default) = args.get(2) {
                        Ok(default.clone())
                    } else {
                        Err(Ex::Py(e))
                    }
                }
                Err(e) => Err(e),
            }
        }
        "setattr" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 3, 3, name)?;
            let Value::Str(attr) = &args[1] else {
                return Err(interp.type_error(format!("attribute name must be string, not '{}'", args[1].type_name())));
            };
            set_attr(interp, &args[0], attr, args[2].clone())?;
            Ok(Value::None)
        }
        "print" => {
            let sep = take_kw(&mut kw, "sep");
            let end = take_kw(&mut kw, "end");
            let file = take_kw(&mut kw, "file");
            let flush = take_kw(&mut kw, "flush");
            no_kw(&kw, "print")?;
            let sep = match sep {
                None | Some(Value::None) => " ".to_string(),
                Some(Value::Str(s)) => s.to_string(),
                Some(other) => {
                    return Err(interp.type_error(format!("sep must be None or a string, not {}", other.type_name())));
                }
            };
            let end = match end {
                None | Some(Value::None) => "\n".to_string(),
                Some(Value::Str(s)) => s.to_string(),
                Some(other) => {
                    return Err(interp.type_error(format!("end must be None or a string, not {}", other.type_name())));
                }
            };
            let mut text = String::new();
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    text.push_str(&sep);
                }
                text.push_str(&interp.to_str(arg)?);
            }
            text.push_str(&end);
            write_to(interp, file.as_ref(), &text)?;
            if flush.is_some_and(|f| f.truthy()) {
                interp.commit()?;
                interp.out.flush_stdout();
            }
            Ok(Value::None)
        }
        "len" => {
            no_kw(&kw, "len")?;
            arity(interp, &args, 1, 1, "len")?;
            let n = length(interp, &args[0])?;
            Ok(Value::Int(n as i64))
        }
        "repr" => {
            arity(interp, &args, 1, 1, "repr")?;
            Ok(Value::string(interp.repr(&args[0])?))
        }
        "ascii" => {
            arity(interp, &args, 1, 1, "ascii")?;
            let r = interp.repr(&args[0])?;
            Ok(Value::string(ascii_of(&r)))
        }
        "format" => {
            arity(interp, &args, 1, 2, "format")?;
            let spec = match args.get(1) {
                Some(Value::Str(s)) => s.to_string(),
                None => String::new(),
                Some(_) => return Err(interp.type_error("format() argument 2 must be str")),
            };
            if spec.is_empty() {
                return Ok(Value::string(interp.to_str(&args[0])?));
            }
            Ok(Value::string(super::format::format_value(interp, &args[0], &spec)?))
        }
        "abs" => {
            arity(interp, &args, 1, 1, "abs")?;
            match &args[0] {
                Value::Int(i) => i.checked_abs().map(Value::Int).ok_or_else(|| Ex::Unsupported("overflow".into())),
                Value::Bool(b) => Ok(Value::Int(i64::from(*b))),
                Value::Float(f) => Ok(Value::Float(f.abs())),
                other => Err(interp.type_error(format!("bad operand type for abs(): '{}'", other.type_name()))),
            }
        }
        "round" => round(interp, args, kw),
        "divmod" => {
            arity(interp, &args, 2, 2, "divmod")?;
            let q = interp.binop(super::ast::BinOp::FloorDiv, args[0].clone(), args[1].clone())?;
            let r = interp.binop(super::ast::BinOp::Mod, args[0].clone(), args[1].clone())?;
            Ok(Value::tuple(vec![q, r]))
        }
        "pow" => {
            no_kw(&kw, "pow")?;
            arity(interp, &args, 2, 3, "pow")?;
            if let Some(m) = args.get(2) {
                let (b, e, m) = (
                    expect_int(interp, &args[0], "base")?,
                    expect_int(interp, &args[1], "exp")?,
                    expect_int(interp, m, "mod")?,
                );
                if m == 0 {
                    return Err(interp.exc(ExcKind::ValueError, "pow() 3rd argument cannot be 0"));
                }
                if e < 0 {
                    return unsupported("modular inverse");
                }
                let m128 = i128::from(m);
                let mut result: i128 = 1 % m128;
                let mut base = i128::from(b).rem_euclid(m128);
                let mut e = e;
                while e > 0 {
                    if e & 1 == 1 {
                        result = (result * base).rem_euclid(m128);
                    }
                    base = (base * base).rem_euclid(m128);
                    e >>= 1;
                }
                if m < 0 && result > 0 {
                    result += m128;
                }
                return Ok(Value::Int(result as i64));
            }
            interp.binop(super::ast::BinOp::Pow, args[0].clone(), args[1].clone())
        }
        "ord" => {
            arity(interp, &args, 1, 1, "ord")?;
            match &args[0] {
                Value::Str(s) if char_len(s) == 1 => Ok(Value::Int(s.chars().next().unwrap() as i64)),
                Value::Bytes(b) if b.len() == 1 => Ok(Value::Int(i64::from(b[0]))),
                Value::Str(s) => Err(interp
                    .type_error(format!("ord() expected a character, but string of length {} found", char_len(s)))),
                other => {
                    Err(interp
                        .type_error(format!("ord() expected string of length 1, but {} found", other.type_name())))
                }
            }
        }
        "chr" => {
            arity(interp, &args, 1, 1, "chr")?;
            let i = expect_int(interp, &args[0], "chr() argument")?;
            match u32::try_from(i).ok().and_then(char::from_u32) {
                Some(c) => Ok(Value::string(c.to_string())),
                None if (0xD800..0xE000).contains(&i) => unsupported("surrogate code points"),
                None => Err(interp.exc(ExcKind::ValueError, "chr() arg not in range(0x110000)")),
            }
        }
        "hex" | "oct" | "bin" => {
            arity(interp, &args, 1, 1, name)?;
            let i = expect_int(interp, &args[0], name)?;
            let digits = match name {
                "hex" => format!("{:x}", i.unsigned_abs()),
                "oct" => format!("{:o}", i.unsigned_abs()),
                _ => format!("{:b}", i.unsigned_abs()),
            };
            let prefix = match name {
                "hex" => "0x",
                "oct" => "0o",
                _ => "0b",
            };
            Ok(Value::string(format!("{}{prefix}{digits}", if i < 0 { "-" } else { "" })))
        }
        "isinstance" => {
            arity(interp, &args, 2, 2, "isinstance")?;
            Ok(Value::Bool(isinstance(interp, &args[0], &args[1])?))
        }
        "issubclass" => {
            arity(interp, &args, 2, 2, "issubclass")?;
            issubclass(interp, &args[0], &args[1]).map(Value::Bool)
        }
        "callable" => {
            arity(interp, &args, 1, 1, "callable")?;
            Ok(Value::Bool(match &args[0] {
                Value::Func(_)
                | Value::Builtin(_)
                | Value::Method(_)
                | Value::Type(_)
                | Value::ExcType(_)
                | Value::Class(_)
                | Value::Bound(_) => true,
                Value::Instance(_) => super::classes::has_special(&args[0], "__call__"),
                Value::Obj(o) => matches!(
                    &**o,
                    Obj::Partial(..)
                        | Obj::ItemGetter(_)
                        | Obj::AttrGetter(_)
                        | Obj::Cached(..)
                        | Obj::StaticMethod(_)
                        | Obj::ClassMethod(_)
                ),
                _ => false,
            }))
        }
        "type" => {
            arity(interp, &args, 1, 1, "type")?;
            type_of(&args[0])
        }
        "exit" | "quit" => {
            let code = args.into_iter().next().unwrap_or(Value::None);
            let mut obj = ExcObj::new(ExcKind::SystemExit, vec![code.clone()], true);
            obj.attrs.push(("code", code));
            Err(Ex::Py(Rc::new(obj)))
        }
        "any" | "all" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let want = name == "any";
            if let Value::Range(range) = &args[0] {
                let (start, stop, step) = **range;
                let answer = if want {
                    let first_nonzero = if start == 0 { step } else { start };
                    range_nonempty(first_nonzero, stop, step)
                } else {
                    !range_contains(start, stop, step, 0)
                };
                return Ok(Value::Bool(answer));
            }
            let it = interp.iter(&args[0])?;
            while let Some(v) = interp.next(&it)? {
                if interp.truthy(&v)? == want {
                    return Ok(Value::Bool(want));
                }
            }
            Ok(Value::Bool(!want))
        }
        "sum" => sum(interp, args, kw),
        "min" | "max" => min_max(interp, name == "max", args, kw),
        "sorted" => {
            let key = take_kw(&mut kw, "key");
            let reverse = take_kw(&mut kw, "reverse").is_some_and(|v| v.truthy());
            no_kw(&kw, "sorted")?;
            arity(interp, &args, 1, 1, "sorted")?;
            let items = interp.to_vec_unordered(&args[0])?;
            let from_set = matches!(args[0], Value::Set(_) | Value::FrozenSet(_));
            let sorted = sort_values(interp, items, key, reverse, from_set)?;
            Ok(Value::list(sorted))
        }
        "reversed" => {
            arity(interp, &args, 1, 1, "reversed")?;
            match &args[0] {
                Value::List(l) => {
                    let len = l.borrow().len();
                    Ok(interp.make_iter(Iter::Reversed(l.clone(), len)))
                }
                Value::Tuple(_) | Value::Str(_) | Value::Range(_) | Value::Bytes(_) => {
                    let mut items = interp.to_vec(&args[0])?;
                    items.reverse();
                    Ok(interp.make_iter(Iter::Values(items.into_iter())))
                }
                Value::Dict(d) => {
                    let mut keys: Vec<Value> = d.borrow().map.keys().map(|k| k.0.clone()).collect();
                    keys.reverse();
                    Ok(interp.make_iter(Iter::Values(keys.into_iter())))
                }
                other => Err(interp.type_error(format!("'{}' object is not reversible", other.type_name()))),
            }
        }
        "enumerate" => {
            let start = take_kw(&mut kw, "start");
            no_kw(&kw, "enumerate")?;
            arity(interp, &args, 1, 2, "enumerate")?;
            let start = match args.get(1).or(start.as_ref()) {
                Some(v) => expect_int(interp, v, "start")?,
                None => 0,
            };
            let it = interp.iter(&args[0])?;
            Ok(interp.make_iter(Iter::Enumerate(it, start)))
        }
        "zip" => {
            let strict = take_kw(&mut kw, "strict").is_some_and(|v| v.truthy());
            no_kw(&kw, "zip")?;
            let mut iters = Vec::with_capacity(args.len());
            for a in &args {
                iters.push(interp.iter(a)?);
            }
            Ok(interp.make_iter(Iter::Zip(iters, strict)))
        }
        "map" => {
            no_kw(&kw, "map")?;
            if args.len() < 2 {
                return Err(interp.exc(ExcKind::TypeError, "map() must have at least two arguments."));
            }
            let mut args = args.into_iter();
            let func = args.next().unwrap();
            let mut iters = Vec::new();
            for a in args {
                iters.push(interp.iter(&a)?);
            }
            Ok(interp.make_iter(Iter::Map(func, iters)))
        }
        "filter" => {
            no_kw(&kw, "filter")?;
            arity(interp, &args, 2, 2, "filter")?;
            let it = interp.iter(&args[1])?;
            Ok(interp.make_iter(Iter::Filter(args[0].clone(), it)))
        }
        "iter" => {
            arity(interp, &args, 1, 1, "iter")?;
            interp.iter(&args[0])
        }
        "next" => {
            arity(interp, &args, 1, 2, "next")?;
            if let Value::Instance(_) = &args[0]
                && super::classes::has_special(&args[0], "__next__")
            {
                return match super::classes::call_special(interp, &args[0], "__next__", Vec::new()) {
                    Ok(v) => Ok(v.unwrap()),
                    Err(Ex::Py(e)) if e.kind == ExcKind::StopIteration && args.len() == 2 => Ok(args[1].clone()),
                    Err(e) => Err(e),
                };
            }
            if !matches!(args[0], Value::Iter(_)) {
                return Err(interp.type_error(format!("'{}' object is not an iterator", args[0].type_name())));
            }
            match interp.next(&args[0])? {
                Some(v) => Ok(v),
                None => match args.get(1) {
                    Some(default) => Ok(default.clone()),
                    None => Err(Ex::Py(Rc::new(ExcObj::new(ExcKind::StopIteration, Vec::new(), true)))),
                },
            }
        }
        "open" => super::modules::open(interp, args, kw),
        _ => unsupported(format!("builtin {name}")),
    }
}

fn write_to(interp: &mut Interp, file: Option<&Value>, text: &str) -> R<()> {
    match file {
        None | Some(Value::None) => {
            interp.write_stdout(text);
            Ok(())
        }
        Some(Value::Obj(obj)) => match &**obj {
            Obj::Stream(1) => {
                interp.write_stdout(text);
                Ok(())
            }
            Obj::Stream(2) => {
                interp.write_stderr(text);
                Ok(())
            }
            Obj::File(_) => super::modules::file_write(interp, obj, &Value::str(text)).map(|_| ()),
            _ => unsupported("print to this file object"),
        },
        Some(_) => unsupported("print to this file object"),
    }
}

pub fn length(interp: &mut Interp, v: &Value) -> R<usize> {
    if let Value::Instance(_) = v {
        return match super::classes::call_special(interp, v, "__len__", Vec::new())? {
            Some(Value::Int(n)) if n >= 0 => Ok(n as usize),
            Some(Value::Int(_)) => Err(interp.exc(ExcKind::ValueError, "__len__() should return >= 0")),
            Some(Value::Bool(b)) => Ok(usize::from(b)),
            Some(other) => {
                Err(interp.type_error(format!("'{}' object cannot be interpreted as an integer", other.type_name())))
            }
            None => Err(interp.type_error(format!("object of type '{}' has no len()", v.type_name()))),
        };
    }
    Ok(match v {
        Value::Str(s) => char_len(s),
        Value::Bytes(b) => b.len(),
        Value::List(l) => l.borrow().len(),
        Value::Tuple(t) => t.len(),
        Value::Dict(d) => d.borrow().map.len(),
        Value::Set(s) => s.borrow().len(),
        Value::FrozenSet(s) => s.len(),
        Value::Range(r) => isize::try_from(range_len(r.0, r.1, r.2))
            .map_err(|_| interp.exc(ExcKind::OverflowError, "Python int too large to convert to C ssize_t"))?
            as usize,
        Value::Obj(o) => match &**o {
            Obj::DictView(_, d) => d.borrow().map.len(),
            _ => return unsupported(format!("len() of {}", o.type_name())),
        },
        other => {
            return Err(interp.type_error(format!("object of type '{}' has no len()", other.type_name())));
        }
    })
}

fn round(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let ndigits = take_kw(&mut kw, "ndigits");
    no_kw(&kw, "round")?;
    arity(interp, &args, 1, 2, "round")?;
    let ndigits = args.get(1).cloned().or(ndigits).unwrap_or(Value::None);
    match (&args[0], ndigits) {
        (Value::Int(_) | Value::Bool(_), Value::None) => Ok(Value::Int(as_int(&args[0]))),
        (Value::Int(_) | Value::Bool(_), n) => {
            let x = as_int(&args[0]);
            let n = expect_int(interp, &n, "ndigits")?;
            if n >= 0 {
                return Ok(Value::Int(x));
            }
            if n < -18 {
                return Ok(Value::Int(0));
            }
            let m = 10i64.pow((-n) as u32);
            let (q, r) = floor_divmod(x, m).unwrap();
            let twice = r * 2;
            let q = if twice > m || (twice == m && q % 2 != 0) { q + 1 } else { q };
            q.checked_mul(m).map(Value::Int).ok_or_else(|| Ex::Unsupported("overflow".into()))
        }
        (Value::Float(f), Value::None) => {
            if f.is_nan() {
                return Err(interp.exc(ExcKind::ValueError, "cannot convert float NaN to integer"));
            }
            if f.is_infinite() {
                return Err(interp.exc(ExcKind::OverflowError, "cannot convert float infinity to integer"));
            }
            let r = f.round_ties_even();
            if r.abs() >= 9.2e18 {
                return unsupported("large integer");
            }
            Ok(Value::Int(r as i64))
        }
        (Value::Float(f), n) => {
            let n = expect_int(interp, &n, "ndigits")?;
            if !f.is_finite() {
                return Ok(Value::Float(*f));
            }
            if !(0..=300).contains(&n) {
                return unsupported("round() with extreme ndigits");
            }
            let text = super::format::fixed(*f, n as usize);
            let value: f64 = text.parse().unwrap_or(*f);
            Ok(Value::Float(value))
        }
        (other, _) => Err(interp.type_error(format!("type {} doesn't define __round__ method", other.type_name()))),
    }
}

fn sum(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let start = take_kw(&mut kw, "start");
    no_kw(&kw, "sum")?;
    arity(interp, &args, 1, 2, "sum")?;
    let start = args.get(1).cloned().or(start).unwrap_or(Value::Int(0));
    if matches!(start, Value::Str(_)) {
        return Err(interp.type_error("sum() can't sum strings [use ''.join(seq) instead]"));
    }
    // Closed form for integer ranges.
    if let (Value::Range(r), Value::Int(s)) = (&args[0], &start) {
        let (a, _, step) = **r;
        let n = range_len(r.0, r.1, r.2);
        if n == 0 {
            return Ok(start);
        }
        let endpoints = i128::from(a) + range_value(a, step, n - 1);
        let total = if n % 2 == 0 { (n / 2) * endpoints } else { n * (endpoints / 2) } + i128::from(*s);
        return i64::try_from(total).map(Value::Int).map_err(|_| Ex::Unsupported("integer overflow".into()));
    }
    let ordered_floats = matches!(args[0], Value::Set(_) | Value::FrozenSet(_));
    let items = interp.to_vec_unordered(&args[0])?;
    let mut iter = items.into_iter();
    let mut result = start;
    // Integer fast path.
    if let Value::Int(_) | Value::Bool(_) = result {
        let mut acc = as_int(&result);
        loop {
            match iter.next() {
                Some(v @ (Value::Int(_) | Value::Bool(_))) => {
                    acc = acc.checked_add(as_int(&v)).ok_or_else(|| Ex::Unsupported("integer overflow".into()))?;
                }
                Some(other) => {
                    result = interp.binop(super::ast::BinOp::Add, Value::Int(acc), other)?;
                    break;
                }
                None => return Ok(Value::Int(acc)),
            }
        }
    }
    if let Value::Float(f) = result {
        if ordered_floats {
            return unsupported("float sum over a set");
        }
        let mut total = f;
        let mut c = 0.0f64;
        loop {
            match iter.next() {
                Some(Value::Float(x)) => {
                    let t = total + x;
                    if total.abs() >= x.abs() {
                        c += (total - t) + x;
                    } else {
                        c += (x - t) + total;
                    }
                    total = t;
                }
                Some(v @ (Value::Int(_) | Value::Bool(_))) => {
                    let x = as_float(&v)?;
                    let t = total + x;
                    if total.abs() >= x.abs() {
                        c += (total - t) + x;
                    } else {
                        c += (x - t) + total;
                    }
                    total = t;
                }
                Some(other) => {
                    if c != 0.0 && c.is_finite() {
                        total += c;
                    }
                    result = interp.binop(super::ast::BinOp::Add, Value::Float(total), other)?;
                    break;
                }
                None => {
                    if c != 0.0 && c.is_finite() {
                        total += c;
                    }
                    return Ok(Value::Float(total));
                }
            }
        }
    }
    for v in iter {
        result = interp.binop(super::ast::BinOp::Add, result, v)?;
    }
    Ok(result)
}

fn min_max(interp: &mut Interp, is_max: bool, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let name = if is_max { "max" } else { "min" };
    let key = take_kw(&mut kw, "key");
    let default = take_kw(&mut kw, "default");
    no_kw(&kw, name)?;
    if let [Value::Range(range)] = args.as_slice()
        && key.as_ref().is_none_or(|key| matches!(key, Value::None))
    {
        let (start, stop, step) = **range;
        if !range_nonempty(start, stop, step) {
            return default
                .ok_or_else(|| interp.exc(ExcKind::ValueError, format!("{name}() iterable argument is empty")));
        }
        let endpoint = if is_max == (step > 0) {
            let count = range_len(start, stop, step);
            range_value(start, step, count - 1)
        } else {
            i128::from(start)
        };
        return Ok(Value::Int(endpoint as i64));
    }
    let items = match args.len() {
        0 => {
            return Err(interp.type_error(format!("{name} expected at least 1 argument, got 0")));
        }
        1 => {
            if matches!(args[0], Value::Set(_) | Value::FrozenSet(_)) && key.is_some() {
                interp.to_vec(&args[0])?
            } else {
                interp.to_vec_unordered(&args[0])?
            }
        }
        _ => {
            if default.is_some() {
                return Err(interp
                    .type_error(format!("Cannot specify a default for {name}() with multiple positional arguments")));
            }
            args
        }
    };
    let key = key.filter(|k| !matches!(k, Value::None));
    let mut best: Option<(Value, Value)> = None;
    for item in items {
        let k = match &key {
            Some(f) => interp.call(f.clone(), vec![item.clone()], Vec::new())?,
            None => item.clone(),
        };
        if let Value::Float(f) = &k
            && f.is_nan()
        {
            return unsupported("NaN in min/max");
        }
        best = match best {
            None => Some((k, item)),
            Some((bk, bv)) => {
                let op = if is_max { super::ast::CmpOp::Gt } else { super::ast::CmpOp::Lt };
                if interp.compare(op, &k, &bk)? { Some((k, item)) } else { Some((bk, bv)) }
            }
        };
    }
    match best {
        Some((_, v)) => Ok(v),
        None => match default {
            Some(d) => Ok(d),
            None => Err(interp.exc(ExcKind::ValueError, format!("{name}() iterable argument is empty"))),
        },
    }
}

/// Stable merge sort using only `<`, matching `CPython`'s sort for consistent orders.
pub fn sort_values(
    interp: &mut Interp,
    items: Vec<Value>,
    key: Option<Value>,
    reverse: bool,
    from_set: bool,
) -> R<Vec<Value>> {
    let key = key.filter(|k| !matches!(k, Value::None));
    let mut pairs: Vec<(Value, Value)> = Vec::with_capacity(items.len());
    for item in items {
        let k = match &key {
            Some(f) => interp.call(f.clone(), vec![item.clone()], Vec::new())?,
            None => item.clone(),
        };
        if has_nan(&k) {
            return unsupported("sorting NaN values");
        }
        pairs.push((k, item));
    }
    if reverse {
        pairs.reverse();
    }
    let sorted = merge_sort(interp, pairs)?;
    let mut out: Vec<Value> = Vec::with_capacity(sorted.len());
    if from_set && key.is_some() {
        // Equal keys would expose the set's internal order.
        for pair in sorted.windows(2) {
            if !interp.compare(super::ast::CmpOp::Lt, &pair[0].0, &pair[1].0)?
                && !interp.compare(super::ast::CmpOp::Lt, &pair[1].0, &pair[0].0)?
            {
                return unsupported("sorting a set with tied keys");
            }
        }
    }
    out.extend(sorted.into_iter().map(|(_, v)| v));
    if reverse {
        out.reverse();
    }
    Ok(out)
}

fn has_nan(v: &Value) -> bool {
    match v {
        Value::Float(f) => f.is_nan(),
        Value::Tuple(t) => t.iter().any(has_nan),
        Value::List(l) => l.borrow().iter().any(has_nan),
        _ => false,
    }
}

fn merge_sort(interp: &mut Interp, mut items: Vec<(Value, Value)>) -> R<Vec<(Value, Value)>> {
    let n = items.len();
    if n <= 1 {
        return Ok(items);
    }
    // Insertion sort for small runs.
    if n <= 16 {
        for i in 1..n {
            let mut j = i;
            while j > 0 && interp.compare(super::ast::CmpOp::Lt, &items[j].0, &items[j - 1].0)? {
                items.swap(j, j - 1);
                j -= 1;
            }
        }
        return Ok(items);
    }
    let right = items.split_off(n / 2);
    let left = merge_sort(interp, items)?;
    let right = merge_sort(interp, right)?;
    let mut out = Vec::with_capacity(n);
    let mut li = left.into_iter().peekable();
    let mut ri = right.into_iter().peekable();
    loop {
        match (li.peek(), ri.peek()) {
            (Some(l), Some(r)) => {
                if interp.compare(super::ast::CmpOp::Lt, &r.0, &l.0)? {
                    out.push(ri.next().unwrap());
                } else {
                    out.push(li.next().unwrap());
                }
            }
            (Some(_), None) => out.push(li.next().unwrap()),
            (None, Some(_)) => out.push(ri.next().unwrap()),
            (None, None) => break,
        }
    }
    Ok(out)
}

pub fn isinstance(interp: &mut Interp, v: &Value, t: &Value) -> R<bool> {
    match t {
        Value::Tuple(types) => {
            for t in types.iter() {
                if isinstance(interp, v, t)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Value::Type(kind) => Ok(match kind {
            TypeKind::Int => matches!(v, Value::Int(_) | Value::Bool(_)),
            TypeKind::Bool => matches!(v, Value::Bool(_)),
            TypeKind::Float => matches!(v, Value::Float(_)),
            TypeKind::Str => matches!(v, Value::Str(_)),
            TypeKind::List => matches!(v, Value::List(_)),
            TypeKind::Tuple => matches!(v, Value::Tuple(_)),
            TypeKind::Dict => matches!(v, Value::Dict(_)),
            TypeKind::Set => matches!(v, Value::Set(_)),
            TypeKind::FrozenSet => matches!(v, Value::FrozenSet(_)),
            TypeKind::Bytes => matches!(v, Value::Bytes(_)),
            TypeKind::Range => matches!(v, Value::Range(_)),
            TypeKind::NoneType => matches!(v, Value::None),
            TypeKind::Object => true,
            TypeKind::Path => matches!(v, Value::Obj(o) if matches!(&**o, Obj::Path(_))),
            TypeKind::DefaultDict => {
                matches!(v, Value::Dict(d) if matches!(d.borrow().kind, DictKind::Default(_)))
            }
            TypeKind::Counter => matches!(v, Value::Dict(d) if matches!(d.borrow().kind, DictKind::Counter)),
            TypeKind::OrderedDict => {
                matches!(v, Value::Dict(d) if matches!(d.borrow().kind, DictKind::Ordered))
            }
        }),
        Value::ExcType(kind) => Ok(matches!(v, Value::Exc(e) if e.kind.is_subclass(*kind))),
        Value::Class(c) => Ok(super::classes::isinstance_class(v, c)),
        _ => unsupported("isinstance with a non-builtin class"),
    }
}

pub fn issubclass(interp: &mut Interp, a: &Value, t: &Value) -> R<bool> {
    if let Value::Tuple(types) = t {
        for t in types.iter() {
            if issubclass(interp, a, t)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    match (a, t) {
        (Value::Class(x), Value::Class(y)) => Ok(x.is_subclass(y)),
        (Value::Class(_), Value::Type(TypeKind::Object)) => Ok(true),
        (Value::Class(x), Value::ExcType(k)) => Ok(x.exc_base.is_some_and(|b| b.is_subclass(*k))),
        (Value::ExcType(x), Value::ExcType(y)) => Ok(x.is_subclass(*y)),
        (Value::ExcType(_), Value::Class(_)) => Ok(false),
        (Value::Type(_) | Value::ExcType(_) | Value::Class(_), _) => unsupported("issubclass with these types"),
        _ => Err(interp.type_error("issubclass() arg 1 must be a class")),
    }
}

pub fn type_of(v: &Value) -> R<Value> {
    Ok(Value::Type(match v {
        Value::Int(_) => TypeKind::Int,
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
        Value::Range(_) => TypeKind::Range,
        Value::Exc(e) => {
            return Ok(match &e.class {
                Some(c) => Value::Class(c.clone()),
                None => Value::ExcType(e.kind),
            });
        }
        Value::Instance(i) => return Ok(Value::Class(i.class.clone())),
        Value::Obj(o) if matches!(&**o, Obj::Path(_)) => TypeKind::Path,
        _ => return unsupported("type() of this object"),
    }))
}

// ------------------------------------------------------------------ constructors

pub fn construct(interp: &mut Interp, kind: TypeKind, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match kind {
        TypeKind::Str => {
            if args.len() >= 2 || !kw.is_empty() {
                let encoding = args.get(1).cloned().or_else(|| take_kw(&mut kw, "encoding"));
                let errors = args.get(2).cloned().or_else(|| take_kw(&mut kw, "errors"));
                no_kw(&kw, "str")?;
                return match &args[0] {
                    Value::Bytes(b) => decode_bytes(interp, b, encoding, errors),
                    _ => unsupported("str() with encoding of non-bytes"),
                };
            }
            match args.first() {
                None => Ok(Value::str("")),
                Some(v) => Ok(Value::string(interp.to_str(v)?)),
            }
        }
        TypeKind::Int => {
            let base = take_kw(&mut kw, "base");
            no_kw(&kw, "int")?;
            arity(interp, &args, 0, 2, "int")?;
            let base = args.get(1).cloned().or(base);
            let Some(v) = args.first() else {
                return Ok(Value::Int(0));
            };
            if let Some(base) = base {
                let base = expect_int(interp, &base, "base")?;
                let Value::Str(s) = v else {
                    return Err(interp.type_error("int() can't convert non-string with explicit base"));
                };
                return parse_int(interp, s, base);
            }
            match v {
                Value::Int(i) => Ok(Value::Int(*i)),
                Value::Bool(b) => Ok(Value::Int(i64::from(*b))),
                Value::Float(f) => {
                    if f.is_nan() {
                        return Err(interp.exc(ExcKind::ValueError, "cannot convert float NaN to integer"));
                    }
                    if f.is_infinite() {
                        return Err(interp.exc(ExcKind::OverflowError, "cannot convert float infinity to integer"));
                    }
                    let t = f.trunc();
                    if t.abs() >= 9.2e18 {
                        return unsupported("large integer");
                    }
                    Ok(Value::Int(t as i64))
                }
                Value::Str(s) => parse_int(interp, s, 10),
                Value::Bytes(b) => match std::str::from_utf8(b) {
                    Ok(s) => parse_int(interp, s, 10),
                    Err(_) => unsupported("int() of non-UTF-8 bytes"),
                },
                other => Err(interp.type_error(format!(
                    "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                    other.type_name()
                ))),
            }
        }
        TypeKind::Float => {
            no_kw(&kw, "float")?;
            arity(interp, &args, 0, 1, "float")?;
            match args.first() {
                None => Ok(Value::Float(0.0)),
                Some(Value::Float(f)) => Ok(Value::Float(*f)),
                Some(v @ (Value::Int(_) | Value::Bool(_))) => Ok(Value::Float(as_float(v)?)),
                Some(Value::Str(s)) => parse_float(interp, s),
                Some(other) => Err(interp.type_error(format!(
                    "float() argument must be a string or a real number, not '{}'",
                    other.type_name()
                ))),
            }
        }
        TypeKind::Bool => {
            arity(interp, &args, 0, 1, "bool")?;
            Ok(Value::Bool(match args.first() {
                Some(v) => interp.truthy(v)?,
                None => false,
            }))
        }
        TypeKind::List => {
            no_kw(&kw, "list")?;
            arity(interp, &args, 0, 1, "list")?;
            match args.first() {
                None => Ok(Value::list(Vec::new())),
                Some(v) => Ok(Value::list(interp.to_vec(v)?)),
            }
        }
        TypeKind::Tuple => {
            no_kw(&kw, "tuple")?;
            arity(interp, &args, 0, 1, "tuple")?;
            match args.first() {
                None => Ok(Value::tuple(Vec::new())),
                Some(Value::Tuple(t)) => Ok(Value::Tuple(t.clone())),
                Some(v) => Ok(Value::tuple(interp.to_vec(v)?)),
            }
        }
        TypeKind::Set | TypeKind::FrozenSet => {
            no_kw(&kw, "set")?;
            arity(interp, &args, 0, 1, "set")?;
            let mut set = KeySet::default();
            if let Some(v) = args.first() {
                for item in interp.to_vec_unordered(v)? {
                    set.insert(interp.key(item)?);
                }
            }
            Ok(if kind == TypeKind::Set { Value::set(set) } else { Value::FrozenSet(Rc::new(set)) })
        }
        TypeKind::Dict | TypeKind::OrderedDict => {
            arity(interp, &args, 0, 1, "dict")?;
            let mut map = Map::default();
            if let Some(v) = args.first() {
                for (k, v) in interp.mapping_items(v)? {
                    map.insert(k, v);
                }
            }
            for (k, v) in kw {
                map.insert(Key(Value::Str(k)), v);
            }
            let kind = if kind == TypeKind::Dict { DictKind::Plain } else { DictKind::Ordered };
            Ok(Value::Dict(Rc::new(RefCell::new(Dict { map, kind }))))
        }
        TypeKind::DefaultDict => {
            no_kw(&kw, "defaultdict")?;
            let mut args = args.into_iter();
            let factory = args.next().unwrap_or(Value::None);
            let mut map = Map::default();
            if let Some(init) = args.next() {
                for (k, v) in interp.mapping_items(&init)? {
                    map.insert(k, v);
                }
            }
            Ok(Value::Dict(Rc::new(RefCell::new(Dict { map, kind: DictKind::Default(factory) }))))
        }
        TypeKind::Counter => {
            arity(interp, &args, 0, 1, "Counter")?;
            let counter = Value::Dict(Rc::new(RefCell::new(Dict { map: Map::default(), kind: DictKind::Counter })));
            if let Some(init) = args.first() {
                counter_update(interp, &counter, init, 1)?;
            }
            if !kw.is_empty() {
                let mut map = Map::default();
                for (k, v) in kw {
                    map.insert(Key(Value::Str(k)), v);
                }
                counter_update(interp, &counter, &Value::dict(map), 1)?;
            }
            Ok(counter)
        }
        TypeKind::Bytes => {
            let encoding = take_kw(&mut kw, "encoding");
            no_kw(&kw, "bytes")?;
            match (args.first(), args.get(1).or(encoding.as_ref())) {
                (None, _) => Ok(Value::Bytes(Rc::from(Vec::new()))),
                (Some(Value::Str(s)), Some(_)) => Ok(Value::Bytes(Rc::from(s.as_bytes().to_vec()))),
                (Some(Value::Int(n)), None) => Ok(Value::Bytes(Rc::from(vec![0u8; (*n).max(0) as usize]))),
                (Some(Value::Bytes(b)), None) => Ok(Value::Bytes(b.clone())),
                (Some(v @ (Value::List(_) | Value::Tuple(_))), None) => {
                    let mut out = Vec::new();
                    for item in interp.to_vec(v)? {
                        match item {
                            Value::Int(i) if (0..256).contains(&i) => out.push(i as u8),
                            _ => return Err(interp.exc(ExcKind::ValueError, "bytes must be in range(0, 256)")),
                        }
                    }
                    Ok(Value::Bytes(Rc::from(out)))
                }
                _ => unsupported("bytes() constructor form"),
            }
        }
        TypeKind::Range => {
            no_kw(&kw, "range")?;
            let mut ints = Vec::new();
            for a in &args {
                match a {
                    Value::Int(i) => ints.push(*i),
                    Value::Bool(b) => ints.push(i64::from(*b)),
                    other => {
                        return Err(interp.type_error(format!(
                            "'{}' object cannot be interpreted as an integer",
                            other.type_name()
                        )));
                    }
                }
            }
            let (start, stop, step) = match ints.as_slice() {
                [stop] => (0, *stop, 1),
                [start, stop] => (*start, *stop, 1),
                [start, stop, step] => (*start, *stop, *step),
                [] => return Err(interp.type_error("range expected at least 1 argument, got 0")),
                _ => return Err(interp.type_error("range expected at most 3 arguments")),
            };
            if step == 0 {
                return Err(interp.exc(ExcKind::ValueError, "range() arg 3 must not be zero"));
            }
            Ok(Value::Range(Rc::new((start, stop, step))))
        }
        TypeKind::Path => super::modules::path_new(interp, args, kw),
        TypeKind::Object | TypeKind::NoneType => unsupported("object()"),
    }
}

pub fn parse_int(interp: &Interp, s: &str, base: i64) -> R<Value> {
    let invalid = || {
        interp.exc(
            ExcKind::ValueError,
            format!("invalid literal for int() with base {base}: {}", Value::str(s).repr_string()),
        )
    };
    if !(base == 0 || (2..=36).contains(&base)) {
        return Err(interp.exc(ExcKind::ValueError, "int() base must be >= 2 and <= 36, or 0"));
    }
    let t = s.trim_matches(py_isspace);
    let (negative, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let mut base = base as u32;
    let mut digits = digits;
    let lower = digits.to_ascii_lowercase();
    for (prefix, b) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if lower.starts_with(prefix) && (base == b || base == 0) {
            digits = &digits[2..];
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
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    match i64::from_str_radix(&clean, base) {
        Ok(v) => Ok(Value::Int(if negative { -v } else { v })),
        Err(e) if matches!(e.kind(), std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow) => {
            unsupported("integer overflow")
        }
        Err(_) => Err(invalid()),
    }
}

pub fn parse_float(interp: &Interp, s: &str) -> R<Value> {
    let t = s.trim_matches(py_isspace);
    let lower = t.to_ascii_lowercase();
    let unsigned = lower.trim_start_matches(['+', '-']);
    let negative = lower.starts_with('-');
    let special = match unsigned {
        "inf" | "infinity" => Some(f64::INFINITY),
        "nan" => Some(f64::NAN),
        _ => None,
    };
    if let Some(v) = special
        && lower.len() - unsigned.len() <= 1
    {
        return Ok(Value::Float(if negative { -v } else { v }));
    }
    let valid_underscores = !t.starts_with('_')
        && !t.ends_with('_')
        && !t.contains("__")
        && t.char_indices().all(|(i, c)| {
            c != '_' || {
                let prev = t[..i].chars().last().unwrap_or(' ');
                let next = t[i + 1..].chars().next().unwrap_or(' ');
                prev.is_ascii_digit() && next.is_ascii_digit()
            }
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
    Err(interp.exc(ExcKind::ValueError, format!("could not convert string to float: {}", Value::str(s).repr_string())))
}

pub fn decode_bytes(interp: &Interp, b: &[u8], encoding: Option<Value>, errors: Option<Value>) -> R<Value> {
    let encoding = match &encoding {
        None => "utf-8".to_string(),
        Some(Value::Str(s)) => s.to_ascii_lowercase().replace('_', "-"),
        Some(_) => return Err(interp.type_error("decode() argument 'encoding' must be str")),
    };
    let errors = match &errors {
        None => "strict".to_string(),
        Some(Value::Str(s)) => s.to_string(),
        Some(_) => return Err(interp.type_error("decode() argument 'errors' must be str")),
    };
    match encoding.as_str() {
        "utf-8" | "utf8" => match std::str::from_utf8(b) {
            Ok(s) => Ok(Value::str(s)),
            Err(_) if errors == "replace" => Ok(Value::string(String::from_utf8_lossy(b).into_owned())),
            Err(_) if errors == "ignore" => {
                let lossy = String::from_utf8_lossy(b);
                Ok(Value::string(lossy.replace('\u{FFFD}', "")))
            }
            Err(e) => {
                if errors != "strict" {
                    return unsupported("decode error handler");
                }
                let pos = e.valid_up_to();
                let byte = b[pos];
                let reason = if (0x80..0xC2).contains(&byte) || byte > 0xF4 {
                    "invalid start byte"
                } else if e.error_len().is_none() {
                    "unexpected end of data"
                } else {
                    "invalid continuation byte"
                };
                Err(interp.exc_inexact(
                    ExcKind::UnicodeDecodeError,
                    format!("'utf-8' codec can't decode byte 0x{byte:02x} in position {pos}: {reason}"),
                ))
            }
        },
        "ascii" | "us-ascii" if b.is_ascii() => Ok(Value::str(std::str::from_utf8(b).unwrap())),
        "latin-1" | "latin1" | "iso-8859-1" | "iso8859-1" => Ok(Value::string(b.iter().map(|&c| c as char).collect())),
        _ => unsupported(format!("codec {encoding}")),
    }
}

pub fn counter_update(interp: &mut Interp, counter: &Value, source: &Value, sign: i64) -> R<()> {
    let Value::Dict(d) = counter else {
        return unsupported("counter update");
    };
    match source {
        Value::Dict(other) => {
            let pairs: Vec<(Key, Value)> = other.borrow().map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            for (k, v) in pairs {
                let current = d.borrow().map.get(&k).cloned().unwrap_or(Value::Int(0));
                let delta = if sign < 0 { interp.binop(super::ast::BinOp::Mul, v, Value::Int(-1))? } else { v };
                let new = interp.binop(super::ast::BinOp::Add, current, delta)?;
                d.borrow_mut().map.insert(k, new);
            }
        }
        other => {
            for item in interp.to_vec(other)? {
                let key = interp.key(item)?;
                let mut dict = d.borrow_mut();
                let entry = dict.map.entry(key).or_insert(Value::Int(0));
                let current = as_int(entry);
                *entry = Value::Int(current + sign);
            }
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
            arity(interp, &args, 1, 1, "itemgetter")?;
            if keys.len() == 1 {
                return interp.get_item(&args[0], &keys[0]);
            }
            let mut out = Vec::new();
            for k in keys {
                out.push(interp.get_item(&args[0], k)?);
            }
            Ok(Value::tuple(out))
        }
        Obj::AttrGetter(name) => {
            arity(interp, &args, 1, 1, "attrgetter")?;
            let mut v = args[0].clone();
            for part in name.split('.') {
                v = interp.get_attr(&v, part)?;
            }
            Ok(v)
        }
        Obj::StaticMethod(f) | Obj::ClassMethod(f) if matches!(&**obj, Obj::StaticMethod(_)) => {
            interp.call(f.clone(), args, kw)
        }
        Obj::Cached(f, cache, maxsize) => super::classes::cached_call(interp, f, cache, *maxsize, args, kw),
        Obj::DataclassDecorator(init, repr, eq, order) => {
            no_kw(&kw, "dataclass")?;
            match args.into_iter().next() {
                Some(Value::Class(c)) if true => {
                    super::classes::apply_dataclass(interp, c, (*init, *repr, *eq, *order))
                }
                _ => unsupported("dataclass on a non-class"),
            }
        }
        Obj::Wraps(wrapped) => {
            no_kw(&kw, "wraps")?;
            arity(interp, &args, 1, 1, "wraps")?;
            match &args[0] {
                Value::Func(f) => {
                    *f.wrapped.borrow_mut() = Some(wrapped.clone());
                    Ok(args[0].clone())
                }
                _ => unsupported("functools.wraps on a non-function"),
            }
        }
        _ => Err(interp.type_error(format!("'{}' object is not callable", obj.type_name()))),
    }
}

// ------------------------------------------------------------------ attributes

pub fn get_attr(interp: &mut Interp, obj: &Value, name: &str) -> R<Value> {
    match obj {
        Value::None => {
            return Err(interp.exc(ExcKind::AttributeError, format!("'NoneType' object has no attribute '{name}'")));
        }
        Value::Exc(e) => {
            if e.class.is_some() && name != "args" {
                let e = e.clone();
                if let Some(v) = super::classes::exception_attr(interp, obj, &e, name)? {
                    return Ok(v);
                }
            }
            return match name {
                "args" => {
                    if !e.exact {
                        return unsupported("args of an approximated exception");
                    }
                    Ok(Value::tuple(e.args.borrow().clone()))
                }
                "__class__" => Ok(Value::ExcType(e.kind)),
                "add_note" | "with_traceback" => Ok(Value::Method(Rc::new((obj.clone(), Rc::from(name))))),
                "__cause__" => Ok(e.cause.borrow().clone().map_or(Value::None, Value::Exc)),
                "__context__" => Ok(e.context.borrow().clone().map_or(Value::None, Value::Exc)),
                _ if e.class.is_some() => Err(interp
                    .exc(ExcKind::AttributeError, format!("'{}' object has no attribute '{name}'", e.short_name()))),
                _ => match e.attr(if name == "output" { "stdout" } else { name }) {
                    Some(v) => Ok(v),
                    None => unsupported(format!("exception attribute {name}")),
                },
            };
        }
        Value::Type(kind) if name == "__name__" => {
            let full = kind.name();
            return Ok(Value::str(full.rsplit('.').next().unwrap_or(full)));
        }
        Value::ExcType(kind) if name == "__name__" => return Ok(Value::str(kind.short_name())),
        Value::Func(f) => match name {
            "__name__" | "__qualname__" | "__doc__" | "__wrapped__" | "__module__" => {
                if let Some(w) = f.wrapped.borrow().clone() {
                    return match name {
                        "__wrapped__" => Ok(w),
                        _ => interp.get_attr(&w, name),
                    };
                }
                return match name {
                    "__name__" => Ok(Value::Str(f.def.name.clone())),
                    "__module__" => Ok(Value::str("__main__")),
                    "__qualname__" if f.owner.borrow().is_none() => unsupported("function __qualname__"),
                    "__qualname__" => match f.owner.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        Some(c) if c.qualname.is_some() => {
                            Ok(Value::string(format!("{}.{}", c.qualname.as_ref().unwrap(), f.def.name)))
                        }
                        _ => unsupported("function __qualname__"),
                    },
                    "__doc__" => unsupported("function __doc__"),
                    _ => {
                        Err(interp.exc(ExcKind::AttributeError, format!("'function' object has no attribute '{name}'")))
                    }
                };
            }
            _ => return unsupported(format!("function attribute {name}")),
        },
        Value::Bound(b) => {
            return match name {
                "__self__" => Ok(b.0.clone()),
                "__func__" => Ok(b.1.clone()),
                "__name__" => interp.get_attr(&b.1, name),
                _ => unsupported(format!("bound method attribute {name}")),
            };
        }
        Value::Builtin(n) if name == "__name__" && !n.contains('.') => return Ok(Value::str(n)),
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
                Obj::Property(..) => {
                    return match name {
                        "setter" | "getter" => Ok(Value::Method(Rc::new((obj.clone(), Rc::from(name))))),
                        "fget" => match &**o {
                            Obj::Property(g, _) => Ok(g.clone()),
                            _ => unreachable!(),
                        },
                        _ => unsupported(format!("property attribute {name}")),
                    };
                }
                Obj::Cached(f, ..) => {
                    return match name {
                        "cache_clear" | "cache_info" => Ok(Value::Method(Rc::new((obj.clone(), Rc::from(name))))),
                        "__wrapped__" => Ok(f.clone()),
                        _ => interp.get_attr(&f.clone(), name),
                    };
                }
                Obj::StaticMethod(f) | Obj::ClassMethod(f) if name == "__func__" => return Ok(f.clone()),
                _ => {}
            }
            if let Some(v) = super::modules::object_attr(interp, o, name)? {
                return Ok(v);
            }
        }
        _ => {}
    }
    if name.starts_with("__") || !super::attr_supported(name) {
        return unsupported(format!("attribute {name}"));
    }
    Ok(Value::Method(Rc::new((obj.clone(), Rc::from(name)))))
}

pub fn set_attr(interp: &mut Interp, obj: &Value, name: &str, value: Value) -> R<()> {
    match obj {
        Value::Instance(inst) => {
            let inst = inst.clone();
            super::classes::set_instance_attr(interp, &inst, obj, name, value)
        }
        Value::Class(c) => super::classes::set_class_attr(c, name, value),
        Value::Exc(e) => super::classes::set_exception_attr(e, name, value),
        Value::Obj(o) => match &**o {
            Obj::Namespace(fields) => {
                let mut fields = fields.borrow_mut();
                match fields.iter_mut().find(|(k, _)| &**k == name) {
                    Some(slot) => slot.1 = value,
                    None => fields.push((Rc::from(name), value)),
                }
                Ok(())
            }
            _ => unsupported("attribute assignment on library objects"),
        },
        Value::None
        | Value::Int(_)
        | Value::Str(_)
        | Value::Float(_)
        | Value::Bool(_)
        | Value::List(_)
        | Value::Dict(_)
        | Value::Tuple(_) => {
            let _ = interp;
            Err(interp.exc_inexact(
                ExcKind::AttributeError,
                format!(
                    "'{}' object has no attribute '{name}' and no __dict__ for setting new attributes",
                    obj.type_name()
                ),
            ))
        }
        _ => unsupported("attribute assignment"),
    }
}

// ------------------------------------------------------------------ methods

pub fn call_method(interp: &mut Interp, receiver: Value, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match &receiver {
        Value::Instance(_) | Value::Class(_) | Value::Bound(_) | Value::Func(_) => {
            let callee = interp.get_attr(&receiver, name)?;
            return interp.call(callee, args, kw);
        }
        Value::Exc(e) if e.class.is_some() && e.class.as_ref().unwrap().lookup(name).is_some() => {
            let callee = interp.get_attr(&receiver, name)?;
            return interp.call(callee, args, kw);
        }
        Value::Obj(o) if matches!(&**o, Obj::Super(..)) => {
            let callee = interp.get_attr(&receiver, name)?;
            return interp.call(callee, args, kw);
        }
        Value::Obj(o) if matches!(&**o, Obj::Property(..)) => {
            let Obj::Property(get, set) = &**o else { unreachable!() };
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            let f = args.into_iter().next().unwrap();
            return Ok(Value::Obj(Rc::new(match name {
                "setter" => Obj::Property(get.clone(), Some(f)),
                "getter" => Obj::Property(f, set.clone()),
                _ => return unsupported(format!("property.{name}")),
            })));
        }
        Value::Obj(o) if matches!(&**o, Obj::Cached(..)) => {
            let Obj::Cached(_, cache, maxsize) = &**o else { unreachable!() };
            return match name {
                "cache_clear" => {
                    cache.borrow_mut().clear();
                    Ok(Value::None)
                }
                "cache_info" => unsupported("cache_info"),
                _ => {
                    let _ = maxsize;
                    let callee = interp.get_attr(&receiver, name)?;
                    interp.call(callee, args, kw)
                }
            };
        }
        _ => {}
    }
    let result = call_method_builtin(interp, receiver, name, args, kw);
    if super::interp::take_user_eq() {
        return unsupported(format!("method {name} comparing user objects with __eq__"));
    }
    result
}

fn call_method_builtin(interp: &mut Interp, receiver: Value, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match &receiver {
        Value::Str(s) => {
            let s = s.clone();
            super::strings::str_method(interp, &s, name, args, kw)
        }
        Value::List(l) => {
            let l = l.clone();
            list_method(interp, &receiver, &l, name, args, kw)
        }
        Value::Dict(d) => {
            let d = d.clone();
            dict_method(interp, &receiver, &d, name, args, kw)
        }
        Value::Set(s) => {
            let s = s.clone();
            set_method(interp, &s, name, args, kw)
        }
        Value::FrozenSet(s) => {
            let set = Rc::new(RefCell::new((**s).clone()));
            match name {
                "union"
                | "intersection"
                | "difference"
                | "symmetric_difference"
                | "issubset"
                | "issuperset"
                | "isdisjoint"
                | "copy" => {
                    let result = set_method(interp, &set, name, args, kw)?;
                    Ok(match result {
                        Value::Set(s) => Value::FrozenSet(Rc::new(s.borrow().clone())),
                        other => other,
                    })
                }
                _ => no_method(interp, &receiver, name),
            }
        }
        Value::Tuple(t) => match name {
            "index" | "count" => {
                let list = Rc::new(RefCell::new(t.to_vec()));
                list_method(interp, &receiver, &list, name, args, kw)
            }
            _ => no_method(interp, &receiver, name),
        },
        Value::Bytes(b) => {
            let b = b.clone();
            super::strings::bytes_method(interp, &b, name, args, kw)
        }
        Value::Int(i) => match name {
            "bit_length" => Ok(Value::Int(64 - i64::from(i.unsigned_abs().leading_zeros()))),
            "is_integer" => Ok(Value::Bool(true)),
            "to_bytes" | "from_bytes" => unsupported("int bytes conversion"),
            _ => no_method(interp, &receiver, name),
        },
        Value::Float(f) => match name {
            "is_integer" => Ok(Value::Bool(f.is_finite() && f.fract() == 0.0)),
            _ => no_method(interp, &receiver, name),
        },
        Value::Type(kind) => {
            // Unbound method call such as str.lower(x) or dict.fromkeys(keys).
            match (kind, name) {
                (TypeKind::Dict, "fromkeys") => {
                    let mut map = Map::default();
                    let value = args.get(1).cloned().unwrap_or(Value::None);
                    let keys = args.first().cloned().unwrap_or(Value::None);
                    for k in interp.to_vec(&keys)? {
                        map.insert(interp.key(k)?, value.clone());
                    }
                    Ok(Value::dict(map))
                }
                (TypeKind::Path, "home") => super::modules::path_home(interp),
                (TypeKind::Path, "cwd") => super::modules::path_cwd(interp),
                (TypeKind::Str, "maketrans") => super::strings::maketrans(interp, args),
                _ => {
                    let mut args = args;
                    if args.is_empty() {
                        return unsupported("unbound method without receiver");
                    }
                    let first = args.remove(0);
                    let matches = isinstance(interp, &first, &receiver)?;
                    if !matches {
                        return unsupported("unbound method with a foreign receiver");
                    }
                    call_method(interp, first, name, args, kw)
                }
            }
        }
        Value::Obj(o) => {
            let o = o.clone();
            super::modules::object_method(interp, &o, name, args, kw)
        }
        Value::Exc(e) => match name {
            "with_traceback" => Ok(receiver.clone()),
            "check_returncode" => unsupported("exception method"),
            _ => {
                let _ = e;
                no_method(interp, &receiver, name)
            }
        },
        Value::Iter(_) if name == "__next__" => match interp.next(&receiver)? {
            Some(v) => Ok(v),
            None => Err(Ex::Py(Rc::new(ExcObj::new(ExcKind::StopIteration, Vec::new(), true)))),
        },
        Value::None => Err(interp.exc(ExcKind::AttributeError, format!("'NoneType' object has no attribute '{name}'"))),
        Value::Module(m) => {
            let callee = super::modules::module_attr(interp, m, name)?;
            interp.call(callee, args, kw)
        }
        _ => no_method(interp, &receiver, name),
    }
}

pub fn no_method(_interp: &Interp, receiver: &Value, name: &str) -> R<Value> {
    unsupported(format!("method {}.{name}", receiver.type_name()))
}

fn list_method(
    interp: &mut Interp,
    receiver: &Value,
    l: &Rc<RefCell<Vec<Value>>>,
    name: &str,
    args: Vec<Value>,
    mut kw: Kw,
) -> R<Value> {
    if name != "sort" {
        no_kw(&kw, name)?;
    }
    match name {
        "append" => {
            arity(interp, &args, 1, 1, "append")?;
            l.borrow_mut().push(args.into_iter().next().unwrap());
            Ok(Value::None)
        }
        "extend" => {
            arity(interp, &args, 1, 1, "extend")?;
            let items = interp.to_vec(&args[0])?;
            l.borrow_mut().extend(items);
            Ok(Value::None)
        }
        "insert" => {
            arity(interp, &args, 2, 2, "insert")?;
            let i = expect_int(interp, &args[0], "index")?;
            let len = l.borrow().len() as i64;
            let index = if i < 0 { (i + len).max(0) } else { i.min(len) } as usize;
            l.borrow_mut().insert(index, args[1].clone());
            Ok(Value::None)
        }
        "pop" => {
            arity(interp, &args, 0, 1, "pop")?;
            let len = l.borrow().len();
            if len == 0 {
                return Err(interp.exc(ExcKind::IndexError, "pop from empty list"));
            }
            let i = match args.first() {
                Some(v) => expect_int(interp, v, "index")?,
                None => -1,
            };
            let index = if i < 0 { i + len as i64 } else { i };
            if index < 0 || index >= len as i64 {
                return Err(interp.exc(ExcKind::IndexError, "pop index out of range"));
            }
            Ok(l.borrow_mut().remove(index as usize))
        }
        "remove" => {
            arity(interp, &args, 1, 1, "remove")?;
            let pos = l.borrow().iter().position(|v| v.is(&args[0]) || py_eq(v, &args[0]));
            match pos {
                Some(i) => {
                    l.borrow_mut().remove(i);
                    Ok(Value::None)
                }
                None => Err(interp.exc(ExcKind::ValueError, "list.remove(x): x not in list")),
            }
        }
        "index" => {
            arity(interp, &args, 1, 3, "index")?;
            let items = l.borrow();
            let len = items.len() as i64;
            let clamp = |v: i64| if v < 0 { (v + len).max(0) } else { v.min(len) };
            let start = match args.get(1) {
                Some(v) => clamp(expect_int(interp, v, "start")?),
                None => 0,
            } as usize;
            let end = match args.get(2) {
                Some(v) => clamp(expect_int(interp, v, "end")?),
                None => len,
            } as usize;
            for i in start..end.max(start) {
                if items[i].is(&args[0]) || py_eq(&items[i], &args[0]) {
                    return Ok(Value::Int(i as i64));
                }
            }
            let what = if matches!(receiver, Value::Tuple(_)) {
                "tuple.index(x): x not in tuple"
            } else {
                "list.index(x): x not in list"
            };
            Err(interp.exc(ExcKind::ValueError, what))
        }
        "count" => {
            arity(interp, &args, 1, 1, "count")?;
            let n = l.borrow().iter().filter(|v| v.is(&args[0]) || py_eq(v, &args[0])).count();
            Ok(Value::Int(n as i64))
        }
        "sort" => {
            let key = take_kw(&mut kw, "key");
            let reverse = take_kw(&mut kw, "reverse").is_some_and(|v| v.truthy());
            no_kw(&kw, "sort")?;
            if !args.is_empty() {
                return Err(interp.type_error("sort() takes no positional arguments"));
            }
            let items = std::mem::take(&mut *l.borrow_mut());
            match sort_values(interp, items.clone(), key, reverse, false) {
                Ok(sorted) => {
                    *l.borrow_mut() = sorted;
                    Ok(Value::None)
                }
                Err(e) => {
                    *l.borrow_mut() = items;
                    Err(e)
                }
            }
        }
        "reverse" => {
            l.borrow_mut().reverse();
            Ok(Value::None)
        }
        "copy" => Ok(Value::list(l.borrow().clone())),
        "clear" => {
            l.borrow_mut().clear();
            Ok(Value::None)
        }
        _ => no_method(interp, receiver, name),
    }
}

fn dict_method(
    interp: &mut Interp,
    receiver: &Value,
    d: &Rc<RefCell<Dict>>,
    name: &str,
    args: Vec<Value>,
    kw: Kw,
) -> R<Value> {
    let is_counter = matches!(d.borrow().kind, DictKind::Counter);
    if name != "update" {
        no_kw(&kw, name)?;
    }
    match name {
        "get" => {
            arity(interp, &args, 1, 2, "get")?;
            let key = interp.key(args[0].clone())?;
            Ok(d.borrow().map.get(&key).cloned().unwrap_or_else(|| args.get(1).cloned().unwrap_or(Value::None)))
        }
        "keys" | "values" | "items" => {
            let kind = match name {
                "keys" => ViewKind::Keys,
                "values" => ViewKind::Values,
                _ => ViewKind::Items,
            };
            Ok(Value::Obj(Rc::new(Obj::DictView(kind, d.clone()))))
        }
        "setdefault" => {
            arity(interp, &args, 1, 2, "setdefault")?;
            let key = interp.key(args[0].clone())?;
            let default = args.get(1).cloned().unwrap_or(Value::None);
            Ok(d.borrow_mut().map.entry(key).or_insert(default).clone())
        }
        "pop" => {
            arity(interp, &args, 1, 2, "pop")?;
            let key = interp.key(args[0].clone())?;
            match d.borrow_mut().map.shift_remove(&key) {
                Some(v) => Ok(v),
                None => match args.get(1) {
                    Some(default) => Ok(default.clone()),
                    None => Err(Ex::Py(Rc::new(ExcObj::new(ExcKind::KeyError, vec![args[0].clone()], true)))),
                },
            }
        }
        "popitem" => {
            let item = d.borrow_mut().map.pop();
            match item {
                Some((k, v)) => Ok(Value::tuple(vec![k.0, v])),
                None => Err(interp.exc(ExcKind::KeyError, "popitem(): dictionary is empty")),
            }
        }
        "update" => {
            if is_counter {
                if let Some(source) = args.first() {
                    counter_update(interp, receiver, source, 1)?;
                }
                return Ok(Value::None);
            }
            arity(interp, &args, 0, 1, "update")?;
            if let Some(source) = args.first() {
                let pairs = interp.mapping_items(source)?;
                let mut dict = d.borrow_mut();
                for (k, v) in pairs {
                    dict.map.insert(k, v);
                }
            }
            let mut dict = d.borrow_mut();
            for (k, v) in kw {
                dict.map.insert(Key(Value::Str(k)), v);
            }
            Ok(Value::None)
        }
        "copy" => {
            let copy = d.borrow().clone();
            Ok(Value::Dict(Rc::new(RefCell::new(copy))))
        }
        "clear" => {
            d.borrow_mut().map.clear();
            Ok(Value::None)
        }
        "most_common" if is_counter => {
            let mut entries: Vec<(Value, Value)> =
                d.borrow().map.iter().map(|(k, v)| (k.0.clone(), v.clone())).collect();
            // Stable sort by descending count.
            let mut keyed: Vec<(i64, usize)> = Vec::new();
            for (i, (_, v)) in entries.iter().enumerate() {
                match v {
                    Value::Int(n) => keyed.push((*n, i)),
                    _ => return unsupported("most_common with non-integer counts"),
                }
            }
            keyed.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            let n = match args.first() {
                Some(Value::None) | None => keyed.len(),
                Some(v) => expect_int(interp, v, "n")?.max(0) as usize,
            };
            let mut out = Vec::new();
            for (_, i) in keyed.into_iter().take(n) {
                let (k, v) = std::mem::replace(&mut entries[i], (Value::None, Value::None));
                out.push(Value::tuple(vec![k, v]));
            }
            Ok(Value::list(out))
        }
        "subtract" if is_counter => {
            if let Some(source) = args.first() {
                counter_update(interp, receiver, source, -1)?;
            }
            Ok(Value::None)
        }
        "total" if is_counter => {
            let mut total = Value::Int(0);
            let values: Vec<Value> = d.borrow().map.values().cloned().collect();
            for v in values {
                total = interp.binop(super::ast::BinOp::Add, total, v)?;
            }
            Ok(total)
        }
        "elements" if is_counter => {
            let mut out = Vec::new();
            for (k, v) in &d.borrow().map {
                for _ in 0..as_int(v).max(0) {
                    out.push(k.0.clone());
                }
            }
            Ok(interp.make_iter(Iter::Values(out.into_iter())))
        }
        _ => no_method(interp, receiver, name),
    }
}

fn set_method(interp: &mut Interp, s: &Rc<RefCell<KeySet>>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, name)?;
    let receiver = Value::Set(s.clone());
    let others = |interp: &mut Interp, args: &[Value]| -> R<Vec<KeySet>> {
        let mut out = Vec::new();
        for a in args {
            let mut set = KeySet::default();
            for item in interp.to_vec_unordered(a)? {
                set.insert(interp.key(item)?);
            }
            out.push(set);
        }
        Ok(out)
    };
    match name {
        "add" => {
            arity(interp, &args, 1, 1, "add")?;
            let key = interp.key(args[0].clone())?;
            s.borrow_mut().insert(key);
            Ok(Value::None)
        }
        "remove" => {
            arity(interp, &args, 1, 1, "remove")?;
            let key = interp.key(args[0].clone())?;
            if !s.borrow_mut().shift_remove(&key) {
                return Err(Ex::Py(Rc::new(ExcObj::new(ExcKind::KeyError, vec![args[0].clone()], true))));
            }
            Ok(Value::None)
        }
        "discard" => {
            arity(interp, &args, 1, 1, "discard")?;
            let key = interp.key(args[0].clone())?;
            s.borrow_mut().shift_remove(&key);
            Ok(Value::None)
        }
        "update" | "intersection_update" | "difference_update" => {
            let sets = others(interp, &args)?;
            let mut set = s.borrow_mut();
            for other in sets {
                match name {
                    "update" => set.extend(other),
                    "intersection_update" => set.retain(|k| other.contains(k)),
                    _ => set.retain(|k| !other.contains(k)),
                }
            }
            Ok(Value::None)
        }
        "union" | "intersection" | "difference" | "symmetric_difference" => {
            let sets = others(interp, &args)?;
            let mut result = s.borrow().clone();
            for other in sets {
                result = match name {
                    "union" => result.union(&other).cloned().collect(),
                    "intersection" => result.intersection(&other).cloned().collect(),
                    "difference" => result.difference(&other).cloned().collect(),
                    _ => result.symmetric_difference(&other).cloned().collect(),
                };
            }
            Ok(Value::set(result))
        }
        "issubset" | "issuperset" | "isdisjoint" => {
            arity(interp, &args, 1, 1, name)?;
            let other = others(interp, &args)?.pop().unwrap();
            let set = s.borrow();
            Ok(Value::Bool(match name {
                "issubset" => set.iter().all(|k| other.contains(k)),
                "issuperset" => other.iter().all(|k| set.contains(k)),
                _ => set.iter().all(|k| !other.contains(k)),
            }))
        }
        "copy" => Ok(Value::set(s.borrow().clone())),
        "clear" => {
            s.borrow_mut().clear();
            Ok(Value::None)
        }
        "pop" => unsupported("set.pop order"),
        _ => no_method(interp, &receiver, name),
    }
}
