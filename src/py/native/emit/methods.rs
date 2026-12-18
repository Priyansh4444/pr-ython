//! Code for the small methods and functions that are part of a loop.

use super::super::super::ast::{Arg, Expr, Stmt, Var};
use super::super::analyze::methods::{Inlined, Step};
use super::super::analyze::{Binding, Elem, Reject, Res, Ty, binding, literal_defaults};
use super::super::{KEPT, expose, field};
use super::{Emitter, Loaded, V, addr, clif};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value as Cv, types};
use std::rc::Rc;

impl Emitter<'_, '_, '_> {
    /// The function that a call is, if that is part of the region.
    pub(super) fn inlined(&self, call: &Expr) -> Option<Inlined> {
        self.scope.inlined.get(&addr(call)).cloned()
    }

    /// Runs the body of a function. The interpreter does all of the call where that fails, which
    /// it can do because the only effect comes last.
    pub(super) fn inline(&mut self, call: &Expr, Inlined { def, ret }: &Inlined) -> Res<Option<V>> {
        let Expr::Call(callee, args, _) = call else { return Err(Reject) };
        if self.bail.is_some() && !self.clean {
            return Err(Reject);
        }
        let (outer, clean) = (self.err, self.clean);
        let failed = self.builder.create_block();
        self.builder.set_cold_block(failed);
        self.err = failed;
        let mut items = Vec::with_capacity(def.params.len());
        if let Expr::Attr(object, attr) = &**callee {
            let (kind, object) = self.part(object)?;
            let def = self.int(i64::try_from(expose(&**def)).map_err(|_| Reject)?);
            let args = [kind, object, self.attr(attr)?, def];
            let at = self.helper(field::METHOD, &args)?;
            self.check();
            items.push((0, Loaded::At(at)));
        }
        let depth = i64::try_from(self.levels.len()).map_err(|_| Reject)?;
        let limit = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, field::LIMIT);
        let deep = self.builder.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, limit, depth.saturating_add(1));
        self.fail_if(deep, 1)?;
        for arg in args {
            let Arg::Pos(arg) = arg else { return Err(Reject) };
            let slot = u32::try_from(items.len()).map_err(|_| Reject)?;
            items.push((slot, self.argument(arg)?));
        }
        for param in literal_defaults(def, items.len())? {
            let slot = u32::try_from(items.len()).map_err(|_| Reject)?;
            items.push((slot, Loaded::Num(self.expr(param.default.as_ref().ok_or(Reject)?)?)));
        }
        self.levels.push((items, Rc::new([])));
        let made = self.steps(&def.body, *ret);
        self.levels.pop();
        let made = made?;
        let done = self.builder.create_block();
        self.builder.ins().jump(done, &[]);
        self.builder.switch_to_block(failed);
        let code = self.int(9);
        self.helper(field::FAIL, &[code])?;
        self.builder.ins().jump(outer, &[]);
        self.builder.switch_to_block(done);
        if self.err == failed {
            (self.err, self.clean) = (outer, clean);
        }
        Ok(made)
    }

    /// A number, or where an object is.
    fn argument(&mut self, e: &Expr) -> Res<Loaded> {
        let object = match e {
            Expr::Name(name) => match binding(&self.levels, name.var.get())? {
                Binding::Item(item) => return Ok(item),
                Binding::Outer(var) => match (self.key_of(var), var) {
                    (Some(key), _) => self.scope.kept.contains(&key),
                    (None, Var::Global(slot)) => self.sh.world.constant(slot).is_none(),
                    _ => false,
                },
            },
            Expr::Attr(..) => self.attribute(e) == Some(Elem::Any),
            _ => false,
        };
        if !object {
            return self.expr(e).map(Loaded::Num);
        }
        let (kind, word) = self.part(e)?;
        if matches!(e, Expr::Attr(..)) {
            return Ok(Loaded::At(word));
        }
        let at = self.helper(field::ADDRESS, &[kind, word])?;
        self.check();
        Ok(Loaded::At(at))
    }

    fn steps(&mut self, body: &[Stmt], ret: Option<Ty>) -> Res<Option<V>> {
        match Step::of(body)? {
            Step::Let(name, value, others) => {
                let Var::Local(slot) = name.var.get() else { return Err(Reject) };
                let value = self.argument(value)?;
                self.levels.last_mut().ok_or(Reject)?.0.push((slot, value));
                self.steps(others, ret)
            }
            Step::If(cond, then, orelse) => {
                let holds = self.cond(cond)?;
                let (yes, no, join) =
                    (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
                self.builder.ins().brif(holds, yes, &[], no, &[]);
                let result = ret.map(|ty| (self.builder.declare_var(clif(ty)), ty));
                let before = (self.err, self.clean);
                let mut after = before;
                for (block, body) in [(yes, then), (no, orelse)] {
                    (self.err, self.clean) = before;
                    self.builder.switch_to_block(block);
                    let bound = self.levels.last().map_or(0, |(items, _)| items.len());
                    let made = self.steps(body, ret)?;
                    self.levels.last_mut().ok_or(Reject)?.0.truncate(bound);
                    if let (Some((var, ty)), Some(made)) = (result, made) {
                        if !ty.takes(made.ty) {
                            return Err(Reject);
                        }
                        self.builder.def_var(var, made.v);
                    }
                    self.builder.ins().jump(join, &[]);
                    if self.err != before.0 {
                        after = (self.err, self.clean);
                    }
                }
                self.builder.switch_to_block(join);
                (self.err, self.clean) = after;
                Ok(result.map(|(var, ty)| V { v: self.builder.use_var(var), ty }))
            }
            Step::Give(None) => Ok(None),
            Step::Give(Some(value)) if ret.is_some() => self.expr(value).map(Some),
            Step::Give(Some(value)) => self.part(value).map(|_| None),
            Step::Set(target, value) => self.set_attribute(target, value).map(|()| None),
            Step::Aug(target, op, value) => self.aug_attribute(target, op, value).map(|()| None),
        }
    }

    /// A value that an item's field holds as it is: where that is.
    pub(super) fn whole(&mut self, e: &Expr) -> Res<Option<(Cv, Cv)>> {
        let at = match e {
            Expr::Name(name) => match binding(&self.levels, name.var.get())? {
                Binding::Item(Loaded::At(at)) => Some(at),
                _ => None,
            },
            Expr::Attr(..) if self.attribute(e) == Some(Elem::Any) => return self.value_of(e).map(Some),
            _ => None,
        };
        Ok(at.map(|at| (self.int(KEPT), at)))
    }
}
