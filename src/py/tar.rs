//! `tarfile`: reading and extracting archives, compressed with gzip or not at all.
//!
//! An archive is read as a whole when it is opened, and what `extractall()` would create is
//! checked before it creates anything, so that whatever is unusual is left to `CPython`.

use super::archive::{gunzip, regular, taken};
use super::builtins::{Kw, no_kw, take_kw};
use super::extension::{Extension, cast, wrap};
use super::interp::{Ex, Interp, R, unsupported};
use super::library::{Frame, Frames, inside, raised_in};
use super::modules::exact_args;
use super::objects::{FileKind, FileObj, Obj};
use super::shared::{Shared, Text};
use super::value::{ExcKind, Key, ListItems, Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, UNIX_EPOCH};

pub const ATTRS: &[&str] = &[
    "extract",
    "extractall",
    "extractfile",
    "getmember",
    "getmembers",
    "getnames",
    "gid",
    "gname",
    "isdev",
    "isdir",
    "isfile",
    "islnk",
    "isreg",
    "issym",
    "linkname",
    "members",
    "mtime",
    "pax_headers",
    "size",
    "type",
    "uid",
    "uname",
];

const BLOCK: usize = 512;
/// How many headers may describe one member.
const HEADERS: usize = 16;

const FILE: &str = "tarfile.py";
const GZIP_FILE: Frame = Frame::call(
    "gzip.py",
    "__init__",
    "fileobj = self.myfileobj = builtins.open(filename, mode or 'rb')",
    "builtins.open(",
);
const GZIP_OPEN: Frame =
    Frame::statement(FILE, "gzopen", "fileobj = GzipFile(name, mode + \"b\", compresslevel, fileobj, mtime=mtime)");
/// The frames of `open()` for a file that is not there, without and with a named compression.
const ANY_MISSING: Frames =
    &[Frame::statement(FILE, "open", "return func(name, \"r\", fileobj, **kwargs)"), GZIP_OPEN, GZIP_FILE];
const GZIP_MISSING: Frames =
    &[Frame::statement(FILE, "open", "return func(name, filemode, fileobj, **kwargs)"), GZIP_OPEN, GZIP_FILE];

const GET: Frame = Frame::statement(FILE, "getmember", "raise KeyError(\"filename %r not found\" % name)");
const EXTRACT_FILE: Frame = Frame::statement(FILE, "extractfile", "tarinfo = self.getmember(member)");

fn strange(what: &str) -> Ex {
    Ex::Unsupported(format!("a tar archive with {what}"))
}

/// The bytes of a field up to the first null character.
fn text(field: &[u8]) -> R<Text> {
    let end = memchr::memchr(0, field).unwrap_or(field.len());
    let field = field.get(..end).unwrap_or(field);
    std::str::from_utf8(field).map(Text::from).map_err(|_| strange("names that are not UTF-8"))
}

/// A number in octal digits, or in binary after a byte that says so.
fn number(field: &[u8]) -> R<i64> {
    let wrong = |_| strange("an invalid number");
    if let Some((0o200, digits)) = field.split_first() {
        let (high, low) = digits.split_at(digits.len().saturating_sub(8));
        let low = low.iter().fold(0_u64, |sum, &byte| sum << 8 | u64::from(byte));
        return if high.iter().all(|&byte| byte == 0) {
            i64::try_from(low).map_err(wrong)
        } else {
            Err(strange("a huge number"))
        };
    }
    let digits = text(field)?;
    let digits = digits.trim_matches(' ');
    if digits.is_empty() {
        return Ok(0);
    }
    if !digits.bytes().all(|digit| matches!(digit, b'0'..=b'7')) {
        return Err(strange("an invalid number"));
    }
    i64::from_str_radix(digits, 8).map_err(|_| strange("an invalid number"))
}

// ------------------------------------------------------------------ members

/// A member of an archive, as a `TarInfo`.
#[derive(Debug, Clone)]
struct Member {
    name: RefCell<Text>,
    link: Text,
    kind: u8,
    mode: i64,
    uid: i64,
    gid: i64,
    size: usize,
    /// A number of seconds, whole or not.
    time: Value,
    user: Text,
    group: Text,
    /// Where the contents start.
    start: usize,
    headers: Value,
}

