//! The `sqlite3` module, on the same `SQLite` library that `CPython` builds in.
//!
//! When transactions start and end, what is reset when, and every message are ported from
//! `CPython`'s `Modules/_sqlite`. Functions, collations, adapters and converters written in
//! Python hand the program to `CPython`.

mod engine;

use super::builtins::{Kw, arity, no_kw, take_kw};
use super::extension::{Extension, cast, wrap};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::Obj;
use super::shared::Text;
use super::value::{ExcKind, ExcObj, Value};
use engine::{Cell as Field, Database, Failure, Statement, c_string};
use num_traits::AsPrimitive;
use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::rc::{Rc, Weak};

/// The names of what the objects here have.
pub const ATTRS: &[&str] = &[
    "arraysize",
    "commit",
    "connection",
    "cursor",
    "description",
    "execute",
    "executemany",
    "executescript",
    "fetchall",
    "fetchmany",
    "fetchone",
    "in_transaction",
    "interrupt",
    "isolation_level",
    "lastrowid",
    "rollback",
    "row_factory",
    "rowcount",
    "sqlite_errorcode",
    "sqlite_errorname",
    "text_factory",
    "total_changes",
];

/// How many compiled statements a connection keeps, `cached_statements`' default.
const CACHED: usize = 128;

/// A compiled statement with its text, by which it is found again.
#[derive(Debug)]
struct Prepared {
    sql: Text,
    /// `None` for text without a statement.
    statement: Option<Statement>,
    /// Whether it is an `INSERT`, `UPDATE`, `DELETE` or `REPLACE`, which open a transaction.
    changes_rows: bool,
    kind: Kind,
}

/// What running a statement can change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Reads,
    /// The database it belongs to.
    Writes,
    /// Any file, as `ATTACH` and `VACUUM INTO` do.
    Reaches,
}

#[derive(Debug)]
pub struct Connection {
    database: RefCell<Option<Database>>,
    /// Compiled statements that no cursor uses, the last used one at the end.
    idle: RefCell<Vec<Prepared>>,
    cursors: RefCell<Vec<Weak<Obj>>>,
    /// Whether changes reach a file, and the program can then no longer go to `CPython`.
    durable: Cell<bool>,
    isolation: Cell<Option<&'static CStr>>,
    row_factory: RefCell<Value>,
    text_factory: RefCell<Value>,
}

#[derive(Debug)]
pub struct Cursor {
    connection: Rc<Obj>,
    /// The statement whose current row is the next to hand out.
    running: RefCell<Option<Prepared>>,
    description: RefCell<Value>,
    row_factory: RefCell<Value>,
    last_rowid: Cell<Option<i64>>,
    row_count: Cell<i64>,
    array_size: Cell<u32>,
    closed: Cell<bool>,
    /// Whether it is in use, and Python code called meanwhile must not use it.
    locked: Cell<bool>,
}

/// `sqlite3.Row`.
#[derive(Debug)]
struct Row {
    values: Value,
    description: Value,
}

// ------------------------------------------------------------------ errors

fn programming(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::SqliteProgramming, message)
}

/// The exception for an error of the library, as `get_exception_class` chooses it.
fn library_error(failure: Option<Failure>) -> Ex {
    use libsqlite3_sys as sys;
    let Some(Failure { code, extended, message }) = failure else {
        return Ex::Unsupported("an SQLite error without a code".into());
    };
    let kind = match code {
        sys::SQLITE_INTERNAL | sys::SQLITE_NOTFOUND => ExcKind::SqliteInternal,
        sys::SQLITE_ERROR
        | sys::SQLITE_PERM
        | sys::SQLITE_ABORT
        | sys::SQLITE_BUSY
        | sys::SQLITE_LOCKED
        | sys::SQLITE_READONLY
        | sys::SQLITE_INTERRUPT
        | sys::SQLITE_IOERR
        | sys::SQLITE_FULL
        | sys::SQLITE_CANTOPEN
        | sys::SQLITE_PROTOCOL
        | sys::SQLITE_EMPTY
        | sys::SQLITE_SCHEMA => ExcKind::SqliteOperational,
        sys::SQLITE_TOOBIG => ExcKind::SqliteData,
        sys::SQLITE_CONSTRAINT | sys::SQLITE_MISMATCH => ExcKind::SqliteIntegrity,
        sys::SQLITE_MISUSE | sys::SQLITE_RANGE => ExcKind::SqliteInterface,
        _ => ExcKind::SqliteDatabase,
    };
    // Which functions and modules there are depends on how the library was built.
    if message.starts_with("no such function") || message.starts_with("no such module") {
        return Ex::Unsupported(message);
    }
    let Some(name) = engine::error_name(extended) else {
        return Ex::Unsupported(format!("SQLite error {extended}"));
    };
    let mut error = ExcObj::new(kind, vec![Value::string(message)], true);
    error.attrs = vec![("sqlite_errorcode", Value::Int(i64::from(extended))), ("sqlite_errorname", Value::str(name))];
    Ex::Py(Rc::new(error))
}

