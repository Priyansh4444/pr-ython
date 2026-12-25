//! Compressed data: reading with `zipfile` and `gzip`, and `zlib.crc32` and `zlib.decompress`.
//! An archive is checked as a whole when it is opened, so that one with anything unusual in it
//! is left to `CPython` before the program has done anything with it.

mod writer;

pub use writer::ATTRS;

use super::builtins::{Kw, arity, no_kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::library::{self, Frames, inside, raised_in};
use super::modules::{arg, exact_args};
use super::objects::{FileKind, FileObj, Obj};
use super::shared::{Shared, Text};
use super::value::{ExcKind, ListItems, Value, str_repr};
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::rc::Rc;

/// Larger contents are left to `CPython`, which reads them piece by piece.
const LIMIT: usize = 512 << 20;

fn broken(what: &str) -> Ex {
    Ex::Unsupported(format!("compressed data: {what}"))
}

fn error(kind: ExcKind, message: impl Into<String>, frames: Frames) -> Ex {
    inside(Interp::exc(kind, message.into()), frames)
}

// ------------------------------------------------------------------ deflate

/// Decompresses the deflate stream at the start of `data`, which is expected to hold `expected`
/// bytes, and tells how much of `data` it takes.
fn inflate(data: &[u8], expected: usize, flags: u32) -> R<(Vec<u8>, usize)> {
    let mut state = Box::<DecompressorOxide>::default();
    let mut out = vec![0; expected.clamp(64, LIMIT)];
    let (mut read, mut written) = (0_usize, 0_usize);
    loop {
        let input = data.get(read..).ok_or_else(|| broken("position"))?;
        let flags = flags | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
        let (status, consumed, produced) = decompress(&mut state, input, &mut out, written, flags);
        read = read.saturating_add(consumed);
        written = written.saturating_add(produced);
        match status {
            TINFLStatus::Done => {
                out.truncate(written);
                return Ok((out, read));
            }
            TINFLStatus::HasMoreOutput if out.len() < LIMIT => out.resize(out.len().saturating_mul(2).min(LIMIT), 0),
            _ => return Err(broken("no whole deflate stream")),
        }
    }
}

// ------------------------------------------------------------------ zipfile

const ZIP: &str = "zipfile/__init__.py";

/// An entry of an archive, as a `ZipInfo`.
#[derive(Debug)]
pub struct Member {
    /// The name in the archive, and up to a null character.
    original: Text,
    name: Text,
    time: u16,
    date: u16,
    system: u8,
    flags: u16,
    method: u16,
    crc: u32,
    packed: u32,
    size: u32,
    attributes: u32,
    header: u64,
    /// Where the next entry or the directory starts.
    end: Cell<u64>,
    extra: Shared<u8>,
    comment: Shared<u8>,
}

#[derive(Debug)]
enum Source {
    File(File),
    Bytes(Vec<u8>),
}

impl Source {
    fn len(&self) -> R<u64> {
        match self {
            Self::File(file) => file.metadata().map(|data| data.len()).map_err(|_| broken("size")),
            Self::Bytes(data) => u64::try_from(data.len()).map_err(|_| broken("size")),
        }
    }

    fn read(&self, at: u64, len: usize) -> R<Vec<u8>> {
        let mut out = vec![0; len];
        match self {
            Self::File(file) => file.read_exact_at(&mut out, at).map_err(|_| broken("truncated"))?,
            Self::Bytes(data) => {
                let at = usize::try_from(at).map_err(|_| broken("position"))?;
                let part = data.get(at..).and_then(|rest| rest.get(..len)).ok_or_else(|| broken("truncated"))?;
                out.copy_from_slice(part);
            }
        }
        Ok(out)
    }
}

/// A `ZipFile` open for reading.
#[derive(Debug)]
pub struct Archive {
    filename: Value,
    source: Source,
    comment: Shared<u8>,
    members: Rc<RefCell<ListItems>>,
    by_name: HashMap<Text, Rc<Obj>>,
    closed: Cell<bool>,
}

/// Little-endian fields taken from the front of a record.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn bytes(&mut self, len: usize) -> R<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(len).ok_or_else(|| broken("truncated"))?;
        self.0 = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> R<[u8; N]> {
        self.bytes(N)?.try_into().map_err(|_| broken("truncated"))
    }

    fn u16(&mut self) -> R<u16> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> R<u32> {
        self.array().map(u32::from_le_bytes)
    }
}

