//! Recover PEP 657 markers after an uncaught exception. Only the failed line is
//! parsed again. Never evaluate an expression twice to determine which one failed.

use super::ast::{Expr, StmtKind};
use super::library::Frames;
use super::parser::{Line, Site, parse_line};
use super::value::{ExcKind, ExcObj, Value};

/// Functions in C that raise an `OSError` naming a file.
const FILE_CALLS: &[&str] = &[
    "chdir", "listdir", "lstat", "mkdir", "open", "readlink", "remove", "rename", "replace", "rmdir", "scandir",
    "stat", "unlink",
];

/// The functions in C that alone raise an error with this message.
fn raisers(exc: &ExcObj) -> Option<&'static [&'static str]> {
    let message = exc.text();
    Some(match exc.kind {
        ExcKind::StopIteration => &["next"],
        ExcKind::IndexError if matches!(&*message, "pop from empty list" | "pop index out of range") => &["pop"],
        ExcKind::ValueError if message == "list.remove(x): x not in list" => &["remove"],
        ExcKind::ValueError if matches!(&*message, "substring not found" | "subsection not found") => {
            &["index", "rindex"]
        }
        ExcKind::TypeError if message.starts_with("object of type ") && message.ends_with(" has no len()") => &["len"],
        _ => return None,
    })
}

/// `None` means an exact traceback needs `CPython`. An empty string means `CPython`
/// prints the source line without a marker.
pub fn file_marker(source: &str, exc: &ExcObj) -> Option<String> {
    let traceback = exc.traceback.borrow();
    let [(function, line)] = traceback.as_slice() else { return None };
    if &**function != "<module>"
        || !exc.exact
        || exc.class.is_some()
        || exc.cause.borrow().is_some()
        || exc.context.borrow().is_some()
    {
        return None;
    }
    raised(&shown(source, *line)?, exc)
}

/// The same for any frame of a traceback, given the function whose frame is below it, or `None`
/// for the one that raised the exception.
pub fn frame_marker(source: &str, line: u32, below: Option<&str>, exc: &ExcObj) -> Option<String> {
    let text = shown(source, line)?;
    let Some(below) = below else {
        return if exc.exact { raises_own(&text, exc).or_else(|| raised(&text, exc)) } else { None };
    };
    let line = parse_line(&text)?;
    if below == "<module>" {
        let import = matches!(line.statements.as_slice(), [StmtKind::Import(..) | StmtKind::ImportFrom(..)]);
        return import.then(String::new);
    }
    render(&text, &line, calling_site(&text, &line, below)?)
}

/// A source line as a traceback shows it, if its columns are those of the terminal.
fn shown(source: &str, line: u32) -> Option<String> {
    let text = super::source_line(source, line)?.trim();
    // Byte columns equal terminal columns for printable ASCII.
    text.bytes().all(|b| b.is_ascii_graphic() || b == b' ').then(|| text.to_string())
}

/// The only call on a line that can have run `function`.
fn calling_site<'a>(text: &str, line: &'a Line, function: &str) -> Option<&'a Site> {
    if function.starts_with('<') || line.formats.iter().any(|format| format.contains('{')) {
        return None;
    }
    if function == "__init__" {
        // Nothing but creating the object can have done it.
        return match line.sites.as_slice() {
            [call] if text.get(call.operator.clone()) == Some("(") => Some(call),
            _ => None,
        };
    }
    let mut mentions = line.names.iter().filter(|(name, _)| **name == *function);
    let (Some((_, name)), None) = (mentions.next(), mentions.next()) else { return None };
    line.sites.iter().find(|site| {
        text.get(site.operator.clone()) == Some("(")
            && text.get(name.end..site.operator.start).is_some_and(|between| between.trim().is_empty())
    })
}