impl Member {
    /// The member with this header, whose contents start at `start`.
    fn new(header: &[u8], start: usize) -> R<Self> {
        let field = |from: usize, len: usize| {
            header.get(from..).and_then(|rest| rest.get(..len)).ok_or_else(|| strange("a truncated header"))
        };
        let sum = |bytes: &[u8]| bytes.iter().map(|&byte| i64::from(byte)).sum::<i64>();
        let sum = sum(field(0, 148)?).saturating_add(256).saturating_add(sum(field(156, 356)?));
        if number(field(148, 8)?)? != sum {
            return Err(strange("a wrong checksum"));
        }
        let kind = field(156, 1)?.first().copied().unwrap_or_default();
        let (name, prefix) = (text(field(0, 100)?)?, text(field(345, 155)?)?);
        let name = if prefix.is_empty() || matches!(kind, b'L' | b'K' | b'S') {
            name
        } else {
            Text::from(format!("{prefix}/{name}"))
        };
        Ok(Self {
            name: name.into(),
            link: text(field(157, 100)?)?,
            kind,
            mode: number(field(100, 8)?)?,
            uid: number(field(108, 8)?)?,
            gid: number(field(116, 8)?)?,
            size: usize::try_from(number(field(124, 12)?)?).map_err(|_| strange("a negative size"))?,
            time: Value::Int(number(field(136, 12)?)?),
            user: text(field(265, 32)?)?,
            group: text(field(297, 32)?)?,
            start,
            headers: Value::None,
        })
    }

    const fn is_file(&self) -> bool {
        matches!(self.kind, b'0' | b'\0' | b'7')
    }

    const fn is_dir(&self) -> bool {
        self.kind == b'5'
    }

    const fn is_link(&self) -> bool {
        matches!(self.kind, b'1' | b'2')
    }

    fn name(&self) -> Text {
        self.name.borrow().clone()
    }

    /// Where the next header follows.
    fn end(&self) -> R<usize> {
        let size = if self.is_dir() || self.is_link() { 0 } else { self.size };
        let size = size.checked_next_multiple_of(BLOCK);
        size.and_then(|size| self.start.checked_add(size)).ok_or_else(|| strange("a huge member"))
    }

    fn contents<'a>(&self, data: &'a [u8]) -> R<&'a [u8]> {
        let contents = data.get(self.start..).and_then(|rest| rest.get(..self.size));
        contents.ok_or_else(|| strange("a truncated member"))
    }

    /// Replaces what the records of extended headers name.
    fn apply(&mut self, records: &Records) -> R<()> {
        for (key, value) in records {
            let whole = || value.parse::<i64>().map_err(|_| strange("an unusual number"));
            match key.as_str() {
                "path" => *self.name.borrow_mut() = Text::from(value.trim_end_matches('/')),
                "linkpath" => self.link = Text::from(value.as_str()),
                "uname" => self.user = Text::from(value.as_str()),
                "gname" => self.group = Text::from(value.as_str()),
                "uid" => self.uid = whole()?,
                "gid" => self.gid = whole()?,
                "size" => self.size = usize::try_from(whole()?).map_err(|_| strange("a negative size"))?,
                "mtime" => {
                    let plain = value.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.');
                    let time = value.parse::<f64>().ok().filter(|_| plain);
                    self.time = Value::Float(time.ok_or_else(|| strange("an unusual time"))?);
                }
                _ => {}
            }
        }
        let map = records.iter().map(|(key, value)| (Key(Value::str(key)), Value::str(value)));
        self.headers = Value::dict(map.collect::<Map>());
        Ok(())
    }
}

/// The records of extended headers, in the order in which their keywords first appear.
type Records = Vec<(String, String)>;

