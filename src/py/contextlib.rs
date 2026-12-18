//! `contextlib`: what `CPython` writes there in Python, with its rules for the errors that pass.

use super::builtins::{Kw, no_kw, take_kw};
use super::generator::Resume;
use super::interp::{Ex, Flow, Interp, R, unsupported};
use super::modules::{call_module_function, through_library};
use super::objects::Obj;
use super::value::{ExcKind, ExcObj, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Debug)]
pub enum Manager {
    /// What `contextmanager` makes of a generator function.
    Factory(Value),
    /// What that makes: the generator, and whether it was entered.
    Generator(Value, Cell<bool>),
    Suppress(Value),
    Closing(Value),
    Null(Value),
    /// The stream (1 or 2), what it goes to, and what it went to before each time it was entered.
    Redirect(u8, Value, RefCell<Vec<Option<Value>>>),
    /// The directory, and the ones it left.
    Chdir(Value, RefCell<Vec<Value>>),
}

impl Manager {
    /// The generator function, if this is what `contextmanager` made of one.
    pub const fn function(&self) -> Option<&Value> {
        match self {
            Self::Factory(function) => Some(function),
            _ => None,
        }
    }

    /// Whether it is a `ContextDecorator`.
    pub const fn is_decorator(&self) -> bool {
        matches!(self, Self::Generator(..))
    }

    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Factory(_) => "function",
            Self::Generator(..) => "_GeneratorContextManager",
            Self::Suppress(_) => "suppress",
            Self::Closing(_) => "closing",
            Self::Null(_) => "nullcontext",
            Self::Redirect(1, ..) => "redirect_stdout",
            Self::Redirect(..) => "redirect_stderr",
            Self::Chdir(..) => "chdir",
        }
    }
}

fn new(manager: Manager) -> Value {
    Value::Obj(Rc::new(Obj::Context(Box::new(manager))))
}

/// A function of `contextlib`.
pub fn function(name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let manager = match name {
        "contextmanager" => {
            no_kw(&kw, name)?;
            match (args.next(), args.next()) {
                (Some(function @ Value::Func(_)), None) => Manager::Factory(function),
                _ => return unsupported("contextmanager of this object"),
            }
        }
        "suppress" => {
            no_kw(&kw, name)?;
            let classes: Vec<Value> = args.collect();
            if !classes.iter().all(is_exception_class) {
                return unsupported("suppress of what is no exception class");
            }
            Manager::Suppress(Value::tuple(classes))
        }
        "nullcontext" => {
            let result = take_kw(&mut kw, "enter_result");
            no_kw(&kw, name)?;
            match (args.next(), result, args.next()) {
                (None, None, None) => Manager::Null(Value::None),
                (Some(result), None, None) | (None, Some(result), None) => Manager::Null(result),
                _ => return unsupported("these arguments of nullcontext"),
            }
        }
        "closing" | "redirect_stdout" | "redirect_stderr" | "chdir" => {
            let keyword = match name {
                "closing" => "thing",
                "chdir" => "path",
                _ => "new_target",
            };
            let given = take_kw(&mut kw, keyword);
            no_kw(&kw, name)?;
            let ((Some(value), None, None) | (None, Some(value), None)) = (args.next(), given, args.next()) else {
                return unsupported(format!("these arguments of {name}"));
            };
            match name {
                "closing" => Manager::Closing(value),
                "chdir" => Manager::Chdir(value, RefCell::default()),
                _ if !is_stream(&value) => return unsupported("redirecting to this object"),
                "redirect_stdout" => Manager::Redirect(1, value, RefCell::default()),
                _ => Manager::Redirect(2, value, RefCell::default()),
            }
        }
        _ => return unsupported(format!("contextlib.{name}")),
    };
    Ok(new(manager))
}

fn is_exception_class(value: &Value) -> bool {
    match value {
        Value::ExcType(_) => true,
        Value::Class(class) => class.exc_base.is_some(),
        Value::Tuple(items) => items.iter().all(is_exception_class),
        _ => false,
    }
}

/// Whether `print` can write to this as `sys.stdout` or `sys.stderr`.
fn is_stream(value: &Value) -> bool {
    matches!(value, Value::Obj(obj) if matches!(&**obj, Obj::Stream(1 | 2) | Obj::File(_)))
}

/// Calls what `contextlib` made.
pub fn call(interp: &mut Interp, manager: &Manager, args: Vec<Value>, kw: Kw) -> R<Value> {
    let Manager::Factory(function) = manager else {
        return unsupported(format!("calling a {}", manager.type_name()));
    };
    let generator = through_library(interp.call(function.clone(), args, kw))?;
    match &generator {
        Value::Iter(iter) if iter.borrow().is_generator() => {}
        _ => return unsupported("contextmanager of a function that is no generator"),
    }
    Ok(new(Manager::Generator(generator, Cell::new(false))))
}

/// An attribute of what `contextlib` made.
pub fn attr(interp: &mut Interp, manager: &Manager, name: &str) -> R<Value> {
    match (manager, name) {
        (Manager::Factory(function), "__wrapped__") => Ok(function.clone()),
        (Manager::Factory(function), "__name__" | "__qualname__" | "__doc__" | "__module__") => {
            interp.get_attr(function, name)
        }
        _ => unsupported(format!("attribute {name} of {}", manager.type_name())),
    }
}

fn runtime_error(message: &str) -> Rc<ExcObj> {
    Rc::new(ExcObj::new(ExcKind::RuntimeError, vec![Value::str(message)], true))
}

