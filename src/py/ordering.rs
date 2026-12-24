//! `functools.total_ordering`: the comparisons a class lacks, each made of one that it has.

use super::ast::CmpOp;
use super::attrs::intern;
use super::classes::{is_not_implemented, not_implemented, rich_compare};
use super::interp::{Interp, R, unsupported};
use super::value::{ExcKind, Value};

/// The comparisons, the one that the others are made of first if a class has several.
const METHODS: [&str; 4] = ["__lt__", "__le__", "__gt__", "__ge__"];

/// The method that stands for each comparison when made of another, named by both.
const DERIVED: &[&str] = &[
    "functools.order.__lt__.__le__",
    "functools.order.__lt__.__gt__",
    "functools.order.__lt__.__ge__",
    "functools.order.__le__.__lt__",
    "functools.order.__le__.__gt__",
    "functools.order.__le__.__ge__",
    "functools.order.__gt__.__lt__",
    "functools.order.__gt__.__le__",
    "functools.order.__gt__.__ge__",
    "functools.order.__ge__.__lt__",
    "functools.order.__ge__.__le__",
    "functools.order.__ge__.__gt__",
];

pub const PREFIX: &str = "functools.order.";

/// `total_ordering(class)`.
pub fn complete(class: &Value) -> R<Value> {
    let Value::Class(object) = class else { return unsupported("total_ordering of this object") };
    let Some(root) = METHODS.into_iter().find(|name| object.has_special(name)) else {
        return Err(Interp::exc(ExcKind::ValueError, "must define at least one ordering operation: < > <= >="));
    };
    for method in DERIVED {
        if let Some((from, target)) = parts(method)
            && from == root
            && METHODS.into_iter().any(|name| name == target && !object.has_special(name))
        {
            object.set(&intern(target), Value::Builtin(method));
        }
    }
    Ok(class.clone())
}

fn parts(method: &str) -> Option<(&str, &str)> {
    method.strip_prefix(PREFIX)?.split_once('.')
}

/// Calls the method that `complete` gave a class.
pub fn compare(interp: &mut Interp, method: &str, args: &[Value]) -> R<Value> {
    let (Some((root, target)), [this, other]) = (parts(method), args) else {
        return unsupported("a method of total_ordering with these arguments");
    };
    let Some(name) = METHODS.into_iter().find(|name| *name == root) else { return unsupported(method.to_string()) };
    let result = super::classes::call_special(interp, this, name, [other.clone()])?.unwrap_or_else(not_implemented);
    if is_not_implemented(&result) {
        return Ok(result);
    }
    let less = |name: &str| matches!(name, "__lt__" | "__le__");
    let strict = |name: &str| matches!(name, "__lt__" | "__gt__");
    let holds = interp.truthy(&result)?;
    let turned = less(root) != less(target);
    if turned && strict(root) != strict(target) {
        return Ok(Value::Bool(!holds));
    }
    match (strict(target), holds != turned) {
        (true, true) => rich_compare(interp, CmpOp::Ne, this, other).map(Value::Bool),
        (false, false) => rich_compare(interp, CmpOp::Eq, this, other).map(Value::Bool),
        (_, holds) => Ok(Value::Bool(holds)),
    }
}
