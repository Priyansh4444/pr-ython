#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::panic::PanicInfo;

global_asm!(
    ".global _start",
    "_start:",
    "mov rdi, rsp",
    "and rsp, -16",
    "call rust_start",
    "ud2",
    ".global memset",
    "memset:",
    "mov r8, rdi",
    "mov eax, esi",
    "mov rcx, rdx",
    "rep stosb",
    "mov rax, r8",
    "ret",
    ".global memcpy",
    "memcpy:",
    "mov rax, rdi",
    "mov rcx, rdx",
    "rep movsb",
    "ret",
    ".global memcmp",
    "memcmp:",
    "xor eax, eax",
    "mov rcx, rdx",
    "test rcx, rcx",
    "jz 2f",
    "repe cmpsb",
    "je 2f",
    "movzx eax, byte ptr [rdi - 1]",
    "movzx edx, byte ptr [rsi - 1]",
    "sub eax, edx",
    "2: ret",
    ".global bcmp",
    ".set bcmp, memcmp",
);

fn die(code: usize) -> ! {
    unsafe { asm!("syscall", in("rax") 60_usize, in("rdi") code, options(noreturn)) }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    die(126)
}

fn cbytes<'a>(start: *const u8, max: usize) -> Option<&'a [u8]> {
    for n in 0..=max {
        if unsafe { *start.add(n) } == 0 {
            return Some(unsafe { core::slice::from_raw_parts(start, n) });
        }
    }
    None
}

fn trim(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(bytes.len());
    trim_end(&bytes[start..])
}

fn trim_end(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .rposition(|&b| !matches!(b, b' ' | b'\t'))
        .map_or(0, |i| i + 1);
    &bytes[..end]
}

fn literal(value: &[u8]) -> Option<&[u8]> {
    if matches!(value, b"" | b"None" | b"True" | b"False") {
        return Some(value);
    }
    let digits = value.strip_prefix(b"-").unwrap_or(value);
    if value == b"0"
        || (digits.len() <= 18
            && matches!(digits.first(), Some(b'1'..=b'9'))
            && digits.iter().all(u8::is_ascii_digit))
    {
        return Some(value);
    }
    let quote = value.first()?;
    if !matches!(quote, b'\'' | b'"') || value.len() < 2 || value.last()? != quote {
        return None;
    }
    let inner = &value[1..value.len() - 1];
    inner
        .iter()
        .all(|&b| b != *quote && b != b'\\' && b != b'\t')
        .then_some(inner)
}

fn render(code: &[u8], out: &mut [u8]) -> Option<usize> {
    if !code.iter().all(|b| matches!(b, b'\n' | b'\t' | b' '..=b'~')) {
        return None;
    }
    let mut len = 0;
    for line in code.split(|&b| b == b'\n') {
        let line = trim_end(line);
        if line.is_empty() {
            continue;
        }
        let arg = trim(line.strip_prefix(b"print(")?.strip_suffix(b")")?);
        let value = literal(arg)?;
        out[len..len + value.len()].copy_from_slice(value);
        len += value.len();
        out[len] = b'\n';
        len += 1;
    }
    Some(len)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_start(stack: *const usize) -> ! {
    let argc = unsafe { *stack };
    if argc < 3 || cbytes(unsafe { *stack.add(2) } as *const u8, 2) != Some(b"-c") {
        die(125);
    }
    let Some(code) = cbytes(unsafe { *stack.add(3) } as *const u8, 4096) else {
        die(125);
    };
    let mut output = [0; 4096];
    let Some(n) = render(code, &mut output) else {
        die(125);
    };
    if n != 0 {
        let result: usize;
        unsafe {
            asm!(
                "syscall", inlateout("rax") 1_usize => result, in("rdi") 1_usize,
                in("rsi") output.as_ptr(), in("rdx") n, out("rcx") _, out("r11") _,
                options(nostack)
            );
        }
        if result != n {
            die(1);
        }
    }
    die(0)
}

#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() {}