impl Interp {
    /// What `sys.stdout` or `sys.stderr` is.
    pub fn sys_stream(&self, fd: u8) -> Value {
        let redirected = if fd == 1 { &self.streams.0 } else { &self.streams.1 };
        redirected.clone().unwrap_or_else(|| Value::Obj(Rc::new(Obj::Stream(fd))))
    }

    /// Enters a manager of `contextlib`.
    pub(super) fn enter_context(&mut self, manager: &Manager) -> R<Value> {
        match manager {
            Manager::Generator(generator, entered) => {
                if entered.replace(true) {
                    return unsupported("entering a generator context manager twice");
                }
                match self.in_library_call(|interp| interp.drive(generator, Resume::Next)) {
                    Ok(Some(value)) => Ok(value),
                    Ok(None) => {
                        let error = runtime_error("generator didn't yield");
                        error.suppress_context.set(true);
                        through_library(Err(Ex::Py(error)))
                    }
                    Err(error) => through_library(Err(error)),
                }
            }
            Manager::Suppress(_) | Manager::Factory(_) => Ok(Value::None),
            Manager::Closing(value) | Manager::Null(value) => Ok(value.clone()),
            Manager::Redirect(fd, target, saved) => {
                let stream = if *fd == 1 { &mut self.streams.0 } else { &mut self.streams.1 };
                saved.borrow_mut().push(stream.replace(target.clone()));
                Ok(target.clone())
            }
            Manager::Chdir(path, saved) => {
                let cwd = through_library(call_module_function(self, "os.getcwd", Vec::new(), Kw::default()))?;
                through_library(call_module_function(self, "os.chdir", vec![path.clone()], Kw::default()))?;
                saved.borrow_mut().push(cwd);
                Ok(Value::None)
            }
        }
    }

    /// Ends a `with` block on `line` that ended in `result` with a manager of `contextlib`.
    pub(super) fn leave_context(&mut self, manager: &Manager, result: R<Flow>, line: u32) -> R<Flow> {
        let exc = match &result {
            Err(Ex::Py(exc)) => Some(exc.clone()),
            Err(_) => return result,
            Ok(_) => None,
        };
        if let Some(exc) = &exc {
            self.handle(exc);
        }
        self.set_line(line);
        let left = self.leave_context_raising(manager, exc.as_ref());
        if exc.is_some() {
            self.handling.pop();
        }
        match (left, exc) {
            (Ok(true), _) => Ok(Flow::Normal),
            (Ok(false), Some(exc)) => {
                self.raise_again(&exc, self.stack.len().saturating_sub(1));
                Err(Ex::Py(exc))
            }
            (Ok(false), None) => result,
            (Err(error), _) => Err(error),
        }
    }

    /// `__exit__` of a manager: whether it suppresses the exception that ended the block.
    fn leave_context_raising(&mut self, manager: &Manager, exc: Option<&Rc<ExcObj>>) -> R<bool> {
        match manager {
            Manager::Generator(generator, _) => self.leave_generator(generator, exc),
            Manager::Suppress(classes) => exc.map_or(Ok(false), |exc| Self::exception_matches(exc, classes)),
            Manager::Closing(thing) => {
                let closed = super::builtins::call_method(self, thing.clone(), "close", Vec::new(), Kw::default());
                through_library(closed).map(|_| false)
            }
            Manager::Null(_) | Manager::Factory(_) => Ok(false),
            Manager::Redirect(fd, _, saved) => {
                let stream = if *fd == 1 { &mut self.streams.0 } else { &mut self.streams.1 };
                *stream = saved.borrow_mut().pop().flatten();
                Ok(false)
            }
            Manager::Chdir(_, saved) => {
                let Some(cwd) = saved.borrow_mut().pop() else { return unsupported("leaving chdir") };
                through_library(call_module_function(self, "os.chdir", vec![cwd], Kw::default())).map(|_| false)
            }
        }
    }

    /// `_GeneratorContextManager.__exit__`.
    fn leave_generator(&mut self, generator: &Value, exc: Option<&Rc<ExcObj>>) -> R<bool> {
        let Some(exc) = exc else {
            return match self.in_library_call(|interp| interp.drive(generator, Resume::Next)) {
                Ok(None) => Ok(false),
                Ok(Some(_)) => self.not_stopped(generator, "generator didn't stop"),
                Err(error) => through_library(Err(error)),
            };
        };
        let (traceback, library) = (exc.traceback.borrow().clone(), exc.library.get());
        let thrown = self.in_library_call(|interp| interp.drive(generator, Resume::Throw(exc.clone())));
        let restore = |raised: &Rc<ExcObj>| {
            *raised.traceback.borrow_mut() = traceback;
            raised.library.set(library);
            Ok(false)
        };
        match thrown {
            Ok(None) => Ok(true),
            Ok(Some(_)) => self.not_stopped(generator, "generator didn't stop after throw()"),
            Err(Ex::Py(raised)) if Rc::ptr_eq(&raised, exc) => restore(exc),
            Err(Ex::Py(raised))
                if raised.kind == ExcKind::RuntimeError
                    && raised.class.is_none()
                    && exc.kind == ExcKind::StopIteration
                    && raised.cause.borrow().as_ref().is_some_and(|cause| Rc::ptr_eq(cause, exc)) =>
            {
                restore(exc)
            }
            Err(error) => through_library(Err(error)),
        }
    }

    /// The error of a generator that yields once more, which is closed then.
    fn not_stopped(&mut self, generator: &Value, message: &str) -> R<bool> {
        let error = runtime_error(message);
        if let Some(handled) = self.handling.last() {
            *error.context.borrow_mut() = Some(handled.clone());
        }
        match self.close(generator) {
            Ok(_) => through_library(Err(Ex::Py(error))),
            Err(_) => unsupported("an error while a generator context manager is closed"),
        }
    }
}
