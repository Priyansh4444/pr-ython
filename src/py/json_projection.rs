//! Lower read-only JSON projections from the same Python AST the interpreter uses.
use super::ast::{Arg, CompKind, Expr, Module, StmtKind};
use super::builtins::Kw;
use super::interp::Interp;
use super::json_select::{Reduction, Selected, Step, Wanted};
use super::value::Value;
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum Input<'a> {
    Text(&'a str),
    File(&'a str),
    Argument(usize),
}

struct Print<'a> {
    path: Vec<Step<'a>>,
    format: Format<'a>,
}

enum Format<'a> {
    Display,
    Length,
    Json(Kw),
    Reduce(Option<&'a str>, Reduction),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Import {
    Json,
    Loads,
    Dumps,
    Load,
    Sys,
    Path,
}

type Imports<'a> = HashMap<&'a str, Import>;

pub fn run(module: &Module, argv: &[String], interp: &mut Interp) -> Option<String> {
    let (input, prints) = plan(module)?;
    let owned;
    let source = match input {
        Input::Text(source) => source,
        Input::File(path) => {
            owned = super::fs::read_file(interp, path).ok()?;
            std::str::from_utf8(&owned).ok()?
        }
        Input::Argument(index) => {
            let path = argv.get(index)?;
            owned = super::fs::read_file(interp, path).ok()?;
            std::str::from_utf8(&owned).ok()?
        }
    };
    let requests: Vec<_> = prints
        .iter()
        .map(|print| match print.format {
            Format::Length => Wanted::Length(&print.path),
            Format::Reduce(field, reduction) => Wanted::Reduce(&print.path, field, reduction),
            _ => Wanted::Value(&print.path),
        })
        .collect();
    let selected = super::json_select::select(source, &requests)?;
    let mut output = String::new();
    for (print, value) in prints.into_iter().zip(selected) {
        match value {
            Selected::Length(length) => {
                use std::fmt::Write;
                writeln!(output, "{length}").ok()?;
                continue;
            }
            Selected::Integer(value) => {
                use std::fmt::Write;
                writeln!(output, "{value}").ok()?;
                continue;
            }
            Selected::Slice(slice) => {
                // Large selections should be interpreted normally to avoid a second
                // full materialization pass after walking the document.
                if slice.len() > 64 * 1024 && slice.len() > source.len() / 2 {
                    return None;
                }
                let value = super::json::loads_str(slice).ok()?;
                let text = match print.format {
                    Format::Display => interp.to_str(&value).ok()?,
                    Format::Json(kw) => {
                        let Value::Str(text) = super::json::dumps(interp, vec![value], kw).ok()?
                        else {
                            return None;
                        };
                        output.push_str(&text);
                        output.push('\n');
                        continue;
                    }
                    Format::Length | Format::Reduce(..) => return None,
                };
                output.push_str(&text);
                output.push('\n');
            }
        }
    }
    Some(output)
}

fn plan(module: &Module) -> Option<(Input<'_>, Vec<Print<'_>>)> {
    let mut imports = HashMap::new();
    let mut data = None;
    let mut prints = Vec::new();
    for statement in &module.body {
        match (&statement.kind, data) {
            (StmtKind::Import(names), None) => {
                for (module, local, _) in names {
                    let import = match module.as_ref() {
                        "json" => Import::Json,
                        "sys" => Import::Sys,
                        _ => return None,
                    };
                    bind(&mut imports, &local.id, import)?;
                }
            }
            (StmtKind::ImportFrom(module, names), None) => {
                for (member, local) in names {
                    let import = match (module.as_ref(), member.as_ref()) {
                        ("pathlib", "Path") => Import::Path,
                        ("json", "load") => Import::Load,
                        ("json", "loads") => Import::Loads,
                        ("json", "dumps") => Import::Dumps,
                        _ => return None,
                    };
                    bind(&mut imports, &local.id, import)?;
                }
            }
            (StmtKind::Assign(targets, expression), None) => {
                let [Expr::Name(target)] = targets.as_slice() else {
                    return None;
                };
                if reserved(&target.id) || imports.contains_key(target.id.as_ref()) {
                    return None;
                }
                data = Some((target.id.as_ref(), input(expression, &imports)?));
            }
            (StmtKind::Expr(expression), Some((name, _))) => {
                let (func, args) = call(expression)?;
                if named(func)? != "print" {
                    return None;
                }
                let [Arg::Pos(arg)] = args else { return None };
                prints.push(print(arg, name, &imports)?);
            }
            _ => return None,
        }
    }
    let (_, input) = data?;
    (!prints.is_empty() && prints.len() <= 64).then_some((input, prints))
}

fn bind<'a>(imports: &mut Imports<'a>, name: &'a str, import: Import) -> Option<()> {
    if reserved(name) || imports.insert(name, import).is_some() {
        return None;
    }
    Some(())
}

fn reserved(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "len"
            | "sum"
            | "min"
            | "max"
            | "open"
            | "__name__"
            | "__file__"
            | "__doc__"
            | "__debug__"
            | "__builtins__"
    )
}

