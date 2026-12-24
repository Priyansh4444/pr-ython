//! Which attributes instances may be given: only those in the `__slots__` of a class, and none
//! once a frozen dataclass is made.

use super::attrs::{intern, is_special};
use super::interp::{Interp, R, unsupported};
use super::shared::Text;
use super::value::{ClassObj, ExcKind, Value};
use std::rc::Rc;

/// Takes in the `__slots__` of a new class.
pub fn define(class: &ClassObj) -> R<()> {
    let Some(value) = class.dict.borrow().get("__slots__").cloned() else { return Ok(()) };
    let mut slots = names(&value)?;
    for name in &slots {
        if class.dict.borrow().contains_key(name) {
            let message = format!("'{name}' in __slots__ conflicts with class variable");
            return Err(Interp::exc(ExcKind::ValueError, message));
        }
    }
    let mut wide: Option<&Rc<ClassObj>> = None;
    for base in &class.mro {
        let Some(inherited) = base.slots.get() else {
            return unsupported("__slots__ in a class derived from one without");
        };
        if !inherited.is_empty() {
            if wide.is_some_and(|wide| !wide.is_subclass(base)) {
                return unsupported("bases that both have __slots__");
            }
            wide = wide.or(Some(base));
        }
        slots.extend(inherited.iter().cloned());
    }
    restrict(class, slots);
    Ok(())
}

/// Lets instances have these attributes alone.
pub fn restrict(class: &ClassObj, slots: Vec<Text>) {
    // A class gets them once, when it is made.
    let _ = class.slots.set(slots);
}

fn names(value: &Value) -> R<Vec<Text>> {
    let items = match value {
        Value::Str(_) => vec![value.clone()],
        Value::Tuple(items) => items.to_vec(),
        Value::List(items) => items.borrow().clone(),
        _ => return unsupported(format!("__slots__ of type {}", value.type_name())),
    };
    let name = |item: &Value| match item {
        Value::Str(name) if !name.starts_with("__") && !name.is_empty() => Ok(intern(name)),
        _ => unsupported("a name like this in __slots__"),
    };
    items.iter().filter(|item| !matches!(item, Value::Str(name) if &**name == "__weakref__")).map(name).collect()
}

/// Whether reading `name` from the class itself gives the descriptor of a slot.
pub fn is_slot(class: &ClassObj, name: &str) -> bool {
    class.slots.get().is_some_and(|slots| slots.iter().any(|slot| **slot == *name))
}

/// Why an instance does not take the attribute.
pub fn refuse(class: &ClassObj, name: &str) -> R<()> {
    if class.frozen.get() || is_special(name) {
        return unsupported("assigning to an instance of a frozen dataclass");
    }
    let class_name = &class.name;
    Err(Interp::exc(
        ExcKind::AttributeError,
        if class.lookup(name).is_some() {
            format!("'{class_name}' object attribute '{name}' is read-only")
        } else {
            format!("'{class_name}' object has no attribute '{name}' and no __dict__ for setting new attributes")
        },
    ))
}
