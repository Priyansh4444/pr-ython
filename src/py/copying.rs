//! `copy`: values that hold what others hold, or copies of that.

use super::attrs::AttrMap;
use super::builtins::{Kw, no_kw};
use super::interp::{Interp, R, unsupported};
use super::modules::exact_args;
use super::named::Layout;
use super::objects::Obj;
use super::shared::Shared;
use super::value::{Dict, Instance, KeySet, ListItems, Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Methods with which a class decides what a copy is.
const HOOKS: &[&str] = &["__reduce__", "__reduce_ex__", "__getstate__", "__setstate__", "__getnewargs__", "__new__"];

/// The copies made so far, by the address of what each is one of.
type Memo = HashMap<*const (), Value>;

/// Whether a copy of this value is the value itself.
fn atomic(value: &Value) -> bool {
    match value {
        Value::Iter(_) | Value::Instance(_) | Value::Exc(_) | Value::Module(_) | Value::Method(_) | Value::Bound(_) => {
            super::enums::is_member(value)
        }
        Value::Obj(object) => matches!(&**object, Obj::Path(_) | Obj::Pattern(_)),
        _ => true,
    }
}

/// Fails unless copies of the instances of a class are like them just because they have the same
/// attributes.
fn check_plain(object: &Instance) -> R<()> {
    let class = &object.class;
    if matches!(class.layout, Layout::Tuple(_) | Layout::Enum(_)) || HOOKS.iter().any(|name| class.has_special(name)) {
        return unsupported("copying this object");
    }
    Ok(())
}

fn like(object: &Instance) -> Rc<Instance> {
    let dict = RefCell::new(AttrMap::with_capacity(object.dict.borrow().len()));
    Rc::new(Instance { class: object.class.clone(), dict })
}

pub fn function(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    let [value] = exact_args(args, name)?;
    if name == "copy" { shallow(interp, value) } else { deep(interp, value) }
}

/// `copy.copy`.
pub fn shallow(interp: &mut Interp, v: &Value) -> R<Value> {
    Ok(match v {
        Value::List(l) => Value::list(l.borrow().clone()),
        Value::Dict(d) => {
            let d = d.borrow();
            Value::Dict(Rc::new(RefCell::new(Dict { map: d.map.clone(), kind: d.kind.clone() })))
        }
        Value::Set(s) => Value::set(s.borrow().clone()),
        Value::Tuple(items) if let Some((_, fields)) = items.labels() => fields.copied(items, items.to_vec())?,
        _ if let Some(deque) = super::deque::deque(v) => super::deque::wrap(deque.borrow().clone()),
        _ if let Some(bytes) = super::bytearray::of(v) => super::bytearray::wrap(bytes.borrow().clone()),
        _ if let Some(time) = super::datetime::of(v) => super::datetime::copied(time, false)?,
        Value::Obj(object) if let Obj::Path(path) = &**object => Value::Obj(Rc::new(Obj::Path(path.clone()))),
        _ if atomic(v) => v.clone(),
        Value::Instance(object) => {
            if let Some(copy) = super::classes::call_special(interp, v, "__copy__", [])? {
                return Ok(copy);
            }
            check_plain(object)?;
            let copy = like(object);
            let attributes = object.dict.borrow();
            for (name, value) in attributes.keys().zip(attributes.values()) {
                copy.dict.borrow_mut().append(name, value.clone());
            }
            Value::Instance(copy)
        }
        _ => return unsupported("copying this object"),
    })
}

/// `copy.deepcopy`.
pub fn deep(interp: &mut Interp, v: &Value) -> R<Value> {
    deep_copy(interp, v, &mut Memo::new(), 0)
}

fn deep_copy(interp: &mut Interp, v: &Value, memo: &mut Memo, depth: usize) -> R<Value> {
    if depth > 500 {
        return unsupported("deep copy depth");
    }
    let id = match v {
        Value::List(l) => Rc::as_ptr(l).cast(),
        Value::Dict(d) => Rc::as_ptr(d).cast(),
        Value::Set(s) => Rc::as_ptr(s).cast(),
        Value::Tuple(t) => Shared::as_ptr(t).cast(),
        Value::Obj(o) if matches!(&**o, Obj::Deque(_) | Obj::ByteArray(_) | Obj::Time(_)) => Rc::as_ptr(o).cast(),
        _ if atomic(v) => return Ok(v.clone()),
        Value::Instance(object) => Rc::as_ptr(object).cast(),
        _ => return unsupported("deep-copying this object"),
    };
    if let Some(done) = memo.get(&id) {
        return Ok(done.clone());
    }
    let depth = depth.saturating_add(1);
    // Nothing stays borrowed while items are copied, which may run code of the program.
    let mut copies = |items: Vec<Value>, memo: &mut Memo| {
        items.iter().map(|item| deep_copy(interp, item, memo, depth)).collect::<R<Vec<_>>>()
    };
    let result = match v {
        Value::List(source) => {
            let target = Rc::new(RefCell::new(ListItems::default()));
            memo.insert(id, Value::List(target.clone()));
            let items = copies(source.borrow().to_vec(), memo)?;
            *target.borrow_mut() = items.into();
            return Ok(Value::List(target));
        }
        _ if let Some(source) = super::deque::deque(v) => {
            let out = super::deque::wrap(super::deque::Deque::empty(source.borrow().maxlen));
            memo.insert(id, out.clone());
            let items = source.borrow().items.iter().cloned().collect();
            let items = copies(items, memo)?;
            if let Some(target) = super::deque::deque(&out) {
                target.borrow_mut().items = items.into();
            }
            return Ok(out);
        }
        Value::Dict(source) => {
            let kind = source.borrow().kind.clone();
            let target = Rc::new(RefCell::new(Dict { map: Map::default(), kind }));
            memo.insert(id, Value::Dict(target.clone()));
            let entries: Vec<_> = source.borrow().map.iter().map(|(key, item)| (key.clone(), item.clone())).collect();
            for (key, item) in entries {
                let item = deep_copy(interp, &item, memo, depth)?;
                let key = deep_copy(interp, &key.0, memo, depth)?;
                let key = interp.key(key)?;
                target.borrow_mut().map.insert(key, item);
            }
            return Ok(Value::Dict(target));
        }
        Value::Set(source) => {
            let items = source.borrow().iter().map(|key| key.0.clone()).collect();
            let items = copies(items, memo)?;
            Value::set(items.into_iter().map(|item| interp.element(item)).collect::<R<KeySet>>()?)
        }
        Value::Tuple(source) => {
            let items = copies(source.to_vec(), memo)?;
            match source.labels() {
                Some((_, fields)) => fields.copied(source, items)?,
                None if items.iter().zip(source.iter()).any(|(copy, item)| !copy.is(item)) => Value::tuple(items),
                None => v.clone(),
            }
        }
        Value::Instance(object) => return copy_object(interp, v, object, memo, depth),
        _ if let Some(time) = super::datetime::of(v) => super::datetime::copied(time, true)?,
        _ if let Some(bytes) = super::bytearray::of(v) => super::bytearray::wrap(bytes.borrow().clone()),
        _ => return Ok(v.clone()),
    };
    memo.insert(id, result.clone());
    Ok(result)
}

fn copy_object(interp: &mut Interp, v: &Value, object: &Rc<Instance>, memo: &mut Memo, depth: usize) -> R<Value> {
    let id = Rc::as_ptr(object).cast();
    // `deepcopy(value, memo)` is not supported, so the method cannot make use of what is in there.
    if let Some(copy) = super::classes::call_special(interp, v, "__deepcopy__", [Value::dict(Map::default())])? {
        memo.insert(id, copy.clone());
        return Ok(copy);
    }
    check_plain(object)?;
    let copy = like(object);
    memo.insert(id, Value::Instance(copy.clone()));
    let attributes: Vec<_> = {
        let attributes = object.dict.borrow();
        attributes.keys().cloned().zip(attributes.values().cloned()).collect()
    };
    for (name, value) in attributes {
        let value = deep_copy(interp, &value, memo, depth)?;
        copy.dict.borrow_mut().append(&name, value);
    }
    Ok(Value::Instance(copy))
}
