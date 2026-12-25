//! The `csv` module: `reader`, `writer`, `DictReader` and `DictWriter`.
//!
//! The reader's state machine and the writer's quoting rules are ported from `CPython`'s
//! `Modules/_csv.c`, and the dict forms from `Lib/csv.py`, so every row, error and line count
//! matches. Dialect options `CPython` would reject, or that change behavior across versions
//! (validation of unusual delimiters, `skipinitialspace` in a writer, numeric quoting in a
//! reader), hand the program to `CPython`.

use super::builtins::{Kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::{Obj, ViewKind};
use super::shared::Text;
use super::value::{Dict, ExcKind, Key, KeySet, Map, Value, set_order_checked};
use std::cell::RefCell;
use std::rc::Rc;

pub const QUOTE_MINIMAL: i64 = 0;
pub const QUOTE_ALL: i64 = 1;
pub const QUOTE_NONNUMERIC: i64 = 2;
pub const QUOTE_NONE: i64 = 3;
pub const QUOTE_STRINGS: i64 = 4;
pub const QUOTE_NOTNULL: i64 = 5;

/// `_csv.c`'s `field_limit` default.
const FIELD_LIMIT: usize = 128 * 1024;

#[derive(Debug, Clone)]
pub struct Dialect {
    delimiter: char,
    quotechar: Option<char>,
    escapechar: Option<char>,
    doublequote: bool,
    skipinitialspace: bool,
    lineterminator: Text,
    quoting: i64,
    strict: bool,
}

#[derive(Debug)]
pub struct Reader {
    source: Value,
    dialect: Dialect,
    line_num: i64,
}

#[derive(Debug)]
pub struct Writer {
    target: Rc<Obj>,
    dialect: Dialect,
}

#[derive(Debug)]
pub struct DictReader {
    reader: Rc<Obj>,
    fieldnames: Option<Value>,
    restkey: Value,
    restval: Value,
    line_num: i64,
}

#[derive(Debug)]
pub struct DictWriter {
    writer: Rc<Obj>,
    fieldnames: Value,
    restval: Value,
    raise_extra: bool,
}

fn error(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::CsvError, message)
}

// ------------------------------------------------------------------ dialects