const END: &[u8] = b"PK\x05\x06";
const END_SIZE: usize = 22;
/// Encrypted, patched and strongly encrypted entries, and the flag of names in UTF-8.
const UNREADABLE: u16 = 0x61;
const UTF8_NAME: u16 = 0x800;

/// The characters of code page 437 from 128 on.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

fn entry_name(raw: &[u8], flags: u16) -> R<Text> {
    if raw.is_ascii() || flags & UTF8_NAME != 0 {
        return std::str::from_utf8(raw).map(Text::from).map_err(|_| broken("a name that is not UTF-8"));
    }
    let character = |&byte: &u8| {
        usize::from(byte).checked_sub(128).map_or_else(|| Some(char::from(byte)), |index| CP437.chars().nth(index))
    };
    raw.iter().map(character).collect::<Option<String>>().map(Text::from).ok_or_else(|| broken("name"))
}

const CONSTRUCTOR: library::Frame =
    library::Frame::call(ZIP, "__init__", "self._RealGetContents()", "self._RealGetContents(").after("if mode == 'r':");
const CONTENTS: Frames = &[
    CONSTRUCTOR,
    library::Frame::statement(ZIP, "_RealGetContents", "raise BadZipFile(\"File is not a zip file\")")
        .after("if not endrec:"),
];

/// The record at the end of an archive, its comment and where it is.
fn end_record(source: &Source) -> R<Option<(Vec<u8>, u64)>> {
    let size = source.len()?;
    let Some(last) = size.checked_sub(22) else { return Ok(None) };
    let tail = source.read(last, END_SIZE)?;
    if tail.starts_with(END) && tail.ends_with(b"\0\0") {
        return Ok(Some((tail, last)));
    }
    let start = last.saturating_sub(65_535);
    let tail = source.read(start, usize::try_from(size.saturating_sub(start)).map_err(|_| broken("size"))?)?;
    Ok(memchr::memmem::rfind(&tail, END).and_then(|at| {
        let record = tail.get(at..).filter(|record| record.len() >= END_SIZE)?;
        Some((record.to_vec(), start.saturating_add(u64::try_from(at).ok()?)))
    }))
}

/// Reads the entry of the directory at the front of `fields`.
fn member(fields: &mut Fields, shift: u64) -> R<Member> {
    if fields.array()? != *b"PK\x01\x02" {
        return Err(broken("directory entry"));
    }
    let [_, system, needed, _] = fields.array()?;
    let (flags, method, time, date) = (fields.u16()?, fields.u16()?, fields.u16()?, fields.u16()?);
    let (crc, packed, size) = (fields.u32()?, fields.u32()?, fields.u32()?);
    let (name, extra, comment) = (fields.u16()?, fields.u16()?, fields.u16()?);
    fields.bytes(4)?;
    let (attributes, header) = (fields.u32()?, fields.u32()?);
    let original = entry_name(fields.bytes(name.into())?, flags)?;
    let extra = fields.bytes(extra.into())?;
    let mut rest = Fields(extra);
    while rest.0.len() >= 4 {
        let (kind, len) = (rest.u16()?, rest.u16()?);
        rest.bytes(len.into())?;
        if kind == 0x7075 {
            return Err(broken("a name in Unicode"));
        }
    }
    if needed > 63 || flags & UNREADABLE != 0 || !matches!(method, 0 | 8) || [packed, size, header].contains(&u32::MAX)
    {
        return Err(broken("an entry of a newer format"));
    }
    Ok(Member {
        name: original.split_once('\0').map_or_else(|| original.clone(), |(name, _)| Text::from(name)),
        original,
        time,
        date,
        system,
        flags,
        method,
        crc,
        packed,
        size,
        attributes,
        header: u64::from(header).saturating_add(shift),
        end: Cell::new(0),
        extra: Shared::from(extra),
        comment: Shared::from(fields.bytes(comment.into())?),
    })
}

