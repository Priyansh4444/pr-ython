//! Whole-program SQLite reports. The connection is always private and in memory.
//! A file-backed report must explicitly declare an immutable SQLite URI.
use super::ast::{Arg, BinOp, Expr, Module, StmtKind, UnaryOp};
use super::interp::Interp;
use super::value::Value;
use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::{Value as Parameter, ValueRef};
use rusqlite::{Connection, MAIN_DB, params_from_iter};
use std::collections::HashMap;

const REPORT_LIMIT: usize = 4 << 20;

#[derive(Clone, Copy, PartialEq)]
enum Binding {
    Sqlite,
    Connect,
    Sys,
    Path,
    Connection,
    Cursor,
    Result,
}

enum Database {
    Memory,
    Immutable(String),
}

struct Query<'a> {
    text: &'a str,
    sql: Sql<'a>,
    bindings: Vec<Parameter>,
}

struct Fetch {
    all: bool,
    indexes: Vec<usize>,
}

enum Step<'a> {
    Write(Query<'a>),
    Fetch(Query<'a>, Fetch, Option<&'a str>),
    Print(&'a str, Vec<usize>),
}

struct Plan<'a> {
    database: Database,
    steps: Vec<Step<'a>>,
}

pub fn run(module: &Module, argv: &[String], interp: &mut Interp) -> Option<String> {
    let plan = plan(module, argv)?;
    let mut db = Connection::open_in_memory().ok()?;
    let memory = matches!(plan.database, Database::Memory);
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .ok()?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .ok()?;
    db.execute_batch("PRAGMA temp_store=MEMORY").ok()?;
    if let Database::Immutable(path) = plan.database {
        // The checked reader rejects large/nonregular files. A serialized image
        // cannot represent a WAL, so defer the original open to CPython in that case.
        // SQLite's Unix VFS can also reject paths that a normal OS read accepts.
        let absolute = std::path::absolute(&path).ok()?;
        let resolved = std::fs::canonicalize(&path).ok()?;
        if absolute.as_os_str().len() >= 500 || resolved.as_os_str().len() >= 500 {
            return None;
        }
        let bytes = super::fs::read_bounded_regular_file(interp, &path).ok()?;
        if !bytes.starts_with(b"SQLite format 3\0") || bytes.get(18..20)? != [1, 1] {
            return None;
        }
        db.deserialize_read_exact(MAIN_DB, &bytes[..], bytes.len(), true)
            .ok()?;
    }
    db.authorizer(Some(move |ctx: AuthContext<'_>| authorize(ctx, memory)))
        .ok()?;

    let mut results = HashMap::new();
    let mut output = String::new();
    let mut budget = REPORT_LIMIT;
    for step in plan.steps {
        match step {
            Step::Write(query) => {
                db.prepare_cached(query.text)
                    .ok()?
                    .execute(params_from_iter(&query.bindings))
                    .ok()?;
            }
            Step::Fetch(query, fetch, target) => {
                let value = read(&db, &query, &fetch, &mut budget)?;
                if let Some(name) = target {
                    results.insert(name, value);
                } else {
                    output.push_str(&interp.to_str(&value).ok()?);
                    output.push('\n');
                }
            }
            Step::Print(name, indexes) => {
                let value = indexed(results.get(name)?.clone(), &indexes)?;
                output.push_str(&interp.to_str(&value).ok()?);
                output.push('\n');
            }
        }
        if output.len() > REPORT_LIMIT {
            return None;
        }
    }
    Some(output)
}

fn authorize(ctx: AuthContext<'_>, memory: bool) -> Authorization {
    if ctx.accessor.is_some() || ctx.database_name.is_some_and(|name| name != "main") {
        return Authorization::Deny;
    }
    let allowed = match ctx.action {
        AuthAction::Select | AuthAction::Read { .. } => true,
        AuthAction::Function { function_name } => function_name.eq_ignore_ascii_case("count"),
        AuthAction::Insert { .. } | AuthAction::CreateTable { .. } => memory,
        AuthAction::Update { table_name, .. } => memory && table_name == "sqlite_master",
        _ => false,
    };
    if allowed {
        Authorization::Allow
    } else {
        Authorization::Deny
    }
}

fn plan<'a>(module: &'a Module, argv: &[String]) -> Option<Plan<'a>> {
    let mut names = HashMap::new();
    let mut database = None;
    let mut steps = Vec::new();
    let mut pending = None;
    let mut closed = false;
    let mut context = false;
    if module.body.len() > 256 {
        return None;
    }
    let mut statements = module.body.iter();
    while let Some(statement) = statements.next() {
        if closed {
            return None;
        }
        match &statement.kind {
            StmtKind::Import(imports) if database.is_none() => {
                for (module, local, _) in imports {
                    let kind = match module.as_ref() {
                        "sqlite3" => Binding::Sqlite,
                        "sys" => Binding::Sys,
                        _ => return None,
                    };
                    bind(&mut names, &local.id, kind)?;
                }
            }
            StmtKind::ImportFrom(module, imports) if database.is_none() => {
                for (member, local) in imports {
                    let kind = match (module.as_ref(), member.as_ref()) {
                        ("sqlite3", "connect") => Binding::Connect,
                        ("pathlib", "Path") => Binding::Path,
                        _ => return None,
                    };
                    bind(&mut names, &local.id, kind)?;
                }
            }
            StmtKind::With(items, body) if database.is_none() && statements.len() == 0 => {
                let [(expr, Some(Expr::Name(target)))] = &items[..] else {
                    return None;
                };
                if body.len() > 256 {
                    return None;
                }
                database = Some(connect(expr, argv, &names)?);
                bind(&mut names, &target.id, Binding::Connection)?;
                statements = body.iter();
                context = true;
            }
            StmtKind::Assign(targets, expr) => {
                let [Expr::Name(target)] = targets.as_slice() else {
                    return None;
                };
                let name = target.id.as_ref();
                if database.is_none() {
                    database = Some(connect(expr, argv, &names)?);
                    bind(&mut names, name, Binding::Connection)?;
                } else if let Some((object, "cursor", [])) = method(expr) {
                    if pending.is_some() || names.get(named(object)?) != Some(&Binding::Connection)
                    {
                        return None;
                    }
                    bind(&mut names, name, Binding::Cursor)?;
                } else {
                    let (query, fetch) = fetched(expr, &names, argv, &mut pending)?;
                    bind(&mut names, name, Binding::Result)?;
                    steps.push(Step::Fetch(query, fetch, Some(name)));
                }
            }
            StmtKind::Expr(expr) if database.is_some() => {
                if let Expr::Call(func, args) = expr
                    && named(func) == Some("print")
                {
                    let [Arg::Pos(arg)] = args.as_slice() else {
                        return None;
                    };
                    let (root, indexes) = subscripts(arg)?;
                    if let Some(name) = named(root) {
                        if pending.is_some() || names.get(name) != Some(&Binding::Result) {
                            return None;
                        }
                        steps.push(Step::Print(name, indexes));
                    } else {
                        let (query, fetch) = fetched(arg, &names, argv, &mut pending)?;
                        steps.push(Step::Fetch(query, fetch, None));
                    }
                } else {
                    if pending.is_some() {
                        return None;
                    }
                    let (object, method, args) = method(expr)?;
                    let name = named(object)?;
                    match (names.get(name)?, method) {
                        (Binding::Connection, "close") if args.is_empty() && !context => {
                            closed = true
                        }
                        (Binding::Connection, "commit")
                            if args.is_empty() && matches!(database, Some(Database::Memory)) => {}
                        (Binding::Cursor, "close") if args.is_empty() => {
                            names.remove(name);
                        }
                        (kind @ (Binding::Cursor | Binding::Connection), "execute") => {
                            let query = execute(args, argv, &names)?;
                            match query.sql {
                                Sql::Select(_) if *kind == Binding::Cursor => {
                                    pending = Some((name, query))
                                }
                                Sql::Create(_) | Sql::Insert
                                    if matches!(database, Some(Database::Memory)) =>
                                {
                                    steps.push(Step::Write(query))
                                }
                                _ => return None,
                            }
                        }
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
    }
    if pending.is_some() || !steps.iter().any(|s| matches!(s, Step::Fetch(..))) {
        return None;
    }
    Some(Plan {
        database: database?,
        steps,
    })
}

fn bind<'a>(names: &mut HashMap<&'a str, Binding>, name: &'a str, binding: Binding) -> Option<()> {
    if name == "print" || name.starts_with("__") || names.insert(name, binding).is_some() {
        return None;
    }
    Some(())
}

fn named(expr: &Expr) -> Option<&str> {
    if let Expr::Name(name) = expr {
        Some(&name.id)
    } else {
        None
    }
}

fn method(expr: &Expr) -> Option<(&Expr, &str, &[Arg])> {
    let Expr::Call(func, args) = expr else {
        return None;
    };
    let Expr::Attr(obj, method) = &**func else {
        return None;
    };
    Some((obj, method, args))
}

fn connect(expr: &Expr, argv: &[String], names: &HashMap<&str, Binding>) -> Option<Database> {
    let Expr::Call(func, args) = expr else {
        return None;
    };
    match &**func {
        Expr::Attr(object, member)
            if member.as_ref() == "connect"
                && names.get(named(object)?) == Some(&Binding::Sqlite) => {}
        Expr::Name(name) if names.get(name.id.as_ref()) == Some(&Binding::Connect) => {}
        _ => return None,
    }
    let [Arg::Pos(input), rest @ ..] = &args[..] else {
        return None;
    };
    let uri = match rest {
        [] => false,
        [Arg::Kw(name, Expr::Const(Value::Bool(true)))] if name.as_ref() == "uri" => true,
        _ => return None,
    };
    let input = string(input, argv, names)?;
    if input == ":memory:" {
        return Some(Database::Memory);
    }
    if !uri {
        return None;
    }
    Some(Database::Immutable(immutable_path(&input)?))
}

fn string(expr: &Expr, argv: &[String], names: &HashMap<&str, Binding>) -> Option<String> {
    match expr {
        Expr::Const(Value::Str(text)) => Some(text.to_string()),
        Expr::Bin(BinOp::Add, left, right) => {
            let mut text = string(left, argv, names)?;
            text.push_str(&string(right, argv, names)?);
            Some(text)
        }
        Expr::Sub(array, index) => {
            let Expr::Attr(object, attr) = &**array else {
                return None;
            };
            let Expr::Const(Value::Int(index)) = &**index else {
                return None;
            };
            if attr.as_ref() != "argv" || names.get(named(object)?) != Some(&Binding::Sys) {
                return None;
            }
            Some(argv.get(usize::try_from(*index).ok()?)?.clone())
        }
        Expr::Call(..) => {
            let (object, "as_uri", []) = method(expr)? else {
                return None;
            };
            let Expr::Call(path, args) = object else {
                return None;
            };
            let [Arg::Pos(arg)] = &args[..] else {
                return None;
            };
            if names.get(named(path)?) != Some(&Binding::Path) {
                return None;
            }
            let path = string(arg, argv, names)?;
            let relative = path.strip_prefix('/')?;
            if relative
                .split('/')
                .any(|part| part.is_empty() || part == ".")
            {
                return None;
            }
            let mut uri = String::from("file://");
            for byte in path.bytes() {
                if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
                    uri.push(char::from(byte));
                } else {
                    use std::fmt::Write;
                    write!(uri, "%{byte:02X}").ok()?;
                }
            }
            Some(uri)
        }
        _ => None,
    }
}

fn immutable_path(uri: &str) -> Option<String> {
    let (path, query) = uri.strip_prefix("file:")?.split_once('?')?;
    if !matches!(
        query,
        "immutable=1" | "immutable=1&mode=ro" | "mode=ro&immutable=1"
    ) || path.contains('#')
    {
        return None;
    }
    // An authority or encoded NUL can change the path SQLite actually opens.
    let path = if let Some(rest) = path.strip_prefix("//") {
        if !rest.starts_with('/') {
            return None;
        }
        rest
    } else {
        path
    };
    if path.is_empty() || path == ":memory:" {
        return None;
    }
    let mut decoded = Vec::new();
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        let b = if b == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            ((hi << 4) | lo) as u8
        } else {
            b
        };
        if b == 0 {
            return None;
        }
        decoded.push(b);
    }
    let path = String::from_utf8(decoded).ok()?;
    (path != ":memory:").then_some(path)
}

