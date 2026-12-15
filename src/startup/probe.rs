//! Linux x86-64, before glibc relocation. No allocator, TLS or external calls.
//! Returning from probe always means the normal process entry point takes over.
#![no_std]
use core::arch::asm;

mod environment;
mod scalar;

// Linux supplies NUL-terminated process strings. Avoid libc strlen before relocation.
unsafe fn bytes<'a>(ptr: usize) -> &'a [u8] {
    let ptr = core::ptr::with_exposed_provenance::<u8>(ptr);
    let mut n = 0usize;
    // SAFETY: the caller supplies an argv or envp entry from the kernel.
    unsafe {
        while ptr.add(n).read_volatile() != 0 {
            n = n.wrapping_add(1);
        }
        core::slice::from_raw_parts(ptr, n)
    }
}

struct File {
    dev: u64,
    ino: u64,
    mode: u64,
}

fn stat(path: &[u8]) -> Result<Option<File>, ()> {
    if path.last() != Some(&0) {
        return Err(());
    }
    // Linux x86-64 struct stat has dev, ino, nlink and mode at offsets 0, 8, 16 and 24.
    let mut buf = [0u64; 18];
    let result: isize;
    // SAFETY: newfstatat with a terminated filename and a writable 144-byte stat buffer.
    unsafe {
        asm!("syscall", inlateout("rax") 262isize => result, in("rdi") -100isize,
            in("rsi") path.as_ptr(), in("rdx") buf.as_mut_ptr(), in("r10") 0usize,
            lateout("rcx") _, lateout("r11") _, options(nostack));
    }
    match result {
        0 => {
            let [dev, ino, _, mode, ..] = buf;
            Ok(Some(File { dev, ino, mode }))
        }
        -2 | -20 => Ok(None),
        _ => Err(()),
    }
}

/// Writes all of `data`, or returns how much is left and the error.
fn write(fd: usize, mut data: &[u8]) -> Result<(), (usize, isize)> {
    while !data.is_empty() {
        let written: isize;
        // SAFETY: write only reads the live slice for the duration of this call.
        unsafe {
            asm!("syscall", inlateout("rax") 1isize => written, in("rdi") fd,
                in("rsi") data.as_ptr(), in("rdx") data.len(), lateout("rcx") _,
                lateout("r11") _, options(nostack));
        }
        match written {
            -4 => {}
            n if n > 0 => data = data.get(n.cast_unsigned()..).unwrap_or_default(),
            error => return Err((data.len(), error)),
        }
    }
    Ok(())
}

fn commit(bytes: &[u8]) {
    // Match Rust's SIGPIPE disposition. Once output starts, never replay the program.
    let ignore = [1usize, 0, 0, 0];
    let result: isize;
    // SAFETY: rt_sigaction(SIGPIPE, &ignore, NULL, sizeof(kernel_sigset_t)).
    unsafe {
        asm!("syscall", inlateout("rax") 13isize => result, in("rdi") 13usize,
            in("rsi") ignore.as_ptr(), in("rdx") 0usize, in("r10") 8usize,
            lateout("rcx") _, lateout("r11") _, options(nostack));
    }
    if result != 0 {
        return;
    }
    let status = match write(1, bytes) {
        Ok(()) => 0usize,
        // Nothing has happened yet, so the runtime or CPython can report the error.
        Err((left, error)) if left == bytes.len() && error != -32 => return,
        Err((_, error)) => {
            let _ = write(2, b"Exception ignored while flushing sys.stdout:\n");
            let _ = write(
                2,
                match error {
                    -32 => b"BrokenPipeError: [Errno 32] Broken pipe\n".as_slice(),
                    -28 => b"OSError: [Errno 28] No space left on device\n",
                    _ => b"OSError: output could not be written\n",
                },
            );
            120
        }
    };
    // SAFETY: no resources to finalize. exit_group never returns.
    unsafe { asm!("syscall", in("rax") 231usize, in("rdi") status, options(noreturn)) }
}

/// # Safety
/// Must receive the original Linux process stack before any mutation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pry_probe(stack: *const usize) {
    static mut PATH: [u8; 1024] = [0; 1024];
    static mut OUTPUT: [u8; 2048] = [0; 2048];
    // SAFETY: the Linux entry ABI supplies argc, argv, NULL, envp, NULL, auxv.
    // Require exactly the launcher, -c and the program. All strings are
    // NUL-terminated and remain live until we exit or return to _start.
    let (launcher, code, env) = unsafe {
        if stack.read() != 3 {
            return;
        }
        let arg = |n| bytes(stack.add(n).read());
        if arg(2) != b"-c" {
            return;
        }
        let code = arg(3);
        let base = stack.add(5);
        let mut count = 0;
        while base.add(count).read() != 0 {
            count = count.wrapping_add(1);
        }
        let mut aux = base.add(count.wrapping_add(1));
        while aux.read() != 0 {
            if aux.read() == 23 && aux.add(1).read() != 0 {
                return;
            }
            aux = aux.add(2);
        }
        let env = (0..count).map(move |i| bytes(base.add(i).read()));
        (arg(1), code, env)
    };
    // SAFETY: process entry runs exactly once, before threads or signal handlers.
    let (output, path) = unsafe { (&mut *core::ptr::addr_of_mut!(OUTPUT), &mut *core::ptr::addr_of_mut!(PATH)) };
    if let Some(length) = scalar::render(code, output)
        && let Some(bytes) = output.get(..length)
        && environment::eligible(launcher, env, path)
    {
        commit(bytes);
    }
}

/// Takes the place of glibc's `__tunables_init`, which compares every environment variable with
/// each of its settings: a tenth of the instructions of a launch, to find `GLIBC_TUNABLES` or a
/// `MALLOC_` variable. This program keeps the defaults. Programs it starts read them as usual.
#[unsafe(no_mangle)]
pub const extern "C" fn __wrap___tunables_init(_: *const *const u8) {}