fn info(value: &Value) -> Option<&Member> {
    match value {
        Value::Obj(object) => match &**object {
            Obj::Member(member) => Some(member),
            _ => None,
        },
        _ => None,
    }
}

impl Archive {
    fn new(source: Source, filename: Value) -> R<Self> {
        let Some((record, at)) = end_record(&source)? else {
            return Err(error(ExcKind::BadZipFile, "File is not a zip file", CONTENTS));
        };
        if let Some(locator) = at.checked_sub(20)
            && source.read(locator, 4)? == b"PK\x06\x07"
        {
            return Err(broken("the 64-bit format"));
        }
        let mut record = Fields(&record);
        record.bytes(12)?;
        let (size, offset, comment) = (record.u32()?, record.u32()?, record.u16()?);
        let comment = Shared::from(record.0.get(..comment.into()).unwrap_or(record.0));
        // Whatever precedes the archive in the file shifts every position in it.
        let directory = at.checked_sub(size.into()).ok_or_else(|| broken("directory"))?;
        let shift = directory.checked_sub(offset.into()).ok_or_else(|| broken("directory"))?;
        let data = source.read(directory, usize::try_from(size).map_err(|_| broken("directory"))?)?;
        let mut fields = Fields(&data);
        let mut members = Vec::new();
        let mut by_name = HashMap::new();
        while !fields.0.is_empty() {
            let member = member(&mut fields, shift)?;
            let name = member.name.clone();
            let object = Rc::new(Obj::Member(Box::new(member)));
            members.push(Value::Obj(object.clone()));
            by_name.insert(name, object);
        }
        let mut order = members.iter().filter_map(info).collect::<Vec<_>>();
        order.sort_by_key(|member| member.header);
        let mut end = directory;
        for member in order.iter().rev() {
            member.end.set(end);
            end = member.header;
        }
        Ok(Self {
            filename,
            source,
            comment,
            members: Rc::new(RefCell::new(members.into())),
            by_name,
            closed: Cell::new(false),
        })
    }

    pub fn close(&self) {
        self.closed.set(true);
    }

    /// The contents of an entry and whether they are intact.
    fn contents(&self, member: &Member) -> R<(Vec<u8>, bool)> {
        let header = self.source.read(member.header, 30)?;
        let mut header = Fields(&header);
        let signature = header.array::<4>()?;
        header.bytes(2)?;
        let (flags, method) = (header.u16()?, header.u16()?);
        header.bytes(16)?;
        let (name, extra) = (header.u16()?, header.u16()?);
        let at = member.header.saturating_add(30);
        let original = entry_name(&self.source.read(at, name.into())?, flags)?;
        let start = at.saturating_add(name.into()).saturating_add(extra.into());
        if signature != *b"PK\x03\x04"
            || method != member.method
            || original != member.original
            || start.saturating_add(member.packed.into()) > member.end.get()
        {
            return Err(broken("an entry that differs from the directory"));
        }
        let size = usize::try_from(member.size).ok().filter(|&size| size <= LIMIT);
        let (Some(size), Ok(packed)) = (size, usize::try_from(member.packed)) else {
            return Err(broken("large entry"));
        };
        let data = self.source.read(start, packed)?;
        let data = if method == 0 { data } else { inflate(&data, size, 0)?.0 };
        if data.len() != size {
            return Err(broken("an entry of another size"));
        }
        let intact = crc32fast::hash(&data) == member.crc;
        Ok((data, intact))
    }

    fn find(&self, name: &Value, frames: Frames) -> R<Rc<Obj>> {
        match name {
            Value::Obj(object) if matches!(&**object, Obj::Member(_)) => Ok(object.clone()),
            Value::Str(text) => self.by_name.get(text).cloned().ok_or_else(|| {
                error(
                    ExcKind::KeyError,
                    format!("There is no item named {} in the archive", name.repr_string()),
                    frames,
                )
            }),
            _ => unsupported("an archive member that is not named by a str"),
        }
    }
}

