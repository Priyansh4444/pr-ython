//! subprocess.run / `check_output` / call / `check_call` / getoutput, and in a module of its own `Popen`.

mod popen;

pub use popen::ATTRS;

use super::builtins::{Kw, no_kw, take_kw};
use super::fs::{decode_text, fspath};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::{Completed, Obj};
use super::shared::{Shared, Text};
use super::value::{ExcKind, ExcObj, Value, float_repr};
use num_traits::AsPrimitive;
use std::io::{PipeReader, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const PIPE: i64 = -1;
pub const STDOUT: i64 = -2;
pub const DEVNULL: i64 = -3;

pub fn environ_pairs(interp: &Interp) -> Vec<(String, String)> {
    let Value::Dict(d) = interp.environ() else { return Vec::new() };
    d.borrow().map.iter().filter_map(|(k, v)| env_pair(&k.0, v)).collect()
}

fn env_pair(key: &Value, value: &Value) -> Option<(String, String)> {
    match (key, value) {
        (Value::Str(k), Value::Str(v)) => Some((k.to_string(), v.to_string())),
        _ => None,
    }
}

#[derive(Default)]
enum Target {
    #[default]
    Inherit,
    Pipe,
    Null,
    Merge,
    File(std::fs::File),
}

fn target(v: Option<Value>, allow_merge: bool) -> R<Target> {
    Ok(match v {
        None | Some(Value::None) => Target::Inherit,
        Some(Value::Int(PIPE)) => Target::Pipe,
        Some(Value::Int(DEVNULL)) => Target::Null,
        Some(Value::Int(STDOUT)) if allow_merge => Target::Merge,
        Some(Value::Obj(o)) => match &*o {
            Obj::File(f) if f.borrow().kind == super::objects::FileKind::Disk => {
                let mut f = f.borrow_mut();
                let path = f.path.clone();
                let Some(writer) = f.writer.as_mut() else {
                    return unsupported("read-mode file as subprocess output");
                };
                writer.flush().map_err(|e| Interp::os_error(&e, &path))?;
                Target::File(writer.get_ref().try_clone().map_err(|e| Interp::os_error(&e, &path))?)
            }
            Obj::Stream(stream @ (1 | 2)) => {
                let (stdout, stderr) = (std::io::stdout(), std::io::stderr());
                let stream = if *stream == 1 { stdout.as_fd() } else { stderr.as_fd() };
                Target::File(stream.try_clone_to_owned().map_err(|e| Interp::os_error_bare(&e))?.into())
            }
            _ => return unsupported("subprocess stream target"),
        },
        Some(_) => return unsupported("subprocess stream target"),
    })
}

pub fn called_process_error(_interp: &Interp, returncode: i64, cmd: Value, stdout: Value, stderr: Value) -> R<Ex> {
    let cmd_repr = interp_repr(&cmd);
    let message = if returncode < 0 {
        let signal = returncode.checked_neg().ok_or_else(|| Ex::Unsupported("integer overflow".into()))?;
        super::signals::name(signal).map_or_else(
            || format!("Command '{cmd_repr}' died with unknown signal {signal}."),
            |name| format!("Command '{cmd_repr}' died with <Signals.{name}: {signal}>."),
        )
    } else {
        format!("Command {} returned non-zero exit status {returncode}.", cmd.repr_string())
    };
    let mut obj = ExcObj::new(ExcKind::CalledProcessError, vec![Value::Int(returncode), cmd.clone()], true);
    obj.attrs = vec![("returncode", Value::Int(returncode)), ("cmd", cmd), ("stdout", stdout), ("stderr", stderr)];
    obj.message = Some(Text::from(message));
    Ok(Ex::Py(Rc::new(obj)))
}

fn interp_repr(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        other => other.repr_string(),
    }
}

#[derive(Default)]
struct Spec {
    stdin: Target,
    input: Option<Vec<u8>>,
    stdout: Target,
    stderr: Target,
    shell: bool,
    /// The directory, and the object naming it, which errors show.
    cwd: Option<(String, Value)>,
    timeout: Option<f64>,
    text: bool,
    env: Option<Vec<(String, String)>>,
    /// Whether the program is to lead a session of its own.
    session: bool,
}

