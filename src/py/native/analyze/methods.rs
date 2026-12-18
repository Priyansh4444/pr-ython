//! Small methods and functions that a loop calls with objects. They become part of the loop:
//! their parameters and variables are bound like those of a comprehension.

use super::super::super::ast::{Arg, BinOp, Expr, FuncDef, Name, Stmt, StmtKind, Var};
use super::super::super::classes;
use super::super::super::value::{Function, Value};
use super::{Elem, Reject, Res, Ty, Typer, addr, bin_ty, join, literal_defaults, returns};
use std::rc::Rc;

/// How many calls in each other become part of a loop.
const DEEPEST: usize = 4;

/// What a body comes down to, from its first statement on.
pub enum Step<'a> {
    /// `name = value`, then the rest.
    Let(&'a Name, &'a Expr, &'a [Stmt]),
    /// One of two bodies.
    If(&'a Expr, &'a [Stmt], &'a [Stmt]),
    /// What it returns.
    Give(Option<&'a Expr>),
    /// `object.attr = value`, and nothing after it that could fail.
    Set(&'a Expr, &'a Expr),
    /// `object.attr op= value` in the same way.
    Aug(&'a Expr, BinOp, &'a Expr),
}

impl<'a> Step<'a> {
    pub fn of(body: &'a [Stmt]) -> Res<Self> {
        let Some((first, rest)) = body.split_first() else { return Ok(Self::Give(None)) };
        match &first.kind {
            StmtKind::Pass | StmtKind::Expr(Expr::Const(_)) => Self::of(rest),
            StmtKind::Return(value) => Ok(Self::Give(value.as_ref())),
            StmtKind::If(cond, then, orelse) if rest.is_empty() => Ok(Self::If(cond, then, orelse)),
            StmtKind::If(cond, then, orelse) if orelse.is_empty() && returns(then) => Ok(Self::If(cond, then, rest)),
            StmtKind::AugAssign(target @ Expr::Attr(..), op, value) if rest.is_empty() => {
                Ok(Self::Aug(target, *op, value))
            }
            StmtKind::Assign(targets, value) => match targets.as_slice() {
                [Expr::Name(name)] => Ok(Self::Let(name, value, rest)),
                [target @ Expr::Attr(..)] if rest.is_empty() => Ok(Self::Set(target, value)),
                _ => Err(Reject),
            },
            _ => Err(Reject),
        }
    }
}

/// A call that is part of the region: the function, and what it returns if that is a number.
#[derive(Clone)]
pub struct Inlined {
    pub def: Rc<FuncDef>,
    pub ret: Option<Ty>,
}

/// Objects that the variables of a level hold at the moment, for what their attributes are.
pub(super) struct Samples {
    level: usize,
    /// The function that the level is for, if any.
    def: usize,
    values: Vec<(u32, Value)>,
}

/// Whether the body of a function can be anywhere: it needs nothing but its arguments.
fn movable(function: &Function) -> bool {
    let def = &function.def;
    function.closure.cells().is_empty()
        && !def.collects()
        && !def.generator
        && def.positional == def.params.len()
        && !def.scope.calls_super.get()
}

impl Typer<'_, '_> {
    /// A call of a method of an object, or of a function with one, if `e` is that. `dropped` says
    /// that nothing uses what it returns.
    pub(super) fn object_call(&mut self, e: &Expr, dropped: bool) -> Option<Res<Option<Ty>>> {
        let Expr::Call(callee, args, _) = e else { return None };
        if !self.scope.is_loop {
            return None;
        }
        if let Expr::Attr(object, attr) = &**callee {
            let receiver = self.present(object).filter(|value| matches!(value, Value::Instance(_)))?;
            let (function, first) = classes::method(&receiver, attr)?;
            let receiver = first.filter(|first| matches!(first, Value::Instance(_)))?;
            if !movable(&function) {
                return Some(Err(Reject));
            }
            let made = self.object(object).and_then(|()| self.inline(&function.def, Some(receiver), args, dropped));
            return Some(self.note(e, &function.def, made));
        }
        let object = |arg: &Arg| matches!(arg, Arg::Pos(arg) if matches!(self.present(arg), Some(Value::Instance(_))));
        let Expr::Name(name) = &**callee else { return None };
        let Var::Global(slot) = name.var.get() else { return None };
        let Some(Value::Func(function)) = self.w.global(slot) else { return None };
        if !args.iter().any(object) || !movable(function) {
            return None;
        }
        let def = function.def.clone();
        let made = self.guard(callee).and_then(|_| self.inline(&def, None, args, dropped));
        Some(self.note(e, &def, made))
    }

    fn note(&mut self, e: &Expr, def: &Rc<FuncDef>, made: Res<Option<Ty>>) -> Res<Option<Ty>> {
        let ret = made?;
        let known = self.scope.inlined.insert(addr(e), Inlined { def: def.clone(), ret });
        self.changed |= known.is_none_or(|known| known.ret != ret || !Rc::ptr_eq(&known.def, def));
        Ok(ret)
    }

    fn inline(&mut self, def: &Rc<FuncDef>, receiver: Option<Value>, args: &[Arg], dropped: bool) -> Res<Option<Ty>> {
        if self.samples.len() >= DEEPEST || self.samples.iter().any(|known| known.def == addr(&**def)) {
            return Err(Reject);
        }
        let body = def.body.parsed().ok_or(Reject)?;
        let (mut items, mut values) = (Vec::new(), Vec::new());
        let bound = usize::from(receiver.is_some());
        if let Some(receiver) = receiver {
            items.push((0, Elem::Any));
            values.push((0, receiver));
        }
        let given = args.len().saturating_add(bound);
        for (slot, arg) in (u32::from(bound != 0)..).zip(args) {
            let Arg::Pos(arg) = arg else { return Err(Reject) };
            let Some((elem, value)) = self.argument(arg)? else { return Ok(None) };
            items.push((slot, elem));
            values.extend(value.map(|value| (slot, value)));
        }
        for (slot, param) in (u32::try_from(given).map_err(|_| Reject)?..).zip(literal_defaults(def, given)?) {
            let default = param.default.as_ref().ok_or(Reject)?;
            items.push((slot, Elem::Num(self.expr(default)?.ok_or(Reject)?)));
        }
        self.samples.push(Samples { level: self.levels.len(), def: addr(&**def), values });
        self.levels.push((items, Rc::new([])));
        let made = self.steps(body, dropped);
        self.levels.pop();
        self.samples.pop();
        made
    }

    /// What a variable is bound to: a number, or an object.
    fn argument(&mut self, e: &Expr) -> Res<Option<(Elem, Option<Value>)>> {
        if let Some(value @ Value::Instance(_)) = self.present(e) {
            self.object(e)?;
            return Ok(Some((Elem::Any, Some(value))));
        }
        Ok(self.expr(e)?.map(|ty| (Elem::Num(ty), None)))
    }

    fn steps(&mut self, body: &[Stmt], dropped: bool) -> Res<Option<Ty>> {
        match Step::of(body)? {
            Step::Let(name, value, rest) => {
                let Var::Local(slot) = name.var.get() else { return Err(Reject) };
                let Some((elem, value)) = self.argument(value)? else { return Ok(None) };
                let (Some((items, _)), Some(known)) = (self.levels.last_mut(), self.samples.last_mut()) else {
                    return Err(Reject);
                };
                items.push((slot, elem));
                known.values.extend(value.map(|value| (slot, value)));
                self.steps(rest, dropped)
            }
            Step::If(cond, then, orelse) => {
                self.cond(cond)?;
                let bound = self.levels.last().map_or(0, |(items, _)| items.len());
                let held = self.samples.last().map_or(0, |known| known.values.len());
                let mut branch = |body| {
                    let made = self.steps(body, dropped);
                    if let (Some((items, _)), Some(known)) = (self.levels.last_mut(), self.samples.last_mut()) {
                        items.truncate(bound);
                        known.values.truncate(held);
                    }
                    made
                };
                join(branch(then)?, branch(orelse)?)
            }
            Step::Give(None) if dropped => Ok(None),
            Step::Give(Some(value)) if dropped => self.part(value).map(|()| None),
            Step::Give(Some(value)) => self.expr(value),
            Step::Set(target, value) if dropped => self.set_attribute(target, value).map(|()| None),
            Step::Aug(target, op, value) if dropped => {
                let old = self.number(target)?;
                match self.expr(value)? {
                    Some(ty) if bin_ty(op, old, ty, value)? != old => Err(Reject),
                    _ => Ok(None),
                }
            }
            _ => Err(Reject),
        }
    }

    /// What a variable or an attribute is now, if that is known.
    pub(super) fn present(&self, e: &Expr) -> Option<Value> {
        match e {
            Expr::Name(name) => {
                let mut var = name.var.get();
                for (level, (_, captures)) in self.levels.iter().enumerate().rev() {
                    match var {
                        Var::Local(slot) => {
                            let known = self.samples.iter().find(|known| known.level == level)?;
                            let found = known.values.iter().rev().find(|(at, _)| *at == slot);
                            return found.map(|(_, value)| value.clone());
                        }
                        Var::Free(i) => var = *captures.get(super::index(i))?,
                        _ => break,
                    }
                }
                self.w.value(super::seq_key(var)?).cloned()
            }
            Expr::Attr(object, attr) => {
                let Value::Instance(object) = self.present(object)? else { return None };
                object.peek(attr, |value| Some(value.clone()))
            }
            _ => None,
        }
    }

    /// Notes one of the items that a comprehension goes over.
    pub(super) fn sample(&mut self, target: &Expr) {
        let values = match (target, &self.w.sample) {
            (Expr::Name(name), Some(item)) if let Var::Local(slot) = name.var.get() => vec![(slot, item.clone())],
            _ => Vec::new(),
        };
        self.samples.push(Samples { level: self.levels.len(), def: 0, values });
    }
}
