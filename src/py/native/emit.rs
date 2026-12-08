//! Cranelift code generation for analyzed regions.

use super::super::ast::{Arg, BinOp, CmpOp, Expr, Name, Stmt, StmtKind, UnaryOp, Var};
use super::super::value::Value;
use super::analyze::{
    Builtin, Callee, Key, Plan, Reject, Res, Scope, Seq, Session, Shape, Ty, World, addr, bin_ty, call_ty, index,
    seq_key, unary_ty,
};
use super::{CMPS, OPS, field, layout, tag, value_tag};
use cranelift_codegen::ir::Value as Cv;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{AbiParam, Block, FuncRef, InstBuilder, MemFlagsData, SigRef, Signature, Type, types};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::{FunctionBuilder, Variable};
use std::collections::HashMap;
use std::rc::Rc;

pub const fn clif(ty: Ty) -> Type {
    if matches!(ty, Ty::Float) { types::F64 } else { types::I64 }
}

struct Range {
    start: Cv,
    end: Cv,
    step: Cv,
    const_step: Option<i64>,
}

#[derive(Clone, Copy)]
struct V {
    v: Cv,
    ty: Ty,
}

struct Slot {
    var: Variable,
    ty: Ty,
    flag: Option<Variable>,
}

/// A sequence slot's cell, element data and length, reloaded after every callout.
#[derive(Clone, Copy)]
struct Cells {
    cell: Variable,
    data: Variable,
    len: Variable,
}

/// Helper signatures: (ctx, i64 * n) -> i64.
pub fn helper_sig(base: &Signature, args: usize) -> Signature {
    let mut sig = base.clone();
    sig.params.clear();
    sig.returns.clear();
    for _ in 0..=args {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

pub struct Shared<'a, 'w> {
    pub world: &'a World<'w>,
    pub session: &'a Session,
    pub funcs: Vec<FuncRef>,
    pub keep: &'a mut Vec<Rc<Value>>,
    pub base: Signature,
    pub target: TargetFrontendConfig,
}

enum Mode {
    Loop { exit: Block, status: Variable, vars: Cv, order: Vec<Key>, module_level: bool },
    Func { ret: Ty, params: usize },
}

pub struct Emitter<'a, 'w, 'f> {
    builder: FunctionBuilder<'f>,
    sh: Shared<'a, 'w>,
    scope: &'a Scope,
    ctx: Cv,
    slots: HashMap<Key, Slot>,
    /// Named sequences, in slot order.
    seqs: Vec<(Key, Seq)>,
    /// Every sequence slot: the named sequences, the root list, then nested list loops.
    cells: Vec<Cells>,
    loops: Vec<(Block, Block)>,
    err: Block,
    line_var: Variable,
    line: u32,
    sigs: HashMap<usize, SigRef>,
    mode: Mode,
}

/// The region entry for a loop: `fn(ctx, vars) -> status`, with variables in `order`
/// as (value, bound) pairs followed by the range state for a `for` root.
pub fn loop_region(
    mut builder: FunctionBuilder,
    sh: Shared,
    scope: &Scope,
    (order, shape): (Vec<Key>, Shape),
    stmt: &Stmt,
) -> Res<()> {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let params = builder.block_params(entry).to_vec();
    let (&ctx, &vars) = (params.first().ok_or(Reject)?, params.get(1).ok_or(Reject)?);
    let status = builder.declare_var(types::I64);
    let exit = builder.create_block();
    let mut emitter = Emitter::new(
        builder,
        sh,
        scope,
        ctx,
        Mode::Loop { exit, status, vars, order, module_level: scope.module_level },
    );
    emitter.reload(true);
    emitter.refresh_seqs()?;
    emitter.line = stmt.line;
    match &stmt.kind {
        StmtKind::For(Expr::Name(name), _, body, orelse) => {
            let at = |i: usize| i32::try_from(i.saturating_mul(8)).map_err(|_| Reject);
            let n = emitter.order_len().saturating_mul(2);
            let load = |emitter: &mut Emitter, i| -> Res<Cv> {
                Ok(emitter.builder.ins().load(types::I64, MemFlagsData::trusted(), vars, at(i)?))
            };
            let cur = load(&mut emitter, n)?;
            let end = load(&mut emitter, n.saturating_add(1))?;
            let known_step = match shape {
                Shape::Items(ty) => {
                    let slot = emitter.seqs.len();
                    return emitter.finish_loop(|e| e.list_loop(name, (slot, cur, ty), body, orelse));
                }
                Shape::Step(step) => Some(step),
                Shape::Any => None,
            };
            let step = match known_step {
                Some(step) => emitter.int(step),
                None => load(&mut emitter, n.saturating_add(2))?,
            };
            emitter.finish_loop(|e| {
                e.for_loop(name, &Range { start: cur, end, step, const_step: known_step }, body, orelse)
            })
        }
        StmtKind::While(cond, body, orelse) => emitter.finish_loop(|e| e.while_loop(cond, body, orelse)),
        _ => Err(Reject),
    }
}

impl Emitter<'_, '_, '_> {
    /// Emits a loop region's root with `root`, then its normal, error and exit paths.
    fn finish_loop(mut self, root: impl FnOnce(&mut Self) -> Res<()>) -> Res<()> {
        root(&mut self)?;
        let Mode::Loop { exit, status, .. } = self.mode else { return Err(Reject) };
        let zero = self.int(0);
        self.builder.def_var(status, zero);
        self.builder.ins().jump(exit, &[]);
        // Error exit: record the line, then leave with status 1.
        self.builder.switch_to_block(self.err);
        let line = self.builder.use_var(self.line_var);
        let none = self.int(0);
        self.helper(field::UNWIND, &[none, line])?;
        let one = self.int(1);
        self.builder.def_var(status, one);
        self.builder.ins().jump(exit, &[]);
        self.builder.switch_to_block(exit);
        self.spill();
        let code = self.builder.use_var(status);
        self.builder.ins().return_(&[code]);
        self.finish();
        Ok(())
    }

    /// `for name in list`, from item `start` on, with the list in sequence slot `slot`. The
    /// length is read on every iteration, like the list iterator does.
    fn list_loop(
        &mut self,
        name: &Name,
        (slot, start, ty): (usize, Cv, Ty),
        body: &[Stmt],
        orelse: &[Stmt],
    ) -> Res<()> {
        let cur = self.builder.declare_var(types::I64);
        self.builder.def_var(cur, start);
        let (header, inner, other, after) = (
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
        );
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(header);
        let i = self.builder.use_var(cur);
        let len = self.cell(slot, |c| c.len)?;
        let active = self.builder.ins().icmp(IntCC::SignedLessThan, i, len);
        self.builder.ins().brif(active, inner, &[], other, &[]);
        self.builder.switch_to_block(inner);
        let item = self.element(slot, i, ty)?;
        let next = self.builder.ins().iadd_imm_s(i, 1);
        self.builder.def_var(cur, next);
        self.store(name, item)?;
        self.loops.push((header, after));
        self.block(body)?;
        self.loops.pop();
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(other);
        self.block(orelse)?;
        self.builder.ins().jump(after, &[]);
        self.builder.switch_to_block(after);
        Ok(())
    }

    /// `for name in seq` nested in a region: the loop holds the list it started with.
    fn seq_loop(&mut self, s: &Stmt, name: &Name, seq: &Expr, body: &[Stmt], orelse: &[Stmt]) -> Res<()> {
        let (Seq::List(ty), index) = self.slot_of(seq)? else { return Err(Reject) };
        let position = self.scope.loops.iter().position(|a| *a == addr(s)).ok_or(Reject)?;
        let slot = self.seqs.len().saturating_add(usize::from(self.scope.item.is_some())).saturating_add(position);
        let slot_v = self.int(i64::try_from(slot).map_err(|_| Reject)?);
        let seq_v = self.int(i64::try_from(index).map_err(|_| Reject)?);
        self.helper(field::HOLD, &[slot_v, seq_v])?;
        self.check();
        self.refresh_seqs()?;
        self.present(slot)?;
        let start = self.int(0);
        self.list_loop(name, (slot, start, ty), body, orelse)
    }
}