fn input<'a>(expr: &'a Expr, imports: &Imports<'_>) -> Option<Input<'a>> {
    let (func, args) = call(expr)?;
    let [Arg::Pos(arg)] = args else { return None };
    match json_function(func, imports)? {
        Import::Loads => {
            if let Expr::Const(Value::Str(text)) = arg {
                return Some(Input::Text(text));
            }
            let (func, kwargs) = call(arg)?;
            let Expr::Attr(path_call, method) = func else {
                return None;
            };
            if method.as_ref() != "read_text" || !utf8_read(kwargs) {
                return None;
            }
            let (path_func, path_args) = call(path_call)?;
            if imports.get(named(path_func)?) != Some(&Import::Path) {
                return None;
            }
            let [Arg::Pos(path)] = path_args else {
                return None;
            };
            file_path(path, imports)
        }
        Import::Load => {
            let (open, args) = call(arg)?;
            if named(open)? != "open" {
                return None;
            }
            let [Arg::Pos(path), kwargs @ ..] = args else {
                return None;
            };
            if !utf8_read(kwargs) {
                return None;
            }
            file_path(path, imports)
        }
        _ => None,
    }
}

fn utf8_read(args: &[Arg]) -> bool {
    match args {
        [] => true,
        [Arg::Kw(name, Expr::Const(Value::Str(encoding)))] => {
            name.as_ref() == "encoding" && encoding.eq_ignore_ascii_case("utf-8")
        }
        _ => false,
    }
}

fn file_path<'a>(expr: &'a Expr, imports: &Imports<'_>) -> Option<Input<'a>> {
    match expr {
        Expr::Const(Value::Str(path)) => Some(Input::File(path)),
        Expr::Sub(base, index) => {
            let Expr::Attr(object, attribute) = base.as_ref() else {
                return None;
            };
            if attribute.as_ref() != "argv" || imports.get(named(object)?) != Some(&Import::Sys) {
                return None;
            }
            let Expr::Const(Value::Int(index)) = index.as_ref() else {
                return None;
            };
            Some(Input::Argument((*index).try_into().ok()?))
        }
        _ => None,
    }
}

fn print<'a>(expr: &'a Expr, root: &str, imports: &Imports<'_>) -> Option<Print<'a>> {
    let (expr, format) = if let Some((func, args)) = call(expr) {
        let [Arg::Pos(expr), rest @ ..] = args else {
            return None;
        };
        if named(func) == Some("len") && rest.is_empty() {
            (expr, Format::Length)
        } else if rest.is_empty()
            && let Some(reduction) = reduction(func)
        {
            let (array, field) = reduction_array(expr)?;
            (array, Format::Reduce(field, reduction))
        } else if json_function(func, imports) == Some(Import::Dumps) {
            let mut keywords = Vec::new();
            for arg in rest {
                let Arg::Kw(name, Expr::Const(value)) = arg else {
                    return None;
                };
                keywords.push((name.clone(), value.clone()));
            }
            (expr, Format::Json(keywords))
        } else {
            return None;
        }
    } else {
        (expr, Format::Display)
    };
    let mut path = Vec::new();
    let mut base = expr;
    while let Expr::Sub(object, index) = base {
        path.push(match index.as_ref() {
            Expr::Const(Value::Str(key)) => Step::Field(key),
            Expr::Const(Value::Int(index)) => Step::Index((*index).try_into().ok()?),
            _ => return None,
        });
        base = object;
    }
    if named(base)? != root || path.len() > 32 {
        return None;
    }
    path.reverse();
    Some(Print { path, format })
}

fn reduction(func: &Expr) -> Option<Reduction> {
    match named(func)? {
        "sum" => Some(Reduction::Sum),
        "min" => Some(Reduction::Min),
        "max" => Some(Reduction::Max),
        _ => None,
    }
}

fn reduction_array(expr: &Expr) -> Option<(&Expr, Option<&str>)> {
    let Expr::Comp(comp) = expr else {
        return Some((expr, None));
    };
    let [clause] = comp.fors.as_slice() else {
        return None;
    };
    if comp.kind != CompKind::Gen || !clause.ifs.is_empty() {
        return None;
    }
    let target = named(&clause.target)?;
    let field = match &comp.elt {
        Expr::Name(name) if name.id.as_ref() == target => None,
        Expr::Sub(row, index) if named(row) == Some(target) => {
            let Expr::Const(Value::Str(field)) = index.as_ref() else {
                return None;
            };
            Some(field.as_ref())
        }
        _ => return None,
    };
    Some((&clause.iter, field))
}

fn json_function(expr: &Expr, imports: &Imports<'_>) -> Option<Import> {
    match expr {
        Expr::Attr(module, member) if imports.get(named(module)?) == Some(&Import::Json) => {
            match member.as_ref() {
                "load" => Some(Import::Load),
                "loads" => Some(Import::Loads),
                "dumps" => Some(Import::Dumps),
                _ => None,
            }
        }
        Expr::Name(name) => imports.get(name.id.as_ref()).copied(),
        _ => None,
    }
}

fn named(expr: &Expr) -> Option<&str> {
    let Expr::Name(name) = expr else { return None };
    Some(&name.id)
}

fn call(expr: &Expr) -> Option<(&Expr, &[Arg])> {
    let Expr::Call(function, args) = expr else {
        return None;
    };
    Some((function, args))
}
