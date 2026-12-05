//! Gives `CPython` the stdin that pr-ython already read as the program.
//!
//! `python3 - <<EOF` and `cmd | python3` read the whole program from stdin. pr-ython reads it to
//! run natively; when it hands off instead, `CPython` must see the same input in the same kind of
//! file, so a script inspecting fd 0 cannot tell the difference: a regular file is rewound, a
//! pipe is replaced by a new pipe that yields the same bytes, and anything else is never read.

use std::io::{self, Read};

use crate::SOURCE_LIMIT;

/// Bytes a pipe always holds without a reader: 16 KiB on macOS, 64 KiB on Linux.
const PIPE_HOLDS: usize = 16 << 10;

pub struct Consumed {
    pub bytes: Vec<u8>,
    /// Where a regular-file stdin started, to rewind to; `None` for a pipe.
    start: Option<libc::off_t>,
    /// Whether `bytes` is all of stdin.
    complete: bool,
    pub error: Option<io::Error>,
}

impl Consumed {
    /// Reads stdin up to one byte past the source limit, keeping bytes read before an error.
    /// Returns `None`, without reading, unless stdin is a pipe or a regular file.
    pub fn read() -> Option<Self> {
        // SAFETY: `libc::stat` is plain data that `fstat` fills in.
        let mut info: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fd 0 and a valid buffer.
        if unsafe { libc::fstat(0, &raw mut info) } != 0 {
            return None;
        }
        let rewind_to = match info.st_mode & libc::S_IFMT {
            libc::S_IFIFO => None,
            libc::S_IFREG => {
                // SAFETY: querying the offset of fd 0 has no other effect.
                let offset = unsafe { libc::lseek(0, 0, libc::SEEK_CUR) };
                if offset < 0 {
                    return None;
                }
                Some(offset)
            }
            _ => return None,
        };
        let mut bytes = Vec::new();
        let result = io::stdin().lock().take(SOURCE_LIMIT.saturating_add(1)).read_to_end(&mut bytes);
        let within = u64::try_from(bytes.len()).is_ok_and(|len| len <= SOURCE_LIMIT);
        let complete = result.is_ok() && within;
        let error = match result {
            Err(error) => Some(error),
            Ok(_) if !within => Some(io::Error::new(io::ErrorKind::InvalidData, "program exceeds the source limit")),
            Ok(_) => None,
        };
        Some(Self { bytes, start: rewind_to, complete, error })
    }

    /// Puts stdin back: rewinds a regular file, or makes fd 0 a pipe that yields the consumed
    /// bytes and then whatever the original pipe still holds.
    pub fn replay(&self) -> io::Result<()> {
        if let Some(start) = self.start {
            // SAFETY: rewinding fd 0 to where it was before pr-ython read it.
            let rewound = unsafe { libc::lseek(0, start, libc::SEEK_SET) };
            return if rewound < 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
        }
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for the two descriptors `pipe` writes.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let [read_end, write_end] = fds;
        let fed = if self.complete && self.bytes.len() <= PIPE_HOLDS {
            // Fits in the pipe: no writer process at all.
            write_all(write_end, &self.bytes)
        } else {
            self.spawn_writer(read_end, write_end)
        };
        // SAFETY: both descriptors were just created and are owned here.
        let moved = unsafe {
            libc::close(write_end);
            let moved = libc::dup2(read_end, 0);
            libc::close(read_end);
            moved
        };
        fed?;
        if moved < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Feeds the pipe from a detached process: the consumed bytes, then the rest of stdin. It is
    /// a grandchild, so `CPython` never sees an extra child that a script's `os.wait()` could reap.
    fn spawn_writer(&self, read_end: libc::c_int, write_end: libc::c_int) -> io::Result<()> {
        // SAFETY: after fork the child calls only async-signal-safe functions, then `_exit`.
        match unsafe { libc::fork() } {
            -1 => Err(io::Error::last_os_error()),
            0 => {
                // SAFETY: as above.
                unsafe {
                    if libc::fork() > 0 {
                        libc::_exit(0);
                    }
                    // Holding stdout or stderr open would delay EOF for whoever reads them.
                    libc::close(read_end);
                    libc::close(1);
                    libc::close(2);
                }
                let mut status = i32::from(write_all(write_end, &self.bytes).is_err());
                if status == 0 && !self.complete {
                    status = i32::from(copy_stdin(write_end).is_err());
                }
                // SAFETY: as above.
                unsafe { libc::_exit(status) }
            }
            child => {
                let mut status = 0;
                // SAFETY: `child` is our own child, which exits right after forking the writer.
                unsafe { libc::waitpid(child, &raw mut status, 0) };
                Ok(())
            }
        }
    }
}

fn write_all(fd: libc::c_int, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        // SAFETY: `bytes` is a valid buffer of the given length.
        let wrote = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
        match usize::try_from(wrote) {
            Ok(count) => bytes = bytes.get(count..).unwrap_or_default(),
            Err(_) if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(io::Error::last_os_error()),
        }
    }
    Ok(())
}

fn copy_stdin(fd: libc::c_int) -> io::Result<()> {
    // A stack buffer: allocating after fork is not async-signal-safe.
    let mut buffer = [0u8; 1 << 14];
    loop {
        // SAFETY: `buffer` is a valid writable buffer of the given length.
        let read = unsafe { libc::read(0, buffer.as_mut_ptr().cast(), buffer.len()) };
        match usize::try_from(read) {
            Ok(0) => return Ok(()),
            Ok(count) => write_all(fd, buffer.get(..count).unwrap_or_default())?,
            Err(_) if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(io::Error::last_os_error()),
        }
    }
}