/// The marker, which is none, of a line that raises an exception of a class of the program's, or
/// one that has a cause.
fn raises_own(text: &str, exc: &ExcObj) -> Option<String> {
    let identifier = |name: &str| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let text = text.rsplit_once(" from ").filter(|(_, cause)| identifier(cause)).map_or(text, |(text, _)| text);
    let line = parse_line(text)?;
    let raise = matches!(line.statements.as_slice(), [StmtKind::Raise(Some(_), None)]);
    (raise && raises_itself(text, &line, exc)).then(String::new)
}

/// The marker under what raised `exc` in this line.
fn raised(text: &str, exc: &ExcObj) -> Option<String> {
    let line = parse_line(text)?;
    let frames = exc.library.get().frames()?;
    if !frames.is_empty() || exc.attr("filename").is_some_and(|name| !matches!(name, Value::None)) {
        return render(text, &line, call_site(text, &line, frames, FILE_CALLS, exc)?);
    }
    if let Some(functions) = raisers(exc) {
        return match line.statements.as_slice() {
            [StmtKind::Raise(..)] => None,
            _ => render(text, &line, call_site(text, &line, frames, functions, exc)?),
        };
    }
    match line.statements.as_slice() {
        [StmtKind::Assert(..)] if exc.kind == ExcKind::AssertionError => return assertion(text, &line),
        [StmtKind::Raise(Some(_), None)] if raises_itself(text, &line, exc) => return Some(String::new()),
        _ => {}
    }
    let simple = |statement: &StmtKind| {
        matches!(
            statement,
            StmtKind::Expr(_)
                | StmtKind::Return(Some(_))
                | StmtKind::Assign(..)
                | StmtKind::AugAssign(..)
                | StmtKind::Import(..)
                | StmtKind::ImportFrom(..)
        )
    };
    if !line.statements.iter().all(simple) {
        return None;
    }
    render(text, &line, operator_site(text, &line, exc)?)
}

/// The one site whose operator can have raised `exc` itself.
fn operator_site<'a>(text: &str, line: &'a Line, exc: &ExcObj) -> Option<&'a Site> {
    let message = exc.text();
    let mut target = None;
    for site in &line.sites {
        let operator = text.get(site.operator.clone())?;
        let left = text.get(site.expression.start..site.operator.start)?.trim_end();
        if operator == "(" && !matches!(left, "int" | "float" | "print" | "str") {
            // An arbitrary call could itself be responsible for the exception.
            return None;
        }
        let possible = match exc.kind {
            ExcKind::KeyError | ExcKind::IndexError => operator == "[",
            ExcKind::ZeroDivisionError if message == "division by zero" => {
                // In a chain like a / b / 2, the literal divisor cannot be the culprit.
                let right = text.get(site.operator.end..site.expression.end)?.trim();
                matches!(operator, "/" | "//" | "%" | "/=" | "//=" | "%=")
                    && !right.parse::<i64>().is_ok_and(|value| value != 0)
            }
            ExcKind::OverflowError if message == "int too large to convert to float" => {
                operator == "(" && left == "float"
            }
            ExcKind::ValueError | ExcKind::OverflowError => {
                operator == "("
                    && left == "int"
                    && (message.starts_with("cannot convert float ")
                        || message.starts_with("invalid literal for int()"))
            }
            ExcKind::TypeError => {
                message.strip_prefix("unsupported operand type(s) for ")?.split_once(':')?.0 == operator
            }
            _ => return None,
        };
        if possible && (target.replace(site).is_some() || line.formats.iter().any(|format| format.contains(operator))) {
            return None;
        }
    }
    target
}

