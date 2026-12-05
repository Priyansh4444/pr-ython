//! Native tier: hot loops and functions over `int`, `float` and `bool` compile to machine
//! code with Cranelift. Compiled code follows the interpreter's semantics exactly: overflow,
//! division by zero and anything else unusual goes through the interpreter's own operators,
//! and statements outside the numeric subset run in the interpreter as callouts.

mod analyze;
mod emit;

use super::ast::{BinOp, CmpOp, Expr, FuncDef, Module, Stmt};
use super::interp::{Ex, Flow, Frame, Interp, MAX_DEPTH, R};
use super::value::{ExcKind, Function, Value};
use analyze::{Guard, Key, Known, Reject, Res, Scope, Session, Ty, World, addr, index};
use cranelift_codegen::ir::{AbiParam, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::Module as _;
use std::collections::HashMap;
use std::rc::Rc;

/// Loop iterations interpreted before compiling the rest of the loop.
pub const HOT_LOOP: u32 = 200;
/// Iterations after which a `while` loop counts as long-running.
pub const LONG_LOOP: u32 = 2000;
/// Calls interpreted before compiling a function.
const HOT_CALLS: u32 = 50;

pub const OPS: [BinOp; 13] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::FloorDiv,
    BinOp::Mod,
    BinOp::Pow,
    BinOp::LShift,
    BinOp::RShift,
    BinOp::BitAnd,
    BinOp::BitOr,
    BinOp::BitXor,
    BinOp::MatMul,
];
pub const CMPS: [CmpOp; 6] = [CmpOp::Eq, CmpOp::Ne, CmpOp::Lt, CmpOp::Le, CmpOp::Gt, CmpOp::Ge];

type Binop = extern "C" fn(*mut Ctx, i64, i64, i64, i64, i64, i64) -> i64;
type Compare = extern "C" fn(*mut Ctx, i64, i64, i64, i64, i64) -> i64;
type Call1 = extern "C" fn(*mut Ctx, i64, i64, i64, i64) -> i64;
type Callout = extern "C" fn(*mut Ctx, i64, i64, *mut i64) -> i64;
type Fail = extern "C" fn(*mut Ctx, i64) -> i64;
type Unwind = extern "C" fn(*mut Ctx, i64, i64) -> i64;
type Entry = unsafe extern "C" fn(*mut Ctx, *mut i64) -> i64;

/// State shared between native code and its helpers.
#[repr(C)]
pub struct Ctx {
    err: i64,
    depth: i64,
    limit: i64,
    ret_tag: i64,
    ret_bits: i64,
    binop: Binop,
    compare: Compare,
    call1: Call1,
    callout: Callout,
    fail: Fail,
    unwind: Unwind,
    interp: *mut Interp,
    frame: *mut Frame,
    region: *const Region,
    error: Option<Ex>,
    /// Native function frames unwound by an error, innermost first.
    frames: Vec<(Rc<str>, u32)>,
}

/// Field offsets in [`Ctx`] used by generated code.
pub mod field {
    pub const ERR: i32 = 0;
    pub const DEPTH: i32 = 8;
    pub const LIMIT: i32 = 16;
    pub const RET_TAG: i32 = 24;
    pub const RET_BITS: i32 = 32;
    pub const BINOP: i32 = 40;
    pub const COMPARE: i32 = 48;
    pub const CALL1: i32 = 56;
    pub const CALLOUT: i32 = 64;
    pub const FAIL: i32 = 72;
    pub const UNWIND: i32 = 80;
}

const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(Ctx, depth) == 8 && offset_of!(Ctx, limit) == 16 && offset_of!(Ctx, ret_tag) == 24);
    assert!(offset_of!(Ctx, ret_bits) == 32 && offset_of!(Ctx, binop) == 40 && offset_of!(Ctx, compare) == 48);
    assert!(offset_of!(Ctx, call1) == 56 && offset_of!(Ctx, callout) == 64 && offset_of!(Ctx, fail) == 72);
    assert!(offset_of!(Ctx, unwind) == 80);
};