const GET: library::Frame = library::Frame::lines(
    ZIP,
    "getinfo",
    "raise KeyError(\n'There is no item named %r in the archive' % name)",
    "raise KeyError(\n    'There is no item named %r in the archive' % name)",
);
const OPEN: library::Frame = library::Frame::statement(ZIP, "open", "zinfo = self.getinfo(name)");
const READ: library::Frame = library::Frame::call(ZIP, "read", "with self.open(name, \"r\", pwd) as fp:", "self.open(");

/// The names and contents of all entries of the archive in `data`.
pub fn entries_of(data: Vec<u8>) -> R<Vec<(Text, Vec<u8>)>> {
    let archive = Archive::new(Source::Bytes(data), Value::None)?;
    let members = archive.members.borrow();
    let read = |value: &Value| {
        let member = info(value).ok_or_else(|| broken("entry"))?;
        let (contents, whole) = archive.contents(member)?;
        if whole { Ok((member.name.clone(), contents)) } else { Err(broken("contents")) }
    };
    members.iter().map(read).collect()
}

pub fn method(archive: &Archive, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match name {
        "namelist" | "infolist" | "testzip" | "close" => exact_args::<0>(args, name).map(|_| ())?,
        _ => {}
    }
    match name {
        "namelist" => {
            let members = archive.members.borrow();
            Ok(Value::list(members.iter().filter_map(info).map(|member| Value::Str(member.name.clone())).collect()))
        }
        "infolist" => Ok(Value::List(archive.members.clone())),
        "close" => {
            archive.close();
            Ok(Value::None)
        }
        "__enter__" => unsupported("ZipFile.__enter__"),
        _ if archive.closed.get() && name != "getinfo" => unsupported("a closed archive"),
        "testzip" => {
            for value in archive.members.borrow().iter() {
                if let Some(member) = info(value)
                    && let Some(found) = archive.by_name.get(&member.name)
                    && let Obj::Member(found) = &**found
                    && !archive.contents(found)?.1
                {
                    return Ok(Value::Str(member.name.clone()));
                }
            }
            Ok(Value::None)
        }
        "getinfo" => {
            let [name] = exact_args(args, name)?;
            archive.find(name, &[GET]).map(Value::Obj)
        }
        "read" | "open" => {
            let (max, frames): (usize, Frames) =
                if name == "open" { (2, &[OPEN, GET]) } else { (1, &[READ, OPEN, GET]) };
            arity(args, 1, max, name)?;
            if let Some(mode) = args.get(1)
                && !matches!(mode, Value::Str(mode) if &**mode == "r")
            {
                return unsupported("mode of ZipFile.open()");
            }
            let found = archive.find(arg(args, 0)?, frames)?;
            let Obj::Member(member) = &*found else { return unsupported("archive member") };
            let (data, intact) = archive.contents(member)?;
            if name == "read" {
                return if intact {
                    Ok(Value::Bytes(Shared::from(data.as_slice())))
                } else {
                    Err(error(ExcKind::BadZipFile, bad_crc(&member.name), &[]))
                };
            }
            if !intact {
                return unsupported("reading a damaged archive member");
            }
            Ok(FileObj::in_memory(FileKind::Member, member.name.clone(), true, data))
        }
        _ => unsupported(format!("ZipFile.{name}")),
    }
}

fn bad_crc(name: &str) -> String {
    let mut message = String::from("Bad CRC-32 for file ");
    str_repr(name, &mut message);
    message
}

pub fn attr(archive: &Archive, name: &str) -> Option<Value> {
    Some(match name {
        "filename" => archive.filename.clone(),
        "mode" => Value::str("r"),
        "comment" => Value::Bytes(archive.comment.clone()),
        _ => return None,
    })
}

impl Member {
    fn is_dir(&self) -> bool {
        self.name.ends_with('/')
    }