fn parse_spec(interp: &mut Interp, args: Vec<Value>, kw: &mut Kw, default_out: Option<i64>) -> R<(Value, Spec)> {
    let mut args = args.into_iter();
    let cmd = args.next().or_else(|| take_kw(kw, "args"));
    if args.next().is_some() {
        return unsupported("positional Popen arguments");
    }
    let cmd = cmd.ok_or_else(|| Interp::exc_inexact(ExcKind::TypeError, "missing args"))?;
    let capture = take_kw(kw, "capture_output").is_some_and(|v| v.truthy());
    let stdout = take_kw(kw, "stdout");
    let stderr = take_kw(kw, "stderr");
    if capture && (stdout.is_some() || stderr.is_some()) {
        return Err(Interp::exc(
            ExcKind::ValueError,
            "stdout and stderr arguments may not be used with capture_output.",
        ));
    }
    let input = optional_kw(kw, "input");
    let stdin = take_kw(kw, "stdin");
    if input.is_some() && stdin.as_ref().is_some_and(|v| !matches!(v, Value::None)) {
        return Err(Interp::exc(ExcKind::ValueError, "stdin and input arguments may not both be used."));
    }
    let text =
        take_kw(kw, "text").is_some_and(|v| v.truthy()) | take_kw(kw, "universal_newlines").is_some_and(|v| v.truthy());
    let encoding = optional_kw(kw, "encoding");
    let errors = optional_kw(kw, "errors");
    if encoding.as_ref().is_some_and(|e| {
        !matches!(e, Value::Str(s) if matches!(s.to_ascii_lowercase().replace('_', "-").as_str(), "utf-8" | "utf8"))
    }) {
        return unsupported("subprocess encoding");
    }
    if errors.is_some() {
        return unsupported("subprocess errors handler");
    }
    let text = text || encoding.is_some();
    let shell = take_kw(kw, "shell").is_some_and(|v| v.truthy());
    let cwd = optional_kw(kw, "cwd").map(|v| fspath(&v).map(|path| (path, v))).transpose()?;
    let timeout = match optional_kw(kw, "timeout") {
        None => None,
        Some(Value::Int(i)) => Some(i.as_()),
        Some(Value::Float(f)) => Some(f),
        Some(_) => return unsupported("timeout type"),
    };
    let env = optional_kw(kw, "env").map(|v| parse_env(interp, &v)).transpose()?;
    for ignored in ["close_fds", "bufsize"] {
        take_kw(kw, ignored);
    }
    let input = match input {
        None => None,
        Some(Value::Str(s)) if text => Some(s.as_bytes().to_vec()),
        Some(input) if !text && let Some(bytes) = super::bytearray::bytes_of(&input) => Some(bytes.to_vec()),
        Some(_) => return unsupported("subprocess input type"),
    };
    Ok((
        cmd,
        Spec {
            stdin: if input.is_some() { Target::Pipe } else { target(stdin, false)? },
            input,
            stdout: if capture { Target::Pipe } else { target(stdout.or_else(|| default_out.map(Value::Int)), false)? },
            stderr: if capture { Target::Pipe } else { target(stderr, true)? },
            shell,
            cwd,
            timeout,
            text,
            env,
            session: false,
        },
    ))
}

fn optional_kw(kw: &mut Kw, name: &str) -> Option<Value> {
    take_kw(kw, name).filter(|v| !matches!(v, Value::None))
}

fn parse_env(interp: &mut Interp, value: &Value) -> R<Vec<(String, String)>> {
    interp
        .mapping_items(value)?
        .into_iter()
        .map(|(k, v)| env_pair(&k.0, &v).ok_or_else(|| Ex::Unsupported("non-str environment".into())))
        .collect()
}

fn argv_of(command: &Value, shell: bool) -> R<Vec<String>> {
    let borrowed;
    let items = match command {
        Value::List(items) => {
            borrowed = items.borrow();
            borrowed.as_slice()
        }
        Value::Tuple(items) => items,
        Value::Str(_) => std::slice::from_ref(command),
        Value::Obj(o) if matches!(&**o, Obj::Path(_)) => std::slice::from_ref(command),
        _ => return unsupported("subprocess args type"),
    };
    let mut argv = if shell { vec!["/bin/sh".into(), "-c".into()] } else { Vec::new() };
    argv.reserve(items.len());
    for item in items {
        argv.push(match item {
            Value::Str(s) => s.to_string(),
            Value::Obj(o) if matches!(&**o, Obj::Path(_)) => fspath(item)?,
            Value::Bytes(_) => return unsupported("bytes argv"),
            other => {
                return Err(Interp::exc(
                    ExcKind::TypeError,
                    format!("expected str, bytes or os.PathLike object, not {}", other.type_name()),
                ));
            }
        });
    }
    if argv.iter().any(|a| a.contains('\0')) {
        return Err(Interp::exc(ExcKind::ValueError, "embedded null byte"));
    }
    Ok(argv)
}

fn stdio(t: Target) -> R<Stdio> {
    Ok(match t {
        Target::Inherit => Stdio::inherit(),
        Target::Pipe => Stdio::piped(),
        Target::Null => Stdio::null(),
        Target::Merge => return unsupported("subprocess stream merge"),
        Target::File(f) => Stdio::from(f),
    })
}

