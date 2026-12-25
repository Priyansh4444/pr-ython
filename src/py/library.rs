//! Traceback frames of library functions `CPython` writes in Python. Where each statement
//! stands is read from the installed library itself, so a frame is shown only when that
//! library has exactly the statement recorded here.

use super::interp::{Ex, R};
use super::value::ExcKind;
use memchr::memmem;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The statement a library function was executing when an exception passed through it.
#[derive(Debug)]
pub struct Frame {
    file: &'static str,
    function: &'static str,
    /// The line before the statement, when the function has the statement more than once.
    before: &'static str,
    /// The statement's lines, without indentation.
    statement: &'static str,
    shown: Shown,
}

/// How a traceback shows the statement.
#[derive(Debug)]
enum Shown {
    /// Only where it is: the module is part of the interpreter, which does not know its source.
    Frozen,
    Statement,
    /// With marks under the call that starts with this text.
    Call(&'static str),
    /// As these lines, for a statement of several lines.
    Lines(&'static str),
}

/// Frames from the function the program called to the one that raised.
pub type Frames = &'static [Frame];

/// What is known of the library frames of an exception.
#[derive(Clone, Copy, Debug, Default)]
pub enum Trace {
    /// It did not pass through a library function written in Python.
    #[default]
    None,
    /// It was just raised in these frames, and is still inside the library.
    Inside(Frames),
    /// It left the library through these frames.
    Known(Frames),
    /// It has library frames that pr-ython does not know.
    Unknown,
}

impl Trace {
    /// The exception leaves a library function.
    pub const fn leave(self) -> Self {
        match self {
            Self::Inside(frames) => Self::Known(frames),
            _ => Self::Unknown,
        }
    }

    /// The frames to show, or `None` when they are unknown.
    pub const fn frames(self) -> Option<Frames> {
        match self {
            Self::None => Some(&[]),
            Self::Inside(frames) | Self::Known(frames) => Some(frames),
            Self::Unknown => None,
        }
    }
}

/// Records that an `OSError` in `result` was raised in `frames`.
pub fn raised_in<T>(result: R<T>, frames: Frames) -> R<T> {
    if let Err(Ex::Py(exc)) = &result
        && exc.exact
        && std::iter::successors(Some(exc.kind), |kind| kind.parent()).any(|kind| kind == ExcKind::OSError)
        && !frames.is_empty()
    {
        exc.library.set(Trace::Inside(frames));
    }
    result
}

/// `error` as just raised in `frames`.
pub fn inside(error: Ex, frames: Frames) -> Ex {
    if let Ex::Py(exc) = &error {
        exc.library.set(if frames.is_empty() { Trace::Unknown } else { Trace::Inside(frames) });
    }
    error
}

const PATHLIB: &str = "pathlib/__init__.py";
const SUBPROCESS: &str = "subprocess.py";
const JSON: &str = "json/__init__.py";
/// Pillow's module, which is among the installed packages.
pub const IMAGE: &str = "PIL/Image.py";
const DECODER: &str = "json/decoder.py";

const fn path(function: &'static str, statement: &'static str, shown: Shown) -> Frame {
    Frame { file: PATHLIB, function, before: "", statement, shown }
}

const IO_OPEN: Frame =
    path("open", "return io.open(self, mode, buffering, encoding, errors, newline)", Shown::Call("io.open("));

/// `os.makedirs` failing for a directory that this many others are in.
pub fn makedirs(others: usize) -> Frames {
    const DEEPEST: usize = 64;
    const fn frame(statement: &'static str) -> Frame {
        Frame { file: "os.py", function: "makedirs", before: "", statement, shown: Shown::Frozen }
    }
    const FRAMES: &[Frame] = &{
        let mut frames = [const { frame("makedirs(head, exist_ok=exist_ok)") }; DEEPEST];
        if let Some(last) = frames.last_mut() {
            *last = frame("mkdir(name, mode)");
        }
        frames
    };
    // None are known for more.
    let first = DEEPEST.checked_sub(others.saturating_add(1));
    first.and_then(|first| FRAMES.get(first..)).unwrap_or_default()
}

/// `Path.NAME` failing in the one system call it makes.
pub fn path_call(name: &str) -> Frames {
    const OPEN: Frames = &[IO_OPEN];
    const READ_TEXT: Frames = &[
        path(
            "read_text",
            "with self.open(mode='r', encoding=encoding, errors=errors, newline=newline) as f:",
            Shown::Call("self.open("),
        ),
        IO_OPEN,
    ];
    const WRITE_TEXT: Frames = &[
        path(
            "write_text",
            "with self.open(mode='w', encoding=encoding, errors=errors, newline=newline) as f:",
            Shown::Call("self.open("),
        ),
        IO_OPEN,
    ];
    const READ_BYTES: Frames =
        &[path("read_bytes", "with self.open(mode='rb', buffering=0) as f:", Shown::Call("self.open(")), IO_OPEN];
    const WRITE_BYTES: Frames =
        &[path("write_bytes", "with self.open(mode='wb') as f:", Shown::Call("self.open(")), IO_OPEN];
    const ITERDIR: Frames = &[path("iterdir", "with os.scandir(root_dir) as scandir_it:", Shown::Call("os.scandir("))];
    const STAT: Frames =
        &[path("stat", "return os.stat(self, follow_symlinks=follow_symlinks)", Shown::Call("os.stat("))];
    const LSTAT: Frames = &[path("lstat", "return os.lstat(self)", Shown::Call("os.lstat("))];
    const UNLINK: Frames = &[path("unlink", "os.unlink(self)", Shown::Call("os.unlink("))];
    const RMDIR: Frames = &[path("rmdir", "os.rmdir(self)", Shown::Call("os.rmdir("))];
    const RENAME: Frames = &[path("rename", "os.rename(self, target)", Shown::Call("os.rename("))];
    const REPLACE: Frames = &[path("replace", "os.replace(self, target)", Shown::Call("os.replace("))];
    const MKDIR: Frames = &[path("mkdir", "os.mkdir(self, mode)", Shown::Call("os.mkdir("))];
    const TOUCH: Frames = &[path("touch", "fd = os.open(self, flags, mode)", Shown::Statement)];
    const SYMLINK: Frames =
        &[path("symlink_to", "os.symlink(target, self, target_is_directory)", Shown::Call("os.symlink("))];
    match name {
        "open" => OPEN,
        "read_text" => READ_TEXT,
        "write_text" => WRITE_TEXT,
        "read_bytes" => READ_BYTES,
        "write_bytes" => WRITE_BYTES,
        "iterdir" => ITERDIR,
        "stat" => STAT,
        "lstat" => LSTAT,
        "unlink" => UNLINK,
        "rmdir" => RMDIR,
        "rename" => RENAME,
        "replace" => REPLACE,
        "mkdir" => MKDIR,
        "touch" => TOUCH,
        "symlink_to" => SYMLINK,
        _ => &[],
    }
}

const RUN: Frame = Frame {
    file: SUBPROCESS,
    function: "run",
    before: "",
    statement: "with Popen(*popenargs, **kwargs) as process:",
    shown: Shown::Call("Popen("),
};
const POPEN: Frame = Frame {
    file: SUBPROCESS,
    function: "__init__",
    before: "",
    statement: "self._execute_child(args, executable, preexec_fn, close_fds,
pass_fds, cwd, env,
startupinfo, creationflags, shell,
p2cread, p2cwrite,
c2pread, c2pwrite,
errread, errwrite,
restore_signals,
gid, gids, uid, umask,
start_new_session, process_group)",
    shown: Shown::Lines(
        "self._execute_child(args, executable, preexec_fn, close_fds,
~~~~~~~~~~~~~~~~~~~^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
                    pass_fds, cwd, env,
                    ^^^^^^^^^^^^^^^^^^^
...<5 lines>...
                    gid, gids, uid, umask,
                    ^^^^^^^^^^^^^^^^^^^^^^
                    start_new_session, process_group)
                    ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^",
    ),
};
const EXECUTE: Frame = Frame {
    file: SUBPROCESS,
    function: "_execute_child",
    before: "",
    statement: "raise child_exception_type(errno_num, err_msg, err_filename)",
    shown: Shown::Statement,
};

