//! What the objects of an extension module can do: database cursors and rows, images, arrays.
//!
//! Each is one type that implements [`Extension`]. Whatever it leaves out hands the program to
//! `CPython`.

use super::builtins::Kw;
use super::interp::{Interp, R, unsupported};
use super::objects::Obj;
use super::value::Value;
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
