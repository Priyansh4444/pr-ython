//! What the objects of an extension module can do: database cursors and rows, images, arrays.
//!
//! Each is one type that implements [`Extension`]. Whatever it leaves out hands the program to
//! `CPython`.

use super::builtins::Kw;
use super::interp::{Interp, R, unsupported};
use super::objects::Obj;
use super::value::{ExcKind, Value};
use std::any::Any;
use std::fmt::Debug;
use std::rc::Rc;

pub trait Extension: Debug + Any {
    /// `type(x).__name__` with its module, as in messages.
    fn type_name(&self) -> &'static str;

    /// Whether `CPython` has it in Python, so that a traceback shows the frames of its methods.
    fn in_python(&self) -> bool {
        false
    }

    fn hashable(&self) -> bool {
        true
    }

    /// `bool(x)`.
    fn truthy(&self) -> bool {
        true
    }

    /// `bool(x)` where it can fail.
    fn truth(&self) -> R<bool> {
        Ok(self.truthy())
    }

    /// The number that it is too, as one of Python's own.
    fn plain(&self) -> Option<Value> {
        None
    }

    /// `str(x)` or `repr(x)`, unless that shows an address.
    fn show(&self, _repr: bool) -> Option<String> {
        None
    }

    /// `self == other`, where they are not the same object.
    fn equals(&self, _other: &Obj) -> bool {
        false
    }

    /// An attribute that is no method.
    fn attr(&self, _interp: &mut Interp, _name: &str) -> R<Option<Value>> {
        Ok(None)
    }

    fn set_attr(&self, _interp: &mut Interp, name: &str, _value: Value) -> R<()> {
        unsupported(format!("assigning {}.{name}", self.type_name()))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, _args: Vec<Value>, _kw: Kw) -> R<Value> {
        super::builtins::no_method(interp, &Value::Obj(this.clone()), name)
    }

    /// `iter(x)`.
    fn iterate(&self, _interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        unsupported(format!("iterating {}", self.type_name()))
    }

    /// `next(x)`, for an object that is its own iterator.
    fn next(&self, _interp: &mut Interp, _this: &Rc<Obj>) -> R<Option<Value>> {
        unsupported(format!("next() of {}", self.type_name()))
    }

    fn item(&self, _interp: &mut Interp, _index: &Value) -> R<Value> {
        unsupported(format!("subscripting {}", self.type_name()))
    }

    /// `x[index] = value`.
    fn set_item(&self, _interp: &mut Interp, _index: &Value, _value: &Value) -> R<()> {
        unsupported(format!("item assignment on {}", self.type_name()))
    }

    /// `item in x`.
    fn holds(&self, _item: &Value) -> R<bool> {
        unsupported(format!("membership in {}", self.type_name()))
    }

    /// `x[lo:hi:step]`.
    fn slice(&self, _lo: Option<i64>, _hi: Option<i64>, _step: i64) -> R<Value> {
        unsupported(format!("slicing {}", self.type_name()))
    }

    fn len(&self) -> R<usize> {
        unsupported(format!("len() of {}", self.type_name()))
    }

    /// Whether `dict(x)` asks it for its keys.
    fn is_mapping(&self) -> bool {
        false
    }

    /// The start of a `with` block, whose target is the object itself.
    fn enter(&self) -> R<()> {
        unsupported(format!("context manager of type {}", self.type_name()))
    }

    /// The end of a `with` block, which `failed` if an exception leaves it.
    fn leave(&self, _interp: &mut Interp, _failed: bool) -> R<()> {
        Ok(())
    }
}

/// `object()`, or a `sentinel` of the library's.
#[derive(Debug)]
pub struct Bare;

impl Extension for Bare {
    fn type_name(&self) -> &'static str {
        "object"
    }
}

/// `slice(start, stop, step)`.
#[derive(Debug)]
pub struct Slice(pub [Value; 3]);

impl Slice {
    /// `slice(…)` with the arguments of the program.
    pub fn called(args: Vec<Value>, kw: &Kw) -> R<Value> {
        let mut args = args.into_iter();
        let given = [args.next(), args.next(), args.next()];
        if !kw.is_empty() || args.next().is_some() {
            return unsupported("slice() with these arguments");
        }
        Ok(wrap(Self(match given {
            [None, ..] => return unsupported("slice() without arguments"),
            [Some(end), None, _] => [Value::None, end, Value::None],
            [Some(first), Some(end), step] => [first, end, step.unwrap_or(Value::None)],
        })))
    }

    /// The bounds and the step as integers.
    pub fn parts(&self) -> R<[Option<i64>; 3]> {
        let part = |part: &Value| match super::enums::resolved(part).as_ref() {
            Value::None => Ok(None),
            Value::Int(part) => Ok(Some(*part)),
            _ => unsupported("a slice with these bounds"),
        };
        let [first, end, step] = &self.0;
        Ok([part(first)?, part(end)?, part(step)?])
    }
}

impl Extension for Slice {
    fn type_name(&self) -> &'static str {
        "slice"
    }

    fn hashable(&self) -> bool {
        super::value::mark_unreproducible("the hash of a slice");
        true
    }

    fn equals(&self, other: &Obj) -> bool {
        cast::<Self>(other).is_some_and(|other| self.0.iter().zip(&other.0).all(|(a, b)| super::value::py_eq(a, b)))
    }

    fn show(&self, _repr: bool) -> Option<String> {
        Some(format!("slice({})", self.0.each_ref().map(Value::repr_string).join(", ")))
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        let [first, end, step] = &self.0;
        Ok(match name {
            "start" => Some(first.clone()),
            "stop" => Some(end.clone()),
            "step" => Some(step.clone()),
            _ => None,
        })
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        let ("indices", [Value::Int(length)], true) = (name, args.as_slice(), kw.is_empty()) else {
            return super::builtins::no_method(interp, &Value::Obj(this.clone()), name);
        };
        let ([first, end, step], Ok(length)) = (self.parts()?, usize::try_from(*length)) else {
            return unsupported("the indices for a negative length");
        };
        if step == Some(0) {
            return Err(Interp::exc(ExcKind::ValueError, "slice step cannot be zero"));
        }
        let (first, end, step) = super::interp::slice_indices(length, first, end, step.unwrap_or(1));
        Ok(Value::tuple(vec![Value::Int(first), Value::Int(end), Value::Int(step)]))
    }
}

/// The value for a new object.
pub fn wrap(object: impl Extension) -> Value {
    Value::Obj(Rc::new(Obj::Extension(Box::new(object))))
}

/// The object as the type `T` of an extension module, if it is one.
pub fn cast<T: Extension>(object: &Obj) -> Option<&T> {
    let Obj::Extension(object) = object else { return None };
    let object: &dyn Any = &**object;
    object.downcast_ref()
}
