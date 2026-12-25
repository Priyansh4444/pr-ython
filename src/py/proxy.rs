//! `types.MappingProxyType`: a dict that cannot be changed through it.

use super::builtins::{Kw, call_method, no_kw};
use super::extension::{Extension, cast, wrap};
use super::interp::{Interp, R, unsupported};
use super::objects::Obj;
use super::value::{ExcKind, Key, Value};
use std::rc::Rc;

#[derive(Debug)]
struct Proxy(Value);

/// The dict that a proxy shows.
pub fn behind(object: &Obj) -> Option<&Value> {
    cast::<Proxy>(object).map(|proxy| &proxy.0)
}

/// `MappingProxyType(mapping)`.
pub fn new(args: Vec<Value>, kw: &Kw) -> R<Value> {
    no_kw(kw, "mappingproxy")?;
    let [mapping] = super::builtins::owned_args(args, "mappingproxy")?;
    if matches!(mapping, Value::Dict(_)) { Ok(wrap(Proxy(mapping))) } else { unsupported("a proxy of no dict") }
}

impl Extension for Proxy {
    fn type_name(&self) -> &'static str {
        "mappingproxy"
    }

    fn hashable(&self) -> bool {
        false
    }

    fn truthy(&self) -> bool {
        self.0.truthy()
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        if !matches!(name, "get" | "keys" | "items" | "values" | "copy") {
            return super::builtins::no_method(interp, &Value::Obj(this.clone()), name);
        }
        call_method(interp, self.0.clone(), name, args, kw)
    }

    fn iterate(&self, interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        interp.iter_value(&self.0)
    }

    fn item(&self, interp: &mut Interp, index: &Value) -> R<Value> {
        interp.get_item(&self.0, index)
    }

    fn set_item(&self, _interp: &mut Interp, _index: &Value, _value: &Value) -> R<()> {
        let message = "'mappingproxy' object does not support item assignment";
        Err(Interp::exc(ExcKind::TypeError, message))
    }

    fn holds(&self, item: &Value) -> R<bool> {
        let Value::Dict(dict) = &self.0 else { return unsupported("a proxy of no dict") };
        if super::classes::is_user(item) {
            return unsupported("this key of a proxy");
        }
        let Ok(key) = Key::new(item.clone()) else { return unsupported("a key that has no hash") };
        Ok(dict.borrow().map.contains_key(&key))
    }

    fn len(&self) -> R<usize> {
        let Value::Dict(dict) = &self.0 else { return unsupported("a proxy of no dict") };
        Ok(dict.borrow().map.len())
    }

    fn is_mapping(&self) -> bool {
        true
    }
}
