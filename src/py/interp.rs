//! Tree-walking evaluator. Output is buffered until the first external side effect so
//! that any unsupported operation before that point can transparently re-run in CPython.

use super::ast::*;
use super::objects::{Obj, ViewKind};
use super::value::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;

pub enum Ex {
    Py(Rc<ExcObj>),
    Unsupported(String),
}

pub type R<T> = Result<T, Ex>;

pub fn unsupported<T>(message: impl Into<String>) -> R<T> {
    Err(Ex::Unsupported(message.into()))
}

pub enum Flow {
    Normal,
    Break,
    Continue,
    Return(Value),
}

pub struct Frame {
    pub slots: Vec<Value>,
    pub closure: Rc<[Rc<RefCell<Value>>]>,
    /// Class that defined the running method, for zero-argument `super()`.
    pub owner: Option<Rc<ClassObj>>,
}

impl Frame {
    pub fn empty() -> Frame {
        Frame {
            slots: Vec::new(),
            closure: Rc::from(Vec::new()),
            owner: None,
        }
    }
}

pub enum Iter {
    List(Rc<RefCell<Vec<Value>>>, usize),
    Tuple(Rc<[Value]>, usize),
    Values(std::vec::IntoIter<Value>),
    Range(i64, i64, i64),
    Str(Rc<str>, usize),
    Bytes(Rc<[u8]>, usize),
    Dict(Rc<RefCell<Dict>>, usize, usize, ViewKind),
    Gen(Box<GenState>),
    Zip(Vec<Value>, bool),
    Enumerate(Value, i64),
    Map(Value, Vec<Value>),
    Filter(Value, Value),
    Reversed(Rc<RefCell<Vec<Value>>>, usize),
    Chain(Vec<Value>, usize),
    Count(i64, i64),
    Islice(Value, i64, i64, i64, i64),
    Lines(Rc<Obj>),
    Walk(Box<super::modules::WalkState>),
    /// A user object implementing `__next__`.
    User(Value),
    Running,
    Done,
}

pub struct GenState {
    pub comp: Rc<Comp>,
    pub frame: Frame,
    pub stack: Vec<Value>,
}

// ------------------------------------------------------------------ output

pub struct Output {
    pub committed: bool,
    pub strict: bool,
    pub overflowed: bool,
    log: Vec<(u8, Vec<u8>)>,
    log_size: usize,
    stdout: Vec<u8>,
    stdout_tty: bool,
    pub broken_pipe: bool,
}

const STDOUT_BUFFER: usize = 8192;
const LOG_LIMIT: usize = 64 << 20;

impl Output {
    pub fn new() -> Output {
        Output {
            committed: false,
            strict: false,
            overflowed: false,
            log: Vec::new(),
            log_size: 0,
            stdout: Vec::new(),
            stdout_tty: unsafe { libc::isatty(1) } == 1,
            broken_pipe: false,
        }
    }

    pub fn stdout(&mut self, bytes: &[u8]) {
        self.stdout.extend_from_slice(bytes);
        if self.stdout_tty {
            if bytes.contains(&b'\n') {
                self.flush_stdout();
            }
        } else if self.stdout.len() >= STDOUT_BUFFER {
            self.flush_stdout();
        }
    }

    pub fn stderr(&mut self, bytes: &[u8]) {
        self.sink(2, bytes.to_vec());
    }

    pub fn flush_stdout(&mut self) {
        if !self.stdout.is_empty() {
            let data = std::mem::take(&mut self.stdout);
            self.sink(1, data);
        }
    }

    fn sink(&mut self, fd: u8, data: Vec<u8>) {
        if self.overflowed {
            return;
        }
        if !self.strict && self.log_size.saturating_add(data.len()) > LOG_LIMIT {
            self.overflowed = true;
            return;
        }
        if self.committed {
            write_fd(fd, &data, &mut self.broken_pipe);
        } else {
            self.log_size += data.len();
            self.log.push((fd, data));
            if self.log_size > LOG_LIMIT {
                self.commit();
            }
        }
    }

    /// Emit everything logged so far; after this the run can no longer fall back.
    pub fn commit(&mut self) {
        if self.committed {
            return;
        }
        self.committed = true;
        for (fd, data) in std::mem::take(&mut self.log) {
            write_fd(fd, &data, &mut self.broken_pipe);
        }
    }

    pub fn finish(&mut self) {
        self.flush_stdout();
        self.commit();
    }
}

fn write_fd(fd: u8, data: &[u8], broken: &mut bool) {
    let result = if fd == 1 {
        let mut out = std::io::stdout().lock();
        out.write_all(data).and_then(|_| out.flush())
    } else {
        std::io::stderr().lock().write_all(data)
    };
    if let Err(error) = result
        && fd == 1
        && error.kind() == std::io::ErrorKind::BrokenPipe
    {
        *broken = true;
    }
}

// ------------------------------------------------------------------ interpreter

pub struct Interp {
    pub strict: bool,
    pub globals: Vec<Value>,
    pub global_names: Vec<Rc<str>>,
    pub out: Output,
    pub stack: Vec<(Rc<str>, u32)>,
    pub handling: Vec<Rc<ExcObj>>,
    pub argv: Value,
    pub environ: Value,
    pub optimize: bool,
    pub regex_cache: HashMap<(Rc<str>, i64), Rc<super::objects::Pattern>>,
    pub script_dir: Option<std::path::PathBuf>,
    pub stdin_consumed: bool,
    pub stdin_buffer: Option<(String, usize)>,
    /// Run subprocesses, writes and stdin reads natively in automatic mode.
    pub native_effects: bool,
}

const MAX_DEPTH: usize = 900;

impl Interp {
    pub fn new(global_names: Vec<Rc<str>>, argv: Vec<String>) -> Interp {
        let mut environ = Map::default();
        for (key, value) in std::env::vars_os() {
            if let (Some(k), Some(v)) = (key.to_str(), value.to_str()) {
                environ.insert(Key(Value::str(k)), Value::str(v));
            }
        }
        Interp {
            strict: false,
            globals: vec![Value::Undef; global_names.len()],
            global_names,
            out: Output::new(),
            stack: Vec::new(),
            handling: Vec::new(),
            argv: Value::list(argv.into_iter().map(Value::string).collect()),
            environ: Value::dict(environ),
            optimize: false,
            regex_cache: HashMap::new(),
            script_dir: None,
            stdin_consumed: false,
            stdin_buffer: None,
            native_effects: std::env::var_os("PR_YTHON_EFFECTS").is_none_or(|v| v != "cpython"),
        }
    }

    /// Mark the point after which a CPython re-run would repeat side effects.
    pub fn commit(&mut self) -> R<()> {
        if !self.strict && !self.native_effects {
            return unsupported("external side effect delegated by PR_YTHON_EFFECTS=cpython");
        }
        self.out.commit();
        Ok(())
    }

    // -------------------------------------------------------------- errors

    pub fn exc(&self, kind: ExcKind, message: impl Into<String>) -> Ex {
        Ex::Py(Rc::new(ExcObj::new(kind, vec![Value::string(message.into())], true)))
    }

    pub fn exc_inexact(&self, kind: ExcKind, message: impl Into<String>) -> Ex {
        Ex::Py(Rc::new(ExcObj::new(kind, vec![Value::string(message.into())], false)))
    }

    pub fn type_error(&self, message: impl Into<String>) -> Ex {
        self.exc(ExcKind::TypeError, message)
    }

    pub fn os_error(&self, error: &std::io::Error, path: &str) -> Ex {
        self.os_error2(error, path, None)
    }

    pub fn os_error2(&self, error: &std::io::Error, path: &str, path2: Option<&str>) -> Ex {
        let Some(code) = error.raw_os_error() else {
            return Ex::Unsupported(format!("I/O error without errno: {error}"));
        };
        let kind = match code {
            libc::ENOENT => ExcKind::FileNotFoundError,
            libc::EEXIST => ExcKind::FileExistsError,
            libc::EISDIR => ExcKind::IsADirectoryError,
            libc::ENOTDIR => ExcKind::NotADirectoryError,
            libc::EACCES | libc::EPERM => ExcKind::PermissionError,
            _ => ExcKind::OSError,
        };
        let text = std::io::Error::from_raw_os_error(code).to_string();
        let strerror = text
            .rsplit_once(" (os error")
            .map(|(head, _)| head.to_string())
            .unwrap_or(text);
        let mut message = format!("[Errno {code}] {strerror}: {}", Value::str(path).repr_string());
        if let Some(other) = path2 {
            message.push_str(&format!(" -> {}", Value::str(other).repr_string()));
        }
        let mut obj = ExcObj::new(kind, vec![Value::Int(code as i64), Value::string(strerror.clone())], true);
        obj.attrs = vec![
            ("errno", Value::Int(code as i64)),
            ("strerror", Value::string(strerror)),
            ("filename", Value::str(path)),
            ("filename2", path2.map(Value::str).unwrap_or(Value::None)),
        ];
        obj.message = Some(Rc::from(message));
        Ex::Py(Rc::new(obj))
    }

    // -------------------------------------------------------------- variables

    pub fn load(&mut self, name: &Name, f: &Frame) -> R<Value> {
        let value = match name.var.get() {
            Var::Local(slot) => match &f.slots[slot as usize] {
                Value::Cell(cell) => cell.borrow().clone(),
                other => other.clone(),
            },
            Var::Free(index) => f.closure[index as usize].borrow().clone(),
            Var::Global(slot) => {
                let value = self.globals[slot as usize].clone();
                if matches!(value, Value::Undef) {
                    if let Some(builtin) = super::builtins::builtin_value(&name.id) {
                        return Ok(builtin);
                    }
                    return Err(self.exc(
                        ExcKind::NameError,
                        format!("name '{}' is not defined", name.id),
                    ));
                }
                value
            }
            Var::Unresolved => return unsupported("unresolved name"),
        };
        if matches!(value, Value::Undef) {
            return Err(match name.var.get() {
                Var::Free(_) => self.exc(
                    ExcKind::NameError,
                    format!(
                        "cannot access free variable '{}' where it is not associated with a value in enclosing scope",
                        name.id
                    ),
                ),
                _ => self.exc(
                    ExcKind::UnboundLocalError,
                    format!(
                        "cannot access local variable '{}' where it is not associated with a value",
                        name.id
                    ),
                ),
            });
        }
        Ok(value)
    }

    pub fn store(&mut self, name: &Name, value: Value, f: &mut Frame) {
        match name.var.get() {
            Var::Local(slot) => match &f.slots[slot as usize] {
                Value::Cell(cell) => *cell.borrow_mut() = value,
                _ => f.slots[slot as usize] = value,
            },
            Var::Free(index) => *f.closure[index as usize].borrow_mut() = value,
            Var::Global(slot) => self.globals[slot as usize] = value,
            Var::Unresolved => {}
        }
    }

    fn delete(&mut self, name: &Name, f: &mut Frame) -> R<()> {
        self.load(name, f)?;
        self.store(name, Value::Undef, f);
        Ok(())
    }

    pub fn set_global(&mut self, name: &str, value: Value) {
        if let Some(index) = self.global_names.iter().position(|n| &**n == name) {
            self.globals[index] = value;
        }
    }

    // -------------------------------------------------------------- statements

    pub fn run_module(&mut self, module: &Module) -> R<()> {
        let mut frame = Frame::empty();
        self.stack.push((Rc::from("<module>"), 0));
        match self.block(&module.body, &mut frame)? {
            Flow::Normal => Ok(()),
            _ => unsupported("unexpected control flow at module level"),
        }
    }

    pub fn block(&mut self, body: &[Stmt], f: &mut Frame) -> R<Flow> {
        for stmt in body {
            if self.out.overflowed {
                return unsupported("native output buffer limit exceeded");
            }
            match self.stmt(stmt, f) {
                Ok(Flow::Normal) => {}
                Ok(flow) => return Ok(flow),
                Err(Ex::Py(exc)) => {
                    if exc.traceback.borrow().is_empty() {
                        *exc.traceback.borrow_mut() = self.stack.clone();
                    }
                    return Err(Ex::Py(exc));
                }
                Err(other) => return Err(other),
            }
        }
        Ok(Flow::Normal)
    }

