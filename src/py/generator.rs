//! Generator functions. A statement that yields unwinds to the caller and leaves, innermost first,
//! what it takes to go on from there; the others run as they do in any function.

use super::ast::{ExceptClause, Expr, FuncDef, Stmt, StmtKind};
use super::interp::{Cursor, Ex, Flow, Frame, Interp, MAX_DEPTH, R, unsupported};
use super::objects::Obj;
use super::value::{ExcKind, ExcObj, Value};
use std::rc::Rc;

pub struct Generator {
    def: Rc<FuncDef>,
    frame: Frame,
    /// The line of the `yield` it waits at.
    line: u32,
    saved: Saved,
}

/// The state of the statements around the `yield`, the outermost last. Only while a generator
/// resumes is there any, so a statement that finds none starts from the beginning.
type Saved = Vec<Place>;

enum Place {
    /// The `yield` itself, or the iterator of a `yield from`.
    Yield,
    From(Value),
    /// The index of the statement in its block.
    At(usize),
    /// The first or the other block of an `if`, a loop or a `try`.
    Block(bool),
    For(Cursor),
    Handler(usize, Rc<ExcObj>),
    With(Value),
}

impl Generator {
    pub const fn new(def: Rc<FuncDef>, frame: Frame) -> Self {
        Self { def, frame, line: 0, saved: Vec::new() }
    }
}

impl Interp {
    /// Runs a generator up to its next `yield`. At the end, `self.returned` is what it returned.
    pub(super) fn resume(&mut self, generator: &mut Generator) -> R<Option<Value>> {
        if self.stack.len() >= MAX_DEPTH {
            return unsupported("recursion depth beyond the native limit");
        }
        let Generator { def, frame, line, saved } = generator;
        self.stack.push((def.label, *line));
        let result = self.resume_block(&def.body, frame, saved);
        *line = self.line();
        let result = match result {
            Ok(Flow::Yield(value)) => Ok(Some(value)),
            Ok(flow) => {
                self.returned = if let Flow::Return(value) = flow { value } else { Value::None };
                Ok(None)
            }
            Err(error) => Err(self.escape(error)),
        };
        self.stack.pop();
        result
    }

    /// The error that leaves a generator: a `StopIteration` would look like its end.
    pub(super) fn escape(&mut self, error: Ex) -> Ex {
        match error {
            Ex::Py(stop) if stop.kind == ExcKind::StopIteration => {
                // The generator's frame catches it and does not show in the traceback of the other.
                self.record(&stop);
                self.handle(&stop);
                self.handling.pop();
                let callers = self.stack.split_last().map_or_else(Vec::new, |(_, callers)| callers.to_vec());
                let error =
                    ExcObj::new(ExcKind::RuntimeError, vec![Value::str("generator raised StopIteration")], true);
                *error.traceback.borrow_mut() = callers;
                *error.context.borrow_mut() = Some(stop.clone());
                *error.cause.borrow_mut() = Some(stop);
                error.suppress_context.set(true);
                Ex::Py(Rc::new(error))
            }
            error => error,
        }
    }

    fn resume_block(&mut self, body: &[Stmt], f: &mut Frame, saved: &mut Saved) -> R<Flow> {
        let mut at = if let Some(Place::At(at)) = saved.pop() { at } else { 0 };
        while let Some(stmt) = body.get(at) {
            if self.out.overflowed {
                return unsupported("native output buffer limit exceeded");
            }
            match if stmt.yields { self.resume_stmt(stmt, f, saved) } else { self.stmt(stmt, f) } {
                Ok(Flow::Normal) => at = at.saturating_add(1),
                Ok(flow) => {
                    if matches!(flow, Flow::Yield(_)) {
                        saved.push(Place::At(at));
                    }
                    return Ok(flow);
                }
                Err(error) => return Err(self.leave(stmt, error)),
            }
        }
        Ok(Flow::Normal)
    }

    /// Runs a block that is the first or the other one of its statement.
    fn resume_branch(&mut self, first: bool, body: &[Stmt], f: &mut Frame, saved: &mut Saved) -> R<Flow> {
        let flow = self.resume_block(body, f, saved)?;
        if matches!(flow, Flow::Yield(_)) {
            saved.push(Place::Block(first));
        }
        Ok(flow)
    }