fn subscripts(mut expr: &Expr) -> Option<(&Expr, Vec<usize>)> {
    let mut indexes = Vec::new();
    while let Expr::Sub(base, index) = expr {
        let Expr::Const(Value::Int(index)) = &**index else {
            return None;
        };
        indexes.push(usize::try_from(*index).ok()?);
        expr = base;
    }
    indexes.reverse();
    Some((expr, indexes))
}

fn fetched<'a>(
    expr: &'a Expr,
    names: &HashMap<&str, Binding>,
    argv: &[String],
    pending: &mut Option<(&'a str, Query<'a>)>,
) -> Option<(Query<'a>, Fetch)> {
    let (expr, indexes) = subscripts(expr)?;
    let (cursor, method_name, []) = method(expr)? else {
        return None;
    };
    let all = match method_name {
        "fetchall" => true,
        "fetchone" => false,
        _ => return None,
    };
    let query = if let Some((name, query)) = pending.take() {
        if named(cursor)? != name {
            return None;
        }
        query
    } else {
        let (object, "execute", args) = method(cursor)? else {
            return None;
        };
        if !matches!(
            names.get(named(object)?),
            Some(Binding::Connection | Binding::Cursor)
        ) {
            return None;
        }
        execute(args, argv, names)?
    };
    matches!(query.sql, Sql::Select(_)).then_some((query, Fetch { all, indexes }))
}

