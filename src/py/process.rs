//! subprocess.run / `check_output` / call / `check_call` / getoutput.

use super::builtins::{Kw, decode_bytes, no_kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::{Completed, Obj};
use super::value::{ExcKind, ExcObj, Value, float_repr};
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const PIPE: i64 = -1;
pub const STDOUT: i64 = -2;
pub const DEVNULL: i64 = -3;

pub fn environ_pairs(interp: &Interp) -> Vec<(String, String)> {
    match &interp.environ {
        Value::Dict(d) => d
            .borrow()
            .map
            .iter()
            .filter_map(|(k, v)| match (&k.0, v) {
                (Value::Str(k), Value::Str(v)) => Some((k.to_string(), v.to_string())),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

enum Target {
    Inherit,
    Pipe,
    Null,
    Merge,
    File(std::fs::File),
}

fn target(interp: &Interp, v: Option<Value>, allow_merge: bool) -> R<Target> {
    Ok(match v {
        None | Some(Value::None) => Target::Inherit,
        Some(Value::Int(PIPE)) => Target::Pipe,
        Some(Value::Int(DEVNULL)) => Target::Null,
        Some(Value::Int(STDOUT)) if allow_merge => Target::Merge,
        Some(Value::Obj(o)) => match &*o {
            Obj::File(f) => {
                let mut f = f.borrow_mut();
                let path = f.path.clone();
                match f.writer.as_mut() {
                    Some(w) => {
                        w.flush().map_err(|e| interp.os_error(&e, &path))?;
                        Target::File(w.get_ref().try_clone().map_err(|e| interp.os_error(&e, &path))?)
                    }
                    None => return unsupported("read-mode file as subprocess output"),
                }
            }
            Obj::Stream(1 | 2) => Target::Inherit,
            _ => return unsupported("subprocess stream target"),
        },
        Some(_) => return unsupported("subprocess stream target"),
    })
}

fn signal_name(sig: i32) -> Option<&'static str> {
    Some(match sig {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        10 => "SIGUSR1",
        11 => "SIGSEGV",
        12 => "SIGUSR2",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        _ => return None,
    })
}

pub fn called_process_error(_interp: &Interp, returncode: i64, cmd: Value, stdout: Value, stderr: Value) -> R<Ex> {
    let cmd_repr = interp_repr(&cmd);
    let message = if returncode < 0 {
        match signal_name((-returncode) as i32) {
            Some(name) => format!("Command '{cmd_repr}' died with <Signals.{name}: {}>.", -returncode),
            None => format!("Command '{cmd_repr}' died with unknown signal {}.", -returncode),
        }
    } else {
        format!("Command '{cmd_repr}' returned non-zero exit status {returncode}.")
    };
    let mut obj = ExcObj::new(ExcKind::CalledProcessError, vec![Value::Int(returncode), cmd.clone()], true);
    obj.attrs = vec![("returncode", Value::Int(returncode)), ("cmd", cmd), ("stdout", stdout), ("stderr", stderr)];
    obj.message = Some(Rc::from(message));
    Ok(Ex::Py(Rc::new(obj)))
}

fn interp_repr(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        other => other.repr_string(),
    }
}

struct Spec {
    args: Value,
    stdin: Target,
    input: Option<Vec<u8>>,
    stdout: Target,
    stderr: Target,
    shell: bool,
    cwd: Option<String>,
    timeout: Option<f64>,
    text: bool,
    env: Option<Vec<(String, String)>>,
}

fn parse_spec(interp: &mut Interp, args: Vec<Value>, kw: &mut Kw, default_out: Option<i64>) -> R<Spec> {
    let mut args = args.into_iter();
    let cmd = args.next().or_else(|| take_kw(kw, "args"));
    if args.next().is_some() {
        return unsupported("positional Popen arguments");
    }
    let Some(cmd) = cmd else {
        return Err(interp.exc_inexact(ExcKind::TypeError, "missing args"));
    };
    let capture = take_kw(kw, "capture_output").is_some_and(|v| v.truthy());
    let mut stdout = take_kw(kw, "stdout");
    let mut stderr = take_kw(kw, "stderr");
    if capture {
        if stdout.is_some() || stderr.is_some() {
            return Err(
                interp.exc(ExcKind::ValueError, "stdout and stderr arguments may not be used with capture_output.")
            );
        }
        stdout = Some(Value::Int(PIPE));
        stderr = Some(Value::Int(PIPE));
    }
    if stdout.is_none()
        && let Some(d) = default_out
    {
        stdout = Some(Value::Int(d));
    }
    let input = take_kw(kw, "input").filter(|v| !matches!(v, Value::None));
    let stdin = take_kw(kw, "stdin");
    if input.is_some() && stdin.as_ref().is_some_and(|v| !matches!(v, Value::None)) {
        return Err(interp.exc(ExcKind::ValueError, "stdin and input arguments may not both be used."));
    }
    let text =
        take_kw(kw, "text").is_some_and(|v| v.truthy()) | take_kw(kw, "universal_newlines").is_some_and(|v| v.truthy());
    let encoding = take_kw(kw, "encoding").filter(|v| !matches!(v, Value::None));
    let errors = take_kw(kw, "errors").filter(|v| !matches!(v, Value::None));
    if let Some(e) = &encoding {
        match e {
            Value::Str(s) if matches!(s.to_ascii_lowercase().replace('_', "-").as_str(), "utf-8" | "utf8") => {}
            _ => return unsupported("subprocess encoding"),
        }
    }
    if errors.is_some() {
        return unsupported("subprocess errors handler");
    }
    let text = text || encoding.is_some();
    let shell = take_kw(kw, "shell").is_some_and(|v| v.truthy());
    let cwd = match take_kw(kw, "cwd") {
        None | Some(Value::None) => None,
        Some(v) => Some(super::fs::fspath(interp, &v)?),
    };
    let timeout = match take_kw(kw, "timeout") {
        None | Some(Value::None) => None,
        Some(Value::Int(i)) => Some(i as f64),
        Some(Value::Float(f)) => Some(f),
        Some(_) => return unsupported("timeout type"),
    };
    let env = match take_kw(kw, "env") {
        None | Some(Value::None) => None,
        Some(v) => {
            let mut pairs = Vec::new();
            for (k, val) in interp.mapping_items(&v)? {
                match (&k.0, &val) {
                    (Value::Str(k), Value::Str(val)) => pairs.push((k.to_string(), val.to_string())),
                    _ => return unsupported("non-str environment"),
                }
            }
            Some(pairs)
        }
    };
    for ignored in ["close_fds", "bufsize"] {
        take_kw(kw, ignored);
    }
    let input = match input {
        None => None,
        Some(Value::Str(s)) if text => Some(s.as_bytes().to_vec()),
        Some(Value::Bytes(b)) if !text => Some(b.to_vec()),
        Some(_) => return unsupported("subprocess input type"),
    };
    Ok(Spec {
        args: cmd,
        stdin: if input.is_some() { Target::Pipe } else { target(interp, stdin, false)? },
        input,
        stdout: target(interp, stdout, false)?,
        stderr: target(interp, stderr, true)?,
        shell,
        cwd,
        timeout,
        text,
        env,
    })
}

fn argv_of(interp: &Interp, spec: &Spec) -> R<Vec<String>> {
    let mut argv = match &spec.args {
        Value::Str(s) => vec![s.to_string()],
        Value::List(_) | Value::Tuple(_) => {
            let items: Vec<Value> = match &spec.args {
                Value::List(l) => l.borrow().clone(),
                Value::Tuple(t) => t.to_vec(),
                _ => unreachable!(),
            };
            let mut out = Vec::new();
            for item in &items {
                match item {
                    Value::Str(s) => out.push(s.to_string()),
                    Value::Obj(o) if matches!(&**o, Obj::Path(_)) => out.push(super::fs::fspath(interp, item)?),
                    Value::Bytes(_) => return unsupported("bytes argv"),
                    other => {
                        return Err(interp.exc(
                            ExcKind::TypeError,
                            format!("expected str, bytes or os.PathLike object, not {}", other.type_name()),
                        ));
                    }
                }
            }
            out
        }
        Value::Obj(o) if matches!(&**o, Obj::Path(_)) => vec![super::fs::fspath(interp, &spec.args)?],
        _ => return unsupported("subprocess args type"),
    };
    if spec.shell {
        let mut shell = vec!["/bin/sh".to_string(), "-c".to_string()];
        shell.append(&mut argv);
        argv = shell;
    }
    if argv.is_empty() {
        return unsupported("empty argv");
    }
    if argv.iter().any(|a| a.contains('\0')) {
        return Err(interp.exc(ExcKind::ValueError, "embedded null byte"));
    }
    Ok(argv)
}

struct Outcome {
    returncode: i64,
    stdout: Option<Vec<u8>>,
    stderr: Option<Vec<u8>>,
}

fn stdio(t: &Target, interp: &Interp) -> R<Stdio> {
    Ok(match t {
        Target::Inherit => Stdio::inherit(),
        Target::Pipe => Stdio::piped(),
        Target::Null => Stdio::null(),
        Target::Merge => unreachable!(),
        Target::File(f) => Stdio::from(f.try_clone().map_err(|e| interp.os_error(&e, "<file>"))?),
    })
}

fn execute(interp: &mut Interp, spec: &Spec) -> R<Option<Outcome>> {
    let argv = argv_of(interp, spec)?;
    if let Some(cwd) = &spec.cwd
        && let Err(e) = std::fs::metadata(cwd)
            .and_then(|m| if m.is_dir() { Ok(()) } else { Err(std::io::Error::from_raw_os_error(libc::ENOTDIR)) })
    {
        return Err(interp.os_error(&e, cwd));
    }
    interp.commit()?;
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    command.env_clear();
    match &spec.env {
        Some(pairs) => command.envs(pairs.iter().map(|(k, v)| (k, v))),
        None => command.envs(environ_pairs(interp)),
    };
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    command.stdin(stdio(&spec.stdin, interp)?);
    let mut merged_reader = None;
    match (&spec.stdout, &spec.stderr) {
        (Target::Pipe, Target::Merge) => {
            let (reader, writer) = std::io::pipe().map_err(|e| interp.os_error(&e, "pipe"))?;
            let clone = writer.try_clone().map_err(|e| interp.os_error(&e, "pipe"))?;
            command.stdout(Stdio::from(writer));
            command.stderr(Stdio::from(clone));
            merged_reader = Some(reader);
        }
        (out, Target::Merge) => {
            command.stdout(stdio(out, interp)?);
            let err = match out {
                Target::Inherit => Stdio::from(
                    std::io::stdout().as_fd().try_clone_to_owned().map_err(|e| interp.os_error(&e, "<stdout>"))?,
                ),
                other => stdio(other, interp)?,
            };
            command.stderr(err);
        }
        (out, err) => {
            command.stdout(stdio(out, interp)?);
            command.stderr(stdio(err, interp)?);
        }
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            drop(command);
            return Err(interp.os_error(&e, &argv[0]));
        }
    };
    drop(command);
    let writer = match (child.stdin.take(), spec.input.clone()) {
        (Some(mut stdin), Some(data)) => Some(std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        })),
        (Some(stdin), None) => {
            drop(stdin);
            None
        }
        _ => None,
    };
    let read_all = |r: Option<Box<dyn Read + Send>>| {
        r.map(|mut r| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = r.read_to_end(&mut buf);
                buf
            })
        })
    };
    let out_thread = match merged_reader {
        Some(r) => read_all(Some(Box::new(r))),
        None => read_all(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>)),
    };
    let err_thread = read_all(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let status = match spec.timeout {
        None => child.wait().map_err(|e| interp.os_error(&e, &argv[0]))?,
        Some(limit) => {
            let deadline = Instant::now() + Duration::from_secs_f64(limit.max(0.0));
            let mut pause = Duration::from_micros(50);
            loop {
                if let Some(status) = child.try_wait().map_err(|e| interp.os_error(&e, &argv[0]))? {
                    break status;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(t) = out_thread {
                        let _ = t.join();
                    }
                    if let Some(t) = err_thread {
                        let _ = t.join();
                    }
                    return Ok(None);
                }
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(5));
            }
        }
    };
    if let Some(w) = writer {
        let _ = w.join();
    }
    let stdout = out_thread.map(|t| t.join().unwrap_or_default());
    let stderr = err_thread.map(|t| t.join().unwrap_or_default());
    let returncode = match status.code() {
        Some(c) => i64::from(c),
        None => -i64::from(status.signal().unwrap_or(0)),
    };
    Ok(Some(Outcome { returncode, stdout, stderr }))
}