impl Ctx {
    fn new(interp: &mut Interp, frame: *mut Frame, region: *const Region) -> Self {
        let limit = MAX_DEPTH.saturating_sub(interp.stack.len());
        Self {
            err: 0,
            depth: 0,
            limit: i64::try_from(limit).unwrap_or(0),
            ret_tag: 0,
            ret_bits: 0,
            binop: h_binop,
            compare: h_compare,
            call1: h_call1,
            callout: h_callout,
            fail: h_fail,
            unwind: h_unwind,
            interp: std::ptr::from_mut(interp),
            frame,
            region,
            error: None,
            frames: Vec::new(),
        }
    }

    fn set_error(&mut self, error: Ex) -> i64 {
        self.err = 1;
        self.error = Some(error);
        0
    }

    fn finish(&mut self, result: R<Value>, ty: i64) -> i64 {
        match result {
            Ok(value) if Ty::of(&value) == untag(ty) => to_bits(&value).0,
            Ok(_) => self.set_error(Ex::Unsupported("native result type".into())),
            Err(error) => self.set_error(error),
        }
    }

    fn take_error(&mut self, interp: &Interp) -> Ex {
        let error = self.error.take().unwrap_or_else(|| Ex::Unsupported("native code failed".into()));
        if let Ex::Py(exc) = &error
            && !self.frames.is_empty()
            && exc.traceback.borrow().is_empty()
        {
            let mut traceback = interp.stack.clone();
            traceback.extend(self.frames.drain(..).rev());
            *exc.traceback.borrow_mut() = traceback;
        }
        error
    }
}

pub const fn tag(ty: Ty) -> i64 {
    match ty {
        Ty::Int => 0,
        Ty::Float => 1,
        Ty::Bool => 2,
    }
}

const fn untag(tag: i64) -> Option<Ty> {
    match tag {
        0 => Some(Ty::Int),
        1 => Some(Ty::Float),
        2 => Some(Ty::Bool),
        _ => None,
    }
}

/// The address of `value`, usable later to recover a reference from generated code.
pub fn expose<T>(value: &T) -> usize {
    std::ptr::from_ref(value).expose_provenance()
}

fn to_bits(value: &Value) -> (i64, i64) {
    match value {
        Value::Int(i) => (*i, 1),
        Value::Bool(b) => (i64::from(*b), 1),
        Value::Float(x) => (x.to_bits().cast_signed(), 1),
        _ => (0, 0),
    }
}

const fn from_bits(bits: i64, ty: Option<Ty>) -> Value {
    match ty {
        Some(Ty::Int) => Value::Int(bits),
        Some(Ty::Bool) => Value::Bool(bits != 0),
        Some(Ty::Float) => Value::Float(f64::from_bits(bits.cast_unsigned())),
        None => Value::None,
    }
}

fn read(globals: &[Value], frame: &Frame, key: Key) -> Value {
    let slot = index(key.1);
    let value = if key.0 { globals.get(slot) } else { frame.slots.get(slot) };
    value.cloned().unwrap_or(Value::Undef)
}

fn write(interp: &mut Interp, frame: &mut Frame, key: Key, value: Value) {
    let slot = index(key.1);
    let target = if key.0 { interp.globals.get_mut(slot) } else { frame.slots.get_mut(slot) };
    if let Some(target) = target {
        *target = value;
    }
}

/// A compiled loop, specialized for the types its variables had on entry.
pub struct Region {
    vars: Vec<(Key, Ty)>,
    /// The step of a `for` root, compiled in as a constant.
    step: Option<i64>,
    entry: Vec<Option<Ty>>,
    module_level: bool,
    guards: Vec<Guard>,
    code: Entry,
}

impl Region {
    fn matches(&self, globals: &[Value], frame: &Frame, step: Option<i64>) -> bool {
        self.step == step
            && self.vars.iter().zip(&self.entry).all(|((key, _), entry)| {
                let value = read(globals, frame, *key);
                if matches!(value, Value::Undef) {
                    entry.is_none()
                } else {
                    Ty::of(&value) == *entry && entry.is_some()
                }
            })
            && self.guards.iter().all(|g| g.holds(globals))
    }
}

struct FnEntry {
    code: Entry,
    ret: Ty,
    guards: Vec<Guard>,
}

enum Root<'a> {
    Loop { stmt: &'a Stmt, scope: &'a Scope, order: Vec<Key>, step: Option<i64> },
    Func,
}