fn execute<'a>(
    args: &'a [Arg],
    argv: &[String],
    names: &HashMap<&str, Binding>,
) -> Option<Query<'a>> {
    let [Arg::Pos(Expr::Const(Value::Str(text))), rest @ ..] = args else {
        return None;
    };
    let bindings = match rest {
        [] => vec![],
        [Arg::Pos(Expr::Tuple(params) | Expr::List(params))] => params
            .iter()
            .map(|e| parameter(e, argv, names))
            .collect::<Option<_>>()?,
        _ => return None,
    };
    Some(Query {
        text,
        sql: parse_sql(text)?,
        bindings,
    })
}

fn parameter(expr: &Expr, argv: &[String], names: &HashMap<&str, Binding>) -> Option<Parameter> {
    match expr {
        Expr::Const(Value::None) => Some(Parameter::Null),
        Expr::Const(Value::Int(n)) => Some(Parameter::Integer(*n)),
        Expr::Const(Value::Bool(b)) => Some(Parameter::Integer(i64::from(*b))),
        Expr::Const(Value::Float(n)) if n.is_finite() => Some(Parameter::Real(*n)),
        Expr::Const(Value::Bytes(b)) => Some(Parameter::Blob(b.to_vec())),
        Expr::Unary(UnaryOp::Neg, value) => match parameter(value, argv, names)? {
            Parameter::Integer(n) => Some(Parameter::Integer(n.checked_neg()?)),
            Parameter::Real(n) => Some(Parameter::Real(-n)),
            _ => None,
        },
        _ => Some(Parameter::Text(string(expr, argv, names)?)),
    }
}