const CHECK_OUTPUT: Frame = Frame {
    file: SUBPROCESS,
    function: "check_output",
    before: "",
    statement: "return run(*popenargs, stdout=PIPE, timeout=timeout, check=True,
**kwargs).stdout",
    shown: Shown::Lines(
        "return run(*popenargs, stdout=PIPE, timeout=timeout, check=True,
       ~~~^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
           **kwargs).stdout
           ^^^^^^^^^",
    ),
};
const CHECK_CALL: Frame = Frame {
    file: SUBPROCESS,
    function: "check_call",
    before: "",
    statement: "retcode = call(*popenargs, **kwargs)",
    shown: Shown::Statement,
};

/// `subprocess.FUNCTION` when the program could not be started.
pub fn spawn(function: &str) -> Frames {
    const CALL: Frame = Frame {
        file: SUBPROCESS,
        function: "call",
        before: "",
        statement: "with Popen(*popenargs, **kwargs) as p:",
        shown: Shown::Call("Popen("),
    };
    match function {
        "Popen" => &[POPEN, EXECUTE],
        "run" => &[RUN, POPEN, EXECUTE],
        "check_output" => &[CHECK_OUTPUT, RUN, POPEN, EXECUTE],
        "call" => &[CALL, POPEN, EXECUTE],
        "check_call" => &[CHECK_CALL, CALL, POPEN, EXECUTE],
        _ => &[],
    }
}