/// Adds the records in the contents of an extended header.
fn read_records(mut data: &[u8], records: &mut Records) -> R<()> {
    while data.first().is_some_and(|&byte| byte != 0) {
        let wrong = || strange("an invalid extended header");
        let blank = memchr::memchr(b' ', data).ok_or_else(wrong)?;
        let len = data.get(..blank).and_then(|len| std::str::from_utf8(len).ok()).ok_or_else(wrong)?;
        let len = len.parse::<usize>().map_err(|_| wrong())?;
        let record = data.get(blank.saturating_add(1)..len).ok_or_else(wrong)?;
        let record = std::str::from_utf8(record).map_err(|_| wrong())?;
        let (key, value) = record.strip_suffix('\n').and_then(|record| record.split_once('=')).ok_or_else(wrong)?;
        if key.is_empty() || key == "hdrcharset" || key.starts_with("GNU.sparse") || value.contains('\0') {
            return Err(strange("an unusual extended header"));
        }
        match records.iter_mut().find(|(known, _)| known == key) {
            Some((_, old)) => value.clone_into(old),
            None => records.push((key.to_owned(), value.to_owned())),
        }
        data = data.get(len..).ok_or_else(wrong)?;
    }
    Ok(())
}

/// All members of an archive.
fn read_members(data: &[u8]) -> R<Vec<Member>> {
    let mut members = Vec::new();
    let mut shared = Records::new();
    let mut at = 0_usize;
    while let Some(member) = read_member(data, &mut at, &mut shared)? {
        members.push(member);
    }
    Ok(members)
}

/// The member whose first header is at `at`, which moves behind it.
fn read_member(data: &[u8], at: &mut usize, shared: &mut Records) -> R<Option<Member>> {
    let mut own: Option<Records> = None;
    let (mut name, mut link) = (None, None);
    for count in 0..HEADERS {
        let start = at.saturating_add(BLOCK);
        let header = match data.get(*at..start) {
            Some(header) if header.iter().any(|&byte| byte != 0) => header,
            Some(_) if count == 0 => return Ok(None),
            None if count == 0 && *at == data.len() && *at > 0 => return Ok(None),
            _ => return Err(strange("a truncated header")),
        };
        let mut member = Member::new(header, start)?;
        *at = member.end()?;
        match member.kind {
            b'L' => name = Some(text(member.contents(data)?)?),
            b'K' => link = Some(text(member.contents(data)?)?),
            b'g' if own.is_none() => read_records(member.contents(data)?, shared)?,
            b'x' if own.is_none() => {
                let mut records = shared.clone();
                read_records(member.contents(data)?, &mut records)?;
                own = Some(records);
            }
            b'0' | b'\0' | b'1' | b'2' | b'5' | b'7' => {
                if member.kind == 0 && count == 0 && member.name().ends_with('/') {
                    member.kind = b'5';
                }
                member.apply(shared)?;
                if let Some(own) = &own {
                    member.apply(own)?;
                }
                if name.is_some() && own.is_some() {
                    return Err(strange("two kinds of long names"));
                }
                member.link = link.unwrap_or(member.link);
                member.name = name.map_or(member.name, RefCell::new);
                if member.is_dir() {
                    let name = Text::from(member.name().trim_end_matches('/'));
                    member.name = name.into();
                }
                if member.is_file() {
                    member.contents(data)?;
                }
                *at = member.end()?;
                return if *at <= data.len() { Ok(Some(member)) } else { Err(strange("a truncated member")) };
            }
            _ => return Err(strange("a member of an unusual type")),
        }
    }
    Err(strange("many headers in a row"))
}

impl Extension for Member {
    fn type_name(&self) -> &'static str {
        "tarfile.TarInfo"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "name" | "path" => Value::Str(self.name()),
            "linkname" => Value::Str(self.link.clone()),
            "size" => i64::try_from(self.size).map(Value::Int).map_err(|_| strange("a huge member"))?,
            "mode" => Value::Int(self.mode),
            "mtime" => self.time.clone(),
            "uid" => Value::Int(self.uid),
            "gid" => Value::Int(self.gid),
            "uname" => Value::Str(self.user.clone()),
            "gname" => Value::Str(self.group.clone()),
            "type" => Value::Bytes(Shared::from([self.kind].as_slice())),
            "pax_headers" => self.headers.clone(),
            _ => return Ok(None),
        }))
    }

    fn set_attr(&self, _interp: &mut Interp, name: &str, value: Value) -> R<()> {
        match value {
            Value::Str(value) if name == "name" => *self.name.borrow_mut() = value,
            _ => return unsupported(format!("assigning TarInfo.{name}")),
        }
        Ok(())
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        let is = match name {
            "isfile" | "isreg" => self.is_file(),
            "isdir" => self.is_dir(),
            "issym" => self.kind == b'2',
            "islnk" => self.kind == b'1',
            "isdev" => false,
            _ => return super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        };
        no_kw(&kw, name)?;
        exact_args::<0>(&args, name)?;
        Ok(Value::Bool(is))
    }
}

