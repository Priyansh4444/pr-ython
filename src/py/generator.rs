//! Generator functions. One that yields keeps what it takes to go on from there: the blocks it is
//! in, with the state of the statement around each. Only the statements that yield somewhere inside
//! run here; the others run as they do in any function.

use super::ast::{Expr, FuncDef, Stmt, StmtKind};
use super::interp::{Cursor, Ex, Flow, Frame, Interp, MAX_DEPTH, R, unsupported};
use super::objects::Obj;
use super::value::{ExcKind, ExcObj, Value};
use smallvec::{SmallVec, smallvec};
use std::rc::Rc;

pub struct Generator {
    def: Rc<FuncDef>,
    frame: Frame,
    /// The line of the `yield` it waits at.
    line: u32,
    /// The blocks it is in, outermost first.
    levels: Vec<Level>,
    waiting: Waiting,
}

/// A block, and the statement in it that runs or comes next.
struct Level {
    at: usize,
    around: Around,
}

/// What a block is to the statement around it.
enum Around {
    /// The body of the function.
    Function,
    /// The first or the other block of an `if`, or the `else` of a loop or a `try`, which is the
    /// other as well.
    Branch(bool),
    /// The `case` of that number.
    Case(usize),
    While,
    For(Cursor),
    Try,
    /// The handler of that number, for this exception.
    Handler(usize, Rc<ExcObj>),
    With(Vec<Value>),
}

/// What became of a statement.
enum Step {
    Done,
    /// The innermost block goes on.
    Inside,
    Left(Flow),
}

enum Waiting {
    /// Nothing has run yet.
    Start,
    Yield,
    /// The iterator of a `yield from`.
    From(Value),
    /// What such an iterator returned or raised at its end.
    Ended(R<Value>),
}

/// The statements of each level.
type Blocks<'a> = SmallVec<[&'a [Stmt]; 8]>;

impl Generator {
    pub fn new(def: Rc<FuncDef>, frame: Frame) -> Self {
        let levels = vec![Level { at: 0, around: Around::Function }];
        Self { def, frame, line: 0, levels, waiting: Waiting::Start }
    }
}

impl Around {
    /// The block of `stmt` that this is.
    fn block<'a>(&self, stmt: &'a Stmt) -> Option<&'a [Stmt]> {
        Some(match (&stmt.kind, self) {
            (StmtKind::If(_, body, _), Self::Branch(true))
            | (StmtKind::While(_, body, _), Self::While)
            | (StmtKind::For(_, _, body, _), Self::For(_))
            | (StmtKind::Try { body, .. }, Self::Try)
            | (StmtKind::With(_, body), Self::With(_))
            | (
                StmtKind::If(_, _, body)
                | StmtKind::While(_, _, body)
                | StmtKind::For(_, _, _, body)
                | StmtKind::Try { orelse: body, .. },
                Self::Branch(false),
            ) => body,
            (StmtKind::Try { handlers, .. }, Self::Handler(at, _)) => &handlers.get(*at)?.body,
            (StmtKind::Match(_, cases), Self::Case(at)) => &cases.get(*at)?.body,
            _ => return None,
        })
    }
}

fn lost<T>() -> R<T> {
    unsupported("invalid generator state")
}

/// Starts `block` inside of the current one.
fn push<'a>(levels: &mut Vec<Level>, blocks: &mut Blocks<'a>, around: Around, stmt: &'a Stmt) -> R<()> {
    let Some(block) = around.block(stmt) else { return lost() };
    levels.push(Level { at: 0, around });
    blocks.push(block);
    Ok(())
}

/// The statement around the innermost block.
fn parent<'a>(levels: &[Level], blocks: &Blocks<'a>) -> Option<&'a Stmt> {
    let outer = levels.len().checked_sub(2)?;
    blocks.get(outer)?.get(levels.get(outer)?.at)
}