/// A native function: `fn(ctx, args...) -> ret`.
pub fn function(mut builder: FunctionBuilder, sh: Shared, plan: &Plan) -> Res<()> {
    let ret = plan.scope.ret.ok_or(Reject)?;
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let params = builder.block_params(entry).to_vec();
    let (&ctx, args) = params.split_first().ok_or(Reject)?;
    let def = i64::try_from(super::expose(&*plan.def)).map_err(|_| Reject)?;
    let mut emitter = Emitter::new(builder, sh, &plan.scope, ctx, Mode::Func { ret, params: plan.sig.len() });
    for (i, (&arg, ty)) in (0u32..).zip(args.iter().zip(&plan.sig)) {
        let slot = emitter.slots.get(&(false, i)).ok_or(Reject)?;
        if slot.ty != *ty {
            return Err(Reject);
        }
        let (var, flag) = (slot.var, slot.flag);
        emitter.builder.def_var(var, arg);
        if let Some(flag) = flag {
            let one = emitter.builder.ins().iconst(types::I64, 1);
            emitter.builder.def_var(flag, one);
        }
    }
    emitter.line = plan.def.body.first().map_or(0, |s| s.line);
    // Depth check against the interpreter's recursion limit.
    let depth = emitter.builder.ins().load(types::I64, MemFlagsData::trusted(), ctx, field::DEPTH);
    let depth = emitter.builder.ins().iadd_imm_s(depth, 1);
    emitter.builder.ins().store(MemFlagsData::trusted(), depth, ctx, field::DEPTH);
    let limit = emitter.builder.ins().load(types::I64, MemFlagsData::trusted(), ctx, field::LIMIT);
    let deep = emitter.builder.ins().icmp(IntCC::SignedGreaterThan, depth, limit);
    emitter.fail_if(deep, 1)?;
    emitter.block(&plan.def.body)?;
    emitter.zero_return(ret);
    emitter.builder.switch_to_block(emitter.err);
    let line = emitter.builder.use_var(emitter.line_var);
    let def_v = emitter.builder.ins().iconst(types::I64, def);
    emitter.helper(field::UNWIND, &[def_v, line])?;
    emitter.zero_return(ret);
    emitter.finish();
    Ok(())
}

/// Calls the native function `callee` with arguments from an array: `fn(ctx, args) -> bits`.
pub fn trampoline(
    mut builder: FunctionBuilder,
    target: TargetFrontendConfig,
    callee: FuncRef,
    sig: &[Ty],
    ret: Ty,
) -> Res<()> {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let params = builder.block_params(entry).to_vec();
    let (&ctx, &args) = (params.first().ok_or(Reject)?, params.get(1).ok_or(Reject)?);
    let mut values = vec![ctx];
    for (i, ty) in sig.iter().enumerate() {
        let offset = i32::try_from(i.saturating_mul(8)).map_err(|_| Reject)?;
        values.push(builder.ins().load(clif(*ty), MemFlagsData::trusted(), args, offset));
    }
    let call = builder.ins().call(callee, &values);
    let result = builder.inst_results(call).first().copied().ok_or(Reject)?;
    let bits = if ret == Ty::Float { builder.ins().bitcast(types::I64, MemFlagsData::new(), result) } else { result };
    builder.ins().return_(&[bits]);
    builder.seal_all_blocks();
    builder.finalize(target);
    Ok(())
}

impl<'a, 'w, 'f> Emitter<'a, 'w, 'f> {
    fn new(mut builder: FunctionBuilder<'f>, sh: Shared<'a, 'w>, scope: &'a Scope, ctx: Cv, mode: Mode) -> Self {
        let mut slots = HashMap::new();
        let mut keys: Vec<_> = scope.types.iter().collect();
        keys.sort_unstable_by_key(|(k, _)| **k);
        for (key, ty) in keys {
            let var = builder.declare_var(clif(*ty));
            let bound = match &mode {
                Mode::Loop { .. } => scope.entry.get(key).copied().flatten().is_some(),
                Mode::Func { params, .. } => !key.0 && index(key.1) < *params,
            };
            let flag = (!bound).then(|| builder.declare_var(types::I64));
            slots.insert(*key, Slot { var, ty: *ty, flag });
        }
        let mut seqs: Vec<(Key, Seq)> = scope.seqs.iter().map(|(k, s)| (*k, *s)).collect();
        seqs.sort_unstable_by_key(|(k, _)| *k);
        let count = seqs.len().saturating_add(usize::from(scope.item.is_some())).saturating_add(scope.loops.len());
        let cells = (0..count)
            .map(|_| Cells {
                cell: builder.declare_var(types::I64),
                data: builder.declare_var(types::I64),
                len: builder.declare_var(types::I64),
            })
            .collect();
        let line_var = builder.declare_var(types::I64);
        let err = builder.create_block();
        Self {
            builder,
            sh,
            scope,
            ctx,
            slots,
            seqs,
            cells,
            loops: Vec::new(),
            err,
            line_var,
            line: 0,
            sigs: HashMap::new(),
            mode,
        }
    }

    fn finish(mut self) {
        self.builder.seal_all_blocks();
        self.builder.finalize(self.sh.target);
    }

    const fn order_len(&self) -> usize {
        match &self.mode {
            Mode::Loop { order, .. } => order.len(),
            Mode::Func { .. } => 0,
        }
    }

    fn zero_return(&mut self, ret: Ty) {
        let zero =
            if ret == Ty::Float { self.builder.ins().f64const(0.0) } else { self.builder.ins().iconst(types::I64, 0) };
        self.builder.ins().return_(&[zero]);
        let dead = self.builder.create_block();
        self.builder.switch_to_block(dead);
    }

    // ---------------------------------------------------------------- helpers