enum Sql<'a> {
    Create(Schema<'a>),
    Insert,
    Select(Select<'a>),
}

struct Schema<'a> {
    table: &'a str,
    columns: Vec<(&'a str, bool)>, // true for an INTEGER PRIMARY KEY (rowid alias)
}

impl Schema<'_> {
    fn unique(&self, name: &str) -> bool {
        self.columns
            .iter()
            .find(|(col, _)| col.eq_ignore_ascii_case(name))
            .map_or_else(
                || {
                    ["rowid", "_rowid_", "oid"]
                        .iter()
                        .any(|s| name.eq_ignore_ascii_case(s))
                },
                |(_, key)| *key,
            )
    }
}

struct Select<'a> {
    table: Option<&'a str>,
    count: bool,
    equal: Option<&'a str>,
    order: Vec<&'a str>,
}

// A small grammar keeps engine-specific expressions, pragmas, virtual tables,
// multi-statements and all user-supplied functions outside the native surface.
struct Tokens<'a>(std::vec::IntoIter<&'a str>);

impl<'a> Tokens<'a> {
    fn new(sql: &'a str) -> Option<Self> {
        if sql.len() > 32768 || sql.contains('\0') {
            return None;
        }
        let mut tokens = Vec::new();
        let mut rest = sql.as_bytes();
        while !rest.is_empty() {
            let len = match rest[0] {
                b if b.is_ascii_whitespace() => {
                    rest = &rest[1..];
                    continue;
                }
                b if b.is_ascii_alphabetic() || b == b'_' => rest
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                    .count(),
                b'0'..=b'9' => rest.iter().take_while(|b| b.is_ascii_digit()).count(),
                b'\'' => {
                    let mut i = 1;
                    loop {
                        i += memchr::memchr(b'\'', rest.get(i..)?)? + 1;
                        if rest.get(i) != Some(&b'\'') {
                            break;
                        }
                        i += 1;
                    }
                    i
                }
                b'<' | b'>' | b'!' if rest.get(1) == Some(&b'=') => 2,
                b'<' if rest.get(1) == Some(&b'>') => 2,
                b'(' | b')' | b',' | b'*' | b'?' | b'=' | b'>' | b'<' | b'-' | b';' => 1,
                _ => return None,
            };
            tokens.push(std::str::from_utf8(&rest[..len]).ok()?);
            rest = &rest[len..];
        }
        Some(Self(tokens.into_iter()))
    }