    pub fn method(&self, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
        no_kw(kw, name)?;
        if name != "is_dir" {
            return unsupported(format!("ZipInfo.{name}"));
        }
        exact_args::<0>(args, name)?;
        Ok(Value::Bool(self.is_dir()))
    }

    pub fn attr(&self, name: &str) -> Option<Value> {
        Some(match name {
            "filename" => Value::Str(self.name.clone()),
            "orig_filename" => Value::Str(self.original.clone()),
            "date_time" => {
                let (time, date) = (i64::from(self.time), i64::from(self.date));
                let parts = [(date >> 9).saturating_add(1980), date >> 5 & 15, date & 31, time >> 11, time >> 5 & 63];
                let seconds = (time & 31).saturating_mul(2);
                Value::tuple(parts.into_iter().chain([seconds]).map(Value::Int).collect())
            }
            "create_system" => Value::Int(self.system.into()),
            "flag_bits" => Value::Int(self.flags.into()),
            "compress_type" => Value::Int(self.method.into()),
            "CRC" => Value::Int(self.crc.into()),
            "compress_size" => Value::Int(self.packed.into()),
            "file_size" => Value::Int(self.size.into()),
            "external_attr" => Value::Int(self.attributes.into()),
            "header_offset" => i64::try_from(self.header).map(Value::Int).ok()?,
            "extra" => Value::Bytes(self.extra.clone()),
            "comment" => Value::Bytes(self.comment.clone()),
            _ => return None,
        })
    }

    pub fn repr_into(&self, out: &mut String) {
        out.push_str("<ZipInfo filename=");
        str_repr(&self.name, out);
        if self.method != 0 {
            out.push_str(" compress_type=deflate");
        }
        let (mode, low) = (self.attributes >> 16, self.attributes & 0xffff);
        if mode != 0 {
            let _ = write!(out, " filemode='{}'", file_mode(mode));
        }
        if low != 0 {
            let _ = write!(out, " external_attr={low:#x}");
        }
        let folder = self.is_dir();
        if !folder || self.size != 0 {
            let _ = write!(out, " file_size={}", self.size);
        }
        if (!folder || self.packed != 0) && (self.method != 0 || self.size != self.packed) {
            let _ = write!(out, " compress_size={}", self.packed);
        }
        out.push('>');
    }
}

/// `stat.filemode`.
pub fn file_mode(mode: u32) -> String {
    let kind = match mode & 0o170_000 {
        0o140_000 => 's',
        0o120_000 => 'l',
        0o100_000 => '-',
        0o060_000 => 'b',
        0o040_000 => 'd',
        0o020_000 => 'c',
        0o010_000 => 'p',
        _ => '?',
    };
    let special = |bit: u32, execute: u32, letter: char| match (mode & bit != 0, mode & execute != 0) {
        (true, true) => letter,
        (true, false) => letter.to_ascii_uppercase(),
        (false, true) => 'x',
        (false, false) => '-',
    };
    let flag = |bit: u32, letter: char| if mode & bit != 0 { letter } else { '-' };
    [
        kind,
        flag(0o400, 'r'),
        flag(0o200, 'w'),
        special(0o4000, 0o100, 's'),
        flag(0o040, 'r'),
        flag(0o020, 'w'),
        special(0o2000, 0o010, 's'),
        flag(0o004, 'r'),
        flag(0o002, 'w'),
        special(0o1000, 0o001, 't'),
    ]
    .into_iter()
    .collect()
}

/// The contents of a file object that `zipfile` or `gzip` reads from its current position on.
pub fn taken(value: &Value, from_start: bool) -> R<Vec<u8>> {
    if let Value::Obj(object) = value
        && let Obj::File(file) = &**object
    {
        let mut file = file.borrow_mut();
        if !file.closed && file.reading && file.binary {
            super::fs::load_rest(&mut file)?;
            let start = if from_start { 0 } else { file.pos };
            let data = file.data.get(start..).ok_or_else(|| broken("position"))?.to_vec();
            // Where the library leaves the file depends on how it reads.
            file.pos = usize::MAX;
            return Ok(data);
        }
    }
    unsupported("reading compressed data from this object")
}