// ------------------------------------------------------------------ statements

/// What is left of `sql` after space and comments: `lstrip_sql`.
fn skip_space(mut sql: &[u8]) -> &[u8] {
    loop {
        sql = match sql {
            [b' ' | b'\t' | b'\x0c' | b'\n' | b'\r', rest @ ..] => rest,
            [b'-', b'-', rest @ ..] => memchr::memchr(b'\n', rest).and_then(|end| rest.get(end..)).unwrap_or_default(),
            [b'/', b'*', rest @ ..] => {
                memchr::memmem::find(rest, b"*/").and_then(|end| rest.get(end.saturating_add(2)..)).unwrap_or_default()
            }
            _ => return sql,
        };
    }
}

fn starts_with(sql: &[u8], word: &str) -> bool {
    sql.get(..word.len()).is_some_and(|start| start.eq_ignore_ascii_case(word.as_bytes()))
}

fn kind_of(statement: Option<&Statement>, sql: &[u8]) -> Kind {
    let start = skip_space(sql);
    if ["attach", "vacuum", "pragma optimize"].iter().any(|word| starts_with(start, word)) {
        Kind::Reaches
    } else if statement.is_none_or(Statement::is_read_only) {
        Kind::Reads
    } else {
        Kind::Writes
    }
}

impl Prepared {
    fn new(database: &Database, sql: &Text) -> R<Self> {
        let text = c_string(sql).ok_or_else(|| programming("the query contains a null character"))?;
        let (statement, tail) = database.prepare(&text).map_err(library_error)?;
        if !skip_space(tail.to_bytes()).is_empty() {
            return Err(programming("You can only execute one statement at a time."));
        }
        let start = skip_space(sql.as_bytes());
        let changes_rows = ["insert", "update", "delete", "replace"].iter().any(|word| starts_with(start, word));
        let kind = kind_of(statement.as_ref(), sql.as_bytes());
        Ok(Self { sql: sql.clone(), statement, changes_rows, kind })
    }
}

// ------------------------------------------------------------------ parameters

fn bind(statement: &Statement, position: i32, value: &Value) -> R<()> {
    let value = super::enums::resolved(value);
    let buffer;
    let field = match &*value {
        Value::None => Field::Null,
        Value::Bool(value) => Field::Integer(i64::from(*value)),
        Value::Int(value) => Field::Integer(*value),
        Value::BigInt(_) => {
            let message = "Python int too large to convert to SQLite INTEGER";
            return Err(Interp::exc(ExcKind::OverflowError, message));
        }
        Value::Float(value) => Field::Real(*value),
        Value::Str(text) => Field::Text(text.as_bytes()),
        Value::List(_) | Value::Dict(_) | Value::Set(_) | Value::Tuple(_) if value.type_name() != "Counter" => {
            let kind = value.type_name();
            if kind.contains('.') || matches!(&*value, Value::Tuple(items) if items.class().is_some()) {
                return unsupported("an SQLite parameter of this type");
            }
            return Err(programming(format!("Error binding parameter {position}: type '{kind}' is not supported")));
        }
        other => {
            let Some(bytes) = super::bytearray::bytes_of(other) else {
                return unsupported("an SQLite parameter of this type");
            };
            buffer = bytes;
            Field::Blob(&buffer)
        }
    };
    if statement.bind(position, &field) { Ok(()) } else { Err(library_error(statement.failure())) }
}