/// `subprocess.FUNCTION` when the program reported failure.
pub fn failed(function: &str) -> Frames {
    const RAISE: Frame = Frame {
        file: SUBPROCESS,
        function: "run",
        before: "",
        statement: "raise CalledProcessError(retcode, process.args,
output=stdout, stderr=stderr)",
        shown: Shown::Lines(
            "raise CalledProcessError(retcode, process.args,
                         output=stdout, stderr=stderr)",
        ),
    };
    const RAISE_CALL: Frame = Frame {
        file: SUBPROCESS,
        function: "check_call",
        before: "",
        statement: "raise CalledProcessError(retcode, cmd)",
        shown: Shown::Statement,
    };
    match function {
        "run" => &[RAISE],
        "check_output" => &[CHECK_OUTPUT, RAISE],
        "check_call" => &[RAISE_CALL],
        _ => &[],
    }
}

const REQUEST: &str = "urllib/request.py";
const CLIENT: &str = "http/client.py";
const SOCKET: &str = "socket.py";

const fn within(file: &'static str, function: &'static str, statement: &'static str, shown: Shown) -> Frame {
    Frame { file, function, before: "", statement, shown }
}

const URLOPEN: Frame =
    within(REQUEST, "urlopen", "return opener.open(url, data, timeout)", Shown::Call("opener.open("));
const CALL_CHAIN: Frame = within(REQUEST, "_call_chain", "result = func(*args)", Shown::Statement);

/// `urllib.request.urlopen` when the server's first answer is an error.
pub const PAGE_ERROR: Frames = &[
    URLOPEN,
    within(REQUEST, "open", "response = meth(req, response)", Shown::Statement),
    within(
        REQUEST,
        "http_response",
        "response = self.parent.error(\n'http', request, response, code, msg, hdrs)",
        Shown::Lines("response = self.parent.error(\n    'http', request, response, code, msg, hdrs)"),
    ),
    within(REQUEST, "error", "return self._call_chain(*args)", Shown::Call("self._call_chain(")),
    CALL_CHAIN,
    within(REQUEST, "http_error_default", "raise HTTPError(req.full_url, code, msg, hdrs, fp)", Shown::Statement),
];

/// `urllib.request.urlopen` when it cannot connect, over TLS or not.
pub const fn no_connection(secure: bool) -> Frames {
    const OPEN: Frame = within(REQUEST, "open", "response = self._open(req, data)", Shown::Statement);
    const DISPATCH: Frame = within(
        REQUEST,
        "_open",
        "result = self._call_chain(self.handle_open, protocol, protocol +\n'_open', req)",
        Shown::Lines(
            "result = self._call_chain(self.handle_open, protocol, protocol +
                          '_open', req)",
        ),
    );
    const HTTP_OPEN: Frame = within(
        REQUEST,
        "http_open",
        "return self.do_open(http.client.HTTPConnection, req)",
        Shown::Call("self.do_open("),
    );
    const HTTPS_OPEN: Frame = within(
        REQUEST,
        "https_open",
        "return self.do_open(http.client.HTTPSConnection, req,\ncontext=self._context)",
        Shown::Lines(
            "return self.do_open(http.client.HTTPSConnection, req,
       ~~~~~~~~~~~~^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
                    context=self._context)
                    ^^^^^^^^^^^^^^^^^^^^^^",
        ),
    );
    const RAISE: Frame = within(REQUEST, "do_open", "raise URLError(err)", Shown::Statement);
    if secure {
        &[URLOPEN, OPEN, DISPATCH, CALL_CHAIN, HTTPS_OPEN, RAISE]
    } else {
        &[URLOPEN, OPEN, DISPATCH, CALL_CHAIN, HTTP_OPEN, RAISE]
    }
}

