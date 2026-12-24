//! Code for the attributes and items that a loop reads and sets. Helpers find them.

use super::super::super::ast::{Arg, BinOp, Expr};
use super::super::super::attrs::AttrName;
use super::super::analyze::{Elem, FIELDS, ITEM, Reject, Res, Ty};
use super::super::objects::NAME;
use super::super::{KEPT, expose, field, tag};
use super::stores::Thing;
use super::{Emitter, V, addr};
use cranelift_codegen::ir::Value as Cv;

impl Emitter<'_, '_, '_> {
    /// What the typer took an attribute or item for, if it is one that native code reads.
    pub(super) fn attribute(&self, e: &Expr) -> Option<Elem> {
        self.scope.attrs.get(&addr(e)).copied()
    }

    pub(super) fn attr(&mut self, attr: &AttrName) -> Res<Cv> {
        Ok(self.int(i64::try_from(expose(attr)).map_err(|_| Reject)?))
    }

    /// The object of `object.attr` or `object[key]`, then the name or key.
    fn holder(&mut self, e: &Expr) -> Res<[Cv; 4]> {
        let (object, key) = match e {
            Expr::Attr(object, attr) => (self.part(object)?, (self.int(NAME), self.attr(attr)?)),
            Expr::Sub(object, key) => (self.part(object)?, self.part(key)?),
            _ => return Err(Reject),
        };
        Ok([object.0, object.1, key.0, key.1])
    }

    fn read(&mut self, e: &Expr, ty: Option<Ty>) -> Res<Cv> {
        // What is there may be nothing that native code can go on with.
        if self.bail.is_some() && !self.clean {
            return Err(Reject);
        }
        let [kind, object, of_key, key] = self.holder(e)?;
        let ty = self.int(ty.map_or(-1, tag));
        let found = self.helper(field::ATTR, &[kind, object, of_key, key, ty])?;
        self.check();
        Ok(found)
    }

    /// Holds the lists and tuples that a nested loop finds elsewhere than in the region's
    /// variables, if there are any.
    pub(super) fn hold(&mut self, iter: &Expr) -> Res<bool> {
        if let Expr::Call(_, args, _) = iter {
            return args.iter().try_fold(false, |any, arg| match arg {
                Arg::Pos(arg) => Ok(self.hold(arg)? || any),
                _ => Ok(any),
            });
        }
        let Some(slot) = self.held_slot(iter).filter(|_| self.slot_of(iter).is_err()) else { return Ok(false) };
        // What is there may be nothing to go over.
        if !self.clean {
            return Err(Reject);
        }
        let slot = i64::try_from(slot).map_err(|_| Reject)?;
        let (object, slot, bounds) = match iter {
            Expr::Sub(object, at) if let Expr::Slice(start, end, None) = &**at => {
                (&**object, !slot, (start.as_deref(), end.as_deref()))
            }
            iter => (iter, slot, (None, None)),
        };
        let (kind, object) = self.part(object)?;
        let mut bound = |bound: Option<&Expr>, open| match bound {
            Some(at) => self.index(at),
            None => Ok(self.int(open)),
        };
        let (start, end) = (bound(bounds.0, 0)?, bound(bounds.1, i64::MAX)?);
        let slot = self.int(slot);
        self.helper(field::TAKE, &[slot, kind, object, start, end])?;
        self.check();
        Ok(true)
    }

    /// `object.attr` or `object[key]`, a number.
    pub(super) fn number(&mut self, e: &Expr) -> Res<V> {
        let Some(Elem::Num(ty)) = self.attribute(e) else { return Err(Reject) };
        let bits = self.read(e, Some(ty))?;
        Ok(self.decode(bits, ty))
    }

    /// `object.attr` or `object[key]`, any value: where that is.
    pub(super) fn value_of(&mut self, e: &Expr) -> Res<(Cv, Cv)> {
        let at = self.read(e, None)?;
        Ok((self.int(KEPT), at))
    }

    fn set(&mut self, target: &Expr, value: &Thing) -> Res<()> {
        let holder = self.holder(target)?;
        let value = self.place(value, ITEM)?;
        self.set_field(FIELDS.saturating_sub(1), value)?;
        self.helper(field::ASSIGN, &holder)?;
        self.check();
        self.commit();
        // It may be a dict that the region goes over.
        if matches!(target, Expr::Sub(..)) && self.walks_dicts() { self.refresh_seqs() } else { Ok(()) }
    }

    /// `object.attr = value`.
    pub(super) fn set_attribute(&mut self, target: &Expr, value: &Expr) -> Res<()> {
        let value = self.value(value)?;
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
