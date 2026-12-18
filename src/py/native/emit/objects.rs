//! Code for the attributes that a loop reads and sets. Helpers find them.

use super::super::super::ast::{BinOp, Expr};
use super::super::super::attrs::AttrName;
use super::super::analyze::{Elem, FIELDS, ITEM, Reject, Res, Ty};
use super::super::{KEPT, expose, field, tag};
use super::stores::Thing;
use super::{Emitter, V, addr};
use cranelift_codegen::ir::Value as Cv;

impl Emitter<'_, '_, '_> {
    /// What the typer took an attribute for, if it is one that native code reads.
    pub(super) fn attribute(&self, e: &Expr) -> Option<Elem> {
        self.scope.attrs.get(&addr(e)).copied()
    }

    pub(super) fn attr(&mut self, attr: &AttrName) -> Res<Cv> {
        Ok(self.int(i64::try_from(expose(attr)).map_err(|_| Reject)?))
    }

    fn read(&mut self, e: &Expr, ty: Option<Ty>) -> Res<Cv> {
        let Expr::Attr(object, attr) = e else { return Err(Reject) };
        // What is there may be nothing that native code can go on with.
        if self.bail.is_some() && !self.clean {
            return Err(Reject);
        }
        let (kind, object) = self.part(object)?;
        let args = [kind, object, self.attr(attr)?, self.int(ty.map_or(-1, tag))];
        let found = self.helper(field::ATTR, &args)?;
        self.check();
        Ok(found)
    }

    /// `object.attr`, a number.
    pub(super) fn number(&mut self, e: &Expr) -> Res<V> {
        let Some(Elem::Num(ty)) = self.attribute(e) else { return Err(Reject) };
        let bits = self.read(e, Some(ty))?;
        Ok(self.decode(bits, ty))
    }

    /// `object.attr`, any value: where that is.
    pub(super) fn value_of(&mut self, e: &Expr) -> Res<(Cv, Cv)> {
        let at = self.read(e, None)?;
        Ok((self.int(KEPT), at))
    }

    fn set(&mut self, target: &Expr, value: &Thing) -> Res<()> {
        let Expr::Attr(object, attr) = target else { return Err(Reject) };
        let (kind, object) = self.part(object)?;
        let value = self.place(value, ITEM)?;
        self.set_field(FIELDS.saturating_sub(1), value)?;
        let args = [kind, object, self.attr(attr)?];
        self.helper(field::ASSIGN, &args)?;
        self.check();
        self.commit();
        Ok(())
    }

    /// `object.attr = value`.
    pub(super) fn set_attribute(&mut self, target: &Expr, value: &Expr) -> Res<()> {
        let value = self.thing(value)?;
        self.set(target, &value)
    }

    /// `object.attr op= value`.
    pub(super) fn aug_attribute(&mut self, target: &Expr, op: BinOp, value: &Expr) -> Res<()> {
        let old = self.number(target)?;
        let more = self.expr(value)?;
        let new = self.binop(op, old, more, value)?;
        let new = (self.int(tag(new.ty)), self.bits(new));
        self.set(target, &Thing::One(new))
    }
}
