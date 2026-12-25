//! Archives that are written: `zipfile.ZipFile` with the mode `w` or `x`.

use crate::py::builtins::{Kw, no_kw, no_method};
use crate::py::extension::{Extension, wrap};
use crate::py::interp::{Ex, Interp, R, unsupported};
use crate::py::objects::{FileKind, Obj};
use crate::py::pillow::{arguments, required};
use crate::py::shared::{Shared, Text};
use crate::py::value::{ExcKind, Value};
use crate::py::{bytearray, datetime, deflate, fs};
use std::cell::RefCell;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;

/// The methods that only an archive has.
pub const ATTRS: &[&str] = &["writestr"];

const STORED: u16 = 0;
const DEFLATED: u16 = 8;
/// The version of the format that all of this needs.
const VERSION: u8 = 20;
const UNIX: u8 = 3;
/// Larger ones need the 64-bit format.
const LIMIT: u64 = (1 << 31) - 1;
const MOST_ENTRIES: usize = (1 << 16) - 1;

#[derive(Debug)]
enum Target {
    File(std::fs::File),
    /// A `BytesIO`.
    Memory(Rc<Obj>),
}

/// How an entry is compressed: the method, and the level from 1 to 9.
#[derive(Debug, Clone, Copy)]
struct Packing {
    method: u16,
    level: u8,
}

struct Entry {
    name: Text,
    /// Year, month, day, hour, minute and second.
    moment: [i64; 6],
    attributes: u32,
    packing: Packing,
}

#[derive(Debug, Default)]
struct Progress {
    names: Vec<Text>,
    /// The part of the directory for the entries so far.
    directory: Vec<u8>,
    place: u64,
    closed: bool,
}

#[derive(Debug)]
struct Writer {
    filename: Value,
    mode: Value,
    target: Target,
    packing: Packing,
    progress: RefCell<Progress>,
}

/// `ZipFile(file, "w", …)`.
pub fn create(interp: &mut Interp, args: Vec<Value>, kw: Kw) -> R<Value> {
    let names = ["file", "mode", "compression", "allowZip64", "compresslevel"];
    let [file, mode, compression, large, level] = arguments(args, kw, names, "ZipFile")?;
    if large.is_some_and(|large| !large.truthy()) {
        return unsupported("an archive without the 64-bit format");
    }
    let (file, mode) = (required(file, "ZipFile")?, required(mode, "ZipFile")?);
    let packing = Packing { method: STORED, level: 6 }.changed(compression.as_ref(), level.as_ref())?;
    let new = match &mode {
        Value::Str(mode) if &**mode == "w" => false,
        Value::Str(mode) if &**mode == "x" => true,
        _ => return unsupported("adding to an archive"),
    };
    let (target, filename, place) = match &file {
        Value::Obj(object) if let Obj::File(memory) = &**object => {
            let memory = memory.borrow();
            if memory.kind != FileKind::Memory || !memory.binary || memory.closed {
                return unsupported("writing an archive to an open file");
            }
            (Target::Memory(object.clone()), Value::None, memory.pos)
        }
        file => {
            let path = fs::fspath(file)?;
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(true).create(!new).truncate(!new).create_new(new);
            let opened = || options.open(&path).map_err(|error| Interp::os_error(&error, &path));
            (Target::File(interp.commit_after(opened)?), Value::str(&path), 0)
        }
    };
    let place = u64::try_from(place).map_err(|_| Ex::Unsupported("a place in a file".into()))?;
    let progress = RefCell::new(Progress { place, ..Progress::default() });
    Ok(wrap(Writer { filename, mode, target, packing, progress }))
}

impl Packing {
    /// What the arguments of a call make of it, where they are given.
    fn changed(self, method: Option<&Value>, level: Option<&Value>) -> R<Self> {
        let method = match method {
            None => self.method,
            Some(Value::Int(0)) => STORED,
            Some(Value::Int(8)) => DEFLATED,
            Some(_) => return unsupported("this way to compress"),
        };
        let level = match level {
            None => self.level,
            Some(Value::Int(level @ 1..=9)) => u8::try_from(*level).unwrap_or(self.level),
            Some(_) => return unsupported("this level of compression"),
        };
        Ok(Self { method, level })
    }

