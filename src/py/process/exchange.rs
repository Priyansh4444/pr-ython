//! What goes through the pipes to and from a program that runs.

use crate::py::shared::Shared;
use crate::py::value::Value;
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

/// As much as a pipe usually holds.
const ROOM: usize = 64 << 10;

/// The pipe to the program, and what it is to read.
#[derive(Debug)]
pub struct Input {
    pub pipe: File,
    pub data: Vec<u8>,
    pub written: usize,
}

/// The pipes of one program, and what came out of them so far.
#[derive(Debug, Default)]
pub struct Exchange {
    pub input: Option<Input>,
    /// Its output and its errors, while these pipes are open.
    pub open: [Option<File>; 2],
    pub gathered: [Vec<u8>; 2],
}

impl Exchange {
    /// Writes and reads until all pipes have ended, or returns false once the time is over.
    pub fn finish(&mut self, deadline: Option<Instant>) -> Result<bool> {
        if deadline.is_none() && self.alone()? {
            return Ok(true);
        }
        let mut room = vec![0; ROOM];
        loop {
            let input = self.input.as_ref().map(|input| (input.pipe.as_raw_fd(), libc::POLLOUT));
            let outputs = self.open.each_ref().map(|pipe| pipe.as_ref().map(|pipe| (pipe.as_raw_fd(), libc::POLLIN)));
            let [output, errors] = outputs;
            let pipes = [input, output, errors];
            if pipes.iter().all(Option::is_none) {
                return Ok(true);
            }
            let Some(ready) = wait_for(pipes, deadline)? else { return Ok(false) };
            let [writable, readable @ ..] = ready;
            if writable {
                self.write_portion()?;
            }
            for ((pipe, gathered), ready) in self.open.iter_mut().zip(&mut self.gathered).zip(readable) {
                if let Some(open) = pipe
                    && ready
                {
                    let count = retried(|| open.read(&mut room))?;
                    gathered.extend_from_slice(room.get(..count).unwrap_or_default());
                    if count == 0 {
                        *pipe = None;
                    }
                }
            }
        }
    }

    /// Finishes a single pipe, which can be waited for without looking at another.
    fn alone(&mut self) -> Result<bool> {
        let [output, errors] = &mut self.gathered;
        match (&mut self.input, &mut self.open) {
            (Some(input), [None, None]) => {
                unless_closed(input.pipe.write_all(input.data.get(input.written..).unwrap_or_default()))?;
                self.input = None;
            }
            (None, [Some(pipe), None]) => {
                pipe.read_to_end(output)?;
                self.open = [None, None];
            }
            (None, [None, Some(pipe)]) => {
                pipe.read_to_end(errors)?;
                self.open = [None, None];
            }
            (None, [None, None]) => {}
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Writes as much as a pipe takes at once whenever it can be written to.
    fn write_portion(&mut self) -> Result<()> {
        let Some(Input { pipe, data, written }) = &mut self.input else { return Ok(()) };
        let rest = data.get(*written..).unwrap_or_default();
        let result = retried(|| pipe.write(rest.get(..libc::PIPE_BUF).unwrap_or(rest)));
        *written = written.saturating_add(*result.as_ref().unwrap_or(&data.len()));
        if *written >= data.len() {
            self.input = None;
        }
        unless_closed(result.map(drop))
    }

    /// What an exception tells of the outputs when the time is over.
    pub fn partial(&self) -> [Value; 2] {
        self.gathered.each_ref().map(|gathered| match gathered.as_slice() {
            [] => Value::None,
            gathered => Value::Bytes(Shared::from(gathered)),
        })
    }
}

/// A pipe that nobody reads any more is no error.
fn unless_closed(result: Result<()>) -> Result<()> {
    match result {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

pub fn retried<T>(mut work: impl FnMut() -> Result<T>) -> Result<T> {
    loop {
        match work() {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// Which of the files are ready, or nothing once the time is over.
fn wait_for<const N: usize>(files: [Option<(RawFd, i16)>; N], deadline: Option<Instant>) -> Result<Option<[bool; N]>> {
    // A negative number stands for no file.
    let mut polled = files.map(|file| {
        let (fd, events) = file.unwrap_or((-1, 0));
        libc::pollfd { fd, events, revents: 0 }
    });
    loop {
        let left = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
        // Rounded up, so that nothing is asked again and again within the last millisecond.
        let left_ms = left.map_or(-1, |left| i32::try_from(left.as_micros().div_ceil(1000)).unwrap_or(i32::MAX));
        // SAFETY: the call reads and writes this many records, which live until it returns.
        let found = unsafe { libc::poll(polled.as_mut_ptr(), libc::nfds_t::try_from(N).unwrap_or(0), left_ms) };
        if found > 0 {
            return Ok(Some(polled.map(|file| file.revents != 0)));
        }
        let error = Error::last_os_error();
        if found < 0 && error.kind() != ErrorKind::Interrupted {
            return Err(error);
        }
        if left.is_some_and(|left| left.is_zero()) {
            return Ok(None);
        }
    }
}

/// The exit status, or `None` when the program still runs at the end of the time for it.
pub fn wait(child: &mut Child, deadline: Option<Instant>) -> Result<Option<ExitStatus>> {
    let Some(end) = deadline else { return unless_reaped(child.wait().map(Some)) };
    let watched = watch(child);
    let mut pause = Duration::from_micros(50);
    loop {
        let status = ended(child)?;
        if status.is_some() || Instant::now() >= end {
            return Ok(status);
        }
        if let Some(watched) = &watched {
            wait_for([Some((watched.as_raw_fd(), libc::POLLIN))], deadline)?;
        } else {
            std::thread::sleep(pause);
            pause = pause.saturating_mul(2).min(Duration::from_millis(5));
        }
    }
}

/// The exit status, if the program has ended by now.
pub fn ended(child: &mut Child) -> Result<Option<ExitStatus>> {
    unless_reaped(child.try_wait())
}

/// Like `subprocess`, takes a program whose status the system gave to someone else for one that
/// succeeded.
fn unless_reaped(result: Result<Option<ExitStatus>>) -> Result<Option<ExitStatus>> {
    match result {
        Err(error) if error.raw_os_error() == Some(libc::ECHILD) => Ok(Some(ExitStatus::from_raw(0))),
        result => result,
    }
}

/// A file that can be read from once the program has ended, where the system has such files.
#[cfg(target_os = "linux")]
fn watch(child: &Child) -> Option<OwnedFd> {
    let pid = libc::pid_t::try_from(child.id()).ok()?;
    // SAFETY: the call takes plain numbers.
    let file = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    let file = RawFd::try_from(file).ok().filter(|file| *file >= 0)?;
    // SAFETY: the system has just opened this file for us.
    Some(unsafe { OwnedFd::from_raw_fd(file) })
}

#[cfg(not(target_os = "linux"))]
const fn watch(_child: &Child) -> Option<OwnedFd> {
    None
}
