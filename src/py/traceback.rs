//! Recover PEP 657 markers after an uncaught exception. Only the failed line is
//! parsed again. Never evaluate an expression twice to determine which one failed.

use super::ast::{Expr, StmtKind};
use super::library::Trace;
use super::parser::{Site, statement_sites};
use super::value::{ExcKind, ExcObj};

/// `None` means an exact traceback needs `CPython`. An empty string means `CPython`
/// prints the source line without a marker.
pub fn file_marker(source: &str, exc: &ExcObj) -> Option<String> {
    let frames = exc.traceback.borrow();
    let [(function, line)] = frames.as_slice() else { return None };
    if &**function != "<module>"
        || !exc.exact
        || exc.class.is_some()
        || !matches!(exc.library.get(), Trace::None)
        || exc.cause.borrow().is_some()
        || exc.context.borrow().is_some()
    {
        return None;
    }
    let text = super::source_line(source, *line)?.trim();
    // Byte columns equal terminal columns for printable ASCII.
    if !text.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        return None;
    }
    let (statement, sites) = statement_sites(text)?;
    if !matches!(statement, StmtKind::Expr(_) | StmtKind::Assign(..) | StmtKind::AugAssign(..)) {
        return None;
    }
    let message = exc.text();
    let mut target = None;
    for site in &sites {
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
        if possible && target.replace(site).is_some() {
            return None;
        }
    }
    render(text, &statement, target?)
}

fn render(text: &str, statement: &StmtKind, site: &Site) -> Option<String> {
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
        if op == "("
            && let StmtKind::Assign(targets, Expr::Call(..)) = statement
            && matches!(targets.as_slice(), [Expr::Name(_)])
            && text.get(..start)?.trim_end_matches([' ', '(']).ends_with('=')
        {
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