fn redirect_output(command: &mut Command, out: Target, err: Target) -> R<Option<PipeReader>> {
    if !matches!(err, Target::Merge) {
        command.stdout(stdio(out)?).stderr(stdio(err)?);
        return Ok(None);
    }
    let stderr = match &out {
        Target::Pipe => {
            let (reader, writer) = std::io::pipe().map_err(|e| Interp::os_error(&e, "pipe"))?;
            let clone = writer.try_clone().map_err(|e| Interp::os_error(&e, "pipe"))?;
            command.stdout(writer).stderr(clone);
            return Ok(Some(reader));
        }
        Target::Inherit => {
            Stdio::from(std::io::stdout().as_fd().try_clone_to_owned().map_err(|e| Interp::os_error(&e, "<stdout>"))?)
        }
        Target::File(f) => Stdio::from(f.try_clone().map_err(|e| Interp::os_error(&e, "<file>"))?),
        Target::Null => Stdio::null(),
        Target::Merge => return unsupported("subprocess stream merge"),
    };
    command.stdout(stdio(out)?).stderr(stderr);
    Ok(None)
}

/// The exit status, or `None` when the program still runs at the end of the time for it.
fn wait(child: &mut Child, timeout: Option<Duration>) -> std::io::Result<Option<ExitStatus>> {
    let Some(limit) = timeout else { return child.wait().map(Some) };
    let start = Instant::now();
    let mut pause = Duration::from_micros(50);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if start.elapsed() >= limit {
            return Ok(None);
        }
        std::thread::sleep(pause);
        pause = pause.saturating_mul(2).min(Duration::from_millis(5));
    }
}

fn read_output(mut pipe: impl Read) -> Vec<u8> {
    let mut data = Vec::new();
    let _ = pipe.read_to_end(&mut data);
    data
}

fn capture<R: Read + Send + 'static>(pipe: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || read_output(pipe))
}

/// Starts the program. The second result has both of its outputs if it writes them to one pipe.
fn spawn(interp: &mut Interp, args: &Value, spec: Spec) -> R<(Child, Option<PipeReader>)> {
    let command_line = argv_of(args, spec.shell)?;
    let (program, arguments) = command_line.split_first().ok_or_else(|| Ex::Unsupported("empty argv".into()))?;
    let mut command = Command::new(program);
    command.args(arguments).env_clear().envs(spec.env.unwrap_or_else(|| environ_pairs(interp)));
    if let Some((cwd, named)) = spec.cwd {
        let directory = std::fs::metadata(&cwd).and_then(|found| {
            if found.is_dir() { Ok(()) } else { Err(std::io::Error::from_raw_os_error(libc::ENOTDIR)) }
        });
        directory.map_err(|e| Interp::os_error_value(&e, named, None))?;
        command.current_dir(cwd);
    }
    if spec.session {
        // SAFETY: setsid(2) may run between fork and exec: it neither allocates nor takes a lock.
        unsafe {
            command.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
    }
    interp.commit()?;
    command.stdin(stdio(spec.stdin)?);
    let merged = redirect_output(&mut command, spec.stdout, spec.stderr)?;
    let child = command.spawn().map_err(|e| {
        let first = match args {
            Value::List(items) if !spec.shell => items.borrow().first().cloned(),
            Value::Tuple(items) if !spec.shell => items.first().cloned(),
            Value::Obj(_) => Some(args.clone()),
            _ => None,
        };
        Interp::os_error_value(&e, first.unwrap_or_else(|| Value::str(program)), None)
    })?;
    Ok((child, merged))
}

fn execute(interp: &mut Interp, args: Value, mut spec: Spec) -> R<Completed> {
    let (input, timeout, text) = (spec.input.take(), spec.timeout, spec.text);
    let deadline = timeout.map(|n| Duration::try_from_secs_f64(n.max(0.0))).transpose();
    let deadline = deadline.map_err(|_| Ex::Unsupported("subprocess timeout out of range".into()))?;
    let (mut child, merged) = spawn(interp, &args, spec)?;
    let writer = child.stdin.take().zip(input).map(|(mut stdin, data)| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        })
    });
    let stderr = child.stderr.take().map(capture);
    let (stdout, out_thread) = if deadline.is_none() {
        (merged.map(read_output).or_else(|| child.stdout.take().map(read_output)), None)
    } else {
        (None, merged.map(capture).or_else(|| child.stdout.take().map(capture)))
    };
    let status = wait(&mut child, deadline).map_err(|e| Interp::os_error_bare(&e))?;
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let [thread_stdout, stderr] = [out_thread, stderr].map(|thread| thread.map(|t| t.join().unwrap_or_default()));
    let stdout = stdout.or(thread_stdout);
    let status = status.ok_or_else(|| timeout_error(&args, timeout.unwrap_or(0.0)))?;
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let (stdout, stderr) = (output_value(stdout, text)?, output_value(stderr, text)?);
    Ok(Completed { args, returncode: returncode(status), stdout, stderr })
}

