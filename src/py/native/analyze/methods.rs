//! Small methods and functions that a loop calls with objects. They become part of the loop:
//! their parameters and variables are bound like those of a comprehension.

use super::super::super::ast::{Arg, BinOp, Expr, FuncDef, Name, Stmt, StmtKind, Var};
use super::super::super::attrs::AttrName;
use super::super::super::classes;
use super::super::super::interp::plain_init;
use super::super::super::value::{Function, KeyRef, Value};
use super::super::objects::Creation;
use super::{
    Binding, Elem, Guard, ITEM, Reject, Res, Ty, Typer, addr, binding, index, join, literal_defaults, returns,
};
use std::collections::hash_map::Entry;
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

/// The attributes that an `__init__` sets and what they get, if it does nothing else.
pub fn settings(init: &FuncDef) -> Res<Vec<(&AttrName, &Expr)>> {
    let mut set: Vec<(&AttrName, &Expr)> = Vec::new();
    for stmt in init.body.parsed().ok_or(Reject)? {
        match &stmt.kind {
            StmtKind::Pass | StmtKind::Expr(Expr::Const(_)) => {}
            StmtKind::Assign(targets, value) => {
                let (targets, values) = match (targets.as_slice(), value) {
                    ([Expr::Tuple(targets)], Expr::Tuple(values)) if targets.len() == values.len() => {
                        (&**targets, &**values)
                    }
                    ([target], value) => (std::slice::from_ref(target), std::slice::from_ref(value)),
                    _ => return Err(Reject),
                };
                for (target, value) in targets.iter().zip(values) {
                    let Expr::Attr(object, attr) = target else { return Err(Reject) };
                    let own = matches!(&**object, Expr::Name(name) if matches!(name.var.get(), Var::Local(0)));
                    if !own || set.iter().any(|(known, _)| known.id == attr.id) {
                        return Err(Reject);
                    }
                    set.push((attr, value));
                }
            }
            _ => return Err(Reject),
        }
    }
    // The last field is where a helper that stores the object finds what it is.
    if set.len() < ITEM { Ok(set) } else { Err(Reject) }
}

/// What becomes of what a call returns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    Nothing,
    Number,
    /// It is stored, and has to be an object made for that.
    Object,
}

/// A call that is part of the region: the function, and what it returns if that is a number.
#[derive(Clone)]
pub struct Inlined {
    pub def: Rc<FuncDef>,
    pub ret: Option<Ty>,
    /// It returns a new object.
    pub makes: bool,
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

/// `[]`, which an `__init__` gives an attribute of its own.
pub const fn empty_list(e: &Expr) -> bool {
    matches!(e, Expr::List(items) if items.is_empty())
}

/// What a container has for a key, or one of its items where the key is not known.
fn present_item(object: &Value, key: Option<&Value>) -> Option<Value> {
    let at = |len: usize| match key {
        Some(Value::Int(at)) => super::super::position(*at, len).unwrap_or(0),
        _ => 0,
    };
    match object {
        Value::List(items) => {
            let items = items.try_borrow().ok()?;
            items.get(at(items.len())).cloned()
        }
        Value::Tuple(items) => items.get(at(items.len())).cloned(),
        Value::Dict(dict) => {
            let dict = dict.try_borrow().ok()?;
            let known = key
                .filter(|key| matches!(key, Value::Int(_) | Value::Str(_)))
                .and_then(|key| dict.map.get(&KeyRef(key)));
            known.or_else(|| dict.map.next_from(0).map(|(_, _, value)| value)).cloned()
        }
        _ => None,
    }
}

impl Typer<'_, '_> {
    /// A call of a method of an object, or of a function with one, if `e` is that.
    pub(super) fn object_call(&mut self, e: &Expr, to: Use) -> Option<Res<Option<Ty>>> {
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
            let made = self.object(object).and_then(|()| self.inline(&function.def, Some(receiver), args, to));
            return Some(self.note(e, &function.def, to, made));
        }
        let object = |arg: &Arg| matches!(arg, Arg::Pos(arg) if matches!(self.present(arg), Some(Value::Instance(_))));
        let Expr::Name(name) = &**callee else { return None };
        let Var::Global(slot) = name.var.get() else { return None };
        let Some(Value::Func(function)) = self.w.global(slot) else { return None };
        if !args.iter().any(object) || !movable(function) {
            return None;
        }
        let def = function.def.clone();
        let made = self.guard(callee).and_then(|_| self.inline(&def, None, args, to));
        Some(self.note(e, &def, to, made))
    }

    fn note(&mut self, e: &Expr, def: &Rc<FuncDef>, to: Use, made: Res<Option<Ty>>) -> Res<Option<Ty>> {
        let ret = made?;
        let makes = to == Use::Object;
        let known = self.scope.inlined.insert(addr(e), Inlined { def: def.clone(), ret, makes });
        self.changed |=
            known.is_none_or(|known| known.ret != ret || known.makes != makes || !Rc::ptr_eq(&known.def, def));
        Ok(ret)
    }

