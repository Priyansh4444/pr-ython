//! Types of the attributes that a loop reads and sets.

use super::super::super::ast::Expr;
use super::super::super::attrs::AttrName;
use super::super::super::value::Value;
use super::{Binding, Elem, Reject, Res, Ty, Typer, addr, binding, seq_key};

impl Typer<'_, '_> {
    /// What `object.attr` is, going by what it is now. Compiled code checks each value again.
    pub(super) fn attribute(&mut self, e: &Expr) -> Res<Elem> {
        let Expr::Attr(object, attr) = e else { return Err(Reject) };
        if !self.scope.is_loop {
            return Err(Reject);
        }
        self.object(object)?;
        if let Some(elem) = self.scope.attrs.get(&addr(e)) {
            return Ok(*elem);
        }
        let elem = self.current(object, attr).map(|value| Elem::of(&value)).ok_or(Reject)?;
        self.scope.attrs.insert(addr(e), elem);
        self.changed = true;
        Ok(elem)
    }

    /// An attribute that is a number.
    pub(super) fn number(&mut self, e: &Expr) -> Res<Ty> {
        if let Elem::Num(ty) = self.attribute(e)? { Ok(ty) } else { Err(Reject) }
    }

    /// An object with attributes: a variable or an attribute of another.
    fn object(&mut self, e: &Expr) -> Res<()> {
        let Expr::Name(name) = e else {
            return if self.attribute(e)? == Elem::Any { Ok(()) } else { Err(Reject) };
        };
        let Binding::Outer(var) = binding(&self.levels, name.var.get())? else { return Err(Reject) };
        match self.key_of(var) {
            Some(key) if !self.scope.kept.contains(&key) => self.keep_key(key),
            _ => Ok(()),
        }
    }

    /// What `object.attr` is now.
    fn current(&self, object: &Expr, attr: &AttrName) -> Option<Value> {
        let look = |object: &Value| {
            let Value::Instance(object) = object else { return None };
            object.peek(attr, |value| Some(value.clone()))
        };
        match object {
            Expr::Name(name) => {
                let Ok(Binding::Outer(var)) = binding(&self.levels, name.var.get()) else { return None };
                look(self.w.value(seq_key(var)?)?)
            }
            Expr::Attr(outer, inner) => look(&self.current(outer, inner)?),
            _ => None,
        }
    }

    /// `object.attr = value`.
    pub(super) fn set_attribute(&mut self, target: &Expr, value: &Expr) -> Res<()> {
        self.attribute(target)?;
        self.thing(value)
    }
}