pub fn regular(path: &str, frames: Frames) -> R<File> {
    let file = raised_in(File::open(path).map_err(|error| Interp::os_error(&error, path)), frames)?;
    if file.metadata().is_ok_and(|data| data.is_file()) { Ok(file) } else { Err(broken("no regular file")) }
}

/// `zipfile.ZipFile` and `zipfile.is_zipfile`.
pub fn zipfile_function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let mode = args.get(1).or_else(|| kw.iter().find(|(name, _)| &**name == "mode").map(|(_, mode)| mode));
    if name == "ZipFile" && matches!(mode, Some(Value::Str(mode)) if &**mode != "r") {
        return writer::create(interp, args, kw);
    }
    open_archive(name, &args, &kw)
}

fn open_archive(name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    const MISSING: Frames = &[library::Frame::call(ZIP, "__init__", "self.fp = io.open(file, filemode)", "io.open(")];
    if !kw.is_empty() {
        return unsupported(format!("keyword arguments of zipfile.{name}"));
    }
    let (file, mode) = match args {
        [file] => (file, None),
        [file, mode] if name == "ZipFile" => (file, Some(mode)),
        _ => return unsupported(format!("arguments of zipfile.{name}")),
    };
    if mode.is_some_and(|mode| !matches!(mode, Value::Str(mode) if &**mode == "r")) {
        return unsupported("the mode of an archive");
    }
    let path = match file {
        Value::Str(path) => Some(path.clone()),
        Value::Obj(object) if let Obj::Path(path) = &**object => Some(path.clone()),
        _ => None,
    };
    if name == "is_zipfile" {
        let path = path.ok_or_else(|| broken("is_zipfile() of a file object"))?;
        let Ok(file) = File::open(&*path) else { return Ok(Value::Bool(false)) };
        let source = Source::File(file);
        return match end_record(&source)? {
            None => Ok(Value::Bool(false)),
            // Python also looks at the first entry of the directory.
            Some(_) => Archive::new(source, Value::None).map(|_| Value::Bool(true)),
        };
    }
    let archive = match path {
        Some(path) => Archive::new(Source::File(regular(&path, MISSING)?), Value::Str(path))?,
        None => Archive::new(Source::Bytes(taken(file, true)?), Value::None)?,
    };
    Ok(Value::Obj(Rc::new(Obj::Archive(Box::new(archive)))))
}

// ------------------------------------------------------------------ gzip and zlib

const GZIP: &str = "gzip.py";

/// Where the contents of a gzip member start in `data`, which starts with its header. The
/// error is the first two bytes when they are others.
fn gzip_header(data: &[u8]) -> R<Result<usize, &[u8]>> {
    let mut fields = Fields(data);
    let magic = data.get(..data.len().min(2)).unwrap_or_default();
    if magic != b"\x1f\x8b" {
        return Ok(Err(magic));
    }
    fields.bytes(2)?;
    let [method, flags, ..] = fields.array::<8>()?;
    if method != 8 {
        return Err(broken("method"));
    }
    if flags & 4 != 0 {
        let len = fields.u16()?;
        fields.bytes(len.into())?;
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            let len = memchr::memchr(0, fields.0).ok_or_else(|| broken("truncated"))?;
            fields.bytes(len.saturating_add(1))?;
        }
    }
    if flags & 2 != 0 {
        fields.bytes(2)?;
    }
    Ok(Ok(data.len().saturating_sub(fields.0.len())))
}

