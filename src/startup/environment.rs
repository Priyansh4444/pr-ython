//! Conservative subset of the launcher's environment and reference-path checks.
use crate::scalar::same;
use crate::{File, stat};

pub fn eligible<'a>(launcher: &[u8], env: impl Iterator<Item = &'a [u8]>, buf: &mut [u8]) -> bool {
    let mut path = None;
    for entry in env {
        if (entry.starts_with(b"PYTHON")
            && !entry.starts_with(b"PYTHONDONTWRITEBYTECODE=")
            && !entry.starts_with(b"PYTHONUNBUFFERED="))
            || entry.starts_with(b"FASTPYTHON")
            || entry.starts_with(b"PR_YTHON")
            || entry.starts_with(b"VIRTUAL_ENV=")
            || entry.starts_with(b"CONDA_PREFIX=")
            // A static executable uses no dynamic library lookup for scalar commands.
            // Keep the environment intact for the normal entry and CPython fallback.
            || entry.strip_prefix(b"LD_").is_some_and(|name| !name.starts_with(b"LIBRARY_PATH="))
            || entry.starts_with(b"GLIBC_TUNABLES=")
        {
            return false;
        }
        if let Some(value) = entry.strip_prefix(b"PATH=")
            && path.replace(value).is_some()
        {
            return false;
        }
    }
    path.is_some_and(|path| system_python(launcher, path, buf).is_ok())
}

// Each suffix includes both the leading slash and the terminating NUL.
fn lookup(buf: &mut [u8], dir: &[u8], suffix: &[u8]) -> Result<Option<File>, ()> {
    let size = dir.len().checked_add(suffix.len()).ok_or(())?;
    let path = buf.get_mut(..size).ok_or(())?;
    for (out, &byte) in path.iter_mut().zip(dir.iter().chain(suffix)) {
        *out = byte;
    }
    stat(path)
}

fn system_python(launcher: &[u8], path: &[u8], buf: &mut [u8]) -> Result<(), ()> {
    let (first, name): (_, &[u8]) = if let Some(first) = launcher.strip_suffix(b"/python3") {
        (first, b"/python3\0")
    } else {
        (launcher.strip_suffix(b"/python").ok_or(())?, b"/python\0")
    };
    let own = stat(b"/proc/self/exe\0")?.ok_or(())?;
    let mut seen: [&[u8]; 16] = [&[]; 16];
    let mut count = 0;
    for raw in path.split(|&byte| byte == b':') {
        if !raw.starts_with(b"/") {
            return Err(());
        }
        // Match reference_path's byte spelling and bounded scan. The first
        // directory must name this invocation, including for copied shims.
        let dir = raw.strip_suffix(b"/").unwrap_or(raw);
        let (previous, rest) = seen.split_at_mut_checked(count).ok_or(())?;
        if previous.iter().any(|other| same(other, dir)) {
            continue;
        }
        *rest.first_mut().ok_or(())? = dir;
        count = count.saturating_add(1);
        if count == 1 {
            if !same(first, dir) {
                return Err(());
            }
            continue;
        }
        let Some(file) = lookup(buf, dir, name)? else { continue };
        if file.mode & 0o170_000 != 0o100_000 || file.mode & 0o111 == 0 || (file.dev, file.ino) == (own.dev, own.ino) {
            continue;
        }
        if lookup(buf, dir, b"/pyvenv.cfg\0")?.is_some() || lookup(buf, dir, b"/../pyvenv.cfg\0")?.is_some() {
            return Err(());
        }
        return Ok(());
    }
    Err(())
}
