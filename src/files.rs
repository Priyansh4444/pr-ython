//! Parse a small, typed plan before touching any files.
use memchr::{memchr_iter, memmem};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::ExitCode;

enum Operation<'a> {
    Cat(&'a Path),
    Size(&'a Path),
    Count(&'a Path, u8),
    Histogram(&'a Path),
    Replace(&'a Path, &'a [u8], &'a [u8]),
}

const HELP: &str = "Usage: pr-ython --files OPERATION [OPERATION ...]

  cat PATH               copy file bytes to stdout
  size PATH              print the file's size in bytes
  count PATH BYTE        print the number of occurrences of one byte
  histogram PATH         print 256 byte counts in index order as CSV
  replace PATH FROM TO   copy bytes with non-overlapping FROM matches replaced

Operations run in order. Counts and sizes end with a newline. File bytes
have no added separator. All inputs are opened read-only.";

impl<'a> Operation<'a> {
    fn parse(args: &'a [OsString]) -> Result<Vec<Self>, String> {
        let mut plan = Vec::new();
        let mut rest = args;
        while let [verb, file, tail @ ..] = rest {
            let path = Path::new(file);
            let (operation, consumed) = match (verb.to_str(), tail) {
                (Some("cat"), _) => (Self::Cat(path), 0),
                (Some("size"), _) => (Self::Size(path), 0),
                (Some("histogram"), _) => (Self::Histogram(path), 0),
                (Some("count"), [byte, ..]) => {
                    let [byte] = byte.as_bytes() else {
                        return Err("count expects exactly one byte".into());
                    };
                    (Self::Count(path, *byte), 1)
                }
                (Some("replace"), [from, to, ..]) if !from.is_empty() => {
                    (Self::Replace(path, from.as_bytes(), to.as_bytes()), 2)
                }
                _ => return Err(format!("invalid file operation {verb:?}")),
            };
            plan.push(operation);
            rest = &tail[consumed..];
        }
        if !rest.is_empty() || plan.is_empty() {
            return Err("expected an operation and path".into());
        }
        Ok(plan)
    }

    fn path(&self) -> &Path {
        match *self {
            Self::Cat(path)
            | Self::Size(path)
            | Self::Histogram(path)
            | Self::Count(path, _)
            | Self::Replace(path, _, _) => path,
        }
    }

    fn run(&self, output: &mut impl Write) -> io::Result<()> {
        match *self {
            Self::Cat(path) => {
                io::copy(&mut File::open(path)?, output)?;
                Ok(())
            }
            Self::Size(path) => writeln!(output, "{}", fs::metadata(path)?.len()),
            Self::Histogram(path) => {
                let mut file = BufReader::with_capacity(64 * 1024, File::open(path)?);
                let mut bins = [0u64; 256];
                loop {
                    let bytes = file.fill_buf()?;
                    if bytes.is_empty() {
                        break;
                    }
                    for &byte in bytes {
                        bins[usize::from(byte)] += 1;
                    }
                    let consumed = bytes.len();
                    file.consume(consumed);
                }
                write!(output, "{}", bins[0])?;
                for count in &bins[1..] {
                    write!(output, ",{count}")?;
                }
                writeln!(output)
            }
            Self::Count(path, byte) => {
                let mut file = BufReader::with_capacity(64 * 1024, File::open(path)?);
                let mut total = 0u64;
                loop {
                    let bytes = file.fill_buf()?;
                    if bytes.is_empty() {
                        break;
                    }
                    let len = bytes.len();
                    total += memchr_iter(byte, bytes).count() as u64;
                    file.consume(len);
                }
                writeln!(output, "{total}")
            }
            Self::Replace(path, [from], [to]) => {
                let (from, to) = (*from, *to);
                let mut bytes = fs::read(path)?;
                for byte in &mut bytes {
                    *byte = if *byte == from { to } else { *byte };
                }
                output.write_all(&bytes)
            }
            Self::Replace(path, from, to) => {
                let bytes = fs::read(path)?;
                let mut start = 0;
                for offset in memmem::find_iter(&bytes, from) {
                    output.write_all(&bytes[start..offset])?;
                    output.write_all(to)?;
                    start = offset + from.len();
                }
                output.write_all(&bytes[start..])
            }
        }
    }
}

pub fn run(args: &[OsString]) -> ExitCode {
    if args == ["--help"] {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let plan = match Operation::parse(args) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("error[PRY004]: {error}");
            eprintln!("  help: run pr-ython --files --help for supported operations");
            return ExitCode::from(2);
        }
    };
    if plan
        .iter()
        .any(|step| matches!(step, Operation::Cat(_) | Operation::Replace(..)))
    {
        match io::stdout().as_fd().try_clone_to_owned() {
            Ok(fd) => return execute(plan, File::from(fd)),
            Err(error) => {
                eprintln!("error[PRY003]: pr-ython could not open stdout: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    execute(plan, io::stdout().lock())
}

fn execute(plan: Vec<Operation<'_>>, stdout: impl Write) -> ExitCode {
    let mut output = BufWriter::with_capacity(64 * 1024, stdout);
    for step in plan {
        if let Err(error) = step.run(&mut output) {
            eprintln!(
                "error[PRY005]: file operation on {:?} failed: {error}",
                step.path()
            );
            return ExitCode::FAILURE;
        }
    }
    if let Err(error) = output.flush() {
        eprintln!("error[PRY003]: pr-ython could not write to stdout: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
