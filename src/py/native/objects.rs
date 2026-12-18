//! What compiled loops do to the attributes of objects. An attribute that a class has anything of
//! its own for, such as a property, is up to the interpreter.

use super::super::attrs::AttrName;
use super::super::classes;
use super::super::value::Value;
use super::analyze::{FIELDS, Ty, addr};
use super::stores::{fetch, give_up, make};
use super::{Ctx, expose, parts, to_bits, untag, word};
use std::borrow::Cow;

fn name<'a>(attr: i64) -> &'a AttrName {
    let at = usize::try_from(attr).unwrap_or_default();
    // SAFETY: `attr` was exposed from a name in the program, which outlives native code.
    unsafe { &*std::ptr::with_exposed_provenance(at) }
}

/// `object.attr`: the value with the tag of a type, which it must have, or else its address. That
/// is good until any attribute is set.
pub extern "C" fn h_attr(ctx: *mut Ctx, tag: i64, object: i64, attr: i64, ty: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let wanted = untag(ty);
    let found = fetch(ctx, interp, tag, object).and_then(|object| {
        let Value::Instance(object) = &*object else { return None };
        object.peek(name(attr), |value| match wanted {
            None => Some(word(expose(value))),
            Some(_) => (Ty::of(value) == wanted).then(|| to_bits(value).0),
        })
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

/// `object.attr = value`, with the value in the last field.
pub extern "C" fn h_assign(ctx: *mut Ctx, tag: i64, object: i64, attr: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let [kind, value] = ctx.fields.get(FIELDS.saturating_sub(1)).copied().unwrap_or_default();
    let done = make(ctx, interp, kind, value).and_then(|value| {
        let object = fetch(ctx, interp, tag, object)?;
        let Value::Instance(object) = &*object else { return None };
        // It may be held by the very attribute that is set.
        let object = object.clone();
        object.write(name(attr), &mut Some(value))
    });
    if done.is_some() { 0 } else { give_up(ctx) }
}
