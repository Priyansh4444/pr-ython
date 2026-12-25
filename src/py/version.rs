//! The version of the interpreter that would run a program otherwise, found without starting it.

use super::named::{system_class, system_value};
use super::value::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// `patchlevel.h`, one of the headers installed beside the library of an interpreter.
fn patch_level(library: &Path) -> Option<String> {
    let directory = library.parent()?.parent()?.join("include").join(library.file_name()?);
    std::fs::read_to_string(directory.join("patchlevel.h")).ok()
}

fn defined<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.lines().find_map(|line| {
        let rest = line.strip_prefix("#define")?.trim_start().strip_prefix(name)?;
        rest.starts_with([' ', '\t']).then(|| rest.split_whitespace().next()).flatten()
    })
}

/// The version of the interpreter whose library is in `library`: what `sys.version_info` and
/// `sys.hexversion` are.
pub fn info(library: &Path) -> Option<(Value, Value)> {
    let header = patch_level(library)?;
    let defined = |name: &str| defined(&header, name);
    let number = |name: &str| defined(name)?.parse::<i64>().ok().filter(|number| (0..256).contains(number));
    let (major, minor) = (number("PY_MAJOR_VERSION")?, number("PY_MINOR_VERSION")?);
    let (micro, serial) = (number("PY_MICRO_VERSION")?, number("PY_RELEASE_SERIAL")?);
    let (level, bits) = match defined("PY_RELEASE_LEVEL")? {
        "PY_RELEASE_LEVEL_FINAL" => ("final", 0xF),
        "PY_RELEASE_LEVEL_GAMMA" => ("candidate", 0xC),
        "PY_RELEASE_LEVEL_BETA" => ("beta", 0xB),
        "PY_RELEASE_LEVEL_ALPHA" => ("alpha", 0xA),
        _ => return None,
    };
    let hex = (major << 24) | (minor << 16) | (micro << 8) | (bits << 4) | serial;
    let class = system_class("sys.version_info", &["major", "minor", "micro", "releaselevel", "serial"], 5);
    let items = [Value::Int(major), Value::Int(minor), Value::Int(micro), Value::str(level), Value::Int(serial)];
    (major == 3 && minor == 15).then(|| (system_value(&class, items, Vec::new()), Value::Int(hex)))
}

/// A little-endian number in a record.
fn number(record: &[u8], at: usize, size: usize) -> Option<u64> {
    let bytes = record.get(at..at.checked_add(size)?)?;
    Some(bytes.iter().rev().fold(0, |number, byte| (number << 8) | u64::from(*byte)))
}

/// The constants of a program in the format ELF for 64 bits: its sections called `.rodata` or so.
fn constants(program: &Path) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(program).ok()?;
    let mut read = |start: u64, size: u64| {
        let mut data = vec![0; usize::try_from(size).ok()?];
        file.seek(SeekFrom::Start(start)).ok()?;
        file.read_exact(&mut data).ok()?;
        Some(data)
    };
    let header = read(0, 64)?;
    if !header.starts_with(b"\x7fELF\x02\x01") || number(&header, 58, 2)? != 64 {
        return None;
    }
    let sections = read(number(&header, 40, 8)?, number(&header, 60, 2)?.checked_mul(64)?)?;
    let sections = sections.as_chunks::<64>().0;
    let place = |section: &[u8; 64]| Some((number(section, 24, 8)?, number(section, 32, 8)?));
    let (start, size) = place(sections.get(usize::try_from(number(&header, 62, 2)?).ok()?)?)?;
    let names = read(start, size)?;
    let mut all = Vec::new();
    for section in sections {
        let name = names.get(usize::try_from(number(section, 0, 4)?).ok()?..)?;
        let name = name.get(..memchr::memchr(0, name)?)?;
        if has(name, b"rodata") {
            let (start, size) = place(section)?;
            all.extend(read(start, size)?);
        }
    }
    Some(all)
}

fn has(program: &[u8], part: &[u8]) -> bool {
    memchr::memmem::find(program, part).is_some()
}

/// The only string in a program that `is_right`, among those that have `part` at the place `before`.
fn only_string<'a>(program: &'a [u8], part: &[u8], before: usize, is_right: impl Fn(&str) -> bool) -> Option<&'a str> {
    let mut found = None;
    for place in memchr::memmem::find_iter(program, part) {
        let Some((0, rest)) = place.checked_sub(before).and_then(|at| program.get(at..)?.split_first()) else {
            continue;
        };
        let text = rest.get(..memchr::memchr(0, rest)?).and_then(|text| std::str::from_utf8(text).ok());
        let Some(text) = text.filter(|text| is_right(text)) else { continue };
        if found.replace(text).is_some_and(|other| other != text) {
            return None;
        }
    }
    found
}

/// Whether a text has the form of another, where `0` stands for a digit, `_` for a digit or a space
/// and `a` for a letter.
fn like(text: &str, form: &str) -> bool {
    let fits = |(byte, wanted): (u8, u8)| match wanted {
        b'0' => byte.is_ascii_digit(),
        b'_' => byte.is_ascii_digit() || byte == b' ',
        b'a' => byte.is_ascii_alphabetic(),
        _ => byte == wanted,
    };
    text.len() == form.len() && text.bytes().zip(form.bytes()).all(fits)
}

/// `sys.version`. When and with what an interpreter was built stands only in its program, as the
/// strings that the compiler made of `__DATE__`, `__TIME__` and its own version.
pub fn text(interpreter: &Path, library: &Path) -> Option<String> {
    let header = patch_level(library)?;
    let version = defined(&header, "PY_VERSION")?.trim_matches('"');
    let shared = format!("lib{}.so.1.0", library.file_name()?.to_str()?);
    let mut program = constants(interpreter)?;
    if program.len() < 1 << 16 {
        // It only calls the library.
        program = constants(&library.with_file_name(shared))?;
    }
    // A build of a checkout says which one.
    if has(&program, b"\0tags/") || has(&program, b"\0heads/") {
        return None;
    }
    let date = only_string(&program, b" 20", 7, |text| like(text, "aaa _0 0000"))?;
    let is_time = |text: &str| like(text, "00:00:00") && !matches!(text, "00:00:00" | "23:59:59");
    let time = only_string(&program, b":", 3, is_time)?;
    let made_with = |name: &[u8]| only_string(&program, name, 0, |text| text.ends_with(']'));
    let compilers = (made_with(b"\0[Clang "), made_with(b"\0[GCC "));
    let ((Some(compiler), None) | (None, Some(compiler))) = compilers else { return None };
    Some(format!("{version} (main, {date}, {time}) {compiler}"))
}
