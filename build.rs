use regex_syntax::hir::{Class, ClassUnicode, HirKind};
use std::fmt::Write;
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn class(source: &str) -> Result<ClassUnicode> {
    match regex_syntax::parse(source)?.into_kind() {
        HirKind::Class(Class::Unicode(chars)) => Ok(chars),
        _ => Err("expected a Unicode character class".into()),
    }
}

fn main() -> Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    let dir = PathBuf::from(std::env::var("OUT_DIR")?);
    // Python words contain letters, numbers and underscore. None of these
    // are regex metacharacters, so their range endpoints can be emitted as-is.
    let mut words = class(r"[\p{L}\p{N}_]")?;
    let mut body = String::new();
    for range in words.iter() {
        body.push(range.start());
        if range.start() != range.end() {
            body.push('-');
            body.push(range.end());
        }
    }
    std::fs::write(dir.join("word-class.txt"), body)?;

    // The ordinary regex engine handles all subjects outside these ranges.
    words.symmetric_difference(&class(r"\w")?);
    let mut ranges = String::from("&[\n");
    for range in words.iter() {
        writeln!(ranges, "('{}', '{}'),", range.start().escape_unicode(), range.end().escape_unicode())?;
    }
    ranges.push(']');
    std::fs::write(dir.join("word-diff.rs"), ranges)?;
    Ok(())
}
