//! The `SQLite` library itself, behind types that cannot be misused: a database closes when it
//! goes, and a statement stays valid without it, as `sqlite3_close_v2` promises.

use libsqlite3_sys as sys;
use num_traits::AsPrimitive;
use std::ffi::{CStr, CString, c_int};
use std::ptr::{NonNull, null, null_mut};

unsafe extern "C" {
    /// Closes a database once its last statement is gone. The crate leaves it out.
    fn sqlite3_close_v2(database: *mut sys::sqlite3) -> c_int;
}

/// An error as the library reports it.
#[derive(Debug)]
pub struct Failure {
    pub code: i32,
    /// The code with its details, such as which constraint failed.
    pub extended: i32,
    pub message: String,
}

#[derive(Debug)]
pub struct Database(NonNull<sys::sqlite3>);

#[derive(Debug)]
pub struct Statement(NonNull<sys::sqlite3_stmt>);

/// A value of a result row.
pub enum Cell<'a> {
    Null,
    Integer(i64),
    Real(f64),
    Text(&'a [u8]),
    Blob(&'a [u8]),
}

/// What is wrong with `database`, if its last call failed.
fn failure(database: NonNull<sys::sqlite3>) -> Option<Failure> {
    let database = database.as_ptr();
    // SAFETY: the pointer is valid, and the message is copied before the next call changes it.
    unsafe {
        let code = sys::sqlite3_errcode(database);
        (code != sys::SQLITE_OK).then(|| Failure {
            code,
            extended: sys::sqlite3_extended_errcode(database),
            message: CStr::from_ptr(sys::sqlite3_errmsg(database)).to_string_lossy().into_owned(),
        })
    }
}

fn length(bytes: &[u8]) -> Option<c_int> {
    c_int::try_from(bytes.len()).ok()
}

impl Database {
    /// Opens or creates a database. Foreign keys are off, whatever the library was built with, and
    /// so are locks between threads, as only the interpreter's uses it.
    pub fn open(name: &CStr, uri: bool, timeout: c_int) -> Result<Self, Option<Failure>> {
        let access = sys::SQLITE_OPEN_READWRITE | sys::SQLITE_OPEN_CREATE | sys::SQLITE_OPEN_NOMUTEX;
        let flags = access | if uri { sys::SQLITE_OPEN_URI } else { 0 };
        let mut raw = null_mut();
        // SAFETY: the name ends in NUL. What is opened is closed by `drop`, also after an error,
        // for which the library still makes a handle unless it is out of memory.
        unsafe {
            let result = sys::sqlite3_open_v2(name.as_ptr(), &raw mut raw, flags, null());
            let database = Self(NonNull::new(raw).ok_or(None)?);
            if result != sys::SQLITE_OK {
                return Err(failure(database.0));
            }
            sys::sqlite3_busy_timeout(raw, timeout);
            sys::sqlite3_db_config(raw, sys::SQLITE_DBCONFIG_ENABLE_FKEY, 0, null_mut::<c_int>());
            Ok(database)
        }
    }

    pub fn failure(&self) -> Option<Failure> {
        failure(self.0)
    }

    /// Whether the main database is in a file, not in memory or a temporary file.
    pub fn has_file(&self) -> bool {
        // SAFETY: the pointer is valid, and so is the name while the database is open.
        unsafe {
            let name = sys::sqlite3_db_filename(self.0.as_ptr(), c"main".as_ptr());
            !name.is_null() && *name != 0
        }
    }

    /// Whether no transaction is open.
    pub fn autocommits(&self) -> bool {
        // SAFETY: the pointer is valid.
        unsafe { sys::sqlite3_get_autocommit(self.0.as_ptr()) != 0 }
    }

    pub fn changes(&self) -> i64 {
        // SAFETY: the pointer is valid.
        i64::from(unsafe { sys::sqlite3_changes(self.0.as_ptr()) })
    }

    pub fn total_changes(&self) -> i64 {
        // SAFETY: the pointer is valid.
        i64::from(unsafe { sys::sqlite3_total_changes(self.0.as_ptr()) })
    }

    pub fn last_rowid(&self) -> i64 {
        // SAFETY: the pointer is valid.
        unsafe { sys::sqlite3_last_insert_rowid(self.0.as_ptr()) }
    }

    /// Compiles the first statement of `sql`. Returns it, unless there is only space or a
    /// comment, and what follows.
    pub fn prepare<'a>(&self, sql: &'a CStr) -> Result<(Option<Statement>, &'a CStr), Option<Failure>> {
        let size = length(sql.to_bytes_with_nul()).ok_or(None)?;
        let (mut raw, mut tail) = (null_mut(), sql.as_ptr());
        // SAFETY: the text is valid for its size, and the tail points into it.
        unsafe {
            let result = sys::sqlite3_prepare_v2(self.0.as_ptr(), sql.as_ptr(), size, &raw mut raw, &raw mut tail);
            if result != sys::SQLITE_OK {
                return Err(self.failure());
            }
            Ok((NonNull::new(raw).map(Statement), CStr::from_ptr(tail)))
        }
    }

    /// Runs one statement, whose rows do not matter.
    pub fn run(&self, sql: &CStr) -> Result<(), Option<Failure>> {
        if let (Some(statement), _) = self.prepare(sql)? {
            while statement.step()? {}
        }
        Ok(())
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        // SAFETY: nothing uses the pointer afterwards but statements, which this call allows.
        unsafe { sqlite3_close_v2(self.0.as_ptr()) };
    }
}

