//! Types of the attributes that a loop reads and sets.

use super::super::super::ast::Expr;
use super::{Binding, Elem, Reject, Res, Ty, Typer, addr, binding};

impl Typer<'_, '_> {
    /// What `object.attr` is, going by what it is now. Compiled code checks each value again.
    pub(super) fn attribute(&mut self, e: &Expr) -> Res<Elem> {
        let Expr::Attr(object, _) = e else { return Err(Reject) };
        if !self.scope.is_loop {
            return Err(Reject);
        }
        self.object(object)?;
        if let Some(elem) = self.scope.attrs.get(&addr(e)) {
            return Ok(*elem);
        }
        let elem = self.present(e).map(|value| Elem::of(&value)).ok_or(Reject)?;
        self.scope.attrs.insert(addr(e), elem);
        self.changed = true;
        Ok(elem)
    }

    /// An attribute that is a number.
    pub(super) fn number(&mut self, e: &Expr) -> Res<Ty> {
        if let Elem::Num(ty) = self.attribute(e)? { Ok(ty) } else { Err(Reject) }
    }

    /// An object with attributes: a variable or an attribute of another.
    pub(super) fn object(&mut self, e: &Expr) -> Res<()> {
        let Expr::Name(name) = e else {
            return if self.attribute(e)? == Elem::Any { Ok(()) } else { Err(Reject) };
        };
        let var = match binding(&self.levels, name.var.get())? {
            Binding::Item(Elem::Any) => return Ok(()),
            Binding::Item(Elem::Num(_) | Elem::Line) => return Err(Reject),
            Binding::Outer(var) => var,
        };
        match self.key_of(var) {
            Some(key) if !self.scope.kept.contains(&key) => self.keep_key(key),
            _ => Ok(()),
        }
    }

    /// `object.attr = value`.
    pub(super) fn set_attribute(&mut self, target: &Expr, value: &Expr) -> Res<()> {
        self.attribute(target)?;
        self.item(value)
    }
}