fn member(value: &Value) -> Option<&Member> {
    if let Value::Obj(object) = value { cast(object) } else { None }
}

// ------------------------------------------------------------------ archives

/// A `TarFile` open for reading.
#[derive(Debug)]
struct Archive {
    /// The absolute path, unless a file object was given.
    name: Option<Value>,
    data: Vec<u8>,
    members: Rc<RefCell<ListItems>>,
    /// The members given out as files, which are of no use once the archive is closed.
    files: RefCell<Vec<Weak<Obj>>>,
    closed: Cell<bool>,
}

impl Archive {
    /// The member with this name, or this member.
    fn find(&self, wanted: &Value, frames: Frames) -> R<Value> {
        let Value::Str(name) = wanted else {
            return if member(wanted).is_some() {
                Ok(wanted.clone())
            } else {
                unsupported("a member that is not named")
            };
        };
        let plain = name.trim_end_matches('/');
        let members = self.members.borrow();
        let found =
            members.iter().rev().find(|value| member(value).is_some_and(|member| **member.name.borrow() == *plain));
        found.cloned().ok_or_else(|| {
            inside(Interp::exc(ExcKind::KeyError, format!("filename {} not found", wanted.repr_string())), frames)
        })
    }

    /// The file that a link leads to.
    fn target(&self, link: &Member) -> R<Value> {
        let name = link.name();
        let folder = name.rsplit_once('/').map_or("", |(folder, _)| folder);
        let wanted = match link.kind {
            b'2' if !folder.is_empty() => super::fs::normpath(&format!("{folder}/{}", link.link)),
            _ => super::fs::normpath(&link.link),
        };
        let members = self.members.borrow();
        let same = |value: &&Value| member(value).is_some_and(|member| super::fs::normpath(&member.name()) == wanted);
        let mut found = members.iter().filter(same);
        match (found.next(), found.next()) {
            (Some(target), None) if member(target).is_some_and(Member::is_file) => Ok(target.clone()),
            _ => unsupported("a link that leads to no file"),
        }
    }

    fn open_member(&self, wanted: &Value) -> R<Value> {
        let mut found = self.find(wanted, &[EXTRACT_FILE, GET])?;
        if let Some(link) = member(&found).filter(|member| member.is_link()) {
            found = self.target(link)?;
        }
        let Some(member) = member(&found).filter(|member| member.is_file()) else { return Ok(Value::None) };
        let file = FileObj::in_memory(FileKind::Tar, member.name(), true, member.contents(&self.data)?.to_vec());
        if let Value::Obj(object) = &file {
            self.files.borrow_mut().push(Rc::downgrade(object));
        }
        Ok(file)
    }

    fn close(&self) {
        self.closed.set(true);
        for file in self.files.borrow_mut().drain(..).filter_map(|file| file.upgrade()) {
            if let Obj::File(file) = &*file {
                file.borrow_mut().closed = true;
            }
        }
    }

    /// `extract(member, path, set_attrs, filter=)` and `extractall(path, members, filter=)`.
    fn extract(&self, interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
        let mut args = args.into_iter();
        let mut take = |key: &str, kw: &mut Kw| args.next().or_else(|| take_kw(kw, key));
        let one = if name == "extract" { take("member", &mut kw) } else { None };
        let folder = take("path", &mut kw);
        let members = if name == "extractall" { take("members", &mut kw) } else { None };
        let filter = take_kw(&mut kw, "filter");
        no_kw(&kw, name)?;
        let plain = match &filter {
            None | Some(Value::None) => true,
            Some(Value::Str(filter)) => &**filter == "data",
            Some(_) => false,
        };
        if args.next().is_some() || !plain {
            return unsupported(format!("options of TarFile.{name}"));
        }
        let folder = folder.map_or_else(|| Ok(".".to_owned()), |folder| super::fs::fspath(&folder))?;
        let members = match (one, members) {
            (Some(one), _) => vec![self.find(&one, &[])?],
            (None, None | Some(Value::None)) if name == "extractall" => self.members.borrow().to_vec(),
            (None, Some(members)) => interp.collect_values(&members)?,
            _ => return unsupported(format!("arguments of TarFile.{name}")),
        };
        let Some(members) = members.iter().map(member).collect::<Option<Vec<_>>>() else {
            return unsupported("extracting what is no member");
        };
        check(&folder, &members)?;
        interp.commit()?;
        for member in &members {
            create(&folder, member, &self.data)?;
        }
        let mut folders = members.into_iter().filter(|member| member.is_dir()).collect::<Vec<_>>();
        folders.sort_by_key(|member| std::cmp::Reverse(member.name()));
        for member in folders {
            let path = super::fs::os_join(&folder, &member.name());
            set_time(&path, &member.time)?;
        }
        Ok(Value::None)
    }
}