/// Decompresses all members of `data`. The error is what `BadGzipFile` says of data in no such
/// format and whether it follows a member.
pub fn gunzip(mut data: &[u8]) -> R<Result<Vec<u8>, (String, bool)>> {
    let mut out = Vec::new();
    let mut first = true;
    while !data.is_empty() {
        let start = match gzip_header(data)? {
            Ok(start) => start,
            Err(magic) => {
                let magic = Value::Bytes(Shared::from(magic)).repr_string();
                return Ok(Err((format!("Not a gzipped file ({magic})"), !first)));
            }
        };
        let body = data.get(start..).unwrap_or_default();
        let (part, used) = inflate(body, body.len().saturating_mul(4), 0)?;
        let mut trailer = Fields(body.get(used..).unwrap_or_default());
        let (crc, size) = (trailer.u32()?, trailer.u32()?);
        if crc != crc32fast::hash(&part) || usize::try_from(size) != Ok(part.len()) {
            return Err(broken("a damaged gzip member"));
        }
        if first {
            out = part;
        } else {
            out.extend_from_slice(&part);
        }
        first = false;
        data = skip_zeros(trailer.0);
    }
    Ok(Ok(out))
}

fn skip_zeros(data: &[u8]) -> &[u8] {
    let zeros = data.iter().take_while(|&&byte| byte == 0).count();
    data.get(zeros..).unwrap_or_default()
}

fn bytes(value: &Value) -> R<&Shared<u8>> {
    match value {
        Value::Bytes(data) => Ok(data),
        _ => unsupported("compressed data that is not bytes"),
    }
}

/// `gzip.open(file, mode, ..., encoding, errors, newline)` and `gzip.GzipFile(file, mode)`.
fn gzip_open(interp: &Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    const FILE: library::Frame = library::Frame::call(
        GZIP,
        "__init__",
        "fileobj = self.myfileobj = builtins.open(filename, mode or 'rb')",
        "builtins.open(",
    );
    const MISSING: Frames =
        &[library::Frame::statement(GZIP, "open", "binary_file = GzipFile(filename, gz_mode, compresslevel)"), FILE];
    let mut take = |index: usize, key: &str| args.get(index).cloned().or_else(|| take_kw(&mut kw, key));
    let file = take(0, "filename").unwrap_or(Value::None);
    let mode = take(1, "mode");
    let mode = match &mode {
        None => "rb",
        Some(Value::Str(mode)) => mode,
        Some(_) => return unsupported("mode of a gzip file"),
    };
    let options = ["encoding", "errors", "newline"].map(|key| take(usize::MAX, key));
    let object = if name == "GzipFile" { take(usize::MAX, "fileobj") } else { None };
    no_kw(&kw, name)?;
    let binary = matches!(mode, "r" | "rb");
    if args.len() > 2 || !binary && (mode != "rt" || name != "open") || binary && options.iter().any(Option::is_some) {
        return unsupported("options of a gzip file");
    }
    let (data, path) = match (&file, object) {
        (Value::None, Some(object)) => (taken(&object, false)?, Text::from("")),
        (Value::Obj(object), None) if matches!(&**object, Obj::File(_)) => (taken(&file, false)?, Text::from("")),
        (_, None) => {
            let path = super::fs::fspath(&file)?;
            let data = raised_in(super::fs::read_file(interp, &path), if name == "open" { MISSING } else { &[FILE] })?;
            (data, Text::from(path))
        }
        _ => return unsupported("a gzip file with a name and an object"),
    };
    let kind = FileKind::Gzip;
    match gunzip(&data)? {
        Ok(data) if binary => Ok(FileObj::in_memory(kind, path, true, data)),
        Ok(data) => super::fs::text_file(kind, path, data, options),
        Err((_, true)) => unsupported("data after a gzip member"),
        Err((message, _)) => {
            let file = FileObj::in_memory(kind, path, binary, Vec::new());
            if let Value::Obj(object) = &file
                && let Obj::File(file) = &**object
            {
                file.borrow_mut().fault = Some(message.into());
            }
            Ok(file)
        }
    }
}

const HEADER: library::Frame =
    library::Frame::statement(GZIP, "_read_gzip_header", "raise BadGzipFile('Not a gzipped file (%r)' % magic)");
const DECOMPRESS: Frames =
    &[library::Frame::call(GZIP, "decompress", "if _read_gzip_header(fp) is None:", "_read_gzip_header("), HEADER];