impl Statement {
    /// Goes on to the next row. Returns whether there is one.
    pub fn step(&self) -> Result<bool, Option<Failure>> {
        // SAFETY: the pointer is valid.
        match unsafe { sys::sqlite3_step(self.0.as_ptr()) } {
            sys::SQLITE_ROW => Ok(true),
            sys::SQLITE_DONE => Ok(false),
            _ => Err(self.failure()),
        }
    }

    pub fn failure(&self) -> Option<Failure> {
        // SAFETY: a statement always has a database.
        NonNull::new(unsafe { sys::sqlite3_db_handle(self.0.as_ptr()) }).and_then(failure)
    }

    /// Makes the statement ready to run again. An error it reports is that of the last run.
    pub fn reset(&self) {
        // SAFETY: the pointer is valid.
        unsafe { sys::sqlite3_reset(self.0.as_ptr()) };
    }

    /// Whether it cannot change the database file, apart from what `ATTACH` leads to.
    pub fn is_read_only(&self) -> bool {
        // SAFETY: the pointer is valid.
        unsafe { sys::sqlite3_stmt_readonly(self.0.as_ptr()) != 0 }
    }

    pub fn parameters(&self) -> c_int {
        // SAFETY: the pointer is valid.
        unsafe { sys::sqlite3_bind_parameter_count(self.0.as_ptr()) }
    }

    /// The name of a parameter, counted from 1, with its first character, such as `:`.
    pub fn parameter_name(&self, position: c_int) -> Option<String> {
        // SAFETY: the pointer is valid, and the name is copied at once.
        unsafe {
            let name = sys::sqlite3_bind_parameter_name(self.0.as_ptr(), position);
            (!name.is_null()).then(|| CStr::from_ptr(name).to_string_lossy().into_owned())
        }
    }

    /// Gives the parameter at `position`, counted from 1, a value. False if that is not possible.
    pub fn bind(&self, position: c_int, value: &Cell) -> bool {
        let raw = self.0.as_ptr();
        // SAFETY: the pointer is valid, and the library copies text and blobs before it returns.
        // A blob without bytes needs a pointer all the same, or it would be NULL; slices have one.
        let result = unsafe {
            match value {
                Cell::Null => sys::sqlite3_bind_null(raw, position),
                Cell::Integer(value) => sys::sqlite3_bind_int64(raw, position, *value),
                Cell::Real(value) => sys::sqlite3_bind_double(raw, position, *value),
                Cell::Text(text) => {
                    let Some(size) = length(text) else { return false };
                    sys::sqlite3_bind_text(raw, position, text.as_ptr().cast(), size, sys::SQLITE_TRANSIENT())
                }
                Cell::Blob(bytes) => {
                    let Some(size) = length(bytes) else { return false };
                    sys::sqlite3_bind_blob(raw, position, bytes.as_ptr().cast(), size, sys::SQLITE_TRANSIENT())
                }
            }
        };
        result == sys::SQLITE_OK
    }

