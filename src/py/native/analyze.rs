//! Type inference for native regions. A region is a hot loop or a function called with
//! numeric arguments. Every name it uses natively must hold one of `int`, `float` or `bool`
//! for the whole region; statements that cannot run natively call back into the interpreter.

use super::super::ast::{
    Arg, BinOp, CmpOp, Comp, CompFor, CompKind, Expr, FuncDef, Module, Name, Stmt, StmtKind, UnaryOp, Var,
};
use super::super::interp::Interp;
use super::super::value::{Function, Value};
use cranelift_module::FuncId;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    Int,
    Float,
    Bool,
}

impl Ty {
    pub const fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Int(_) => Some(Self::Int),
            Value::Float(_) => Some(Self::Float),
            Value::Bool(_) => Some(Self::Bool),
            _ => None,
        }
    }

    pub const fn int_like(self) -> bool {
        matches!(self, Self::Int | Self::Bool)
    }
}

/// A variable: whether it is a module global, and its slot.
pub type Key = (bool, u32);

/// A sequence the region indexes natively. Its value stays in the interpreter's slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Seq {
    /// A list whose elements all had this type when the region was compiled.
    List(Ty),
    /// An ASCII string, indexed by byte.
    Str,
}

impl Seq {
    /// Whether `value` still fits: element types are checked again on every access.
    pub fn fits(self, value: &Value) -> bool {
        match (value, self) {
            (Value::List(items), Self::List(ty)) => list_fits(items, ty),
            (Value::Str(s), Self::Str) => s.is_ascii(),
            _ => false,
        }
    }

    fn of(value: &Value) -> Option<Self> {
        match value {
            Value::List(items) => {
                let items = items.try_borrow().ok()?;
                // A sample: every native access checks its element's type again.
                let ty = Ty::of(items.first()?)?;
                let tail = items.len().saturating_sub(SAMPLE).max(SAMPLE.min(items.len()));
                let sample = items.iter().take(SAMPLE).chain(items.get(tail..).unwrap_or_default());
                sample.into_iter().all(|v| Ty::of(v) == Some(ty)).then_some(Self::List(ty))
            }
            Value::Str(s) if s.is_ascii() => Some(Self::Str),
            _ => None,
        }
    }
}

/// Whether a list's first and last elements have type `ty` (or it is empty).
pub fn list_fits(items: &std::cell::RefCell<Vec<Value>>, ty: Ty) -> bool {
    items
        .try_borrow()
        .is_ok_and(|items| [items.first(), items.last()].into_iter().flatten().all(|v| Ty::of(v) == Some(ty)))
}

/// What a loop region's root iterates over, as far as its compiled code depends on it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    /// A `while` loop, or a range whose step is read at run time.
    Any,
    /// A range with this step, compiled in as a constant.
    Step(i64),
    /// A list whose elements have this type.
    Items(Ty),
    /// A tuple whose items all have this type.
    Fixed(Ty),
}

/// What a region runs.
#[derive(Clone, Copy)]
pub enum Body<'a> {
    Loop(&'a Stmt),
    /// A list comprehension, or with a builtin the reduction of a generator expression, over
    /// items of this type. It sees the variables it captures as its frame's slots.
    Comp(&'a Comp, Option<Builtin>, Ty),
}

/// Elements checked at each end of a list when its element type is first inferred.
const SAMPLE: usize = 32;

/// The variable a sequence name refers to: locals of the frame, or module globals.
pub const fn seq_key(var: Var) -> Option<Key> {
    match var {
        Var::Local(slot) => Some((false, slot)),
        Var::Global(slot) => Some((true, slot)),
        _ => None,
    }
}

#[derive(Debug)]
pub struct Reject;
pub type Res<T> = Result<T, Reject>;

/// A global binding that compiled code relies on.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Guard {
    Func(u32, usize),
    Undef(u32),
    Module(u32, &'static str),
}

impl Guard {
    pub fn holds(&self, globals: &[Value]) -> bool {
        let (slot, ok): (u32, fn(&Value, &Self) -> bool) = match self {
            Self::Func(slot, _) => {
                (*slot, |v, g| matches!((v, g), (Value::Func(f), Self::Func(_, a)) if addr(&*f.def) == *a))
            }
            Self::Undef(slot) => (*slot, |v, _| matches!(v, Value::Undef)),
            Self::Module(slot, _) => (*slot, |v, g| matches!((v, g), (Value::Module(m), Self::Module(_, n)) if m == n)),
        };
        globals.get(index(slot)).is_some_and(|value| ok(value, self))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Builtin {
    Abs,
    Min,
    Max,
    Int,
    Float,
    Range,
    Len,
    Sum,
    Any,
    All,
}

impl Builtin {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "abs" => Self::Abs,
            "min" => Self::Min,
            "max" => Self::Max,
            "int" => Self::Int,
            "float" => Self::Float,
            "range" => Self::Range,
            "len" => Self::Len,
            "sum" => Self::Sum,
            "any" => Self::Any,
            "all" => Self::All,
            _ => return None,
        })
    }

    /// The builtin called `name` if it reduces an iterable to one of its items or a number.
    pub fn reducer(name: &str) -> Option<Self> {
        Self::named(name).filter(|b| matches!(b, Self::Min | Self::Max | Self::Sum | Self::Any | Self::All))
    }
}

pub enum Callee {
    Func(Rc<FuncDef>),
    Builtin(Builtin),
    /// A `math` function of one numeric argument with a known result type.
    Math(Value, Ty, &'static str),
}

/// Interpreter state the compiler reads.
pub struct World<'a> {
    pub interp: &'a Interp,
    /// Globals bound exactly once, by a top-level statement.
    pub consts: &'a [bool],
    pub slots: &'a [Value],
}