/// Refuses members that `CPython` would reject, rename or put elsewhere because of a link.
fn check(folder: &str, members: &[&Member]) -> R<()> {
    let mut links = HashSet::new();
    let mut paths = Vec::new();
    for member in members {
        let name = member.name();
        let path = super::fs::normpath(&name);
        if name.starts_with('/') || name.is_empty() || name.split('/').any(|part| part == "..") || name.contains('\0') {
            return unsupported("extracting a member with an unusual name");
        }
        match member.kind {
            b'1' => return unsupported("extracting a hard link"),
            b'2' => {
                let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
                let target = super::fs::normpath(&super::fs::os_join(parent, &member.link));
                if path == "." || member.link.is_empty() || target.starts_with('/') || target.starts_with("..") {
                    return unsupported("extracting a link that leads out of the folder");
                }
                if !links.insert(path.clone()) {
                    return unsupported("extracting a link twice");
                }
                paths.push((target, false));
            }
            _ => {}
        }
        paths.push((path, member.is_dir()));
    }
    for (path, is_folder) in &paths {
        let ends = path.match_indices('/').map(|(at, _)| at).chain([path.len()]);
        for part in ends.filter_map(|end| path.get(..end)) {
            let whole = part.len() == path.len();
            if links.contains(part) && !whole {
                return unsupported("extracting through a link");
            }
            let Ok(there) = fs::symlink_metadata(super::fs::os_join(folder, part)) else { break };
            if there.is_symlink() || there.is_dir() != (*is_folder || !whole) {
                return unsupported("extracting over something else");
            }
        }
    }
    Ok(())
}

