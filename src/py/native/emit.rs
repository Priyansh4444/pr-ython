//! Cranelift code generation for analyzed regions.

use super::super::ast::{Arg, BinOp, CmpOp, Comp, CompFor, CompKind, Expr, Name, Stmt, StmtKind, UnaryOp, Var};
use super::super::objects::ViewKind;
use super::super::shared::{self, ASCII, Text};
use super::super::value::Value;
use super::analyze::stores::act;
use super::analyze::{
    Binding, Builtin, Callee, EMPTY, Elem, Item, Key, Levels, Members, NONE, Param, Plan, Reject, Res, Row, Scope, Seq,
    Session, Shape, Ty, World, addr, arranged, bin_ty, binding, call_ty, comp_items, comparable, const_ty, dict_view,
    enumerate_start, fields, index, literal, own_captures, reduce_ty, reducible, seq_key, single_for, targets,
    text_method, unary_ty, view_item, visit,
};
use super::standing::{AFTER, NEXT, Track};
use super::{CMPS, OPS, REREAD, RETURNED, field, layout, tag, value_tag};
use cranelift_codegen::ir::Value as Cv;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{AbiParam, Block, FuncRef, InstBuilder, MemFlagsData, SigRef, Signature, Type, types};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::{FunctionBuilder, Variable};
use std::collections::HashMap;
use std::rc::Rc;

mod methods;
mod objects;
mod stores;

pub const fn clif(ty: Ty) -> Type {
    if matches!(ty, Ty::Float) { types::F64 } else { types::I64 }
}

/// How a function gets an argument.
pub const fn passed(param: Param) -> Type {
    if let Param::Num(ty) = param { clif(ty) } else { types::I64 }
}

#[derive(Clone, Copy)]
struct Range {
    start: Cv,
    end: Cv,
    step: Cv,
    const_step: Option<i64>,
}

/// What a loop goes over, with variables for where it stands.
enum Source {
    Range(Range, Variable),
    Entries(Entries),
    /// The items of the list in a sequence slot from its end, and how many are left.
    Reversed(usize, Variable, Item<Elem>),
    /// The characters of the ASCII string in a sequence slot, and which is next.
    Chars(usize, Variable),
    /// The lines of the string in a sequence slot, and the byte offset of the next one.
    Lines(usize, Variable),
    /// The number of the next item, and the items.
    Enumerate(Variable, Box<Self>),
    Zip(Vec<Self>, bool),
}

/// Values in memory at a fixed distance from each other.
struct Entries {
    base: Base,
    /// The index of the next one.
    at: Variable,
    /// How many there must be, for a dict, and what of it the loop is over.
    dict: Option<(Variable, ViewKind)>,
    stride: i64,
    /// Where in an entry its parts are, and what they are.
    parts: Item<(i32, Item<Elem>)>,
}

enum Base {
    /// A sequence slot.
    Slot(usize),
    /// The items of a constant tuple, which need no checks: their address and count.
    Fixed(Cv, Cv, shared::Shared<Value>),
}

/// One of the items a loop binds: a number, or the address of any other value.
#[derive(Clone, Copy)]
enum Loaded {
    Num(V),
    At(Cv),
    /// A line borrowed from the string the loop goes over: where it starts, how many bytes it is,
    /// and how many characters.
    Line {
        start: Cv,
        bytes: Cv,
        chars: Cv,
    },
}

/// The borrowed line of a `splitlines` loop, and the frame slot it is published to.
#[derive(Clone, Copy)]
struct LineSpan {
    key: Key,
    /// The sequence slot that holds the whole string.
    slot: usize,
    start: Variable,
    bytes: Variable,
    chars: Variable,
    bound: Variable,
}

/// `traceback` frame marker for [`field::UNWIND`]: a generator expression's frame.
pub const GENEXPR: i64 = -1;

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

/// The cell, the items and the length of a list or string, as they are at one point.
#[derive(Clone, Copy)]
struct Place {
    cell: Cv,
    data: Cv,
    len: Cv,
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
    Func { ret: Ty, params: usize, left: Cv },
}

/// What the functions that a statement calls may have done by the time native code gives up.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Calls {
    Nothing,
    /// They set items of lists, which are in the log, see [`field::LOG_AT`].
    Logged,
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
    /// Where errors go: to the end of the region, or first to one of `retries`.
    err: Block,
    last: Block,
    /// Where the interpreter takes over from a loop's root: between two items.
    bail: Option<Block>,
    /// Whether the interpreter can start at the statement being compiled, as it can in a loop.
    resumes: bool,
    /// Whether the statement being compiled has had no effects yet that it would repeat.
    clean: bool,
    calls: Calls,
    retries: Vec<Retry>,
    /// The words that say where the nested loops around the statement being compiled are.
    track: Vec<(usize, Word)>,
    /// Whether a nested loop goes over something other than a range or a list.
    unpacks: bool,
    line_var: Variable,
    /// The last block that [`Self::failed`] made, for errors that go to this block in this line.
    leaving: Option<(Block, Block, i64)>,
    /// The line being compiled, negative when the statement spans several.
    line: i64,
    sigs: HashMap<usize, SigRef>,
    mode: Mode,
    levels: Levels<Loaded>,
    /// Set while a root loop goes over the lines of one string.
    spans: Option<LineSpan>,
}

/// Where the interpreter takes over: when an error is `code`, or with none if native code cannot go
/// on. It goes on at `at`, see [`super::standing`], with the loops around that where `track` says.
struct Retry {
    block: Block,
    code: Option<i64>,
    /// Whether to undo what functions did first.
    undoes: bool,
    at: i64,
    track: Vec<(usize, Word)>,
}

/// One of the words that say where a loop is.
#[derive(Clone, Copy)]
enum Word {
    Moves(Variable),
    Stays(Cv),
}

/// Starts a region's entry: `fn(ctx, vars) -> status`, with variables in `order` as (value,
/// bound) pairs followed by the three words of the root's state. Returns their address too.
fn region<'a, 'w, 'f>(
    mut builder: FunctionBuilder<'f>,
    sh: Shared<'a, 'w>,
    scope: &'a Scope,
    order: Vec<Key>,
) -> Res<(Emitter<'a, 'w, 'f>, Cv)> {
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
    Ok((emitter, vars))
}

/// The region entry for a loop. When the next item is none the loop was compiled for, the region
/// ends with status 3 and where it stands in the root's state, for the interpreter to go on.
pub fn loop_region(builder: FunctionBuilder, sh: Shared, scope: &Scope, order: Vec<Key>, stmt: &Stmt) -> Res<()> {
    let (mut emitter, vars) = region(builder, sh, scope, order)?;
    emitter.line = line_of(stmt);
    match &stmt.kind {
        StmtKind::For(target, _, body, orelse) => {
            let mut cursors = Vec::new();
            let source = emitter.root_source(vars, &mut cursors)?;
            emitter.finish_region(true, |e| {
                let (bail, done) = (e.builder.create_block(), e.builder.create_block());
                (e.bail, e.resumes) = (Some(bail), true);
                e.scope.words.set(cursors.len());
                e.for_loop(target, &source, Some(bail), (body, orelse))?;
                e.builder.ins().jump(done, &[]);
                e.builder.switch_to_block(bail);
                for (i, cursor) in cursors.into_iter().enumerate() {
                    if let Some(cursor) = cursor {
                        let (at, value) = (e.state_at(i)?, e.builder.use_var(cursor));
                        e.builder.ins().store(MemFlagsData::trusted(), value, vars, at);
                    }
                }
                e.leave(3)?;
                e.builder.switch_to_block(done);
                Ok(())
            })
        }
        StmtKind::While(cond, body, orelse) => emitter.finish_region(true, |e| {
            let (bail, done) = (e.builder.create_block(), e.builder.create_block());
            (e.bail, e.resumes) = (Some(bail), true);
            e.calls = e.passes([cond]);
            (e.err, e.clean) = (e.retry(Some(2), 0)?, true);
            e.while_loop(cond, body, orelse)?;
            e.builder.ins().jump(done, &[]);
            e.builder.switch_to_block(bail);
            e.leave(3)?;
            e.builder.switch_to_block(done);
            Ok(())
        }),
        _ => Err(Reject),
    }
}

/// The region entry for a comprehension. It has no effects but its result: on any error the
/// interpreter runs the comprehension instead. A reduction returns its answer, where a sum of
/// nothing is the int 0. Otherwise the result's items go to the helper that makes it, or if they
/// are numbers of a list to the address in [`field::RET_BITS`], which has room for one per
/// source item; then the region returns their count.
pub fn comp_region(
    builder: FunctionBuilder,
    sh: Shared,
    scope: &Scope,
    order: Vec<Key>,
    (comp, which): (&Comp, Option<Builtin>),
) -> Res<()> {
    let (mut emitter, vars) = region(builder, sh, scope, order)?;
    let source = emitter.root_source(vars, &mut Vec::new())?;
    emitter.finish_region(false, |e| {
        let Some(which) = which else { return e.collect(comp, &source) };
        let (total, seen) = e.reduce(which, comp, &own_captures(comp), &source, Some(e.err))?;
        if which == Builtin::Sum && total.ty == Ty::Float {
            let (some, none) = (e.builder.create_block(), e.builder.create_block());
            let seen = e.builder.use_var(seen);
            e.builder.ins().brif(seen, some, &[], none, &[]);
            e.builder.switch_to_block(none);
            let zero = V { v: e.int(0), ty: Ty::Int };
            e.ret(zero)?;
            e.builder.ins().jump(some, &[]);
            e.builder.switch_to_block(some);
        }
        e.ret(total)
    })
}