    /// A call that makes an object, of a class or of a function that does.
    pub(super) fn creation(&mut self, e: &Expr) -> Res<()> {
        let Expr::Call(callee, args, _) = e else { return Err(Reject) };
        if !self.scope.is_loop {
            return Err(Reject);
        }
        let class = match &**callee {
            Expr::Name(name) => match binding(&self.levels, name.var.get())? {
                Binding::Outer(var @ Var::Global(slot)) => match self.w.global(slot) {
                    Some(Value::Class(class)) => Some((var, slot, class.clone())),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let Some((var, slot, class)) = class else {
            return self.object_call(e, Use::Object).ok_or(Reject)?.map(drop);
        };
        // A variable of the region can change without the guard noticing.
        if self.key_of(var).is_some_and(|key| self.scope.types.contains_key(&key) || self.scope.kept.contains(&key)) {
            return Err(Reject);
        }
        let init = plain_init(&class).filter(|init| movable(init)).ok_or(Reject)?;
        let set = settings(&init.def)?;
        self.with(&init.def, None, 1, args, |t| {
            set.iter().try_for_each(|(_, value)| if empty_list(value) { Ok(()) } else { t.part(value) })
        })?;
        self.session.guards.insert(Guard::Class(slot, addr(&*class)));
        if let Entry::Vacant(entry) = self.scope.created.entry(addr(e)) {
            let names = set.iter().map(|(name, _)| AttrName::new(name.id.clone())).collect();
            let creation = Creation { class, init: init.clone(), names };
            if !creation.holds() {
                return Err(Reject);
            }
            entry.insert(Rc::new(creation));
            self.changed = true;
        }
        Ok(())
    }

    fn inline(&mut self, def: &Rc<FuncDef>, receiver: Option<Value>, args: &[Arg], to: Use) -> Res<Option<Ty>> {
        let body = def.body.parsed().ok_or(Reject)?;
        let bound = u32::from(receiver.is_some());
        self.with(def, receiver, bound, args, |t| t.steps(body, to)).map(Option::flatten)
    }

    /// Runs `pass` with the parameters of `def` from `first` on bound to `args`, unless something is
    /// not known of those yet.
    fn with<T>(
        &mut self,
        def: &Rc<FuncDef>,
        receiver: Option<Value>,
        first: u32,
        args: &[Arg],
        pass: impl FnOnce(&mut Self) -> Res<T>,
    ) -> Res<Option<T>> {
        if self.samples.len() >= DEEPEST || self.samples.iter().any(|known| known.def == addr(&**def)) {
            return Err(Reject);
        }
        let (mut items, mut values) = (Vec::new(), Vec::new());
        if let Some(receiver) = receiver {
            items.push((0, Elem::Any));
            values.push((0, receiver));
        }
        for (slot, arg) in (first..).zip(args) {
            let Arg::Pos(arg) = arg else { return Err(Reject) };
            let Some((elem, value)) = self.argument(arg)? else {
                return if self.strict { Err(Reject) } else { Ok(None) };
            };
            items.push((slot, elem));
            values.extend(value.map(|value| (slot, value)));
        }
        let given = args.len().saturating_add(index(first));
        for (slot, param) in (u32::try_from(given).map_err(|_| Reject)?..).zip(literal_defaults(def, given)?) {
            let default = param.default.as_ref().ok_or(Reject)?;
            items.push((slot, Elem::Num(self.expr(default)?.ok_or(Reject)?)));
        }
        self.samples.push(Samples { level: self.levels.len(), def: addr(&**def), values });
        self.levels.push((items, Rc::new([])));
        let made = pass(self);
        self.levels.pop();
        self.samples.pop();
        made.map(Some)
    }

    /// What a variable is bound to: a number, or anything else that is somewhere already.
    fn argument(&mut self, e: &Expr) -> Res<Option<(Elem, Option<Value>)>> {
        if let Some(value @ Value::Instance(_)) = self.present(e) {
            self.object(e)?;
            return Ok(Some((Elem::Any, Some(value))));
        }
        if let Ok(ty) = self.attempt(|t| t.expr(e)) {
            return Ok(ty.map(|ty| (Elem::Num(ty), None)));
        }
        let value = if let Expr::Const(value) = e { value.clone() } else { self.present(e).ok_or(Reject)? };
        self.part(e)?;
        Ok(Some((Elem::Any, Some(value))))
    }

    fn steps(&mut self, body: &[Stmt], to: Use) -> Res<Option<Ty>> {
        match Step::of(body)? {
            Step::Let(name, value, rest) => {
                let Var::Local(slot) = name.var.get() else { return Err(Reject) };
                let Some((elem, value)) = self.argument(value)? else { return Ok(None) };
                let (Some((items, _)), Some(known)) = (self.levels.last_mut(), self.samples.last_mut()) else {
                    return Err(Reject);
                };
                items.push((slot, elem));
                known.values.extend(value.map(|value| (slot, value)));
                self.steps(rest, to)
            }
            Step::If(cond, then, orelse) if to != Use::Object => {
                self.cond(cond)?;
                let bound = self.levels.last().map_or(0, |(items, _)| items.len());
                let held = self.samples.last().map_or(0, |known| known.values.len());
                let mut branch = |body| {
                    let made = self.steps(body, to);
                    if let (Some((items, _)), Some(known)) = (self.levels.last_mut(), self.samples.last_mut()) {
                        items.truncate(bound);
                        known.values.truncate(held);
                    }
                    made
                };
                join(branch(then)?, branch(orelse)?)
            }
            Step::Give(None) if to == Use::Nothing => Ok(None),
            Step::Give(Some(value)) => match to {
                Use::Nothing => self.part(value).map(|()| None),
                Use::Number => self.expr(value),
                Use::Object => self.creation(value).map(|()| None),
            },
            Step::Set(target, value) if to == Use::Nothing => self.set_attribute(target, value).map(|()| None),
            Step::Aug(target, op, value) if to == Use::Nothing => self.aug_attribute(target, op, value).map(|()| None),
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
            Expr::Sub(object, key) => {
                let key = if let Expr::Const(key) = &**key { Some(key.clone()) } else { self.present(key) };
                present_item(&self.present(object)?, key.as_ref())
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