impl Interp {
    /// Runs a generator up to its next `yield`. At the end, `self.returned` is what it returned.
    pub(super) fn resume(&mut self, generator: &mut Generator) -> R<Option<Value>> {
        if self.stack.len() >= MAX_DEPTH {
            return unsupported("recursion depth beyond the native limit");
        }
        let Generator { def, frame, line, levels, waiting } = generator;
        self.stack.push((def.label, *line));
        // Most of what waits for another generator only hands on its items.
        if let Waiting::From(source) = waiting
            && !levels.iter().any(|level| matches!(level.around, Around::Handler(..)))
        {
            let next = self.delegate(source);
            if let Ok(Some(value)) = next {
                self.stack.pop();
                return Ok(Some(value));
            }
            *waiting = Waiting::Ended(next.map(|_| std::mem::replace(&mut self.returned, Value::None)));
        }
        let handling = self.handling.len();
        let result = self.run_generator(&def.body, frame, levels, waiting);
        self.handling.truncate(handling);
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

    fn run_generator(
        &mut self,
        body: &[Stmt],
        f: &mut Frame,
        levels: &mut Vec<Level>,
        waiting: &mut Waiting,
    ) -> R<Flow> {
        let mut blocks: Blocks = smallvec![body];
        for (outer, level) in levels.iter().zip(levels.iter().skip(1)) {
            let stmt = blocks.last().and_then(|block| block.get(outer.at));
            let Some(block) = stmt.and_then(|stmt| level.around.block(stmt)) else { return lost() };
            blocks.push(block);
            if let Around::Handler(_, exc) = &level.around {
                self.handling.push(exc.clone());
            }
        }
        loop {
            let (Some(level), Some(block)) = (levels.last_mut(), blocks.last()) else { return lost() };
            let step = match block.get(level.at) {
                _ if self.out.overflowed => return unsupported("native output buffer limit exceeded"),
                Some(stmt) if stmt.yields => self.yielding(stmt, f, (levels, &mut blocks), waiting),
                Some(stmt) => self.stmt(stmt, f).map(|flow| match flow {
                    Flow::Normal => Step::Done,
                    flow => Step::Left(flow),
                }),
                None if matches!(level.around, Around::Function) => return Ok(Flow::Normal),
                None => self.block_ended(f, levels, &mut blocks),
            };
            let left = match step {
                Ok(Step::Inside) => continue,
                Ok(Step::Done) => {
                    if let Some(level) = levels.last_mut() {
                        level.at = level.at.saturating_add(1);
                    }
                    continue;
                }
                Ok(Step::Left(Flow::Yield(value))) => return Ok(Flow::Yield(value)),
                Ok(Step::Left(flow)) => Ok(flow),
                Err(error) => Err(error),
            };
            if let Some(end) = self.unwind(left, f, levels, &mut blocks) {
                return end;
            }
        }
    }

    /// The next item of what a `yield from` goes over. At its end, `self.returned` is what it
    /// returned.
    fn delegate(&mut self, source: &Value) -> R<Option<Value>> {
        self.returned = Value::None;
        self.next(source)
    }

    /// Starts a statement that yields somewhere, or goes on with the `yield` it waits at.
    fn yielding<'a>(
        &mut self,
        stmt: &'a Stmt,
        f: &mut Frame,
        (levels, blocks): (&mut Vec<Level>, &mut Blocks<'a>),
        waiting: &mut Waiting,
    ) -> R<Step> {
        self.set_line(stmt.line);
        let around = match &stmt.kind {
            StmtKind::Yield { targets, value, from } => {
                let mut sent = Value::None;
                let source = match (std::mem::replace(waiting, Waiting::Start), value) {
                    (Waiting::Yield, _) => None,
                    (Waiting::Ended(end), _) => {
                        sent = end?;
                        None
                    }
                    (Waiting::From(source), _) => Some(source),
                    (Waiting::Start, None) => Some(Value::None),
                    (Waiting::Start, Some(value)) if *from => {
                        let value = self.eval(value, f)?;
                        Some(self.iter_value(&value)?)
                    }
                    (Waiting::Start, Some(value)) => Some(self.eval(value, f)?),
                };
                if let Some(source) = source {
                    let value = if *from { self.delegate(&source)? } else { Some(Value::None) };
                    if let Some(value) = value {
                        let (next, value) =
                            if *from { (Waiting::From(source), value) } else { (Waiting::Yield, source) };
                        *waiting = next;
                        return Ok(Step::Left(Flow::Yield(value)));
                    }
                    sent = std::mem::replace(&mut self.returned, Value::None);
                }
                for target in targets {
                    self.assign(target, sent.clone(), f)?;
                }
                return Ok(Step::Done);
            }
            StmtKind::If(cond, ..) => Around::Branch(self.test(cond, f)?),
            StmtKind::While(cond, ..) => {
                if self.test(cond, f)? {
                    Around::While
                } else {
                    Around::Branch(false)
                }
            }
            StmtKind::For(target, iter, ..) => {
                let items = self.eval(iter, f)?;
                let mut items = self.cursor(items)?;
                if items.bind(self, target, f)? { Around::For(items) } else { Around::Branch(false) }
            }
            StmtKind::Match(subject, cases) => {
                let Some(at) = self.matching_case(subject, cases, f)? else { return Ok(Step::Done) };
                Around::Case(at)
            }
            StmtKind::Try { .. } => Around::Try,
            StmtKind::With(items, _) => Around::With(self.open_files(items, f)?),
            _ => return unsupported("yield in this statement"),
        };
        push(levels, blocks, around, stmt)?;
        Ok(Step::Inside)
    }

    /// The files of a `with`. The parser leaves others to `CPython`, which runs `__exit__` even if
    /// the generator is given up.
    fn open_files(&mut self, items: &[(Expr, Option<Expr>)], f: &mut Frame) -> R<Vec<Value>> {
        let mut files = Vec::with_capacity(items.len());
        for (context, target) in items {
            let opened = self.eval(context, f).and_then(|file| {
                if !matches!(&file, Value::Obj(obj) if matches!(&**obj, Obj::File(_))) {
                    return unsupported(format!("yield under a context manager of type {}", file.type_name()));
                }
                files.push(file.clone());
                target.as_ref().map_or(Ok(()), |target| self.assign(target, file, f))
            });
            if let Err(error) = opened {
                close_files(&files, Err(error))?;
            }
        }
        Ok(files)
    }

    /// Goes on after the last statement of a block inside of another.
    fn block_ended(&mut self, f: &mut Frame, levels: &mut Vec<Level>, blocks: &mut Blocks) -> R<Step> {
        let Some(stmt) = parent(levels, blocks) else { return lost() };
        let Some(level) = levels.last_mut() else { return lost() };
        let again = match (&stmt.kind, &mut level.around) {
            (StmtKind::While(cond, ..), Around::While) => {
                self.set_line(stmt.line);
                self.test(cond, f)
            }
            (StmtKind::For(target, ..), Around::For(items)) => {
                self.set_line(stmt.line);
                items.bind(self, target, f)
            }
            _ => Ok(false),
        };
        if matches!(again, Ok(true)) {
            level.at = 0;
            return Ok(Step::Inside);
        }
        let around = self.leave_block(f, levels, blocks);
        again?;
        match around {
            Some(Around::While | Around::For(_) | Around::Try) => {
                push(levels, blocks, Around::Branch(false), stmt)?;
                Ok(Step::Inside)
            }
            Some(Around::With(files)) => close_files(&files, Ok(Flow::Normal)).map(|_| Step::Done),
            _ => Ok(Step::Done),
        }
    }

    /// Removes the innermost block. What was caught for it is handled then.
    fn leave_block(&mut self, f: &mut Frame, levels: &mut Vec<Level>, blocks: &mut Blocks) -> Option<Around> {
        let stmt = parent(levels, blocks);
        blocks.pop();
        let around = levels.pop()?.around;
        if let Around::Handler(at, _) = &around {
            self.handling.pop();
            if let Some(StmtKind::Try { handlers, .. }) = stmt.map(|stmt| &stmt.kind)
                && let Some(name) = handlers.get(*at).and_then(|handler| handler.name.as_ref())
            {
                self.store(name, Value::Undef, f);
            }
        }
        Some(around)
    }

    /// Leaves blocks up to the one that takes the error, `break` or `continue`. Returns what the
    /// function ends with if there is none.
    fn unwind(
        &mut self,
        mut left: R<Flow>,
        f: &mut Frame,
        levels: &mut Vec<Level>,
        blocks: &mut Blocks,
    ) -> Option<R<Flow>> {
        loop {
            if let Err(error) = left {
                let stmt = blocks.last().zip(levels.last()).and_then(|(block, level)| block.get(level.at));
                left = Err(match stmt {
                    Some(stmt) => self.leave(stmt, error),
                    None => error,
                });
            }
            if let Some(Level { at, around: Around::While | Around::For(_) }) = levels.last_mut()
                && matches!(left, Ok(Flow::Continue))
            {
                *at = usize::MAX;
                return None;
            }
            let stmt = parent(levels, blocks);
            left = match (self.leave_block(f, levels, blocks), left) {
                (None | Some(Around::Function), left) => return Some(left),
                (Some(Around::While | Around::For(_)), Ok(Flow::Break)) => {
                    if let Some(level) = levels.last_mut() {
                        level.at = level.at.saturating_add(1);
                    }
                    return None;
                }
                (Some(Around::Try), Err(Ex::Py(exc))) => {
                    let Some(stmt) = stmt else { return Some(lost()) };
                    let StmtKind::Try { handlers, .. } = &stmt.kind else { return Some(lost()) };
                    match self.handler(handlers, &exc, f) {
                        Ok(Some(at)) => return push(levels, blocks, Around::Handler(at, exc), stmt).err().map(Err),
                        Ok(None) => Err(Ex::Py(exc)),
                        Err(error) => Err(error),
                    }
                }
                (Some(Around::With(files)), left) => close_files(&files, left),
                (_, left) => left,
            };
        }
    }
}

/// Closes the files of a `with` block that ended in `result`.
fn close_files(files: &[Value], result: R<Flow>) -> R<Flow> {
    files.iter().rev().fold(result, |result, file| Interp::leave_file(file, result))
}