pub struct Jit {
    module: Option<JITModule>,
    known: analyze::KnownMap,
    entries: HashMap<(usize, Vec<Ty>), Option<Rc<FnEntry>>>,
    /// Compiled versions of each loop, and how many compilations were attempted.
    loops: HashMap<usize, (Vec<Rc<Region>>, u32)>,
    calls: HashMap<usize, u32>,
    /// Hot executions of short loops, which compile once they recur.
    visits: HashMap<usize, u32>,
    consts: Rc<[bool]>,
    keep: Vec<Rc<Value>>,
    defs: Vec<Rc<FuncDef>>,
    builder: FunctionBuilderContext,
}

impl Jit {
    pub fn new(module: &Module, globals: usize) -> Self {
        Self {
            module: None,
            known: HashMap::new(),
            entries: HashMap::new(),
            loops: HashMap::new(),
            calls: HashMap::new(),
            visits: HashMap::new(),
            consts: analyze::constant_globals(module, globals).into(),
            keep: Vec::new(),
            defs: Vec::new(),
            builder: FunctionBuilderContext::new(),
        }
    }

    fn jit_module(&mut self) -> Res<&mut JITModule> {
        if self.module.is_none() {
            let mut flags = settings::builder();
            for (name, value) in [
                ("opt_level", "speed"),
                ("use_colocated_libcalls", "false"),
                ("is_pic", "false"),
                ("enable_verifier", "false"),
            ] {
                flags.set(name, value).map_err(|_| Reject)?;
            }
            let isa = cranelift_native::builder().map_err(|_| Reject)?;
            let isa = isa.finish(settings::Flags::new(flags)).map_err(|_| Reject)?;
            self.module = Some(JITModule::new(JITBuilder::with_isa(isa, cranelift_module::default_libcall_names())));
        }
        self.module.as_mut().ok_or(Reject)
    }

    /// Compiles every new function in `session`, plus the root entry.
    fn compile(&mut self, world: &World, session: &Session, root: &Root) -> Res<Entry> {
        self.jit_module()?;
        let Self { module, keep, builder, known, defs, .. } = self;
        let module = module.as_mut().ok_or(Reject)?;
        let base = module.make_signature();
        let mut ids = Vec::with_capacity(session.plans.len());
        for plan in &session.plans {
            let id = if let Some(id) = plan.existing {
                id
            } else {
                let mut sig = base.clone();
                sig.params.push(AbiParam::new(types::I64));
                sig.params.extend(plan.sig.iter().map(|t| AbiParam::new(emit::clif(*t))));
                sig.returns.push(AbiParam::new(emit::clif(plan.scope.ret.ok_or(Reject)?)));
                module.declare_anonymous_function(&sig).map_err(|_| Reject)?
            };
            ids.push(id);
        }
        let mut bodies = Vec::new();
        for (plan, id) in session.plans.iter().zip(&ids) {
            if plan.existing.is_some() {
                continue;
            }
            let mut ctx = module.make_context();
            ctx.func.signature = module.declarations().get_function_decl(*id).signature.clone();
            let funcs = ids.iter().map(|id| module.declare_func_in_func(*id, &mut ctx.func)).collect();
            let shared =
                emit::Shared { world, session, funcs, keep, base: base.clone(), target: module.target_config() };
            emit::function(FunctionBuilder::new(&mut ctx.func, builder), shared, plan)?;
            bodies.push((*id, ctx));
        }
        let mut ctx = module.make_context();
        let mut sig = base.clone();
        sig.params.extend([AbiParam::new(types::I64), AbiParam::new(types::I64)]);
        sig.returns.push(AbiParam::new(types::I64));
        ctx.func.signature = sig.clone();
        let funcs: Vec<_> = ids.iter().map(|id| module.declare_func_in_func(*id, &mut ctx.func)).collect();
        let b = FunctionBuilder::new(&mut ctx.func, builder);
        match root {
            Root::Loop { stmt, scope, order, step } => {
                let shared = emit::Shared { world, session, funcs, keep, base, target: module.target_config() };
                emit::loop_region(b, shared, scope, (order.clone(), *step), stmt)?;
            }
            Root::Func => {
                let plan = session.plans.first().ok_or(Reject)?;
                let callee = *funcs.first().ok_or(Reject)?;
                emit::trampoline(b, module.target_config(), callee, &plan.sig, plan.scope.ret.ok_or(Reject)?)?;
            }
        }
        let root_id = module.declare_anonymous_function(&sig).map_err(|_| Reject)?;
        bodies.push((root_id, ctx));
        for (id, mut ctx) in bodies {
            module.define_function(id, &mut ctx).map_err(|_| Reject)?;
        }
        module.finalize_definitions().map_err(|_| Reject)?;
        let guards: Vec<Guard> = session.guards.iter().cloned().collect();
        for (plan, id) in session.plans.iter().zip(&ids) {
            if plan.existing.is_none()
                && let Some(ret) = plan.scope.ret
            {
                defs.push(plan.def.clone());
                known.insert((addr(&*plan.def), plan.sig.clone()), Known { id: *id, ret, guards: guards.clone() });
            }
        }
        let code = module.get_finalized_function(root_id);
        // SAFETY: the root was compiled with exactly the `Entry` signature.
        Ok(unsafe { std::mem::transmute::<*const u8, Entry>(code) })
    }