/// The level of compression that the arguments after the data ask for.
fn level_of(level: Option<&Value>) -> R<u8> {
    match level {
        None | Some(Value::Int(-1)) => Ok(6),
        Some(Value::Int(level @ 1..=9)) => Ok(u8::try_from(*level).unwrap_or(6)),
        _ => unsupported("this level of compression"),
    }
}

/// `gzip.compress`, which has no time unless it is given one.
fn gzip_compress(args: &[Value], mut kw: Kw) -> R<Value> {
    let level = args.get(1).cloned().or_else(|| take_kw(&mut kw, "compresslevel"));
    let time = match take_kw(&mut kw, "mtime") {
        None => 0,
        Some(Value::Int(time)) if let Ok(time) = u32::try_from(time) => time,
        Some(_) => return unsupported("the time of compressed data"),
    };
    no_kw(&kw, "compress")?;
    let ([data] | [data, _]) = args else { return unsupported("the arguments of gzip.compress()") };
    let (data, level) = (bytes(data)?, level_of(level.as_ref())?);
    let mut out = vec![0x1f, 0x8b, 8, 0];
    out.extend(time.to_le_bytes());
    out.extend([
        match level {
            1 => 4,
            9 => 2,
            _ => 0,
        },
        255,
    ]);
    out.extend(super::deflate::compress(data, level));
    out.extend(crc32fast::hash(data).to_le_bytes());
    out.extend(u32::try_from(data.len() & 0xffff_ffff).unwrap_or(0).to_le_bytes());
    Ok(Value::bytes(out))
}

/// `zlib.compress`.
fn zlib_compress(args: &[Value], mut kw: Kw) -> R<Value> {
    let level = args.get(1).cloned().or_else(|| take_kw(&mut kw, "level"));
    no_kw(&kw, "compress")?;
    let ([data] | [data, _]) = args else { return unsupported("the arguments of zlib.compress()") };
    let (data, level) = (bytes(data)?, level_of(level.as_ref())?);
    let mut out = vec![
        0x78,
        match level {
            1 => 0x01,
            2..=5 => 0x5e,
            6 => 0x9c,
            _ => 0xda,
        },
    ];
    out.extend(super::deflate::compress(data, level));
    out.extend(super::deflate::adler(data).to_be_bytes());
    Ok(Value::bytes(out))
}

pub fn gzip_function(interp: &Interp, name: &str, args: &[Value], kw: Kw) -> R<Value> {
    if name == "compress" {
        return gzip_compress(args, kw);
    }
    if name != "decompress" {
        return gzip_open(interp, name, args, kw);
    }
    no_kw(&kw, name)?;
    let [data] = exact_args(args, name)?;
    gunzip(bytes(data)?)?
        .map(|data| Value::Bytes(Shared::from(data.as_slice())))
        .map_err(|(message, _)| error(ExcKind::BadGzipFile, message, DECOMPRESS))
}

pub fn zlib_function(name: &str, args: &[Value], kw: Kw) -> R<Value> {
    if name == "compress" {
        return zlib_compress(args, kw);
    }
    if !kw.is_empty() {
        return unsupported(format!("keyword arguments of zlib.{name}"));
    }
    match (name, args) {
        ("adler32", [data]) => Ok(Value::Int(super::deflate::adler(bytes(data)?).into())),
        ("crc32", [data]) => Ok(Value::Int(crc32fast::hash(bytes(data)?).into())),
        ("crc32", [data, Value::Int(start)]) => {
            let start = u32::try_from(*start).map_err(|_| broken("start of a checksum"))?;
            let mut state = crc32fast::Hasher::new_with_initial(start);
            state.update(bytes(data)?);
            Ok(Value::Int(state.finalize().into()))
        }
        ("decompress", [data]) => {
            let data = bytes(data)?;
            let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER | inflate_flags::TINFL_FLAG_COMPUTE_ADLER32;
            let (out, used) = inflate(data, data.len().saturating_mul(4), flags)?;
            if used != data.len() {
                return Err(broken("data after a zlib stream"));
            }
            Ok(Value::Bytes(Shared::from(out.as_slice())))
        }
        _ => unsupported(format!("arguments of zlib.{name}")),
    }
}