    /// How many columns its rows have.
    pub fn columns(&self) -> c_int {
        // SAFETY: the pointer is valid.
        unsafe { sys::sqlite3_column_count(self.0.as_ptr()) }
    }

    pub fn column_name(&self, column: c_int) -> String {
        // SAFETY: the pointer is valid, and the name is copied at once.
        unsafe {
            let name = sys::sqlite3_column_name(self.0.as_ptr(), column);
            if name.is_null() { String::new() } else { CStr::from_ptr(name).to_string_lossy().into_owned() }
        }
    }

    /// A value of the current row. It is NULL if there is none.
    pub fn cell(&self, column: c_int) -> Cell<'_> {
        let raw = self.0.as_ptr();
        // SAFETY: the bytes stay valid until the statement is used again, which borrowing it
        // rules out. Their number is asked for after the pointer, as the library wants it.
        unsafe {
            let bytes = |start: *const u8| {
                let size = sys::sqlite3_column_bytes(raw, column);
                if start.is_null() { &[] } else { std::slice::from_raw_parts(start, size.unsigned_abs().as_()) }
            };
            match sys::sqlite3_column_type(raw, column) {
                sys::SQLITE_INTEGER => Cell::Integer(sys::sqlite3_column_int64(raw, column)),
                sys::SQLITE_FLOAT => Cell::Real(sys::sqlite3_column_double(raw, column)),
                sys::SQLITE_TEXT => Cell::Text(bytes(sys::sqlite3_column_text(raw, column))),
                sys::SQLITE_BLOB => Cell::Blob(bytes(sys::sqlite3_column_blob(raw, column).cast())),
                _ => Cell::Null,
            }
        }
    }
}

impl Drop for Statement {
    fn drop(&mut self) {
        // SAFETY: nothing uses the pointer afterwards.
        unsafe { sys::sqlite3_finalize(self.0.as_ptr()) };
    }
}

/// `text` for the library, or `None` if it holds a null character.
pub fn c_string(text: &str) -> Option<CString> {
    CString::new(text).ok()
}

/// The name of an extended error code, as `sqlite_errorname` gives it.
pub const fn error_name(code: i32) -> Option<&'static str> {
    macro_rules! names {
        ($($name:ident)*) => { match code { $(sys::$name => Some(stringify!($name)),)* _ => None } };
    }
    names! {
        SQLITE_ABORT SQLITE_AUTH SQLITE_BUSY SQLITE_CANTOPEN SQLITE_CONSTRAINT SQLITE_CORRUPT SQLITE_EMPTY
        SQLITE_ERROR SQLITE_FORMAT SQLITE_FULL SQLITE_INTERNAL SQLITE_INTERRUPT SQLITE_IOERR SQLITE_LOCKED
        SQLITE_MISMATCH SQLITE_MISUSE SQLITE_NOLFS SQLITE_NOMEM SQLITE_NOTADB SQLITE_NOTFOUND SQLITE_PERM
        SQLITE_PROTOCOL SQLITE_RANGE SQLITE_READONLY SQLITE_SCHEMA SQLITE_TOOBIG
        SQLITE_BUSY_RECOVERY SQLITE_BUSY_SNAPSHOT SQLITE_CANTOPEN_FULLPATH SQLITE_CANTOPEN_ISDIR
        SQLITE_CONSTRAINT_CHECK SQLITE_CONSTRAINT_FOREIGNKEY SQLITE_CONSTRAINT_NOTNULL
        SQLITE_CONSTRAINT_PRIMARYKEY SQLITE_CONSTRAINT_ROWID SQLITE_CONSTRAINT_TRIGGER SQLITE_CONSTRAINT_UNIQUE
        SQLITE_READONLY_CANTINIT SQLITE_READONLY_CANTLOCK SQLITE_READONLY_DBMOVED SQLITE_READONLY_DIRECTORY
        SQLITE_READONLY_RECOVERY SQLITE_READONLY_ROLLBACK
    }
}
