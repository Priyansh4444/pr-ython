//! The module `mmap`, for files that are only read.

use super::builtins::{Kw, expect_index, no_kw};
use super::extension::{Extension, cast, wrap};
use super::fs::MappedFile;
use super::interp::{Interp, R, unsupported};
use super::modules::exact_args;
use super::objects::Obj;
use super::pillow::{arguments, required};
use super::shared::Shared;
use super::value::{ExcKind, Value};
use num_traits::AsPrimitive;
use std::cell::Cell;
use std::rc::Rc;

/// The methods that only a mapped file has.
pub const ATTRS: &[&str] = &["size"];

/// The contents of a file as memory of the program.
#[derive(Debug)]
pub struct Mapped {
    contents: MappedFile,
    place: Cell<usize>,
    closed: Cell<bool>,
}

/// `mmap.mmap`.
pub fn new(args: Vec<Value>, kw: Kw) -> R<Value> {
    let names = ["fileno", "length", "flags", "prot", "access"];
    let [file, length, flags, protection, access] = arguments(args, kw, names, "mmap")?;
    // ACCESS_READ and PROT_READ are both 1.
    if flags.is_some() || !matches!((protection, access), (Some(Value::Int(1)), None) | (None, Some(Value::Int(1)))) {
        return unsupported("mapping a file to write it");
    }
    let (Value::Int(file), length) = (required(file, "mmap")?, expect_index(&required(length, "mmap")?)?) else {
        return unsupported("mapping this file");
    };
    let (Ok(file), Ok(length)) = (i32::try_from(file), usize::try_from(length)) else {
        return unsupported("mapping this file");
    };
    let mut known = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: a record of zeros is valid, and the call only writes to it.
    let known = unsafe {
        if libc::fstat(file, known.as_mut_ptr()) != 0 {
            return unsupported("mapping a file that is not open");
        }
        known.assume_init()
    };
    let whole = usize::try_from(known.st_size).unwrap_or(0);
    if known.st_mode & libc::S_IFMT != libc::S_IFREG {
        return unsupported("mapping something else than a file");
    }
    let wrong = |message: &str| Err(Interp::exc(ExcKind::ValueError, message));
    if length == 0 && whole == 0 {
        return wrong("cannot mmap an empty file");
    }
    if length > whole {
        return wrong("mmap length is greater than file size");
    }
    let size = if length == 0 { whole } else { length };
    let contents = MappedFile::map_read_only(file, size);
    let contents = contents.ok_or_else(|| Interp::os_error_bare(&std::io::Error::last_os_error()))?;
    Ok(wrap(Mapped { contents, place: Cell::new(0), closed: Cell::new(false) }))
}

pub fn of(value: &Value) -> Option<&Mapped> {
    if let Value::Obj(object) = value { cast(object) } else { None }
}

/// What `bytes`, a `bytearray` or a mapped file holds.
pub fn bytes_like(value: &Value) -> R<Option<Shared<u8>>> {
    if let Some(file) = of(value) {
        return file.data().map(Shared::from).map(Some);
    }
    Ok(super::bytearray::bytes_of(value))
}

impl Mapped {
    pub fn data(&self) -> R<&[u8]> {
        if self.closed.get() {
            return Err(Interp::exc(ExcKind::ValueError, "mmap closed or invalid"));
        }
        Ok(self.contents.as_slice())
    }

    /// The next bytes, at most `most`.
    fn next_bytes(&self, most: usize) -> R<Value> {
        let rest = self.data()?.get(self.place.get()..).unwrap_or_default();
        let part = rest.get(..most).unwrap_or(rest);
        self.place.set(self.place.get().saturating_add(part.len()));
        Ok(bytes(part))
    }