impl World<'_> {
    pub fn global(&self, slot: u32) -> Option<&Value> {
        self.interp.globals.get(index(slot))
    }

    fn value(&self, key: Key) -> Option<&Value> {
        if key.0 { self.global(key.1) } else { self.slots.get(index(key.1)) }
    }

    /// Whether `f` is the builtin `len`.
    pub fn is_len(&self, f: &Expr) -> bool {
        matches!(self.callee(f), Ok((Callee::Builtin(Builtin::Len), _)))
    }

    /// A read-only global with a numeric value, embedded as a constant.
    /// A global tuple bound once whose items all have one numeric type: never empty.
    pub fn const_tuple(&self, name: &Name) -> Option<(&Rc<[Value]>, Ty)> {
        let Var::Global(slot) = name.var.get() else { return None };
        self.consts.get(index(slot)).filter(|c| **c)?;
        let Some(Value::Tuple(items)) = self.global(slot) else { return None };
        let ty = Ty::of(items.first()?)?;
        items.iter().all(|v| Ty::of(v) == Some(ty)).then_some((items, ty))
    }

    pub fn constant(&self, slot: u32) -> Option<&Value> {
        self.consts.get(index(slot)).filter(|c| **c)?;
        self.global(slot).filter(|v| Ty::of(v).is_some())
    }

    pub fn callee(&self, f: &Expr) -> Res<(Callee, Guard)> {
        match f {
            Expr::Name(name) => {
                let Var::Global(slot) = name.var.get() else { return Err(Reject) };
                match self.global(slot) {
                    Some(Value::Func(func)) if eligible(func) => {
                        Ok((Callee::Func(func.def.clone()), Guard::Func(slot, addr(&*func.def))))
                    }
                    Some(Value::Undef) => {
                        let builtin = Builtin::named(&name.id).ok_or(Reject)?;
                        Ok((Callee::Builtin(builtin), Guard::Undef(slot)))
                    }
                    _ => Err(Reject),
                }
            }
            Expr::Attr(module, attr) => {
                let Expr::Name(name) = &**module else { return Err(Reject) };
                let Var::Global(slot) = name.var.get() else { return Err(Reject) };
                if !matches!(self.global(slot), Some(Value::Module("math"))) {
                    return Err(Reject);
                }
                let (name, ret) = match &*attr.id {
                    "sqrt" => ("sqrt", Ty::Float),
                    "fabs" => ("fabs", Ty::Float),
                    "floor" => ("floor", Ty::Int),
                    "ceil" => ("ceil", Ty::Int),
                    "trunc" => ("trunc", Ty::Int),
                    "sin" | "cos" | "tan" | "atan" | "exp" | "log" | "log2" | "log10" => ("", Ty::Float),
                    "isqrt" => ("", Ty::Int),
                    _ => return Err(Reject),
                };
                let value = super::super::modules::module_attr(self.interp, "math", &attr.id).map_err(|_| Reject)?;
                Ok((Callee::Math(value, ret, name), Guard::Module(slot, "math")))
            }
            _ => Err(Reject),
        }
    }
}

pub fn eligible(func: &Function) -> bool {
    let def = &func.def;
    func.closure.is_empty()
        && func.owner.borrow().is_none()
        && def.vararg.is_none()
        && def.kwarg.is_none()
        && def.positional == def.params.len()
}

/// The parameters a positional call with `given` arguments leaves to their defaults. Only
/// numeric literals qualify: every function object made from `def` then has the same values,
/// so the guard on `def` covers them.
pub fn literal_defaults(def: &FuncDef, given: usize) -> Res<&[super::super::ast::Param]> {
    let rest = def.params.get(given..).ok_or(Reject)?;
    let literal = |e: &Expr| matches!(e, Expr::Const(Value::Int(_) | Value::Float(_) | Value::Bool(_)));
    let numeric = |p: &super::super::ast::Param| match &p.default {
        Some(Expr::Unary(UnaryOp::Neg, inner)) => literal(inner),
        Some(e) => literal(e),
        None => false,
    };
    if rest.iter().all(numeric) { Ok(rest) } else { Err(Reject) }
}

pub fn addr<T>(value: &T) -> usize {
    std::ptr::from_ref(value).addr()
}

pub fn index(slot: u32) -> usize {
    usize::try_from(slot).unwrap_or(usize::MAX)
}

pub fn bin_ty(op: BinOp, a: Ty, b: Ty, rhs: &Expr) -> Res<Ty> {
    use BinOp::{Add, BitAnd, BitOr, BitXor, Div, FloorDiv, MatMul, Mod, Mul, Pow, Sub};
    if a.int_like() && b.int_like() {
        return match op {
            BitAnd | BitOr | BitXor if a == Ty::Bool && b == Ty::Bool => Ok(Ty::Bool),
            Div => Ok(Ty::Float),
            Pow if matches!(rhs, Expr::Const(Value::Int(n)) if *n >= 0) => Ok(Ty::Int),
            Pow | MatMul => Err(Reject),
            _ => Ok(Ty::Int),
        };
    }
    match op {
        Add | Sub | Mul | Div | FloorDiv | Mod | Pow => Ok(Ty::Float),
        _ => Err(Reject),
    }
}

pub const fn unary_ty(op: UnaryOp, operand: Ty) -> Res<Ty> {
    match (op, operand) {
        (UnaryOp::Not, _) => Ok(Ty::Bool),
        (UnaryOp::Invert, Ty::Float) => Err(Reject),
        (_, Ty::Float) => Ok(Ty::Float),
        _ => Ok(Ty::Int),
    }
}

pub fn call_ty(callee: &Callee, args: &[Ty]) -> Res<Option<Ty>> {
    let one = || match args {
        [t] => Ok(*t),
        _ => Err(Reject),
    };
    Ok(Some(match callee {
        Callee::Builtin(Builtin::Abs) => {
            if one()?.int_like() {
                Ty::Int
            } else {
                Ty::Float
            }
        }
        Callee::Builtin(Builtin::Min | Builtin::Max) => match args {
            [first, rest @ ..] if !rest.is_empty() && *first != Ty::Bool && rest.iter().all(|t| t == first) => *first,
            _ => return Err(Reject),
        },
        Callee::Builtin(Builtin::Int) => one().map(|_| Ty::Int)?,
        Callee::Builtin(Builtin::Float) => one().map(|_| Ty::Float)?,
        Callee::Math(_, ret, _) => one().map(|_| *ret)?,
        Callee::Builtin(Builtin::Range | Builtin::Len | Builtin::Sum | Builtin::Any | Builtin::All)
        | Callee::Func(_) => return Err(Reject),
    }))
}