/// The status as Python has it, where a signal is a negative number.
fn returncode(status: ExitStatus) -> i64 {
    status.code().map_or_else(|| i64::from(status.signal().unwrap_or(0)).saturating_neg(), i64::from)
}

fn output_value(data: Option<Vec<u8>>, text: bool) -> R<Value> {
    match data {
        Some(data) if text => decode_text(data, None, true).map(Value::string),
        Some(data) => Ok(Value::Bytes(Shared::from(data))),
        None => Ok(Value::None),
    }
}

fn timeout_error(args: &Value, seconds: f64) -> Ex {
    let secs = if seconds.fract().classify() == std::num::FpCategory::Zero && seconds.abs() < 1e15 {
        let whole: i64 = seconds.as_();
        whole.to_string()
    } else {
        let mut repr = String::new();
        float_repr(seconds, &mut repr);
        repr
    };
    let message = format!("Command '{}' timed out after {secs} seconds", interp_repr(args));
    let mut obj = ExcObj::new(ExcKind::TimeoutExpired, vec![args.clone(), Value::Float(seconds)], true);
    obj.attrs = vec![
        ("cmd", args.clone()),
        ("timeout", Value::Float(seconds)),
        ("stdout", Value::None),
        ("stderr", Value::None),
    ];
    obj.message = Some(Text::from(message));
    Ex::Py(Rc::new(obj))
}

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if name == "Popen" {
        return super::library::raised_in(popen::start(interp, args, kw), super::library::spawn(name));
    }
    let getoutput = matches!(name, "getoutput" | "getstatusoutput");
    let (cmd, spec, check) = if getoutput {
        no_kw(&kw, name)?;
        let Some(cmd @ Value::Str(_)) = args.into_iter().next() else { return unsupported("getoutput argument") };
        (cmd, Spec { stdout: Target::Pipe, stderr: Target::Merge, shell: true, text: true, ..Spec::default() }, false)
    } else if matches!(name, "run" | "check_output" | "call" | "check_call") {
        let check =
            take_kw(&mut kw, "check").is_some_and(|v| v.truthy()) || matches!(name, "check_output" | "check_call");
        if name != "run" && take_kw(&mut kw, "capture_output").is_some() {
            return unsupported("capture_output outside run");
        }
        let (cmd, spec) = parse_spec(interp, args, &mut kw, (name == "check_output").then_some(PIPE))?;
        no_kw(&kw, name)?;
        if name == "check_output" && matches!(spec.stdout, Target::Inherit) {
            return unsupported("check_output stdout override");
        }
        (cmd, spec, check)
    } else {
        return unsupported(format!("subprocess.{name}"));
    };
    let completed = super::library::raised_in(execute(interp, cmd, spec), super::library::spawn(name))?;
    if check && completed.returncode != 0 {
        let Completed { returncode, args, stdout, stderr } = completed;
        let error = called_process_error(interp, returncode, args, stdout, stderr)?;
        return Err(super::library::inside(error, super::library::failed(name)));
    }
    Ok(match name {
        "run" => Value::Obj(Rc::new(Obj::Completed(completed))),
        "check_output" => completed.stdout,
        _ if getoutput => {
            let text = match &completed.stdout {
                Value::Str(s) => &**s,
                _ => "",
            };
            let text = Value::str(text.strip_suffix('\n').unwrap_or(text));
            if name == "getoutput" { text } else { Value::tuple(vec![Value::Int(completed.returncode), text]) }
        }
        _ => Value::Int(completed.returncode),
    })
}

pub fn completed_attr(c: &Completed, name: &str) -> Option<Value> {
    Some(match name {
        "args" => c.args.clone(),
        "returncode" => Value::Int(c.returncode),
        "stdout" => c.stdout.clone(),
        "stderr" => c.stderr.clone(),
        _ => return None,
    })
}

pub fn completed_method(interp: &Interp, c: &Completed, name: &str) -> R<Value> {
    if name != "check_returncode" {
        return unsupported(format!("CompletedProcess.{name}"));
    }
    if c.returncode == 0 {
        return Ok(Value::None);
    }
    Err(called_process_error(interp, c.returncode, c.args.clone(), c.stdout.clone(), c.stderr.clone())?)
}
