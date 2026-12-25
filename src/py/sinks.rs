//! Runs a generator and what consumes its items as one: each `yield` calls the consumer, and the
//! generator's statements never have to be left and found again. That takes a generator which only
//! its consumer can reach, and none of whose statements notices if it is given up.

use super::ast::{CompFor, Expr, Stmt};
use super::generator::Generator;
use super::interp::{Cursor, Flow, Frame, GenState, Interp, Iter, MAX_DEPTH, R, unsupported};
use super::value::Value;
use std::ptr::NonNull;
use std::rc::Rc;

/// How many frames of generators may wait below the frames of their consumers. Those do not count
/// towards `MAX_DEPTH`, but take their share of the native stack.
const MAX_WAITING: usize = 100;

/// What takes the items one by one, and answers whether it goes on.
type Take<'a> = dyn FnMut(&mut Interp, Value) -> bool + 'a;

/// The consumer of a running generator, with the frames and exceptions that are its own.
#[derive(Clone, Copy)]
pub struct Sink {
    take: NonNull<Take<'static>>,
    frames: usize,
    handling: usize,
}

impl Interp {
    /// Hands the items of an iterable to `take` until that has enough. Answers whether it went on
    /// to the end.
    pub fn each(&mut self, source: &Value, mut take: impl FnMut(&mut Self, Value) -> R<bool>) -> R<bool> {
        if let Some(result) = self.hand_on(source, &mut take) {
            return result;
        }
        let mut cursor = self.cursor(source.clone())?;
        while let Some(item) = cursor.next(self)? {
            if !take(self, item)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `each`, if `source` is a generator that can run that way.
    pub(super) fn hand_on(
        &mut self,
        source: &Value,
        take: &mut dyn FnMut(&mut Self, Value) -> R<bool>,
    ) -> Option<R<bool>> {
        if !self.can_hand_on(source) {
            return None;
        }
        let mut ended = Ok(());
        let mut take = |this: &mut Self, item: Value| {
            take(this, item).unwrap_or_else(|error| {
                ended = Err(error);
                false
            })
        };
        let result = self.with_sink(&mut take, |this, sink| this.run_into(source, sink));
        Some(ended.and(result))
    }

    /// Calls `run` with a consumer that calls `take`.
    fn with_sink<T>(&mut self, take: &mut Take<'_>, run: impl FnOnce(&mut Self, Sink) -> T) -> T {
        // SAFETY: only the lifetime changes. The generators that `run` runs end within this call,
        // and so do their frames, which hold the only copies of the sink.
        let take = unsafe { std::mem::transmute::<NonNull<Take<'_>>, NonNull<Take<'static>>>(NonNull::from(take)) };
        let sink = Sink { take, frames: self.stack.len(), handling: self.handling.len() };
        run(self, sink)
    }

    fn can_hand_on(&self, source: &Value) -> bool {
        let Value::Iter(cell) = source else { return false };
        Rc::strong_count(cell) == 1
            && self.waiting_frames < MAX_WAITING
            && cell.try_borrow().is_ok_and(|iter| match &*iter {
                Iter::Function(generator) => generator.is_plain(),
                Iter::Gen(generator) => generator.is_between_items(),
                _ => false,
            })
    }

    /// Runs a generator to its end, or until the sink has enough, which it answers. At the end,
    /// `self.returned` is what it returned.
    fn run_into(&mut self, source: &Value, sink: Sink) -> R<bool> {
        let Value::Iter(cell) = source else { return unsupported("invalid generator state") };
        let state = std::mem::replace(&mut *cell.borrow_mut(), Iter::Running);
        let result = match state {
            Iter::Function(mut generator) => self.run_function(&mut generator, sink),
            Iter::Gen(mut generator) => self.run_expression(&mut generator, sink),
            _ => unsupported("invalid generator state"),
        };
        *cell.borrow_mut() = Iter::GenDone;
        result
    }

    fn run_function(&mut self, generator: &mut Generator, sink: Sink) -> R<bool> {
        if self.stack.len() >= MAX_DEPTH {
            return unsupported("recursion depth beyond the native limit");
        }
        let (def, frame) = generator.parts();
        frame.sink = Some(sink);
        self.stack.push((def.label, 0));
        let handling = self.handling.len();
        let result = self.block(&def.body, frame).map_err(|error| self.escape(error));
        self.handling.truncate(handling);
        self.stack.pop();
        self.returned = if let Flow::Return(value) = result? { value } else { Value::None };
        Ok(frame.sink.is_some())
    }

    fn run_expression(&mut self, generator: &mut GenState, sink: Sink) -> R<bool> {
        let GenState { comp, frame, stack } = generator;
        let Some(cursor) = stack.first_mut() else { return Ok(true) };
        self.in_generator(comp.lines, |this| {
            this.comp_items(&comp.fors, cursor, frame, &mut |this, frame| {
                let item = this.eval(&comp.elt, frame)?;
                let more = this.give(sink, item);
                this.set_line(comp.lines.0);
                Ok(more)
            })
        })
    }

    /// Calls the sink from a generator, whose frame does not show while the consumer runs.
    fn give(&mut self, sink: Sink, item: Value) -> bool {
        // Nearly always it is only the one.
        let frame = self.stack.pop();
        let more = if self.stack.len() == sink.frames && self.handling.len() == sink.handling {
            self.take(sink, item)
        } else {
            let outer = self.stack.split_off(sink.frames.min(self.stack.len()));
            let handling = self.handling.split_off(sink.handling.min(self.handling.len()));
            self.waiting_frames = self.waiting_frames.saturating_add(outer.len());
            let more = self.take(sink, item);
            self.waiting_frames = self.waiting_frames.saturating_sub(outer.len());
            self.stack.extend(outer);
            self.handling.extend(handling);
            more
        };
        self.stack.extend(frame);
        more
    }

    fn take(&mut self, sink: Sink, item: Value) -> bool {
        self.waiting_frames = self.waiting_frames.saturating_add(1);
        let mut take = sink.take;
        // SAFETY: the closure lives as long as the generators that `with_sink` runs. They are all
        // running until the call returns, so that none can call it once more in the meantime.
        let more = unsafe { take.as_mut() }(self, item);
        self.waiting_frames = self.waiting_frames.saturating_sub(1);
        more
    }

    /// A `yield` or `yield from` of a generator with a sink. Where that has enough, the generator
    /// returns, as nothing in it can tell that from being given up.
    #[inline(never)]
    pub(super) fn yield_into(&mut self, value: Option<&Expr>, from: bool, f: &mut Frame) -> R<Option<Value>> {
        let Some(sink) = f.sink else { return unsupported("yield outside a generator") };
        let value = value.map_or(Ok(Value::None), |value| self.eval(value, f))?;
        let more = if !from {
            self.give(sink, value)
        } else if self.can_hand_on(&value) {
            self.run_into(&value, sink)?
        } else {
            let source = self.iter_value(&value)?;
            self.returned = Value::None;
            loop {
                let Some(item) = self.next(&source)? else { break true };
                if !self.give(sink, item) {
                    break false;
                }
            }
        };
        if !more {
            f.sink = None;
            return Ok(None);
        }
        Ok(Some(if from { std::mem::replace(&mut self.returned, Value::None) } else { Value::None }))
    }

    /// A `for` over a generator, if that can run into it.
    pub(super) fn loop_into(
        &mut self,
        stmt: &Stmt,
        target: &Expr,
        source: &Value,
        (body, orelse): (&[Stmt], &[Stmt]),
        f: &mut Frame,
    ) -> Option<R<Flow>> {
        let mut flow = Flow::Normal;
        let ended = self.hand_on(source, &mut |this, item| {
            this.assign(target, item, f)?;
            flow = this.block(body, f)?;
            this.set_line(stmt.line);
            Ok(matches!(flow, Flow::Normal | Flow::Continue))
        })?;
        Some(ended.and_then(|ended| match flow {
            _ if ended => self.block(orelse, f),
            Flow::Break => Ok(Flow::Normal),
            flow => Ok(flow),
        }))
    }

    /// Calls `item` for each of the items of a comprehension with these clauses, until that has
    /// enough.
    pub(super) fn comp_items(
        &mut self,
        clauses: &[CompFor],
        cursor: &mut Cursor,
        frame: &mut Frame,
        item: &mut dyn FnMut(&mut Self, &mut Frame) -> R<bool>,
    ) -> R<bool> {
        let [clause, inner @ ..] = clauses else { return unsupported("empty comprehension") };
        let mut visit = |this: &mut Self, frame: &mut Frame| {
            if !this.comp_conditions(clause, frame)? {
                return Ok(true);
            }
            let Some(next) = inner.first() else { return item(this, frame) };
            let iterable = this.eval(&next.iter, frame)?;
            let mut cursor = this.cursor(iterable)?;
            this.comp_items(inner, &mut cursor, frame, item)
        };
        if let Some(source) = cursor.shared()
            && let Some(result) = self.hand_on(source, &mut |this, item| {
                this.assign(&clause.target, item, frame)?;
                visit(this, frame)
            })
        {
            return result;
        }
        while cursor.bind(self, &clause.target, frame)? {
            if !visit(self, frame)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
