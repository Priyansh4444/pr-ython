//! `subprocess.Popen`, `os.popen` and `os.wait4`: programs that run beside this one.

use super::exchange::{self, Exchange, Input};
use super::{Spec, Target, deadline, output_value, pipes, returncode, spawn, timeout_error};
use crate::py::builtins::{Kw, no_kw, no_method, take_kw};
use crate::py::extension::{Extension, wrap};
use crate::py::fs::{Unread, close_file, written_to};
use crate::py::interp::{Ex, Interp, R, unsupported};
use crate::py::objects::{FileKind, FileObj, Obj, Origin};
use crate::py::shared::Text;
use crate::py::value::Value;
use num_traits::AsPrimitive;
use std::cell::{Cell, RefCell, RefMut};
use std::fs::File;
use std::io::BufWriter;
use std::process::Child;
use std::rc::Rc;
use std::time::Instant;

/// The attributes that only `Popen` has.
pub const ATTRS: &[&str] = &["communicate", "kill", "pid", "poll", "send_signal", "terminate", "wait"];

#[derive(Debug)]
struct Popen {
    args: Value,
    child: RefCell<Child>,
    /// The exit status, once a method has seen that the program ended.
    returncode: Cell<Option<i64>>,
    /// The files `stdin`, `stdout` and `stderr`, or None for what is no pipe.
    files: [Value; 3],
    /// Whether outputs become text, and what of those that are no UTF-8.
    text: bool,
    errors: Option<Text>,
    /// What `communicate()` has begun and the end of its time interrupted.
    exchange: RefCell<Option<Exchange>>,
}

impl Popen {
    /// The exit status, if the program has ended by now.
    fn poll(&self) -> R<Option<i64>> {
        if self.returncode.get().is_none() {
            let status = exchange::ended(&mut self.child.borrow_mut()).map_err(|e| Interp::os_error_bare(&e))?;
            self.returncode.set(status.map(returncode));
        }
        Ok(self.returncode.get())
    }

    fn wait(&self, timeout: Option<f64>, deadline: Option<Instant>) -> R<i64> {
        if self.returncode.get().is_none() {
            let status = exchange::wait(&mut self.child.borrow_mut(), deadline);
            self.returncode.set(status.map_err(|e| Interp::os_error_bare(&e))?.map(returncode));
        }
        let nothing = [Value::None, Value::None];
        self.returncode.get().ok_or_else(|| timeout_error(&self.args, timeout.unwrap_or(0.0), nothing))
    }

    fn communicate(&self, input: Option<Vec<u8>>, timeout: Option<f64>) -> R<Value> {
        let deadline = deadline(timeout)?;
        let mut held = self.exchange.borrow_mut();
        if held.is_some() && input.is_some() {
            return unsupported("more input for a running program");
        }
        if held.is_none() {
            *held = Some(self.exchange(input, timeout.is_some())?);
        }
        let Some(exchange) = held.as_mut() else { return unsupported("a program without pipes") };
        if !exchange.finish(deadline).map_err(|e| Interp::os_error_bare(&e))? {
            return Err(timeout_error(&self.args, timeout.unwrap_or(0.0), exchange.partial()));
        }
        self.wait(timeout, deadline)?;
        let [_, output, errors] = &self.files;
        let [stdout, stderr] = exchange.gathered.each_ref();
        let shown = |file: &Value, data: &[u8]| match file {
            Value::None => Ok(Value::None),
            _ => output_value(data.to_vec(), self.text, self.errors.as_deref()),
        };
        Ok(Value::tuple(vec![shown(output, stdout)?, shown(errors, stderr)?]))
    }