/// Where that connection fails: at the server's name or at its address.
pub const fn connecting(secure: bool, named: bool) -> Frames {
    const START: Frame = within(
        REQUEST,
        "do_open",
        "h.request(req.get_method(), req.selector, req.data, headers,
encode_chunked=req.has_header('Transfer-encoding'))",
        Shown::Lines(
            "h.request(req.get_method(), req.selector, req.data, headers,
~~~~~~~~~^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
          encode_chunked=req.has_header('Transfer-encoding'))
          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^",
        ),
    );
    const ASK: Frame = within(
        CLIENT,
        "request",
        "self._send_request(method, url, body, headers, encode_chunked)",
        Shown::Call("self._send_request("),
    );
    const SEND_REQUEST: Frame = within(
        CLIENT,
        "_send_request",
        "self.endheaders(body, encode_chunked=encode_chunked)",
        Shown::Call("self.endheaders("),
    );
    const END_HEADERS: Frame = within(
        CLIENT,
        "endheaders",
        "self._send_output(message_body, encode_chunked=encode_chunked)",
        Shown::Call("self._send_output("),
    );
    const SEND_OUTPUT: Frame = within(CLIENT, "_send_output", "self.send(msg)", Shown::Call("self.send("));
    const SEND: Frame = within(CLIENT, "send", "self.connect()", Shown::Call("self.connect("));
    const SECURE: Frame = within(CLIENT, "connect", "super().connect()", Shown::Call("super().connect("));
    const CONNECT: Frame = within(
        CLIENT,
        "connect",
        "self.sock = self._create_connection(\n(self.host,self.port), self.timeout, self.source_address)",
        Shown::Lines(
            "self.sock = self._create_connection(
            ~~~~~~~~~~~~~~~~~~~~~~~^
    (self.host,self.port), self.timeout, self.source_address)
    ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^",
        ),
    );
    const RAISE: Frame = within(SOCKET, "create_connection", "raise exceptions[0]", Shown::Statement);
    const REACH: Frame = within(SOCKET, "create_connection", "sock.connect(sa)", Shown::Call("sock.connect("));
    const NAME: Frame = within(
        SOCKET,
        "create_connection",
        "for res in getaddrinfo(host, port, 0, SOCK_STREAM):",
        Shown::Call("getaddrinfo("),
    );
    const LOOK_UP: Frame = within(
        SOCKET,
        "getaddrinfo",
        "for res in _socket.getaddrinfo(host, port, family, type, proto, flags):",
        Shown::Call("_socket.getaddrinfo("),
    );
    match (secure, named) {
        (false, true) => &[START, ASK, SEND_REQUEST, END_HEADERS, SEND_OUTPUT, SEND, CONNECT, RAISE, REACH],
        (true, true) => &[START, ASK, SEND_REQUEST, END_HEADERS, SEND_OUTPUT, SEND, SECURE, CONNECT, RAISE, REACH],
        (false, false) => &[START, ASK, SEND_REQUEST, END_HEADERS, SEND_OUTPUT, SEND, CONNECT, NAME, LOOK_UP],
        (true, false) => &[START, ASK, SEND_REQUEST, END_HEADERS, SEND_OUTPUT, SEND, SECURE, CONNECT, NAME, LOOK_UP],
    }
}

const LOADS: Frame = Frame {
    file: JSON,
    function: "loads",
    before: "",
    statement: "return _default_decoder.decode(s)",
    shown: Shown::Call("_default_decoder.decode("),
};
const DECODE: Frame = Frame {
    file: DECODER,
    function: "decode",
    before: "",
    statement: "obj, end = self.raw_decode(s, idx=_w(s, 0).end())",
    shown: Shown::Call("self.raw_decode("),
};