fn bind_sequence(statement: &Statement, values: &[Value]) -> R<()> {
    let needed = statement.parameters();
    if i32::try_from(values.len()) != Ok(needed) {
        return Err(programming(format!(
            "Incorrect number of bindings supplied. The current statement uses {needed}, and there are {} supplied.",
            values.len()
        )));
    }
    for (position, value) in (1..).zip(values) {
        if let Some(name) = statement.parameter_name(position)
            && !name.starts_with('?')
        {
            return Err(programming(format!(
                "Binding {position} ('{name}') is a named parameter, but you supplied a sequence which requires \
                 nameless (qmark) placeholders."
            )));
        }
        bind(statement, position, value)?;
    }
    Ok(())
}

fn bind_parameters(statement: &Statement, parameters: &Value) -> R<()> {
    match parameters {
        Value::Tuple(values) => bind_sequence(statement, values),
        Value::List(values) => bind_sequence(statement, &values.borrow()),
        Value::Str(text) => {
            let characters: Vec<Value> = text.chars().map(|c| Value::string(c.into())).collect();
            bind_sequence(statement, &characters)
        }
        Value::Dict(dict) if parameters.type_name() == "dict" => {
            for position in 1..=statement.parameters() {
                let Some(name) = statement.parameter_name(position) else {
                    return Err(programming(format!(
                        "Binding {position} has no name, but you supplied a dictionary (which has only names)."
                    )));
                };
                let name = name.get(1..).unwrap_or_default();
                let key = Interp::key(Value::str(name))?;
                let dict = dict.borrow();
                let value = dict
                    .map
                    .get(&key)
                    .ok_or_else(|| programming(format!("You did not supply a value for binding parameter :{name}.")))?;
                bind(statement, position, value)?;
            }
            Ok(())
        }
        Value::None | Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Set(_) | Value::Iter(_) => {
            Err(programming("parameters are of unsupported type"))
        }
        _ => unsupported("SQLite parameters of this type"),
    }
}

// ------------------------------------------------------------------ connections

fn isolation_level(value: &Value) -> R<Option<&'static CStr>> {
    let Value::Str(level) = value else {
        return match value {
            Value::None => Ok(None),
            _ => Err(Interp::type_error("isolation_level must be str or None")),
        };
    };
    // They are kept as the statement that opens such a transaction.
    let levels = [
        ("", c"BEGIN "),
        ("DEFERRED", c"BEGIN DEFERRED"),
        ("IMMEDIATE", c"BEGIN IMMEDIATE"),
        ("EXCLUSIVE", c"BEGIN EXCLUSIVE"),
    ];
    levels.iter().find(|(name, _)| level.eq_ignore_ascii_case(name)).map(|(_, begin)| Some(*begin)).ok_or_else(|| {
        let message = "isolation_level string must be '', 'DEFERRED', 'IMMEDIATE', or 'EXCLUSIVE'";
        Interp::exc(ExcKind::ValueError, message)
    })
}

/// Whether opening `name` cannot make a file: it exists, or the URI rules that out.
fn makes_no_file(name: &str, uri: bool) -> bool {
    if let Some(rest) = name.strip_prefix("file:").filter(|_| uri) {
        let (path, options) = rest.split_once('?').unwrap_or((rest, ""));
        return path == ":memory:"
            || options.split('&').any(|option| matches!(option, "mode=ro" | "mode=rw" | "mode=memory"));
    }
    name.is_empty() || name == ":memory:" || std::fs::metadata(name).is_ok()
}

