//! Generator functions. One that yields keeps what it takes to go on from there: the blocks it is
//! in, with the state of the statement around each. Only the statements that yield somewhere inside
//! run here; the others run as they do in any function.

use super::ast::{Expr, FuncDef, Stmt, StmtKind};
use super::interp::{Cursor, Ex, Flow, Frame, Interp, Iter, MAX_DEPTH, R, unsupported};
use super::library::Trace;
use super::objects::Obj;
use super::parser::notices_exit;
use super::value::{ExcKind, ExcObj, Value, mark_unreproducible};
use smallvec::{SmallVec, smallvec};
use std::cell::Cell;
use std::rc::Rc;

thread_local! {
    /// How many generators wait at a `yield` inside a statement that notices if they are given up.
    static WAITING: Cell<usize> = const { Cell::new(0) };
}

/// Whether giving up some generator would run code.
pub fn any_waits() -> bool {
    WAITING.with(|count| count.get() != 0)
}

pub struct Generator {
    def: Rc<FuncDef>,
    frame: Frame,
    /// The line of the `yield` it waits at.
    line: u32,
    /// The blocks it is in, outermost first.
    levels: Vec<Level>,
    waiting: Waiting,
    /// Whether it is one of `WAITING`.
    waits: bool,
}

/// What a generator goes on with at its `yield`.
pub enum Resume {
    Next,
    Send(Value),
    Throw(Rc<ExcObj>),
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
    /// The `finally` of a `try`, and how what came before it ended.
    Finally(Box<R<Flow>>),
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
    /// In a box, which keeps the code that drops the others small.
    Held(Box<Held>),
}

enum Held {
    /// The iterator of a `yield from`.
    From(Value),
    /// What such an iterator returned or raised at its end.
    Ended(R<Value>),
    /// What was sent or thrown, for the iterator of a `yield from` or, if there is none, the `yield`.
    Passed(Resume, Option<Value>),
}

impl Held {
    fn boxed(self) -> Waiting {
        Waiting::Held(Box::new(self))
    }
}

impl Waiting {
    /// Takes in what is sent or thrown.
    #[cold]
    fn receive(&mut self, how: Resume) -> R<()> {
        let held = match std::mem::replace(self, Self::Start) {
            Self::Held(held) => Some(*held),
            Self::Start if let Resume::Throw(exc) = how => return Err(Ex::Py(exc)),
            Self::Start => None,
            Self::Yield => Some(Held::Ended(Ok(Value::None))),
        };
        *self = match (how, held) {
            (Resume::Send(sent), Some(Held::Ended(_))) => Held::Ended(Ok(sent)).boxed(),
            (Resume::Send(Value::None), Some(Held::From(source))) => Held::From(source).boxed(),
            (how, Some(Held::From(source))) => Held::Passed(how, Some(source)).boxed(),
            (how @ Resume::Throw(_), _) => Held::Passed(how, None).boxed(),
            (_, Some(held)) => held.boxed(),
            (_, None) => Self::Start,
        };
        Ok(())
    }
}

/// The statements of each level.
type Blocks<'a> = SmallVec<[&'a [Stmt]; 8]>;

impl Generator {
    pub fn new(def: Rc<FuncDef>, frame: Frame) -> Self {
        let levels = vec![Level { at: 0, around: Around::Function }];
        Self { def, frame, line: 0, levels, waiting: Waiting::Start, waits: false }
    }

    fn set_waits(&mut self, waits: bool) {
        if self.waits != waits {
            let change = |count: usize| if waits { count.saturating_add(1) } else { count.saturating_sub(1) };
            WAITING.with(|count| count.set(change(count.get())));
            self.waits = waits;
        }
    }

    /// Whether a statement around the `yield` it waits at runs code if the generator is given up.
    #[inline(never)]
    fn would_notice(&self) -> bool {
        let mut block = Some(self.def.body.as_slice());
        self.levels.iter().zip(self.levels.iter().skip(1)).any(|(outer, level)| {
            let stmt = block.and_then(|block| block.get(outer.at));
            block = stmt.and_then(|stmt| level.around.block(stmt));
            match (&level.around, stmt.map(|stmt| &stmt.kind)) {
                (Around::With(managers), _) => !managers.iter().all(is_file),
                (Around::Try, Some(StmtKind::Try { handlers, finally, .. })) => {
                    !finally.is_empty() || handlers.iter().any(notices_exit)
                }
                (Around::Handler(..) | Around::Branch(_), Some(StmtKind::Try { finally, .. })) => !finally.is_empty(),
                _ => false,
            }
        })
    }
}