    fn stmt(&mut self, stmt: &Stmt, f: &mut Frame) -> R<Flow> {
        if let Some(top) = self.stack.last_mut() {
            top.1 = stmt.line;
        }
        match &stmt.kind {
            StmtKind::Expr(e) => {
                self.eval(e, f)?;
            }
            StmtKind::Assign(targets, value) => {
                let value = self.eval(value, f)?;
                for target in targets {
                    self.assign(target, value.clone(), f)?;
                }
            }
            StmtKind::AugAssign(target, op, value) => self.aug_assign(target, *op, value, f)?,
            StmtKind::AnnAssign(target, value, _) => {
                if let Some(value) = value {
                    let value = self.eval(value, f)?;
                    self.assign(target, value, f)?;
                }
            }
            StmtKind::If(cond, body, orelse) => {
                let test = self.eval(cond, f)?;
                return if self.truthy(&test)? {
                    self.block(body, f)
                } else {
                    self.block(orelse, f)
                };
            }
            StmtKind::While(cond, body, orelse) => {
                loop {
                    let test = self.eval(cond, f)?;
                    if !self.truthy(&test)? {
                        return self.block(orelse, f);
                    }
                    match self.block(body, f)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
            }
            StmtKind::For(target, iter, body, orelse) => {
                let iterable = self.eval(iter, f)?;
                // Fast path for ranges.
                if let Value::Range(r) = &iterable {
                    let (start, stop, step) = **r;
                    let mut i = start;
                    while (step > 0 && i < stop) || (step < 0 && i > stop) {
                        self.assign(target, Value::Int(i), f)?;
                        match self.block(body, f)? {
                            Flow::Break => return Ok(Flow::Normal),
                            Flow::Return(v) => return Ok(Flow::Return(v)),
                            _ => {}
                        }
                        i = match i.checked_add(step) {
                            Some(next) => next,
                            None => break,
                        };
                    }
                    return self.block(orelse, f);
                }
                let it = self.iter(&iterable)?;
                while let Some(item) = self.next(&it)? {
                    self.assign(target, item, f)?;
                    match self.block(body, f)? {
                        Flow::Break => return Ok(Flow::Normal),
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
                return self.block(orelse, f);
            }
            StmtKind::Break => return Ok(Flow::Break),
            StmtKind::Continue => return Ok(Flow::Continue),
            StmtKind::Pass | StmtKind::Global(_) | StmtKind::Nonlocal(_) => {}
            StmtKind::Return(value) => {
                let value = match value {
                    Some(e) => self.eval(e, f)?,
                    None => Value::None,
                };
                return Ok(Flow::Return(value));
            }
            StmtKind::Raise(exc, cause) => return Err(self.raise(exc.as_ref(), cause.as_ref(), f)?),
            StmtKind::Try {
                body,
                handlers,
                orelse,
                finally,
            } => return self.try_stmt(body, handlers, orelse, finally, f),
            StmtKind::With(items, body) => return self.with_stmt(items, body, f),
            StmtKind::Def(name, def, decorators) => {
                let mut decos = Vec::with_capacity(decorators.len());
                for d in decorators {
                    decos.push(self.eval(d, f)?);
                }
                let mut func = self.make_function(def, f)?;
                for d in decos.into_iter().rev() {
                    func = self.call(d, vec![func], Vec::new())?;
                }
                self.store(name, func, f);
            }
            StmtKind::Class(name, def) => {
                let class = super::classes::define_class(self, def, f)?;
                self.store(name, class, f);
            }
            StmtKind::Import(names) => {
                for (module, bound, full) in names {
                    let value = super::modules::import(self, module)?;
                    let value = if *full {
                        value
                    } else {
                        super::modules::import(self, module.split('.').next().unwrap())?
                    };
                    self.store(bound, value, f);
                }
            }
            StmtKind::ImportFrom(module, names) => {
                let value = super::modules::import(self, module)?;
                for (attr, bound) in names {
                    let item = super::modules::import_from(self, &value, module, attr)?;
                    self.store(bound, item, f);
                }
            }
            StmtKind::Del(targets) => {
                for target in targets {
                    self.del_target(target, f)?;
                }
            }
            StmtKind::Assert(test, msg) => {
                if !self.optimize {
                    let value = self.eval(test, f)?;
                    if !self.truthy(&value)? {
                        let args = match msg {
                            Some(m) => vec![self.eval(m, f)?],
                            None => Vec::new(),
                        };
                        return Err(Ex::Py(Rc::new(ExcObj::new(ExcKind::AssertionError, args, true))));
                    }
                }
            }
        }
        Ok(Flow::Normal)
    }

    fn raise(&mut self, exc: Option<&Expr>, cause: Option<&Expr>, f: &mut Frame) -> R<Ex> {
        let Some(exc) = exc else {
            return match self.handling.last() {
                Some(current) => Ok(Ex::Py(current.clone())),
                None => Ok(self.exc(ExcKind::RuntimeError, "No active exception to reraise")),
            };
        };
        let value = self.eval(exc, f)?;
        let obj = self.to_exception(value)?;
        if let Some(cause) = cause {
            let cause = self.eval(cause, f)?;
            let cause = match cause {
                Value::None => None,
                other => Some(self.to_exception(other)?),
            };
            *obj.cause.borrow_mut() = cause;
            obj.suppress_context.set(true);
        }
        if let Some(current) = self.handling.last()
            && !Rc::ptr_eq(current, &obj)
            && obj.context.borrow().is_none()
        {
            *obj.context.borrow_mut() = Some(current.clone());
        }
        Ok(Ex::Py(obj))
    }

    fn to_exception(&mut self, value: Value) -> R<Rc<ExcObj>> {
        match value {
            Value::Exc(e) => Ok(e),
            Value::ExcType(kind) => Ok(Rc::new(ExcObj::new(kind, Vec::new(), true))),
            Value::Class(c) if c.exc_base.is_some() => match super::classes::instantiate(self, &c, Vec::new(), Vec::new())? {
                Value::Exc(e) => Ok(e),
                _ => unreachable!(),
            },
            _ => Err(self.type_error("exceptions must derive from BaseException")),
        }
    }

    fn try_stmt(
        &mut self,
        body: &[Stmt],
        handlers: &[ExceptClause],
        orelse: &[Stmt],
        finally: &[Stmt],
        f: &mut Frame,
    ) -> R<Flow> {
        let mut result = self.block(body, f);
        if let Err(Ex::Py(exc)) = &result {
            let exc = exc.clone();
            for handler in handlers {
                let matched = match &handler.kind {
                    None => true,
                    Some(kind) => {
                        let kind = self.eval(kind, f)?;
                        self.exception_matches(&exc, &kind)?
                    }
                };
                if !matched {
                    continue;
                }
                if let Some(name) = &handler.name {
                    self.store(name, Value::Exc(exc.clone()), f);
                }
                self.handling.push(exc.clone());
                let outcome = self.block(&handler.body, f);
                self.handling.pop();
                if let Some(name) = &handler.name {
                    self.store(name, Value::Undef, f);
                }
                if let Err(Ex::Py(new)) = &outcome
                    && !Rc::ptr_eq(new, &exc)
                    && new.context.borrow().is_none()
                {
                    *new.context.borrow_mut() = Some(exc.clone());
                }
                result = outcome;
                break;
            }
        } else if let Ok(Flow::Normal) = result {
            result = self.block(orelse, f);
        }
        if matches!(result, Err(Ex::Unsupported(_))) || finally.is_empty() {
            return result;
        }
        let pending = match &result {
            Err(Ex::Py(e)) => Some(e.clone()),
            _ => None,
        };
        if let Some(e) = &pending {
            self.handling.push(e.clone());
        }
        let final_flow = self.block(finally, f);
        if pending.is_some() {
            self.handling.pop();
        }
        match final_flow {
            Ok(Flow::Normal) => result,
            other => other,
        }
    }

    fn exception_matches(&mut self, exc: &Rc<ExcObj>, kind: &Value) -> R<bool> {
        match kind {
            Value::ExcType(k) => Ok(exc.kind.is_subclass(*k)),
            Value::Class(c) if c.exc_base.is_some() => Ok(super::classes::exception_class_matches(exc, c)),
            Value::Tuple(items) => {
                for item in items.iter() {
                    if self.exception_matches(exc, item)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => unsupported("except clause with a non-builtin exception class"),
        }
    }

    fn with_stmt(&mut self, items: &[(Expr, Option<Expr>)], body: &[Stmt], f: &mut Frame) -> R<Flow> {
        let Some(((context, target), rest)) = items.split_first() else {
            return self.block(body, f);
        };
        let manager = self.eval(context, f)?;
        let entered = match &manager {
            Value::Obj(obj) if matches!(&**obj, Obj::File(_)) => manager.clone(),
            Value::Obj(obj) if matches!(&**obj, Obj::Stream(_)) => manager.clone(),
            Value::Instance(_) | Value::Exc(_) if super::classes::has_special(&manager, "__enter__") && super::classes::has_special(&manager, "__exit__") => {
                return self.user_with(manager, target.as_ref(), rest, body, f);
            }
            Value::Instance(_) => {
                return Err(self.type_error(format!(
                    "'{}' object does not support the context manager protocol",
                    manager.type_name()
                )));
            }
            _ => return unsupported(format!("context manager of type {}", manager.type_name())),
        };
        if let Some(target) = target {
            self.assign(target, entered, f)?;
        }
        let result = if rest.is_empty() {
            self.block(body, f)
        } else {
            self.with_stmt(rest, body, f)
        };
        if let Value::Obj(obj) = &manager
            && let Obj::File(file) = &**obj
        {
            let path = file.borrow().path.clone();
            if let Err(error) = super::modules::close_file(&mut file.borrow_mut())
                && result.is_ok()
            {
                return Err(self.os_error(&error, &path));
            }
        }
        result
    }

    fn user_with(&mut self, manager: Value, target: Option<&Expr>, rest: &[(Expr, Option<Expr>)], body: &[Stmt], f: &mut Frame) -> R<Flow> {
        let entered = super::classes::call_special(self, &manager, "__enter__", Vec::new())?.unwrap_or(Value::None);
        let mut result = match target {
            Some(t) => self.assign(t, entered, f).map(|_| Flow::Normal),
            None => Ok(Flow::Normal),
        };
        if result.is_ok() {
            result = if rest.is_empty() { self.block(body, f) } else { self.with_stmt(rest, body, f) };
        }
        match result {
            Err(Ex::Py(exc)) => {
                let kind = match &exc.class {
                    Some(c) => Value::Class(c.clone()),
                    None => Value::ExcType(exc.kind),
                };
                self.handling.push(exc.clone());
                let suppress = super::classes::call_special(self, &manager, "__exit__", vec![kind, Value::Exc(exc.clone()), Value::None]);
                self.handling.pop();
                let suppress = suppress?.unwrap_or(Value::None);
                if self.truthy(&suppress)? {
                    Ok(Flow::Normal)
                } else {
                    Err(Ex::Py(exc))
                }
            }
            Err(other) => Err(other),
            Ok(flow) => {
                super::classes::call_special(self, &manager, "__exit__", vec![Value::None, Value::None, Value::None])?;
                Ok(flow)
            }
        }
    }

    pub fn make_function(&mut self, def: &Rc<FuncDef>, f: &mut Frame) -> R<Value> {
        let mut defaults = Vec::with_capacity(def.params.len());
        for param in &def.params {
            defaults.push(match &param.default {
                Some(e) => Some(self.eval(e, f)?),
                None => None,
            });
        }
        let closure = self.capture(&def.scope, f);
        Ok(Value::Func(Rc::new(Function {
            def: def.clone(),
            defaults,
            closure,
            owner: RefCell::new(None),
            wrapped: RefCell::new(None),
        })))
    }

    pub fn capture(&self, scope: &ScopeInfo, f: &Frame) -> Rc<[Rc<RefCell<Value>>]> {
        let captures = scope.captures.borrow();
        let mut cells = Vec::with_capacity(captures.len());
        for source in captures.iter() {
            cells.push(match source {
                Var::Local(slot) => match &f.slots[*slot as usize] {
                    Value::Cell(cell) => cell.clone(),
                    _ => Rc::new(RefCell::new(Value::Undef)),
                },
                Var::Free(index) => f.closure[*index as usize].clone(),
                _ => Rc::new(RefCell::new(Value::Undef)),
            });
        }
        Rc::from(cells)
    }

    pub fn new_frame(&self, scope: &ScopeInfo, closure: Rc<[Rc<RefCell<Value>>]>) -> Frame {
        let mut slots = vec![Value::Undef; scope.slots.get() as usize];
        for &cell in scope.cells.borrow().iter() {
            slots[cell as usize] = Value::Cell(Rc::new(RefCell::new(Value::Undef)));
        }
        Frame { slots, closure, owner: None }
    }

    pub fn call_function(
        &mut self,
        func: &Rc<Function>,
        args: Vec<Value>,
        kwargs: Vec<(Rc<str>, Value)>,
    ) -> R<Value> {
        let def = &func.def;
        let mut frame = self.new_frame(&def.scope, func.closure.clone());
        if let Some(owner) = &*func.owner.borrow() {
            frame.owner = owner.upgrade();
        }
        let nparams = def.params.len();
        let mut set = vec![false; nparams];
        let mut extra = Vec::new();
        for (i, arg) in args.into_iter().enumerate() {
            if i < def.positional {
                put_slot(&mut frame, i, arg);
                set[i] = true;
            } else {
                extra.push(arg);
            }
        }
        if !extra.is_empty() && def.vararg.is_none() {
            return Err(self.exc_inexact(
                ExcKind::TypeError,
                format!("{}() takes {} positional arguments but more were given", def.name, def.positional),
            ));
        }
        let mut extra_kw = Map::default();
        for (name, value) in kwargs {
            match def.params.iter().position(|p| p.name.id == name) {
                Some(index) => {
                    if set[index] {
                        return Err(self.exc_inexact(
                            ExcKind::TypeError,
                            format!("{}() got multiple values for argument '{name}'", def.name),
                        ));
                    }
                    put_slot(&mut frame, index, value);
                    set[index] = true;
                }
                None if def.kwarg.is_some() => {
                    extra_kw.insert(Key(Value::Str(name)), value);
                }
                None => {
                    return Err(self.exc_inexact(
                        ExcKind::TypeError,
                        format!("{}() got an unexpected keyword argument '{name}'", def.name),
                    ));
                }
            }
        }
        for i in 0..nparams {
            if !set[i] {
                match &func.defaults[i] {
                    Some(value) => put_slot(&mut frame, i, value.clone()),
                    None => {
                        return Err(self.exc_inexact(
                            ExcKind::TypeError,
                            format!("{}() missing required argument: '{}'", def.name, def.params[i].name.id),
                        ));
                    }
                }
            }
        }
        let mut next = nparams;
        if def.vararg.is_some() {
            put_slot(&mut frame, next, Value::tuple(extra));
            next += 1;
        }
        if def.kwarg.is_some() {
            put_slot(&mut frame, next, Value::dict(extra_kw));
        }
        if self.stack.len() >= MAX_DEPTH {
            return unsupported("recursion depth beyond the native limit");
        }
        self.stack.push((def.name.clone(), 0));
        let result = self.block(&def.body, &mut frame);
        self.stack.pop();
        match result? {
            Flow::Return(value) => Ok(value),
            _ => Ok(Value::None),
        }
    }

    // -------------------------------------------------------------- assignment

    pub fn assign(&mut self, target: &Expr, value: Value, f: &mut Frame) -> R<()> {
        match target {
            Expr::Name(name) => {
                self.store(name, value, f);
                Ok(())
            }
            Expr::Tuple(items) | Expr::List(items) => self.unpack(items, value, f),
            Expr::Sub(obj, index) => {
                let obj = self.eval(obj, f)?;
                if let Expr::Slice(lo, hi, step) = &**index {
                    let (lo, hi, step) = self.slice_parts(lo, hi, step, f)?;
                    return self.set_slice(&obj, lo, hi, step, value);
                }
                let index = self.eval(index, f)?;
                self.set_item(&obj, index, value)
            }
            Expr::Attr(obj, name) => {
                let obj = self.eval(obj, f)?;
                super::builtins::set_attr(self, &obj, name, value)
            }
            _ => unsupported("assignment target"),
        }
    }

    fn unpack(&mut self, targets: &[Expr], value: Value, f: &mut Frame) -> R<()> {
        let items = match &value {
            Value::Tuple(t) => t.to_vec(),
            Value::List(l) => l.borrow().clone(),
            _ => self.to_vec(&value)?,
        };
        let star = targets.iter().position(|t| matches!(t, Expr::Starred(_)));
        match star {
            None => {
                if items.len() != targets.len() {
                    let message = if items.len() > targets.len() {
                        format!("too many values to unpack (expected {}, got {})", targets.len(), items.len())
                    } else {
                        format!("not enough values to unpack (expected {}, got {})", targets.len(), items.len())
                    };
                    return Err(self.exc(ExcKind::ValueError, message));
                }
                for (target, item) in targets.iter().zip(items) {
                    self.assign(target, item, f)?;
                }
            }
            Some(position) => {
                let after = targets.len() - position - 1;
                if items.len() < targets.len() - 1 {
                    return Err(self.exc(
                        ExcKind::ValueError,
                        format!(
                            "not enough values to unpack (expected at least {}, got {})",
                            targets.len() - 1,
                            items.len()
                        ),
                    ));
                }
                let mut items = items;
                let tail = items.split_off(items.len() - after);
                let middle = items.split_off(position);
                for (target, item) in targets[..position].iter().zip(items) {
                    self.assign(target, item, f)?;
                }
                if let Expr::Starred(inner) = &targets[position] {
                    self.assign(inner, Value::list(middle), f)?;
                }
                for (target, item) in targets[position + 1..].iter().zip(tail) {
                    self.assign(target, item, f)?;
                }
            }
        }
        Ok(())
    }

    fn aug_assign(&mut self, target: &Expr, op: BinOp, value: &Expr, f: &mut Frame) -> R<()> {
        match target {
            Expr::Name(name) => {
                let current = self.load(name, f)?;
                let rhs = self.eval(value, f)?;
                let result = self.inplace(op, current, rhs)?;
                self.store(name, result, f);
            }
            Expr::Sub(obj, index) => {
                let obj = self.eval(obj, f)?;
                if matches!(**index, Expr::Slice(..)) {
                    return unsupported("augmented slice assignment");
                }
                let index = self.eval(index, f)?;
                let current = self.get_item(&obj, &index)?;
                let rhs = self.eval(value, f)?;
                let result = self.inplace(op, current, rhs)?;
                self.set_item(&obj, index, result)?;
            }
            Expr::Attr(obj, name) => {
                let obj = self.eval(obj, f)?;
                let current = self.get_attr(&obj, name)?;
                let rhs = self.eval(value, f)?;
                let result = self.inplace(op, current, rhs)?;
                super::builtins::set_attr(self, &obj, name, result)?;
            }
            _ => return unsupported("augmented assignment target"),
        }
        Ok(())
    }

    fn inplace(&mut self, op: BinOp, current: Value, rhs: Value) -> R<Value> {
        match (&current, op) {
            (Value::List(list), BinOp::Add) => {
                let items = self.to_vec(&rhs)?;
                list.borrow_mut().extend(items);
                Ok(current)
            }
            (Value::List(list), BinOp::Mul) => {
                let Value::Int(n) = rhs else {
                    return self.binop(op, current, rhs);
                };
                let mut l = list.borrow_mut();
                let copy = l.clone();
                l.clear();
                for _ in 0..n.max(0) {
                    l.extend(copy.iter().cloned());
                }
                drop(l);
                Ok(current)
            }
            (Value::Set(set), BinOp::BitOr | BinOp::BitAnd | BinOp::Sub | BinOp::BitXor)
                if matches!(rhs, Value::Set(_) | Value::FrozenSet(_)) =>
            {
                let result = self.binop(op, current.clone(), rhs)?;
                if let Value::Set(new) = result {
                    let new = new.borrow().clone();
                    *set.borrow_mut() = new;
                }
                Ok(current)
            }
            (Value::Dict(dict), BinOp::BitOr) => {
                let pairs = self.mapping_items(&rhs)?;
                let mut d = dict.borrow_mut();
                for (k, v) in pairs {
                    d.map.insert(k, v);
                }
                drop(d);
                Ok(current)
            }
            _ => self.binop(op, current, rhs),
        }
    }

    fn del_target(&mut self, target: &Expr, f: &mut Frame) -> R<()> {
        match target {
            Expr::Name(name) => self.delete(name, f),
            Expr::Tuple(items) | Expr::List(items) => {
                for item in items {
                    self.del_target(item, f)?;
                }
                Ok(())
            }
            Expr::Sub(obj, index) => {
                let obj = self.eval(obj, f)?;
                if let Expr::Slice(lo, hi, step) = &**index {
                    let (lo, hi, step) = self.slice_parts(lo, hi, step, f)?;
                    return self.del_slice(&obj, lo, hi, step);
                }
                let index = self.eval(index, f)?;
                self.del_item(&obj, &index)
            }
            _ => unsupported("del target"),
        }
    }

    // -------------------------------------------------------------- expressions

    pub fn truthy(&mut self, value: &Value) -> R<bool> {
        match value {
            Value::Iter(_) | Value::Func(_) | Value::Builtin(_) | Value::Method(_) => Ok(true),
            Value::Instance(_) => {
                if let Some(v) = super::classes::call_special(self, value, "__bool__", Vec::new())? {
                    return match v {
                        Value::Bool(b) => Ok(b),
                        other => Err(self.type_error(format!("__bool__ should return bool, returned {}", other.type_name()))),
                    };
                }
                if super::classes::has_special(value, "__len__") {
                    return Ok(super::builtins::length(self, value)? > 0);
                }
                Ok(true)
            }
            other => Ok(other.truthy()),
        }
    }

    pub fn eval(&mut self, e: &Expr, f: &mut Frame) -> R<Value> {
        match e {
            Expr::Const(v) => Ok(v.clone()),
            Expr::Name(name) => self.load(name, f),
            Expr::Attr(obj, name) => {
                let obj = self.eval(obj, f)?;
                self.get_attr(&obj, name)
            }
            Expr::Sub(obj, index) => {
                let obj = self.eval(obj, f)?;
                if let Expr::Slice(lo, hi, step) = &**index {
                    let (lo, hi, step) = self.slice_parts(lo, hi, step, f)?;
                    return self.get_slice(&obj, lo, hi, step);
                }
                let index = self.eval(index, f)?;
                self.get_item(&obj, &index)
            }
            Expr::Slice(..) => unsupported("slice objects"),
            Expr::Call(func, args) => self.eval_call(func, args, f),
            Expr::Bin(op, a, b) => {
                let a = self.eval(a, f)?;
                let b = self.eval(b, f)?;
                self.binop(*op, a, b)
            }
            Expr::Unary(op, operand) => {
                let v = self.eval(operand, f)?;
                match op {
                    UnaryOp::Not => Ok(Value::Bool(!self.truthy(&v)?)),
                    UnaryOp::Neg => match v {
                        Value::Int(i) => i
                            .checked_neg()
                            .map(Value::Int)
                            .ok_or_else(|| Ex::Unsupported("integer overflow".into())),
                        Value::Bool(b) => Ok(Value::Int(-(b as i64))),
                        Value::Float(x) => Ok(Value::Float(-x)),
                        other => Err(self.type_error(format!(
                            "bad operand type for unary -: '{}'",
                            other.type_name()
                        ))),
                    },
                    UnaryOp::Pos => match v {
                        Value::Int(_) | Value::Float(_) => Ok(v),
                        Value::Bool(b) => Ok(Value::Int(b as i64)),
                        other => Err(self.type_error(format!(
                            "bad operand type for unary +: '{}'",
                            other.type_name()
                        ))),
                    },
                    UnaryOp::Invert => match v {
                        Value::Int(i) => Ok(Value::Int(!i)),
                        Value::Bool(b) => Ok(Value::Int(!(b as i64))),
                        other => Err(self.type_error(format!(
                            "bad operand type for unary ~: '{}'",
                            other.type_name()
                        ))),
                    },
                }
            }
            Expr::And(a, b) => {
                let left = self.eval(a, f)?;
                if !self.truthy(&left)? {
                    return Ok(left);
                }
                self.eval(b, f)
            }
            Expr::Or(a, b) => {
                let left = self.eval(a, f)?;
                if self.truthy(&left)? {
                    return Ok(left);
                }
                self.eval(b, f)
            }
            Expr::Compare(first, rest) => {
                let mut left = self.eval(first, f)?;
                for (op, right) in rest {
                    let right = self.eval(right, f)?;
                    if !self.compare(*op, &left, &right)? {
                        return Ok(Value::Bool(false));
                    }
                    left = right;
                }
                Ok(Value::Bool(true))
            }
            Expr::IfExp(cond, a, b) => {
                let test = self.eval(cond, f)?;
                if self.truthy(&test)? {
                    self.eval(a, f)
                } else {
                    self.eval(b, f)
                }
            }
            Expr::Lambda(def) => self.make_function(def, f),
            Expr::Tuple(items) => Ok(Value::tuple(self.eval_items(items, f)?)),
            Expr::List(items) => Ok(Value::list(self.eval_items(items, f)?)),
            Expr::Set(items) => {
                let values = self.eval_items(items, f)?;
                let mut set = KeySet::default();
                for v in values {
                    set.insert(self.key(v)?);
                }
                Ok(Value::set(set))
            }
            Expr::Dict(items) => {
                let mut map = Map::default();
                for (k, v) in items {
                    match k {
                        Some(k) => {
                            let k = self.eval(k, f)?;
                            let v = self.eval(v, f)?;
                            let key = self.key(k)?;
                            map.insert(key, v);
                        }
                        None => {
                            let other = self.eval(v, f)?;
                            for (k, v) in self.mapping_items(&other)? {
                                map.insert(k, v);
                            }
                        }
                    }
                }
                Ok(Value::dict(map))
            }
            Expr::Starred(_) => unsupported("starred expression"),
            Expr::Comp(comp) => self.eval_comp(comp, f),
            Expr::FStr(parts) => {
                let mut out = String::new();
                self.fstring(parts, f, &mut out)?;
                Ok(Value::string(out))
            }
            Expr::Walrus(name, value) => {
                let v = self.eval(value, f)?;
                self.store(name, v.clone(), f);
                Ok(v)
            }
        }
    }

    fn fstring(&mut self, parts: &[FPart], f: &mut Frame, out: &mut String) -> R<()> {
        for part in parts {
            match part {
                FPart::Lit(text) => out.push_str(text),
                FPart::Field {
                    expr,
                    conversion,
                    spec,
                    debug,
                } => {
                    if let Some(text) = debug {
                        out.push_str(text);
                    }
                    let value = self.eval(expr, f)?;
                    let value = match conversion {
                        Some('r') => Value::string(self.repr(&value)?),
                        Some('s') => Value::string(self.to_str(&value)?),
                        Some('a') => Value::string(super::builtins::ascii_of(&self.repr(&value)?)),
                        _ => value,
                    };
                    match spec {
                        Some(spec_parts) => {
                            let mut spec_text = String::new();
                            self.fstring(spec_parts, f, &mut spec_text)?;
                            out.push_str(&super::format::format_value(self, &value, &spec_text)?);
                        }
                        None => out.push_str(&self.to_str(&value)?),
                    }
                }
            }
        }
        Ok(())
    }

    fn eval_items(&mut self, items: &[Expr], f: &mut Frame) -> R<Vec<Value>> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Expr::Starred(inner) = item {
                let v = self.eval(inner, f)?;
                out.extend(self.to_vec(&v)?);
            } else {
                out.push(self.eval(item, f)?);
            }
        }
        Ok(out)
    }

    fn slice_parts(
        &mut self,
        lo: &Option<Box<Expr>>,
        hi: &Option<Box<Expr>>,
        step: &Option<Box<Expr>>,
        f: &mut Frame,
    ) -> R<(Option<i64>, Option<i64>, Option<i64>)> {
        let mut part = |this: &mut Self, e: &Option<Box<Expr>>| -> R<Option<i64>> {
            match e {
                None => Ok(None),
                Some(e) => match this.eval(e, f)? {
                    Value::None => Ok(None),
                    Value::Int(i) => Ok(Some(i)),
                    Value::Bool(b) => Ok(Some(b as i64)),
                    _ => Err(this.type_error(
                        "slice indices must be integers or None or have an __index__ method",
                    )),
                },
            }
        };
        let lo = part(self, lo)?;
        let hi = part(self, hi)?;
        let step = part(self, step)?;
        Ok((lo, hi, step))
    }

    fn eval_call(&mut self, func: &Expr, args: &[Arg], f: &mut Frame) -> R<Value> {
        if let Expr::Attr(obj, name) = func {
            let receiver = self.eval(obj, f)?;
            if let Value::Module(module) = receiver {
                let callee = super::modules::module_attr(self, module, name)?;
                let (pos, kw) = self.eval_args(args, f)?;
                return self.call(callee, pos, kw);
            }
            if let Value::Instance(inst) = &receiver
                && !inst.dict.borrow().contains_key(&**name)
                && let Some(Value::Func(method)) = inst.class.lookup(name)
            {
                // Plain method call: skip creating a bound method.
                let (pos, kw) = self.eval_args(args, f)?;
                let mut all = Vec::with_capacity(pos.len() + 1);
                all.push(receiver);
                all.extend(pos);
                return self.call_function(&method, all, kw);
            }
            let (pos, kw) = self.eval_args(args, f)?;
            return super::builtins::call_method(self, receiver, name, pos, kw);
        }
        if args.is_empty()
            && let Expr::Name(n) = func
            && &*n.id == "super"
            && matches!(n.var.get(), Var::Global(slot) if matches!(self.globals[slot as usize], Value::Undef))
        {
            let first = match f.slots.first() {
                Some(Value::Cell(c)) => Some(c.borrow().clone()),
                Some(Value::Undef) | None => None,
                Some(v) => Some(v.clone()),
            };
            return super::classes::make_super(self, f.owner.clone(), first);
        }
        let callee = self.eval(func, f)?;
        let (pos, kw) = self.eval_args(args, f)?;
        self.call(callee, pos, kw)
    }

    fn eval_args(&mut self, args: &[Arg], f: &mut Frame) -> R<(Vec<Value>, Vec<(Rc<str>, Value)>)> {
        let mut pos = Vec::with_capacity(args.len());
        let mut kw = Vec::new();
        for arg in args {
            match arg {
                Arg::Pos(e) => pos.push(self.eval(e, f)?),
                Arg::Star(e) => {
                    let v = self.eval(e, f)?;
                    pos.extend(self.to_vec(&v)?);
                }
                Arg::Kw(name, e) => kw.push((name.clone(), self.eval(e, f)?)),
                Arg::StarStar(e) => {
                    let v = self.eval(e, f)?;
                    for (k, v) in self.mapping_items(&v)? {
                        match k.0 {
                            Value::Str(s) => kw.push((s, v)),
                            _ => return Err(self.type_error("keywords must be strings")),
                        }
                    }
                }
            }
        }
        Ok((pos, kw))
    }

    pub fn call(&mut self, callee: Value, args: Vec<Value>, kwargs: Vec<(Rc<str>, Value)>) -> R<Value> {
        match callee {
            Value::Func(func) => self.call_function(&func, args, kwargs),
            Value::Builtin(name) => super::builtins::call_builtin(self, name, args, kwargs),
            Value::Method(m) => {
                let (receiver, name) = (m.0.clone(), m.1.clone());
                super::builtins::call_method(self, receiver, &name, args, kwargs)
            }
            Value::Type(kind) => super::builtins::construct(self, kind, args, kwargs),
            Value::ExcType(kind) => {
                if !kwargs.is_empty() {
                    return unsupported("exception keyword arguments");
                }
                if matches!(
                    kind,
                    ExcKind::CalledProcessError | ExcKind::TimeoutExpired | ExcKind::JSONDecodeError | ExcKind::UnicodeDecodeError
                ) || kind.is_subclass(ExcKind::OSError) && args.len() > 1
                {
                    return unsupported("constructing this exception type");
                }
                let mut obj = ExcObj::new(kind, args, true);
                if kind == ExcKind::SystemExit {
                    let code = obj.args.borrow().first().cloned().unwrap_or(Value::None);
                    obj.attrs.push(("code", code));
                }
                Ok(Value::Exc(Rc::new(obj)))
            }
            Value::Obj(obj) => super::builtins::call_object(self, &obj, args, kwargs),
            Value::Class(class) => super::classes::instantiate(self, &class, args, kwargs),
            Value::Bound(bound) => {
                let (receiver, func) = (bound.0.clone(), bound.1.clone());
                let mut all = Vec::with_capacity(args.len() + 1);
                all.push(receiver);
                all.extend(args);
                match func {
                    Value::Builtin(name) if name.starts_with("BaseException.") || name.starts_with("object.") => {
                        super::classes::call_base_method(self, name, all, kwargs)
                    }
                    other => self.call(other, all, kwargs),
                }
            }
            Value::Instance(_) if super::classes::has_special(&callee, "__call__") => {
                let class = match &callee {
                    Value::Instance(i) => i.class.clone(),
                    _ => unreachable!(),
                };
                let method = class.lookup("__call__").unwrap();
                let mut all = Vec::with_capacity(args.len() + 1);
                all.push(callee.clone());
                all.extend(args);
                self.call(method, all, kwargs)
            }
            other => Err(self.type_error(format!("'{}' object is not callable", other.type_name()))),
        }
    }

    // -------------------------------------------------------------- comprehension & iteration

    fn eval_comp(&mut self, comp: &Rc<Comp>, f: &mut Frame) -> R<Value> {
        let first = self.eval(&comp.fors[0].iter, f)?;
        let first = self.iter(&first)?;
        let closure = self.capture(&comp.scope, f);
        let frame = self.new_frame(&comp.scope, closure);
        let mut state = GenState {
            comp: comp.clone(),
            frame,
            stack: vec![first],
        };
        match comp.kind {
            CompKind::Gen => Ok(Value::Iter(Rc::new(RefCell::new(Iter::Gen(Box::new(state)))))),
            CompKind::List => {
                let mut out = Vec::new();
                while self.gen_advance(&mut state)? {
                    out.push(self.eval(&comp.elt, &mut state.frame)?);
                }
                Ok(Value::list(out))
            }
            CompKind::Set => {
                let mut out = KeySet::default();
                while self.gen_advance(&mut state)? {
                    let v = self.eval(&comp.elt, &mut state.frame)?;
                    out.insert(self.key(v)?);
                }
                Ok(Value::set(out))
            }
            CompKind::Dict => {
                let mut out = Map::default();
                let value_expr = comp.value.as_ref().unwrap();
                while self.gen_advance(&mut state)? {
                    let k = self.eval(&comp.elt, &mut state.frame)?;
                    let v = self.eval(value_expr, &mut state.frame)?;
                    out.insert(self.key(k)?, v);
                }
                Ok(Value::dict(out))
            }
        }
    }

    fn gen_advance(&mut self, g: &mut GenState) -> R<bool> {
        let comp = g.comp.clone();
        loop {
            let Some(it) = g.stack.last().cloned() else {
                return Ok(false);
            };
            let level = g.stack.len() - 1;
            match self.next(&it)? {
                None => {
                    g.stack.pop();
                }
                Some(item) => {
                    let clause = &comp.fors[level];
                    self.assign(&clause.target, item, &mut g.frame)?;
                    let mut keep = true;
                    for cond in &clause.ifs {
                        let test = self.eval(cond, &mut g.frame)?;
                        if !self.truthy(&test)? {
                            keep = false;
                            break;
                        }
                    }
                    if !keep {
                        continue;
                    }
                    if level + 1 < comp.fors.len() {
                        let v = self.eval(&comp.fors[level + 1].iter, &mut g.frame)?;
                        let it = self.iter(&v)?;
                        g.stack.push(it);
                        continue;
                    }
                    return Ok(true);
                }
            }
        }
    }

    pub fn make_iter(&self, iter: Iter) -> Value {
        Value::Iter(Rc::new(RefCell::new(iter)))
    }

    /// Return an iterator value for any iterable.
    pub fn iter(&mut self, value: &Value) -> R<Value> {
        let iter = match value {
            Value::Iter(_) => return Ok(value.clone()),
            Value::List(l) => Iter::List(l.clone(), 0),
            Value::Tuple(t) => Iter::Tuple(t.clone(), 0),
            Value::Str(s) => Iter::Str(s.clone(), 0),
            Value::Bytes(b) => Iter::Bytes(b.clone(), 0),
            Value::Range(r) => Iter::Range(r.0, r.1, r.2),
            Value::Dict(d) => {
                let len = d.borrow().map.len();
                Iter::Dict(d.clone(), 0, len, ViewKind::Keys)
            }
            Value::Set(s) => {
                let items = set_order_checked(&s.borrow())
                    .ok_or_else(|| Ex::Unsupported("set iteration order".into()))?;
                Iter::Values(items.into_iter())
            }
            Value::FrozenSet(s) => {
                let items =
                    set_order_checked(s).ok_or_else(|| Ex::Unsupported("set iteration order".into()))?;
                Iter::Values(items.into_iter())
            }
            Value::Obj(obj) => match &**obj {
                Obj::DictView(kind, d) => {
                    let len = d.borrow().map.len();
                    Iter::Dict(d.clone(), 0, len, *kind)
                }
                Obj::File(_) => Iter::Lines(obj.clone()),
                Obj::Stream(0) => {
                    let text = super::modules::read_stdin(self)?;
                    let lines: Vec<Value> = split_lines_keep(&text).into_iter().map(Value::string).collect();
                    Iter::Values(lines.into_iter())
                }
                Obj::Match(_) | Obj::Completed(_) | Obj::Stat(_) => {
                    return Err(self.type_error(format!("'{}' object is not iterable", obj.type_name())));
                }
                _ => return unsupported(format!("iterating {}", obj.type_name())),
            },
            Value::Instance(_) => {
                return match super::classes::call_special(self, value, "__iter__", Vec::new())? {
                    Some(Value::Instance(i)) if i.class.lookup("__next__").is_some() => {
                        Ok(self.make_iter(Iter::User(Value::Instance(i))))
                    }
                    Some(it @ Value::Iter(_)) => Ok(it),
                    Some(other) => match self.iter(&other) {
                        Ok(_) if !matches!(other, Value::Iter(_)) => Err(self.type_error(format!(
                            "iter() returned non-iterator of type '{}'",
                            other.type_name()
                        ))),
                        r => r,
                    },
                    None if super::classes::has_special(value, "__getitem__") => unsupported("iteration through __getitem__"),
                    None => Err(self.type_error(format!("'{}' object is not iterable", value.type_name()))),
                };
            }
            other => {
                return Err(self.type_error(format!("'{}' object is not iterable", other.type_name())));
            }
        };
        Ok(self.make_iter(iter))
    }

    pub fn next(&mut self, it: &Value) -> R<Option<Value>> {
        let Value::Iter(cell) = it else {
            return Err(self.type_error(format!("'{}' object is not an iterator", it.type_name())));
        };
        // Simple iterators advance in place.
        {
            let mut state = cell.borrow_mut();
            match &mut *state {
                Iter::List(list, index) => {
                    let list = list.borrow();
                    return Ok(match list.get(*index) {
                        Some(v) => {
                            *index += 1;
                            Some(v.clone())
                        }
                        None => {
                            *index = usize::MAX;
                            None
                        }
                    });
                }
                Iter::Tuple(items, index) => {
                    let v = items.get(*index).cloned();
                    *index += 1;
                    return Ok(v);
                }
                Iter::Values(items) => return Ok(items.next()),
                Iter::Range(next, stop, step) => {
                    if (*step > 0 && *next < *stop) || (*step < 0 && *next > *stop) {
                        let v = *next;
                        match next.checked_add(*step) {
                            Some(n) => *next = n,
                            None => *next = *stop,
                        }
                        return Ok(Some(Value::Int(v)));
                    }
                    return Ok(None);
                }
                Iter::Str(s, pos) => {
                    let Some(c) = s[*pos..].chars().next() else {
                        return Ok(None);
                    };
                    let start = *pos;
                    *pos += c.len_utf8();
                    return Ok(Some(Value::str(&s[start..*pos])));
                }
                Iter::Bytes(b, pos) => {
                    let v = b.get(*pos).map(|&x| Value::Int(x as i64));
                    *pos += 1;
                    return Ok(v);
                }
                Iter::Dict(d, index, len, kind) => {
                    let d = d.borrow();
                    if d.map.len() != *len {
                        *len = usize::MAX;
                        drop(d);
                        return Err(self.exc(
                            ExcKind::RuntimeError,
                            "dictionary changed size during iteration",
                        ));
                    }
                    let Some((k, v)) = d.map.get_index(*index) else {
                        return Ok(None);
                    };
                    *index += 1;
                    return Ok(Some(match kind {
                        ViewKind::Keys => k.0.clone(),
                        ViewKind::Values => v.clone(),
                        ViewKind::Items => Value::tuple(vec![k.0.clone(), v.clone()]),
                    }));
                }
                Iter::Reversed(list, index) => {
                    if *index == 0 {
                        return Ok(None);
                    }
                    *index -= 1;
                    return Ok(list.borrow().get(*index).cloned());
                }
                Iter::Count(next, step) => {
                    let v = *next;
                    *next = next.checked_add(*step).ok_or_else(|| Ex::Unsupported("overflow".into()))?;
                    return Ok(Some(Value::Int(v)));
                }
                Iter::Done => return Ok(None),
                Iter::Running => {
                    drop(state);
                    return Err(self.exc(ExcKind::ValueError, "generator already executing"));
                }
                _ => {}
            }
        }
        // Iterators that call back into the interpreter are taken out while they run.
        let state = std::mem::replace(&mut *cell.borrow_mut(), Iter::Running);
        let (result, state) = self.advance(state);
        *cell.borrow_mut() = match (&result, state) {
            (Ok(Some(_)), s) => s,
            _ => Iter::Done,
        };
        result
    }

    fn advance(&mut self, state: Iter) -> (R<Option<Value>>, Iter) {
        match state {
            Iter::Gen(mut g) => {
                let result = match self.gen_advance(&mut g) {
                    Ok(true) => {
                        let comp = g.comp.clone();
                        self.eval(&comp.elt, &mut g.frame).map(Some)
                    }
                    Ok(false) => Ok(None),
                    Err(e) => Err(e),
                };
                (result, Iter::Gen(g))
            }
            Iter::Zip(iters, strict) => {
                let mut items = Vec::with_capacity(iters.len());
                for (i, it) in iters.iter().enumerate() {
                    match self.next(it) {
                        Ok(Some(v)) => items.push(v),
                        Ok(None) => {
                            if strict && i > 0 {
                                return (unsupported("zip strict length mismatch"), Iter::Done);
                            }
                            if strict {
                                for other in &iters[1..] {
                                    match self.next(other) {
                                        Ok(None) => {}
                                        Ok(Some(_)) => return (unsupported("zip strict length mismatch"), Iter::Done),
                                        Err(e) => return (Err(e), Iter::Done),
                                    }
                                }
                            }
                            return (Ok(None), Iter::Done);
                        }
                        Err(e) => return (Err(e), Iter::Done),
                    }
                }
                if iters.is_empty() {
                    return (Ok(None), Iter::Done);
                }
                (Ok(Some(Value::tuple(items))), Iter::Zip(iters, strict))
            }
            Iter::Enumerate(inner, count) => match self.next(&inner) {
                Ok(Some(v)) => (
                    Ok(Some(Value::tuple(vec![Value::Int(count), v]))),
                    Iter::Enumerate(inner, count + 1),
                ),
                other => (other, Iter::Done),
            },
            Iter::Map(func, iters) => {
                let mut args = Vec::with_capacity(iters.len());
                for it in &iters {
                    match self.next(it) {
                        Ok(Some(v)) => args.push(v),
                        Ok(None) => return (Ok(None), Iter::Done),
                        Err(e) => return (Err(e), Iter::Done),
                    }
                }
                let result = self.call(func.clone(), args, Vec::new()).map(Some);
                (result, Iter::Map(func, iters))
            }
            Iter::Filter(func, inner) => loop {
                match self.next(&inner) {
                    Ok(Some(v)) => {
                        let keep = if matches!(func, Value::None) {
                            self.truthy(&v)
                        } else {
                            match self.call(func.clone(), vec![v.clone()], Vec::new()) {
                                Ok(r) => self.truthy(&r),
                                Err(e) => Err(e),
                            }
                        };
                        match keep {
                            Ok(true) => return (Ok(Some(v)), Iter::Filter(func, inner)),
                            Ok(false) => continue,
                            Err(e) => return (Err(e), Iter::Done),
                        }
                    }
                    other => return (other, Iter::Done),
                }
            },
            Iter::Chain(iters, mut index) => loop {
                let Some(source) = iters.get(index) else {
                    return (Ok(None), Iter::Done);
                };
                let it = match self.iter(source) {
                    Ok(it) => it,
                    Err(e) => return (Err(e), Iter::Done),
                };
                match self.next(&it) {
                    Ok(Some(v)) => {
                        let mut iters = iters;
                        iters[index] = it;
                        return (Ok(Some(v)), Iter::Chain(iters, index));
                    }
                    Ok(None) => index += 1,
                    Err(e) => return (Err(e), Iter::Done),
                }
            },
            Iter::Islice(inner, mut position, next, stop, step) => {
                loop {
                    if stop >= 0 && next >= stop {
                        return (Ok(None), Iter::Done);
                    }
                    match self.next(&inner) {
                        Ok(Some(v)) => {
                            position += 1;
                            if position - 1 == next {
                                return (
                                    Ok(Some(v)),
                                    Iter::Islice(inner, position, next + step, stop, step),
                                );
                            }
                        }
                        other => return (other, Iter::Done),
                    }
                }
            }
            Iter::Lines(obj) => {
                let result = super::modules::file_readline(self, &obj);
                match result {
                    Ok(line) if line.is_empty() => (Ok(None), Iter::Done),
                    Ok(line) => (Ok(Some(line_value(&obj, line))), Iter::Lines(obj)),
                    Err(e) => (Err(e), Iter::Done),
                }
            }
            Iter::Walk(state) => super::modules::walk_next(self, state),
            Iter::User(obj) => match super::classes::call_special(self, &obj, "__next__", Vec::new()) {
                Ok(Some(v)) => (Ok(Some(v)), Iter::User(obj)),
                Ok(None) => (Err(self.type_error(format!("'{}' object is not an iterator", obj.type_name()))), Iter::Done),
                Err(Ex::Py(e)) if e.kind == ExcKind::StopIteration => (Ok(None), Iter::Done),
                Err(e) => (Err(e), Iter::User(obj)),
            },
            other => (unsupported("iterator state"), other),
        }
    }

    /// Collect an iterable into a vector.
    pub fn to_vec(&mut self, value: &Value) -> R<Vec<Value>> {
        match value {
            Value::List(l) => Ok(l.borrow().clone()),
            Value::Tuple(t) => Ok(t.to_vec()),
            Value::Range(r) => {
                let (start, stop, step) = **r;
                let n = range_len(start, stop, step);
                if n > 50_000_000 {
                    return unsupported("range too large to materialize");
                }
                Ok((0..n).map(|i| Value::Int(range_value(start, step, i) as i64)).collect())
            }
            _ => {
                let it = self.iter(value)?;
                let mut out = Vec::new();
                while let Some(v) = self.next(&it)? {
                    out.push(v);
                }
                Ok(out)
            }
        }
    }

    /// Collect an iterable whose order the caller does not observe.
    pub fn to_vec_unordered(&mut self, value: &Value) -> R<Vec<Value>> {
        match value {
            Value::Set(s) => Ok(s.borrow().iter().map(|k| k.0.clone()).collect()),
            Value::FrozenSet(s) => Ok(s.iter().map(|k| k.0.clone()).collect()),
            _ => self.to_vec(value),
        }
    }

    pub fn key(&self, value: Value) -> R<Key> {
        Key::new(value).map_err(|t| self.type_error(format!("unhashable type: '{t}'")))
    }

    pub fn mapping_items(&mut self, value: &Value) -> R<Vec<(Key, Value)>> {
        match value {
            Value::Dict(d) => Ok(d.borrow().map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
            _ => {
                let mut out = Vec::new();
                for item in self.to_vec(value)? {
                    let pair = self.to_vec(&item)?;
                    if pair.len() != 2 {
                        return Err(self.exc_inexact(
                            ExcKind::ValueError,
                            "dictionary update sequence element has wrong length",
                        ));
                    }
                    let mut pair = pair.into_iter();
                    let k = pair.next().unwrap();
                    let v = pair.next().unwrap();
                    out.push((self.key(k)?, v));
                }
                Ok(out)
            }
        }
    }

    // -------------------------------------------------------------- conversions

    pub fn to_str(&mut self, value: &Value) -> R<String> {
        match value {
            Value::Str(s) => Ok(s.to_string()),
            Value::Exc(e) if !e.exact => unsupported("message of an approximated exception"),
            Value::Exc(e) if e.class.is_some() => match super::classes::to_str(self, value)? {
                Some(s) => Ok(s),
                None => Ok(e.text()),
            },
            Value::Exc(e) => Ok(e.text()),
            Value::Instance(_) | Value::Class(_) | Value::Bound(_) => match super::classes::to_str(self, value)? {
                Some(s) => Ok(s),
                None => super::classes::repr(self, value),
            },
            Value::List(_) | Value::Tuple(_) | Value::Dict(_) if super::classes::contains_user_objects(value, 0) => self.repr(value),
            Value::Bytes(_) => unsupported("str() of bytes emits BytesWarning-sensitive text"),
            Value::Func(_) | Value::Iter(_) | Value::Method(_) | Value::Builtin(_) => {
                unsupported("str() of an object with an address")
            }
            Value::Obj(o) if matches!(&**o, Obj::File(_) | Obj::Hash(_) | Obj::Partial(..) | Obj::ItemGetter(_) | Obj::AttrGetter(_) | Obj::CsvWriter(_)) => {
                unsupported("str() of an object with an address")
            }
            _ => Ok(value.str_string()),
        }
    }

    pub fn repr(&mut self, value: &Value) -> R<String> {
        match value {
            Value::Exc(e) if !e.exact => unsupported("repr of an approximated exception"),
            Value::Exc(e) if e.class.is_some() => super::classes::exception_repr(self, value, e),
            Value::Instance(_) | Value::Class(_) | Value::Bound(_) => super::classes::repr(self, value),
            Value::Builtin("NotImplemented") => Ok("NotImplemented".into()),
            Value::Func(_) | Value::Iter(_) | Value::Method(_) | Value::Builtin(_) => {
                unsupported("repr() of an object with an address")
            }
            Value::Obj(o) if matches!(&**o, Obj::File(_) | Obj::Hash(_) | Obj::Partial(..) | Obj::ItemGetter(_) | Obj::AttrGetter(_) | Obj::CsvWriter(_)) => {
                unsupported("repr() of an object with an address")
            }
            Value::Set(s) if set_order_checked(&s.borrow()).is_none() => unsupported("set display order"),
            Value::FrozenSet(s) if set_order_checked(s).is_none() => unsupported("set display order"),
            Value::List(_) | Value::Tuple(_) | Value::Dict(_) => {
                if contains_opaque(value, 0) {
                    return unsupported("repr() of a container with opaque objects");
                }
                if super::classes::contains_user_objects(value, 0) {
                    let mut out = String::new();
                    super::classes::repr_container(self, value, &mut out, 0)?;
                    return Ok(out);
                }
                Ok(value.repr_string())
            }
            _ => Ok(value.repr_string()),
        }
    }

    pub fn print_value(&mut self, value: &Value) -> R<String> {
        self.to_str(value)
    }

    pub fn write_stdout(&mut self, text: &str) {
        self.out.stdout(text.as_bytes());
    }

    pub fn write_stderr(&mut self, text: &str) {
        self.out.stderr(text.as_bytes());
    }

    // -------------------------------------------------------------- operators

    pub fn binop(&mut self, op: BinOp, a: Value, b: Value) -> R<Value> {
        use Value::*;
        let overflow = || Ex::Unsupported("integer overflow".into());
        match (&a, &b) {
            (Int(_) | Bool(_), Int(_) | Bool(_)) => {
                let x = as_int(&a);
                let y = as_int(&b);
                return match op {
                    BinOp::Add => x.checked_add(y).map(Int).ok_or_else(overflow),
                    BinOp::Sub => x.checked_sub(y).map(Int).ok_or_else(overflow),
                    BinOp::Mul => x.checked_mul(y).map(Int).ok_or_else(overflow),
                    BinOp::FloorDiv | BinOp::Mod => {
                        if y == 0 {
                            return Err(self.exc(ExcKind::ZeroDivisionError, "division by zero"));
                        }
                        let (q, r) = floor_divmod(x, y).ok_or_else(overflow)?;
                        Ok(Int(if op == BinOp::FloorDiv { q } else { r }))
                    }
                    BinOp::Div => {
                        if y == 0 {
                            return Err(self.exc(ExcKind::ZeroDivisionError, "division by zero"));
                        }
                        if x.unsigned_abs() > (1 << 53) || y.unsigned_abs() > (1 << 53) {
                            return unsupported("inexact integer true division");
                        }
                        Ok(Float(x as f64 / y as f64))
                    }
                    BinOp::Pow => {
                        if y < 0 {
                            if x == 0 {
                                return Err(self.exc(
                                    ExcKind::ZeroDivisionError,
                                    "zero to a negative power",
                                ));
                            }
                            if x.unsigned_abs() > (1 << 53) {
                                return unsupported("inexact power");
                            }
                            return Ok(Float((x as f64).powf(y as f64)));
                        }
                        let exp = u32::try_from(y).map_err(|_| overflow())?;
                        x.checked_pow(exp).map(Int).ok_or_else(overflow)
                    }
                    BinOp::LShift => {
                        if y < 0 {
                            return Err(self.exc(ExcKind::ValueError, "negative shift count"));
                        }
                        if y >= 63 {
                            return if x == 0 { Ok(Int(0)) } else { Err(overflow()) };
                        }
                        let r = x << y;
                        if r >> y != x {
                            return Err(overflow());
                        }
                        Ok(Int(r))
                    }
                    BinOp::RShift => {
                        if y < 0 {
                            return Err(self.exc(ExcKind::ValueError, "negative shift count"));
                        }
                        Ok(Int(x >> y.min(63)))
                    }
                    BinOp::BitAnd => {
                        if let (Bool(p), Bool(q)) = (&a, &b) {
                            return Ok(Bool(*p & *q));
                        }
                        Ok(Int(x & y))
                    }
                    BinOp::BitOr => {
                        if let (Bool(p), Bool(q)) = (&a, &b) {
                            return Ok(Bool(*p | *q));
                        }
                        Ok(Int(x | y))
                    }
                    BinOp::BitXor => {
                        if let (Bool(p), Bool(q)) = (&a, &b) {
                            return Ok(Bool(*p ^ *q));
                        }
                        Ok(Int(x ^ y))
                    }
                    BinOp::MatMul => Err(self.binop_type_error("@", &a, &b)),
                };
            }
            (Int(_) | Bool(_) | Float(_), Int(_) | Bool(_) | Float(_)) => {
                let x = as_float(&a)?;
                let y = as_float(&b)?;
                return match op {
                    BinOp::Add => Ok(Float(x + y)),
                    BinOp::Sub => Ok(Float(x - y)),
                    BinOp::Mul => Ok(Float(x * y)),
                    BinOp::Div => {
                        if y == 0.0 {
                            return Err(self.exc(ExcKind::ZeroDivisionError, "division by zero"));
                        }
                        Ok(Float(x / y))
                    }
                    BinOp::FloorDiv | BinOp::Mod => {
                        if y == 0.0 {
                            return Err(self.exc(ExcKind::ZeroDivisionError, "division by zero"));
                        }
                        let (q, r) = float_divmod(x, y);
                        Ok(Float(if op == BinOp::FloorDiv { q } else { r }))
                    }
                    BinOp::Pow => {
                        if x == 0.0 && y < 0.0 {
                            return Err(self.exc(
                                ExcKind::ZeroDivisionError,
                                "zero to a negative power",
                            ));
                        }
                        if x < 0.0 && y.fract() != 0.0 {
                            return unsupported("complex result");
                        }
                        let r = x.powf(y);
                        if r.is_infinite() && x.is_finite() && y.is_finite() {
                            return Err(self.exc(
                                ExcKind::OverflowError,
                                "(34, 'Numerical result out of range')",
                            ));
                        }
                        Ok(Float(r))
                    }
                    _ => {
                        let symbol = binop_symbol(op);
                        Err(self.binop_type_error(symbol, &a, &b))
                    }
                };
            }
            _ => {}
        }
        match (op, &a, &b) {
            (BinOp::Add, Str(x), Str(y)) => {
                let mut s = String::with_capacity(x.len() + y.len());
                s.push_str(x);
                s.push_str(y);
                Ok(Value::string(s))
            }
            (BinOp::Add, Str(_), other) => Err(self.type_error(format!(
                "can only concatenate str (not \"{}\") to str",
                other.type_name()
            ))),
            (BinOp::Add, List(x), List(y)) => {
                let mut v = x.borrow().clone();
                v.extend(y.borrow().iter().cloned());
                Ok(Value::list(v))
            }
            (BinOp::Add, List(_), other) => Err(self.type_error(format!(
                "can only concatenate list (not \"{}\") to list",
                other.type_name()
            ))),
            (BinOp::Add, Tuple(x), Tuple(y)) => {
                let mut v = x.to_vec();
                v.extend(y.iter().cloned());
                Ok(Value::tuple(v))
            }
            (BinOp::Add, Tuple(_), other) => Err(self.type_error(format!(
                "can only concatenate tuple (not \"{}\") to tuple",
                other.type_name()
            ))),
            (BinOp::Add, Bytes(x), Bytes(y)) => {
                let mut v = x.to_vec();
                v.extend_from_slice(y);
                Ok(Bytes(Rc::from(v)))
            }
            (BinOp::Mul, Str(s), Int(_) | Bool(_)) | (BinOp::Mul, Int(_) | Bool(_), Str(s)) => {
                let n = if let Str(_) = &a { as_int(&b) } else { as_int(&a) };
                let n = n.max(0) as usize;
                if s.len().saturating_mul(n) > 1 << 30 {
                    return unsupported("huge string");
                }
                Ok(Value::string(s.repeat(n)))
            }
            (BinOp::Mul, List(l), Int(_) | Bool(_)) | (BinOp::Mul, Int(_) | Bool(_), List(l)) => {
                let n = if let List(_) = &a { as_int(&b) } else { as_int(&a) };
                let items = l.borrow();
                let mut out = Vec::with_capacity(items.len() * n.max(0) as usize);
                for _ in 0..n.max(0) {
                    out.extend(items.iter().cloned());
                }
                Ok(Value::list(out))
            }
            (BinOp::Mul, Tuple(t), Int(_) | Bool(_)) | (BinOp::Mul, Int(_) | Bool(_), Tuple(t)) => {
                let n = if let Tuple(_) = &a { as_int(&b) } else { as_int(&a) };
                let mut out = Vec::new();
                for _ in 0..n.max(0) {
                    out.extend(t.iter().cloned());
                }
                Ok(Value::tuple(out))
            }
            (BinOp::Mul, Bytes(s), Int(n)) | (BinOp::Mul, Int(n), Bytes(s)) => {
                Ok(Bytes(Rc::from(s.repeat((*n).max(0) as usize))))
            }
            (BinOp::Mul, Str(_) | List(_) | Tuple(_), other) => Err(self.type_error(format!(
                "can't multiply sequence by non-int of type '{}'",
                other.type_name()
            ))),
            (BinOp::Mod, Str(fmt), _) => {
                super::format::percent_format(self, fmt, &b).map(Value::string)
            }
            (BinOp::Div, Obj(o), _) if matches!(&**o, super::objects::Obj::Path(_)) => {
                super::modules::path_join(self, &a, &b)
            }
            (BinOp::Div, Str(_), Obj(o)) if matches!(&**o, super::objects::Obj::Path(_)) => {
                super::modules::path_join(self, &a, &b)
            }
            (BinOp::BitOr | BinOp::BitAnd | BinOp::Sub | BinOp::BitXor, Set(_) | FrozenSet(_), Set(_) | FrozenSet(_)) => {
                let x: KeySet = match &a {
                    Set(s) => s.borrow().clone(),
                    FrozenSet(s) => (**s).clone(),
                    _ => unreachable!(),
                };
                let y: KeySet = match &b {
                    Set(s) => s.borrow().clone(),
                    FrozenSet(s) => (**s).clone(),
                    _ => unreachable!(),
                };
                let result: KeySet = match op {
                    BinOp::BitOr => x.union(&y).cloned().collect(),
                    BinOp::BitAnd => x.intersection(&y).cloned().collect(),
                    BinOp::Sub => x.difference(&y).cloned().collect(),
                    _ => x.symmetric_difference(&y).cloned().collect(),
                };
                if let FrozenSet(_) = &a {
                    Ok(FrozenSet(Rc::new(result)))
                } else {
                    Ok(Value::set(result))
                }
            }
            (BinOp::BitOr, Dict(x), Dict(y)) => {
                let mut map = x.borrow().map.clone();
                for (k, v) in y.borrow().map.iter() {
                    map.insert(k.clone(), v.clone());
                }
                Ok(Value::dict(map))
            }
            _ if super::classes::is_user(&a) || super::classes::is_user(&b) => super::classes::binop(self, op, a, b),
            _ => Err(self.binop_type_error(binop_symbol(op), &a, &b)),
        }
    }

    fn binop_type_error(&self, symbol: &str, a: &Value, b: &Value) -> Ex {
        if matches!(a, Value::Obj(_)) || matches!(b, Value::Obj(_)) {
            return Ex::Unsupported(format!("operator {symbol} on library objects"));
        }
        self.type_error(format!(
            "unsupported operand type(s) for {symbol}: '{}' and '{}'",
            a.type_name(),
            b.type_name()
        ))
    }

    pub fn compare(&mut self, op: CmpOp, a: &Value, b: &Value) -> R<bool> {
        match op {
            CmpOp::Eq | CmpOp::Ne => {
                let eq = py_eq(a, b);
                if take_user_eq() {
                    return super::classes::rich_compare(self, op, a, b);
                }
                Ok(eq == (op == CmpOp::Eq))
            }
            CmpOp::Is => Ok(identity(a, b)?),
            CmpOp::IsNot => Ok(!identity(a, b)?),
            CmpOp::In => self.contains(b, a),
            CmpOp::NotIn => Ok(!self.contains(b, a)?),
            CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
                if super::classes::is_user(a) || super::classes::is_user(b) {
                    return super::classes::rich_compare(self, op, a, b);
                }
                let ordering = self.order(a, b, op)?;
                Ok(match ordering {
                    None => false,
                    Some(o) => match op {
                        CmpOp::Lt => o.is_lt(),
                        CmpOp::Le => o.is_le(),
                        CmpOp::Gt => o.is_gt(),
                        _ => o.is_ge(),
                    },
                })
            }
        }
    }

    /// Total or partial ordering used by `<` and sorting. `None` for NaN comparisons.
    pub fn order(&mut self, a: &Value, b: &Value, op: CmpOp) -> R<Option<std::cmp::Ordering>> {
        use std::cmp::Ordering;
        use Value::*;
        if super::classes::is_user(a) || super::classes::is_user(b) {
            return Ok(Some(if super::classes::rich_compare(self, CmpOp::Lt, a, b)? {
                Ordering::Less
            } else if super::classes::rich_compare(self, CmpOp::Lt, b, a)? {
                Ordering::Greater
            } else {
                Ordering::Equal
            }));
        }
        match (a, b) {
            (Int(x), Int(y)) => Ok(Some(x.cmp(y))),
            (Int(_) | Bool(_) | Float(_), Int(_) | Bool(_) | Float(_)) => {
                if let (Some(x), Some(y)) = (int_like(a), int_like(b)) {
                    return Ok(Some(x.cmp(&y)));
                }
                let x = as_float(a)?;
                let y = as_float(b)?;
                Ok(x.partial_cmp(&y))
            }
            (Str(x), Str(y)) => Ok(Some(x.as_ref().cmp(y.as_ref()))),
            (Bytes(x), Bytes(y)) => Ok(Some(x.as_ref().cmp(y.as_ref()))),
            (List(_), List(_)) | (Tuple(_), Tuple(_)) => {
                let x = match a {
                    List(l) => l.borrow().clone(),
                    Tuple(t) => t.to_vec(),
                    _ => unreachable!(),
                };
                let y = match b {
                    List(l) => l.borrow().clone(),
                    Tuple(t) => t.to_vec(),
                    _ => unreachable!(),
                };
                for (p, q) in x.iter().zip(y.iter()) {
                    if p.is(q) || py_eq(p, q) {
                        continue;
                    }
                    return self.order(p, q, op);
                }
                Ok(Some(x.len().cmp(&y.len())))
            }
            (Set(_) | FrozenSet(_), Set(_) | FrozenSet(_)) => {
                let x: Vec<Key> = match a {
                    Set(s) => s.borrow().iter().cloned().collect(),
                    FrozenSet(s) => s.iter().cloned().collect(),
                    _ => unreachable!(),
                };
                let y: KeySet = match b {
                    Set(s) => s.borrow().clone(),
                    FrozenSet(s) => (**s).clone(),
                    _ => unreachable!(),
                };
                let subset = x.iter().all(|k| y.contains(k));
                let xs: KeySet = x.into_iter().collect();
                let superset = y.iter().all(|k| xs.contains(k));
                Ok(match op {
                    CmpOp::Lt => (subset && xs.len() < y.len()).then_some(Ordering::Less),
                    CmpOp::Le => subset.then_some(Ordering::Less),
                    CmpOp::Gt => (superset && xs.len() > y.len()).then_some(Ordering::Greater),
                    _ => superset.then_some(Ordering::Greater),
                })
            }
            (Obj(x), Obj(y)) => match (&**x, &**y) {
                (super::objects::Obj::Path(p), super::objects::Obj::Path(q)) => {
                    Ok(Some(super::modules::path_parts(p).cmp(&super::modules::path_parts(q))))
                }
                _ => unsupported("ordering library objects"),
            },
            _ => {
                let symbol = match op {
                    CmpOp::Lt => "<",
                    CmpOp::Le => "<=",
                    CmpOp::Gt => ">",
                    _ => ">=",
                };
                if matches!(a, Obj(_) | Iter(_) | Func(_)) || matches!(b, Obj(_) | Iter(_) | Func(_)) {
                    return unsupported("ordering library objects");
                }
                Err(self.type_error(format!(
                    "'{symbol}' not supported between instances of '{}' and '{}'",
                    a.type_name(),
                    b.type_name()
                )))
            }
        }
    }

    pub fn contains(&mut self, container: &Value, item: &Value) -> R<bool> {
        if let Value::Instance(_) = container {
            if let Some(r) = super::classes::call_special(self, container, "__contains__", vec![item.clone()])? {
                return self.truthy(&r);
            }
            let it = self.iter(container)?;
            while let Some(v) = self.next(&it)? {
                if v.is(item) || super::classes::rich_compare(self, CmpOp::Eq, &v, item)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if let Value::List(_) | Value::Tuple(_) = container
            && super::classes::is_user(item)
        {
            let items = self.to_vec(container)?;
            for v in &items {
                if v.is(item) || super::classes::rich_compare(self, CmpOp::Eq, v, item)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let found = self.contains_builtin(container, item)?;
        if take_user_eq() {
            return unsupported("membership test calling a user __eq__");
        }
        Ok(found)
    }

    fn contains_builtin(&mut self, container: &Value, item: &Value) -> R<bool> {
        match container {
            Value::Str(s) => match item {
                Value::Str(sub) => Ok(s.contains(&**sub)),
                other => Err(self.type_error(format!(
                    "'in <string>' requires string as left operand, not {}",
                    other.type_name()
                ))),
            },
            Value::List(l) => Ok(l.borrow().iter().any(|v| v.is(item) || py_eq(v, item))),
            Value::Tuple(t) => Ok(t.iter().any(|v| v.is(item) || py_eq(v, item))),
            Value::Dict(d) => {
                let key = self.key(item.clone())?;
                Ok(d.borrow().map.contains_key(&key))
            }
            Value::Set(s) => {
                let key = self.key(item.clone())?;
                Ok(s.borrow().contains(&key))
            }
            Value::FrozenSet(s) => {
                let key = self.key(item.clone())?;
                Ok(s.contains(&key))
            }
            Value::Range(r) => {
                let Some(x) = int_like(item) else {
                    return Ok(false);
                };
                let (start, stop, step) = **r;
                Ok(range_contains(start, stop, step, x))
            }
            Value::Bytes(b) => match item {
                Value::Bytes(sub) => Ok(sub.is_empty() || b.windows(sub.len()).any(|w| w == &sub[..])),
                Value::Int(x) => Ok(b.contains(&(*x as u8))),
                _ => Err(self.type_error("a bytes-like object is required")),
            },
            Value::Obj(o) => match &**o {
                Obj::DictView(ViewKind::Keys, d) => {
                    let key = self.key(item.clone())?;
                    Ok(d.borrow().map.contains_key(&key))
                }
                Obj::DictView(ViewKind::Values, d) => {
                    Ok(d.borrow().map.values().any(|v| v.is(item) || py_eq(v, item)))
                }
                Obj::DictView(ViewKind::Items, d) => {
                    let pair = self.to_vec(item)?;
                    if pair.len() != 2 {
                        return Ok(false);
                    }
                    let key = self.key(pair[0].clone())?;
                    Ok(d.borrow().map.get(&key).is_some_and(|v| py_eq(v, &pair[1])))
                }
                _ => unsupported("membership test on library object"),
            },
            Value::Iter(_) => {
                while let Some(v) = self.next(container)? {
                    if v.is(item) || py_eq(&v, item) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            other => Err(self.type_error(format!(
                "argument of type '{}' is not a container or iterable",
                other.type_name()
            ))),
        }
    }

    // -------------------------------------------------------------- subscripts

    pub fn get_item(&mut self, obj: &Value, index: &Value) -> R<Value> {
        if let Value::Instance(_) = obj {
            return match super::classes::call_special(self, obj, "__getitem__", vec![index.clone()])? {
                Some(v) => Ok(v),
                None => Err(self.type_error(format!("'{}' object is not subscriptable", obj.type_name()))),
            };
        }
        if let Value::Class(_) = obj {
            return unsupported("class subscription");
        }
        match obj {
            Value::List(l) => {
                let l = l.borrow();
                let i = self.seq_index(index, l.len(), "list")?;
                Ok(l[i].clone())
            }
            Value::Tuple(t) => {
                let i = self.seq_index(index, t.len(), "tuple")?;
                Ok(t[i].clone())
            }
            Value::Str(s) => {
                if s.is_ascii() {
                    let i = self.seq_index(index, s.len(), "string")?;
                    return Ok(Value::str(&s[i..i + 1]));
                }
                let chars: Vec<char> = s.chars().collect();
                let i = self.seq_index(index, chars.len(), "string")?;
                Ok(Value::string(chars[i].to_string()))
            }
            Value::Bytes(b) => {
                let i = self.seq_index(index, b.len(), "index")?;
                Ok(Value::Int(b[i] as i64))
            }
            Value::Range(r) => {
                let (start, stop, step) = **r;
                let n = usize::try_from(range_len(start, stop, step))
                    .map_err(|_| Ex::Unsupported("range length exceeds native indexing".into()))?;
                let i = self.seq_index(index, n, "range object")?;
                Ok(Value::Int(range_value(start, step, i as i128) as i64))
            }
            Value::Dict(d) => {
                let key = self.key(index.clone())?;
                if let Some(v) = d.borrow().map.get(&key) {
                    return Ok(v.clone());
                }
                let kind = d.borrow().kind.clone();
                match kind {
                    DictKind::Default(factory) if !matches!(factory, Value::None) => {
                        let v = self.call(factory, Vec::new(), Vec::new())?;
                        d.borrow_mut().map.insert(key, v.clone());
                        Ok(v)
                    }
                    DictKind::Counter => Ok(Value::Int(0)),
                    _ => Err(Ex::Py(Rc::new(ExcObj::new(ExcKind::KeyError, vec![index.clone()], true)))),
                }
            }
            Value::Obj(o) => match &**o {
                Obj::Match(m) => {
                    super::modules::match_group(self, m, index)
                }
                _ => unsupported(format!("subscripting {}", o.type_name())),
            },
            Value::Type(_) | Value::Builtin(_) => unsupported("generic alias subscript"),
            other => Err(self.type_error(format!(
                "'{}' object is not subscriptable",
                other.type_name()
            ))),
        }
    }

    fn seq_index(&self, index: &Value, len: usize, what: &str) -> R<usize> {
        let i = match index {
            Value::Int(i) => *i,
            Value::Bool(b) => *b as i64,
            other => {
                return Err(self.type_error(format!(
                    "{} indices must be integers or slices, not {}",
                    if what == "string" { "string" } else { what },
                    other.type_name()
                )));
            }
        };
        let i = i128::from(i);
        let adjusted = if i < 0 { i + len as i128 } else { i };
        if adjusted < 0 || adjusted >= len as i128 {
            return Err(self.exc(ExcKind::IndexError, format!("{what} index out of range")));
        }
        Ok(adjusted as usize)
    }

    pub fn get_slice(&mut self, obj: &Value, lo: Option<i64>, hi: Option<i64>, step: Option<i64>) -> R<Value> {
        let step = step.unwrap_or(1);
        if step == 0 {
            return Err(self.exc(ExcKind::ValueError, "slice step cannot be zero"));
        }
        match obj {
            Value::List(l) => {
                let l = l.borrow();
                Ok(Value::list(slice_items(&l, lo, hi, step)))
            }
            Value::Tuple(t) => Ok(Value::tuple(slice_items(t, lo, hi, step))),
            Value::Str(s) => {
                if s.is_ascii() {
                    let indices = slice_indices(s.len(), lo, hi, step);
                    if step == 1 {
                        let (a, b) = (indices.0 as usize, indices.1.max(indices.0) as usize);
                        return Ok(Value::str(&s[a..b]));
                    }
                    let bytes = s.as_bytes();
                    let out: String = slice_positions(indices, step).map(|i| bytes[i] as char).collect();
                    return Ok(Value::string(out));
                }
                let chars: Vec<char> = s.chars().collect();
                let indices = slice_indices(chars.len(), lo, hi, step);
                let out: String = slice_positions(indices, step).map(|i| chars[i]).collect();
                Ok(Value::string(out))
            }
            Value::Bytes(b) => {
                let indices = slice_indices(b.len(), lo, hi, step);
                let out: Vec<u8> = slice_positions(indices, step).map(|i| b[i]).collect();
                Ok(Value::Bytes(Rc::from(out)))
            }
            Value::Range(r) => {
                let (start, stop, rstep) = **r;
                let n = isize::try_from(range_len(start, stop, rstep))
                    .map_err(|_| Ex::Unsupported("range length exceeds native slicing".into()))? as usize;
                let (a, b, _) = slice_indices(n, lo, hi, step);
                let overflow = |_| Ex::Unsupported("range slice exceeds native integers".into());
                let new_start = i64::try_from(range_value(start, rstep, i128::from(a))).map_err(overflow)?;
                let new_stop = i64::try_from(range_value(start, rstep, i128::from(b))).map_err(overflow)?;
                let new_step = i64::try_from(i128::from(rstep) * i128::from(step)).map_err(overflow)?;
                Ok(Value::Range(Rc::new((new_start, new_stop, new_step))))
            }
            Value::Obj(o) => match &**o {
                _ => unsupported(format!("slicing {}", o.type_name())),
            },
            other => Err(self.type_error(format!(
                "'{}' object is not subscriptable",
                other.type_name()
            ))),
        }
    }

    pub fn set_item(&mut self, obj: &Value, index: Value, value: Value) -> R<()> {
        if let Value::Instance(_) = obj {
            return match super::classes::call_special(self, obj, "__setitem__", vec![index, value])? {
                Some(_) => Ok(()),
                None => Err(self.type_error(format!("'{}' object does not support item assignment", obj.type_name()))),
            };
        }
        match obj {
            Value::List(l) => {
                let len = l.borrow().len();
                let i = match self.seq_index(&index, len, "list") {
                    Ok(i) => i,
                    Err(Ex::Py(e)) if e.kind == ExcKind::IndexError => {
                        return Err(self.exc(ExcKind::IndexError, "list assignment index out of range"));
                    }
                    Err(e) => return Err(e),
                };
                l.borrow_mut()[i] = value;
                Ok(())
            }
            Value::Dict(d) => {
                let key = self.key(index)?;
                d.borrow_mut().map.insert(key, value);
                Ok(())
            }
            Value::Obj(_) => unsupported("item assignment on library object"),
            other => Err(self.type_error(format!(
                "'{}' object does not support item assignment",
                other.type_name()
            ))),
        }
    }

    fn set_slice(&mut self, obj: &Value, lo: Option<i64>, hi: Option<i64>, step: Option<i64>, value: Value) -> R<()> {
        let Value::List(l) = obj else {
            return match obj {
                Value::Obj(_) => unsupported("slice assignment on library object"),
                other => Err(self.type_error(format!(
                    "'{}' object does not support item assignment",
                    other.type_name()
                ))),
            };
        };
        let items = self.to_vec(&value)?;
        let step = step.unwrap_or(1);
        let len = l.borrow().len();
        if step != 1 {
            return unsupported("extended slice assignment");
        }
        let (a, b, _) = slice_indices(len, lo, hi, 1);
        let (a, b) = (a as usize, (b.max(a)) as usize);
        l.borrow_mut().splice(a..b, items);
        Ok(())
    }

    fn del_item(&mut self, obj: &Value, index: &Value) -> R<()> {
        match obj {
            Value::List(l) => {
                let len = l.borrow().len();
                let i = match self.seq_index(index, len, "list") {
                    Ok(i) => i,
                    Err(Ex::Py(e)) if e.kind == ExcKind::IndexError => {
                        return Err(self.exc(ExcKind::IndexError, "list assignment index out of range"));
                    }
                    Err(e) => return Err(e),
                };
                l.borrow_mut().remove(i);
                Ok(())
            }
            Value::Dict(d) => {
                let key = self.key(index.clone())?;
                if d.borrow_mut().map.shift_remove(&key).is_none() {
                    return Err(Ex::Py(Rc::new(ExcObj::new(ExcKind::KeyError, vec![index.clone()], true))));
                }
                Ok(())
            }
            Value::Obj(_) => unsupported("item deletion on library object"),
            other => Err(self.type_error(format!(
                "'{}' object doesn't support item deletion",
                other.type_name()
            ))),
        }
    }

    fn del_slice(&mut self, obj: &Value, lo: Option<i64>, hi: Option<i64>, step: Option<i64>) -> R<()> {
        let Value::List(l) = obj else {
            return unsupported("slice deletion");
        };
        let step = step.unwrap_or(1);
        if step == 0 {
            return Err(self.exc(ExcKind::ValueError, "slice step cannot be zero"));
        }
        let len = l.borrow().len();
        let indices = slice_indices(len, lo, hi, step);
        let mut remove: Vec<usize> = slice_positions(indices, step).collect();
        remove.sort_unstable();
        let mut list = l.borrow_mut();
        for i in remove.into_iter().rev() {
            list.remove(i);
        }
        Ok(())
    }

    pub fn get_attr(&mut self, obj: &Value, name: &str) -> R<Value> {
        match obj {
            Value::Module(m) => super::modules::module_attr(self, m, name),
            Value::Instance(inst) => {
                let inst = inst.clone();
                super::classes::instance_attr(self, obj, &inst, name)
            }
            Value::Class(c) => {
                let c = c.clone();
                super::classes::class_attr(self, &c, name)
            }
            _ => super::builtins::get_attr(self, obj, name),
        }
    }
}

thread_local! {
    /// Set by `py_eq` when it compared a user object whose class defines equality.
    static USER_EQ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn note_user_eq() {
    USER_EQ.with(|f| f.set(true));
}

pub fn take_user_eq() -> bool {
    USER_EQ.with(|f| f.replace(false))
}

fn contains_opaque(value: &Value, depth: usize) -> bool {
    if depth > 50 {
        return true;
    }
    match value {
        Value::Func(_) | Value::Iter(_) | Value::Method(_) | Value::Builtin(_) => true,
        Value::Exc(e) => !e.exact,
        Value::Obj(o) => matches!(&**o, Obj::File(_) | Obj::Hash(_) | Obj::Partial(..) | Obj::ItemGetter(_) | Obj::AttrGetter(_) | Obj::CsvWriter(_)),
        Value::List(l) => l.borrow().iter().any(|v| contains_opaque(v, depth + 1)),
        Value::Tuple(t) => t.iter().any(|v| contains_opaque(v, depth + 1)),
        Value::Dict(d) => d.borrow().map.iter().any(|(k, v)| contains_opaque(&k.0, depth + 1) || contains_opaque(v, depth + 1)),
        Value::Set(s) => set_order_checked(&s.borrow()).is_none(),
        Value::FrozenSet(s) => set_order_checked(s).is_none(),
        _ => false,
    }
}

fn put_slot(frame: &mut Frame, index: usize, value: Value) {
    match &frame.slots[index] {
        Value::Cell(cell) => *cell.borrow_mut() = value,
        _ => frame.slots[index] = value,
    }
}

fn identity(a: &Value, b: &Value) -> R<bool> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) if x == y && !(-5..=256).contains(x) => {
            unsupported("identity of large integers")
        }
        (Value::Float(_), Value::Float(_)) => unsupported("identity of floats"),
        (Value::Str(x), Value::Str(y)) if !Rc::ptr_eq(x, y) && x == y => {
            unsupported("identity of equal strings")
        }
        (Value::Tuple(x), Value::Tuple(y)) if !Rc::ptr_eq(x, y) && !x.is_empty() => {
            if py_eq(a, b) {
                unsupported("identity of equal tuples")
            } else {
                Ok(false)
            }
        }
        _ => Ok(a.is(b)),
    }
}

pub fn as_int(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        Value::Bool(b) => *b as i64,
        _ => 0,
    }
}

fn int_like(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

pub fn as_float(v: &Value) -> R<f64> {
    match v {
        Value::Float(f) => Ok(*f),
        Value::Int(i) => {
            if i.unsigned_abs() > (1 << 53) {
                return unsupported("inexact int to float conversion");
            }
            Ok(*i as f64)
        }
        Value::Bool(b) => Ok(*b as i64 as f64),
        _ => unsupported("float conversion"),
    }
}

pub fn floor_divmod(x: i64, y: i64) -> Option<(i64, i64)> {
    let q = x.checked_div(y)?;
    let r = x % y;
    if r != 0 && ((r < 0) != (y < 0)) {
        Some((q - 1, r + y))
    } else {
        Some((q, r))
    }
}

pub fn float_divmod(x: f64, y: f64) -> (f64, f64) {
    let mut m = x % y;
    let mut div = (x - m) / y;
    if m != 0.0 {
        if (y < 0.0) != (m < 0.0) {
            m += y;
            div -= 1.0;
        }
    } else {
        m = 0.0_f64.copysign(y);
    }
    let floordiv = if div != 0.0 {
        let mut f = div.floor();
        if div - f > 0.5 {
            f += 1.0;
        }
        f
    } else {
        0.0_f64.copysign(x / y)
    };
    (floordiv, m)
}

fn binop_symbol(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::FloorDiv => "//",
        BinOp::Mod => "%",
        BinOp::Pow => "** or pow()",
        BinOp::LShift => "<<",
        BinOp::RShift => ">>",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::MatMul => "@",
    }
}

/// Normalize slice bounds like CPython's PySlice_AdjustIndices.
pub fn slice_indices(len: usize, lo: Option<i64>, hi: Option<i64>, step: i64) -> (i64, i64, i64) {
    let len = len as i64;
    let adjust = |v: i64, low: i64, high: i64| {
        if v < 0 {
            (v + len).max(low)
        } else {
            v.min(high)
        }
    };
    let (start, stop) = if step > 0 {
        (
            lo.map(|v| adjust(v, 0, len)).unwrap_or(0),
            hi.map(|v| adjust(v, 0, len)).unwrap_or(len),
        )
    } else {
        (
            lo.map(|v| adjust(v, -1, len - 1)).unwrap_or(len - 1),
            hi.map(|v| adjust(v, -1, len - 1)).unwrap_or(-1),
        )
    };
    (start, stop, step)
}

fn slice_positions((start, stop, _): (i64, i64, i64), step: i64) -> impl Iterator<Item = usize> {
    let mut i = start;
    std::iter::from_fn(move || {
        if (step > 0 && i < stop) || (step < 0 && i > stop) {
            let v = i as usize;
            i += step;
            Some(v)
        } else {
            None
        }
    })
}

fn slice_items(items: &[Value], lo: Option<i64>, hi: Option<i64>, step: i64) -> Vec<Value> {
    let indices = slice_indices(items.len(), lo, hi, step);
    if step == 1 {
        let (a, b) = (indices.0 as usize, indices.1.max(indices.0) as usize);
        return items[a..b].to_vec();
    }
    slice_positions(indices, step).map(|i| items[i].clone()).collect()
}

pub fn split_lines_keep(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            out.push(text[start..=i].to_string());
            start = i + 1;
        }
    }
    if start < text.len() {
        out.push(text[start..].to_string());
    }
    out
}

fn line_value(obj: &Rc<Obj>, line: Vec<u8>) -> Value {
    if let Obj::File(f) = &**obj
        && f.borrow().binary
    {
        return Value::Bytes(Rc::from(line));
    }
    Value::string(String::from_utf8(line).unwrap_or_default())
}

impl std::fmt::Debug for Iter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<iterator>")
    }
}
