use regex_syntax::hir::{Class, ClassUnicode, HirKind};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn class(source: &str) -> Result<ClassUnicode> {
    match regex_syntax::parse(source)?.into_kind() {
        HirKind::Class(Class::Unicode(chars)) => Ok(chars),
        _ => Err("expected a Unicode character class".into()),
    }
}

/// Builds the Blood packages in `blood/` into the static library pr-ython links.
fn blood(dir: &Path) -> Result<()> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    for input in ["blood/workspace.blood", "blood/format", "scripts/setup-blood.sh"] {
        println!("cargo::rerun-if-changed={}", root.join(input).display());
    }
    let (host, target) = (std::env::var("HOST")?, std::env::var("TARGET")?);
    if target == "x86_64-apple-darwin" {
        return Err(
            "pr-ython does not build for Intel Macs: Blood cannot emit an x86_64-apple-darwin static library".into()
        );
    }
    // The Blood compiler itself needs glibc, so a musl binary is cross-built on a glibc host
    // of the same architecture. Any other host/target pair is refused.
    let musl_cross = matches!(
        (host.as_str(), target.as_str()),
        ("x86_64-unknown-linux-gnu", "x86_64-unknown-linux-musl")
            | ("aarch64-unknown-linux-gnu", "aarch64-unknown-linux-musl")
    );
    if host != target && !musl_cross {
        return Err(format!("the Blood code builds only for the machine it runs on ({host}), not {target}").into());
    }
    let setup = Command::new("sh").arg(root.join("scripts/setup-blood.sh")).output()?;
    if !setup.status.success() {
        return Err(String::from_utf8_lossy(&setup.stderr).into());
    }
    let toolchain = PathBuf::from(String::from_utf8(setup.stdout)?.trim());
    let library = dir.join("libprython_format.a");
    let mut command = Command::new(toolchain.join("blood"));
    command.current_dir(root.join("blood")).args(["build", "prython.format.abi", "--emit", "staticlib"]);
    if musl_cross {
        command.args(["--target", &target]);
    }
    // A unique runtime prefix keeps this library's runtime apart from any other Blood library.
    command.args(["--rt-prefix", "prython_format_rt", "-o"]).arg(&library);
    // Release binaries run on any x86-64, as the Rust code does.
    command.env("BLOOD_CPU", "generic");
    if target.ends_with("apple-darwin") {
        // The oldest macOS this project supports, and the lowest Blood supports.
        command.env("MACOSX_DEPLOYMENT_TARGET", "14.4");
        println!("cargo::rustc-link-arg=-mmacosx-version-min=14.4");
    }
    let built = command.output()?;
    if !built.status.success() {
        return Err(format!(
            "blood build failed (it needs Clang 16 or newer):\n{}{}",
            String::from_utf8_lossy(&built.stdout),
            String::from_utf8_lossy(&built.stderr)
        )
        .into());
    }
    println!("cargo::rustc-link-search=native={}", dir.display());
    println!("cargo::rustc-link-lib=static=prython_format");
    Ok(())
}

fn main() -> Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    let dir = PathBuf::from(std::env::var("OUT_DIR")?);
    blood(&dir)?;
    println!("cargo::rustc-check-cfg=cfg(scalar_entry)");
    println!("cargo::rerun-if-changed=src/startup");
    let target = std::env::var("TARGET")?;
    let glibc_static = std::env::var("CARGO_CFG_TARGET_FEATURE")?.split(',').any(|f| f == "crt-static");
    if target == "x86_64-unknown-linux-gnu" && glibc_static {
        // GCC's startup object for static executables registers the unwind tables, which reads
        // every entry of them: about a million instructions on each launch. Unwinding finds the
        // tables through the program headers, so leave the registration out.
        println!(
            "cargo::rustc-link-arg-bin=pr-ython=-Wl,--wrap=__register_frame_info,--wrap=__deregister_frame_info,\
             --defsym=__wrap___register_frame_info=0,--defsym=__wrap___deregister_frame_info=0"
        );
        if target == std::env::var("HOST")? && std::env::var("PROFILE")? == "release" {
            scalar_entry(&dir)?;
        }
        // Functions to place first, one name per line: tools/optimize.sh finds them.
        println!("cargo::rerun-if-env-changed=PR_YTHON_LAYOUT");
        if let Ok(order) = std::env::var("PR_YTHON_LAYOUT") {
            println!("cargo::rerun-if-changed={order}");
            println!("cargo::rustc-link-arg-bin=pr-ython=-Wl,--symbol-ordering-file={order},--no-warn-symbol-ordering");
        }
    }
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

// Compile separately so LTO cannot introduce calls to the yet-unrelocated
// runtime. Different compiler versions may emit libc calls for slice operations.
// Use the regular entry point whenever we cannot prove this object self-contained.
fn scalar_entry(dir: &Path) -> Result<()> {
    let obj = dir.join("probe.o");
    let status = Command::new(std::env::var_os("RUSTC").ok_or("missing rustc")?)
        .args([
            "--edition=2024",
            "--crate-type=lib",
            "--emit=obj",
            "-Cpanic=abort",
            "-Copt-level=3",
            "-Crelocation-model=pic",
            "-Ccodegen-units=1",
            "src/startup/probe.rs",
            "-o",
        ])
        .arg(&obj)
        .status()?;
    if !status.success() {
        return Err("could not build scalar entry".into());
    }
    let defined =
        Command::new("nm").arg("-u").arg(&obj).output().is_ok_and(|out| out.status.success() && out.stdout.is_empty());
    let relative = Command::new("readelf").env("LC_ALL", "C").arg("-Wr").arg(&obj).output().is_ok_and(|out| {
        let report = String::from_utf8_lossy(&out.stdout);
        out.status.success()
            && report.contains("R_X86_64_PC32")
            && report
                .split_ascii_whitespace()
                .filter(|s| s.starts_with("R_"))
                .all(|kind| matches!(kind, "R_X86_64_PC32" | "R_X86_64_PLT32"))
    });
    if defined && relative {
        println!("cargo::rustc-cfg=scalar_entry");
        println!("cargo::rustc-link-arg-bin=pr-ython={}", obj.display());
        println!("cargo::rustc-link-arg-bin=pr-ython=-Wl,-e,pry_entry,--wrap=__tunables_init");
    } else {
        println!("cargo::warning=Cannot verify relocation-free scalar code. Using standard entry.");
    }
    Ok(())
}