    fn take(&mut self, token: &str) -> bool {
        if self
            .0
            .as_slice()
            .first()
            .is_some_and(|s| s.eq_ignore_ascii_case(token))
        {
            self.0.next();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &str) -> Option<()> {
        self.take(token).then_some(())
    }

    fn name(&mut self) -> Option<&'a str> {
        let word = self.0.next()?;
        let first = word.as_bytes()[0];
        ((first.is_ascii_alphabetic() || first == b'_')
            && !word
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("sqlite_"))
            && ![
                "CURRENT_DATE",
                "CURRENT_TIME",
                "CURRENT_TIMESTAMP",
                "DISTINCT",
                "ALL",
                "TRUE",
                "FALSE",
                "NULL",
                "NOT",
            ]
            .iter()
            .any(|s| word.eq_ignore_ascii_case(s)))
        .then_some(word)
    }

    fn scalar(&mut self) -> bool {
        if self.take("?") || self.take("NULL") || self.take("TRUE") || self.take("FALSE") {
            return true;
        }
        let count = match self.0.as_slice() {
            ["-", number, ..] if number.parse::<i64>().is_ok() => 2,
            [value, ..] if value.parse::<i64>().is_ok() || value.starts_with('\'') => 1,
            _ => return false,
        };
        self.0.nth(count - 1);
        true
    }
}

fn parse_sql(text: &str) -> Option<Sql<'_>> {
    let mut tokens = Tokens::new(text)?;
    let sql = if tokens.take("SELECT") {
        Sql::Select(select(&mut tokens)?)
    } else if tokens.take("CREATE") {
        tokens.expect("TABLE")?;
        let table = tokens.name()?;
        tokens.expect("(")?;
        let mut columns = Vec::new();
        loop {
            let name = tokens.name()?;
            let integer = tokens.take("INTEGER");
            if !integer {
                for ty in ["TEXT", "BLOB", "REAL", "INT", "NUMERIC"] {
                    if tokens.take(ty) {
                        break;
                    }
                }
            }
            let mut key = false;
            if tokens.take("PRIMARY") {
                if !integer {
                    return None;
                }
                tokens.expect("KEY")?;
                key = true;
            }
            if tokens.take("NOT") {
                tokens.expect("NULL")?
            }
            columns.push((name, key));
            if !tokens.take(",") {
                break;
            }
        }
        tokens.expect(")")?;
        Sql::Create(Schema { table, columns })
    } else if tokens.take("INSERT") {
        tokens.expect("INTO")?;
        tokens.name()?;
        if tokens.take("(") {
            loop {
                tokens.name()?;
                if !tokens.take(",") {
                    break;
                }
            }
            tokens.expect(")")?;
        }
        tokens.expect("VALUES")?;
        loop {
            tokens.expect("(")?;
            loop {
                if !tokens.scalar() {
                    return None;
                }
                if !tokens.take(",") {
                    break;
                }
            }
            tokens.expect(")")?;
            if !tokens.take(",") {
                break;
            }
        }
        Sql::Insert
    } else {
        return None;
    };
    tokens.take(";");
    tokens.0.next().is_none().then_some(sql)
}