fn one_char(value: &Value) -> Option<char> {
    let Value::Str(text) = value else { return None };
    let mut chars = text.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

fn optional_char(value: &Value, name: &str) -> R<Option<char>> {
    match value {
        Value::None => Ok(None),
        other => one_char(other).map(Some).ok_or_else(|| Ex::Unsupported(format!("csv {name} value"))),
    }
}

fn flag(value: &Value, name: &str) -> R<bool> {
    match value {
        Value::Bool(b) => Ok(*b),
        Value::Int(i) => Ok(*i != 0),
        _ => unsupported(format!("csv {name} value")),
    }
}

/// The dialect named by `dialect` with the format parameters in `kw` applied.
fn dialect(dialect: Option<&Value>, kw: &mut Kw, writing: bool) -> R<Dialect> {
    let excel = Dialect {
        delimiter: ',',
        quotechar: Some('"'),
        escapechar: None,
        doublequote: true,
        skipinitialspace: false,
        lineterminator: Text::from("\r\n"),
        quoting: QUOTE_MINIMAL,
        strict: false,
    };
    let mut d = match dialect {
        None => excel,
        Some(Value::Str(name)) => match &**name {
            "excel" => excel,
            "excel-tab" => Dialect { delimiter: '\t', ..excel },
            "unix" => Dialect { lineterminator: Text::from("\n"), quoting: QUOTE_ALL, ..excel },
            _ => return unsupported("csv dialect name"),
        },
        Some(_) => return unsupported("csv dialect object"),
    };
    if let Some(value) = take_kw(kw, "delimiter") {
        d.delimiter = one_char(&value).ok_or_else(|| Ex::Unsupported("csv delimiter value".into()))?;
    }
    if let Some(value) = take_kw(kw, "quotechar") {
        d.quotechar = optional_char(&value, "quotechar")?;
    }
    if let Some(value) = take_kw(kw, "escapechar") {
        d.escapechar = optional_char(&value, "escapechar")?;
    }
    if let Some(value) = take_kw(kw, "doublequote") {
        d.doublequote = flag(&value, "doublequote")?;
    }
    if let Some(value) = take_kw(kw, "skipinitialspace") {
        d.skipinitialspace = flag(&value, "skipinitialspace")?;
    }
    if let Some(value) = take_kw(kw, "strict") {
        d.strict = flag(&value, "strict")?;
    }
    if let Some(value) = take_kw(kw, "lineterminator") {
        match value {
            Value::Str(text) if !text.is_empty() => d.lineterminator = text,
            _ => return unsupported("csv lineterminator value"),
        }
    }
    if let Some(value) = take_kw(kw, "quoting") {
        match value {
            Value::Int(q) if (QUOTE_MINIMAL..=QUOTE_NOTNULL).contains(&q) => d.quoting = q,
            _ => return unsupported("csv quoting value"),
        }
    }
    if !kw.is_empty() {
        return unsupported("csv format parameter");
    }
    // Combinations CPython rejects, or whose handling differs between versions.
    let special = [Some(d.delimiter), d.quotechar, d.escapechar];
    let clash = special.iter().enumerate().any(|(i, a)| {
        a.is_some_and(|a| {
            matches!(a, '\r' | '\n')
                || d.lineterminator.contains(a)
                || (d.skipinitialspace && a == ' ')
                || special.iter().skip(i.saturating_add(1)).any(|b| *b == Some(a))
        })
    });
    let reader_quoting = matches!(d.quoting, QUOTE_MINIMAL | QUOTE_ALL | QUOTE_NONE);
    if clash
        || (d.quotechar.is_none() && d.quoting != QUOTE_NONE)
        || (writing && d.skipinitialspace)
        || (!writing && !reader_quoting)
    {
        return unsupported("csv dialect combination");
    }
    Ok(d)
}

/// Splits `reader(f, dialect='excel', **fmtparams)`-style arguments after the file.
fn take_dialect(rest: &mut std::vec::IntoIter<Value>, kw: &mut Kw) -> R<Option<Value>> {
    let dialect = rest.next().or_else(|| take_kw(kw, "dialect"));
    if rest.next().is_some() {
        return unsupported("csv extra positional arguments");
    }
    Ok(dialect)
}

// ------------------------------------------------------------------ module functions

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let file = args.next().or_else(|| take_kw(&mut kw, if name.starts_with("Dict") { "f" } else { "csvfile" }));
    let Some(file) = file else { return unsupported(format!("csv.{name} without a file")) };
    let obj = match name {
        "reader" => {
            let d = take_dialect(&mut args, &mut kw)?;
            Obj::CsvReader(RefCell::new(new_reader(interp, &file, d.as_ref(), &mut kw)?))
        }
        "writer" => {
            let d = take_dialect(&mut args, &mut kw)?;
            Obj::CsvWriter(new_writer(&file, d.as_ref(), &mut kw)?)
        }
        "DictReader" => {
            let fieldnames = args.next().or_else(|| take_kw(&mut kw, "fieldnames")).unwrap_or(Value::None);
            let restkey = args.next().or_else(|| take_kw(&mut kw, "restkey")).unwrap_or(Value::None);
            let restval = args.next().or_else(|| take_kw(&mut kw, "restval")).unwrap_or(Value::None);
            let fieldnames = match fieldnames {
                Value::None => None,
                names => Some(field_list(interp, names)?),
            };
            let d = take_dialect(&mut args, &mut kw)?;
            let reader = Obj::CsvReader(RefCell::new(new_reader(interp, &file, d.as_ref(), &mut kw)?));
            Obj::DictReader(Box::new(RefCell::new(DictReader {
                reader: Rc::new(reader),
                fieldnames,
                restkey,
                restval,
                line_num: 0,
            })))
        }
        "DictWriter" => {
            let fieldnames = args.next().or_else(|| take_kw(&mut kw, "fieldnames"));
            let Some(fieldnames) = fieldnames else { return unsupported("csv.DictWriter without fieldnames") };
            // A dictionary or its keys stay as they are, so that keys added later count.
            let fieldnames =
                if dict_keys(&fieldnames).is_some() { fieldnames } else { field_list(interp, fieldnames)? };
            let restval = args.next().or_else(|| take_kw(&mut kw, "restval")).unwrap_or_else(|| Value::str(""));
            let action = args.next().or_else(|| take_kw(&mut kw, "extrasaction"));
            let raise_extra = match &action {
                None => true,
                Some(Value::Str(action)) => match action.to_lowercase().as_str() {
                    "raise" => true,
                    "ignore" => false,
                    other if other.is_ascii() => {
                        return Err(Interp::exc(
                            ExcKind::ValueError,
                            format!("extrasaction ({other}) must be 'raise' or 'ignore'"),
                        ));
                    }
                    _ => return unsupported("csv extrasaction value"),
                },
                Some(_) => return unsupported("csv extrasaction value"),
            };
            let d = take_dialect(&mut args, &mut kw)?;
            let writer = Obj::CsvWriter(new_writer(&file, d.as_ref(), &mut kw)?);
            Obj::DictWriter(DictWriter { writer: Rc::new(writer), fieldnames, restval, raise_extra })
        }
        _ => return unsupported(format!("csv.{name}")),
    };
    Ok(Value::Obj(Rc::new(obj)))
}

