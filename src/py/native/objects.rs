//! What compiled loops do to the attributes of objects. An attribute that a class has anything of
//! its own for, such as a property, is up to the interpreter.

use super::super::attrs::{AttrMap, AttrName};
use super::super::classes;
use super::super::value::{ClassObj, Function, Instance, Value};
use super::analyze::{FIELDS, Ty, addr};
use super::stores::{fetch, give_up, make, peek_item, set_item};
use super::{Ctx, expose, parts, to_bits, untag, word};
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

/// The tag of an attribute's name. Any other says that the word is an index or a key.
pub const NAME: i64 = 12;

fn name<'a>(attr: i64) -> &'a AttrName {
    let at = usize::try_from(attr).unwrap_or_default();
    // SAFETY: `attr` was exposed from a name in the program, which outlives native code.
    unsafe { &*std::ptr::with_exposed_provenance(at) }
}

/// How a loop makes objects of a class whose `__init__` does nothing but set attributes. Nobody can
/// see such an object before it is stored somewhere, so it is made whole just then.
pub struct Creation {
    pub class: Rc<ClassObj>,
    pub init: Rc<Function>,
    /// The attributes in the order that `__init__` sets them.
    pub names: Vec<AttrName>,
}

impl Creation {
    /// Whether the class still has that `__init__`, and nothing of its own under these names.
    pub fn holds(&self) -> bool {
        matches!(self.class.lookup_cached("__init__", &self.class.init), Some(Value::Func(init)) if Rc::ptr_eq(&init, &self.init))
            && !self.names.iter().any(|name| name.special || self.class.has_name(name) || !self.class.takes(&name.id))
    }

    fn held(&self) -> Option<&Self> {
        self.holds().then_some(self)
    }
}

/// The object that `creation` is the address of a plan for, with the first of `parts`.
pub fn create(creation: i64, parts: impl Iterator<Item = Option<Value>>) -> Option<Value> {
    let at = usize::try_from(creation).ok()?;
    // SAFETY: the address was exposed from a plan that the running region holds.
    let Creation { class, names, .. } = unsafe { &*std::ptr::with_exposed_provenance::<Creation>(at) }.held()?;
    let mut dict = AttrMap::with_capacity(names.len());
    for (name, value) in names.iter().zip(parts) {
        dict.append(&name.id, value?);
    }
    class.instance_size.set(names.len());
    Some(Value::Instance(Rc::new(Instance { class: class.clone(), dict: RefCell::new(dict) })))
}

/// `object.attr` or `object[key]`: the value with the tag of a type, which it must have, or else its
/// address. That is good until any attribute or item is set.
pub extern "C" fn h_attr(ctx: *mut Ctx, tag: i64, object: i64, kind: i64, key: i64, ty: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let wanted = untag(ty);
    let found = fetch(ctx, interp, tag, object).and_then(|object| {
        let look = |value: &Value| match wanted {
            None => Some(word(expose(value))),
            Some(_) => (Ty::of(value) == wanted).then(|| to_bits(value).0),
        };
        match &*object {
            Value::Instance(object) if kind == NAME => object.peek(name(key), look),
            object => peek_item(ctx, interp, object, (kind, key), look),
        }
    });
    found.unwrap_or_else(|| give_up(ctx))
}

/// Where the object is whose method `attr` is the function `def`.
pub extern "C" fn h_method(ctx: *mut Ctx, tag: i64, object: i64, attr: i64, def: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let found = fetch(ctx, interp, tag, object).and_then(|object| {
        let Cow::Borrowed(object) = object else { return None };
        let (function, first) = classes::method(object, name(attr))?;
        let same = word(addr(&*function.def)) == def && matches!(first, Some(Value::Instance(_)));
        same.then(|| word(expose(object)))
    });
    found.unwrap_or_else(|| give_up(ctx))
}

/// Where an object is that a variable holds.
pub extern "C" fn h_address(ctx: *mut Ctx, tag: i64, object: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    match fetch(ctx, interp, tag, object) {
        Some(Cow::Borrowed(object)) => word(expose(object)),
        _ => give_up(ctx),
    }
}

/// `object.attr = value` or `object[key] = value`, with the value in the last field.
pub extern "C" fn h_assign(ctx: *mut Ctx, tag: i64, object: i64, kind: i64, key: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let [of_value, value] = ctx.fields.get(FIELDS.saturating_sub(1)).copied().unwrap_or_default();
    let done = make(ctx, interp, of_value, value).and_then(|value| {
        // It may be held by the very attribute that is set.
        let object = fetch(ctx, interp, tag, object)?.into_owned();
        match &object {
            Value::Instance(object) if kind == NAME => object.write(name(key), &mut Some(value)),
            object => set_item(ctx, interp, object, (kind, key), value),
        }
    });
    if done.is_some() { 0 } else { give_up(ctx) }
}