    /// Takes the pipes out of the files, which are closed from then on.
    fn exchange(&self, input: Option<Vec<u8>>, limited: bool) -> R<Exchange> {
        let mut exchange = Exchange::default();
        let [stdin, outputs @ ..] = &self.files;
        if let Some(mut file) = file_of(stdin)
            && let Some(writer) = file.writer.take()
        {
            file.closed = true;
            let (pipe, waiting) = writer.into_parts();
            let mut data = waiting.map_err(|_| Ex::Unsupported("a pipe in an unknown state".into()))?;
            data.extend(input.unwrap_or_default());
            exchange.input = Some(Input { pipe, data, written: 0 });
        }
        let several = limited || self.files.iter().filter(|file| !matches!(file, Value::None)).count() > 1;
        for ((file, open), gathered) in outputs.iter().zip(&mut exchange.open).zip(&mut exchange.gathered) {
            let Some(mut file) = file_of(file) else { continue };
            if file.closed {
                return unsupported("communicate() after closing a pipe");
            }
            file.closed = true;
            let used = std::mem::take(&mut file.pos);
            gathered.extend_from_slice(file.data.get(used..).unwrap_or_default());
            if let Some(rest) = file.rest.take() {
                let (raw, pipe) = rest.into_parts();
                gathered.extend_from_slice(&raw);
                *open = Some(pipe);
            }
            if several && !gathered.is_empty() {
                // `CPython` loses what it has read ahead here.
                return unsupported("communicate() after reading from a pipe");
            }
        }
        Ok(exchange)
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
        let [stdin, stdout, stderr] = &self.files;
        Ok(Some(match name {
            "args" => self.args.clone(),
            "pid" => Value::Int(self.child.borrow().id().into()),
            "stdin" => stdin.clone(),
            "stdout" => stdout.clone(),
            "stderr" => stderr.clone(),
            "returncode" => self.returncode.get().map_or(Value::None, Value::Int),
            _ => return unsupported(format!("subprocess.Popen.{name}")),
        }))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
        if !matches!(name, "wait" | "communicate" | "poll" | "send_signal" | "terminate" | "kill") {
            return no_method(interp, &Value::Obj(this.clone()), name);
        }
        let mut args = args.into_iter();
        let input = if name == "communicate" { args.next().or_else(|| take_kw(&mut kw, "input")) } else { None };
        let argument = match name {
            "wait" | "communicate" => args.next().or_else(|| take_kw(&mut kw, "timeout")),
            "send_signal" => args.next(),
            _ => None,
        };
        no_kw(&kw, name)?;
        if args.next().is_some() {
            return unsupported(format!("the arguments of Popen.{name}()"));
        }
        interp.commit()?;
        let signal = match (name, &argument) {
            ("poll", _) => return Ok(self.poll()?.map_or(Value::None, Value::Int)),
            ("send_signal", Some(Value::Int(signal))) => *signal,
            ("terminate", _) => libc::SIGTERM.into(),
            ("kill", _) => libc::SIGKILL.into(),
            ("wait" | "communicate", _) => {
                let timeout = match argument {
                    None | Some(Value::None) => None,
                    Some(Value::Int(seconds)) => Some(seconds.as_()),
                    Some(Value::Float(seconds)) => Some(seconds),
                    _ => return unsupported("timeout type"),
                };
                if name == "wait" {
                    return self.wait(timeout, deadline(timeout)?).map(Value::Int);
                }
                return self.communicate(super::input_bytes(input, self.text)?, timeout);
            }
            _ => return unsupported("a signal of this type"),
        };
        self.signal(signal).map(|()| Value::None)
    }

    fn enter(&self) -> R<()> {
        Ok(())
    }

    fn leave(&self, _interp: &mut Interp, _failed: bool) -> R<()> {
        let [stdin, outputs @ ..] = &self.files;
        for file in outputs.iter().chain([stdin]) {
            if let Some(mut file) = file_of(file) {
                close_file(&mut file).map_err(|e| Interp::os_error_bare(&e))?;
            }
        }
        self.wait(None, None).map(drop)
    }
}

fn file_of(value: &Value) -> Option<RefMut<'_, FileObj>> {
    let Value::Obj(object) = value else { return None };
    if let Obj::File(file) = &**object { Some(file.borrow_mut()) } else { None }
}