    fn compile_loop(
        &mut self,
        interp: &Interp,
        (stmt, frame): (&Stmt, &Frame),
        module_level: bool,
        step: Option<i64>,
    ) -> Res<Rc<Region>> {
        let consts = self.consts.clone();
        let world = World { interp, consts: &consts, slots: &frame.slots };
        let mut session = Session::default();
        let mut scope = Scope { module_level, is_loop: true, ..Scope::default() };
        session.solve(&world, Some((stmt, &mut scope)), &self.known)?;
        let mut order: Vec<Key> = scope.types.keys().copied().collect();
        order.sort_unstable();
        let vars = order.iter().map(|k| scope.types.get(k).map(|t| (*k, *t)).ok_or(Reject)).collect::<Res<Vec<_>>>()?;
        let entry = order.iter().map(|k| scope.entry.get(k).copied().flatten()).collect();
        let guards = session.guards.iter().cloned().collect();
        let code = self.compile(&world, &session, &Root::Loop { stmt, scope: &scope, order, step })?;
        Ok(Rc::new(Region { vars, step, entry, module_level, guards, code }))
    }

    fn compile_function(&mut self, interp: &Interp, func: &Function, sig: Vec<Ty>) -> Res<Rc<FnEntry>> {
        if !analyze::eligible(func) {
            return Err(Reject);
        }
        let consts = self.consts.clone();
        let world = World { interp, consts: &consts, slots: &[] };
        let mut session = Session::default();
        session.plan(&func.def, sig, &self.known);
        session.solve(&world, None, &self.known)?;
        let ret = session.plans.first().and_then(|p| p.scope.ret).ok_or(Reject)?;
        let guards = session.guards.iter().cloned().collect();
        let code = self.compile(&world, &session, &Root::Func)?;
        Ok(Rc::new(FnEntry { code, ret, guards }))
    }
}