impl Emitter<'_, '_, '_> {
    /// Where word `i` of the root's state is, after the variables and the sequence slots.
    fn state_at(&self, i: usize) -> Res<i32> {
        let slots = self.cells.len().saturating_mul(3);
        Self::offset(self.order_len().saturating_mul(2).saturating_add(slots).saturating_add(i))
    }

    /// What the root goes over, from its state. `cursors` gets the variable of each word of the
    /// state that changes.
    fn root_source(&mut self, vars: Cv, cursors: &mut Vec<Option<Variable>>) -> Res<Source> {
        let mut slot = self.seqs.len();
        self.state_source(&self.scope.shape.clone(), vars, cursors, &mut slot)
    }

    fn state_source(
        &mut self,
        shape: &Shape,
        vars: Cv,
        cursors: &mut Vec<Option<Variable>>,
        slot: &mut usize,
    ) -> Res<Source> {
        let mut word = |this: &mut Self, moves: bool| {
            let at = this.state_at(cursors.len())?;
            let value = this.builder.ins().load(types::I64, MemFlagsData::trusted(), vars, at);
            let var = this.var(value);
            cursors.push(moves.then_some(var));
            Ok((value, var))
        };
        Ok(match shape {
            Shape::While => return Err(Reject),
            Shape::Range(const_step) => {
                let ((start, cur), (end, _), (step, _)) = (word(self, true)?, word(self, false)?, word(self, false)?);
                let step = const_step.map_or(step, |step| self.int(step));
                Source::Range(Range { start, end, step, const_step: *const_step }, cur)
            }
            Shape::Chars => {
                let (_, at) = word(self, true)?;
                Source::Chars(next_slot(slot), at)
            }
            Shape::Lines => {
                let (_, at) = word(self, true)?;
                Source::Lines(next_slot(slot), at)
            }
            Shape::Items(item) => {
                let (_, at) = word(self, true)?;
                let entries = Self::items(next_slot(slot), at, item.clone());
                Source::Entries(entries)
            }
            Shape::Reversed(item) => {
                let (_, left) = word(self, true)?;
                Source::Reversed(next_slot(slot), left, item.clone())
            }
            Shape::Dict(view, item) => {
                let ((_, at), (_, count)) = (word(self, true)?, word(self, false)?);
                Source::Entries(Self::entries(next_slot(slot), (at, count), *view, item)?)
            }
            Shape::Enumerate(inner) => {
                let (_, count) = word(self, true)?;
                Source::Enumerate(count, Box::new(self.state_source(inner, vars, cursors, slot)?))
            }
            Shape::Zip(inner, strict) => {
                let inner = inner.iter().map(|shape| self.state_source(shape, vars, cursors, slot));
                Source::Zip(inner.collect::<Res<_>>()?, *strict)
            }
        })
    }

    /// The items of the list or tuple in a sequence slot.
    const fn items(slot: usize, at: Variable, item: Item<Elem>) -> Entries {
        Entries { base: Base::Slot(slot), at, dict: None, stride: layout::SIZE, parts: Item::One((0, item)) }
    }

    /// The entries of the dict in a sequence slot, as `view` shows them.
    fn entries(slot: usize, (at, count): (Variable, Variable), view: ViewKind, item: &Item<Elem>) -> Res<Entries> {
        let [stride, key, value] = layout::dict().ok_or(Reject)?;
        let parts = match (view, item) {
            (ViewKind::Keys, key_item) => Item::One((key, key_item.clone())),
            (ViewKind::Values, value_item) => Item::One((value, value_item.clone())),
            (ViewKind::Items, Item::Many(items)) if let [key_item, value_item] = items.as_slice() => {
                Item::Many(vec![Item::One((key, key_item.clone())), Item::One((value, value_item.clone()))])
            }
            (ViewKind::Items, _) => return Err(Reject),
        };
        Ok(Entries { base: Base::Slot(slot), at, dict: Some((count, view)), stride: i64::from(stride), parts })
    }

    /// A new variable holding `value`.
    fn var(&mut self, value: Cv) -> Variable {
        let var = self.builder.declare_var(types::I64);
        self.builder.def_var(var, value);
        var
    }

    /// Ends the region with `code`.
    fn leave(&mut self, code: i64) -> Res<()> {
        let Mode::Loop { exit, status, .. } = self.mode else { return Err(Reject) };
        let code = self.int(code);
        self.builder.def_var(status, code);
        self.builder.ins().jump(exit, &[]);
        Ok(())
    }

    /// Emits a region's root with `root`, then its normal, error and exit paths. An error sets
    /// the line of the running frame when the region `reports` errors.
    fn finish_region(mut self, reports: bool, root: impl FnOnce(&mut Self) -> Res<()>) -> Res<()> {
        root(&mut self)?;
        // Without native code the interpreter finishes such loops, whatever they come across.
        let plain = matches!(self.scope.shape, Shape::While | Shape::Range(_) | Shape::Items(Item::One(Elem::Num(_))));
        if reports && self.scope.stuck.get() && (self.unpacks || !plain) {
            return Err(Reject);
        }
        self.leave(0)?;
        for Retry { block, code, undoes, at, track } in std::mem::take(&mut self.retries) {
            self.builder.set_cold_block(block);
            self.builder.switch_to_block(block);
            if let Some(code) = code {
                let resume = self.builder.create_block();
                let err = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, field::ERR);
                let able = self.builder.ins().icmp_imm_s(IntCC::Equal, err, code);
                self.builder.ins().brif(able, resume, &[], self.last, &[]);
                self.builder.switch_to_block(resume);
            }
            if undoes {
                self.helper(field::UNDO, &[])?;
            }
            for (i, word) in track {
                let value = match word {
                    Word::Moves(var) => self.builder.use_var(var),
                    Word::Stays(value) => value,
                };
                self.store_state(i, value)?;
            }
            let at = self.int(at);
            self.builder.ins().store(MemFlagsData::trusted(), at, self.ctx, field::RET_BITS);
            self.builder.ins().jump(self.bail.ok_or(Reject)?, &[]);
        }
        // Error exit: record the line, then leave with status 1.
        self.builder.switch_to_block(self.last);
        if reports {
            let line = self.builder.use_var(self.line_var);
            let none = self.int(0);
            self.helper(field::UNWIND, &[none, line])?;
        }
        self.leave(1)?;
        let Mode::Loop { exit, status, .. } = self.mode else { return Err(Reject) };
        self.builder.switch_to_block(exit);
        self.spill();
        let code = self.builder.use_var(status);
        self.builder.ins().return_(&[code]);
        self.finish();
        Ok(())
    }

    /// Where errors go from here on. If the error is `code`, the interpreter goes on at `at`.
    fn retry(&mut self, code: Option<i64>, at: usize) -> Res<Block> {
        let block = self.builder.create_block();
        let (at, track) = (i64::try_from(at).map_err(|_| Reject)?, self.track.clone());
        self.retries.push(Retry { block, code, undoes: self.calls == Calls::Logged && code == Some(2), at, track });
        Ok(block)
    }

    fn store_state(&mut self, i: usize, value: Cv) -> Res<()> {
        let Mode::Loop { vars, .. } = self.mode else { return Err(Reject) };
        let at = self.state_at(i)?;
        self.builder.ins().store(MemFlagsData::trusted(), value, vars, at);
        Ok(())
    }

    /// Gives a word that says where a nested loop is its place.
    fn word(&mut self, word: Word) -> usize {
        let at = self.scope.words.get();
        self.scope.words.set(at.saturating_add(1));
        self.track.push((at, word));
        at
    }

    /// Has the interpreter find out where a nested loop is, in case it takes over in there.
    fn follow(&mut self, source: &Source) -> Res<Track> {
        Ok(match source {
            Source::Range(range, cur) => {
                let at = self.word(Word::Moves(*cur));
                self.word(Word::Stays(range.end));
                self.word(Word::Stays(range.step));
                Track::Range(at)
            }
            Source::Entries(entries) => {
                let at = self.word(Word::Moves(entries.at));
                match &entries.base {
                    Base::Slot(slot) => Track::Held(at, *slot, entries.dict.map(|(_, view)| view)),
                    Base::Fixed(.., items) => Track::Fixed(at, items.clone()),
                }
            }
            Source::Chars(slot, at) => Track::Held(self.word(Word::Moves(*at)), *slot, None),
            Source::Enumerate(count, inner) => {
                Track::Enumerate(self.word(Word::Moves(*count)), Box::new(self.follow(inner)?))
            }
            Source::Zip(sources, false) => {
                Track::Zip(sources.iter().map(|source| self.follow(source)).collect::<Res<_>>()?)
            }
            Source::Reversed(..) | Source::Lines(..) | Source::Zip(..) => return Err(Reject),
        })
    }

    /// Notes an effect. The statement being compiled must not start again after it.
    const fn commit(&mut self) {
        (self.err, self.clean) = (self.last, false);
    }

    /// `for target in iter` nested in a region. The loop holds the sequences it started with.
    fn nested_for(&mut self, s: &Stmt, (target, iter): (&Expr, &Expr), blocks: (&[Stmt], &[Stmt])) -> Res<()> {
        let mut holds = Vec::new();
        visit(iter, &mut |e| {
            if let (Some(slot), Ok((_, seq))) = (self.held_slot(e), self.slot_of(e)) {
                holds.push((slot, seq));
            }
        });
        let taken = self.hold(iter)?;
        for &(slot, seq) in &holds {
            let slot = self.int(i64::try_from(slot).map_err(|_| Reject)?);
            let seq = self.int(i64::try_from(seq).map_err(|_| Reject)?);
            self.helper(field::HOLD, &[slot, seq])?;
            self.check();
        }
        if taken || !holds.is_empty() {
            self.refresh_seqs()?;
        }
        let source = self.source(iter)?;
        self.commit();
        if !self.resumes {
            return self.for_loop(target, &source, None, blocks);
        }
        let around = self.track.len();
        let track = self.follow(&source)?;
        self.scope.tracks.borrow_mut().insert(addr(s), track);
        let bail = self.retry(None, addr(s) | NEXT)?;
        self.for_loop(target, &source, Some(bail), blocks)?;
        self.track.truncate(around);
        Ok(())
    }

    /// The slot in which a nested loop holds the sequence it finds under this very name.
    fn held_slot(&self, name: &Expr) -> Option<usize> {
        let position = self.scope.loops.iter().position(|a| *a == addr(name))?;
        Some(self.seqs.len().saturating_add(self.scope.shape.slots()).saturating_add(position))
    }
}

fn line_span(builder: &mut FunctionBuilder, scope: &Scope, slot: usize) -> Option<LineSpan> {
    if scope.shape != Shape::Lines {
        return None;
    }
    let key = scope.lines.iter().copied().next()?;
    Some(LineSpan {
        key,
        slot,
        start: builder.declare_var(types::I64),
        bytes: builder.declare_var(types::I64),
        chars: builder.declare_var(types::I64),
        bound: builder.declare_var(types::I64),
    })
}

/// Takes the next of the slots the root's sequences are in.
const fn next_slot(slot: &mut usize) -> usize {
    let next = slot.saturating_add(1);
    std::mem::replace(slot, next)
}

