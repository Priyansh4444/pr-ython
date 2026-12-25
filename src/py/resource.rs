//! The module `resource`: what a program and those that it started have used.

use super::builtins::{Kw, no_kw};
use super::interp::{Interp, R, unsupported};
use super::modules::exact_args;
use super::named::{system_class, system_value};
use super::value::Value;
use num_traits::AsPrimitive;

/// The items of `struct_rusage`.
pub const FIELDS: [&str; 16] = [
    "ru_utime",
    "ru_stime",
    "ru_maxrss",
    "ru_ixrss",
    "ru_idrss",
    "ru_isrss",
    "ru_minflt",
    "ru_majflt",
    "ru_nswap",
    "ru_inblock",
    "ru_oublock",
    "ru_msgsnd",
    "ru_msgrcv",
    "ru_nsignals",
    "ru_nvcsw",
    "ru_nivcsw",
];

pub fn function(name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match name {
        "getrusage" => {
            let [Value::Int(who)] = exact_args(args, name)? else { return unsupported("getrusage() of this") };
            let (true, Ok(who)) = (matches!(*who, 0 | -1), i32::try_from(*who)) else {
                return unsupported("getrusage() of this");
            };
            usage(who)
        }
        "getpagesize" => {
            let [] = exact_args(args, name)?;
            // SAFETY: this only reads a constant of the system.
            Ok(Value::Int(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }))
        }
        _ => unsupported(format!("resource.{name}")),
    }
}

/// `resource.struct_rusage` of what the system reported.
pub fn shown(used: &libc::rusage) -> Value {
    let seconds = |time: libc::timeval| {
        let parts: (f64, f64) = (time.tv_sec.as_(), time.tv_usec.as_());
        let fraction = parts.1 * 0.000_001;
        Value::Float(parts.0 + fraction)
    };
    let counts = [
        used.ru_maxrss,
        used.ru_ixrss,
        used.ru_idrss,
        used.ru_isrss,
        used.ru_minflt,
        used.ru_majflt,
        used.ru_nswap,
        used.ru_inblock,
        used.ru_oublock,
        used.ru_msgsnd,
        used.ru_msgrcv,
        used.ru_nsignals,
        used.ru_nvcsw,
        used.ru_nivcsw,
    ];
    let class = system_class("resource.struct_rusage", &FIELDS, FIELDS.len());
    let mut items = [used.ru_utime, used.ru_stime].map(seconds).into_iter().chain(counts.map(Value::Int));
    let items: [Value; 16] = std::array::from_fn(|_| items.next().unwrap_or(Value::None));
    system_value(&class, items, Vec::new())
}

fn usage(who: i32) -> R<Value> {
    let mut used = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: a record of zeros is valid, and the call only writes to it.
    let used = unsafe {
        if libc::getrusage(who, used.as_mut_ptr()) != 0 {
            return Err(Interp::os_error_bare(&std::io::Error::last_os_error()));
        }
        used.assume_init()
    };
    Ok(shown(&used))
}