fn connect(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let database = args.first().cloned().or_else(|| take_kw(&mut kw, "database"));
    let (Some(database), 0..=1) = (database, args.len()) else {
        return unsupported("sqlite3.connect() with these arguments");
    };
    let uri = take_kw(&mut kw, "uri").is_some_and(|uri| uri.truthy());
    let timeout = match take_kw(&mut kw, "timeout") {
        None => 5.0,
        Some(value @ (Value::Int(_) | Value::Float(_))) => super::interp::as_float(&value)?,
        Some(_) => return unsupported("sqlite3.connect() with this timeout"),
    };
    let isolation = take_kw(&mut kw, "isolation_level").map_or(Ok(Some(c"BEGIN ")), |level| isolation_level(&level))?;
    take_kw(&mut kw, "check_same_thread");
    if take_kw(&mut kw, "detect_types").is_some_and(|types| types.truthy()) {
        return unsupported("converters of SQLite types");
    }
    no_kw(&kw, "connect")?;
    let name = super::fs::fspath(&database)?;
    let Some(path) = c_string(&name) else { return unsupported("a null character in a path") };
    // As a C conversion truncates it.
    let timeout: i32 = (timeout * 1000.0).as_();
    let open = || Database::open(&path, uri, timeout).map_err(library_error);
    let database = if makes_no_file(&name, uri) { open()? } else { interp.commit_after(open)? };
    let connection = wrap(Connection {
        durable: Cell::new(database.has_file()),
        database: RefCell::new(Some(database)),
        idle: RefCell::default(),
        cursors: RefCell::default(),
        isolation: Cell::new(isolation),
        row_factory: RefCell::new(Value::None),
        text_factory: RefCell::new(Value::Type(super::value::TypeKind::Str)),
    });
    if let Value::Obj(object) = &connection {
        interp.connections.push(Rc::downgrade(object));
    }
    Ok(connection)
}

pub fn function(interp: &mut Interp, name: &str, args: &[Value], kw: Kw) -> R<Value> {
    match name {
        "connect" => connect(interp, args, kw),
        _ => unsupported(format!("sqlite3.{name}")),
    }
}

/// Closes a connection that the program left open, with whatever still uses it.
pub fn close_at_exit(object: &Obj) {
    if let Some(connection) = cast::<Connection>(object) {
        for cursor in connection.cursors.take() {
            if let Some(cursor) = cursor.upgrade()
                && let Some(cursor) = cast::<Cursor>(&cursor)
            {
                cursor.running.take();
            }
        }
        connection.close();
    }
}

impl Connection {
    /// Calls `with` with the open database.
    fn with<T>(&self, with: impl FnOnce(&Database) -> R<T>) -> R<T> {
        with(self.database.borrow().as_ref().ok_or_else(|| programming("Cannot operate on a closed database."))?)
    }

    fn close(&self) {
        self.idle.take();
        self.database.take();
    }

    fn cursor(&self, this: &Rc<Obj>) -> R<Rc<Obj>> {
        self.with(|_| Ok(()))?;
        let cursor = Rc::new(Obj::Extension(Box::new(Cursor {
            connection: this.clone(),
            running: RefCell::default(),
            description: RefCell::new(Value::None),
            row_factory: RefCell::new(self.row_factory.borrow().clone()),
            last_rowid: Cell::default(),
            row_count: Cell::new(-1),
            array_size: Cell::new(1),
            closed: Cell::default(),
            locked: Cell::default(),
        })));
        let mut cursors = self.cursors.borrow_mut();
        if cursors.len() == cursors.capacity() {
            cursors.retain(|cursor| cursor.strong_count() > 0);
        }
        cursors.push(Rc::downgrade(&cursor));
        Ok(cursor)
    }

    /// The statement for `sql`, if possible one compiled before.
    fn prepare(&self, sql: &Text) -> R<Prepared> {
        let mut idle = self.idle.borrow_mut();
        if let Some(found) = idle.iter().rposition(|prepared| prepared.sql == *sql) {
            return Ok(idle.remove(found));
        }
        drop(idle);
        self.with(|database| Prepared::new(database, sql))
    }

    /// Takes back a statement that is no longer in use.
    fn recycle(&self, prepared: Prepared) {
        if let Some(statement) = &prepared.statement {
            statement.reset();
        }
        if self.database.borrow().is_some() {
            let mut idle = self.idle.borrow_mut();
            if idle.len() == CACHED {
                idle.remove(0);
            }
            idle.push(prepared);
        }
    }