/// Runs the rest of a hot loop natively. `None` means the interpreter should continue.
/// `long` says the loop will keep running for a while, so compiling it pays off.
pub fn run_loop(
    interp: &mut Interp,
    stmt: &Stmt,
    frame: &mut Frame,
    range: Option<(i64, i64, i64)>,
    long: bool,
) -> Option<R<Flow>> {
    let key = addr(stmt);
    let module_level = interp.stack.len() == 1 && frame.slots.is_empty();
    let long = long
        || range.is_some_and(|(cur, end, step)| {
            (i128::from(end).saturating_sub(i128::from(cur))).checked_div(i128::from(step)).unwrap_or(0) >= 1000
        });
    let jit = interp.native.as_mut()?;
    let globals = &interp.globals;
    let step = range.map(|(_, _, step)| step);
    let (regions, attempts) = jit.loops.get(&key).map_or((&[][..], 0), |(r, n)| (r.as_slice(), *n));
    let region = match regions.iter().find(|region| region.matches(globals, frame, step)) {
        Some(region) => region.clone(),
        None if attempts >= 4 => return None,
        None if !long && {
            let visits = jit.visits.entry(key).or_insert(0);
            *visits = visits.saturating_add(1);
            *visits < 4
        } =>
        {
            return None;
        }
        None => {
            let mut jit = interp.native.take()?;
            let compiled = jit.compile_loop(interp, (stmt, frame), module_level, step).ok();
            let entry = jit.loops.entry(key).or_default();
            entry.1 = entry.1.saturating_add(1);
            entry.0.extend(compiled.clone());
            interp.native = Some(jit);
            compiled.filter(|region| region.matches(&interp.globals, frame, step))?
        }
    };
    let mut vars = Vec::with_capacity(region.vars.len().saturating_mul(2).saturating_add(3));
    for (key, _) in &region.vars {
        vars.extend(<[i64; 2]>::from(to_bits(&read(&interp.globals, frame, *key))));
    }
    if let Some(range) = range {
        vars.extend(<[i64; 3]>::from(range));
    }
    let mut ctx = Ctx::new(interp, std::ptr::from_mut(frame), Rc::as_ptr(&region));
    // SAFETY: `code` was compiled for this region's variable layout; `ctx` and `vars` outlive the call.
    let status = unsafe { (region.code)(&raw mut ctx, vars.as_mut_ptr()) };
    for (i, (key, ty)) in region.vars.iter().enumerate() {
        let bits = vars.get(i.saturating_mul(2)).copied().unwrap_or_default();
        if vars.get(i.saturating_mul(2).saturating_add(1)).is_some_and(|bound| *bound != 0) {
            write(interp, frame, *key, from_bits(bits, Some(*ty)));
        }
    }
    Some(match status {
        0 => Ok(Flow::Normal),
        2 => Ok(Flow::Return(from_bits(ctx.ret_bits, untag(ctx.ret_tag)))),
        _ => Err(ctx.take_error(interp)),
    })
}

/// Calls `func` natively once it is hot. `None` means the interpreter should run it.
pub fn call(interp: &mut Interp, func: &Function, args: &[Value]) -> Option<R<Value>> {
    let jit = interp.native.as_mut()?;
    let def = addr(&*func.def);
    let count = jit.calls.entry(def).or_insert(0);
    if *count < HOT_CALLS {
        *count = count.saturating_add(1);
        return None;
    }
    let sig: Vec<Ty> = args.iter().map(Ty::of).collect::<Option<_>>()?;
    let key = (def, sig);
    let entry = if let Some(entry) = jit.entries.get(&key) {
        entry.clone()?
    } else {
        let mut jit = interp.native.take()?;
        let entry = jit.compile_function(interp, func, key.1.clone()).ok();
        jit.entries.insert(key, entry.clone());
        interp.native = Some(jit);
        entry?
    };
    if !entry.guards.iter().all(|g| g.holds(&interp.globals)) {
        return None;
    }
    let mut bits: Vec<i64> = args.iter().map(|a| to_bits(a).0).collect();
    let mut ctx = Ctx::new(interp, std::ptr::null_mut(), std::ptr::null());
    // SAFETY: the trampoline reads exactly `args.len()` arguments of the compiled signature.
    let result = unsafe { (entry.code)(&raw mut ctx, bits.as_mut_ptr()) };
    Some(if ctx.err == 0 { Ok(from_bits(result, Some(entry.ret))) } else { Err(ctx.take_error(interp)) })
}

// ------------------------------------------------------------------ helpers called by native code

/// # Safety
/// `ctx` must be the live context native code was entered with.
unsafe fn parts<'a>(ctx: *mut Ctx) -> (&'a mut Ctx, &'a mut Interp) {
    // SAFETY: the caller guarantees `ctx` is live; the interpreter is exclusively lent to native code.
    unsafe {
        let ctx = &mut *ctx;
        let interp = &mut *ctx.interp;
        (ctx, interp)
    }
}

const fn value(ty: i64, bits: i64) -> Value {
    from_bits(bits, untag(ty))
}

extern "C" fn h_binop(ctx: *mut Ctx, op: i64, ta: i64, a: i64, tb: i64, b: i64, tr: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let result = usize::try_from(op).ok().and_then(|op| OPS.get(op)).map_or_else(
        || Err(Ex::Unsupported("native operator".into())),
        |op| interp.binop(*op, value(ta, a), value(tb, b)),
    );
    ctx.finish(result, tr)
}