    fn helper(&mut self, offset: i32, args: &[Cv]) -> Res<Cv> {
        let key = args.len();
        let sig = if let Some(&sig) = self.sigs.get(&key) {
            sig
        } else {
            let sig = self.builder.import_signature(helper_sig(&self.sh.base, key));
            self.sigs.insert(key, sig);
            sig
        };
        let f = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, offset);
        let mut all = Vec::with_capacity(args.len().saturating_add(1));
        all.push(self.ctx);
        all.extend_from_slice(args);
        let call = self.builder.ins().call_indirect(sig, f, &all);
        self.builder.inst_results(call).first().copied().ok_or(Reject)
    }

    /// Branches to the error exit when a helper reported an error.
    fn check(&mut self) {
        let err = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, field::ERR);
        let line = self.builder.ins().iconst(types::I64, i64::from(self.line));
        self.builder.def_var(self.line_var, line);
        let ok = self.builder.create_block();
        self.builder.ins().brif(err, self.err, &[], ok, &[]);
        self.builder.switch_to_block(ok);
    }

    fn fail_if(&mut self, cond: Cv, code: i64) -> Res<()> {
        let bad = self.builder.create_block();
        let ok = self.builder.create_block();
        self.builder.ins().brif(cond, bad, &[], ok, &[]);
        self.builder.switch_to_block(bad);
        let code = self.builder.ins().iconst(types::I64, code);
        self.helper(field::FAIL, &[code])?;
        let line = self.builder.ins().iconst(types::I64, i64::from(self.line));
        self.builder.def_var(self.line_var, line);
        self.builder.ins().jump(self.err, &[]);
        self.builder.switch_to_block(ok);
        Ok(())
    }

    fn bits(&mut self, v: V) -> Cv {
        if v.ty == Ty::Float { self.builder.ins().bitcast(types::I64, MemFlagsData::new(), v.v) } else { v.v }
    }

    fn decode(&mut self, bits: Cv, ty: Ty) -> V {
        let v = if ty == Ty::Float { self.builder.ins().bitcast(types::F64, MemFlagsData::new(), bits) } else { bits };
        V { v, ty }
    }

    fn int(&mut self, value: i64) -> Cv {
        self.builder.ins().iconst(types::I64, value)
    }

    fn jump_dead(&mut self, target: Block) {
        self.builder.ins().jump(target, &[]);
        let dead = self.builder.create_block();
        self.builder.switch_to_block(dead);
    }

    // ---------------------------------------------------------------- variables

    fn offset(i: usize) -> Res<i32> {
        i32::try_from(i.saturating_mul(8)).map_err(|_| Reject)
    }

    /// Writes every region variable to the shared array (loop regions only).
    fn spill(&mut self) {
        let Mode::Loop { vars, order, .. } = &self.mode else { return };
        let (vars, order) = (*vars, order.clone());
        for (i, key) in order.iter().enumerate() {
            let Some(slot) = self.slots.get(key) else { continue };
            let (var, flag) = (slot.var, slot.flag);
            let value = self.builder.use_var(var);
            let bound = match flag {
                Some(f) => self.builder.use_var(f),
                None => self.builder.ins().iconst(types::I64, 1),
            };
            let (Ok(a), Ok(b)) =
                (Self::offset(i.saturating_mul(2)), Self::offset(i.saturating_mul(2).saturating_add(1)))
            else {
                continue;
            };
            self.builder.ins().store(MemFlagsData::trusted(), value, vars, a);
            self.builder.ins().store(MemFlagsData::trusted(), bound, vars, b);
        }
    }

    /// Reads region variables back from the shared array (entry, and after callouts at module level).
    fn reload(&mut self, entry: bool) {
        let Mode::Loop { vars, order, module_level, .. } = &self.mode else { return };
        if !entry && !*module_level {
            return;
        }
        let (vars, order) = (*vars, order.clone());
        for (i, key) in order.iter().enumerate() {
            let Some(slot) = self.slots.get(key) else { continue };
            let (var, flag, ty) = (slot.var, slot.flag, slot.ty);
            let (Ok(a), Ok(b)) =
                (Self::offset(i.saturating_mul(2)), Self::offset(i.saturating_mul(2).saturating_add(1)))
            else {
                continue;
            };
            let value = self.builder.ins().load(clif(ty), MemFlagsData::trusted(), vars, a);
            self.builder.def_var(var, value);
            if let Some(flag) = flag {
                let bound = self.builder.ins().load(types::I64, MemFlagsData::trusted(), vars, b);
                self.builder.def_var(flag, bound);
            }
        }
    }

    /// Reloads every sequence slot's cell, data and length (loop regions only).
    fn refresh_seqs(&mut self) -> Res<()> {
        let Mode::Loop { vars, .. } = self.mode else { return Ok(()) };
        if self.cells.is_empty() {
            return Ok(());
        }
        self.helper(field::SEQS, &[vars])?;
        let base = self.order_len().saturating_mul(2).saturating_add(3);
        for (i, cells) in self.cells.clone().into_iter().enumerate() {
            let at = base.saturating_add(i.saturating_mul(3));
            for (word, var) in [cells.cell, cells.data, cells.len].into_iter().enumerate() {
                let offset = Self::offset(at.saturating_add(word))?;
                let value = self.builder.ins().load(types::I64, MemFlagsData::trusted(), vars, offset);
                self.builder.def_var(var, value);
            }
        }
        Ok(())
    }

    fn cell(&mut self, slot: usize, which: fn(&Cells) -> Variable) -> Res<Cv> {
        let var = self.cells.get(slot).map(which).ok_or(Reject)?;
        Ok(self.builder.use_var(var))
    }

    /// The named sequence `target` refers to, and its slot.
    fn slot_of(&self, target: &Expr) -> Res<(Seq, usize)> {
        let Expr::Name(name) = target else { return Err(Reject) };
        let key = seq_key(name).ok_or(Reject)?;
        let slot = self.seqs.iter().position(|(k, _)| *k == key).ok_or(Reject)?;
        Ok((self.seqs.get(slot).ok_or(Reject)?.1, slot))
    }

    fn list(&self, target: &Expr) -> Res<(Ty, usize)> {
        match self.slot_of(target)? {
            (Seq::List(ty), slot) => Ok((ty, slot)),
            (Seq::Str, _) => Err(Reject),
        }
    }

    /// Fails as "sequence changed" when a slot holds no fitting sequence (cell 0).
    fn present(&mut self, slot: usize) -> Res<()> {
        let cell = self.cell(slot, |c| c.cell)?;
        let gone = self.builder.ins().icmp_imm_s(IntCC::Equal, cell, 0);
        self.fail_if(gone, 4)
    }

    fn index(&mut self, at: &Expr) -> Res<Cv> {
        let i = self.expr(at)?;
        if i.ty.int_like() { Ok(i.v) } else { Err(Reject) }
    }

    /// The address of element `i` of the list in `slot` when it is in range and holds a `ty`;
    /// otherwise branches to `helper_path`.
    fn element_at(&mut self, slot: usize, i: Cv, ty: Ty, helper_path: Block) -> Res<Cv> {
        let (data, len) = (self.cell(slot, |c| c.data)?, self.cell(slot, |c| c.len)?);
        let wrapped = self.builder.ins().iadd(i, len);
        let negative = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, i, 0);
        let k = self.builder.ins().select(negative, wrapped, i);
        let inside = self.builder.ins().icmp(IntCC::UnsignedLessThan, k, len);
        let (typed, fast) = (self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(inside, typed, &[], helper_path, &[]);
        self.builder.switch_to_block(typed);
        let size = self.int(layout::SIZE);
        let offset = self.builder.ins().imul(k, size);
        let at = self.builder.ins().iadd(data, offset);
        let tag = self.builder.ins().uload8(types::I64, MemFlagsData::trusted(), at, 0);
        let fits = self.builder.ins().icmp_imm_s(IntCC::Equal, tag, value_tag(ty));
        self.builder.ins().brif(fits, fast, &[], helper_path, &[]);
        self.builder.switch_to_block(fast);
        Ok(at)
    }

    /// Element `i` of the list in `slot`, read in place; other cases go through the helper,
    /// which raises the interpreter's errors.
    fn element(&mut self, slot: usize, i: Cv, ty: Ty) -> Res<V> {
        let out = self.builder.declare_var(clif(ty));
        let (helper_path, join) = (self.builder.create_block(), self.builder.create_block());
        let at = self.element_at(slot, i, ty, helper_path)?;
        let v = match ty {
            Ty::Bool => self.builder.ins().uload8(types::I64, MemFlagsData::trusted(), at, layout::BOOL_AT),
            Ty::Int | Ty::Float => self.builder.ins().load(clif(ty), MemFlagsData::trusted(), at, layout::NUMBER_AT),
        };
        self.builder.def_var(out, v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(helper_path);
        let cell = self.cell(slot, |c| c.cell)?;
        let tag = self.int(tag(ty));
        let bits = self.helper(field::LIST_GET, &[cell, i, tag])?;
        self.check();
        let v = self.decode(bits, ty);
        self.builder.def_var(out, v.v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(V { v: self.builder.use_var(out), ty })
    }

    /// Stores `v` as element `i` of the list in `slot`, in place when the old element has the
    /// same type (so nothing needs dropping).
    fn set_element(&mut self, slot: usize, i: Cv, v: V) -> Res<()> {
        let (helper_path, join) = (self.builder.create_block(), self.builder.create_block());
        let at = self.element_at(slot, i, v.ty, helper_path)?;
        if v.ty == Ty::Bool {
            self.builder.ins().istore8(MemFlagsData::trusted(), v.v, at, layout::BOOL_AT);
        } else {
            self.builder.ins().store(MemFlagsData::trusted(), v.v, at, layout::NUMBER_AT);
        }
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(helper_path);
        let cell = self.cell(slot, |c| c.cell)?;
        let (tag, bits) = (self.int(tag(v.ty)), self.bits(v));
        self.helper(field::LIST_SET, &[cell, i, tag, bits])?;
        self.check();
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(())
    }

    fn list_get(&mut self, target: &Expr, at: &Expr) -> Res<V> {
        let (ty, slot) = self.list(target)?;
        let i = self.index(at)?;
        self.element(slot, i, ty)
    }

    fn list_set(&mut self, target: &Expr, at: &Expr, v: V) -> Res<()> {
        let (ty, slot) = self.list(target)?;
        if ty != v.ty {
            return Err(Reject);
        }
        let i = self.index(at)?;
        self.set_element(slot, i, v)
    }

    /// A one-character string as its code point: an indexed ASCII string, read inline.
    fn char_at(&mut self, target: &Expr, at: &Expr) -> Res<V> {
        let (Seq::Str, slot) = self.slot_of(target)? else { return Err(Reject) };
        let (base, len) = (self.cell(slot, |c| c.data)?, self.cell(slot, |c| c.len)?);
        let i = self.index(at)?;
        let wrapped = self.builder.ins().iadd(i, len);
        let negative = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, i, 0);
        let i = self.builder.ins().select(negative, wrapped, i);
        let outside = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
        let (bad, ok) = (self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(outside, bad, &[], ok, &[]);
        self.builder.switch_to_block(bad);
        // A variable that no longer holds an ASCII string reads as address 0.
        let gone = self.builder.ins().icmp_imm_s(IntCC::Equal, base, 0);
        let (changed, range) = (self.int(4), self.int(3));
        let code = self.builder.ins().select(gone, changed, range);
        self.helper(field::FAIL, &[code])?;
        let line = self.int(i64::from(self.line));
        self.builder.def_var(self.line_var, line);
        self.builder.ins().jump(self.err, &[]);
        self.builder.switch_to_block(ok);
        let addr = self.builder.ins().iadd(base, i);
        Ok(V { v: self.builder.ins().uload8(types::I64, MemFlagsData::trusted(), addr, 0), ty: Ty::Int })
    }

    /// A comparison operand; `true` for a one-character string compared by code point.
    fn operand(&mut self, e: &Expr) -> Res<(bool, V)> {
        match e {
            Expr::Sub(target, at) if matches!(self.slot_of(target), Ok((Seq::Str, _))) => {
                Ok((true, self.char_at(target, at)?))
            }
            Expr::Const(Value::Str(s)) => {
                let mut chars = s.chars();
                let (Some(c), None) = (chars.next(), chars.next()) else { return Err(Reject) };
                Ok((true, V { v: self.int(i64::from(u32::from(c))), ty: Ty::Int }))
            }
            _ => Ok((false, self.expr(e)?)),
        }
    }

    const fn key(&self, name: &Name) -> Option<Key> {
        match name.var.get() {
            Var::Local(slot) => Some((false, slot)),
            Var::Global(slot) if self.scope.module_level => Some((true, slot)),
            _ => None,
        }
    }

    fn load(&mut self, name: &Name) -> Res<V> {
        let Some(key) = self.key(name) else {
            let Var::Global(slot) = name.var.get() else { return Err(Reject) };
            return match self.sh.world.constant(slot) {
                Some(Value::Int(i)) => Ok(V { v: self.int(*i), ty: Ty::Int }),
                Some(Value::Bool(b)) => Ok(V { v: self.int(i64::from(*b)), ty: Ty::Bool }),
                Some(Value::Float(x)) => Ok(V { v: self.builder.ins().f64const(*x), ty: Ty::Float }),
                _ => Err(Reject),
            };
        };
        let slot = self.slots.get(&key).ok_or(Reject)?;
        let (var, flag, ty) = (slot.var, slot.flag, slot.ty);
        if let Some(flag) = flag {
            let bound = self.builder.use_var(flag);
            let unbound = self.builder.ins().icmp_imm_s(IntCC::Equal, bound, 0);
            self.fail_if(unbound, 0)?;
        }
        Ok(V { v: self.builder.use_var(var), ty })
    }

    fn store(&mut self, name: &Name, v: V) -> Res<()> {
        let key = self.key(name).ok_or(Reject)?;
        let slot = self.slots.get(&key).ok_or(Reject)?;
        if slot.ty != v.ty {
            return Err(Reject);
        }
        let (var, flag) = (slot.var, slot.flag);
        self.builder.def_var(var, v.v);
        if let Some(flag) = flag {
            let one = self.int(1);
            self.builder.def_var(flag, one);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- statements

    fn block(&mut self, body: &[Stmt]) -> Res<()> {
        body.iter().try_for_each(|s| self.stmt(s))
    }

    fn stmt(&mut self, s: &Stmt) -> Res<()> {
        self.line = s.line;
        match &s.kind {
            StmtKind::Assign(targets, value) => self.assign(s, targets, value),
            StmtKind::AugAssign(Expr::Name(name), op, value) => {
                let a = self.load(name)?;
                let b = self.expr(value)?;
                let v = self.binop(*op, a, b, value)?;
                self.store(name, v)
            }
            StmtKind::AugAssign(Expr::Sub(seq, at), op, value) => self.aug_element(s, (seq, at), *op, value),
            StmtKind::AnnAssign(Expr::Name(name), Some(value), _) => {
                let v = self.expr(value)?;
                self.store(name, v)
            }
            StmtKind::If(cond, body, orelse) => {
                let c = self.test(cond)?;
                let (then, other, merge) =
                    (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
                self.builder.ins().brif(c, then, &[], other, &[]);
                self.builder.switch_to_block(then);
                self.block(body)?;
                self.builder.ins().jump(merge, &[]);
                self.builder.switch_to_block(other);
                self.block(orelse)?;
                self.builder.ins().jump(merge, &[]);
                self.builder.switch_to_block(merge);
                Ok(())
            }
            StmtKind::While(cond, body, orelse) => self.while_loop(cond, body, orelse),
            StmtKind::For(Expr::Name(name), seq @ Expr::Name(_), body, orelse) => {
                self.seq_loop(s, name, seq, body, orelse)
            }
            StmtKind::For(Expr::Name(name), Expr::Call(_, args), body, orelse) => {
                let mut values = Vec::with_capacity(3);
                for arg in args {
                    let Arg::Pos(e) = arg else { return Err(Reject) };
                    values.push(self.expr(e)?.v);
                }
                let const_step = match args.get(2) {
                    Some(Arg::Pos(Expr::Const(Value::Int(n)))) if *n != 0 => Some(*n),
                    Some(_) => None,
                    None => Some(1),
                };
                let (start, end, step) = match values.as_slice() {
                    [end] => (self.int(0), *end, self.int(1)),
                    [start, end] => (*start, *end, self.int(1)),
                    [start, end, step] => (*start, *end, *step),
                    _ => return Err(Reject),
                };
                if const_step.is_none() {
                    let zero = self.builder.ins().icmp_imm_s(IntCC::Equal, step, 0);
                    self.fail_if(zero, 2)?;
                }
                self.for_loop(name, &Range { start, end, step, const_step }, body, orelse)
            }
            StmtKind::Break => {
                let (_, brk) = *self.loops.last().ok_or(Reject)?;
                self.jump_dead(brk);
                Ok(())
            }
            StmtKind::Continue => {
                let (cont, _) = *self.loops.last().ok_or(Reject)?;
                self.jump_dead(cont);
                Ok(())
            }
            StmtKind::Pass | StmtKind::AnnAssign(_, None, _) | StmtKind::Expr(Expr::Const(_)) => Ok(()),
            StmtKind::Return(Some(value)) => {
                let v = self.expr(value)?;
                self.ret(v)
            }
            StmtKind::Expr(_) | StmtKind::AugAssign(..) => self.callout_stmt(s),
            _ => Err(Reject),
        }
    }

    fn assign(&mut self, s: &Stmt, targets: &[Expr], value: &Expr) -> Res<()> {
        if let ([Expr::Tuple(names)], Expr::Tuple(values)) = (targets, value)
            && names.len() == values.len()
        {
            let values = values.iter().map(|v| self.expr(v)).collect::<Res<Vec<_>>>()?;
            for (name, v) in names.iter().zip(values) {
                let Expr::Name(name) = name else { return Err(Reject) };
                self.store(name, v)?;
            }
            return Ok(());
        }
        if self.scope.callouts.contains(&addr(s)) {
            return self.callout_stmt(s);
        }
        if targets.iter().any(|t| matches!(t, Expr::Sub(..))) {
            let v = self.expr(value)?;
            return targets.iter().try_for_each(|target| match target {
                Expr::Name(n) => self.store(n, v),
                Expr::Sub(seq, at) => self.list_set(seq, at, v),
                _ => Err(Reject),
            });
        }
        if !targets.iter().all(|t| matches!(t, Expr::Name(_))) {
            return self.callout_stmt(s);
        }
        let v = self.expr(value)?;
        targets.iter().try_for_each(|t| if let Expr::Name(n) = t { self.store(n, v) } else { Err(Reject) })
    }

    /// `seq[at] op= value` on a list, read and written in place.
    fn aug_element(&mut self, s: &Stmt, (seq, at): (&Expr, &Expr), op: BinOp, value: &Expr) -> Res<()> {
        if self.scope.callouts.contains(&addr(s)) {
            return self.callout_stmt(s);
        }
        let (ty, slot) = self.list(seq)?;
        let i = self.index(at)?;
        let old = self.element(slot, i, ty)?;
        let b = self.expr(value)?;
        let v = self.binop(op, old, b, value)?;
        if v.ty != ty {
            return Err(Reject);
        }
        self.set_element(slot, i, v)
    }

    fn ret(&mut self, v: V) -> Res<()> {
        match self.mode {
            Mode::Func { ret, .. } => {
                if v.ty != ret {
                    return Err(Reject);
                }
                let depth = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, field::DEPTH);
                let depth = self.builder.ins().iadd_imm_s(depth, -1);
                self.builder.ins().store(MemFlagsData::trusted(), depth, self.ctx, field::DEPTH);
                self.builder.ins().return_(&[v.v]);
                let dead = self.builder.create_block();
                self.builder.switch_to_block(dead);
            }
            Mode::Loop { exit, status, .. } => {
                let tag = self.int(tag(v.ty));
                let bits = self.bits(v);
                self.builder.ins().store(MemFlagsData::trusted(), tag, self.ctx, field::RET_TAG);
                self.builder.ins().store(MemFlagsData::trusted(), bits, self.ctx, field::RET_BITS);
                let two = self.int(2);
                self.builder.def_var(status, two);
                self.jump_dead(exit);
            }
        }
        Ok(())
    }

    fn while_loop(&mut self, cond: &Expr, body: &[Stmt], orelse: &[Stmt]) -> Res<()> {
        let (header, inner, other, after) = (
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
        );
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(header);
        let c = self.test(cond)?;
        self.builder.ins().brif(c, inner, &[], other, &[]);
        self.builder.switch_to_block(inner);
        self.loops.push((header, after));
        self.block(body)?;
        self.loops.pop();
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(other);
        self.block(orelse)?;
        self.builder.ins().jump(after, &[]);
        self.builder.switch_to_block(after);
        Ok(())
    }

    fn for_loop(&mut self, name: &Name, range: &Range, body: &[Stmt], orelse: &[Stmt]) -> Res<()> {
        let Range { start, end, step, const_step } = *range;
        let cur = self.builder.declare_var(types::I64);
        self.builder.def_var(cur, start);
        let (header, inner, latch, next, other, after) = (
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
        );
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(header);
        let i = self.builder.use_var(cur);
        let active = match const_step {
            Some(s) if s > 0 => self.builder.ins().icmp(IntCC::SignedLessThan, i, end),
            Some(_) => self.builder.ins().icmp(IntCC::SignedGreaterThan, i, end),
            None => {
                let up = self.builder.ins().icmp_imm_s(IntCC::SignedGreaterThan, step, 0);
                let lt = self.builder.ins().icmp(IntCC::SignedLessThan, i, end);
                let gt = self.builder.ins().icmp(IntCC::SignedGreaterThan, i, end);
                self.builder.ins().select(up, lt, gt)
            }
        };
        self.builder.ins().brif(active, inner, &[], other, &[]);
        self.builder.switch_to_block(inner);
        self.store(name, V { v: i, ty: Ty::Int })?;
        self.loops.push((latch, after));
        self.block(body)?;
        self.loops.pop();
        self.builder.ins().jump(latch, &[]);
        self.builder.switch_to_block(latch);
        let i = self.builder.use_var(cur);
        let (n, overflow) = self.builder.ins().sadd_overflow(i, step);
        self.builder.ins().brif(overflow, other, &[], next, &[]);
        self.builder.switch_to_block(next);
        self.builder.def_var(cur, n);
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(other);
        self.block(orelse)?;
        self.builder.ins().jump(after, &[]);
        self.builder.switch_to_block(after);
        Ok(())
    }

    fn callout(&mut self, node: usize, kind: i64) -> Res<Cv> {
        let Mode::Loop { vars, .. } = self.mode else { return Err(Reject) };
        self.spill();
        let node = i64::try_from(node).map_err(|_| Reject)?;
        let node = self.int(node);
        let kind = self.int(kind);
        let r = self.helper(field::CALLOUT, &[node, kind, vars])?;
        self.check();
        self.reload(false);
        self.refresh_seqs()?;
        Ok(r)
    }

    fn callout_stmt(&mut self, s: &Stmt) -> Res<()> {
        super::expose(s);
        self.callout(addr(s), 0).map(|_| ())
    }

    /// A branch condition (`i8`).
    fn test(&mut self, cond: &Expr) -> Res<Cv> {
        if self.scope.tests.contains(&addr(cond)) {
            super::expose(cond);
            let r = self.callout(addr(cond), 1)?;
            return Ok(self.builder.ins().icmp_imm_s(IntCC::NotEqual, r, 0));
        }
        self.cond(cond)
    }

    // ---------------------------------------------------------------- expressions

    fn truth(&mut self, v: V) -> Cv {
        if v.ty == Ty::Float {
            let zero = self.builder.ins().f64const(0.0);
            self.builder.ins().fcmp(FloatCC::NotEqual, v.v, zero)
        } else {
            self.builder.ins().icmp_imm_s(IntCC::NotEqual, v.v, 0)
        }
    }

    fn cond(&mut self, e: &Expr) -> Res<Cv> {
        match e {
            Expr::Compare(first, rest) => self.compare(first, rest),
            Expr::Unary(UnaryOp::Not, a) => {
                let c = self.cond(a)?;
                Ok(self.builder.ins().icmp_imm_s(IntCC::Equal, c, 0))
            }
            Expr::And(a, b) | Expr::Or(a, b) => {
                let is_and = matches!(e, Expr::And(..));
                let result = self.builder.declare_var(types::I8);
                let (rhs, done) = (self.builder.create_block(), self.builder.create_block());
                let c = self.cond(a)?;
                self.builder.def_var(result, c);
                if is_and {
                    self.builder.ins().brif(c, rhs, &[], done, &[]);
                } else {
                    self.builder.ins().brif(c, done, &[], rhs, &[]);
                }
                self.builder.switch_to_block(rhs);
                let c = self.cond(b)?;
                self.builder.def_var(result, c);
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                Ok(self.builder.use_var(result))
            }
            _ => {
                let v = self.expr(e)?;
                Ok(self.truth(v))
            }
        }
    }

    fn compare(&mut self, first: &Expr, rest: &[(CmpOp, Expr)]) -> Res<Cv> {
        let (chars, mut left) = self.operand(first)?;
        let result = self.builder.declare_var(types::I8);
        let done = self.builder.create_block();
        for (i, (op, right)) in rest.iter().enumerate() {
            let (is_char, right_v) = self.operand(right)?;
            if is_char != chars {
                return Err(Reject);
            }
            let c = self.cmp(*op, left, right_v)?;
            self.builder.def_var(result, c);
            if i.saturating_add(1) == rest.len() {
                self.builder.ins().jump(done, &[]);
            } else {
                let next = self.builder.create_block();
                self.builder.ins().brif(c, next, &[], done, &[]);
                self.builder.switch_to_block(next);
            }
            left = right_v;
        }
        self.builder.switch_to_block(done);
        Ok(self.builder.use_var(result))
    }

    fn cmp(&mut self, op: CmpOp, left: V, right: V) -> Res<Cv> {
        if left.ty.int_like() && right.ty.int_like() {
            let cc = match op {
                CmpOp::Eq => IntCC::Equal,
                CmpOp::Ne => IntCC::NotEqual,
                CmpOp::Lt => IntCC::SignedLessThan,
                CmpOp::Le => IntCC::SignedLessThanOrEqual,
                CmpOp::Gt => IntCC::SignedGreaterThan,
                CmpOp::Ge => IntCC::SignedGreaterThanOrEqual,
                _ => return Err(Reject),
            };
            return Ok(self.builder.ins().icmp(cc, left.v, right.v));
        }
        if left.ty == Ty::Float && right.ty == Ty::Float {
            let cc = match op {
                CmpOp::Eq => FloatCC::Equal,
                CmpOp::Ne => FloatCC::NotEqual,
                CmpOp::Lt => FloatCC::LessThan,
                CmpOp::Le => FloatCC::LessThanOrEqual,
                CmpOp::Gt => FloatCC::GreaterThan,
                CmpOp::Ge => FloatCC::GreaterThanOrEqual,
                _ => return Err(Reject),
            };
            return Ok(self.builder.ins().fcmp(cc, left.v, right.v));
        }
        let code = CMPS.iter().position(|candidate| *candidate == op).ok_or(Reject)?;
        let code = self.int(i64::try_from(code).map_err(|_| Reject)?);
        let (left_tag, right_tag) = (self.int(tag(left.ty)), self.int(tag(right.ty)));
        let (left_bits, right_bits) = (self.bits(left), self.bits(right));
        let result = self.helper(field::COMPARE, &[code, left_tag, left_bits, right_tag, right_bits])?;
        self.check();
        Ok(self.builder.ins().icmp_imm_s(IntCC::NotEqual, result, 0))
    }

    fn expr(&mut self, expr: &Expr) -> Res<V> {
        match expr {
            Expr::Const(Value::Int(value)) => Ok(V { v: self.int(*value), ty: Ty::Int }),
            Expr::Const(Value::Bool(flag)) => Ok(V { v: self.int(i64::from(*flag)), ty: Ty::Bool }),
            Expr::Const(Value::Float(value)) => Ok(V { v: self.builder.ins().f64const(*value), ty: Ty::Float }),
            Expr::Name(name) => self.load(name),
            Expr::Bin(op, lhs, rhs) => {
                let left = self.expr(lhs)?;
                let right = self.expr(rhs)?;
                self.binop(*op, left, right, rhs)
            }
            Expr::Unary(op, operand) => {
                let value = self.expr(operand)?;
                self.unary(*op, value)
            }
            Expr::Compare(..) => {
                let test = self.cond(expr)?;
                Ok(V { v: self.builder.ins().uextend(types::I64, test), ty: Ty::Bool })
            }
            Expr::And(lhs, rhs) | Expr::Or(lhs, rhs) => {
                let left = self.expr(lhs)?;
                let result = self.builder.declare_var(clif(left.ty));
                self.builder.def_var(result, left.v);
                let (eval_rhs, done) = (self.builder.create_block(), self.builder.create_block());
                let test = self.truth(left);
                if matches!(expr, Expr::And(..)) {
                    self.builder.ins().brif(test, eval_rhs, &[], done, &[]);
                } else {
                    self.builder.ins().brif(test, done, &[], eval_rhs, &[]);
                }
                self.builder.switch_to_block(eval_rhs);
                let right = self.expr(rhs)?;
                if right.ty != left.ty {
                    return Err(Reject);
                }
                self.builder.def_var(result, right.v);
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                Ok(V { v: self.builder.use_var(result), ty: left.ty })
            }
            Expr::IfExp(cond, then_expr, else_expr) => {
                let test = self.cond(cond)?;
                let (then, other, done) =
                    (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
                self.builder.ins().brif(test, then, &[], other, &[]);
                self.builder.switch_to_block(then);
                let then_value = self.expr(then_expr)?;
                let result = self.builder.declare_var(clif(then_value.ty));
                self.builder.def_var(result, then_value.v);
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(other);
                let else_value = self.expr(else_expr)?;
                if else_value.ty != then_value.ty {
                    return Err(Reject);
                }
                self.builder.def_var(result, else_value.v);
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                Ok(V { v: self.builder.use_var(result), ty: then_value.ty })
            }
            Expr::Call(callee, args) => self.call(callee, args),
            Expr::Sub(target, at) => self.list_get(target, at),
            _ => Err(Reject),
        }
    }

    fn unary(&mut self, op: UnaryOp, x: V) -> Res<V> {
        let ty = unary_ty(op, x.ty)?;
        let v = match (op, x.ty) {
            (UnaryOp::Not, _) => {
                let c = self.truth(x);
                let c = self.builder.ins().icmp_imm_s(IntCC::Equal, c, 0);
                self.builder.ins().uextend(types::I64, c)
            }
            (UnaryOp::Neg, Ty::Float) => self.builder.ins().fneg(x.v),
            (UnaryOp::Neg, _) => {
                let zero = V { v: self.int(0), ty: Ty::Int };
                return self.binop(BinOp::Sub, zero, x, &Expr::Const(Value::None));
            }
            (UnaryOp::Invert, _) => self.builder.ins().bnot(x.v),
            (UnaryOp::Pos, _) => x.v,
        };
        Ok(V { v, ty })
    }

    /// Calls the interpreter's `binop` for cases the fast paths do not cover.
    fn slow_binop(&mut self, op: BinOp, left: V, right: V, ty: Ty) -> Res<Cv> {
        let code = OPS.iter().position(|candidate| *candidate == op).ok_or(Reject)?;
        let code = self.int(i64::try_from(code).map_err(|_| Reject)?);
        let (left_tag, right_tag, result_tag) = (self.int(tag(left.ty)), self.int(tag(right.ty)), self.int(tag(ty)));
        let (left_bits, right_bits) = (self.bits(left), self.bits(right));
        let result = self.helper(field::BINOP, &[code, left_tag, left_bits, right_tag, right_bits, result_tag])?;
        self.check();
        Ok(self.decode(result, ty).v)
    }

    /// `fast` when `bad` is false, otherwise the interpreter's result.
    fn guarded(&mut self, bad: Cv, op: BinOp, left: V, right: V, ty: Ty, fast: impl FnOnce(&mut Self) -> Cv) -> Res<V> {
        let out = self.builder.declare_var(clif(ty));
        let (slow, quick, join) =
            (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(bad, slow, &[], quick, &[]);
        self.builder.switch_to_block(quick);
        let v = fast(self);
        self.builder.def_var(out, v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(slow);
        let v = self.slow_binop(op, left, right, ty)?;
        self.builder.def_var(out, v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(V { v: self.builder.use_var(out), ty })
    }

    fn binop(&mut self, op: BinOp, left: V, right: V, rhs: &Expr) -> Res<V> {
        use BinOp::{Add, BitAnd, BitOr, BitXor, Div, FloorDiv, Mod, Mul, Pow, Sub};
        let ty = bin_ty(op, left.ty, right.ty, rhs)?;
        if left.ty.int_like() && right.ty.int_like() {
            let (lhs, rhs_value) = (left.v, right.v);
            match op {
                Add | Sub | Mul => {
                    let (result, overflow) = match op {
                        Add => self.builder.ins().sadd_overflow(lhs, rhs_value),
                        Sub => self.builder.ins().ssub_overflow(lhs, rhs_value),
                        _ => self.builder.ins().smul_overflow(lhs, rhs_value),
                    };
                    return self.guarded(overflow, op, left, right, ty, |_| result);
                }
                FloorDiv | Mod if matches!(rhs, Expr::Const(Value::Int(1..))) => {
                    let remainder = self.builder.ins().srem(lhs, rhs_value);
                    let negative = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, remainder, 0);
                    let value = if op == FloorDiv {
                        let quotient = self.builder.ins().sdiv(lhs, rhs_value);
                        let adjusted = self.builder.ins().iadd_imm_s(quotient, -1);
                        self.builder.ins().select(negative, adjusted, quotient)
                    } else {
                        let adjusted = self.builder.ins().iadd(remainder, rhs_value);
                        self.builder.ins().select(negative, adjusted, remainder)
                    };
                    return Ok(V { v: value, ty });
                }
                FloorDiv | Mod => {
                    let zero = self.builder.ins().icmp_imm_s(IntCC::Equal, rhs_value, 0);
                    let minus = self.builder.ins().icmp_imm_s(IntCC::Equal, rhs_value, -1);
                    let bad = self.builder.ins().bor(zero, minus);
                    return self.guarded(bad, op, left, right, ty, |emitter| {
                        let remainder = emitter.builder.ins().srem(lhs, rhs_value);
                        let nonzero = emitter.builder.ins().icmp_imm_s(IntCC::NotEqual, remainder, 0);
                        let signs = emitter.builder.ins().bxor(remainder, rhs_value);
                        let differ = emitter.builder.ins().icmp_imm_s(IntCC::SignedLessThan, signs, 0);
                        let adjust = emitter.builder.ins().band(nonzero, differ);
                        if op == FloorDiv {
                            let quotient = emitter.builder.ins().sdiv(lhs, rhs_value);
                            let adjusted = emitter.builder.ins().iadd_imm_s(quotient, -1);
                            emitter.builder.ins().select(adjust, adjusted, quotient)
                        } else {
                            let adjusted = emitter.builder.ins().iadd(remainder, rhs_value);
                            emitter.builder.ins().select(adjust, adjusted, remainder)
                        }
                    });
                }
                BitAnd => return Ok(V { v: self.builder.ins().band(lhs, rhs_value), ty }),
                BitOr => return Ok(V { v: self.builder.ins().bor(lhs, rhs_value), ty }),
                BitXor => return Ok(V { v: self.builder.ins().bxor(lhs, rhs_value), ty }),
                Pow => {
                    if let Expr::Const(Value::Int(n @ 0..=4)) = rhs {
                        let mut acc = V { v: self.int(1), ty: Ty::Int };
                        for _ in 0..*n {
                            acc = self.binop(Mul, acc, left, &Expr::Const(Value::None))?;
                        }
                        return Ok(acc);
                    }
                }
                _ => {}
            }
        } else if left.ty == Ty::Float && right.ty == Ty::Float {
            let (lhs, rhs_value) = (left.v, right.v);
            match op {
                Add => return Ok(V { v: self.builder.ins().fadd(lhs, rhs_value), ty }),
                Sub => return Ok(V { v: self.builder.ins().fsub(lhs, rhs_value), ty }),
                Mul => return Ok(V { v: self.builder.ins().fmul(lhs, rhs_value), ty }),
                Div => {
                    let zero = self.builder.ins().f64const(0.0);
                    let bad = self.builder.ins().fcmp(FloatCC::Equal, rhs_value, zero);
                    return self
                        .guarded(bad, op, left, right, ty, |emitter| emitter.builder.ins().fdiv(lhs, rhs_value));
                }
                _ => {}
            }
        }
        let value = self.slow_binop(op, left, right, ty)?;
        Ok(V { v: value, ty })
    }

    /// The arguments of a positional call, then the literal defaults of parameters it leaves out.
    fn call_args(&mut self, callee: &Callee, args: &[Arg]) -> Res<Vec<V>> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            let Arg::Pos(e) = arg else { return Err(Reject) };
            values.push(self.expr(e)?);
        }
        if let Callee::Func(def) = callee {
            for param in super::analyze::literal_defaults(def, values.len())? {
                let Some(default) = &param.default else { return Err(Reject) };
                values.push(self.expr(default)?);
            }
        }
        Ok(values)
    }

    fn call(&mut self, f: &Expr, args: &[Arg]) -> Res<V> {
        if let [Arg::Pos(target)] = args
            && self.sh.world.is_len(f)
        {
            let (_, slot) = self.slot_of(target)?;
            self.present(slot)?;
            return Ok(V { v: self.cell(slot, |c| c.len)?, ty: Ty::Int });
        }
        let (callee, _) = self.sh.world.callee(f)?;
        let values = self.call_args(&callee, args)?;
        let tys: Vec<Ty> = values.iter().map(|v| v.ty).collect();
        match callee {
            Callee::Func(def) => {
                let i = *self.sh.session.index.get(&(addr(&*def), tys)).ok_or(Reject)?;
                let ret = self.sh.session.plans.get(i).and_then(|p| p.scope.ret).ok_or(Reject)?;
                let fref = *self.sh.funcs.get(i).ok_or(Reject)?;
                let mut all = vec![self.ctx];
                all.extend(values.iter().map(|v| v.v));
                let call = self.builder.ins().call(fref, &all);
                let v = self.builder.inst_results(call).first().copied().ok_or(Reject)?;
                self.check();
                Ok(V { v, ty: ret })
            }
            Callee::Builtin(Builtin::Abs) => {
                let [x] = values.as_slice() else { return Err(Reject) };
                if x.ty == Ty::Float {
                    return Ok(V { v: self.builder.ins().fabs(x.v), ty: Ty::Float });
                }
                let zero = V { v: self.int(0), ty: Ty::Int };
                let neg = self.binop(BinOp::Sub, zero, *x, &Expr::Const(Value::None))?;
                let negative = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, x.v, 0);
                Ok(V { v: self.builder.ins().select(negative, neg.v, x.v), ty: Ty::Int })
            }
            Callee::Builtin(which @ (Builtin::Min | Builtin::Max)) => {
                let ty = call_ty(&Callee::Builtin(which), &tys)?.ok_or(Reject)?;
                let (first, rest) = values.split_first().ok_or(Reject)?;
                let mut cur = first.v;
                for item in rest {
                    let better = if ty == Ty::Float {
                        let cc = if which == Builtin::Min { FloatCC::LessThan } else { FloatCC::GreaterThan };
                        self.builder.ins().fcmp(cc, item.v, cur)
                    } else {
                        let cc = if which == Builtin::Min { IntCC::SignedLessThan } else { IntCC::SignedGreaterThan };
                        self.builder.ins().icmp(cc, item.v, cur)
                    };
                    cur = self.builder.ins().select(better, item.v, cur);
                }
                Ok(V { v: cur, ty })
            }
            Callee::Builtin(Builtin::Int) if values.first().is_some_and(|v| v.ty.int_like()) => {
                let x = values.first().ok_or(Reject)?;
                Ok(V { v: x.v, ty: Ty::Int })
            }
            Callee::Builtin(Builtin::Float) if values.first().is_some_and(|v| v.ty == Ty::Float) => {
                values.first().copied().ok_or(Reject)
            }
            Callee::Builtin(which @ (Builtin::Int | Builtin::Float)) => {
                let name = if which == Builtin::Int { "int" } else { "float" };
                let value = super::super::builtins::builtin_value(name).ok_or(Reject)?;
                if which == Builtin::Int {
                    return self.math(value, &values, Ty::Int, "trunc");
                }
                self.call_value(value, &values, Ty::Float)
            }
            Callee::Math(value, ret, name) => self.math(value, &values, ret, name),
            Callee::Builtin(Builtin::Range | Builtin::Len) => Err(Reject),
        }
    }

    /// `math` functions on floats run inline; errors and other cases go through the library.
    fn math(&mut self, value: Value, args: &[V], ret: Ty, name: &str) -> Res<V> {
        let [x] = args else { return Err(Reject) };
        if x.ty != Ty::Float {
            return self.call_value(value, args, ret);
        }
        let x = *x;
        let zero = self.builder.ins().f64const(0.0);
        let (bad, fast) = match name {
            "fabs" => return Ok(V { v: self.builder.ins().fabs(x.v), ty: Ty::Float }),
            "sqrt" => (self.builder.ins().fcmp(FloatCC::LessThan, x.v, zero), self.builder.ins().sqrt(x.v)),
            "floor" | "ceil" | "trunc" => {
                let rounded = match name {
                    "floor" => self.builder.ins().floor(x.v),
                    "ceil" => self.builder.ins().ceil(x.v),
                    _ => self.builder.ins().trunc(x.v),
                };
                // In range of i64 (NaN fails both comparisons).
                let low = self.builder.ins().f64const(-9.223_372_036_854_776e18);
                let high = self.builder.ins().f64const(9.223_372_036_854_776e18);
                let above = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, rounded, low);
                let below = self.builder.ins().fcmp(FloatCC::LessThan, rounded, high);
                let fits = self.builder.ins().band(above, below);
                (self.builder.ins().icmp_imm_s(IntCC::Equal, fits, 0), rounded)
            }
            _ => return self.call_value(value, args, ret),
        };
        let out = self.builder.declare_var(clif(ret));
        let (slow, quick, join) =
            (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(bad, slow, &[], quick, &[]);
        self.builder.switch_to_block(quick);
        let v = if ret == Ty::Int { self.builder.ins().fcvt_to_sint(types::I64, fast) } else { fast };
        self.builder.def_var(out, v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(slow);
        let v = self.call_value(value, &[x], ret)?;
        self.builder.def_var(out, v.v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(V { v: self.builder.use_var(out), ty: ret })
    }

    fn call_value(&mut self, value: Value, args: &[V], ret: Ty) -> Res<V> {
        let [x] = args else { return Err(Reject) };
        let value = Rc::new(value);
        let ptr = i64::try_from(super::expose(&*value)).map_err(|_| Reject)?;
        self.sh.keep.push(value);
        let (ptr, ta, tr) = (self.int(ptr), self.int(tag(x.ty)), self.int(tag(ret)));
        let bits = self.bits(*x);
        let r = self.helper(field::CALL1, &[ptr, ta, bits, tr])?;
        self.check();
        Ok(self.decode(r, ret))
    }
}