/// A native function: `fn(ctx, left, args...) -> ret`, which may call others `left` levels deep. Less than
/// 0 is beyond the interpreter's recursion limit.
pub fn function(mut builder: FunctionBuilder, sh: Shared, plan: &Plan) -> Res<()> {
    let ret = plan.scope.ret.ok_or(Reject)?;
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let params = builder.block_params(entry).to_vec();
    let [ctx, left, args @ ..] = params.as_slice() else { return Err(Reject) };
    let (ctx, left) = (*ctx, *left);
    let def = i64::try_from(super::expose(&*plan.def)).map_err(|_| Reject)?;
    let mut emitter = Emitter::new(builder, sh, &plan.scope, ctx, Mode::Func { ret, params: plan.sig.len(), left });
    for (i, (&arg, param)) in (0u32..).zip(args.iter().zip(&plan.sig)) {
        let ty = match param {
            Param::Num(ty) => ty,
            Param::Seq(seq) => {
                emitter.receive(arg, (false, i), *seq)?;
                continue;
            }
        };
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
    emitter.line = plan.def.body.first().map_or(0, line_of);
    let deep = emitter.builder.ins().icmp_imm_s(IntCC::SignedLessThan, left, 0);
    emitter.fail_if(deep, 1)?;
    emitter.block(&plan.def.body)?;
    if ret == Ty::Maybe {
        let none = emitter.constant(&Value::None)?;
        emitter.ret(none)?;
    }
    emitter.zero_return(ret);
    emitter.builder.switch_to_block(emitter.err);
    let line = emitter.builder.use_var(emitter.line_var);
    let def_v = emitter.builder.ins().iconst(types::I64, def);
    emitter.helper(field::UNWIND, &[def_v, line])?;
    emitter.zero_return(ret);
    emitter.finish();
    Ok(())
}

/// The line to report for an error in `stmt`, negative when its statement spans several.
fn line_of(stmt: &Stmt) -> i64 {
    let line = i64::from(stmt.line);
    if stmt.spans { line.saturating_neg() } else { line }
}

/// Calls the native function `callee` with arguments from an array: `fn(ctx, args) -> bits`.
pub fn trampoline(
    mut builder: FunctionBuilder,
    target: TargetFrontendConfig,
    callee: FuncRef,
    sig: &[Param],
    ret: Ty,
) -> Res<()> {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let params = builder.block_params(entry).to_vec();
    let (&ctx, &args) = (params.first().ok_or(Reject)?, params.get(1).ok_or(Reject)?);
    let left = builder.ins().load(types::I64, MemFlagsData::trusted(), ctx, field::LIMIT);
    let left = builder.ins().iadd_imm_s(left, -1);
    let mut values = vec![ctx, left];
    for (i, param) in sig.iter().enumerate() {
        let offset = i32::try_from(i.saturating_mul(8)).map_err(|_| Reject)?;
        values.push(builder.ins().load(passed(*param), MemFlagsData::trusted(), args, offset));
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
        let count = seqs.len().saturating_add(scope.shape.slots()).saturating_add(scope.loops.len());
        let cells = (0..count)
            .map(|_| Cells {
                cell: builder.declare_var(types::I64),
                data: builder.declare_var(types::I64),
                len: builder.declare_var(types::I64),
            })
            .collect();
        let line_var = builder.declare_var(types::I64);
        let err = builder.create_block();
        let spans = line_span(&mut builder, scope, seqs.len());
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
            last: err,
            bail: None,
            resumes: false,
            clean: false,
            calls: Calls::Nothing,
            retries: Vec::new(),
            track: Vec::new(),
            unpacks: !scope.kept.is_empty(),
            line_var,
            leaving: None,
            line: 0,
            sigs: HashMap::new(),
            mode,
            levels: Vec::new(),
            spans,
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
        self.give_up();
        self.catch();
    }

    /// Notes that native code may not be able to go on here.
    fn give_up(&self) {
        self.scope.stuck.set(self.scope.stuck.get() || !self.clean);
    }

    fn catch(&mut self) {
        let err = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, field::ERR);
        let failed = self.failed();
        let ok = self.builder.create_block();
        // What follows a call of a helper that hardly ever runs hardly ever runs.
        if self.builder.current_block().is_some_and(|block| self.builder.func.layout.is_cold(block)) {
            self.builder.set_cold_block(ok);
        }
        self.builder.ins().brif(err, failed, &[], ok, &[]);
        self.builder.switch_to_block(ok);
    }

    /// A block that leaves with an error in the current line. It is off the path of code that goes on,
    /// which has no use for the line.
    fn failed(&mut self) -> Block {
        if let Some((block, err, line)) = self.leaving
            && (err, line) == (self.err, self.line)
        {
            return block;
        }
        let current = self.builder.current_block();
        let block = self.builder.create_block();
        self.builder.set_cold_block(block);
        self.builder.switch_to_block(block);
        let line = self.int(self.line);
        self.builder.def_var(self.line_var, line);
        self.builder.ins().jump(self.err, &[]);
        if let Some(current) = current {
            self.builder.switch_to_block(current);
        }
        self.leaving = Some((block, self.err, self.line));
        block
    }

    /// How many levels deep functions may call each other from here.
    fn levels_left(&mut self) -> Cv {
        if let Mode::Func { left, .. } = self.mode { left } else { self.word_of(field::LIMIT) }
    }

    fn fail_if(&mut self, cond: Cv, code: i64) -> Res<()> {
        if matches!(code, 0 | 1 | 4) {
            self.give_up();
        }
        let bad = self.builder.create_block();
        self.builder.set_cold_block(bad);
        let ok = self.builder.create_block();
        self.builder.ins().brif(cond, bad, &[], ok, &[]);
        self.builder.switch_to_block(bad);
        let code = self.builder.ins().iconst(types::I64, code);
        self.helper(field::FAIL, &[code])?;
        let line = self.builder.ins().iconst(types::I64, self.line);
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

    /// Reads region variables back from the shared array: on entry, after callouts that assign any,
    /// and after all of them at module level.
    fn reload(&mut self, always: bool) {
        let Mode::Loop { vars, order, module_level, .. } = &self.mode else { return };
        if !always && !*module_level {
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
        let base = self.order_len().saturating_mul(2);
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
        let Binding::Outer(var) = binding(&self.levels, name.var.get())? else { return Err(Reject) };
        let key = seq_key(var).ok_or(Reject)?;
        let slot = self.seqs.iter().position(|(k, _)| *k == key).ok_or(Reject)?;
        Ok((self.seqs.get(slot).ok_or(Reject)?.1, slot))
    }

    fn list(&self, target: &Expr) -> Res<(Ty, usize)> {
        match self.slot_of(target)? {
            (Seq::List(ty), slot) => Ok((ty, slot)),
            _ => Err(Reject),
        }
    }

    /// Fails as "sequence changed" when a slot holds no fitting sequence (cell 0).
    fn present(&mut self, slot: usize) -> Res<()> {
        // A function's are arguments, which are what it was compiled for.
        if matches!(self.mode, Mode::Func { .. }) {
            return Ok(());
        }
        let cell = self.cell(slot, |c| c.cell)?;
        let gone = self.builder.ins().icmp_imm_s(IntCC::Equal, cell, 0);
        self.fail_if(gone, 4)
    }

    fn index(&mut self, at: &Expr) -> Res<Cv> {
        let i = self.expr(at)?;
        if i.ty.int_like() { Ok(i.v) } else { Err(Reject) }
    }

    /// Where the sequence in `slot` is now.
    fn place_in(&mut self, slot: usize) -> Res<Place> {
        let (cell, data) = (self.cell(slot, |c| c.cell)?, self.cell(slot, |c| c.data)?);
        Ok(Place { cell, data, len: self.cell(slot, |c| c.len)? })
    }

    /// `rows[at]`: what it is and where. Anything else than a row of that kind is an error.
    fn row(&mut self, target: &Expr) -> Res<(Row, Place)> {
        let Expr::Sub(rows, at) = target else { return Err(Reject) };
        let (Seq::Rows(row), slot) = self.slot_of(rows)? else { return Err(Reject) };
        let i = self.index(at)?;
        let rows = self.place_in(slot)?;
        let (other, join) = (self.builder.create_block(), self.builder.create_block());
        self.builder.set_cold_block(other);
        let load =
            |this: &mut Self, from: Cv, at: i32| this.builder.ins().load(types::I64, MemFlagsData::trusted(), from, at);
        let place = if matches!(row, Row::List(_)) {
            let [cell, data, len] = layout::list().ok_or(Reject)?;
            let at = self.element_at(rows, i, layout::LIST, other);
            let row = load(self, at, layout::PAYLOAD);
            let cell = self.builder.ins().iadd_imm_s(row, i64::from(cell));
            Place { cell, data: load(self, row, data), len: load(self, row, len) }
        } else {
            let at = self.element_at(rows, i, layout::TEXT, other);
            let row = load(self, at, layout::PAYLOAD);
            let known = self.builder.ins().uload32(MemFlagsData::trusted(), row, layout::KNOWN);
            let ascii = self.builder.ins().band_imm_u(known, i64::from(ASCII));
            let fits = self.builder.create_block();
            self.builder.ins().brif(ascii, fits, &[], other, &[]);
            self.builder.switch_to_block(fits);
            let data = self.builder.ins().iadd_imm_s(row, i64::from(layout::ITEMS));
            Place { cell: row, data, len: load(self, row, layout::LEN) }
        };
        self.builder.ins().jump(join, &[]);
        self.builder.set_cold_block(other);
        self.builder.switch_to_block(other);
        // Nothing in a list has this type, so the helper always leaves an error.
        let none = self.int(tag(Ty::Maybe));
        self.helper(field::LIST_GET, &[rows.cell, i, none])?;
        self.give_up();
        let line = self.int(self.line);
        self.builder.def_var(self.line_var, line);
        self.builder.ins().jump(self.err, &[]);
        self.builder.switch_to_block(join);
        Ok((row, place))
    }

    /// The type of the elements of a list or a row, and where they are.
    fn items_of(&mut self, target: &Expr) -> Res<(Ty, Place)> {
        if let Expr::Sub(..) = target {
            let (Row::List(ty), place) = self.row(target)? else { return Err(Reject) };
            return Ok((ty, place));
        }
        let (ty, slot) = self.list(target)?;
        Ok((ty, self.place_in(slot)?))
    }

    /// The address of element `i` of a list when it is in range and its tag is `wanted`; otherwise
    /// branches to `helper_path`.
    fn element_at(&mut self, Place { data, len, .. }: Place, i: Cv, wanted: i64, helper_path: Block) -> Cv {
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
        let fits = self.builder.ins().icmp_imm_s(IntCC::Equal, tag, wanted);
        self.builder.ins().brif(fits, fast, &[], helper_path, &[]);
        self.builder.switch_to_block(fast);
        at
    }

    /// Element `i` of a list, read in place; other cases go through the helper,
    /// which raises the interpreter's errors.
    fn element(&mut self, list: Place, i: Cv, ty: Ty) -> Res<V> {
        let out = self.builder.declare_var(clif(ty));
        let (helper_path, join) = (self.builder.create_block(), self.builder.create_block());
        let at = self.element_at(list, i, value_tag(ty), helper_path);
        let v = self.payload(at, layout::PAYLOAD, ty);
        self.builder.def_var(out, v.v);
        self.builder.ins().jump(join, &[]);
        self.builder.set_cold_block(helper_path);
        self.builder.switch_to_block(helper_path);
        let tag = self.int(tag(ty));
        let bits = self.helper(field::LIST_GET, &[list.cell, i, tag])?;
        self.check();
        let v = self.decode(bits, ty);
        self.builder.def_var(out, v.v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(V { v: self.builder.use_var(out), ty })
    }

    /// Stores `v` as element `i` of a list, in place when the old element has the
    /// same type (so nothing needs dropping).
    fn set_element(&mut self, list: Place, i: Cv, v: V) -> Res<()> {
        let (helper_path, join) = (self.builder.create_block(), self.builder.create_block());
        let at = self.element_at(list, i, value_tag(v.ty), helper_path);
        let undone = matches!(self.mode, Mode::Func { .. });
        if undone {
            self.log(at)?;
        }
        if v.ty == Ty::Bool {
            self.builder.ins().istore8(MemFlagsData::trusted(), v.v, at, layout::PAYLOAD);
        } else {
            self.builder.ins().store(MemFlagsData::trusted(), v.v, at, layout::PAYLOAD);
        }
        self.builder.ins().jump(join, &[]);
        self.builder.set_cold_block(helper_path);
        self.builder.switch_to_block(helper_path);
        // No item is set to this type: only an index out of range is an error for the program then.
        let ty = if undone { Ty::Maybe } else { v.ty };
        let (tag, bits) = (self.int(tag(ty)), self.bits(v));
        self.helper(field::LIST_SET, &[list.cell, i, tag, bits])?;
        self.check();
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        self.commit();
        Ok(())
    }

    /// Notes what the item at `at` is before a function changes it. If compiled code has to give up,
    /// that is undone, and the interpreter starts again with the statement that led to the call.
    fn log(&mut self, at: Cv) -> Res<()> {
        let (full, ready) = (self.builder.create_block(), self.builder.create_block());
        self.builder.set_cold_block(full);
        let next = self.word_of(field::LOG_AT);
        let place = self.var(next);
        let end = self.word_of(field::LOG_END);
        let more = self.builder.ins().icmp(IntCC::NotEqual, next, end);
        self.builder.ins().brif(more, ready, &[], full, &[]);
        self.builder.switch_to_block(full);
        self.helper(field::LOG, &[])?;
        self.check();
        let next = self.word_of(field::LOG_AT);
        self.builder.def_var(place, next);
        self.builder.ins().jump(ready, &[]);
        self.builder.switch_to_block(ready);
        let next = self.builder.use_var(place);
        let old = self.builder.ins().load(types::I64, MemFlagsData::trusted(), at, layout::PAYLOAD);
        self.builder.ins().store(MemFlagsData::trusted(), at, next, 0);
        self.builder.ins().store(MemFlagsData::trusted(), old, next, 8);
        let next = self.builder.ins().iadd_imm_s(next, 16);
        self.builder.ins().store(MemFlagsData::trusted(), next, self.ctx, field::LOG_AT);
        Ok(())
    }

    /// A word of the context.
    fn word_of(&mut self, field: i32) -> Cv {
        self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, field)
    }

    /// What the functions that evaluating these expressions calls may do.
    fn passes<'e>(&self, all: impl IntoIterator<Item = &'e Expr>) -> Calls {
        let Scope { passes, inlined, created, .. } = self.scope;
        let mut found = false;
        for e in all {
            visit(e, &mut |e| {
                if let Expr::Call(f, ..) = e {
                    let at = addr(e);
                    // The functions that are part of the region may call others.
                    let within = inlined.contains_key(&at) || created.contains_key(&at);
                    found |= passes.contains(&addr(&**f)) || within && !passes.is_empty();
                }
            });
        }
        if found { Calls::Logged } else { Calls::Nothing }
    }

    /// The same for a statement, without those in it.
    fn stmt_calls(&self, s: &Stmt) -> Calls {
        match &s.kind {
            StmtKind::Expr(e)
            | StmtKind::Return(Some(e))
            | StmtKind::Assert(e, ..)
            | StmtKind::For(_, e, ..)
            | StmtKind::If(e, ..)
            | StmtKind::While(e, ..) => self.passes([e]),
            StmtKind::Assign(targets, value) => self.passes(targets.iter().chain([value])),
            StmtKind::AugAssign(target, _, value) | StmtKind::AnnAssign(target, Some(value), _) => {
                self.passes([target, value])
            }
            StmtKind::Del(targets) => self.passes(targets),
            _ => Calls::Nothing,
        }
    }

    /// Starts the log anew: compiled code does not go back to before this point.
    fn start_log(&mut self) {
        let start = self.word_of(field::LOG_START);
        self.builder.ins().store(MemFlagsData::trusted(), start, self.ctx, field::LOG_AT);
    }

    /// Has a function's list or string where the code for sequences looks for it.
    fn receive(&mut self, arg: Cv, key: Key, seq: Seq) -> Res<()> {
        let slot = self.seqs.iter().position(|known| *known == (key, seq)).ok_or(Reject)?;
        let cells = *self.cells.get(slot).ok_or(Reject)?;
        let load = |this: &mut Self, at: i32| this.builder.ins().load(types::I64, MemFlagsData::trusted(), arg, at);
        let (cell, data, len) = if seq == Seq::Str {
            (arg, self.builder.ins().iadd_imm_s(arg, i64::from(layout::ITEMS)), load(self, layout::LEN))
        } else {
            let [cell, data, len] = layout::list().ok_or(Reject)?;
            (self.builder.ins().iadd_imm_s(arg, i64::from(cell)), load(self, data), load(self, len))
        };
        for (var, value) in [(cells.cell, cell), (cells.data, data), (cells.len, len)] {
            self.builder.def_var(var, value);
        }
        Ok(())
    }

    /// An argument for a function: the address of a list or string, or a number.
    fn param(&mut self, e: &Expr) -> Res<(Cv, Param)> {
        let (seq, cell) = match (e, self.slot_of(e)) {
            (Expr::Name(_), Ok((seq @ (Seq::List(_) | Seq::Rows(_)), slot))) => {
                self.present(slot)?;
                (seq, self.cell(slot, |c| c.cell)?)
            }
            (Expr::Name(_), Ok((Seq::Str, slot))) => {
                self.present(slot)?;
                let data = self.cell(slot, |c| c.data)?;
                let text = self.builder.ins().iadd_imm_s(data, i64::from(layout::ITEMS).saturating_neg());
                return Ok((text, Param::Seq(Seq::Str)));
            }
            (Expr::Sub(rows, _), _) if matches!(self.slot_of(rows), Ok((Seq::Rows(_), _))) => match self.row(e)? {
                (Row::List(ty), place) => (Seq::List(ty), place.cell),
                (Row::Str, place) => return Ok((place.cell, Param::Seq(Seq::Str))),
            },
            _ => return self.expr(e).map(|v| (v.v, Param::Num(v.ty))),
        };
        let [offset, ..] = layout::list().ok_or(Reject)?;
        Ok((self.builder.ins().iadd_imm_s(cell, i64::from(offset).saturating_neg()), Param::Seq(seq)))
    }

    fn list_get(&mut self, target: &Expr, at: &Expr) -> Res<V> {
        let (ty, list) = self.items_of(target)?;
        let i = self.index(at)?;
        self.element(list, i, ty)
    }

    fn list_set(&mut self, target: &Expr, at: &Expr, v: V) -> Res<()> {
        let (ty, list) = self.items_of(target)?;
        if ty != v.ty {
            return Err(Reject);
        }
        let i = self.index(at)?;
        self.set_element(list, i, v)
    }

    /// Whether `target` is an ASCII string that is indexed by byte.
    fn holds_chars(&self, target: &Expr) -> bool {
        match target {
            Expr::Sub(rows, _) => matches!(self.slot_of(rows), Ok((Seq::Rows(Row::Str), _))),
            _ => matches!(self.slot_of(target), Ok((Seq::Str, _))),
        }
    }

    /// A one-character string as its code point: an indexed ASCII string, read inline.
    fn char_at(&mut self, target: &Expr, at: &Expr) -> Res<V> {
        let Place { data: base, len, .. } = if let Expr::Sub(..) = target {
            self.row(target)?.1
        } else {
            let (Seq::Str, slot) = self.slot_of(target)? else { return Err(Reject) };
            self.place_in(slot)?
        };
        let i = self.index(at)?;
        let wrapped = self.builder.ins().iadd(i, len);
        let negative = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, i, 0);
        let i = self.builder.ins().select(negative, wrapped, i);
        let outside = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
        let (bad, ok) = (self.builder.create_block(), self.builder.create_block());
        self.builder.set_cold_block(bad);
        self.builder.ins().brif(outside, bad, &[], ok, &[]);
        self.builder.switch_to_block(bad);
        self.give_up();
        // A variable that no longer holds an ASCII string reads as address 0.
        let gone = self.builder.ins().icmp_imm_s(IntCC::Equal, base, 0);
        let (changed, range) = (self.int(4), self.int(3));
        let code = self.builder.ins().select(gone, changed, range);
        self.helper(field::FAIL, &[code])?;
        let line = self.int(self.line);
        self.builder.def_var(self.line_var, line);
        self.builder.ins().jump(self.err, &[]);
        self.builder.switch_to_block(ok);
        let addr = self.builder.ins().iadd(base, i);
        Ok(V { v: self.builder.ins().uload8(types::I64, MemFlagsData::trusted(), addr, 0), ty: Ty::Char })
    }

    /// A comparison operand, which may also be a constant character that is not ASCII.
    fn operand(&mut self, e: &Expr) -> Res<V> {
        match e {
            Expr::Const(Value::Str(s)) if let Some(c) = s.chars().next() => {
                Ok(V { v: self.int(i64::from(u32::from(c))), ty: Ty::Char })
            }
            _ => self.expr(e),
        }
    }

    /// A constant that a region can hold.
    fn constant(&mut self, value: &Value) -> Res<V> {
        let ty = const_ty(value)?;
        let v = if let Value::Float(x) = value {
            self.builder.ins().f64const(*x)
        } else {
            self.int(super::to_bits(value).0)
        };
        Ok(V { v, ty })
    }

    /// `x in container` or `x is None`, where `x` is a string of at most one character.
    fn lookup(&mut self, x: &Expr, op: CmpOp, other: &Expr) -> Res<Cv> {
        if matches!(op, CmpOp::In | CmpOp::NotIn)
            && let Expr::Const(Value::Str(needle)) = x
            && let Expr::Name(name) = other
            && self.is_line(name)
        {
            let found = self.line_probe(needle, 4)?;
            return Ok(if op == CmpOp::NotIn { self.builder.ins().icmp_imm_s(IntCC::Equal, found, 0) } else { found });
        }
        if let Some(found) = self.contained(x, op, other) {
            return found;
        }
        let x = self.expr(x)?;
        let found = if matches!(op, CmpOp::Is | CmpOp::IsNot) {
            let (code, none) = if x.ty == Ty::Maybe { (x.v, NONE) } else { (self.int(0), 1) };
            self.builder.ins().icmp_imm_s(IntCC::Equal, code, none)
        } else if let Ok((found, _)) = self.sh.world.members(other) {
            self.among(x.v, &found)
        } else {
            let (Seq::Str, slot) = self.slot_of(other)? else { return Err(Reject) };
            self.present(slot)?;
            let (data, len) = (self.cell(slot, |c| c.data)?, self.cell(slot, |c| c.len)?);
            let found = self.helper(field::FIND, &[data, len, x.v])?;
            self.builder.ins().icmp_imm_s(IntCC::NotEqual, found, 0)
        };
        Ok(if matches!(op, CmpOp::NotIn | CmpOp::IsNot) {
            self.builder.ins().icmp_imm_s(IntCC::Equal, found, 0)
        } else {
            found
        })
    }

    /// Whether the character `code` is one of `members`.
    fn among(&mut self, code: Cv, members: &Members) -> Cv {
        let chars = members.chars;
        let (low, high) = (chars.trailing_zeros(), 128_u32.saturating_sub(chars.leading_zeros()));
        let width = high.saturating_sub(low);
        let mut found = if chars == 0 {
            self.builder.ins().iconst(types::I8, 0)
        } else {
            let from = self.builder.ins().iadd_imm_s(code, i64::from(low).saturating_neg());
            // Codes that stand for no character are negative, so they are out of range as well.
            let inside = self.builder.ins().icmp_imm_u(IntCC::UnsignedLessThan, from, i64::from(width));
            if chars.count_ones() == width {
                inside
            } else {
                let [lower, upper] = [chars >> low, chars >> low >> 64].map(|bits| {
                    i64::from_le_bytes(u64::try_from(bits & u128::from(u64::MAX)).unwrap_or(0).to_le_bytes())
                });
                let mut bits = self.int(lower);
                if width > 64 {
                    let upper = self.int(upper);
                    let second = self.builder.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, from, 64);
                    bits = self.builder.ins().select(second, upper, bits);
                }
                // The shift takes the count modulo 64.
                let bit = self.builder.ins().ushr(bits, from);
                let bit = self.builder.ins().band_imm_u(bit, 1);
                let bit = self.builder.ins().ireduce(types::I8, bit);
                self.builder.ins().band(inside, bit)
            }
        };
        if members.empty {
            let empty = self.builder.ins().icmp_imm_s(IntCC::Equal, code, EMPTY);
            found = self.builder.ins().bor(found, empty);
        }
        found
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

    fn load(&mut self, name: &Name) -> Res<V> {
        let var = match binding(&self.levels, name.var.get())? {
            Binding::Item(Loaded::Num(item)) => return Ok(item),
            Binding::Item(Loaded::At(_) | Loaded::Line { .. }) => return Err(Reject),
            Binding::Outer(var) => var,
        };
        let Some(key) = self.key_of(var) else {
            let Var::Global(slot) = var else { return Err(Reject) };
            let value = self.sh.world.constant(slot).ok_or(Reject)?.clone();
            return self.constant(&value);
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
        if !slot.ty.takes(v.ty) {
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
        self.line = line_of(s);
        if !self.resumes {
            return self.run(s);
        }
        let outer = (self.err, self.clean, self.calls);
        // A test starts the log itself, each time around in a loop.
        let test = matches!(s.kind, StmtKind::If(..) | StmtKind::While(..));
        self.calls = self.stmt_calls(s);
        (self.err, self.clean) = (self.retry(Some(2), addr(s))?, true);
        if self.calls == Calls::Logged && !test {
            self.start_log();
        }
        self.run(s)?;
        (self.err, self.clean, self.calls) = outer;
        Ok(())
    }

    fn run(&mut self, s: &Stmt) -> Res<()> {
        if self.leaves() || !self.risky(s) {
            return self.native(s);
        }
        self.secure(
            |this| this.native(s),
            |this, ()| {
                if let StmtKind::Return(Some(value)) = &s.kind {
                    this.callout_return(value)
                } else {
                    this.callout_stmt(s)
                }
            },
        )
    }

    /// Whether the interpreter had better take over where native code cannot go on. In a nested loop
    /// it runs one statement at a time instead, so as not to be left with the rest of that loop.
    const fn leaves(&self) -> bool {
        self.clean && self.loops.len() < 2
    }

    /// Returns what the interpreter makes of `value`.
    fn callout_return(&mut self, value: &Expr) -> Res<()> {
        super::expose(value);
        self.callout(addr(value), RETURNED)?;
        let tag = self.int(RETURNED);
        self.builder.ins().store(MemFlagsData::trusted(), tag, self.ctx, field::RET_TAG);
        self.return_from_loop()
    }

    fn native(&mut self, s: &Stmt) -> Res<()> {
        match &s.kind {
            StmtKind::Assign(targets, value) => self.assign(s, targets, value),
            StmtKind::AugAssign(Expr::Name(name), op, value) if !self.scope.callouts.contains(&addr(s)) => {
                let a = self.load(name)?;
                let b = self.expr(value)?;
                let v = self.binop(*op, a, b, value)?;
                self.store(name, v)
            }
            StmtKind::AugAssign(target @ (Expr::Attr(..) | Expr::Sub(..)), op, value)
                if self.attribute(target).is_some() && !self.scope.callouts.contains(&addr(s)) =>
            {
                self.aug_attribute(target, *op, value)
            }
            StmtKind::AugAssign(Expr::Sub(seq, at), op, value) => self.aug_element(s, (seq, at), *op, value),
            StmtKind::AnnAssign(_, Some(_), _) if self.scope.callouts.contains(&addr(s)) => self.callout_stmt(s),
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
            StmtKind::For(target, iter, body, orelse) => self.nested_for(s, (target, iter), (body, orelse)),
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
            StmtKind::Return(None) => {
                let none = self.constant(&Value::None)?;
                self.ret(none)
            }
            StmtKind::Return(Some(value)) if self.scope.callouts.contains(&addr(s)) => self.callout_return(value),
            StmtKind::Assert(..) if self.sh.world.interp.optimize => Ok(()),
            StmtKind::Assert(cond, ..) if !self.scope.callouts.contains(&addr(s)) => {
                let c = self.cond(cond)?;
                let (failed, fine) = (self.builder.create_block(), self.builder.create_block());
                self.builder.set_cold_block(failed);
                self.builder.ins().brif(c, fine, &[], failed, &[]);
                self.builder.switch_to_block(failed);
                // Finds the condition false again and raises the error.
                let outer = (self.err, self.clean);
                self.callout_stmt(s)?;
                (self.err, self.clean) = outer;
                self.builder.ins().jump(fine, &[]);
                self.builder.switch_to_block(fine);
                Ok(())
            }
            StmtKind::Return(Some(value)) => {
                let v = self.expr(value)?;
                self.ret(v)
            }
            StmtKind::Expr(call @ Expr::Call(..)) if !self.scope.callouts.contains(&addr(s)) => {
                if act(call).is_some() {
                    self.act(call)
                } else if let Some(inlined) = self.inlined(call) {
                    self.inline(call, &inlined).map(drop)
                } else {
                    self.expr(call).map(drop)
                }
            }
            StmtKind::Del(targets) if !self.scope.callouts.contains(&addr(s)) => match targets.as_slice() {
                [Expr::Sub(dict, key)] => self.table_del(dict, key),
                _ => Err(Reject),
            },
            StmtKind::Expr(_)
            | StmtKind::AugAssign(..)
            | StmtKind::Raise(..)
            | StmtKind::Assert(..)
            | StmtKind::Del(_) => self.callout_stmt(s),
            _ => Err(Reject),
        }
    }

    fn assign(&mut self, s: &Stmt, targets: &[Expr], value: &Expr) -> Res<()> {
        if let Some(key) = self.fresh_list(s) {
            return self.keep(key, value);
        }
        if self.scope.callouts.contains(&addr(s)) {
            return self.callout_stmt(s);
        }
        if self.scope.picks.contains(&addr(s)) {
            return self.pick_row(s, targets, value);
        }
        if let [Expr::Name(name)] = targets
            && let Some(key) = self.key(name).filter(|key| self.scope.kept.contains(key))
        {
            return if self.relied_on(key) { self.callout_stmt(s) } else { self.keep(key, value) };
        }
        if let [Expr::Tuple(names)] = targets
            && self.scope.unpacks.contains(&addr(s))
        {
            return self.unpack(s, names, value);
        }
        if let ([Expr::Tuple(names)], Expr::Tuple(values)) = (targets, value)
            && names.len() == values.len()
        {
            let values = values.iter().map(|v| self.expr(v)).collect::<Res<Vec<_>>>()?;
            return self.settle(names, values);
        }
        if let [target] = targets
            && self.attribute(target).is_some()
        {
            return self.set_attribute(target, value);
        }
        if let [Expr::Sub(dict, key)] = targets
            && self.is_table(dict)
        {
            return self.table_set(dict, key, value);
        }
        if targets.iter().any(|t| matches!(t, Expr::Sub(..))) {
            let v = self.expr(value)?;
            return targets.iter().try_for_each(|target| match target {
                Expr::Name(n) => {
                    self.commit();
                    self.store(n, v)
                }
                Expr::Sub(seq, at) => self.list_set(seq, at, v),
                _ => Err(Reject),
            });
        }
        if !targets.iter().all(|t| matches!(t, Expr::Name(_))) {
            return self.callout_stmt(s);
        }
        let v = if let Some(popped) = self.popped(value) { popped? } else { self.expr(value)? };
        targets.iter().try_for_each(|t| if let Expr::Name(n) = t { self.store(n, v) } else { Err(Reject) })
    }

    /// Gives variables and items of lists their values, from the first to the last. Everything that
    /// could make the interpreter start again comes before that. Only an index out of range is left.
    fn settle(&mut self, targets: &[Expr], values: Vec<V>) -> Res<()> {
        let mut places = Vec::with_capacity(targets.len());
        for target in targets {
            places.push(if let Expr::Sub(list, at) = target {
                let (ty, slot) = self.list(list)?;
                self.present(slot)?;
                Some((ty, self.index(at)?, self.place_in(slot)?))
            } else {
                None
            });
        }
        let state = (self.err, self.clean);
        for ((target, place), v) in targets.iter().zip(places).zip(values) {
            match (target, place) {
                (Expr::Name(name), None) => self.store(name, v)?,
                (_, Some((ty, i, list))) if ty == v.ty => {
                    self.set_element(list, i, v)?;
                    (self.err, self.clean) = state;
                }
                _ => return Err(Reject),
            }
        }
        if targets.iter().any(|target| matches!(target, Expr::Sub(..))) {
            self.commit();
        }
        Ok(())
    }

    /// `seq[at] op= value` on a list, read and written in place.
    fn aug_element(&mut self, s: &Stmt, (seq, at): (&Expr, &Expr), op: BinOp, value: &Expr) -> Res<()> {
        if self.scope.callouts.contains(&addr(s)) {
            return self.callout_stmt(s);
        }
        if self.is_table(seq) {
            return self.aug_table((seq, at), op, value);
        }
        let (ty, list) = self.items_of(seq)?;
        let i = self.index(at)?;
        let old = self.element(list, i, ty)?;
        let b = self.expr(value)?;
        let v = self.binop(op, old, b, value)?;
        if v.ty != ty {
            return Err(Reject);
        }
        // Evaluating `value` can have moved the items of a list in a variable, but no row's.
        let list = if matches!(seq, Expr::Name(_)) { self.items_of(seq)?.1 } else { list };
        self.set_element(list, i, v)
    }

    fn ret(&mut self, v: V) -> Res<()> {
        match self.mode {
            Mode::Func { ret, .. } => {
                if !ret.takes(v.ty) {
                    return Err(Reject);
                }
                self.builder.ins().return_(&[v.v]);
                let dead = self.builder.create_block();
                self.builder.switch_to_block(dead);
            }
            Mode::Loop { .. } => {
                let tag = self.int(tag(v.ty));
                let bits = self.bits(v);
                self.builder.ins().store(MemFlagsData::trusted(), tag, self.ctx, field::RET_TAG);
                self.builder.ins().store(MemFlagsData::trusted(), bits, self.ctx, field::RET_BITS);
                self.return_from_loop()?;
            }
        }
        Ok(())
    }

    /// Ends the region with a `return` of the value in the context.
    fn return_from_loop(&mut self) -> Res<()> {
        self.leave(2)?;
        let dead = self.builder.create_block();
        self.builder.switch_to_block(dead);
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
        let over = self.builder.ins().icmp_imm_s(IntCC::Equal, c, 0);
        self.builder.ins().brif(over, other, &[], inner, &[]);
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

    /// The bounds of `range(args)`, failing on a zero step.
    fn range(&mut self, args: &[Arg]) -> Res<Range> {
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
        Ok(Range { start, end, step, const_step })
    }

    /// Whether a range loop at `i` has items left.
    fn range_active(&mut self, range: &Range, i: Cv) -> Cv {
        let Range { end, step, const_step, .. } = *range;
        match const_step {
            Some(s) if s > 0 => self.builder.ins().icmp(IntCC::SignedLessThan, i, end),
            Some(_) => self.builder.ins().icmp(IntCC::SignedGreaterThan, i, end),
            None => {
                let up = self.builder.ins().icmp_imm_s(IntCC::SignedGreaterThan, step, 0);
                let lt = self.builder.ins().icmp(IntCC::SignedLessThan, i, end);
                let gt = self.builder.ins().icmp(IntCC::SignedGreaterThan, i, end);
                self.builder.ins().select(up, lt, gt)
            }
        }
    }

    fn for_loop(
        &mut self,
        target: &Expr,
        source: &Source,
        bail: Option<Block>,
        (body, orelse): (&[Stmt], &[Stmt]),
    ) -> Res<()> {
        let after = self.builder.create_block();
        let publishing = matches!(source, Source::Lines(..));
        let broke = publishing.then(|| self.builder.create_block());
        if publishing && let Some(span) = self.spans {
            let zero = self.int(0);
            self.builder.def_var(span.bound, zero);
            self.builder.def_var(span.start, zero);
            self.builder.def_var(span.bytes, zero);
            self.builder.def_var(span.chars, zero);
        }
        self.each(source, bail, |this, item, next| {
            this.bind(target, item)?;
            this.loops.push((next, broke.unwrap_or(after)));
            this.block(body)?;
            this.loops.pop();
            Ok(())
        })?;
        if publishing {
            self.publish_line()?;
        }
        self.block(orelse)?;
        self.builder.ins().jump(after, &[]);
        if let Some(broke) = broke {
            self.builder.switch_to_block(broke);
            self.publish_line()?;
            self.builder.ins().jump(after, &[]);
        }
        self.builder.switch_to_block(after);
        Ok(())
    }

    /// Writes the current line into its frame slot when the loop has bound one.
    fn publish_line(&mut self) -> Res<()> {
        let Some(span) = self.spans else { return Ok(()) };
        let (skip, write) = (self.builder.create_block(), self.builder.create_block());
        let bound = self.builder.use_var(span.bound);
        let missing = self.builder.ins().icmp_imm_s(IntCC::Equal, bound, 0);
        self.builder.ins().brif(missing, skip, &[], write, &[]);
        self.builder.switch_to_block(write);
        let (start, bytes) = (self.builder.use_var(span.start), self.builder.use_var(span.bytes));
        let packed = self.pack_span(start, bytes)?;
        let dest = self.int(i64::from(span.key.1).saturating_mul(2).saturating_add(i64::from(span.key.0)));
        let slot = self.int(i64::try_from(span.slot).map_err(|_| Reject)?);
        let mode = self.int(1);
        self.helper(field::SPAN, &[slot, packed, dest, mode])?;
        self.builder.ins().jump(skip, &[]);
        self.builder.switch_to_block(skip);
        Ok(())
    }

    /// `start` in the high 32 bits and `bytes` in the low 32.
    fn pack_span(&mut self, start: Cv, bytes: Cv) -> Res<Cv> {
        let limit = self.int(0xffff_ffff);
        let wide = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, start, limit);
        let wide_bytes = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, bytes, limit);
        let either = self.builder.ins().bor(wide, wide_bytes);
        self.unless(either, self.bail, 4)?;
        let shifted = self.builder.ins().ishl_imm_u(start, 32);
        let low = self.builder.ins().band(bytes, limit);
        Ok(self.builder.ins().bor(shifted, low))
    }

    /// Assigns a loop's item to its target. A value that is no number goes to the interpreter's
    /// slot.
    fn bind(&mut self, target: &Expr, item: Item<Loaded>) -> Res<()> {
        targets(target, item, &mut |name, item| match item {
            Loaded::Num(v) => self.store(name, v),
            Loaded::Line { start, bytes, chars } => {
                let Some(span) = self.spans else { return Err(Reject) };
                self.builder.def_var(span.start, start);
                self.builder.def_var(span.bytes, bytes);
                self.builder.def_var(span.chars, chars);
                let bound = self.int(1);
                self.builder.def_var(span.bound, bound);
                let _ = name;
                Ok(())
            }
            Loaded::At(at) => {
                let (global, slot) = self.key(name).ok_or(Reject)?;
                if let Some(seq) = self.seqs.iter().position(|(key, _)| *key == (global, slot)) {
                    return self.pick(at, (global, slot), seq);
                }
                let (global, slot) = (self.int(i64::from(global)), self.int(i64::from(slot)));
                self.helper(field::KEEP, &[at, global, slot]).map(drop)
            }
        })
    }

    fn callout(&mut self, at: usize, kind_of: i64) -> Res<Cv> {
        let Mode::Loop { vars, .. } = self.mode else { return Err(Reject) };
        if let Some(span) = self.spans
            && span.key.0
        {
            self.publish_line()?;
            let zero = self.int(0);
            self.builder.def_var(span.bound, zero);
        }
        self.spill();
        let node = i64::try_from(at).map_err(|_| Reject)?;
        let rereads = kind_of == 0 && self.scope.rereads.contains(&at);
        if rereads && !self.resumes {
            return Err(Reject);
        }
        let (node, kind) = (self.int(node), self.int(if rereads { REREAD } else { kind_of }));
        let r = self.helper(field::CALLOUT, &[node, kind, vars])?;
        self.commit();
        if kind_of == 0 && self.resumes {
            self.err = self.retry(Some(3), at | AFTER)?;
        } else if kind_of == 0 && self.scope.module_level {
            self.give_up();
        }
        self.catch();
        self.err = self.last;
        self.reload(rereads);
        self.refresh_seqs()?;
        Ok(r)
    }

    fn callout_stmt(&mut self, s: &Stmt) -> Res<()> {
        super::expose(s);
        self.callout(addr(s), 0).map(|_| ())
    }

    /// A branch condition (`i8`).
    fn test(&mut self, cond: &Expr) -> Res<Cv> {
        let callout = |this: &mut Self| {
            super::expose(cond);
            let r = this.callout(addr(cond), 1)?;
            Ok(this.builder.ins().icmp_imm_s(IntCC::NotEqual, r, 0))
        };
        if self.scope.tests.contains(&addr(cond)) {
            return callout(self);
        }
        if self.resumes && self.passes([cond]) == Calls::Logged {
            self.start_log();
        }
        if self.leaves() || !self.probes(cond) {
            return self.cond(cond);
        }
        let result = self.builder.declare_var(types::I8);
        let native = |this: &mut Self| {
            let c = this.cond(cond)?;
            this.builder.def_var(result, c);
            Ok(())
        };
        self.secure(native, |this, ()| {
            let c = callout(this)?;
            this.builder.def_var(result, c);
            Ok(())
        })?;
        Ok(self.builder.use_var(result))
    }

    // ---------------------------------------------------------------- expressions

    fn truth(&mut self, v: V) -> Cv {
        if v.ty == Ty::Float {
            let zero = self.builder.ins().f64const(0.0);
            self.builder.ins().fcmp(FloatCC::NotEqual, v.v, zero)
        } else if v.ty.text() {
            self.builder.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, v.v, 0)
        } else {
            self.builder.ins().icmp_imm_s(IntCC::NotEqual, v.v, 0)
        }
    }

    fn cond(&mut self, e: &Expr) -> Res<Cv> {
        match e {
            Expr::Name(name) if self.is_line(name) => {
                let chars = self.line_chars()?;
                Ok(self.builder.ins().icmp_imm_s(IntCC::NotEqual, chars, 0))
            }
            Expr::Name(_) if let Ok((seq, slot)) = self.slot_of(e) => {
                let size = self.size(seq, slot)?;
                Ok(self.builder.ins().icmp_imm_s(IntCC::NotEqual, size, 0))
            }
            Expr::Compare(first, rest) if self.scope.wholes.contains(&addr(e)) => self.compare_whole(first, rest),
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
        if let [(op @ (CmpOp::Eq | CmpOp::Ne), other)] = rest
            && let Some(found) = self.line_eq(first, other)?
        {
            return Ok(if *op == CmpOp::Eq { found } else { self.builder.ins().icmp_imm_s(IntCC::Equal, found, 0) });
        }
        if let [(op @ (CmpOp::In | CmpOp::NotIn | CmpOp::Is | CmpOp::IsNot), other)] = rest {
            return self.lookup(first, *op, other);
        }
        let mut left = self.operand(first)?;
        let result = self.builder.declare_var(types::I8);
        let done = self.builder.create_block();
        for (i, (op, right)) in rest.iter().enumerate() {
            let right_v = self.operand(right)?;
            if !comparable(*op, left.ty, right_v.ty) {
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
        if left.ty != Ty::Float && right.ty != Ty::Float {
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
        let cc = match op {
            CmpOp::Eq => FloatCC::Equal,
            CmpOp::Ne => FloatCC::NotEqual,
            CmpOp::Lt => FloatCC::LessThan,
            CmpOp::Le => FloatCC::LessThanOrEqual,
            CmpOp::Gt => FloatCC::GreaterThan,
            CmpOp::Ge => FloatCC::GreaterThanOrEqual,
            _ => return Err(Reject),
        };
        let (lhs, rhs) = (self.float(left), self.float(right));
        let floats = self.builder.ins().fcmp(cc, lhs, rhs);
        let Some(int) = [left, right].into_iter().find(|v| v.ty != Ty::Float) else { return Ok(floats) };
        // An int compares by its exact value, which the interpreter sees to when it is large.
        let wide = self.inexact(int);
        let (slow, join) = (self.builder.create_block(), self.builder.create_block());
        let result = self.builder.append_block_param(join, types::I8);
        self.builder.ins().brif(wide, slow, &[], join, &[floats.into()]);
        self.builder.switch_to_block(slow);
        let code = CMPS.iter().position(|candidate| *candidate == op).ok_or(Reject)?;
        let code = self.int(i64::try_from(code).map_err(|_| Reject)?);
        let (left_tag, right_tag) = (self.int(tag(left.ty)), self.int(tag(right.ty)));
        let (left_bits, right_bits) = (self.bits(left), self.bits(right));
        let exact = self.helper(field::COMPARE, &[code, left_tag, left_bits, right_tag, right_bits])?;
        self.check();
        let exact = self.builder.ins().icmp_imm_s(IntCC::NotEqual, exact, 0);
        self.builder.ins().jump(join, &[exact.into()]);
        self.builder.switch_to_block(join);
        Ok(result)
    }

    fn expr(&mut self, expr: &Expr) -> Res<V> {
        match expr {
            Expr::Const(value) => self.constant(value),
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
            Expr::Attr(..) => self.number(expr),
            Expr::Sub(..) if self.attribute(expr).is_some() => self.number(expr),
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
                let ty = left.ty.join(right.ty)?;
                self.builder.def_var(result, right.v);
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                Ok(V { v: self.builder.use_var(result), ty })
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
                let ty = then_value.ty.join(else_value.ty)?;
                self.builder.def_var(result, else_value.v);
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                Ok(V { v: self.builder.use_var(result), ty })
            }
            Expr::Call(..) if let Some(inlined) = self.inlined(expr) => self.inline(expr, &inlined)?.ok_or(Reject),
            Expr::Call(callee, args, _) => self.table_get(expr).unwrap_or_else(|| self.call(callee, args)),
            Expr::Sub(target, at) => match &**target {
                Expr::Name(name) if self.sh.world.const_tuple(name).is_some() => self.tuple_get(name, at),
                _ if self.holds_chars(target) => self.char_at(target, at),
                _ if self.is_table(target) => self.table_item(target, at),
                _ => self.list_get(target, at),
            },
            _ => Err(Reject),
        }
    }

    /// Only arithmetic creates a fresh float. Loads, min/max and unary plus
    /// preserve an existing NaN's identity by passing its bits through.
    fn new_float(&mut self, v: Cv) -> Res<V> {
        let nan = self.builder.ins().fcmp(FloatCC::Unordered, v, v);
        let slow = self.builder.create_block();
        self.builder.set_cold_block(slow);
        let done = self.builder.create_block();
        let result = self.builder.append_block_param(done, types::F64);
        self.builder.ins().brif(nan, slow, &[], done, &[v.into()]);
        self.builder.switch_to_block(slow);
        let bits = self.bits(V { v, ty: Ty::Float });
        let tagged = self.helper(field::NEW_NAN, &[bits])?;
        let fresh = self.decode(tagged, Ty::Float);
        self.builder.ins().jump(done, &[fresh.v.into()]);
        self.builder.switch_to_block(done);
        Ok(V { v: result, ty: Ty::Float })
    }

    fn unary(&mut self, op: UnaryOp, x: V) -> Res<V> {
        let ty = unary_ty(op, x.ty)?;
        let v = match (op, x.ty) {
            (UnaryOp::Not, _) => {
                let c = self.truth(x);
                let c = self.builder.ins().icmp_imm_s(IntCC::Equal, c, 0);
                self.builder.ins().uextend(types::I64, c)
            }
            (UnaryOp::Neg, Ty::Float) => {
                let value = self.builder.ins().fneg(x.v);
                return self.new_float(value);
            }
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
        let op = OPS.iter().position(|candidate| *candidate == op).ok_or(Reject)?;
        let code = [i64::try_from(op).map_err(|_| Reject)?, tag(left.ty), tag(right.ty), tag(ty)];
        let code = code.map(|part| u8::try_from(part).unwrap_or(u8::MAX));
        // A constant that nothing on the fast path shares, or it would take up a register there.
        let code = self.int(i64::from(u32::from_le_bytes(code)) | 1 << 32);
        let (left_bits, right_bits) = (self.bits(left), self.bits(right));
        let result = self.helper(field::BINOP, &[code, left_bits, right_bits])?;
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
        self.builder.set_cold_block(slow);
        self.builder.switch_to_block(slow);
        let v = self.slow_binop(op, left, right, ty)?;
        self.builder.def_var(out, v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(V { v: self.builder.use_var(out), ty })
    }

    fn binop(&mut self, op: BinOp, left: V, right: V, rhs: &Expr) -> Res<V> {
        use BinOp::{Add, BitAnd, BitOr, BitXor, Div, FloorDiv, LShift, Mod, Mul, Pow, RShift, Sub};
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
                LShift | RShift => {
                    let wide = self.builder.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, rhs_value, 63);
                    if op == RShift {
                        let result = self.builder.ins().sshr(lhs, rhs_value);
                        return self.guarded(wide, op, left, right, ty, |_| result);
                    }
                    let result = self.builder.ins().ishl(lhs, rhs_value);
                    let back = self.builder.ins().sshr(result, rhs_value);
                    let lost = self.builder.ins().icmp(IntCC::NotEqual, back, lhs);
                    let bad = self.builder.ins().bor(wide, lost);
                    return self.guarded(bad, op, left, right, ty, |_| result);
                }
                Pow => {
                    if let Expr::Const(Value::Int(n @ 0..=4)) = rhs {
                        let mut acc = V { v: self.int(1), ty: Ty::Int };
                        for _ in 0..*n {
                            acc = self.binop(Mul, acc, left, &Expr::Const(Value::None))?;
                        }
                        return Ok(acc);
                    }
                }
                Div => {
                    let zero = self.builder.ins().icmp_imm_s(IntCC::Equal, rhs_value, 0);
                    let (wide_left, wide_right) = (self.inexact(left), self.inexact(right));
                    let wide = self.builder.ins().bor(wide_left, wide_right);
                    let bad = self.builder.ins().bor(zero, wide);
                    let (dividend, divisor) = (self.float(left), self.float(right));
                    return self
                        .guarded(bad, op, left, right, ty, |emitter| emitter.builder.ins().fdiv(dividend, divisor));
                }
                BinOp::MatMul => {}
            }
        } else {
            let (lhs, rhs_value) = (self.float(left), self.float(right));
            let result = match op {
                Add => self.builder.ins().fadd(lhs, rhs_value),
                Sub => self.builder.ins().fsub(lhs, rhs_value),
                Mul => self.builder.ins().fmul(lhs, rhs_value),
                Div => {
                    let zero = self.builder.ins().f64const(0.0);
                    let bad = self.builder.ins().fcmp(FloatCC::Equal, rhs_value, zero);
                    self.guarded(bad, op, left, right, ty, |emitter| emitter.builder.ins().fdiv(lhs, rhs_value))?.v
                }
                Pow => self.pow((left, lhs), (right, rhs_value), rhs)?,
                _ => return Ok(V { v: self.slow_binop(op, left, right, ty)?, ty }),
            };
            return self.new_float(result);
        }
        let value = self.slow_binop(op, left, right, ty)?;
        Ok(V { v: value, ty })
    }

    /// A number as a float, rounded like `CPython` rounds an int.
    fn float(&mut self, x: V) -> Cv {
        if x.ty == Ty::Float { x.v } else { self.builder.ins().fcvt_from_sint(types::F64, x.v) }
    }

    /// Whether an int may lose digits as a float.
    fn inexact(&mut self, x: V) -> Cv {
        let shifted = self.builder.ins().iadd_imm_s(x.v, 1 << 53);
        self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, shifted, 1 << 54)
    }

    /// A power of floats. The interpreter does the cases that can raise: a base that is not
    /// positive, unless the exponent is a whole constant, and an infinite result. Squares are no
    /// exception: the C library's `pow` does not always round them like a multiplication.
    fn pow(&mut self, (left, base): (V, Cv), (right, exponent): (V, Cv), rhs: &Expr) -> Res<Cv> {
        let whole = match rhs {
            Expr::Const(Value::Int(n)) => *n >= 0,
            Expr::Const(Value::Float(x)) => *x >= 0.0 && x.trunc().total_cmp(x).is_eq(),
            _ => false,
        };
        let zero = self.builder.ins().f64const(0.0);
        let fine = if whole {
            self.builder.ins().fcmp(FloatCC::Ordered, base, base)
        } else {
            self.builder.ins().fcmp(FloatCC::GreaterThan, base, zero)
        };
        let out = self.builder.declare_var(types::F64);
        let (slow, quick, join) =
            (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(fine, quick, &[], slow, &[]);
        self.builder.switch_to_block(quick);
        let args = [base, exponent].map(|v| self.bits(V { v, ty: Ty::Float }));
        let bits = self.helper(field::POW, &args)?;
        let power = self.decode(bits, Ty::Float).v;
        self.builder.def_var(out, power);
        let (size, limit) = (self.builder.ins().fabs(power), self.builder.ins().f64const(f64::INFINITY));
        let infinite = self.builder.ins().fcmp(FloatCC::Equal, size, limit);
        self.builder.ins().brif(infinite, slow, &[], join, &[]);
        self.builder.switch_to_block(slow);
        let power = self.slow_binop(BinOp::Pow, left, right, Ty::Float)?;
        self.builder.def_var(out, power);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(self.builder.use_var(out))
    }

    fn call(&mut self, f: &Expr, args: &[Arg]) -> Res<V> {
        if let [Arg::Pos(Expr::Comp(comp))] = args
            && comp.kind == CompKind::Gen
        {
            return self.reduction(f, comp);
        }
        if let Some(value) = self.line_method(f, args)? {
            return Ok(value);
        }
        if let [Arg::Pos(target)] = args
            && self.sh.world.is_len(f)
        {
            return self.length(target);
        }
        if let Some((text, method)) = text_method(f, args) {
            let x = self.expr(text)?;
            return self.text_method(x, method);
        }
        let (callee, _) = self.sh.world.callee(f)?;
        if let Callee::Func(def) = &callee {
            let (values, sig): (Vec<_>, Vec<_>) = arranged(def, args, |e| self.param(e))?.into_iter().unzip();
            let i = *self.sh.session.index.get(&(addr(&**def), sig)).ok_or(Reject)?;
            let ret = self.sh.session.plans.get(i).and_then(|p| p.scope.ret).ok_or(Reject)?;
            let fref = *self.sh.funcs.get(i).ok_or(Reject)?;
            let left = self.levels_left();
            let left = self.builder.ins().iadd_imm_s(left, -1);
            let mut all = vec![self.ctx, left];
            all.extend(values);
            let call = self.builder.ins().call(fref, &all);
            let v = self.builder.inst_results(call).first().copied().ok_or(Reject)?;
            self.check();
            return Ok(V { v, ty: ret });
        }
        let value = |arg: &Arg| if let Arg::Pos(e) = arg { self.expr(e) } else { Err(Reject) };
        let values = args.iter().map(value).collect::<Res<Vec<_>>>()?;
        let tys: Vec<Ty> = values.iter().map(|v| v.ty).collect();
        match callee {
            Callee::Builtin(Builtin::Abs) => {
                let [x] = values.as_slice() else { return Err(Reject) };
                if x.ty == Ty::Float {
                    let value = self.builder.ins().fabs(x.v);
                    return self.new_float(value);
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
            Callee::Builtin(which @ (Builtin::Ord | Builtin::Chr | Builtin::Int))
                if which != Builtin::Int || tys == [Ty::Char] =>
            {
                self.code_point(which, *values.first().ok_or(Reject)?)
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
            Callee::Builtin(
                Builtin::Range
                | Builtin::Len
                | Builtin::Sum
                | Builtin::Any
                | Builtin::All
                | Builtin::Enumerate
                | Builtin::Zip
                | Builtin::Ord
                | Builtin::Chr,
            )
            | Callee::Func(_) => Err(Reject),
        }
    }

    fn line_method(&mut self, f: &Expr, args: &[Arg]) -> Res<Option<V>> {
        let Expr::Attr(text, attr) = f else { return Ok(None) };
        let Expr::Name(name) = &**text else { return Ok(None) };
        if !self.is_line(name) {
            return Ok(None);
        }
        let [Arg::Pos(Expr::Const(Value::Str(needle)))] = args else { return Err(Reject) };
        let mode = match &*attr.id {
            "startswith" => 2,
            "endswith" => 3,
            _ => return Err(Reject),
        };
        let found = self.line_probe(needle, mode)?;
        Ok(Some(V { v: self.builder.ins().uextend(types::I64, found), ty: Ty::Bool }))
    }

    fn is_line(&self, name: &Name) -> bool {
        self.key(name).is_some_and(|key| self.scope.lines.contains(&key))
    }

    fn line_chars(&mut self) -> Res<Cv> {
        Ok(self.builder.use_var(self.spans.ok_or(Reject)?.chars))
    }

    /// Whether the current line equals `needle`. `None` when neither side is that line.
    fn line_eq(&mut self, left: &Expr, right: &Expr) -> Res<Option<Cv>> {
        let needle = match (left, right) {
            (Expr::Name(name), Expr::Const(Value::Str(text))) | (Expr::Const(Value::Str(text)), Expr::Name(name))
                if self.is_line(name) =>
            {
                text
            }
            _ => return Ok(None),
        };
        self.line_probe(needle, 5).map(Some)
    }

    /// 1 when the current line has `needle` in the way `mode` says: 2 prefix, 3 suffix, 4 anywhere, 5 equal.
    fn line_probe(&mut self, needle: &Text, mode: i64) -> Res<Cv> {
        let span = self.spans.ok_or(Reject)?;
        let (data, start, bytes) =
            (self.cell(span.slot, |c| c.data)?, self.builder.use_var(span.start), self.builder.use_var(span.bytes));
        let ptr = i64::try_from(needle.as_ptr().expose_provenance()).map_err(|_| Reject)?;
        let len = i64::try_from(needle.len()).map_err(|_| Reject)?;
        let (ptr, len) = (self.int(ptr), self.int(len));
        self.set_field(2, (ptr, len))?;
        let mode = self.int(mode);
        let found = self.helper(field::SPAN, &[data, start, bytes, mode])?;
        let bad = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, found, 0);
        self.unless(bad, self.bail, 4)?;
        Ok(self.builder.ins().icmp_imm_s(IntCC::NotEqual, found, 0))
    }

    fn length(&mut self, of: &Expr) -> Res<V> {
        if let Expr::Name(name) = of
            && self.is_line(name)
        {
            return Ok(V { v: self.line_chars()?, ty: Ty::Int });
        }
        let v = if let Ok((seq, slot)) = self.slot_of(of) {
            self.size(seq, slot)?
        } else if let Expr::Sub(..) = of
            && let Ok((_, row)) = self.row(of)
        {
            row.len
        } else {
            let x = self.expr(of)?;
            if x.ty != Ty::Char {
                return Err(Reject);
            }
            let some = self.truth(x);
            self.builder.ins().uextend(types::I64, some)
        };
        Ok(V { v, ty: Ty::Int })
    }

    /// `ord(x)` or `int(x)` of a character, or `chr(x)`. Errors and other characters go through
    /// the builtin.
    fn code_point(&mut self, which: Builtin, x: V) -> Res<V> {
        let (name, low, count, ty) = match which {
            Builtin::Ord => ("ord", 0, 128, Ty::Int),
            Builtin::Chr => ("chr", 0, 128, Ty::Char),
            _ => ("int", 48, 10, Ty::Int),
        };
        let from = self.builder.ins().iadd_imm_s(x.v, 0_i64.saturating_sub(low));
        let outside = self.builder.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, from, count);
        let function = super::super::builtins::builtin_value(name).ok_or(Reject)?;
        self.either(outside, ty, |_| Ok(from), |this| this.call_value(function, &[x], ty).map(|v| v.v))
    }

    /// `x.isdigit()` and the like, `x.lower()` or `x.upper()`.
    fn text_method(&mut self, x: V, method: &str) -> Res<V> {
        if x.ty != Ty::Char {
            return Err(Reject);
        }
        let cased = match method {
            "lower" => Some(Members::named("isupper")?),
            "upper" => Some(Members::named("islower")?),
            _ => None,
        };
        let Some(cased) = cased else {
            let found = self.among(x.v, &Members::named(method)?);
            return Ok(V { v: self.builder.ins().uextend(types::I64, found), ty: Ty::Bool });
        };
        let (changes, other) = (self.among(x.v, &cased), self.builder.ins().bxor_imm_s(x.v, 32));
        Ok(V { v: self.builder.ins().select(changes, other, x.v), ty: Ty::Char })
    }

    /// What `quick` gives, or `slow` if `bad`.
    fn either(
        &mut self,
        bad: Cv,
        ty: Ty,
        quick: impl FnOnce(&mut Self) -> Res<Cv>,
        slow: impl FnOnce(&mut Self) -> Res<Cv>,
    ) -> Res<V> {
        let out = self.builder.declare_var(clif(ty));
        let (other, usual, join) =
            (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(bad, other, &[], usual, &[]);
        self.builder.switch_to_block(usual);
        let v = quick(self)?;
        self.builder.def_var(out, v);
        self.builder.ins().jump(join, &[]);
        self.builder.set_cold_block(other);
        self.builder.switch_to_block(other);
        let v = slow(self)?;
        self.builder.def_var(out, v);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(V { v: self.builder.use_var(out), ty })
    }

    /// `math` functions on floats run inline; errors and other cases go through the library.
    fn math(&mut self, value: Value, args: &[V], ret: Ty, name: &str) -> Res<V> {
        let [x] = args else { return Err(Reject) };
        let x = match name {
            "floor" | "ceil" | "trunc" if x.ty.int_like() => return Ok(V { v: x.v, ty: Ty::Int }),
            "sqrt" | "fabs" => V { v: self.float(*x), ty: Ty::Float },
            _ => *x,
        };
        let zero = self.builder.ins().f64const(0.0);
        let (bad, fast) = match name {
            "fabs" => {
                let value = self.builder.ins().fabs(x.v);
                return self.new_float(value);
            }
            "sqrt" => (self.builder.ins().fcmp(FloatCC::UnorderedOrLessThan, x.v, zero), self.builder.ins().sqrt(x.v)),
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
            _ => {
                let Some(curve) = super::CURVES.iter().position(|(known, _)| *known == name) else {
                    return self.call_value(value, args, ret);
                };
                let float = V { v: self.float(x), ty: Ty::Float };
                let args = [self.int(i64::try_from(curve).map_err(|_| Reject)?), self.bits(float)];
                let bits = self.helper(field::CURVE, &args)?;
                let result = self.decode(bits, Ty::Float).v;
                // What is not finite, or could not be converted exactly, is left to the interpreter.
                let zeroed = self.builder.ins().fsub(result, result);
                let mut bad = self.builder.ins().fcmp(FloatCC::Unordered, zeroed, zeroed);
                if x.ty.int_like() {
                    let inexact = self.inexact(x);
                    bad = self.builder.ins().bor(bad, inexact);
                }
                (bad, result)
            }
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

impl Emitter<'_, '_, '_> {
    /// `sum`, `any`, `all`, `min` or `max` of a generator expression: one native loop, with
    /// no generator object. Errors inside the expression get its `<genexpr>` frame.
    fn reduction(&mut self, f: &Expr, comp: &Comp) -> Res<V> {
        let (Callee::Builtin(which), _) = self.sh.world.callee(f)? else { return Err(Reject) };
        let source = self.source(&reducible(comp)?.iter)?;
        let captures = comp.scope.captures.borrow().as_slice().into();
        self.reduce(which, comp, &captures, &source, None).map(|(total, _)| total)
    }

    /// Reduces the items a comprehension makes from `source`. Also returns the variable that
    /// tells whether there were any, for `sum` of floats, `min` and `max`.
    fn reduce(
        &mut self,
        which: Builtin,
        comp: &Comp,
        captures: &Rc<[Var]>,
        source: &Source,
        bail: Option<Block>,
    ) -> Res<(V, Variable)> {
        let clause = single_for(comp)?;
        let &(elt_ty, nonempty) = self.scope.reductions.get(&addr(comp)).ok_or(Reject)?;
        let ty = reduce_ty(which, elt_ty, nonempty)?;
        let acc = self.builder.declare_var(clif(ty));
        let init = match (which, ty) {
            (Builtin::All, _) => self.int(1),
            (_, Ty::Float) => self.builder.ins().f64const(0.0),
            _ => self.int(0),
        };
        self.builder.def_var(acc, init);
        // A float sum's running compensation, and whether an item was seen.
        let (compensation, seen) = (self.builder.declare_var(types::F64), self.builder.declare_var(types::I64));
        let (zero_f, zero) = (self.builder.ins().f64const(0.0), self.int(0));
        self.builder.def_var(compensation, zero_f);
        self.builder.def_var(seen, zero);
        let (done, comp_err) = (self.builder.create_block(), self.builder.create_block());
        let (outer_err, outer_line) = (self.err, self.line);
        self.each(source, bail, |this, item, next| {
            (this.err, this.line) = (comp_err, i64::from(comp.lines.0));
            let v = this.level((clause, captures), item, next, |this| this.expr(&comp.elt))?;
            (this.err, this.line) = (outer_err, outer_line);
            if v.ty != elt_ty {
                return Err(Reject);
            }
            this.accumulate(which, (acc, compensation, seen), v, (done, &comp.elt))
        })?;
        self.builder.ins().jump(done, &[]);
        self.builder.switch_to_block(comp_err);
        let line = self.builder.use_var(self.line_var);
        let marker = self.int(GENEXPR);
        self.helper(field::UNWIND, &[marker, line])?;
        let line = self.int(outer_line);
        self.builder.def_var(self.line_var, line);
        self.builder.ins().jump(outer_err, &[]);
        self.builder.switch_to_block(done);
        let total = self.builder.use_var(acc);
        let total = match which {
            Builtin::Sum if ty == Ty::Float => {
                // Like CPython, the compensation is added once at the end when it is finite and nonzero.
                let c = self.builder.use_var(compensation);
                let (diff, zero) = (self.builder.ins().fsub(c, c), self.builder.ins().f64const(0.0));
                let finite = self.builder.ins().fcmp(FloatCC::Equal, diff, zero);
                let nonzero = self.builder.ins().fcmp(FloatCC::NotEqual, c, zero);
                let add = self.builder.ins().band(finite, nonzero);
                let compensated = self.builder.ins().fadd(total, c);
                let result = self.builder.ins().select(add, compensated, total);
                self.new_float(result)?
            }
            Builtin::Min | Builtin::Max => {
                let seen = self.builder.use_var(seen);
                let empty = self.builder.ins().icmp_imm_s(IntCC::Equal, seen, 0);
                self.fail_if(empty, if which == Builtin::Min { 5 } else { 6 })?;
                V { v: total, ty }
            }
            _ => V { v: total, ty },
        };
        Ok((total, seen))
    }

    /// Emits a comprehension's conditions, then `made` from its items, with its loop variables
    /// bound to `item`. Jumps to `next` when a condition rules it out.
    fn level<T>(
        &mut self,
        (clause, captures): (&CompFor, &Rc<[Var]>),
        item: Item<Loaded>,
        next: Block,
        made: impl FnOnce(&mut Self) -> Res<T>,
    ) -> Res<T> {
        self.levels.push((comp_items(&clause.target, item)?, captures.clone()));
        for cond in &clause.ifs {
            let pass = self.builder.create_block();
            let c = self.cond(cond)?;
            self.builder.ins().brif(c, pass, &[], next, &[]);
            self.builder.switch_to_block(pass);
        }
        let made = made(self);
        self.levels.pop();
        made
    }

    /// Collects the items of a list, set or dict comprehension and returns their count.
    fn collect(&mut self, comp: &Comp, source: &Source) -> Res<()> {
        let (clause, captures) = (single_for(comp)?, own_captures(comp));
        let fields = fields(comp)?;
        let zero = self.int(0);
        let count = self.var(zero);
        let start = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, field::RET_BITS);
        let out = self.var(start);
        self.each(source, Some(self.err), |this, item, next| {
            this.level((clause, &captures), item, next, |this| {
                if this.scope.emits {
                    for (i, field) in fields.iter().enumerate() {
                        this.field(field, i)?;
                    }
                    this.helper(field::EMIT, &[])?;
                } else {
                    let v = this.expr(&comp.elt)?;
                    let at = this.builder.use_var(out);
                    let tag = this.int(value_tag(v.ty));
                    this.builder.ins().store(MemFlagsData::trusted(), tag, at, 0);
                    if v.ty == Ty::Bool {
                        this.builder.ins().istore8(MemFlagsData::trusted(), v.v, at, layout::PAYLOAD);
                    } else {
                        this.builder.ins().store(MemFlagsData::trusted(), v.v, at, layout::PAYLOAD);
                    }
                    let at = this.builder.ins().iadd_imm_s(at, layout::SIZE);
                    this.builder.def_var(out, at);
                }
                let n = this.builder.use_var(count);
                let n = this.builder.ins().iadd_imm_s(n, 1);
                this.builder.def_var(count, n);
                Ok(())
            })
        })?;
        let count = V { v: self.builder.use_var(count), ty: Ty::Int };
        self.ret(count)
    }

    /// Writes part `i` of an item for the helper that collects them, as a tag and a word.
    fn field(&mut self, e: &Expr, i: usize) -> Res<()> {
        let (tag, word) = if let Some(whole) = self.whole(e)? {
            whole
        } else {
            let v = self.expr(e)?;
            (self.int(tag(v.ty)), self.bits(v))
        };
        let at = field::FIELDS.saturating_add(Self::offset(i.saturating_mul(2))?);
        self.builder.ins().store(MemFlagsData::trusted(), tag, self.ctx, at);
        self.builder.ins().store(MemFlagsData::trusted(), word, self.ctx, at.saturating_add(8));
        Ok(())
    }

    /// What a nested loop or a reduced generator expression goes over, evaluated in the enclosing
    /// scope.
    fn source(&mut self, iter: &Expr) -> Res<Source> {
        let (f, args) = match iter {
            Expr::Name(name) => {
                if let Some((items, ty)) = self.sh.world.const_tuple(name) {
                    self.unpacks = true;
                    return self.fixed(items.clone(), ty);
                }
                let Ok((seq, slot)) = self.running_slot(iter) else { return self.held_items(iter) };
                let zero = self.int(0);
                let at = self.var(zero);
                return match seq {
                    Seq::Items | Seq::Rows(_) if self.held_slot(iter).is_some() => self.held_items(iter),
                    Seq::List(ty) => Ok(Source::Entries(Self::items(slot, at, Item::One(Elem::Num(ty))))),
                    Seq::Dict(key, _) => self.view_source(slot, at, ViewKind::Keys, &Item::One(key)),
                    Seq::Str => Ok(Source::Chars(slot, at)),
                    Seq::Rows(_) => {
                        self.unpacks = true;
                        Ok(Source::Entries(Self::items(slot, at, Item::One(Elem::Any))))
                    }
                    Seq::Items | Seq::Table(_) | Seq::Set => Err(Reject),
                };
            }
            Expr::Tuple(_) | Expr::List(_) => {
                self.unpacks = true;
                return match literal(iter)? {
                    Item::One((items, ty)) => self.fixed(items.into(), ty),
                    Item::Many(columns) => {
                        let column = |column| match column {
                            Item::One((items, ty)) => self.fixed(Vec::into(items), ty),
                            Item::Many(_) => Err(Reject),
                        };
                        Ok(Source::Zip(columns.into_iter().map(column).collect::<Res<_>>()?, false))
                    }
                };
            }
            Expr::Attr(..) | Expr::Sub(..) => return self.held_items(iter),
            Expr::Call(f, args, _) => (&**f, args.as_slice()),
            _ => return Err(Reject),
        };
        if let Some((dict, view)) = dict_view(f, args) {
            let (Seq::Dict(key, value), slot) = self.running_slot(dict)? else { return Err(Reject) };
            let zero = self.int(0);
            let at = self.var(zero);
            return self.view_source(slot, at, view, &view_item(view, Item::One(key), Item::One(value)));
        }
        match (self.sh.world.callee(f)?.0, args) {
            (Callee::Builtin(Builtin::Range), args) => {
                let range = self.range(args)?;
                Ok(Source::Range(range, self.var(range.start)))
            }
            (Callee::Builtin(Builtin::Enumerate), [Arg::Pos(iter), start @ ..]) => {
                self.unpacks = true;
                let inner = self.source(iter)?;
                let start = match enumerate_start(start)? {
                    Some(start) => self.index(start)?,
                    None => self.int(0),
                };
                Ok(Source::Enumerate(self.var(start), Box::new(inner)))
            }
            (Callee::Builtin(Builtin::Zip), args) => {
                self.unpacks = true;
                let sources = args.iter().map(|arg| if let Arg::Pos(e) = arg { self.source(e) } else { Err(Reject) });
                Ok(Source::Zip(sources.collect::<Res<_>>()?, false))
            }
            _ => Err(Reject),
        }
    }

    /// The items of what a nested loop holds, which the region only hands on.
    fn held_items(&mut self, iter: &Expr) -> Res<Source> {
        let slot = self.held_slot(iter).ok_or(Reject)?;
        let zero = self.int(0);
        let at = self.var(zero);
        Ok(Source::Entries(Self::items(slot, at, Item::One(Elem::Any))))
    }

    /// The items of a tuple that never changes, all of them numbers of type `ty`.
    fn fixed(&mut self, items: shared::Shared<Value>, ty: Ty) -> Res<Source> {
        let zero = self.int(0);
        let at = self.var(zero);
        let (data, len) = self.tuple_data(items.clone())?;
        let base = Base::Fixed(data, self.int(len), items);
        Ok(Source::Entries(Entries { base, ..Self::items(0, at, Item::One(Elem::Num(ty))) }))
    }

    /// The sequence under `name` and the slot to iterate over it in: a loop's own, or else the
    /// name's, which nothing changes in the course of a reduction.
    fn running_slot(&mut self, name: &Expr) -> Res<(Seq, usize)> {
        let (seq, slot) = self.slot_of(name)?;
        let slot = self.held_slot(name).unwrap_or(slot);
        self.present(slot)?;
        Ok((seq, slot))
    }

    fn view_source(&mut self, slot: usize, at: Variable, view: ViewKind, item: &Item<Elem>) -> Res<Source> {
        self.unpacks = true;
        let len = self.cell(slot, |c| c.len)?;
        let count = self.var(len);
        Self::entries(slot, (at, count), view, item).map(Source::Entries)
    }

    /// A constant tuple's item address and count. The tuple stays alive as long as the code.
    fn tuple_data(&mut self, items: shared::Shared<Value>) -> Res<(Cv, i64)> {
        let len = i64::try_from(items.len()).map_err(|_| Reject)?;
        let data = i64::try_from(items.as_ptr().expose_provenance()).map_err(|_| Reject)?;
        self.sh.keep.push(Rc::new(Value::Tuple(items)));
        Ok((self.int(data), len))
    }

    /// Item `i` of a tuple whose items all have type `ty`; `i` is in range.
    fn tuple_item(&mut self, data: Cv, i: Cv, ty: Ty) -> V {
        let size = self.int(layout::SIZE);
        let offset = self.builder.ins().imul(i, size);
        let at = self.builder.ins().iadd(data, offset);
        self.payload(at, layout::PAYLOAD, ty)
    }

    /// `name[at]` for a constant tuple: its items never change, so only the index is checked.
    fn tuple_get(&mut self, name: &Name, at: &Expr) -> Res<V> {
        let (items, ty) = self.sh.world.const_tuple(name).ok_or(Reject)?;
        let items = items.clone();
        let (data, len) = self.tuple_data(items)?;
        let i = self.index(at)?;
        let wrapped = self.builder.ins().iadd_imm_s(i, len);
        let negative = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, i, 0);
        let k = self.builder.ins().select(negative, wrapped, i);
        let outside = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, k, len);
        self.fail_if(outside, 7)?;
        Ok(self.tuple_item(data, k, ty))
    }

    /// Runs `body` on each item of `source`; `body` gets the block that moves to the next item.
    /// An item the loop was not compiled for leads to `bail`, with the loop before that item, or
    /// else fails.
    fn each(
        &mut self,
        source: &Source,
        bail: Option<Block>,
        body: impl FnOnce(&mut Self, Item<Loaded>, Block) -> Res<()>,
    ) -> Res<()> {
        let (header, after) = (self.builder.create_block(), self.builder.create_block());
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(header);
        let mut moves = Vec::new();
        let item = self.next(source, after, bail, &mut moves)?;
        for (cursor, next) in moves {
            self.builder.def_var(cursor, next);
        }
        body(self, item, header)?;
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(after);
        Ok(())
    }

    /// The next item of `source`, or a jump to `done`. Puts what its variables become in `moves`.
    fn next(
        &mut self,
        source: &Source,
        done: Block,
        bail: Option<Block>,
        moves: &mut Vec<(Variable, Cv)>,
    ) -> Res<Item<Loaded>> {
        match source {
            Source::Range(range, cur) => {
                let i = self.builder.use_var(*cur);
                let active = self.range_active(range, i);
                self.go_on(active, done);
                let next = if let Some(step @ (1 | -1)) = range.const_step {
                    self.builder.ins().iadd_imm_s(i, step)
                } else {
                    let (next, overflow) = self.builder.ins().sadd_overflow(i, range.step);
                    self.builder.ins().select(overflow, range.end, next)
                };
                moves.push((*cur, next));
                Ok(Item::One(Loaded::Num(V { v: i, ty: Ty::Int })))
            }
            Source::Entries(entries) => {
                let i = self.builder.use_var(entries.at);
                let (data, len, checked) = match &entries.base {
                    Base::Slot(slot) => (self.cell(*slot, |c| c.data)?, self.cell(*slot, |c| c.len)?, true),
                    Base::Fixed(data, len, _) => (*data, *len, false),
                };
                if let Some((count, _)) = entries.dict {
                    let count = self.builder.use_var(count);
                    let changed = self.builder.ins().icmp(IntCC::NotEqual, len, count);
                    self.unless(changed, bail, 8)?;
                }
                let active = self.builder.ins().icmp(IntCC::SignedLessThan, i, len);
                self.go_on(active, done);
                let next = self.builder.ins().iadd_imm_s(i, 1);
                moves.push((entries.at, next));
                let offset = self.builder.ins().imul_imm_s(i, entries.stride);
                let at = self.builder.ins().iadd(data, offset);
                match &entries.parts {
                    Item::One((offset, item)) => self.loaded(at, *offset, item, (checked, bail)),
                    Item::Many(parts) => {
                        let parts = parts.iter().map(|part| {
                            let Item::One((offset, item)) = part else { return Err(Reject) };
                            self.loaded(at, *offset, item, (checked, bail))
                        });
                        parts.collect::<Res<_>>().map(Item::Many)
                    }
                }
            }
            Source::Reversed(slot, left, item) => {
                let (left_now, data, len) =
                    (self.builder.use_var(*left), self.cell(*slot, |c| c.data)?, self.cell(*slot, |c| c.len)?);
                let active = self.builder.ins().icmp_imm_s(IntCC::NotEqual, left_now, 0);
                self.go_on(active, done);
                let i = self.builder.ins().iadd_imm_s(left_now, -1);
                // The list got shorter: the interpreter ends the iterator for good.
                let gone = self.builder.ins().icmp(IntCC::SignedGreaterThanOrEqual, i, len);
                self.unless(gone, bail, 4)?;
                moves.push((*left, i));
                let offset = self.builder.ins().imul_imm_s(i, layout::SIZE);
                let at = self.builder.ins().iadd(data, offset);
                self.loaded(at, 0, item, (true, bail))
            }
            Source::Lines(slot, at) => {
                let (cursor, data, len) =
                    (self.builder.use_var(*at), self.cell(*slot, |c| c.data)?, self.cell(*slot, |c| c.len)?);
                let (bytes, chars, next) = self.read_line(cursor, data, len, done, bail)?;
                moves.push((*at, next));
                Ok(Item::One(Loaded::Line { start: cursor, bytes, chars }))
            }
            Source::Chars(slot, at) => {
                let (i, data, len) =
                    (self.builder.use_var(*at), self.cell(*slot, |c| c.data)?, self.cell(*slot, |c| c.len)?);
                let active = self.builder.ins().icmp(IntCC::SignedLessThan, i, len);
                self.go_on(active, done);
                let next = self.builder.ins().iadd_imm_s(i, 1);
                moves.push((*at, next));
                let address = self.builder.ins().iadd(data, i);
                let v = self.builder.ins().uload8(types::I64, MemFlagsData::trusted(), address, 0);
                Ok(Item::One(Loaded::Num(V { v, ty: Ty::Char })))
            }
            Source::Enumerate(count, inner) => {
                let item = self.next(inner, done, bail, moves)?;
                let (n, one) = (self.builder.use_var(*count), self.int(1));
                let (next, overflow) = self.builder.ins().sadd_overflow(n, one);
                self.unless(overflow, bail, 4)?;
                moves.push((*count, next));
                Ok(Item::Many(vec![Item::One(Loaded::Num(V { v: n, ty: Ty::Int })), item]))
            }
            Source::Zip(sources, strict) => {
                // The interpreter finds out whether the others end there as well.
                let done = if *strict { bail.ok_or(Reject)? } else { done };
                let items = sources.iter().map(|source| self.next(source, done, bail, moves));
                items.collect::<Res<_>>().map(Item::Many)
            }
        }
    }

    /// The next `\n` / `\r` / `\r\n` line, or a jump to `done` when `cursor` is at the end.
    ///
    /// A break other than those three leaves through `bail` with the cursor unmoved, so the
    /// interpreter can take the line. Character length counts the same bytes `str.__len__` does.
    fn read_line(&mut self, cursor: Cv, data: Cv, len: Cv, done: Block, bail: Option<Block>) -> Res<(Cv, Cv, Cv)> {
        let active = self.builder.ins().icmp(IntCC::SignedLessThan, cursor, len);
        self.go_on(active, done);
        let index = self.var(cursor);
        let zero = self.int(0);
        let chars = self.var(zero);
        let (out_b, out_c, out_n) = (
            self.builder.declare_var(types::I64),
            self.builder.declare_var(types::I64),
            self.builder.declare_var(types::I64),
        );
        let (header, join) = (self.builder.create_block(), self.builder.create_block());
        self.builder.ins().jump(header, &[]);
        self.builder.switch_to_block(header);
        let i = self.builder.use_var(index);
        let more = self.builder.ins().icmp(IntCC::SignedLessThan, i, len);
        let (step, tail) = (self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(more, step, &[], tail, &[]);
        self.builder.switch_to_block(tail);
        let (bytes, counted) = (self.builder.ins().isub(len, cursor), self.builder.use_var(chars));
        self.keep_span((out_b, out_c, out_n, join), bytes, counted, len);
        self.builder.switch_to_block(step);
        let i = self.builder.use_var(index);
        let b = self.line_byte(data, i);
        self.take_break((b, i), (cursor, data, len), (chars, index, header), (out_b, out_c, out_n, join), bail)?;
        self.builder.switch_to_block(join);
        Ok((self.builder.use_var(out_b), self.builder.use_var(out_c), self.builder.use_var(out_n)))
    }

    fn line_byte(&mut self, data: Cv, i: Cv) -> Cv {
        let address = self.builder.ins().iadd(data, i);
        self.builder.ins().uload8(types::I64, MemFlagsData::trusted(), address, 0)
    }

    fn keep_span(&mut self, outs: (Variable, Variable, Variable, Block), bytes: Cv, chars: Cv, next: Cv) {
        let (out_b, out_c, out_n, join) = outs;
        self.builder.def_var(out_b, bytes);
        self.builder.def_var(out_c, chars);
        self.builder.def_var(out_n, next);
        self.builder.ins().jump(join, &[]);
    }

    /// Ends the line on `\n`, `\r` or `\r\n`. Any other `splitlines` break bails out.
    fn take_break(
        &mut self,
        (b, i): (Cv, Cv),
        (cursor, data, len): (Cv, Cv, Cv),
        looped: (Variable, Variable, Block),
        outs: (Variable, Variable, Variable, Block),
        bail: Option<Block>,
    ) -> Res<()> {
        let (on_nl, not_nl, on_cr, other) = (
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
            self.builder.create_block(),
        );
        let nl = self.builder.ins().icmp_imm_s(IntCC::Equal, b, i64::from(b'\n'));
        self.builder.ins().brif(nl, on_nl, &[], not_nl, &[]);
        self.builder.switch_to_block(not_nl);
        let cr = self.builder.ins().icmp_imm_s(IntCC::Equal, b, i64::from(b'\r'));
        self.builder.ins().brif(cr, on_cr, &[], other, &[]);
        // `\n` ends the line after this byte.
        self.builder.switch_to_block(on_nl);
        let (bytes, next) = (self.builder.ins().isub(i, cursor), self.builder.ins().iadd_imm_s(i, 1));
        let counted = self.builder.use_var(looped.0);
        self.keep_span(outs, bytes, counted, next);
        self.builder.switch_to_block(on_cr);
        self.cr_line(i, cursor, data, len, looped.0, outs);
        self.builder.switch_to_block(other);
        self.exotic_break(data, i, b, len, bail)?;
        self.step_line(b, i, looped);
        Ok(())
    }

    /// A `\r` or `\r\n` ends the line before the break.
    fn cr_line(
        &mut self,
        i: Cv,
        cursor: Cv,
        data: Cv,
        len: Cv,
        chars: Variable,
        outs: (Variable, Variable, Variable, Block),
    ) {
        // Read it in this block: the value from the `\n` block does not reach here.
        let counted = self.builder.use_var(chars);
        let bytes = self.builder.ins().isub(i, cursor);
        let next_i = self.builder.ins().iadd_imm_s(i, 1);
        let has = self.builder.ins().icmp(IntCC::SignedLessThan, next_i, len);
        let (peek, bare) = (self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(has, peek, &[], bare, &[]);
        self.builder.switch_to_block(peek);
        let next_byte = self.line_byte(data, next_i);
        let paired = self.builder.ins().icmp_imm_s(IntCC::Equal, next_byte, i64::from(b'\n'));
        let two = self.builder.ins().iadd_imm_s(i, 2);
        let next = self.builder.ins().select(paired, two, next_i);
        self.keep_span(outs, bytes, counted, next);
        self.builder.switch_to_block(bare);
        self.keep_span(outs, bytes, counted, next_i);
    }

    /// Bails when `b` starts a line break other than `\n`, `\r` or `\r\n`.
    fn exotic_break(&mut self, data: Cv, i: Cv, b: Cv, len: Cv, bail: Option<Block>) -> Res<()> {
        let vt = self.builder.ins().icmp_imm_s(IntCC::Equal, b, 0x0b);
        self.unless(vt, bail, 4)?;
        let ff = self.builder.ins().icmp_imm_s(IntCC::Equal, b, 0x0c);
        self.unless(ff, bail, 4)?;
        let ge = self.builder.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, b, 0x1c);
        let le = self.builder.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, b, 0x1e);
        let fs = self.builder.ins().band(ge, le);
        self.unless(fs, bail, 4)?;
        self.bail_on_bytes(data, i, b, len, (0xc2, 0x85, None), bail)?;
        self.bail_on_bytes(data, i, b, len, (0xe2, 0x80, Some(0xa8)), bail)?;
        Ok(())
    }

    /// Bails when the bytes at `i` are `lead`, `second` and, if given, `0xa8` or `0xa9`.
    fn bail_on_bytes(
        &mut self,
        data: Cv,
        i: Cv,
        b: Cv,
        len: Cv,
        seq: (i64, i64, Option<i64>),
        bail: Option<Block>,
    ) -> Res<()> {
        let (lead, second, third) = seq;
        let is_lead = self.builder.ins().icmp_imm_s(IntCC::Equal, b, lead);
        let (check, skip) = (self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(is_lead, check, &[], skip, &[]);
        self.builder.switch_to_block(check);
        let last =
            if third.is_some() { self.builder.ins().iadd_imm_s(i, 2) } else { self.builder.ins().iadd_imm_s(i, 1) };
        let has = self.builder.ins().icmp(IntCC::SignedLessThan, last, len);
        let (present, short) = (self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(has, present, &[], short, &[]);
        self.builder.switch_to_block(present);
        let at = self.builder.ins().iadd_imm_s(i, 1);
        let mid_byte = self.line_byte(data, at);
        let mid = self.builder.ins().icmp_imm_s(IntCC::Equal, mid_byte, second);
        let matched = if let Some(third) = third {
            let at = self.builder.ins().iadd_imm_s(i, 2);
            let low = self.line_byte(data, at);
            let mark = self.builder.ins().icmp_imm_s(IntCC::Equal, low, third);
            let para = self.builder.ins().icmp_imm_s(IntCC::Equal, low, 0xa9);
            let either = self.builder.ins().bor(mark, para);
            self.builder.ins().band(mid, either)
        } else {
            mid
        };
        self.unless(matched, bail, 4)?;
        self.builder.ins().jump(skip, &[]);
        self.builder.switch_to_block(short);
        self.builder.ins().jump(skip, &[]);
        self.builder.switch_to_block(skip);
        Ok(())
    }

    /// Counts `b` unless it continues a character, and walks one byte further.
    fn step_line(&mut self, b: Cv, i: Cv, looped: (Variable, Variable, Block)) {
        let (chars, index, header) = looped;
        let mask = self.int(0xc0);
        let bits = self.builder.ins().band(b, mask);
        let cont = self.builder.ins().icmp_imm_s(IntCC::Equal, bits, 0x80);
        let (zero, one) = (self.int(0), self.int(1));
        let add = self.builder.ins().select(cont, zero, one);
        let counted = self.builder.use_var(chars);
        let (nchars, next) = (self.builder.ins().iadd(counted, add), self.builder.ins().iadd_imm_s(i, 1));
        self.builder.def_var(chars, nchars);
        self.builder.def_var(index, next);
        self.builder.ins().jump(header, &[]);
    }

    /// Goes on if `active`, and to `done` otherwise.
    fn go_on(&mut self, active: Cv, done: Block) {
        let on = self.builder.create_block();
        // The second target comes next in the code, which spares the loop a jump.
        let over = self.builder.ins().icmp_imm_s(IntCC::Equal, active, 0);
        self.builder.ins().brif(over, done, &[], on, &[]);
        self.builder.switch_to_block(on);
    }

    /// Goes to `bail` if `bad`, or fails with `code` where there is none.
    fn unless(&mut self, bad: Cv, bail: Option<Block>, code: i64) -> Res<()> {
        let Some(bail) = bail else { return self.fail_if(bad, code) };
        let fine = self.builder.create_block();
        self.builder.ins().brif(bad, bail, &[], fine, &[]);
        self.builder.switch_to_block(fine);
        Ok(())
    }

    /// The value at `at + offset` as an `item`, which it is `checked` to be.
    fn loaded(
        &mut self,
        at: Cv,
        offset: i32,
        item: &Item<Elem>,
        (checked, bail): (bool, Option<Block>),
    ) -> Res<Item<Loaded>> {
        let expected = match item {
            Item::One(Elem::Any) => {
                return Ok(Item::One(Loaded::At(self.builder.ins().iadd_imm_s(at, i64::from(offset)))));
            }
            Item::One(Elem::Line) => return Err(Reject),
            Item::One(Elem::Num(ty)) => value_tag(*ty),
            Item::Many(_) => layout::TUPLE,
        };
        if checked {
            let tag = self.builder.ins().uload8(types::I64, MemFlagsData::trusted(), at, offset);
            let other = self.builder.ins().icmp_imm_s(IntCC::NotEqual, tag, expected);
            self.unless(other, bail, 4)?;
        }
        let payload = offset.saturating_add(layout::PAYLOAD);
        match item {
            Item::One(Elem::Num(ty)) => Ok(Item::One(Loaded::Num(self.payload(at, payload, *ty)))),
            Item::One(Elem::Any | Elem::Line) => Err(Reject),
            Item::Many(items) => {
                let data = self.builder.ins().load(types::I64, MemFlagsData::trusted(), at, payload);
                let len = self.builder.ins().load(types::I64, MemFlagsData::trusted(), data, layout::LEN);
                let expected = i64::try_from(items.len()).map_err(|_| Reject)?;
                let other = self.builder.ins().icmp_imm_s(IntCC::NotEqual, len, expected);
                self.unless(other, bail, 4)?;
                let offsets = (layout::ITEMS..).step_by(usize::try_from(layout::SIZE).map_err(|_| Reject)?);
                let items =
                    items.iter().zip(offsets).map(|(item, offset)| self.loaded(data, offset, item, (checked, bail)));
                items.collect::<Res<_>>().map(Item::Many)
            }
        }
    }

    /// The number of type `ty` at `at + offset`.
    fn payload(&mut self, at: Cv, offset: i32, ty: Ty) -> V {
        let v = match ty {
            Ty::Bool => self.builder.ins().uload8(types::I64, MemFlagsData::trusted(), at, offset),
            Ty::Int | Ty::Float | Ty::Char | Ty::Maybe => {
                self.builder.ins().load(clif(ty), MemFlagsData::trusted(), at, offset)
            }
        };
        V { v, ty }
    }

    /// Folds one item into a reduction's accumulator; `any` and `all` stop at `done`.
    fn accumulate(
        &mut self,
        which: Builtin,
        (acc, compensation, seen): (Variable, Variable, Variable),
        v: V,
        (done, elt): (Block, &Expr),
    ) -> Res<()> {
        match which {
            Builtin::Sum if v.ty.int_like() => {
                let total = V { v: self.builder.use_var(acc), ty: Ty::Int };
                let sum = self.binop(BinOp::Add, total, v, elt)?;
                self.builder.def_var(acc, sum.v);
            }
            Builtin::Sum => {
                // Neumaier's compensated sum, as CPython's `sum` does for floats.
                let (total, c) = (self.builder.use_var(acc), self.builder.use_var(compensation));
                let sum = self.builder.ins().fadd(total, v.v);
                let (size_total, size_item) = (self.builder.ins().fabs(total), self.builder.ins().fabs(v.v));
                let big = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, size_total, size_item);
                let lost_item = self.builder.ins().fsub(total, sum);
                let lost_item = self.builder.ins().fadd(lost_item, v.v);
                let lost_total = self.builder.ins().fsub(v.v, sum);
                let lost_total = self.builder.ins().fadd(lost_total, total);
                let lost = self.builder.ins().select(big, lost_item, lost_total);
                let c = self.builder.ins().fadd(c, lost);
                self.builder.def_var(compensation, c);
                self.builder.def_var(acc, sum);
                let one = self.int(1);
                self.builder.def_var(seen, one);
            }
            Builtin::Any | Builtin::All => {
                let truth = self.truth(v);
                let (stop, go) = (self.builder.create_block(), self.builder.create_block());
                if which == Builtin::Any {
                    self.builder.ins().brif(truth, stop, &[], go, &[]);
                } else {
                    self.builder.ins().brif(truth, go, &[], stop, &[]);
                }
                self.builder.switch_to_block(stop);
                let result = self.int(i64::from(which == Builtin::Any));
                self.builder.def_var(acc, result);
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(go);
            }
            Builtin::Min | Builtin::Max => {
                // The first item, then each item strictly better than the best so far.
                let (best, first) = (self.builder.use_var(acc), self.builder.use_var(seen));
                let better = if v.ty == Ty::Float {
                    let cc = if which == Builtin::Min { FloatCC::LessThan } else { FloatCC::GreaterThan };
                    self.builder.ins().fcmp(cc, v.v, best)
                } else {
                    let cc = if which == Builtin::Min { IntCC::SignedLessThan } else { IntCC::SignedGreaterThan };
                    self.builder.ins().icmp(cc, v.v, best)
                };
                let first = self.builder.ins().icmp_imm_s(IntCC::Equal, first, 0);
                let take = self.builder.ins().bor(first, better);
                let best = self.builder.ins().select(take, v.v, best);
                self.builder.def_var(acc, best);
                let one = self.int(1);
                self.builder.def_var(seen, one);
            }
            _ => return Err(Reject),
        }
        Ok(())
    }
}