extern "C" fn h_compare(ctx: *mut Ctx, op: i64, ta: i64, a: i64, tb: i64, b: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let result = usize::try_from(op).ok().and_then(|op| CMPS.get(op)).map_or_else(
        || Err(Ex::Unsupported("native comparison".into())),
        |op| interp.compare(*op, &value(ta, a), &value(tb, b)),
    );
    match result {
        Ok(b) => i64::from(b),
        Err(error) => ctx.set_error(error),
    }
}

extern "C" fn h_call1(ctx: *mut Ctx, callee: i64, ta: i64, a: i64, tr: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let Ok(callee) = usize::try_from(callee) else { return ctx.set_error(Ex::Unsupported("native callee".into())) };
    // SAFETY: `callee` was exposed from a value the JIT keeps alive.
    let callee = unsafe { &*std::ptr::with_exposed_provenance::<Value>(callee) };
    let result = interp.call(callee.clone(), vec![value(ta, a)], Vec::new());
    ctx.finish(result, tr)
}

/// Runs a statement (`kind` 0) or a test expression (`kind` 1) in the interpreter.
extern "C" fn h_callout(ctx: *mut Ctx, node: i64, kind: i64, vars: *mut i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let fail = |ctx: &mut Ctx, message: &str| ctx.set_error(Ex::Unsupported(message.into()));
    // SAFETY: loop regions always carry their frame and region.
    let (frame, region) = unsafe { (&mut *ctx.frame, &*ctx.region) };
    // SAFETY: `vars` holds a (value, bound) pair per region variable.
    let vars = unsafe { std::slice::from_raw_parts_mut(vars, region.vars.len().saturating_mul(2)) };
    let (pairs, _) = vars.as_chunks_mut::<2>();
    for ((key, ty), pair) in region.vars.iter().zip(pairs.iter()) {
        if let [bits, 1] = pair {
            write(interp, frame, *key, from_bits(*bits, Some(*ty)));
        }
    }
    let Ok(node) = usize::try_from(node) else { return fail(ctx, "native callout") };
    let result = if kind == 0 {
        // SAFETY: `node` was exposed from a statement of the program, which outlives native code.
        let stmt = unsafe { &*std::ptr::with_exposed_provenance::<Stmt>(node) };
        interp.stmt(stmt, frame).map(|_| 0)
    } else {
        // SAFETY: as above, for a test expression.
        let expr = unsafe { &*std::ptr::with_exposed_provenance::<Expr>(node) };
        interp.eval(expr, frame).and_then(|v| interp.truthy(&v)).map(i64::from)
    };
    let result = match result {
        Ok(r) => r,
        Err(error) => return ctx.set_error(error),
    };
    if interp.out.overflowed {
        return fail(ctx, "native output buffer limit exceeded");
    }
    if !region.guards.iter().all(|g| g.holds(&interp.globals)) {
        return fail(ctx, "native global binding changed");
    }
    if region.module_level {
        for ((key, ty), pair) in region.vars.iter().zip(pairs) {
            let value = read(&interp.globals, frame, *key);
            if matches!(value, Value::Undef) {
                *pair = [0, 0];
            } else if Ty::of(&value) == Some(*ty) {
                *pair = [to_bits(&value).0, 1];
            } else {
                return fail(ctx, "native variable changed type");
            }
        }
    }
    result
}

extern "C" fn h_fail(ctx: *mut Ctx, code: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    let error = match code {
        0 => Ex::Unsupported("native read of an unbound variable".into()),
        1 => Ex::Unsupported("recursion depth beyond the native limit".into()),
        _ => Interp::exc(ExcKind::ValueError, "range() arg 3 must not be zero"),
    };
    ctx.set_error(error)
}

extern "C" fn h_unwind(ctx: *mut Ctx, def: i64, line: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let line = u32::try_from(line).unwrap_or(0);
    match usize::try_from(def) {
        Ok(0) | Err(_) => {
            if let Some(top) = interp.stack.last_mut() {
                top.1 = line;
            }
        }
        Ok(def) => {
            // SAFETY: `def` was exposed from a function definition the JIT keeps alive.
            let def = unsafe { &*std::ptr::with_exposed_provenance::<FuncDef>(def) };
            ctx.frames.push((def.name.clone(), line));
        }
    }
    0
}