/// `subprocess.Popen(...)`.
pub fn start(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if ["input", "timeout", "capture_output"].iter().any(|name| kw.iter().any(|(given, _)| **given == **name)) {
        return unsupported("an argument that Popen does not take");
    }
    let by_line = match take_kw(&mut kw, "bufsize") {
        Some(Value::Int(0)) => return unsupported("a pipe without a buffer"),
        size => matches!(size, Some(Value::Int(1))),
    };
    let session = take_kw(&mut kw, "start_new_session").is_some_and(|value| value.truthy());
    let (args, spec) = super::parse_spec(interp, args, &mut kw, None)?;
    no_kw(&kw, "Popen")?;
    let (text, errors) = (spec.text, spec.errors.clone());
    let (mut child, merged) = spawn(interp, &args, Spec { session, ..spec })?;
    let [input, output, failures] = pipes(&mut child, merged);
    let reader =
        |pipe: Option<File>| pipe.map_or(Value::None, |pipe| read_end(pipe, text, errors.clone()).into_value());
    let (stdout, stderr) = (reader(output), reader(failures));
    let stdin = input.map_or(Value::None, |pipe| {
        let mut file = FileObj::new(FileKind::Pipe, Text::from(""), !text, Vec::new());
        file.reading = false;
        let room = if by_line { 0 } else { 128 << 10 };
        written_to(interp, file, BufWriter::with_capacity(room, pipe))
    });
    let files = [stdin, stdout, stderr];
    let (child, returncode, exchange) = (RefCell::new(child), Cell::new(None), RefCell::new(None));
    Ok(wrap(Popen { args, child, returncode, files, text, errors, exchange }))
}

/// The file that a program writes to.
fn read_end(pipe: File, text: bool, errors: Option<Text>) -> FileObj {
    let mut file = FileObj::new(FileKind::Pipe, Text::from(""), !text, Vec::new());
    file.rest = Some(Box::new(Unread::pipe(pipe, text, errors)));
    file
}

/// `os.popen(command)`, which reads what the command writes.
pub fn popen(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let command = args.next().or_else(|| take_kw(&mut kw, "cmd"));
    let mode = args.next().or_else(|| take_kw(&mut kw, "mode"));
    no_kw(&kw, "popen")?;
    let (Some(command @ Value::Str(_)), None) = (command, args.next()) else {
        return unsupported("the arguments of os.popen()");
    };
    if mode.is_some_and(|mode| !matches!(mode, Value::Str(mode) if &*mode == "r")) {
        return unsupported("writing to a command");
    }
    let spec = Spec { stdout: Target::Pipe, shell: true, text: true, ..Spec::default() };
    let (mut child, _) = spawn(interp, &command, spec)?;
    let [_, Some(pipe), _] = pipes(&mut child, None) else { return unsupported("a command without output") };
    let mut file = read_end(pipe, true, None);
    file.origin = Origin::Program(child);
    Ok(file.into_value())
}

/// What `close()` returns for a file that `os.popen` gave: nothing if the command succeeded.
pub fn popen_status(child: &mut Child) -> R<Value> {
    let status = exchange::wait(child, None).map_err(|e| Interp::os_error_bare(&e))?;
    let code = status.map_or(0, returncode);
    Ok(if code == 0 { Value::None } else { Value::Int(code.saturating_mul(256)) })
}

/// `os.wait4(pid, options)`.
pub fn wait_for(args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, "wait4")?;
    let [Value::Int(pid), Value::Int(options)] = args else { return unsupported("the arguments of os.wait4()") };
    let (Ok(pid), Ok(options)) = (libc::pid_t::try_from(*pid), i32::try_from(*options)) else {
        return unsupported("the arguments of os.wait4()");
    };
    let (mut status, mut used) = (0, std::mem::MaybeUninit::<libc::rusage>::zeroed());
    // SAFETY: the call writes to these two places only, and a record of zeros is valid.
    let (pid, used) = unsafe { (libc::wait4(pid, &raw mut status, options, used.as_mut_ptr()), used.assume_init()) };
    if pid < 0 {
        return Err(Interp::os_error_bare(&std::io::Error::last_os_error()));
    }
    Ok(Value::tuple(vec![Value::Int(pid.into()), Value::Int(status.into()), crate::py::resource::shown(&used)]))
}