/// `CPython` runs the rest at once where the last reference goes. Where `give_up` does not, that
/// place is not known, so `CPython` has to run the program.
impl Drop for Generator {
    fn drop(&mut self) {
        if self.waits {
            self.set_waits(false);
            mark_unreproducible("a generator given up where it waits to clean up");
        }
    }
}

/// Whether a generator does something with what it is sent, if it is one.
fn sends(value: &Value) -> Option<bool> {
    let Value::Iter(iter) = value else { return None };
    let iter = iter.borrow();
    iter.is_generator().then(|| !matches!(*iter, Iter::Gen(_)))
}

fn is_file(manager: &Value) -> bool {
    matches!(manager, Value::Obj(obj) if matches!(&**obj, Obj::File(_)))
}

/// The `finally` of a `try` statement.
fn finally(stmt: &Stmt) -> Option<&[Stmt]> {
    match &stmt.kind {
        StmtKind::Try { finally, .. } if !finally.is_empty() => Some(finally),
        _ => None,
    }
}

impl Around {
    /// The block of `stmt` that this is.
    #[inline]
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
            (StmtKind::Try { finally, .. }, Self::Finally(_)) => finally,
            (StmtKind::Match(_, cases), Self::Case(at)) => &cases.get(*at)?.body,
            _ => return None,
        })
    }

    /// The exception it handles.
    fn handled(&self) -> Option<&Rc<ExcObj>> {
        match self {
            Self::Handler(_, exc) => Some(exc),
            Self::Finally(before) => match &**before {
                Err(Ex::Py(exc)) => Some(exc),
                _ => None,
            },
            _ => None,
        }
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
    pub(super) fn resume(&mut self, generator: &mut Generator, how: Resume) -> R<Option<Value>> {
        if self.stack.len() >= MAX_DEPTH {
            return unsupported("recursion depth beyond the native limit");
        }
        if !matches!(how, Resume::Next) {
            generator.waiting.receive(how)?;
        }
        self.stack.push((generator.def.label, generator.line));
        // Most of what waits for another generator only hands on its items, and goes on waiting.
        if !generator.waits
            && let Waiting::Held(held) = &generator.waiting
            && let Held::From(source) = &**held
            && !generator.levels.iter().any(|level| matches!(level.around, Around::Handler(..) | Around::Finally(_)))
        {
            let next = self.delegate(source);
            if let Ok(Some(value)) = next {
                self.stack.pop();
                return Ok(Some(value));
            }
            generator.waiting = Held::Ended(next.map(|_| std::mem::replace(&mut self.returned, Value::None))).boxed();
        }
        generator.set_waits(false);
        let Generator { def, frame, line, levels, waiting, .. } = generator;
        let handling = self.handling.len();
        let result = self.run_generator(def, frame, levels, waiting);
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
        if generator.def.notices && matches!(result, Ok(Some(_))) && generator.would_notice() {
            generator.set_waits(true);
        }
        result
    }

    /// Goes on with the generator `source`. At its end, `self.returned` is what it returned.
    pub(super) fn drive(&mut self, source: &Value, how: Resume) -> R<Option<Value>> {
        let Value::Iter(cell) = source else { return lost() };
        self.returned = Value::None;
        let mut state = {
            let mut state = cell.borrow_mut();
            match (&*state, &how) {
                (Iter::Running, _) => return Err(Self::exc(ExcKind::ValueError, "generator already executing")),
                (Iter::GenDone, Resume::Throw(exc)) => return Err(Ex::Py(exc.clone())),
                (Iter::GenDone, _) => return Ok(None),
                (Iter::Function(generator), Resume::Send(sent))
                    if matches!(generator.waiting, Waiting::Start) && !matches!(sent, Value::None) =>
                {
                    return Err(Self::type_error("can't send non-None value to a just-started generator"));
                }
                (Iter::Function(_), _) | (Iter::Gen(_), Resume::Next | Resume::Throw(_)) => {}
                _ => return unsupported("sending to this iterator"),
            }
            std::mem::replace(&mut *state, Iter::Running)
        };
        let result = match (&mut state, how) {
            (Iter::Function(generator), how) => self.resume(generator, how),
            (_, Resume::Throw(exc)) => Err(Ex::Py(exc)),
            (Iter::Gen(generator), _) => self.gen_next(generator),
            _ => lost(),
        };
        *cell.borrow_mut() = if matches!(result, Ok(Some(_))) { state } else { Iter::GenDone };
        result
    }

    /// `generator.close()`.
    pub(super) fn close(&mut self, source: &Value) -> R<Value> {
        let exit = Rc::new(ExcObj::new(ExcKind::GeneratorExit, Vec::new(), true));
        exit.library.set(Trace::Unknown);
        match self.drive(source, Resume::Throw(exit)) {
            Ok(Some(_)) => Err(Self::exc(ExcKind::RuntimeError, "generator ignored GeneratorExit")),
            Ok(None) => Ok(std::mem::replace(&mut self.returned, Value::None)),
            Err(Ex::Py(exc)) if exc.kind == ExcKind::GeneratorExit => Ok(Value::None),
            Err(error) => Err(error),
        }
    }

    /// The `StopIteration` with what a generator returned.
    pub(super) fn stop_iteration(&mut self) -> Ex {
        let args = match std::mem::replace(&mut self.returned, Value::None) {
            Value::None => Vec::new(),
            value => vec![value],
        };
        Ex::Py(Rc::new(ExcObj::new(ExcKind::StopIteration, args, true)))
    }

    /// A method of a generator, if `receiver` is one.
    pub(super) fn generator_method(&mut self, receiver: &Value, name: &str, args: &[Value]) -> Option<R<Value>> {
        let Value::Iter(cell) = receiver else { return None };
        if !cell.borrow().is_generator() {
            return None;
        }
        let how = match (name, args) {
            ("close", []) => return Some(self.close(receiver)),
            ("send", [value]) => Resume::Send(value.clone()),
            ("throw", [value]) => match self.normalize_exception(value.clone()) {
                Ok(exc) => {
                    exc.library.set(Trace::Unknown);
                    Resume::Throw(exc)
                }
                Err(_) => return Some(unsupported("throw() of this object")),
            },
            _ => return Some(unsupported(format!("{name}() of a generator"))),
        };
        Some(self.drive(receiver, how).and_then(|value| value.ok_or_else(|| self.stop_iteration())))
    }

    /// Ends the loop over `items` that ended in `result`. If nothing else holds a generator there,
    /// it ends as well.
    pub(super) fn give_up(&mut self, items: &Cursor, result: R<Flow>) -> R<Flow> {
        let Some(source) = items.shared() else { return result };
        if matches!(result, Err(Ex::Unsupported(_))) {
            return result;
        }
        let (raised, line) = (self.raised, self.line());
        let given = self.give_up_iterator(source);
        self.raised = raised;
        self.set_line(line);
        given.and(result)
    }

    fn give_up_iterator(&mut self, source: &Value) -> R<()> {
        let Value::Iter(cell) = source else { return Ok(()) };
        if Rc::strong_count(cell) != 1 {
            return Ok(());
        }
        let held = match &mut *cell.borrow_mut() {
            Iter::Function(_) => None,
            Iter::Enumerate(inner, _) | Iter::Islice(inner, ..) => Some(vec![std::mem::replace(inner, Value::None)]),
            Iter::Zip(inner, _) => Some(std::mem::take(inner)),
            _ => return Ok(()),
        };
        if let Some(held) = held {
            return held.iter().try_for_each(|inner| self.give_up_iterator(inner));
        }
        match self.close(source) {
            // `CPython` would print it and go on.
            Err(Ex::Py(_)) => unsupported("an error while a generator is given up"),
            result => result.map(|_| ()),
        }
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
        def: &FuncDef,
        f: &mut Frame,
        levels: &mut Vec<Level>,
        waiting: &mut Waiting,
    ) -> R<Flow> {
        let mut blocks: Blocks = smallvec![&*def.body];
        for (outer, level) in levels.iter().zip(levels.iter().skip(1)) {
            let stmt = blocks.last().and_then(|block| block.get(outer.at));
            let Some(block) = stmt.and_then(|stmt| level.around.block(stmt)) else { return lost() };
            blocks.push(block);
            if let Some(exc) = level.around.handled() {
                self.handling.push(exc.clone());
            }
        }
        loop {
            let (Some(level), Some(block)) = (levels.last_mut(), blocks.last()) else { return lost() };
            let step = match block.get(level.at) {
                _ if self.out.overflowed => return unsupported("native output buffer limit exceeded"),
                Some(stmt) if stmt.yields => self.yielding(stmt, f, (levels, &mut blocks), (waiting, def.notices)),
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
        (waiting, notices): (&mut Waiting, bool),
    ) -> R<Step> {
        self.set_line(stmt.line);
        let around = match &stmt.kind {
            StmtKind::Yield { targets, value, from } => {
                let mut sent = Value::None;
                let mut answer = None;
                let source = match (std::mem::replace(waiting, Waiting::Start), value) {
                    (Waiting::Yield, _) => None,
                    (Waiting::Start, None) => Some(Value::None),
                    (Waiting::Start, Some(value)) if *from => {
                        let value = self.eval(value, f)?;
                        Some(self.iter_value(&value)?)
                    }
                    (Waiting::Start, Some(value)) => Some(self.eval(value, f)?),
                    (Waiting::Held(held), _) => match *held {
                        Held::Ended(end) => {
                            sent = end?;
                            None
                        }
                        Held::From(source) => Some(source),
                        Held::Passed(how, source) => {
                            let (source, value) = self.pass_on(how, source, levels)?;
                            answer = Some(value);
                            Some(source)
                        }
                    },
                };
                if let Some(source) = source {
                    let value = match answer {
                        Some(value) => value,
                        None if *from => self.delegate(&source)?,
                        None => Some(Value::None),
                    };
                    if let Some(value) = value {
                        let (next, value) =
                            if *from { (Held::From(source).boxed(), value) } else { (Waiting::Yield, source) };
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
            StmtKind::With(items, _) => match self.enter_managers(stmt.line, items, f, notices)? {
                Some(managers) => Around::With(managers),
                None => return Ok(Step::Done),
            },
            _ => return unsupported("yield in this statement"),
        };
        push(levels, blocks, around, stmt)?;
        Ok(Step::Inside)
    }

    /// Hands what was sent or thrown to the iterator of a `yield from`, and gives its answer.
    #[cold]
    fn pass_on(&mut self, how: Resume, source: Option<Value>, levels: &[Level]) -> R<(Value, Option<Value>)> {
        match (how, source) {
            (Resume::Throw(exc), source) => {
                let Some(source) = source.filter(|source| sends(source).is_some()) else {
                    return Err(self.thrown(exc, levels));
                };
                if exc.kind == ExcKind::GeneratorExit {
                    self.close(&source)?;
                    return Err(self.thrown(exc, levels));
                }
                let value = self.drive(&source, Resume::Throw(exc)).map_err(|error| match error {
                    Ex::Py(exc) => self.thrown(exc, levels),
                    Ex::Unsupported(_) => error,
                })?;
                Ok((source, value))
            }
            (how, Some(source)) => {
                let how = match sends(&source) {
                    Some(true) => how,
                    Some(false) => Resume::Next,
                    None => return unsupported("sending to this iterator"),
                };
                let value = self.drive(&source, how)?;
                Ok((source, value))
            }
            _ => lost(),
        }
    }

    /// An exception thrown into a generator, whose context is what the generator itself handles.
    fn thrown(&self, exc: Rc<ExcObj>, levels: &[Level]) -> Ex {
        if let Some(handled) = levels.iter().rev().find_map(|level| level.around.handled()) {
            if !Rc::ptr_eq(handled, &exc) {
                let context = |error: &Rc<ExcObj>| error.context.borrow().clone();
                if std::iter::successors(context(handled), context).any(|error| Rc::ptr_eq(&error, &exc)) {
                    return Ex::Unsupported("an exception in the context of its own context".into());
                }
                *exc.context.borrow_mut() = Some(handled.clone());
            }
        } else if exc.traceback.borrow().is_empty() {
            exc.traceback.borrow_mut().clone_from(&self.stack);
        }
        Ex::Py(exc)
    }

    /// The entered managers of a `with`, unless one of them suppressed an error of a later one.
    #[inline(never)]
    fn enter_managers(
        &mut self,
        line: u32,
        items: &[(Expr, Option<Expr>)],
        f: &mut Frame,
        notices: bool,
    ) -> R<Option<Vec<Value>>> {
        let mut managers = Vec::with_capacity(items.len());
        for (context, target) in items {
            let entered = self.eval(context, f).and_then(|manager| {
                if !notices && !is_file(&manager) {
                    return unsupported(format!("yield under a context manager of type {}", manager.type_name()));
                }
                let entered = self.enter_manager(&manager)?;
                managers.push(manager);
                target.as_ref().map_or(Ok(()), |target| self.assign(target, entered, f))
            });
            if let Err(error) = entered {
                return self.leave_managers(&managers, Err(error), line).map(|_| None);
            }
        }
        Ok(Some(managers))
    }

    #[inline(never)]
    fn leave_managers(&mut self, managers: &[Value], result: R<Flow>, line: u32) -> R<Flow> {
        managers.iter().rev().fold(result, |result, manager| self.leave_manager(manager, result, line))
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
            Some(Around::With(managers)) => {
                self.leave_managers(&managers, Ok(Flow::Normal), stmt.line).map(|_| Step::Done)
            }
            Some(Around::Finally(before)) => {
                if let Err(Ex::Py(exc)) = &*before {
                    self.raise_again(exc, self.stack.len().saturating_sub(1));
                }
                (*before).map(|flow| if matches!(flow, Flow::Normal) { Step::Done } else { Step::Left(flow) })
            }
            _ if finally(stmt).is_some() => {
                push(levels, blocks, Around::Finally(Box::new(Ok(Flow::Normal))), stmt)?;
                Ok(Step::Inside)
            }
            _ => Ok(Step::Done),
        }
    }

    /// Removes the innermost block. What was caught for it is handled then.
    fn leave_block(&mut self, f: &mut Frame, levels: &mut Vec<Level>, blocks: &mut Blocks) -> Option<Around> {
        let stmt = parent(levels, blocks);
        blocks.pop();
        let around = levels.pop()?.around;
        if around.handled().is_some() {
            self.handling.pop();
        }
        if let Around::Handler(at, _) = &around
            && let Some(StmtKind::Try { handlers, .. }) = stmt.map(|stmt| &stmt.kind)
            && let Some(name) = handlers.get(*at).and_then(|handler| handler.name.as_ref())
        {
            self.store(name, Value::Undef, f);
        }
        Some(around)
    }

    /// Leaves blocks up to the one that takes the error, `break` or `continue`. Returns what the
    /// function ends with if there is none.
    #[inline(never)]
    fn unwind(
        &mut self,
        mut left: R<Flow>,
        f: &mut Frame,
        levels: &mut Vec<Level>,
        blocks: &mut Blocks,
    ) -> Option<R<Flow>> {
        loop {
            let mut ended = false;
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
            let Some(stmt) = parent(levels, blocks) else { return Some(left) };
            let around = self.leave_block(f, levels, blocks);
            if let Some(Around::For(items)) = &around
                && any_waits()
            {
                left = self.give_up(items, left);
            }
            left = match (around, left) {
                (None | Some(Around::Function), left) => return Some(left),
                (Some(Around::While | Around::For(_)), Ok(Flow::Break)) => {
                    if let Some(level) = levels.last_mut() {
                        level.at = level.at.saturating_add(1);
                    }
                    return None;
                }
                (Some(Around::Try), Err(Ex::Py(exc))) => {
                    let StmtKind::Try { handlers, .. } = &stmt.kind else { return Some(lost()) };
                    match self.handler(handlers, &exc, f) {
                        Ok(Some(at)) => return push(levels, blocks, Around::Handler(at, exc), stmt).err().map(Err),
                        Ok(None) => Err(Ex::Py(exc)),
                        Err(error) => Err(error),
                    }
                }
                (Some(Around::With(managers)), left) => {
                    let left = self.leave_managers(&managers, left, stmt.line);
                    if matches!(left, Ok(Flow::Normal)) {
                        if let Some(level) = levels.last_mut() {
                            level.at = level.at.saturating_add(1);
                        }
                        return None;
                    }
                    left
                }
                (Some(Around::Finally(_)), left) => {
                    ended = true;
                    left
                }
                (_, left) => left,
            };
            if ended || finally(stmt).is_none() || matches!(left, Err(Ex::Unsupported(_))) {
                continue;
            }
            if let Err(Ex::Py(exc)) = &left {
                self.handle(exc);
            }
            return push(levels, blocks, Around::Finally(Box::new(left)), stmt).err().map(Err);
        }
    }
}
