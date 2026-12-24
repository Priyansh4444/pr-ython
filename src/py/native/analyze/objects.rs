//! Types of the attributes that a loop reads and sets, and of the items of what is in variables and
//! attributes.

use super::super::super::ast::{BinOp, Expr};
use super::super::super::value::Value;
use super::{Binding, Elem, Reject, Res, Ty, Typer, addr, bin_ty, binding};

impl Typer<'_, '_> {
    /// Whether the region reads or sets `object[key]` as it does attributes.
    pub(super) fn is_item(&self, e: &Expr) -> bool {
        self.scope.attrs.contains_key(&addr(e))
    }

    /// The object of `object.attr` or `object[key]`, and the key.
    fn holder(&mut self, e: &Expr) -> Res<()> {
        if !self.scope.is_loop {
            return Err(Reject);
        }
        match e {
            Expr::Attr(object, _) => self.object(object),
            Expr::Sub(object, key) => {
                self.object(object)?;
                self.part(key)
            }
            _ => Err(Reject),
        }
    }

    /// What `object.attr` or `object[key]` is, going by what it is now. Compiled code checks each
    /// value again.
    pub(super) fn attribute(&mut self, e: &Expr) -> Res<Elem> {
        self.holder(e)?;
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
            Some(key) if !self.scope.kept.contains(&key) && !self.scope.seqs.contains_key(&key) => self.keep_key(key),
            _ => Ok(()),
        }
    }

    /// A nested loop over what no variable of the region names: the list or tuple in a variable or
    /// attribute, or a slice. Compiled code only hands its items on.
    pub(super) fn taken(&mut self, iter: &Expr) -> Res<()> {
        let object = match iter {
            Expr::Sub(object, at) if let Expr::Slice(start, end, None) = &**at => {
                [start, end].into_iter().flatten().try_for_each(|bound| self.index(bound))?;
                object
            }
            iter => iter,
        };
        self.object(object)?;
        let first = match self.present(object).ok_or(Reject)? {
            Value::List(items) => items.try_borrow().ok().and_then(|items| items.first().cloned()),
            Value::Tuple(items) => items.first().cloned(),
            _ => return Err(Reject),
        };
        if first.is_some_and(|first| Elem::of(&first) == Elem::Any) { Ok(()) } else { Err(Reject) }
    }

    /// `object.attr = value` or `object[key] = value`.
    pub(super) fn set_attribute(&mut self, target: &Expr, value: &Expr) -> Res<()> {
        if let Expr::Sub(object, _) = target {
            self.holder(target)?;
            if !matches!(self.present(object), Some(Value::List(_) | Value::Dict(_))) {
                return Err(Reject);
            }
            self.changed |= self.scope.attrs.insert(addr(target), Elem::Any).is_none();
        } else {
            self.attribute(target)?;
        }
        self.item(value)
    }

    /// `object.attr op= value` or `object[key] op= value`.
    pub(super) fn aug_attribute(&mut self, target: &Expr, op: BinOp, value: &Expr) -> Res<()> {
        let old = self.number(target)?;
        match self.expr(value)? {
            Some(ty) if bin_ty(op, old, ty, value)? != old => Err(Reject),
            _ => Ok(()),
        }
    }
}