/// Creates a member that was checked.
fn create(folder: &str, member: &Member, data: &[u8]) -> R<()> {
    let path = super::fs::os_join(folder, &member.name());
    let path = path.trim_end_matches('/');
    let failed = |error: std::io::Error| Interp::os_error(&error, path);
    if let Some((parent, _)) = path.rsplit_once('/')
        && !parent.is_empty()
        && !Path::new(parent).exists()
    {
        // A folder that is made first cannot be named by a `.` in it.
        fs::create_dir_all(Path::new(parent).components().collect::<PathBuf>()).map_err(failed)?;
    }
    if member.is_dir() {
        return match fs::create_dir(path) {
            Err(_) if Path::new(path).is_dir() => Ok(()),
            done => done.map_err(failed),
        };
    }
    if member.is_link() {
        return std::os::unix::fs::symlink(super::fs::normpath(&member.link), path).map_err(failed);
    }
    fs::write(path, member.contents(data)?).map_err(failed)?;
    let mode = member.mode & 0o755;
    let mode = if mode & 0o100 == 0 { mode & !0o111 } else { mode } | 0o600;
    let mode = u32::try_from(mode).map_err(|_| strange("an unusual mode"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(failed)?;
    set_time(path, &member.time)
}

/// Sets when the file at `path` was last changed and read.
fn set_time(path: &str, time: &Value) -> R<()> {
    let since = match time {
        Value::Int(seconds) => u64::try_from(*seconds).ok().map(Duration::from_secs),
        Value::Float(seconds) => {
            let whole = |number: f64| Duration::try_from_secs_f64(number).map(|number| number.as_secs()).ok();
            let nanos = whole((seconds.fract() * 1e9).floor()).and_then(|nanos| u32::try_from(nanos).ok());
            whole(seconds.trunc()).zip(nanos).map(|(whole, nanos)| Duration::new(whole, nanos))
        }
        _ => None,
    };
    let time = since.and_then(|since| UNIX_EPOCH.checked_add(since)).ok_or_else(|| strange("an unusual time"))?;
    let times = fs::FileTimes::new().set_accessed(time).set_modified(time);
    let done = fs::File::open(path).and_then(|file| file.set_times(times));
    done.map_err(|error| Interp::os_error(&error, path))
}

impl Extension for Archive {
    fn type_name(&self) -> &'static str {
        "tarfile.TarFile"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "name" => self.name.clone().ok_or_else(|| strange("the name of a file object"))?,
            "mode" => Value::str("r"),
            "closed" => Value::Bool(self.closed.get()),
            "members" => Value::List(self.members.clone()),
            _ => return Ok(None),
        }))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        if self.closed.get() && name != "close" {
            return unsupported("a closed archive");
        }
        if matches!(name, "extract" | "extractall") {
            return self.extract(interp, name, args, kw);
        }
        if matches!(name, "getmember" | "extractfile") {
            no_kw(&kw, name)?;
            let [wanted] = exact_args(&args, name)?;
            return if name == "getmember" { self.find(wanted, &[GET]) } else { self.open_member(wanted) };
        }
        if matches!(name, "getmembers" | "getnames" | "close") {
            no_kw(&kw, name)?;
            exact_args::<0>(&args, name)?;
        }
        match name {
            "getmembers" => Ok(Value::List(self.members.clone())),
            "getnames" => {
                let members = self.members.borrow();
                Ok(Value::list(members.iter().filter_map(member).map(|member| Value::Str(member.name())).collect()))
            }
            "close" => {
                self.close();
                Ok(Value::None)
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }

    fn iterate(&self, interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        if self.closed.get() {
            return unsupported("a closed archive");
        }
        interp.iter_value(&Value::List(self.members.clone()))
    }

    fn enter(&self) -> R<()> {
        if self.closed.get() { unsupported("a closed archive") } else { Ok(()) }
    }

    fn leave(&self, _interp: &mut Interp, _failed: bool) -> R<()> {
        self.close();
        Ok(())
    }
}

/// `tarfile.open(name, mode, fileobj)`, `tarfile.TarFile` and `tarfile.is_tarfile`.
pub fn function(name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let mut take =
        |key: &str| args.next().or_else(|| take_kw(&mut kw, key)).filter(|value| !matches!(value, Value::None));
    let (path, mode, file) = (take("name"), take("mode"), take("fileobj"));
    if name != "open" || args.next().is_some() || !kw.is_empty() {
        return unsupported(format!("arguments of tarfile.{name}"));
    }
    let mode = match &mode {
        None => "r",
        Some(Value::Str(mode)) => mode,
        Some(_) => return unsupported("mode of an archive"),
    };
    let zipped = match mode {
        "r" | "r:*" => None,
        "r:gz" => Some(true),
        "r:" | "r:tar" => Some(false),
        _ => return unsupported("mode of an archive"),
    };
    let path = path.map(|path| super::fs::fspath(&path)).transpose()?;
    let data = match (&path, &file) {
        (_, Some(file)) => taken(file, false)?,
        (Some(path), None) => {
            let frames = match zipped {
                None => ANY_MISSING,
                Some(true) => GZIP_MISSING,
                Some(false) => return unsupported("a file that must not be compressed"),
            };
            let mut data = Vec::new();
            let read = regular(path, frames)?.read_to_end(&mut data);
            raised_in(read.map_err(|error| Interp::os_error(&error, path)), &[])?;
            data
        }
        (None, None) => return unsupported("an archive from nowhere"),
    };
    let data = match (data.starts_with(b"\x1f\x8b"), zipped) {
        (true, None | Some(true)) => gunzip(&data)?.map_err(|_| strange("data after it"))?,
        (false, None | Some(false)) => data,
        _ => return Err(strange("another compression")),
    };
    let members = read_members(&data)?.into_iter().map(wrap).collect::<Vec<_>>();
    Ok(wrap(Archive {
        name: path.map(|path| super::fs::abspath(path).map(|path| Value::str(&path))).transpose()?,
        data,
        members: Rc::new(RefCell::new(members.into())),
        files: RefCell::default(),
        closed: Cell::new(false),
    }))
}