/// The only `for` of a comprehension that runs as a native loop, over a name. Returns the loop
/// variable's slot in the comprehension's own scope.
pub const fn single_for(comp: &Comp) -> Res<(u32, &CompFor)> {
    let [clause] = comp.fors.as_slice() else { return Err(Reject) };
    let Expr::Name(target) = &clause.target else { return Err(Reject) };
    let Var::Local(slot) = target.var.get() else { return Err(Reject) };
    if comp.value.is_none() { Ok((slot, clause)) } else { Err(Reject) }
}

/// A generator expression a reduction inside a region runs as a native loop: it is on one line,
/// which is the one its errors report.
pub fn reducible(comp: &Comp) -> Res<(u32, &CompFor)> {
    if comp.kind == CompKind::Gen && comp.lines.0 == comp.lines.1 { single_for(comp) } else { Err(Reject) }
}

/// The comprehensions native code is inside, outermost first: each one's loop variable's slot,
/// what is known of that variable, and the enclosing variables it captures.
pub type Levels<T> = Vec<(u32, T, Rc<[Var]>)>;

/// What a name means where the comprehensions `levels` nest.
pub enum Binding<T> {
    /// The loop variable of one of them.
    Item(T),
    /// A variable of the region. One that a comprehension captures is read directly: the
    /// comprehension runs to completion where it stands, and every other construct that
    /// captures stops native code.
    Outer(Var),
}

pub fn binding<T: Copy>(levels: &Levels<T>, mut var: Var) -> Res<Binding<T>> {
    for (slot, item, captures) in levels.iter().rev() {
        var = match var {
            Var::Local(local) if local == *slot => return Ok(Binding::Item(*item)),
            Var::Free(i) => *captures.get(index(i)).ok_or(Reject)?,
            Var::Global(_) => var,
            Var::Local(_) | Var::Unresolved => return Err(Reject),
        };
    }
    Ok(Binding::Outer(var))
}

/// How a comprehension that is a region of its own sees what it captures: as the region's slots.
pub fn own_captures(comp: &Comp) -> Rc<[Var]> {
    (0u32..).zip(comp.scope.captures.borrow().iter()).map(|(i, _)| Var::Local(i)).collect()
}

/// The result type of `which` over items of type `elt`. A float `sum` of nothing is the int
/// 0, so float sums need items that are certainly there.
pub fn reduce_ty(which: Builtin, elt: Ty, nonempty: bool) -> Res<Ty> {
    match which {
        Builtin::Sum if elt.int_like() => Ok(Ty::Int),
        Builtin::Sum if nonempty => Ok(Ty::Float),
        Builtin::Any | Builtin::All => Ok(Ty::Bool),
        Builtin::Min | Builtin::Max if elt != Ty::Bool => Ok(elt),
        _ => Err(Reject),
    }
}

pub const fn native_compare(op: CmpOp) -> bool {
    matches!(op, CmpOp::Eq | CmpOp::Ne | CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge)
}

/// The variables of one region, with their types.
#[derive(Default, Clone)]
pub struct Scope {
    pub types: HashMap<Key, Ty>,
    /// Loop regions: each variable's type on entry (`None` when unbound).
    pub entry: HashMap<Key, Option<Ty>>,
    pub module_level: bool,
    pub is_loop: bool,
    pub ret: Option<Ty>,
    /// Loop and `if` tests evaluated by the interpreter.
    pub tests: HashSet<usize>,
    /// Sequences indexed natively (loop regions only).
    pub seqs: HashMap<Key, Seq>,
    /// Statements that store into sequences or rebind them, run by the interpreter.
    pub callouts: HashSet<usize>,
    /// The element type of the list a `for` root iterates over.
    pub item: Option<Ty>,
    /// Nested `for` loops over a sequence, each holding its list in a slot of its own.
    pub loops: Vec<usize>,
    /// Generator expressions reduced natively: their item type, and whether they are never empty.
    pub reductions: HashMap<usize, (Ty, bool)>,
}

/// A function compiled for one argument signature.
pub struct Plan {
    pub def: Rc<FuncDef>,
    pub sig: Vec<Ty>,
    pub scope: Scope,
    /// Already compiled by an earlier session.
    pub existing: Option<FuncId>,
}

pub struct Known {
    pub id: FuncId,
    pub ret: Ty,
    pub guards: Vec<Guard>,
}

pub type KnownMap = HashMap<(usize, Vec<Ty>), Known>;

#[derive(Default)]
pub struct Session {
    pub plans: Vec<Plan>,
    pub index: HashMap<(usize, Vec<Ty>), usize>,
    pub guards: HashSet<Guard>,
}

impl Session {
    pub fn plan(&mut self, def: &Rc<FuncDef>, sig: Vec<Ty>, known: &KnownMap) -> usize {
        let key = (addr(&**def), sig);
        if let Some(&i) = self.index.get(&key) {
            return i;
        }
        let mut scope = Scope::default();
        let existing = known.get(&key).map(|k| {
            self.guards.extend(k.guards.iter().cloned());
            scope.ret = Some(k.ret);
            k.id
        });
        for (i, ty) in (0u32..).zip(&key.1) {
            scope.types.insert((false, i), *ty);
        }
        let i = self.plans.len();
        self.plans.push(Plan { def: def.clone(), sig: key.1.clone(), scope, existing });
        self.index.insert(key, i);
        i
    }

    fn truncate(&mut self, len: usize) {
        for plan in self.plans.drain(len..) {
            self.index.remove(&(addr(&*plan.def), plan.sig));
        }
    }