fn output_value(interp: &Interp, data: Option<Vec<u8>>, text: bool) -> R<Value> {
    let Some(data) = data else { return Ok(Value::None) };
    if !text {
        return Ok(Value::Bytes(Rc::from(data)));
    }
    let decoded = decode_bytes(interp, &data, None, None)?;
    Ok(match decoded {
        Value::Str(s) if s.contains('\r') => Value::string(s.replace("\r\n", "\n").replace('\r', "\n")),
        other => other,
    })
}

fn timeout_error(spec: &Spec) -> Ex {
    let seconds = spec.timeout.unwrap_or(0.0);
    let mut secs = String::new();
    match spec.timeout {
        Some(t) if t.fract() == 0.0 && t.abs() < 1e15 => secs = format!("{}", t as i64),
        _ => float_repr(seconds, &mut secs),
    }
    let message = format!("Command '{}' timed out after {secs} seconds", interp_repr(&spec.args));
    let mut obj = ExcObj::new(ExcKind::TimeoutExpired, vec![spec.args.clone(), Value::Float(seconds)], true);
    obj.attrs = vec![
        ("cmd", spec.args.clone()),
        ("timeout", Value::Float(seconds)),
        ("stdout", Value::None),
        ("stderr", Value::None),
    ];
    obj.message = Some(Rc::from(message));
    Ex::Py(Rc::new(obj))
}

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "run" | "check_output" | "call" | "check_call" => {
            let check_kw = take_kw(&mut kw, "check").is_some_and(|v| v.truthy());
            if name != "run" && take_kw(&mut kw, "capture_output").is_some() {
                return unsupported("capture_output outside run");
            }
            let default = if name == "check_output" { Some(PIPE) } else { None };
            let spec = parse_spec(interp, args, &mut kw, default)?;
            no_kw(&kw, name)?;
            if name == "check_output" && matches!(spec.stdout, Target::Inherit) {
                return unsupported("check_output stdout override");
            }
            let Some(outcome) = execute(interp, &spec)? else {
                return Err(timeout_error(&spec));
            };
            let stdout = output_value(interp, outcome.stdout, spec.text)?;
            let stderr = output_value(interp, outcome.stderr, spec.text)?;
            let check = check_kw || matches!(name, "check_output" | "check_call");
            if check && outcome.returncode != 0 {
                return Err(called_process_error(interp, outcome.returncode, spec.args.clone(), stdout, stderr)?);
            }
            Ok(match name {
                "run" => Value::Obj(Rc::new(Obj::Completed(Completed {
                    args: spec.args.clone(),
                    returncode: outcome.returncode,
                    stdout,
                    stderr,
                }))),
                "check_output" => stdout,
                _ => Value::Int(outcome.returncode),
            })
        }
        "getoutput" | "getstatusoutput" => {
            no_kw(&kw, name)?;
            let Some(Value::Str(cmd)) = args.into_iter().next() else {
                return unsupported("getoutput argument");
            };
            let spec = Spec {
                args: Value::Str(cmd),
                stdin: Target::Inherit,
                input: None,
                stdout: Target::Pipe,
                stderr: Target::Merge,
                shell: true,
                cwd: None,
                timeout: None,
                text: true,
                env: None,
            };
            let outcome = execute(interp, &spec)?.expect("no timeout");
            let mut data = match output_value(interp, outcome.stdout, true)? {
                Value::Str(s) => s.to_string(),
                _ => String::new(),
            };
            if data.ends_with('\n') {
                data.pop();
            }
            Ok(if name == "getoutput" {
                Value::string(data)
            } else {
                Value::tuple(vec![Value::Int(outcome.returncode), Value::string(data)])
            })
        }
        _ => unsupported(format!("subprocess.{name}")),
    }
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

pub fn completed_method(interp: &mut Interp, c: &Completed, name: &str) -> R<Value> {
    match name {
        "check_returncode" => {
            if c.returncode != 0 {
                return Err(called_process_error(
                    interp,
                    c.returncode,
                    c.args.clone(),
                    c.stdout.clone(),
                    c.stderr.clone(),
                )?);
            }
            Ok(Value::None)
        }
        _ => unsupported(format!("CompletedProcess.{name}")),
    }
}