/// The function of `json` that a program called, each of which calls the next.
#[derive(Clone, Copy)]
pub enum JsonEntry {
    Load,
    Loads,
    Decode,
    RawDecode,
}

/// `json` failing with `message` in a call of `entry`.
pub fn json_decode(message: &str, entry: JsonEntry) -> Trace {
    const LOAD: Frame = Frame {
        file: JSON,
        function: "load",
        before: "",
        statement: "return loads(fp.read(),
cls=cls, object_hook=object_hook,
parse_float=parse_float, parse_int=parse_int,
parse_constant=parse_constant, object_pairs_hook=object_pairs_hook,
array_hook=array_hook, **kw)",
        shown: Shown::Lines(
            "return loads(fp.read(),
    cls=cls, object_hook=object_hook,
    parse_float=parse_float, parse_int=parse_int,
    parse_constant=parse_constant, object_pairs_hook=object_pairs_hook,
    array_hook=array_hook, **kw)",
        ),
    };
    const EXTRA: Frame = Frame {
        file: DECODER,
        function: "decode",
        before: "",
        statement: "raise JSONDecodeError(\"Extra data\", s, end)",
        shown: Shown::Statement,
    };
    const VALUE: Frame = Frame {
        file: DECODER,
        function: "raw_decode",
        before: "",
        statement: "raise JSONDecodeError(\"Expecting value\", s, err.value) from None",
        shown: Shown::Statement,
    };
    const SCAN: Frame = Frame {
        file: DECODER,
        function: "raw_decode",
        before: "",
        statement: "obj, end = self.scan_once(s, idx)",
        shown: Shown::Call("self.scan_once("),
    };
    let frames: Frames = match message {
        "Extra data" => &[LOAD, LOADS, EXTRA],
        "Expecting value" => &[LOAD, LOADS, DECODE, VALUE],
        _ if message.starts_with("Unexpected UTF-8 BOM") => return Trace::Unknown,
        _ => &[LOAD, LOADS, DECODE, SCAN],
    };
    let inside = match (entry, frames) {
        (JsonEntry::Loads, [_, inside @ ..])
        | (JsonEntry::Decode, [_, _, inside @ ..])
        | (JsonEntry::RawDecode, [_, _, _, inside @ ..]) => inside,
        _ => frames,
    };
    Trace::Inside(inside)
}

/// Where the parenthesis that closes a call is in the text after the one that opens it.
fn closing_parenthesis(text: &str) -> Option<usize> {
    let mut depth = 0_u32;
    text.bytes().position(|byte| match byte {
        b'(' => {
            depth = depth.saturating_add(1);
            false
        }
        b')' if depth == 0 => true,
        b')' => {
            depth = depth.saturating_sub(1);
            false
        }
        _ => false,
    })
}

impl Frame {
    /// A frame whose whole statement failed, which is shown without marks.
    pub const fn statement(file: &'static str, function: &'static str, statement: &'static str) -> Self {
        Self { file, function, before: "", statement, shown: Shown::Statement }
    }

    /// A frame with marks under the call that starts with `call`.
    pub const fn call(file: &'static str, function: &'static str, statement: &'static str, call: &'static str) -> Self {
        Self { file, function, before: "", statement, shown: Shown::Call(call) }
    }

    /// The frame of the copy of its statement that follows the line `before`.
    pub const fn after(self, before: &'static str) -> Self {
        Self { before, ..self }
    }

    /// A frame in a module that is part of the interpreter.
    pub const fn frozen(file: &'static str, function: &'static str, statement: &'static str) -> Self {
        Self { file, function, before: "", statement, shown: Shown::Frozen }
    }

    /// A frame that is shown as `lines`.
    pub const fn lines(
        file: &'static str,
        function: &'static str,
        statement: &'static str,
        lines: &'static str,
    ) -> Self {
        Self { file, function, before: "", statement, shown: Shown::Lines(lines) }
    }

    /// Whether the first argument of the function of this frame names the file it opens.
    pub fn opens(&self) -> bool {
        self.file == IMAGE && self.function == "open"
    }