    /// Infers every plan (and the loop root, if any) to a fixed point, then verifies.
    pub fn solve(&mut self, w: &World, mut root: Option<(Body, &mut Scope)>, known: &KnownMap) -> Res<()> {
        for strict in [false, true] {
            for _ in 0..32 {
                let mut changed = false;
                if let Some((body, scope)) = root.as_mut() {
                    changed |= Typer::run(self, w, scope, known, strict, |t| t.root(*body))?;
                }
                let mut i = 0;
                while let Some(plan) = self.plans.get_mut(i) {
                    if plan.existing.is_none() {
                        let mut scope = plan.scope.clone();
                        let def = plan.def.clone();
                        let result = Typer::run(self, w, &mut scope, known, strict, |t| t.function(&def));
                        if let Some(plan) = self.plans.get_mut(i) {
                            plan.scope = scope;
                        }
                        changed |= result?;
                    }
                    i = i.saturating_add(1);
                }
                if !changed || strict {
                    break;
                }
            }
        }
        Ok(())
    }
}

struct Typer<'a, 'w> {
    session: &'a mut Session,
    w: &'a World<'w>,
    scope: &'a mut Scope,
    known: &'a KnownMap,
    strict: bool,
    changed: bool,
    levels: Levels<Ty>,
}

impl Typer<'_, '_> {
    /// Runs `pass` until the region's own types stop changing; reports whether anything changed.
    fn run(
        session: &mut Session,
        w: &World,
        scope: &mut Scope,
        known: &KnownMap,
        strict: bool,
        mut pass: impl FnMut(&mut Typer) -> Res<()>,
    ) -> Res<bool> {
        let mut t = Typer { session, w, scope, known, strict, changed: false, levels: Vec::new() };
        let mut any = false;
        loop {
            t.changed = false;
            pass(&mut t)?;
            any |= t.changed;
            if !t.changed || strict {
                return Ok(any);
            }
        }
    }

    fn root(&mut self, body: Body) -> Res<()> {
        let stmt = match body {
            Body::Loop(stmt) => stmt,
            Body::Comp(comp, which, item) => {
                let (slot, clause) = single_for(comp)?;
                let elt = self.items(comp, clause, (slot, item, own_captures(comp)))?;
                let Some(elt) = elt else { return Ok(()) };
                self.scope.reductions.insert(addr(comp), (elt, true));
                return which.map_or(Ok(()), |which| reduce_ty(which, elt, true).map(drop));
            }
        };
        match &stmt.kind {
            StmtKind::For(Expr::Name(n), _, body, orelse) => {
                self.store(n, Some(self.scope.item.unwrap_or(Ty::Int)))?;
                self.block(body)?;
                self.block(orelse)
            }
            StmtKind::While(cond, body, orelse) => {
                self.test(cond)?;
                self.block(body)?;
                self.block(orelse)
            }
            _ => Err(Reject),
        }
    }

    fn function(&mut self, def: &FuncDef) -> Res<()> {
        self.block(&def.body)?;
        if self.strict && (self.scope.ret.is_none() || !returns(&def.body)) {
            return Err(Reject);
        }
        Ok(())
    }

    fn block(&mut self, body: &[Stmt]) -> Res<()> {
        body.iter().try_for_each(|s| self.stmt(s))
    }

    fn stmt(&mut self, s: &Stmt) -> Res<()> {
        match &s.kind {
            StmtKind::Assign(targets, value) => self.assign(s, targets, value),
            StmtKind::AugAssign(Expr::Name(name), op, value) => {
                let ty = match (self.load(name)?, self.expr(value)?) {
                    (Some(a), Some(b)) => Some(bin_ty(*op, a, b, value)?),
                    _ => None,
                };
                self.store(name, ty)
            }
            StmtKind::AugAssign(Expr::Sub(seq, at), op, value) => self.tentative(s, |t| {
                let elem = t.list(seq)?;
                let ty = t.expr(value)?.map(|ty| bin_ty(*op, elem, ty, value)).transpose()?;
                t.element(seq, at, ty)
            }),
            StmtKind::AnnAssign(Expr::Name(name), Some(value), _) => {
                let ty = self.expr(value)?;
                self.store(name, ty)
            }
            StmtKind::If(cond, body, orelse) | StmtKind::While(cond, body, orelse) => {
                self.test(cond)?;
                self.block(body)?;
                self.block(orelse)
            }
            StmtKind::For(Expr::Name(name), Expr::Name(seq), body, orelse) => {
                let Seq::List(ty) = self.seq(seq)? else { return Err(Reject) };
                if !self.scope.loops.contains(&addr(s)) {
                    self.scope.loops.push(addr(s));
                }
                self.store(name, Some(ty))?;
                self.block(body)?;
                self.block(orelse)
            }
            StmtKind::For(Expr::Name(name), Expr::Call(f, args, _), body, orelse) => {
                if !matches!(self.w.callee(f)?, (Callee::Builtin(Builtin::Range), _))
                    || args.is_empty()
                    || args.len() > 3
                {
                    return Err(Reject);
                }
                self.guard(f)?;
                for arg in args {
                    let Arg::Pos(e) = arg else { return Err(Reject) };
                    if self.expr(e)?.is_some_and(|t| !t.int_like()) {
                        return Err(Reject);
                    }
                }
                self.store(name, Some(Ty::Int))?;
                self.block(body)?;
                self.block(orelse)
            }
            StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Pass
            | StmtKind::AnnAssign(_, None, _)
            | StmtKind::Expr(Expr::Const(_)) => Ok(()),
            StmtKind::Return(Some(value)) if !self.scope.module_level => self.returned(value),
            StmtKind::Expr(_) | StmtKind::AugAssign(..) => self.callout(s),
            _ => Err(Reject),
        }
    }