    /// Gets ready for a statement that may change a file.
    fn expect(&self, interp: &mut Interp, kind: Kind) -> R<()> {
        if kind == Kind::Reaches {
            self.durable.set(true);
        }
        if kind != Kind::Reads && self.durable.get() { interp.commit() } else { Ok(()) }
    }

    /// Ends the open transaction, if there is one, with `COMMIT` or `ROLLBACK`.
    fn end(&self, how: &CStr) -> R<Value> {
        self.with(|database| {
            if !database.autocommits() {
                database.run(how).map_err(library_error)?;
            }
            Ok(Value::None)
        })
    }
}

impl Extension for Connection {
    fn type_name(&self) -> &'static str {
        "sqlite3.Connection"
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "row_factory" => self.row_factory.borrow().clone(),
            "text_factory" => self.text_factory.borrow().clone(),
            "total_changes" => Value::Int(self.with(|database| Ok(database.total_changes()))?),
            "in_transaction" => Value::Bool(self.with(|database| Ok(!database.autocommits()))?),
            "isolation_level" => self.with(|_| {
                let begin = self.isolation.get().map(CStr::to_string_lossy);
                Ok(begin.map_or(Value::None, |begin| Value::str(begin.trim_start_matches("BEGIN "))))
            })?,
            _ => return Ok(None),
        }))
    }

    fn set_attr(&self, _interp: &mut Interp, name: &str, value: Value) -> R<()> {
        match name {
            "row_factory" => *self.row_factory.borrow_mut() = value,
            "text_factory" => *self.text_factory.borrow_mut() = value,
            "isolation_level" => {
                self.with(|_| Ok(()))?;
                self.isolation.set(isolation_level(&value)?);
                if matches!(value, Value::None) {
                    self.end(c"COMMIT")?;
                }
            }
            _ => return unsupported(format!("assigning sqlite3.Connection.{name}")),
        }
        Ok(())
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        no_kw(&kw, name)?;
        match name {
            "execute" | "executemany" | "executescript" => {
                let cursor = self.cursor(this)?;
                super::modules::object_method(interp, &cursor, name, args, kw)
            }
            "cursor" | "commit" | "rollback" | "close" | "interrupt" => {
                arity(&args, 0, 0, name)?;
                match name {
                    "cursor" => self.cursor(this).map(Value::Obj),
                    "commit" => self.end(c"COMMIT"),
                    "rollback" => self.end(c"ROLLBACK"),
                    "close" => {
                        self.close();
                        Ok(Value::None)
                    }
                    // There is no other thread whose query it could stop.
                    _ => self.with(|_| Ok(Value::None)),
                }
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }

    fn enter(&self) -> R<()> {
        self.with(|_| Ok(()))
    }

    fn leave(&self, _interp: &mut Interp, failed: bool) -> R<()> {
        if failed {
            self.end(c"ROLLBACK")?;
        } else if let Err(error) = self.end(c"COMMIT") {
            // Unlocks the database.
            self.end(c"ROLLBACK")?;
            return Err(error);
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ cursors

/// How the text of a row becomes a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TextAs {
    Str,
    Bytes,
    /// Bytes for the `text_factory` that the program made.
    Call,
}

/// The message about text that is not UTF-8, cut off where a C buffer ends.
fn not_utf8(column: &str, text: &[u8]) -> Ex {
    let text = text.split(|byte| *byte == 0).next().unwrap_or_default();
    let mut message = format!("Could not decode to UTF-8 column '{column}' with text '").into_bytes();
    message.extend_from_slice(text);
    message.push(b'\'');
    let message = message.iter().take(198).map(|&byte| if byte.is_ascii() { char::from(byte) } else { '\u{fffd}' });
    Interp::exc(ExcKind::SqliteOperational, message.collect::<String>())
}

/// The values of the current row, and which of them the `text_factory` still has to see.
fn read_row(statement: &Statement, text_as: TextAs) -> R<(Vec<Value>, Vec<usize>)> {
    let columns = statement.columns();
    let mut row = Vec::with_capacity(columns.unsigned_abs().as_());
    let mut texts = Vec::new();
    for column in 0..columns {
        let value = match statement.cell(column) {
            Field::Null => Value::None,
            Field::Integer(value) => Value::Int(value),
            Field::Real(value) => Value::new_float(value),
            Field::Blob(bytes) => Value::Bytes(bytes.into()),
            Field::Text(text) if text_as == TextAs::Str => {
                let Ok(text) = simdutf8::basic::from_utf8(text) else {
                    return Err(not_utf8(&statement.column_name(column), text));
                };
                Value::str(text)
            }
            Field::Text(text) => {
                if text_as == TextAs::Call {
                    texts.push(row.len());
                }
                Value::Bytes(text.into())
            }
        };
        row.push(value);
    }
    Ok((row, texts))
}

fn describe(statement: &Statement) -> Value {
    let column = |column| {
        let mut items = vec![Value::None; 7];
        if let Some(name) = items.first_mut() {
            *name = Value::string(statement.column_name(column));
        }
        Value::tuple(items)
    };
    Value::tuple((0..statement.columns()).map(column).collect())
}

impl Cursor {
    fn connection(&self) -> R<&Connection> {
        cast(&self.connection).ok_or_else(|| Ex::Unsupported("a cursor without a connection".into()))
    }

    /// `check_cursor`.
    fn check(&self) -> R<&Connection> {
        if self.closed.get() {
            return Err(programming("Cannot operate on a closed cursor."));
        }
        let connection = self.connection()?;
        connection.with(|_| Ok(()))?;
        if self.locked.get() {
            return Err(programming("Recursive use of cursors not allowed."));
        }
        Ok(connection)
    }

    /// Gives up the statement that is running.
    fn stop(&self) {
        if let Some(prepared) = self.running.take()
            && let Ok(connection) = self.connection()
        {
            connection.recycle(prepared);
        }
    }

    /// `_pysqlite_query_execute`.
    fn execute(&self, interp: &mut Interp, sql: &Text, parameters: &Value, many: bool) -> R<()> {
        let connection = self.check()?;
        let parameters = if many { Some(interp.iter_value(parameters)?) } else { None }.ok_or(parameters);
        *self.description.borrow_mut() = Value::None;
        self.stop();
        self.row_count.set(-1);
        let prepared = connection.prepare(sql)?;
        self.locked.set(true);
        let result = self.run(interp, connection, &prepared, parameters.as_ref().map_err(|single| *single));
        self.locked.set(false);
        match result {
            Ok(true) => *self.running.borrow_mut() = Some(prepared),
            Ok(false) => connection.recycle(prepared),
            Err(error) => {
                self.row_count.set(-1);
                connection.recycle(prepared);
                return Err(error);
            }
        }
        if !many {
            self.last_rowid.set(Some(connection.with(|database| Ok(database.last_rowid()))?));
        }
        Ok(())
    }

    /// Runs a statement for each of the parameters from an iterator, or for a single set of
    /// them. Returns whether there is a row to read.
    fn run(
        &self,
        interp: &mut Interp,
        connection: &Connection,
        prepared: &Prepared,
        parameters: Result<&Value, &Value>,
    ) -> R<bool> {
        let read_only = prepared.statement.as_ref().is_none_or(Statement::is_read_only);
        if parameters.is_ok() && read_only {
            return Err(programming("executemany() can only execute DML statements."));
        }
        let Some(statement) = &prepared.statement else { return Ok(false) };
        if prepared.changes_rows {
            self.row_count.set(0);
        }
        connection.expect(interp, prepared.kind)?;
        if prepared.changes_rows
            && let Some(begin) = connection.isolation.get()
        {
            connection.with(|database| {
                if database.autocommits() { database.run(begin).map_err(library_error) } else { Ok(()) }
            })?;
        }
        let iter = match parameters {
            Err(single) => return self.run_once(connection, prepared, statement, single),
            Ok(iter) => iter,
        };
        let mut row = false;
        while let Some(parameters) = interp.next(iter)? {
            if row {
                statement.reset();
            }
            row = self.run_once(connection, prepared, statement, &parameters)?;
        }
        Ok(row)
    }

    fn run_once(
        &self,
        connection: &Connection,
        prepared: &Prepared,
        statement: &Statement,
        parameters: &Value,
    ) -> R<bool> {
        bind_parameters(statement, parameters)?;
        let row = statement.step().map_err(library_error)?;
        if statement.columns() > 0 && matches!(*self.description.borrow(), Value::None) {
            *self.description.borrow_mut() = describe(statement);
        }
        if !row {
            if prepared.changes_rows {
                let changes = connection.with(|database| Ok(database.changes()))?;
                self.row_count.set(self.row_count.get().saturating_add(changes));
            }
            statement.reset();
        }
        Ok(row)
    }

    fn execute_script(&self, interp: &mut Interp, script: &str) -> R<()> {
        let connection = self.check()?;
        let Some(script) = c_string(script) else { return unsupported("a null character in a script") };
        if connection.with(|database| Ok(!database.autocommits()))? {
            connection.end(c"COMMIT")?;
        }
        let mut rest = script.as_c_str();
        while !rest.is_empty() {
            let (statement, tail) = connection.with(|database| database.prepare(rest).map_err(library_error))?;
            if let Some(statement) = &statement {
                connection.expect(interp, kind_of(Some(statement), rest.to_bytes()))?;
                while statement.step().map_err(library_error)? {}
            }
            rest = tail;
        }
        Ok(())
    }

    /// The current row, going on to the one after it, as `pysqlite_cursor_iternext` does.
    fn fetch(&self, interp: &mut Interp, this: &Rc<Obj>) -> R<Option<Value>> {
        let connection = self.check()?;
        let factory = connection.text_factory.borrow().clone();
        let text_as = match &factory {
            Value::Type(super::value::TypeKind::Str) => TextAs::Str,
            Value::Type(super::value::TypeKind::Bytes) => TextAs::Bytes,
            _ => TextAs::Call,
        };
        let mut running = self.running.borrow_mut();
        let Some(Prepared { statement: Some(statement), changes_rows, .. }) = running.as_mut() else {
            return Ok(None);
        };
        let (mut row, texts) = read_row(statement, text_as)?;
        let changes_rows = *changes_rows;
        let more = statement.step().map_err(library_error);
        drop(running);
        if !matches!(more, Ok(true)) {
            if matches!(more, Ok(false)) && changes_rows {
                self.row_count.set(connection.with(|database| Ok(database.changes()))?);
            }
            self.stop();
            more?;
        }
        for index in texts {
            if let Some(slot) = row.get_mut(index) {
                self.locked.set(true);
                let value = interp.call(factory.clone(), vec![slot.clone()], Vec::new());
                self.locked.set(false);
                *slot = value?;
            }
        }
        let row = Value::tuple(row);
        let factory = self.row_factory.borrow().clone();
        match factory {
            Value::None => Ok(Some(row)),
            Value::Builtin(name) if **name == *"sqlite3.Row" => {
                Ok(Some(wrap(Row { values: row, description: self.description.borrow().clone() })))
            }
            factory => interp.call(factory, vec![Value::Obj(this.clone()), row], Vec::new()).map(Some),
        }
    }

    fn fetch_up_to(&self, interp: &mut Interp, this: &Rc<Obj>, limit: usize) -> R<Value> {
        let mut rows = Vec::new();
        while rows.len() < limit
            && let Some(row) = self.fetch(interp, this)?
        {
            rows.push(row);
        }
        Ok(Value::list(rows))
    }
}

impl Extension for Cursor {
    fn type_name(&self) -> &'static str {
        "sqlite3.Cursor"
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "description" => self.description.borrow().clone(),
            "rowcount" => Value::Int(self.row_count.get()),
            "lastrowid" => self.last_rowid.get().map_or(Value::None, Value::Int),
            "connection" => Value::Obj(self.connection.clone()),
            "arraysize" => Value::Int(i64::from(self.array_size.get())),
            "row_factory" => self.row_factory.borrow().clone(),
            _ => return Ok(None),
        }))
    }

    fn set_attr(&self, _interp: &mut Interp, name: &str, value: Value) -> R<()> {
        match (name, &value) {
            ("row_factory", _) => *self.row_factory.borrow_mut() = value,
            ("arraysize", Value::Int(size)) if let Ok(size) = u32::try_from(*size) => self.array_size.set(size),
            _ => return unsupported(format!("assigning sqlite3.Cursor.{name}")),
        }
        Ok(())
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
        match (name, args.as_slice()) {
            ("fetchmany", [] | [_]) => {
                let size = args.first().cloned().or_else(|| take_kw(&mut kw, "size"));
                no_kw(&kw, name)?;
                let size = match size {
                    None => i64::from(self.array_size.get()),
                    Some(Value::Int(size @ 0..=0xffff_ffff)) => size,
                    Some(_) => return unsupported("fetchmany() of this size"),
                };
                self.fetch_up_to(interp, this, size.as_())
            }
            _ if !kw.is_empty() => unsupported(format!("keyword arguments of {name}")),
            ("execute", [Value::Str(sql)]) => {
                self.execute(interp, sql, &Value::tuple(Vec::new()), false)?;
                Ok(Value::Obj(this.clone()))
            }
            ("execute" | "executemany", [Value::Str(sql), parameters]) => {
                self.execute(interp, sql, parameters, name == "executemany")?;
                Ok(Value::Obj(this.clone()))
            }
            ("executescript", [Value::Str(script)]) => {
                self.execute_script(interp, script)?;
                Ok(Value::Obj(this.clone()))
            }
            ("fetchone", []) => Ok(self.fetch(interp, this)?.unwrap_or(Value::None)),
            ("fetchall", []) => self.fetch_up_to(interp, this, usize::MAX),
            ("close", []) => {
                if self.locked.get() {
                    return Err(programming("Recursive use of cursors not allowed."));
                }
                self.connection()?.with(|_| Ok(()))?;
                self.stop();
                self.closed.set(true);
                Ok(Value::None)
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }

    fn iterate(&self, _interp: &mut Interp, this: &Rc<Obj>) -> R<Value> {
        Ok(Value::Obj(this.clone()))
    }

    fn next(&self, interp: &mut Interp, this: &Rc<Obj>) -> R<Option<Value>> {
        self.fetch(interp, this)
    }
}

impl Drop for Cursor {
    fn drop(&mut self) {
        self.stop();
    }
}

// ------------------------------------------------------------------ rows

impl Row {
    fn names(&self) -> Vec<Value> {
        let Value::Tuple(columns) = &self.description else { return Vec::new() };
        let name = |column: &Value| match column {
            Value::Tuple(items) => items.first().cloned(),
            _ => None,
        };
        columns.iter().filter_map(name).collect()
    }
}

impl Extension for Row {
    fn type_name(&self) -> &'static str {
        "sqlite3.Row"
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        if name != "keys" {
            return super::builtins::no_method(interp, &Value::Obj(this.clone()), name);
        }
        no_kw(&kw, name)?;
        arity(&args, 0, 0, name)?;
        Ok(Value::list(self.names()))
    }

    fn iterate(&self, interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        interp.iter_value(&self.values)
    }

    fn item(&self, interp: &mut Interp, index: &Value) -> R<Value> {
        let Value::Str(wanted) = index else { return interp.get_item(&self.values, index) };
        let Value::Tuple(columns) = &self.description else { return unsupported("a row without a description") };
        // Case matters outside ASCII only.
        let found = columns.iter().position(|column| {
            matches!(column, Value::Tuple(items) if matches!(items.first(), Some(Value::Str(name))
                if name == wanted || name.is_ascii() && name.eq_ignore_ascii_case(wanted)))
        });
        match (&self.values, found) {
            (Value::Tuple(values), Some(found)) => {
                values.get(found).cloned().ok_or_else(|| Ex::Unsupported("a row of another query".into()))
            }
            _ => Err(Interp::exc(ExcKind::IndexError, "No item with that key")),
        }
    }

    fn slice(&self, lo: Option<i64>, hi: Option<i64>, step: i64) -> R<Value> {
        Interp::get_slice(&self.values, lo, hi, Some(step))
    }

    fn len(&self) -> R<usize> {
        match &self.values {
            Value::Tuple(values) => Ok(values.len()),
            _ => unsupported("a row that is no tuple"),
        }
    }

    fn is_mapping(&self) -> bool {
        true
    }
}
