//! The numbers of the module `signal`. Handlers for signals are left to `CPython`.

use super::interp::{R, unsupported};
use super::value::Value;
use std::cell::OnceCell;

/// The names of the signals from 1 on.
#[rustfmt::skip]
#[cfg(not(target_os = "macos"))]
const NAMES: &[&str] = &[
    "SIGHUP", "SIGINT", "SIGQUIT", "SIGILL", "SIGTRAP", "SIGABRT", "SIGBUS", "SIGFPE", "SIGKILL", "SIGUSR1",
    "SIGSEGV", "SIGUSR2", "SIGPIPE", "SIGALRM", "SIGTERM", "SIGSTKFLT", "SIGCHLD", "SIGCONT", "SIGSTOP", "SIGTSTP",
    "SIGTTIN", "SIGTTOU", "SIGURG", "SIGXCPU", "SIGXFSZ", "SIGVTALRM", "SIGPROF", "SIGWINCH", "SIGIO", "SIGPWR",
    "SIGSYS",
];
#[rustfmt::skip]
#[cfg(target_os = "macos")]
const NAMES: &[&str] = &[
    "SIGHUP", "SIGINT", "SIGQUIT", "SIGILL", "SIGTRAP", "SIGABRT", "SIGEMT", "SIGFPE", "SIGKILL", "SIGBUS",
    "SIGSEGV", "SIGSYS", "SIGPIPE", "SIGALRM", "SIGTERM", "SIGURG", "SIGSTOP", "SIGTSTP", "SIGCONT", "SIGCHLD",
    "SIGTTIN", "SIGTTOU", "SIGIO", "SIGXCPU", "SIGXFSZ", "SIGVTALRM", "SIGPROF", "SIGWINCH", "SIGINFO", "SIGUSR1",
    "SIGUSR2",
];

pub fn name(signal: i64) -> Option<&'static str> {
    NAMES.get(usize::try_from(signal).ok()?.checked_sub(1)?).copied()
}

/// `signal.NAME`.
pub fn member(name: &str) -> R<Value> {
    thread_local!(static CLASS: OnceCell<Value> = const { OnceCell::new() });
    let class = CLASS.with(|class| class.get_or_init(|| super::enums::numbers("Signals", "signal", NAMES)).clone());
    let member = if let Value::Class(class) = class { class.lookup(name) } else { None };
    member.map_or_else(|| unsupported(format!("signal.{name}")), Ok)
}