    /// The branches of a returned conditional count as returns of their own: in a recursive
    /// function one of them is what gives the other its type.
    fn returned(&mut self, value: &Expr) -> Res<()> {
        if let Expr::IfExp(cond, then, other) = value {
            self.expr(cond)?;
            self.returned(then)?;
            return self.returned(other);
        }
        let ty = self.expr(value)?;
        match (ty, self.scope.ret) {
            (Some(t), Some(r)) if t != r => Err(Reject),
            (Some(t), None) => {
                self.scope.ret = Some(t);
                self.changed = true;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn assign(&mut self, s: &Stmt, targets: &[Expr], value: &Expr) -> Res<()> {
        if let ([Expr::Tuple(names)], Expr::Tuple(values)) = (targets, value)
            && names.len() == values.len()
        {
            let tys = values.iter().map(|v| self.expr(v)).collect::<Res<Vec<_>>>()?;
            for (name, ty) in names.iter().zip(tys) {
                let Expr::Name(name) = name else { return Err(Reject) };
                self.store(name, ty)?;
            }
            return Ok(());
        }
        if self.rebinds_seqs(targets)? {
            if binds_expr(value) {
                return Err(Reject);
            }
            self.changed |= self.scope.callouts.insert(addr(s));
            return Ok(());
        }
        if targets.iter().any(|t| matches!(t, Expr::Sub(..))) {
            return self.tentative(s, |t| {
                let ty = t.expr(value)?;
                targets.iter().try_for_each(|target| match target {
                    Expr::Name(n) => t.store(n, ty),
                    Expr::Sub(seq, at) => t.element(seq, at, ty),
                    _ => Err(Reject),
                })
            });
        }
        if !targets.iter().all(|t| matches!(t, Expr::Name(_))) {
            return self.callout(s);
        }
        let ty = self.expr(value)?;
        targets.iter().try_for_each(|t| if let Expr::Name(n) = t { self.store(n, ty) } else { Err(Reject) })
    }

    fn callout(&self, s: &Stmt) -> Res<()> {
        if self.scope.is_loop && !binds(s) { Ok(()) } else { Err(Reject) }
    }

    /// Types a statement natively when possible, otherwise leaves it to the interpreter.
    fn tentative(&mut self, s: &Stmt, pass: impl FnOnce(&mut Self) -> Res<()>) -> Res<()> {
        let key = addr(s);
        if self.scope.callouts.contains(&key) {
            return Ok(());
        }
        let (plans, guards) = (self.session.plans.len(), self.session.guards.clone());
        match pass(self) {
            Ok(()) => Ok(()),
            Err(Reject) if self.scope.is_loop && !binds(s) => {
                self.session.truncate(plans);
                self.session.guards = guards;
                self.scope.callouts.insert(key);
                self.changed = true;
                Ok(())
            }
            Err(reject) => Err(reject),
        }
    }

    /// Whether an assignment only rebinds sequence variables (the interpreter runs it).
    /// Verification requires each of them to be indexed natively somewhere in the region.
    fn rebinds_seqs(&self, targets: &[Expr]) -> Res<bool> {
        let mut all = self.scope.is_loop;
        for target in targets {
            let key = match target {
                Expr::Name(n) => seq_key(n.var.get()),
                _ => None,
            };
            let seq = key.is_some_and(|key| {
                self.scope.seqs.contains_key(&key)
                    || (!self.scope.types.contains_key(&key) && self.w.value(key).and_then(Seq::of).is_some())
            });
            all &= seq;
            if seq && self.strict && !key.is_some_and(|key| self.scope.seqs.contains_key(&key)) {
                return Err(Reject);
            }
        }
        Ok(all)
    }

    /// The sequence `name` refers to, fixed by its value when the region is compiled.
    fn seq(&mut self, name: &Name) -> Res<Seq> {
        let Binding::Outer(var) = binding(&self.levels, name.var.get())? else { return Err(Reject) };
        let key = seq_key(var).ok_or(Reject)?;
        if let Some(seq) = self.scope.seqs.get(&key) {
            return Ok(*seq);
        }
        if !self.scope.is_loop || self.scope.types.contains_key(&key) || self.scope.entry.contains_key(&key) {
            return Err(Reject);
        }
        let seq = self.w.value(key).and_then(Seq::of).ok_or(Reject)?;
        self.scope.seqs.insert(key, seq);
        self.changed = true;
        Ok(seq)
    }

    /// The element type of a list subscripted by `target`.
    fn list(&mut self, target: &Expr) -> Res<Ty> {
        match target {
            Expr::Name(n) => match self.seq(n)? {
                Seq::List(ty) => Ok(ty),
                Seq::Str => Err(Reject),
            },
            _ => Err(Reject),
        }
    }

    /// `target[at] = <ty>`: the element type must stay the same.
    fn element(&mut self, target: &Expr, at: &Expr, ty: Option<Ty>) -> Res<()> {
        let elem = self.list(target)?;
        self.index(at)?;
        match ty {
            Some(ty) if ty != elem => Err(Reject),
            _ => self.known(ty).map(|_| ()),
        }
    }

    fn index(&mut self, at: &Expr) -> Res<()> {
        if self.expr(at)?.is_some_and(|t| !t.int_like()) { Err(Reject) } else { Ok(()) }
    }

    /// A comparison operand: `true` for a one-character string (an indexed ASCII string or
    /// a one-character constant), compared by code point.
    fn operand(&mut self, e: &Expr) -> Res<(bool, Option<Ty>)> {
        match e {
            Expr::Sub(target, at) if matches!(&**target, Expr::Name(n) if self.seq(n).is_ok_and(|s| s == Seq::Str)) => {
                self.index(at)?;
                Ok((true, Some(Ty::Int)))
            }
            Expr::Const(Value::Str(s)) if s.chars().count() == 1 => Ok((true, Some(Ty::Int))),
            _ => Ok((false, self.expr(e)?)),
        }
    }

    /// A loop or `if` test: native when possible, otherwise evaluated by the interpreter.
    fn test(&mut self, cond: &Expr) -> Res<()> {
        let key = addr(cond);
        if self.scope.tests.contains(&key) {
            return Ok(());
        }
        let (plans, guards) = (self.session.plans.len(), self.session.guards.clone());
        match self.expr(cond) {
            Ok(_) => Ok(()),
            Err(Reject) if self.scope.is_loop && !binds_expr(cond) => {
                self.session.truncate(plans);
                self.session.guards = guards;
                self.scope.tests.insert(key);
                self.changed = true;
                Ok(())
            }
            Err(reject) => Err(reject),
        }
    }

    fn guard(&mut self, f: &Expr) -> Res<Callee> {
        let (callee, guard) = self.w.callee(f)?;
        self.session.guards.insert(guard);
        Ok(callee)
    }

    const fn key(&self, name: &Name) -> Option<Key> {
        self.key_of(name.var.get())
    }

    const fn key_of(&self, var: Var) -> Option<Key> {
        match var {
            Var::Local(slot) => Some((false, slot)),
            Var::Global(slot) if self.scope.module_level => Some((true, slot)),
            _ => None,
        }
    }

    fn seed(&mut self, key: Key) -> Res<()> {
        if !self.scope.is_loop || self.scope.entry.contains_key(&key) {
            return Ok(());
        }
        let value = if key.0 { self.w.global(key.1) } else { self.w.slots.get(index(key.1)) };
        let ty = match value {
            Some(Value::Undef) => None,
            Some(v) => Some(Ty::of(v).ok_or(Reject)?),
            None => return Err(Reject),
        };
        self.scope.entry.insert(key, ty);
        if let Some(ty) = ty {
            self.scope.types.insert(key, ty);
        }
        Ok(())
    }

    fn load(&mut self, name: &Name) -> Res<Option<Ty>> {
        let var = match binding(&self.levels, name.var.get())? {
            Binding::Item(ty) => return Ok(Some(ty)),
            Binding::Outer(var) => var,
        };
        let Some(key) = self.key_of(var) else {
            let Var::Global(slot) = var else { return Err(Reject) };
            return self.w.constant(slot).and_then(Ty::of).map(Some).ok_or(Reject);
        };
        self.seed(key)?;
        let ty = self.scope.types.get(&key).copied();
        if ty.is_none() && self.strict { Err(Reject) } else { Ok(ty) }
    }

    fn store(&mut self, name: &Name, ty: Option<Ty>) -> Res<()> {
        let key = self.key(name).ok_or(Reject)?;
        self.seed(key)?;
        let Some(ty) = ty else {
            return if self.strict { Err(Reject) } else { Ok(()) };
        };
        match self.scope.types.get(&key) {
            Some(old) if *old == ty => Ok(()),
            Some(_) => Err(Reject),
            None => {
                self.scope.types.insert(key, ty);
                self.changed = true;
                Ok(())
            }
        }
    }

    const fn known(&self, ty: Option<Ty>) -> Res<Option<Ty>> {
        if ty.is_none() && self.strict { Err(Reject) } else { Ok(ty) }
    }

    fn expr(&mut self, expr: &Expr) -> Res<Option<Ty>> {
        let ty = match expr {
            Expr::Const(value) => Some(Ty::of(value).ok_or(Reject)?),
            Expr::Name(name) => self.load(name)?,
            Expr::Bin(op, lhs, rhs) => match (self.expr(lhs)?, self.expr(rhs)?) {
                (Some(left), Some(right)) => Some(bin_ty(*op, left, right, rhs)?),
                _ => None,
            },
            Expr::Unary(op, operand) => self.expr(operand)?.map(|ty| unary_ty(*op, ty)).transpose()?,
            Expr::And(lhs, rhs) | Expr::Or(lhs, rhs) => join(self.expr(lhs)?, self.expr(rhs)?)?,
            Expr::IfExp(cond, then, other) => {
                self.expr(cond)?;
                join(self.expr(then)?, self.expr(other)?)?
            }
            Expr::Compare(first, rest) => {
                let (mut chars, ty) = self.operand(first)?;
                let mut known = ty.is_some();
                for (op, operand) in rest {
                    if !native_compare(*op) {
                        return Err(Reject);
                    }
                    let (is_char, ty) = self.operand(operand)?;
                    if is_char != chars {
                        return Err(Reject);
                    }
                    chars = is_char;
                    known &= ty.is_some();
                }
                known.then_some(Ty::Bool)
            }
            Expr::Sub(target, at) => {
                let elem = match &**target {
                    Expr::Name(name) if let Some((_, ty)) = self.w.const_tuple(name) => ty,
                    _ => self.list(target)?,
                };
                self.index(at)?;
                Some(elem)
            }
            Expr::Call(callee, args, _) => self.call(callee, args)?,
            _ => return Err(Reject),
        };
        self.known(ty)
    }

    fn call(&mut self, f: &Expr, args: &[Arg]) -> Res<Option<Ty>> {
        if let [Arg::Pos(Expr::Comp(comp))] = args {
            return self.reduction(f, comp);
        }
        if let [Arg::Pos(Expr::Name(n))] = args
            && self.w.is_len(f)
        {
            self.seq(n)?;
            self.guard(f)?;
            return Ok(Some(Ty::Int));
        }
        let mut tys = Vec::with_capacity(args.len());
        for arg in args {
            let Arg::Pos(e) = arg else { return Err(Reject) };
            if let Some(t) = self.expr(e)? {
                tys.push(t);
            }
        }
        let callee = self.guard(f)?;
        if tys.len() != args.len() {
            return Ok(None);
        }
        match callee {
            Callee::Func(def) => {
                for param in literal_defaults(&def, tys.len())? {
                    let Some(default) = &param.default else { return Err(Reject) };
                    tys.push(self.expr(default)?.ok_or(Reject)?);
                }
                let i = self.session.plan(&def, tys, self.known);
                Ok(self.session.plans.get(i).and_then(|p| p.scope.ret))
            }
            other => call_ty(&other, &tys),
        }
    }
}

impl Typer<'_, '_> {
    /// `sum`, `any`, `all`, `min` or `max` of a generator expression, run as a native loop.
    fn reduction(&mut self, f: &Expr, comp: &Comp) -> Res<Option<Ty>> {
        let Callee::Builtin(which) = self.guard(f)? else { return Err(Reject) };
        let (slot, clause) = reducible(comp)?;
        let (item, nonempty) = self.source(&clause.iter)?;
        let captures = comp.scope.captures.borrow().as_slice().into();
        let Some(elt) = self.items(comp, clause, (slot, item, captures))? else { return Ok(None) };
        let nonempty = nonempty && clause.ifs.is_empty();
        self.scope.reductions.insert(addr(comp), (elt, nonempty));
        reduce_ty(which, elt, nonempty).map(Some)
    }

    /// The type of a comprehension's items, read with its loop variable and captures in `level`.
    fn items(&mut self, comp: &Comp, clause: &CompFor, level: (u32, Ty, Rc<[Var]>)) -> Res<Option<Ty>> {
        self.levels.push(level);
        let elt = clause.ifs.iter().try_for_each(|c| self.expr(c).map(drop)).and_then(|()| self.expr(&comp.elt));
        self.levels.pop();
        elt
    }

    /// What a reduced generator expression iterates over: its item type, and whether it is
    /// never empty. The iterable is evaluated in the enclosing scope.
    fn source(&mut self, iter: &Expr) -> Res<(Ty, bool)> {
        match iter {
            Expr::Name(name) => {
                if let Some((_, ty)) = self.w.const_tuple(name) {
                    return Ok((ty, true));
                }
                match self.seq(name)? {
                    Seq::List(ty) => Ok((ty, false)),
                    Seq::Str => Err(Reject),
                }
            }
            Expr::Call(f, args, _)
                if matches!(self.w.callee(f), Ok((Callee::Builtin(Builtin::Range), _)))
                    && (1..=3).contains(&args.len()) =>
            {
                self.guard(f)?;
                for arg in args {
                    let Arg::Pos(e) = arg else { return Err(Reject) };
                    if self.expr(e)?.is_some_and(|t| !t.int_like()) {
                        return Err(Reject);
                    }
                }
                Ok((Ty::Int, false))
            }
            _ => Err(Reject),
        }
    }
}

fn join(a: Option<Ty>, b: Option<Ty>) -> Res<Option<Ty>> {
    match (a, b) {
        (Some(x), Some(y)) if x != y => Err(Reject),
        (Some(x), Some(_)) => Ok(Some(x)),
        _ => Ok(None),
    }
}

/// Whether control can never fall off the end of `body`.
fn returns(body: &[Stmt]) -> bool {
    match body.last().map(|s| &s.kind) {
        Some(StmtKind::Return(_)) => true,
        Some(StmtKind::If(_, a, b)) => returns(a) && returns(b),
        _ => false,
    }
}

/// Whether a statement run by the interpreter could bind a name of the region.
fn binds(s: &Stmt) -> bool {
    let target_binds = |t: &Expr| {
        let mut found = false;
        target_names(t, &mut |_| found = true);
        found
    };
    match &s.kind {
        StmtKind::Expr(e) => binds_expr(e),
        StmtKind::Assign(targets, value) => {
            targets.iter().any(|t| target_binds(t) || binds_expr(t)) || binds_expr(value)
        }
        StmtKind::AugAssign(target, _, value) => target_binds(target) || binds_expr(target) || binds_expr(value),
        _ => true,
    }
}

pub fn binds_expr(e: &Expr) -> bool {
    let mut found = false;
    visit(e, &mut |e| found |= matches!(e, Expr::Walrus(..)));
    found
}

/// The expressions one run of `body` evaluates at most, or `None` if a loop, a call or another
/// construct in it can take any amount of time.
pub fn bounded_size(body: &[Stmt]) -> Option<u32> {
    let mut size = 0_u32;
    let mut bounded = true;
    let mut count = |e: &Expr| {
        visit(e, &mut |e| {
            size = size.saturating_add(1);
            bounded &= matches!(
                e,
                Expr::Const(_)
                    | Expr::Name(_)
                    | Expr::Sub(..)
                    | Expr::Bin(..)
                    | Expr::Unary(..)
                    | Expr::And(..)
                    | Expr::Or(..)
                    | Expr::Compare(..)
                    | Expr::IfExp(..)
                    | Expr::Tuple(_)
            );
        });
    };
    let mut rest: Vec<&Stmt> = body.iter().collect();
    while let Some(stmt) = rest.pop() {
        match &stmt.kind {
            StmtKind::Expr(e) | StmtKind::Return(Some(e)) => count(e),
            StmtKind::Assign(targets, value) => targets.iter().chain([value]).for_each(&mut count),
            StmtKind::AugAssign(target, _, value) => [target, value].into_iter().for_each(&mut count),
            StmtKind::If(cond, then, orelse) => {
                count(cond);
                rest.extend(then.iter().chain(orelse));
            }
            StmtKind::Break | StmtKind::Continue | StmtKind::Pass | StmtKind::Return(None) => {}
            _ => return None,
        }
    }
    bounded.then_some(size)
}

/// Calls `visitor` on `expr` and every subexpression evaluated in the same scope or a comprehension.
fn visit(expr: &Expr, visitor: &mut dyn FnMut(&Expr)) {
    visitor(expr);
    let mut go = |child: &Expr| visit(child, visitor);
    match expr {
        Expr::Const(_) | Expr::Name(_) | Expr::Lambda(_) => {}
        Expr::Attr(operand, _) | Expr::Unary(_, operand) | Expr::Starred(operand) | Expr::Walrus(_, operand) => {
            go(operand);
        }
        Expr::Sub(lhs, rhs) | Expr::Bin(_, lhs, rhs) | Expr::And(lhs, rhs) | Expr::Or(lhs, rhs) => {
            go(lhs);
            go(rhs);
        }
        Expr::Slice(start, end, step) => {
            for bound in [start, end, step].into_iter().flatten() {
                go(bound);
            }
        }
        Expr::Call(callee, args, _) => {
            go(callee);
            for arg in args {
                let (Arg::Pos(value) | Arg::Star(value) | Arg::Kw(_, value) | Arg::StarStar(value)) = arg;
                go(value);
            }
        }
        Expr::Compare(first, rest) => {
            go(first);
            for (_, operand) in rest {
                go(operand);
            }
        }
        Expr::IfExp(cond, then, other) => {
            go(cond);
            go(then);
            go(other);
        }
        Expr::Tuple(items) | Expr::List(items) | Expr::Set(items) => items.iter().for_each(go),
        Expr::Dict(items) => items.iter().for_each(|(k, v)| {
            if let Some(k) = k {
                go(k);
            }
            go(v);
        }),
        Expr::Comp(comp) => {
            go(&comp.elt);
            if let Some(v) = &comp.value {
                go(v);
            }
            for clause in &comp.fors {
                go(&clause.target);
                go(&clause.iter);
                clause.ifs.iter().for_each(&mut go);
            }
        }
        Expr::FStr(parts) => visit_parts(parts, &mut go),
    }
}

fn visit_parts(parts: &[super::super::ast::FPart], go: &mut dyn FnMut(&Expr)) {
    for part in parts {
        if let super::super::ast::FPart::Field { expr, spec, .. } = part {
            go(expr);
            if let Some(spec) = spec {
                visit_parts(spec, go);
            }
        }
    }
}

fn target_names<'e>(t: &'e Expr, f: &mut dyn FnMut(&'e Name)) {
    match t {
        Expr::Name(n) => f(n),
        Expr::Tuple(items) | Expr::List(items) => items.iter().for_each(|i| target_names(i, f)),
        Expr::Starred(inner) => target_names(inner, f),
        _ => {}
    }
}

/// Globals bound exactly once, by an unconditional top-level statement.
pub fn constant_globals(module: &Module, count: usize) -> Vec<bool> {
    let mut stores = vec![0u32; count];
    let mut top = vec![false; count];
    for stmt in &module.body {
        let mut mark = |name: &Name| {
            if let Var::Global(slot) = name.var.get()
                && let Some(t) = top.get_mut(index(slot))
            {
                *t = true;
            }
        };
        match &stmt.kind {
            StmtKind::Assign(targets, _) if targets.iter().all(|t| matches!(t, Expr::Name(_))) => {
                for target in targets {
                    target_names(target, &mut mark);
                }
            }
            StmtKind::AnnAssign(Expr::Name(n), Some(_), _) | StmtKind::Def(n, ..) => mark(n),
            StmtKind::Import(names) => names.iter().for_each(|(_, n, _)| mark(n)),
            StmtKind::ImportFrom(_, names) => names.iter().for_each(|(_, n)| mark(n)),
            _ => {}
        }
    }
    count_block(&module.body, &mut |name| {
        if let Var::Global(slot) = name.var.get()
            && let Some(n) = stores.get_mut(index(slot))
        {
            *n = n.saturating_add(1);
        }
    });
    stores.iter().zip(top).map(|(n, t)| *n == 1 && t).collect()
}

fn count_block(body: &[Stmt], f: &mut dyn FnMut(&Name)) {
    for stmt in body {
        count_stmt(stmt, f);
    }
}

fn count_expr(e: &Expr, f: &mut dyn FnMut(&Name)) {
    visit(e, &mut |e| match e {
        Expr::Walrus(n, _) => f(n),
        Expr::Lambda(def) => count_block(&def.body, f),
        _ => {}
    });
}

fn count_stmt(stmt: &Stmt, f: &mut dyn FnMut(&Name)) {
    let targets = |t: &Expr, f: &mut dyn FnMut(&Name)| {
        target_names(t, f);
        count_expr(t, f);
    };
    match &stmt.kind {
        StmtKind::Assign(ts, value) => {
            for target in ts {
                targets(target, f);
            }
            count_expr(value, f);
        }
        StmtKind::AugAssign(t, _, value) | StmtKind::AnnAssign(t, Some(value), _) => {
            targets(t, f);
            count_expr(value, f);
        }
        StmtKind::AnnAssign(t, None, _) => targets(t, f),
        StmtKind::If(c, a, b) | StmtKind::While(c, a, b) => {
            count_expr(c, f);
            count_block(a, f);
            count_block(b, f);
        }
        StmtKind::For(t, iter, a, b) => {
            targets(t, f);
            count_expr(iter, f);
            count_block(a, f);
            count_block(b, f);
        }
        StmtKind::Expr(e) | StmtKind::Return(Some(e)) | StmtKind::Raise(Some(e), None) => count_expr(e, f),
        StmtKind::Raise(a, b) => [a, b].into_iter().flatten().for_each(|e| count_expr(e, f)),
        StmtKind::Try { body, handlers, orelse, finally } => {
            count_block(body, f);
            for h in handlers {
                if let Some(n) = &h.name {
                    f(n);
                }
                if let Some(k) = &h.kind {
                    count_expr(k, f);
                }
                count_block(&h.body, f);
            }
            count_block(orelse, f);
            count_block(finally, f);
        }
        StmtKind::With(items, body) => {
            for (e, t) in items {
                count_expr(e, f);
                if let Some(t) = t {
                    targets(t, f);
                }
            }
            count_block(body, f);
        }
        StmtKind::Def(n, def, decorators) => {
            f(n);
            for decorator in decorators {
                count_expr(decorator, f);
            }
            def.params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| count_expr(d, f));
            count_block(&def.body, f);
        }
        StmtKind::Class(n, class) => {
            f(n);
            class.bases.iter().for_each(|b| count_expr(b, f));
            class.decorators.iter().for_each(|d| count_expr(d, f));
            count_block(&class.body, f);
        }
        StmtKind::Import(names) => names.iter().for_each(|(_, n, _)| f(n)),
        StmtKind::ImportFrom(_, names) => names.iter().for_each(|(_, n)| f(n)),
        StmtKind::Del(ts) => ts.iter().for_each(|t| targets(t, f)),
        StmtKind::Assert(a, b, _) => {
            count_expr(a, f);
            if let Some(b) = b {
                count_expr(b, f);
            }
        }
        StmtKind::Return(None)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Pass
        | StmtKind::Global(_)
        | StmtKind::Nonlocal(_) => {}
    }
}