    /// The name by which the function of this frame is called.
    pub fn called(&self) -> &'static str {
        match (self.function, self.file) {
            ("__init__", "zipfile/__init__.py") => "ZipFile",
            ("__init__", "gzip.py") => "GzipFile",
            ("__init__", SUBPROCESS) => "Popen",
            ("XML", "xml/etree/ElementTree.py") => "fromstring",
            _ => self.function,
        }
    }

    /// The line where the only copy of this statement in this function starts.
    fn locate(&self, source: &str) -> Option<usize> {
        let statement = Vec::from_iter(self.statement.lines());
        let definition = format!("def {}(", self.function);
        let mut found = None;
        for start in memmem::find_iter(source.as_bytes(), &definition) {
            let (above, function) = source.split_at_checked(start)?;
            let indent = above.rsplit('\n').next()?;
            if !indent.trim().is_empty() {
                continue;
            }
            // Functions inside this one are indented further.
            let is_next = |line: &str| {
                line.trim_start().starts_with("def ")
                    && line.len().saturating_sub(line.trim_start().len()) <= indent.len()
            };
            let line = memchr::memchr_iter(b'\n', above.as_bytes()).count().saturating_add(1);
            let mut lines = function.lines();
            let body = lines.next().into_iter().chain(lines.take_while(|line| !is_next(line))).map(str::trim);
            let mut before = "";
            for (index, window) in Vec::from_iter(body).windows(statement.len()).enumerate() {
                let preceded = self.before.is_empty() || self.before == before;
                before = window.first().copied().unwrap_or_default();
                if preceded && window == statement && found.replace(line.saturating_add(index)).is_some() {
                    return None;
                }
            }
        }
        found
    }

    fn show(&self, library: &Path) -> Option<String> {
        let mut out = String::new();
        let file = match self.file {
            IMAGE => packages(library).iter().map(|packages| packages.join(IMAGE)).find(|file| file.is_file())?,
            file => library.join(file),
        };
        let line = self.locate(&std::fs::read_to_string(&file).ok()?)?;
        let statement = self.statement;
        if matches!(self.shown, Shown::Frozen) {
            let module = self.file.strip_suffix(".py")?.replace('/', ".");
            return Some(format!("  File \"<frozen {module}>\", line {line}, in {}\n", self.function));
        }
        writeln!(out, "  File \"{}\", line {line}, in {}", file.to_str()?, self.function).ok()?;
        match self.shown {
            Shown::Frozen => {}
            Shown::Statement => writeln!(out, "    {statement}").ok()?,
            Shown::Call(call) => {
                let (before, rest) = statement.split_once(call)?;
                let function = call.len().saturating_sub(1);
                let arguments = closing_parenthesis(rest)?.saturating_add(2);
                writeln!(out, "    {statement}").ok()?;
                writeln!(out, "    {:1$}{2:~<3$}{2:^<4$}", "", before.len(), "", function, arguments).ok()?;
            }
            Shown::Lines(lines) => {
                for line in lines.lines() {
                    writeln!(out, "    {line}").ok()?;
                }
            }
        }
        Some(out)
    }
}

/// The library directory of the `CPython` 3.15 that `interpreter` runs, as its tracebacks
/// name it.
pub fn directory(interpreter: &Path) -> Option<PathBuf> {
    let program = std::fs::canonicalize(interpreter).ok()?;
    let name = program.file_name().filter(|name| *name == "python3.15")?;
    let library = program.parent()?.parent()?.join("lib").join(name);
    library.join("os.py").is_file().then_some(library)
}

/// The directories in which the `CPython` with this library directory finds installed packages, in
/// the order it searches them. Programs in virtual environments do not run natively.
pub fn packages(library: &Path) -> Vec<PathBuf> {
    let user = std::env::home_dir().map(|home| home.join(".local/lib/python3.15"));
    user.iter().map(PathBuf::as_path).chain([library]).map(|directory| directory.join("site-packages")).collect()
}

/// `frames` as a traceback shows them, or `None` when the library has other code.
pub fn format(frames: Frames, library: Option<&Path>) -> Option<String> {
    let mut out = String::new();
    let shown = frames.iter().map(|frame| frame.show(library?)).collect::<Option<Vec<_>>>()?;
    for same in shown.chunk_by(PartialEq::eq) {
        out.extend(same.iter().take(3).map(String::as_str));
        if let Some(more) = same.len().checked_sub(3).filter(|more| *more > 0) {
            writeln!(out, "  [Previous line repeated {more} more time{}]", if more == 1 { "" } else { "s" }).ok()?;
        }
    }
    Some(out)
}
