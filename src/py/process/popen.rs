//! `subprocess.Popen` of a program that pr-ython exchanges nothing with over pipes: one that is
//! started and left alone, waited for, or ended.

use super::{Spec, Target, returncode, spawn, timeout_error, wait};
use crate::py::builtins::{Kw, no_kw, no_method, take_kw};
use crate::py::extension::{Extension, wrap};
use crate::py::interp::{Interp, R, unsupported};
use crate::py::objects::Obj;
use crate::py::value::Value;
use num_traits::AsPrimitive;
use std::cell::{Cell, RefCell};
use std::process::Child;
use std::rc::Rc;
use std::time::Duration;

/// The attributes that only `Popen` has.
pub const ATTRS: &[&str] = &["communicate", "kill", "pid", "poll", "send_signal", "terminate", "wait"];

#[derive(Debug)]
struct Popen {
    args: Value,
    child: RefCell<Child>,
    /// The exit status, once a method has seen that the program ended.
    returncode: Cell<Option<i64>>,
}

impl Popen {
    /// The exit status, if the program has ended by now.
    fn poll(&self) -> R<Option<i64>> {
        let status = self.child.borrow_mut().try_wait().map_err(|e| Interp::os_error_bare(&e))?;
        self.returncode.set(status.map(returncode));
        Ok(self.returncode.get())
    }

    fn wait(&self, timeout: Option<f64>) -> R<i64> {
        let limit = timeout.map(|seconds| Duration::try_from_secs_f64(seconds.max(0.0))).transpose();
        let Ok(limit) = limit else { return unsupported("subprocess timeout out of range") };
        let status = wait(&mut self.child.borrow_mut(), limit).map_err(|e| Interp::os_error_bare(&e))?;
        self.returncode.set(status.map(returncode));
        self.returncode.get().ok_or_else(|| timeout_error(&self.args, timeout.unwrap_or(0.0)))
    }

    /// Sends a signal unless the program has ended.
    fn signal(&self, signal: i64) -> R<()> {
        if self.poll()?.is_some() {
            return Ok(());
        }
        let (Ok(pid), Ok(signal)) = (libc::pid_t::try_from(self.child.borrow().id()), i32::try_from(signal)) else {
            return unsupported("a signal out of range");
        };
        // SAFETY: kill(2) takes plain integers and touches no memory of ours. The program was not
        // waited for yet, so the number is still that of its process.
        if unsafe { libc::kill(pid, signal) } == 0 {
            Ok(())
        } else {
            Err(Interp::os_error_bare(&std::io::Error::last_os_error()))
        }
    }
}

impl Extension for Popen {
    fn type_name(&self) -> &'static str {
        "subprocess.Popen"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "args" => self.args.clone(),
            "pid" => Value::Int(self.child.borrow().id().into()),
            "stdin" | "stdout" | "stderr" => Value::None,
            "returncode" => self.returncode.get().map_or(Value::None, Value::Int),
            _ => return unsupported(format!("subprocess.Popen.{name}")),
        }))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
        let most = usize::from(matches!(name, "wait" | "send_signal"));
        if !matches!(name, "wait" | "communicate" | "poll" | "send_signal" | "terminate" | "kill") {
            return no_method(interp, &Value::Obj(this.clone()), name);
        }
        let timeout = if matches!(name, "wait" | "communicate") { take_kw(&mut kw, "timeout") } else { None };
        no_kw(&kw, name)?;
        if args.len() > most || timeout.is_some() && !args.is_empty() {
            return unsupported(format!("the arguments of Popen.{name}()"));
        }
        let argument = args.into_iter().next().or(timeout).unwrap_or(Value::None);
        interp.commit()?;
        if name == "poll" {
            return Ok(self.poll()?.map_or(Value::None, Value::Int));
        }
        let signal = match (name, &argument) {
            ("send_signal", Value::Int(signal)) => *signal,
            ("terminate", _) => libc::SIGTERM.into(),
            ("kill", _) => libc::SIGKILL.into(),
            ("wait" | "communicate", _) => {
                let status = self.wait(match argument {
                    Value::None => None,
                    Value::Int(seconds) => Some(seconds.as_()),
                    Value::Float(seconds) => Some(seconds),
                    _ => return unsupported("timeout type"),
                })?;
                let nothing = || Value::tuple(vec![Value::None, Value::None]);
                return Ok(if name == "wait" { Value::Int(status) } else { nothing() });
            }
            _ => return unsupported("a signal of this type"),
        };
        self.signal(signal).map(|()| Value::None)
    }

    fn enter(&self) -> R<()> {
        Ok(())
    }

    fn leave(&self, _interp: &mut Interp, _failed: bool) -> R<()> {
        self.wait(None).map(drop)
    }
}

/// `subprocess.Popen(...)`.
pub fn start(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if ["input", "timeout", "capture_output"].iter().any(|name| kw.iter().any(|(given, _)| **given == **name)) {
        return unsupported("an argument that Popen does not take");
    }
    let session = take_kw(&mut kw, "start_new_session").is_some_and(|value| value.truthy());
    let (args, spec) = super::parse_spec(interp, args, &mut kw, None)?;
    no_kw(&kw, "Popen")?;
    if [&spec.stdin, &spec.stdout, &spec.stderr].iter().any(|target| matches!(target, Target::Pipe)) {
        return unsupported("a pipe to a running program");
    }
    let (child, _) = spawn(interp, &args, Spec { session, ..spec })?;
    Ok(wrap(Popen { args, child: RefCell::new(child), returncode: Cell::new(None) }))
}