    fn pack(self, data: &[u8]) -> Vec<u8> {
        if self.method == STORED { data.to_vec() } else { deflate::compress(data, self.level) }
    }
}

fn number(size: usize) -> R<u32> {
    let size = u64::try_from(size).ok().filter(|size| *size <= LIMIT);
    size.and_then(|size| u32::try_from(size).ok()).ok_or_else(|| Ex::Unsupported("an archive this large".into()))
}

fn short(size: usize) -> R<[u8; 2]> {
    u16::try_from(size).map(u16::to_le_bytes).map_err(|_| Ex::Unsupported("a name this long".into()))
}

/// The time and the date as the format has them.
fn packed_moment([year, month, day, hour, minute, second]: [i64; 6]) -> R<[u8; 4]> {
    let date = year.saturating_sub(1980) << 9 | month << 5 | day;
    let time = hour << 11 | minute << 5 | second >> 1;
    let (Ok(date), Ok(time), 1980..) = (u16::try_from(date), u16::try_from(time), year) else {
        return unsupported("a time before 1980 or after 2107");
    };
    let ([a, b], [c, d]) = (time.to_le_bytes(), date.to_le_bytes());
    Ok([a, b, c, d])
}

fn local_moment(timestamp: i64) -> R<[i64; 6]> {
    let moment = datetime::broken_down(timestamp, true)?;
    Ok([moment.year, moment.month, moment.day, moment.hour, moment.minute, moment.second])
}

/// Whether the environment sets the time that entries get.
fn has_fixed_time(interp: &Interp) -> bool {
    let variables = crate::py::process::environ_pairs(interp);
    variables.iter().any(|(name, value)| name == "SOURCE_DATE_EPOCH" && !value.is_empty())
}

impl Writer {
    fn put(&self, bytes: Vec<u8>) -> R<()> {
        match &self.target {
            Target::Memory(memory) => fs::file_write(memory, &Value::Bytes(Shared::from(bytes))).map(drop),
            Target::File(file) => (&*file).write_all(&bytes).map_err(|error| Interp::os_error_bare(&error)),
        }
    }

    fn add(&self, entry: &Entry, data: &[u8]) -> R<()> {
        let mut progress = self.progress.borrow_mut();
        if progress.names.contains(&entry.name) || progress.names.len() >= MOST_ENTRIES {
            return unsupported("two entries with the same name");
        }
        let packed = entry.packing.pack(data);
        // The part that both headers have.
        let mut common = Vec::with_capacity(26);
        common.extend([VERSION, 0]);
        common.extend(if entry.name.is_ascii() { [0, 0] } else { super::UTF8_NAME.to_le_bytes() });
        common.extend(entry.packing.method.to_le_bytes());
        common.extend(packed_moment(entry.moment)?);
        common.extend(crc32fast::hash(data).to_le_bytes());
        common.extend(number(packed.len())?.to_le_bytes());
        common.extend(number(data.len())?.to_le_bytes());
        common.extend(short(entry.name.len())?);
        common.extend([0; 2]);
        let place = usize::try_from(progress.place).map_or_else(|_| number(usize::MAX), number)?;

        progress.directory.extend(b"PK\x01\x02");
        progress.directory.extend([VERSION, UNIX]);
        progress.directory.extend(&common);
        // No comment, on the first disk, without internal attributes.
        progress.directory.extend([0; 6]);
        progress.directory.extend(entry.attributes.to_le_bytes());
        progress.directory.extend(place.to_le_bytes());
        progress.directory.extend(entry.name.as_bytes());

        let written = [b"PK\x03\x04", common.as_slice(), entry.name.as_bytes(), &packed].concat();
        progress.place = progress.place.saturating_add(u64::from(number(written.len())?));
        progress.names.push(entry.name.clone());
        self.put(written)
    }