/// `fieldnames`: a list or tuple is kept (and sees later changes, as in `CPython`), an
/// iterator is drained into a list.
fn field_list(interp: &mut Interp, names: Value) -> R<Value> {
    match names {
        Value::List(_) | Value::Tuple(_) => Ok(names),
        Value::Iter(_) => Ok(Value::list(interp.collect_values(&names)?)),
        _ => unsupported("csv fieldnames type"),
    }
}

fn new_reader(interp: &mut Interp, file: &Value, d: Option<&Value>, kw: &mut Kw) -> R<Reader> {
    let dialect = dialect(d, kw, false)?;
    let source = match file {
        Value::Obj(obj) if matches!(&**obj, Obj::File(_) | Obj::Stream(0)) => interp.iter_value(file)?,
        Value::List(_) | Value::Tuple(_) | Value::Iter(_) => interp.iter_value(file)?,
        _ => return unsupported("csv.reader source type"),
    };
    Ok(Reader { source, dialect, line_num: 0 })
}

fn new_writer(file: &Value, d: Option<&Value>, kw: &mut Kw) -> R<Writer> {
    let dialect = dialect(d, kw, true)?;
    match file {
        Value::Obj(obj) if matches!(&**obj, Obj::File(_) | Obj::Stream(1 | 2)) => {
            Ok(Writer { target: obj.clone(), dialect })
        }
        _ => unsupported("csv.writer target type"),
    }
}

// ------------------------------------------------------------------ reading

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    StartRecord,
    StartField,
    EscapedChar,
    AfterEscapedCrnl,
    InField,
    InQuotedField,
    EscapeInQuotedField,
    QuoteInQuotedField,
    EatCrnl,
}

struct Parser<'a> {
    dialect: &'a Dialect,
    state: State,
    fields: Vec<Value>,
    field: String,
    field_len: usize,
}