/// The call that failed inside `frames` of the library or, without any, in one of the C
/// `functions`: the only mention of such a function that can be it, next to calls of nothing
/// unknown.
fn call_site<'a>(text: &str, line: &'a Line, frames: Frames, functions: &[&str], exc: &ExcObj) -> Option<&'a Site> {
    let outer = frames.first().map(super::library::Frame::called);
    let wanted = outer.as_ref().map_or(functions, std::slice::from_ref);
    let mentions = line.names.iter().filter(|(name, _)| wanted.contains(&&**name)).count();
    if line.formats.iter().any(|format| wanted.iter().any(|name| format.contains(name))) {
        return None;
    }
    let (mut calls, mut target) = (0_usize, None);
    for site in &line.sites {
        if text.get(site.operator.clone())? != "(" {
            continue;
        }
        // Another name could stand for the function that failed.
        let (name, callee) = line.names.iter().rfind(|(_, name)| name.end <= site.operator.start)?;
        let between = text.get(callee.end..site.operator.start)?;
        if !between.trim().is_empty() || !(super::builtins::is_builtin_name(name) || super::attr_supported(name)) {
            return None;
        }
        if wanted.contains(&&**name) {
            calls = calls.saturating_add(1);
            let arguments = text.get(site.operator.end..site.expression.end)?;
            let other = outer.is_none()
                && matches!((literal(arguments), exc.attr("filename")), (Some(given), Some(Value::Str(name))) if *given != *name);
            if !other && target.replace(site).is_some() {
                return None;
            }
        }
    }
    target.filter(|_| calls == mentions)
}

/// The first argument of a call, when it is a plain string literal.
fn literal(arguments: &str) -> Option<&str> {
    let quote = arguments.chars().next().filter(|quote| matches!(quote, '\'' | '"'))?;
    let (value, rest) = arguments.get(1..)?.split_once(quote)?;
    (!value.contains('\\') && rest.trim_start().starts_with([',', ')'])).then_some(value)
}

/// The marker under the condition of a failed `assert`.
fn assertion(text: &str, line: &Line) -> Option<String> {
    let range = line.test.clone()?;
    let condition = text.get(range.clone())?;
    // The range of `(a == b)` is without its parentheses, and `**` has no site.
    if condition.starts_with('(') || condition.contains("**") {
        return None;
    }
    if let Some(site) = line.sites.iter().find(|site| site.expression == range) {
        return render(text, line, site);
    }
    Some(format!("    {}{}\n", " ".repeat(range.start), "^".repeat(range.len())))
}

/// Whether `raise Kind(...)` itself raised `exc`, rather than something in the arguments.
fn raises_itself(text: &str, line: &Line, exc: &ExcObj) -> bool {
    let Some(raised) = text.strip_prefix("raise ") else { return false };
    let name = exc.class.as_ref().map_or_else(|| exc.kind.name(), |class| &*class.name);
    let quiet = |format: &String| !format.contains(['(', '[', ':', '!', '/', '%', '.']);
    match line.sites.as_slice() {
        [] => raised == name,
        [call] => {
            text.get(call.expression.start..call.operator.start) == Some(name)
                && call.expression.end == text.len()
                && line.formats.iter().all(quiet)
        }
        _ => false,
    }
}

fn render(text: &str, line: &Line, site: &Site) -> Option<String> {
    let op = text.get(site.operator.clone())?;
    let start = site.expression.start;
    let end = site.expression.end;
    let mut marker = String::from("    ");
    marker.push_str(&" ".repeat(start));
    if op.ends_with('=') {
        if start == 0 && end == text.len() {
            return Some(String::new());
        }
        marker.push_str(&"^".repeat(end.checked_sub(start)?));
    } else {
        // `name = call()` and `return name()` are shown without a marker, when nothing inside the
        // call failed.
        let value = line.first.checked_sub(1).and_then(|last| line.sites.get(last));
        let whole = match line.statements.first() {
            Some(StmtKind::Assign(targets, Expr::Call(..))) => matches!(targets.as_slice(), [Expr::Name(_)]),
            Some(StmtKind::Return(Some(Expr::Call(function, ..)))) => matches!(&**function, Expr::Name(_)),
            _ => false,
        };
        if whole && value.is_some_and(|value| value.expression == site.expression) {
            return Some(String::new());
        }
        let right = if matches!(op, "[" | "(") { end } else { site.operator.end };
        marker.push_str(&"~".repeat(site.operator.start.checked_sub(start)?));
        marker.push_str(&"^".repeat(right.checked_sub(site.operator.start)?));
        marker.push_str(&"~".repeat(end.checked_sub(right)?));
    }
    marker.push('\n');
    Some(marker)
}
