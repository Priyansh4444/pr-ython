//! Helpers shared by the integration tests.

use std::env;
use std::ffi::OsString;
use std::fs;

/// PATH without directories whose `python3` or `python` is a pr-ython launcher, such as the
/// shims install.sh adds, so that `python3` in a test is always the reference `CPython`.
pub fn reference_path() -> OsString {
    let path = env::var_os("PATH").unwrap_or_default();
    let kept: Vec<_> = env::split_paths(&path)
        .filter(|dir| {
            !["python3", "python"].iter().any(|name| {
                fs::canonicalize(dir.join(name))
                    .is_ok_and(|target| target.file_name().is_some_and(|file| file == "pr-ython"))
            })
        })
        .collect();
    env::join_paths(kept).unwrap()
}