fn select<'a>(tokens: &mut Tokens<'a>) -> Option<Select<'a>> {
    let mut count = false;
    let mut columns = false;
    if tokens.0.as_slice().get(1) == Some(&"(") {
        tokens.expect("COUNT")?;
        tokens.expect("(")?;
        tokens.expect("*")?;
        tokens.expect(")")?;
        count = true;
    } else {
        loop {
            if !tokens.scalar() {
                if !tokens.take("*") {
                    tokens.name()?;
                }
                columns = true;
            }
            if !tokens.take(",") {
                break;
            }
        }
    }
    let table = if tokens.take("FROM") {
        Some(tokens.name()?)
    } else {
        None
    };
    if columns && table.is_none() {
        return None;
    }
    let mut equal = None;
    if tokens.take("WHERE") {
        let col = tokens.name()?;
        let op = tokens.0.next()?;
        if !matches!(op, "=" | ">" | "<" | ">=" | "<=" | "<>" | "!=") || !tokens.scalar() {
            return None;
        }
        if op == "=" {
            equal = Some(col)
        }
    }
    let mut order = Vec::new();
    if tokens.take("ORDER") {
        tokens.expect("BY")?;
        loop {
            order.push(tokens.name()?);
            if !tokens.take("ASC") {
                tokens.take("DESC");
            }
            if !tokens.take(",") {
                break;
            }
        }
    }
    if tokens.take("LIMIT") {
        tokens.0.next()?.parse::<u32>().ok()?;
    }
    Some(Select {
        table,
        count,
        equal,
        order,
    })
}

fn read(db: &Connection, query: &Query<'_>, fetch: &Fetch, budget: &mut usize) -> Option<Value> {
    let Sql::Select(select) = &query.sql else {
        return None;
    };
    if let Some(table) = select.table {
        let ddl: String = db
            .query_row(
                "SELECT sql FROM main.sqlite_schema WHERE type='table' AND name=? COLLATE NOCASE",
                [table],
                |row| row.get(0),
            )
            .ok()?;
        let Sql::Create(schema) = parse_sql(&ddl)? else {
            return None;
        };
        if !schema.table.eq_ignore_ascii_case(table) {
            return None;
        }
        // Different SQLite releases may choose different indexes. For multiple
        // rows only accept an explicit ordering that is guaranteed to be unique.
        if !select.count
            && !select.equal.is_some_and(|name| schema.unique(name))
            && !select.order.iter().any(|name| schema.unique(name))
        {
            return None;
        }
    }
    let mut stmt = db.prepare_cached(query.text).ok()?;
    let width = stmt.column_count();
    let mut rows = stmt.query(params_from_iter(&query.bindings)).ok()?;
    let mut items = Vec::new();
    while let Some(row) = rows.next().ok()? {
        *budget = budget.checked_sub(width.checked_mul(32)?.checked_add(32)?)?;
        let mut cells = Vec::with_capacity(width);
        for i in 0..width {
            let value = match row.get_ref(i).ok()? {
                ValueRef::Null => Value::None,
                ValueRef::Integer(n) => Value::Int(n),
                // Keep only decimals with an unambiguous short representation in
                // both interpreters. Other binary floats use CPython's formatter.
                ValueRef::Real(n) if n.abs() <= 1e9 && (n * 4.0).fract() == 0.0 => Value::Float(n),
                ValueRef::Blob(bytes) => {
                    *budget = budget.checked_sub(bytes.len())?;
                    Value::Bytes(bytes.into())
                }
                ValueRef::Text(bytes) => {
                    *budget = budget.checked_sub(bytes.len())?;
                    let s = std::str::from_utf8(bytes).ok()?;
                    if !s
                        .chars()
                        .all(|c| c <= '\u{ff}' || ('\u{4e00}'..='\u{9fff}').contains(&c))
                    {
                        return None;
                    }
                    Value::str(s)
                }
                _ => return None,
            };
            cells.push(value);
        }
        let row = Value::tuple(cells);
        if !fetch.all {
            // CPython advances the SQLite statement before returning this row.
            rows.next().ok()?;
            return indexed(row, &fetch.indexes);
        }
        items.push(row);
    }
    indexed(
        if fetch.all {
            Value::list(items)
        } else {
            Value::None
        },
        &fetch.indexes,
    )
}

fn indexed(mut value: Value, indexes: &[usize]) -> Option<Value> {
    for &index in indexes {
        value = match &value {
            Value::Tuple(row) => row.get(index)?.clone(),
            Value::List(rows) => rows.borrow().get(index)?.clone(),
            _ => return None,
        };
    }
    Some(value)
}