    fn resume_stmt(&mut self, stmt: &Stmt, f: &mut Frame, saved: &mut Saved) -> R<Flow> {
        let place = saved.pop();
        if !matches!(place, Some(Place::Block(_) | Place::For(_))) {
            self.set_line(stmt.line);
        }
        match &stmt.kind {
            StmtKind::Yield { targets, value, from } => {
                let sent = match place {
                    Some(Place::Yield) => Value::None,
                    place => {
                        let source = match (place, value) {
                            (Some(Place::From(source)), _) => source,
                            (_, None) => Value::None,
                            (_, Some(value)) => self.eval(value, f)?,
                        };
                        if !from {
                            saved.push(Place::Yield);
                            return Ok(Flow::Yield(source));
                        }
                        let source = self.iter_value(&source)?;
                        self.returned = Value::None;
                        if let Some(value) = self.next(&source)? {
                            saved.push(Place::From(source));
                            return Ok(Flow::Yield(value));
                        }
                        std::mem::replace(&mut self.returned, Value::None)
                    }
                };
                for target in targets {
                    self.assign(target, sent.clone(), f)?;
                }
                Ok(Flow::Normal)
            }
            StmtKind::If(cond, body, orelse) => {
                let first = if let Some(Place::Block(first)) = place { first } else { self.test(cond, f)? };
                self.resume_branch(first, if first { body } else { orelse }, f, saved)
            }
            StmtKind::While(cond, body, orelse) => {
                let mut inside = match place {
                    Some(Place::Block(false)) => return self.resume_branch(false, orelse, f, saved),
                    place => place.is_some(),
                };
                loop {
                    if !inside {
                        self.set_line(stmt.line);
                        if !self.test(cond, f)? {
                            return self.resume_branch(false, orelse, f, saved);
                        }
                    }
                    inside = false;
                    match self.resume_branch(true, body, f, saved)? {
                        Flow::Break => return Ok(Flow::Normal),
                        flow @ (Flow::Return(_) | Flow::Yield(_)) => return Ok(flow),
                        Flow::Normal | Flow::Continue => {}
                    }
                }
            }
            StmtKind::For(target, iter, body, orelse) => {
                let (mut inside, mut items) = match place {
                    Some(Place::Block(_)) => return self.resume_branch(false, orelse, f, saved),
                    Some(Place::For(items)) => (true, items),
                    _ => {
                        let items = self.eval(iter, f)?;
                        (false, self.cursor(items)?)
                    }
                };
                loop {
                    if !inside {
                        self.set_line(stmt.line);
                        if !items.bind(self, target, f)? {
                            return self.resume_branch(false, orelse, f, saved);
                        }
                    }
                    inside = false;
                    match self.resume_block(body, f, saved)? {
                        Flow::Break => return Ok(Flow::Normal),
                        flow @ Flow::Return(_) => return Ok(flow),
                        flow @ Flow::Yield(_) => {
                            saved.push(Place::For(items));
                            return Ok(flow);
                        }
                        Flow::Normal | Flow::Continue => {}
                    }
                }
            }
            StmtKind::Try { body, handlers, orelse, .. } => self.resume_try(place, body, handlers, orelse, f, saved),
            StmtKind::With(items, body) => {
                saved.extend(place);
                self.resume_with(items, body, f, saved)
            }
            _ => unsupported("yield in this statement"),
        }
    }

    /// A `try` without `finally`.
    fn resume_try(
        &mut self,
        place: Option<Place>,
        body: &[Stmt],
        handlers: &[ExceptClause],
        orelse: &[Stmt],
        f: &mut Frame,
        saved: &mut Saved,
    ) -> R<Flow> {
        let (at, exc) = match place {
            Some(Place::Handler(at, exc)) => {
                self.handling.push(exc.clone());
                (at, exc)
            }
            Some(Place::Block(false)) => return self.resume_branch(false, orelse, f, saved),
            _ => {
                let exc = match self.resume_branch(true, body, f, saved) {
                    Ok(Flow::Normal) => return self.resume_branch(false, orelse, f, saved),
                    Err(Ex::Py(exc)) => exc,
                    result => return result,
                };
                let Some(at) = self.handler(handlers, &exc, f)? else { return Err(Ex::Py(exc)) };
                (at, exc)
            }
        };
        let Some(handler) = handlers.get(at) else { return unsupported("invalid handler") };
        let result = self.resume_block(&handler.body, f, saved);
        self.handling.pop();
        if matches!(result, Ok(Flow::Yield(_))) {
            saved.push(Place::Handler(at, exc));
        } else if let Some(name) = &handler.name {
            self.store(name, Value::Undef, f);
        }
        result
    }

    /// A `with` over files: the parser leaves others to `CPython`, which runs `__exit__` even if
    /// the generator is given up.
    fn resume_with(
        &mut self,
        items: &[(Expr, Option<Expr>)],
        body: &[Stmt],
        f: &mut Frame,
        saved: &mut Saved,
    ) -> R<Flow> {
        let Some(((context, target), rest)) = items.split_first() else {
            return self.resume_block(body, f, saved);
        };
        let file = if let Some(Place::With(file)) = saved.pop() {
            file
        } else {
            let file = self.eval(context, f)?;
            if !matches!(&file, Value::Obj(obj) if matches!(&**obj, Obj::File(_))) {
                return unsupported(format!("yield under a context manager of type {}", file.type_name()));
            }
            if let Some(target) = target {
                self.assign(target, file.clone(), f)?;
            }
            file
        };
        let result = self.resume_with(rest, body, f, saved);
        if matches!(result, Ok(Flow::Yield(_))) {
            saved.push(Place::With(file));
            return result;
        }
        Self::leave_file(&file, result)
    }
}
