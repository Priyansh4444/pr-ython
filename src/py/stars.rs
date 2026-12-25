//! `from module import *`: which names it binds, found before anything runs.

use super::ast::{Arg, Expr, Name, Stmt, StmtKind};
use super::imports::{SEARCH_PATH, directory, file_in};
use super::interp::{Ex, R, unsupported};
use super::shared::Text;
use super::value::Value;
use std::path::Path;

/// The names of built-in modules. A program that uses one that is missing here does not know it.
const BUILT_IN: &[(&str, &[&str])] = &[
    ("datetime", &["date", "datetime", "timedelta", "timezone", "UTC"]),
    (
        "math",
        &[
            "acos",
            "asin",
            "atan",
            "atan2",
            "ceil",
            "comb",
            "copysign",
            "cos",
            "cosh",
            "degrees",
            "dist",
            "e",
            "exp",
            "expm1",
            "fabs",
            "factorial",
            "floor",
            "fsum",
            "gcd",
            "hypot",
            "inf",
            "isclose",
            "isfinite",
            "isinf",
            "isnan",
            "isqrt",
            "lcm",
            "log",
            "log10",
            "log1p",
            "log2",
            "nan",
            "nextafter",
            "perm",
            "pi",
            "pow",
            "prod",
            "radians",
            "sin",
            "sinh",
            "sqrt",
            "tan",
            "tanh",
            "tau",
            "trunc",
        ],
    ),
];

/// The files that star imports lead to, which may do so in turn.
const DEPTH: usize = 8;

/// The names that `from module import *` skips.
fn is_private(name: &str) -> bool {
    name.starts_with('_')
}

/// A directory that the statement adds to `sys.path`, and whether it is searched first.
fn added(statement: &Stmt) -> Option<(&str, bool)> {
    let StmtKind::Expr(Expr::Call(function, args, _)) = &statement.kind else { return None };
    let Expr::Attr(path, method) = &**function else { return None };
    if !matches!(**path, Expr::Attr(_, ref name) if *name.id == *SEARCH_PATH) {
        return None;
    }
    match (&*method.id, args.as_slice()) {
        ("insert", [Arg::Pos(Expr::Const(Value::Int(0))), Arg::Pos(Expr::Const(Value::Str(directory)))]) => {
            Some((directory, true))
        }
        ("append", [Arg::Pos(Expr::Const(Value::Str(directory)))]) => Some((directory, false)),
        _ => None,
    }
}

/// Gives the star imports in `body` their names, if the modules can be found in `directories` and
/// those that the program adds. An import that is left without names cannot run.
pub fn fill(body: &mut [Stmt], directories: &mut Vec<String>, depth: usize) -> R<()> {
    for statement in body {
        if let Some((directory, first)) = added(statement) {
            let at = if first { 0 } else { directories.len() };
            directories.insert(at, directory.to_string());
        }
        if let StmtKind::ImportFrom(module, names) = &mut statement.kind
            && names.is_empty()
        {
            *names = match BUILT_IN.iter().find(|(name, _)| *name == &**module) {
                Some((_, known)) => {
                    known.iter().map(|name| (Text::from(*name), Name::new(Text::from(*name)))).collect()
                }
                None => file_names(module, directories, depth)?,
            };
        }
    }
    Ok(())
}

/// The names that the module may define, each marked by an empty name of the attribute.
fn file_names(module: &str, directories: &mut Vec<String>, depth: usize) -> R<Vec<(Text, Name)>> {
    if super::modules::module_static(module).is_some() || depth >= DEPTH || module.contains('.') {
        return Ok(Vec::new());
    }
    for entry in directories.iter() {
        let Some(file) = file_in(&directory(entry)?, module)? else { continue };
        let failed = |reason: String| Ex::Unsupported(format!("module {module}: {reason}"));
        let source = crate::read_source(Path::new(&file)).map_err(|error| failed(error.to_string()))?;
        let parsed = super::parser::parse_module_at(&source, 1, false, module);
        super::lexer::take_warnings();
        let mut parsed = parsed.map_err(|(_, reason)| failed(reason))?;
        fill(&mut parsed.body, directories, depth.saturating_add(1))?;
        let mut names = super::resolve::bound_names(&parsed.body).map_err(failed)?;
        if names.iter().any(|name| &**name == "__all__") {
            return unsupported("a star import from a module with __all__");
        }
        names.retain(|name| !is_private(name));
        names.sort();
        return Ok(names.into_iter().map(|name| (Text::default(), Name::new(name))).collect());
    }
    Ok(Vec::new())
}