    /// `find` and `rfind`.
    fn find(&self, args: &[Value], last: bool) -> R<Value> {
        let data = self.data()?;
        let place = |at: usize, default: usize| match args.get(at) {
            None | Some(Value::None) => Ok(default),
            Some(place) => {
                let place = expect_index(place)?;
                let place = if place < 0 { place.saturating_add_unsigned(data.len().as_()).max(0) } else { place };
                Ok(usize::try_from(place).unwrap_or(0).min(data.len()))
            }
        };
        let [Value::Bytes(wanted), ..] = args else { return unsupported("looking for this in a file") };
        let (start, end) = (place(1, self.place.get())?, place(2, data.len())?);
        let part = data.get(start..end).unwrap_or_default();
        let found = if last { memchr::memmem::rfind(part, wanted) } else { memchr::memmem::find(part, wanted) };
        let found = found.filter(|_| start <= end).map(|at| at.saturating_add(start));
        Ok(found.map_or(Value::Int(-1), super::numpy::length_value))
    }
}

fn bytes(data: &[u8]) -> Value {
    Value::Bytes(Shared::from(data))
}

impl Extension for Mapped {
    fn type_name(&self) -> &'static str {
        "mmap.mmap"
    }

    fn enter(&self) -> R<()> {
        self.data().map(drop)
    }

    fn leave(&self, _interp: &mut Interp, _failed: bool) -> R<()> {
        self.closed.set(true);
        Ok(())
    }

    fn len(&self) -> R<usize> {
        self.data().map(<[u8]>::len)
    }

    fn item(&self, _interp: &mut Interp, index: &Value) -> R<Value> {
        let data = self.data()?;
        let index = expect_index(index)?;
        let index = if index < 0 { index.saturating_add_unsigned(data.len().as_()) } else { index };
        let byte = usize::try_from(index).ok().and_then(|index| data.get(index));
        let outside = || Interp::exc(ExcKind::IndexError, "mmap index out of range");
        byte.map(|byte| Value::Int((*byte).into())).ok_or_else(outside)
    }

    fn slice(&self, low: Option<i64>, high: Option<i64>, step: i64) -> R<Value> {
        let data = self.data()?;
        let (first, end, step) = super::interp::slice_indices(data.len(), low, high, step);
        if step == 1 {
            let (first, end) = (usize::try_from(first).unwrap_or(0), usize::try_from(end).unwrap_or(0));
            return Ok(bytes(data.get(first..end).unwrap_or_default()));
        }
        let count = usize::try_from(super::value::range_len(first, end, step)).unwrap_or(0);
        let places = std::iter::successors(Some(first), |at| at.checked_add(step)).take(count);
        let part: Vec<u8> = places.filter_map(|at| data.get(usize::try_from(at).ok()?).copied()).collect();
        Ok(bytes(&part))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        no_kw(&kw, name)?;
        match (name, args.as_slice()) {
            ("find" | "rfind", [_] | [_, _] | [_, _, _]) => self.find(&args, name == "rfind"),
            ("read", [] | [Value::None]) => self.next_bytes(usize::MAX),
            ("read", [Value::Int(most)]) => self.next_bytes(usize::try_from(*most).unwrap_or(usize::MAX)),
            ("readline", []) => {
                let rest = self.data()?.get(self.place.get()..).unwrap_or_default();
                self.next_bytes(memchr::memchr(b'\n', rest).map_or(usize::MAX, |at| at.saturating_add(1)))
            }
            ("tell", []) => self.data().map(|_| super::numpy::length_value(self.place.get())),
            ("seek", [Value::Int(place)]) => {
                let place = usize::try_from(*place).ok().filter(|place| *place <= self.contents.as_slice().len());
                self.place.set(place.ok_or_else(|| Interp::exc(ExcKind::ValueError, "seek out of range"))?);
                Ok(Value::None)
            }
            ("size", []) => self.len().map(super::numpy::length_value),
            ("close", _) => {
                let [] = exact_args(&args, name)?;
                self.closed.set(true);
                Ok(Value::None)
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }
}