    /// Writes the directory, unless that is done.
    fn finish(&self) -> R<()> {
        let mut progress = self.progress.borrow_mut();
        if std::mem::replace(&mut progress.closed, true) {
            return Ok(());
        }
        let mut end = std::mem::take(&mut progress.directory);
        let size = number(end.len())?;
        let place = usize::try_from(progress.place).map_or_else(|_| number(usize::MAX), number)?;
        let count = short(progress.names.len())?;
        end.extend(super::END);
        end.extend([0; 4]);
        end.extend(count);
        end.extend(count);
        end.extend(size.to_le_bytes());
        end.extend(place.to_le_bytes());
        end.extend([0; 2]);
        self.put(end)
    }

    /// `writestr(name, data, compress_type=None, compresslevel=None)`.
    fn write_text(&self, interp: &Interp, args: Vec<Value>, kw: Kw) -> R<()> {
        let names = ["zinfo_or_arcname", "data", "compress_type", "compresslevel"];
        let [name, data, method, level] = arguments(args, kw, names, "writestr")?;
        let (Some(Value::Str(name)), Some(data)) = (name, data) else {
            return unsupported("the arguments of writestr()");
        };
        if name.contains('\0') || name.ends_with('/') || has_fixed_time(interp) {
            return unsupported("this entry of an archive");
        }
        let packing = self.packing.changed(method.as_ref(), level.as_ref())?;
        let entry = Entry { name, moment: local_moment(datetime::now()?.0)?, attributes: 0o600 << 16, packing };
        match &data {
            Value::Str(text) => self.add(&entry, text.as_bytes()),
            data if let Some(bytes) = bytearray::bytes_of(data) => self.add(&entry, &bytes),
            _ => unsupported("contents of this type"),
        }
    }

    /// `write(filename, arcname=None, compress_type=None, compresslevel=None)`.
    fn write_file(&self, args: Vec<Value>, kw: Kw) -> R<()> {
        let names = ["filename", "arcname", "compress_type", "compresslevel"];
        let [file, name, method, level] = arguments(args, kw, names, "write")?;
        let path = fs::fspath(&required(file, "write")?)?;
        let name = name.map(|name| fs::fspath(&name)).transpose()?;
        let known = std::fs::metadata(&path).map_err(|error| Interp::os_error(&error, &path))?;
        let mut name = fs::normpath(name.as_deref().unwrap_or(&path)).trim_start_matches('/').to_owned();
        let moment = local_moment(known.mtime())?;
        let mut attributes = (known.mode() & 0xFFFF) << 16;
        if name.is_empty() || !known.is_file() && !known.is_dir() {
            return unsupported("this file in an archive");
        }
        let mut packing = self.packing.changed(method.as_ref(), level.as_ref())?;
        let data = if known.is_dir() {
            name.push('/');
            attributes |= 0x10;
            packing.method = STORED;
            Vec::new()
        } else {
            std::fs::read(&path).map_err(|error| Interp::os_error(&error, &path))?
        };
        self.add(&Entry { name: Text::from(name), moment, attributes, packing }, &data)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

impl Extension for Writer {
    fn type_name(&self) -> &'static str {
        "ZipFile"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(match name {
            "filename" => Some(self.filename.clone()),
            "mode" => Some(self.mode.clone()),
            _ => None,
        })
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        let closed = self.progress.borrow().closed;
        match name {
            "write" | "writestr" if closed => {
                let message = "Attempt to write to ZIP archive that was already closed";
                Err(super::inside(Interp::exc(ExcKind::ValueError, message), &[]))
            }
            "write" => self.write_file(args, kw).map(|()| Value::None),
            "writestr" => self.write_text(interp, args, kw).map(|()| Value::None),
            "namelist" | "close" if args.is_empty() => {
                no_kw(&kw, name)?;
                if name == "namelist" {
                    let names = self.progress.borrow().names.iter().cloned().map(Value::Str).collect();
                    return Ok(Value::list(names));
                }
                self.finish().map(|()| Value::None)
            }
            "namelist" | "close" | "infolist" | "getinfo" | "read" | "open" | "testzip" => {
                unsupported(format!("ZipFile.{name} of an archive that is written"))
            }
            _ => no_method(interp, &Value::Obj(this.clone()), name),
        }
    }

    fn enter(&self) -> R<()> {
        Ok(())
    }

    fn leave(&self, _interp: &mut Interp, _failed: bool) -> R<()> {
        self.finish()
    }
}