impl Parser<'_> {
    fn save_field(&mut self) {
        self.fields.push(Value::string(std::mem::take(&mut self.field)));
        self.field_len = 0;
    }

    fn add_char(&mut self, c: char) -> R<()> {
        if self.field_len >= FIELD_LIMIT {
            return Err(error(format!("field larger than field limit ({FIELD_LIMIT})")));
        }
        self.field.push(c);
        self.field_len = self.field_len.saturating_add(1);
        Ok(())
    }

    /// `parse_process_char`; `None` is the end of a line.
    fn process(&mut self, c: Option<char>) -> R<()> {
        let d = self.dialect;
        let newline = matches!(c, Some('\n' | '\r'));
        let quote = c.is_some() && c == d.quotechar && d.quoting != QUOTE_NONE;
        let escape = c.is_some() && c == d.escapechar;
        let delimiter = c == Some(d.delimiter);
        let end_state = if c.is_none() { State::StartRecord } else { State::EatCrnl };
        match self.state {
            State::StartRecord => {
                if c.is_none() {
                } else if newline {
                    self.state = State::EatCrnl;
                } else {
                    self.state = State::StartField;
                    return self.process(c);
                }
            }
            State::StartField => {
                if newline || c.is_none() {
                    self.save_field();
                    self.state = end_state;
                } else if quote {
                    self.state = State::InQuotedField;
                } else if escape {
                    self.state = State::EscapedChar;
                } else if c == Some(' ') && d.skipinitialspace {
                } else if delimiter {
                    self.save_field();
                } else if let Some(c) = c {
                    self.add_char(c)?;
                    self.state = State::InField;
                }
            }
            State::EscapedChar => {
                if let Some(c @ ('\n' | '\r')) = c {
                    self.add_char(c)?;
                    self.state = State::AfterEscapedCrnl;
                } else {
                    self.add_char(c.unwrap_or('\n'))?;
                    self.state = State::InField;
                }
            }
            State::AfterEscapedCrnl if c.is_none() => {}
            State::AfterEscapedCrnl | State::InField => {
                if newline || c.is_none() {
                    self.save_field();
                    self.state = end_state;
                } else if escape {
                    self.state = State::EscapedChar;
                } else if delimiter {
                    self.save_field();
                    self.state = State::StartField;
                } else if let Some(c) = c {
                    // As in `_csv.c`, the state stays: after an escaped line break, later line
                    // ends keep extending the field.
                    self.add_char(c)?;
                }
            }
            State::InQuotedField | State::EscapeInQuotedField | State::QuoteInQuotedField => {
                return self.process_quoted(c, quote, delimiter, newline);
            }
            State::EatCrnl => {
                if newline {
                } else if c.is_none() {
                    self.state = State::StartRecord;
                } else {
                    return Err(error(
                        "new-line character seen in unquoted field - do you need to open the file with newline=''?",
                    ));
                }
            }
        }
        Ok(())
    }
    /// `parse_process_char` inside a quoted field.
    fn process_quoted(&mut self, c: Option<char>, quote: bool, delimiter: bool, newline: bool) -> R<()> {
        let d = self.dialect;
        let escape = c.is_some() && c == d.escapechar;
        let end_state = if c.is_none() { State::StartRecord } else { State::EatCrnl };
        match self.state {
            State::InQuotedField => {
                if c.is_none() {
                } else if escape {
                    self.state = State::EscapeInQuotedField;
                } else if quote {
                    self.state = if d.doublequote { State::QuoteInQuotedField } else { State::InField };
                } else if let Some(c) = c {
                    self.add_char(c)?;
                }
            }
            State::EscapeInQuotedField => {
                self.add_char(c.unwrap_or('\n'))?;
                self.state = State::InQuotedField;
            }
            State::QuoteInQuotedField => {
                if quote {
                    if let Some(c) = c {
                        self.add_char(c)?;
                    }
                    self.state = State::InQuotedField;
                } else if delimiter {
                    self.save_field();
                    self.state = State::StartField;
                } else if newline || c.is_none() {
                    self.save_field();
                    self.state = end_state;
                } else if !d.strict
                    && let Some(c) = c
                {
                    self.add_char(c)?;
                    self.state = State::InField;
                } else {
                    let quotechar = d.quotechar.unwrap_or('"');
                    return Err(error(format!("'{}' expected after '{quotechar}'", d.delimiter)));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// `Reader_iternext`: the next record, or `None` at the end of the input.
fn reader_next(interp: &mut Interp, reader: &RefCell<Reader>) -> R<Option<Value>> {
    let (source, dialect) = {
        let r = reader.borrow();
        (r.source.clone(), r.dialect.clone())
    };
    let mut parser =
        Parser { dialect: &dialect, state: State::StartRecord, fields: Vec::new(), field: String::new(), field_len: 0 };
    loop {
        let Some(line) = interp.next(&source)? else {
            if parser.field_len != 0 || parser.state == State::InQuotedField {
                if dialect.strict {
                    return Err(error("unexpected end of data"));
                }
                parser.save_field();
                break;
            }
            return Ok(None);
        };
        let Value::Str(line) = line else {
            return Err(error(format!(
                "iterator should return strings, not {} (the file should be opened in text mode)",
                line.type_name()
            )));
        };
        {
            let mut r = reader.borrow_mut();
            r.line_num = r.line_num.saturating_add(1);
        }
        for c in line.chars() {
            parser.process(Some(c))?;
        }
        parser.process(None)?;
        if parser.state == State::StartRecord {
            break;
        }
    }
    Ok(Some(Value::list(parser.fields)))
}

/// `DictReader.fieldnames`: reads the header row on first use.
fn dict_fieldnames(interp: &mut Interp, cell: &RefCell<DictReader>) -> R<Value> {
    let (reader, missing) = {
        let dr = cell.borrow();
        (dr.reader.clone(), dr.fieldnames.is_none())
    };
    let Obj::CsvReader(inner) = &*reader else { return unsupported("csv.DictReader state") };
    if missing && let Some(header) = reader_next(interp, inner)? {
        cell.borrow_mut().fieldnames = Some(header);
    }
    let line_num = inner.borrow().line_num;
    let mut dr = cell.borrow_mut();
    dr.line_num = line_num;
    Ok(dr.fieldnames.clone().unwrap_or(Value::None))
}

fn sequence_items(value: &Value) -> R<Vec<Value>> {
    match value {
        Value::List(items) => Ok(items.borrow().clone()),
        Value::Tuple(items) => Ok(items.to_vec()),
        _ => {
            let Some(dict) = dict_keys(value) else { return unsupported("csv fieldnames type") };
            Ok(dict.borrow().map.keys().map(|key| key.0.clone()).collect())
        }
    }
}

/// The dictionary whose keys `value` lists: itself, or the one its `keys()` came from.
fn dict_keys(value: &Value) -> Option<&Rc<RefCell<Dict>>> {
    match value {
        Value::Dict(dict) => Some(dict),
        Value::Obj(obj) if let Obj::DictView(ViewKind::Keys, dict) = &**obj => Some(dict),
        _ => None,
    }
}

fn key(value: Value) -> R<Key> {
    Key::new(value).map_err(|_| Ex::Unsupported("unhashable csv field name".into()))
}

/// `DictReader.__next__`.
fn dict_reader_next(interp: &mut Interp, cell: &RefCell<DictReader>) -> R<Option<Value>> {
    if cell.borrow().line_num == 0 {
        dict_fieldnames(interp, cell)?;
    }
    let reader = cell.borrow().reader.clone();
    let Obj::CsvReader(inner) = &*reader else { return unsupported("csv.DictReader state") };
    let Some(mut row) = reader_next(interp, inner)? else { return Ok(None) };
    let line_num = inner.borrow().line_num;
    cell.borrow_mut().line_num = line_num;
    let row = loop {
        let items = sequence_items(&row)?;
        if !items.is_empty() {
            break items;
        }
        let Some(next) = reader_next(interp, inner)? else { return Ok(None) };
        row = next;
    };
    let names = sequence_items(&dict_fieldnames(interp, cell)?)?;
    let mut map = Map::default();
    for (name, value) in names.iter().zip(&row) {
        map.insert(key(name.clone())?, value.clone());
    }
    let (restkey, restval) = {
        let dr = cell.borrow();
        (dr.restkey.clone(), dr.restval.clone())
    };
    if let Some(extra) = row.get(names.len()..).filter(|extra| !extra.is_empty()) {
        map.insert(key(restkey)?, Value::list(extra.to_vec()));
    } else {
        for name in names.iter().skip(row.len()) {
            map.insert(key(name.clone())?, restval.clone());
        }
    }
    Ok(Some(Value::dict(map)))
}

/// Whether `value` is a csv reader, which works with `next()` as its own iterator.
pub fn is_reader(value: &Value) -> bool {
    matches!(value, Value::Obj(obj) if matches!(&**obj, Obj::CsvReader(_) | Obj::DictReader(_)))
}

/// The next row of a `reader` or `DictReader`.
pub fn next(interp: &mut Interp, obj: &Obj) -> R<Option<Value>> {
    match obj {
        Obj::CsvReader(reader) => reader_next(interp, reader),
        // `DictReader` is a Python class: its frames show in a traceback.
        Obj::DictReader(reader) => super::modules::through_library(dict_reader_next(interp, reader)),
        _ => unsupported("csv iteration"),
    }
}

// ------------------------------------------------------------------ writing

/// Whether `PyNumber_Check` holds, for `QUOTE_NONNUMERIC`.
fn is_number(value: &Value) -> R<bool> {
    match value {
        Value::Int(_) | Value::Float(_) | Value::Bool(_) => Ok(true),
        Value::Instance(_) | Value::Obj(_) | Value::Class(_) => unsupported("csv numeric check of an object"),
        _ => Ok(false),
    }
}

/// `join_append`: adds one field to `record`.
/// The ASCII characters that make a field need quoting or escaping, as bits, or `None` when one of
/// them is outside ASCII.
fn ascii_specials(d: &Dialect) -> Option<u128> {
    let mut mask = 0_u128;
    let chars = [Some(d.delimiter), d.quotechar, d.escapechar, Some('\n'), Some('\r')];
    for c in chars.into_iter().flatten().chain(d.lineterminator.chars()) {
        mask |= 1_u128.checked_shl(u32::from(c)).filter(|_| c.is_ascii())?;
    }
    Some(mask)
}

/// Whether `field` holds none of the characters in `specials`. Bytes of non-ASCII characters are
/// all at least 0x80, so they never match an ASCII special.
fn plain_field(field: &str, specials: Option<u128>) -> bool {
    specials.is_some_and(|mask| {
        !field.bytes().any(|b| b.is_ascii() && mask.checked_shr(u32::from(b)).is_some_and(|bits| bits & 1 == 1))
    })
}

fn append_field(
    d: &Dialect,
    specials: Option<u128>,
    record: &mut String,
    first: bool,
    field: &str,
    mut quoted: bool,
) -> R<()> {
    if plain_field(field, specials) {
        // Nothing to escape and nothing that forces quotes: the slow path below would copy it as is.
        if !first {
            record.push(d.delimiter);
        }
        let quotechar = d.quotechar.filter(|_| quoted);
        record.extend(quotechar);
        record.push_str(field);
        record.extend(quotechar);
        return Ok(());
    }
    let special = |c: char| {
        c == d.delimiter
            || Some(c) == d.escapechar
            || Some(c) == d.quotechar
            || matches!(c, '\n' | '\r')
            || d.lineterminator.contains(c)
    };
    // The first pass of `join_append_data` decides whether the field is quoted and raises
    // for a character that needs an escape character the dialect lacks.
    for c in field.chars().filter(|&c| special(c)) {
        let escape = if d.quoting == QUOTE_NONE {
            true
        } else {
            let escape = (Some(c) == d.quotechar && !d.doublequote) || (Some(c) == d.escapechar);
            if !escape {
                quoted = true;
            }
            escape
        };
        if escape && d.escapechar.is_none() {
            return Err(error("need to escape, but no escapechar set"));
        }
    }
    if !first {
        record.push(d.delimiter);
    }
    let quotechar = d.quotechar.filter(|_| quoted);
    record.extend(quotechar);
    for c in field.chars() {
        if special(c) {
            if d.quoting == QUOTE_NONE {
                record.extend(d.escapechar);
            } else if Some(c) == d.quotechar {
                if d.doublequote {
                    record.push(c);
                } else {
                    record.extend(d.escapechar);
                }
            } else if Some(c) == d.escapechar {
                record.extend(d.escapechar);
            }
        }
        record.push(c);
    }
    record.extend(quotechar);
    Ok(())
}

/// `csv_writerow`.
fn writerow(interp: &mut Interp, writer: &Writer, row: &Value) -> R<Value> {
    let d = &writer.dialect;
    let iter = match interp.iter_value(row) {
        Ok(iter) => iter,
        Err(Ex::Py(e)) if e.kind == ExcKind::TypeError => {
            return Err(error(format!("iterable expected, not {}", row.type_name())));
        }
        Err(e) => return Err(e),
    };
    let specials = ascii_specials(d);
    let mut record = String::new();
    let mut fields = 0_usize;
    let mut null_field = false;
    while let Some(field) = interp.next(&iter)? {
        let plain = super::enums::plain(&field);
        // A string is written as it is, whatever `str` makes of it.
        let (field, number) = match plain {
            Some(Value::Str(text)) => (Value::Str(text), None),
            number => (field, number),
        };
        let quoted = match d.quoting {
            QUOTE_NONNUMERIC => !is_number(number.as_ref().unwrap_or(&field))?,
            QUOTE_ALL => true,
            QUOTE_STRINGS => matches!(field, Value::Str(_)),
            QUOTE_NOTNULL => !matches!(field, Value::None),
            _ => false,
        };
        null_field = matches!(field, Value::None);
        let text = match &field {
            Value::None => std::borrow::Cow::Borrowed(""),
            Value::Str(s) => std::borrow::Cow::Borrowed(&**s),
            other => std::borrow::Cow::Owned(interp.str_value(other)?),
        };
        append_field(d, specials, &mut record, fields == 0, &text, quoted)?;
        fields = fields.saturating_add(1);
    }
    if fields > 0 && record.is_empty() {
        if d.quoting == QUOTE_NONE || (null_field && matches!(d.quoting, QUOTE_STRINGS | QUOTE_NOTNULL)) {
            return Err(error("single empty field record must be quoted"));
        }
        append_field(d, specials, &mut record, true, "", true)?;
    }
    record.push_str(&d.lineterminator);
    super::modules::object_method(interp, &writer.target, "write", vec![Value::string(record)], Vec::new())
}

fn rows(interp: &mut Interp, rows: &Value, mut write: impl FnMut(&mut Interp, &Value) -> R<Value>) -> R<Value> {
    let iter = interp.iter_value(rows)?;
    while let Some(row) = interp.next(&iter)? {
        write(interp, &row)?;
    }
    Ok(Value::None)
}

/// `DictWriter._dict_to_list` followed by `writerow`.
fn dict_writerow(interp: &mut Interp, dw: &DictWriter, row: &Value) -> R<Value> {
    let Value::Dict(dict) = row else { return unsupported("csv.DictWriter row type") };
    let names = sequence_items(&dw.fieldnames)?;
    let values = {
        let dict = dict.borrow();
        if dw.raise_extra {
            let mut wanted = KeySet::default();
            for name in &names {
                wanted.insert(key(name.clone())?);
            }
            let wrong: KeySet = dict.map.keys().filter(|k| !wanted.contains(*k)).cloned().collect();
            if !wrong.is_empty() {
                let Some(order) = set_order_checked(&wrong) else {
                    return unsupported("order of unexpected csv fields");
                };
                let mut listed = Vec::with_capacity(order.len());
                for name in &order {
                    listed.push(interp.repr(name)?);
                }
                return Err(Interp::exc(
                    ExcKind::ValueError,
                    format!("dict contains fields not in fieldnames: {}", listed.join(", ")),
                ));
            }
        }
        names
            .iter()
            .map(|name| Ok(dict.map.get(&key(name.clone())?).cloned().unwrap_or_else(|| dw.restval.clone())))
            .collect::<R<Vec<_>>>()?
    };
    let Obj::CsvWriter(writer) = &*dw.writer else { return unsupported("csv.DictWriter state") };
    writerow(interp, writer, &Value::list(values))
}

// ------------------------------------------------------------------ attributes and methods

pub fn attr(interp: &mut Interp, obj: &Obj, name: &str) -> R<Option<Value>> {
    Ok(match (obj, name) {
        (Obj::CsvReader(r), "line_num") => Some(Value::Int(r.borrow().line_num)),
        (Obj::DictReader(r), "line_num") => Some(Value::Int(r.borrow().line_num)),
        (Obj::DictReader(r), "fieldnames") => Some(super::modules::through_library(dict_fieldnames(interp, r))?),
        (Obj::DictReader(r), "reader") => Some(Value::Obj(r.borrow().reader.clone())),
        (Obj::DictReader(r), "restkey") => Some(r.borrow().restkey.clone()),
        (Obj::DictReader(r), "restval") => Some(r.borrow().restval.clone()),
        (Obj::DictWriter(w), "fieldnames") => Some(w.fieldnames.clone()),
        (Obj::DictWriter(w), "restval") => Some(w.restval.clone()),
        (Obj::DictWriter(w), "writer") => Some(Value::Obj(w.writer.clone())),
        _ => None,
    })
}

pub fn method(interp: &mut Interp, obj: &Rc<Obj>, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    if !kw.is_empty() {
        return unsupported(format!("keyword arguments to csv {name}"));
    }
    match (&**obj, name, args) {
        (Obj::CsvWriter(w), "writerow", [row]) => writerow(interp, w, row),
        (Obj::CsvWriter(w), "writerows", [rows_value]) => {
            rows(interp, rows_value, |interp, row| writerow(interp, w, row))
        }
        (Obj::DictWriter(w), "writerow", [row]) => dict_writerow(interp, w, row),
        (Obj::DictWriter(w), "writerows", [rows_value]) => {
            rows(interp, rows_value, |interp, row| dict_writerow(interp, w, row))
        }
        (Obj::DictWriter(w), "writeheader", []) => {
            let names = sequence_items(&w.fieldnames)?;
            let mut header = Map::default();
            for name in names {
                header.insert(key(name.clone())?, name);
            }
            dict_writerow(interp, w, &Value::dict(header))
        }
        _ => super::builtins::no_method(interp, &Value::Obj(obj.clone()), name),
    }
}
