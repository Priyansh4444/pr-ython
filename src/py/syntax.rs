//! Report syntax errors as `CPython` does, and tell whether a source is valid.

use super::grammar::{self, Failure, Mistake, Origin, Pos, Trouble};
use super::interp::{Interp, R, unsupported};
use std::io::Write as _;
use std::process::{Command, Stdio};

/// In the order of `keyword.kwlist`.
#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
    "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal",
    "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

/// The message `CPython` prints for `source`, the program in `file`, or `None` when it may print
/// another one.
pub fn report(source: &str, file: &str, origin: Origin) -> Option<String> {
    let parsed = grammar::parse(source, false, origin).ok().filter(|parsed| parsed.warnings.is_empty())?;
    let mistake = parsed.tree.err()?;
    show(&mistake, source, file, origin)
}

/// What a traceback shows for a mistake.
fn show(mistake: &Mistake, source: &str, file: &str, origin: Origin) -> Option<String> {
    let line = mistake.failure.start.line;
    let failure = closer_failure(mistake, source, origin)?;
    let kind = match failure.kind {
        Trouble::Syntax => "SyntaxError",
        Trouble::Indentation => "IndentationError",
        Trouble::Tab => "TabError",
    };
    let message = &failure.message;
    let mut out = format!("  File \"{file}\", line {line}\n");
    let text = failure.text.trim_end_matches('\n');
    let shown = text.trim_start_matches([' ', '\n', '\x0c']);
    let length = |text: &str| i64::try_from(text.chars().count()).unwrap_or(i64::MAX);
    let column = |pos: Pos| pos.column.map_or(-1, |column| i64::try_from(column).unwrap_or(i64::MAX));
    let limit = |column: i64| {
        let past = !failure.text.is_empty() && column > length(&failure.text);
        if past { length(text).saturating_add(1) } else { column }
    };
    let start = limit(column(failure.start));
    let mut end = if failure.start.line == failure.end.line {
        limit(if column(failure.end) == 0 { column(failure.start) } else { column(failure.end) })
    } else {
        length(text).saturating_add(1)
    };
    if start >= end || end < 0 {
        end = start.saturating_add(1);
    }
    let indent = length(text).saturating_sub(length(shown)).saturating_add(1);
    out = format!("{out}    {shown}\n");
    if let Ok(before) = usize::try_from(start.saturating_sub(indent)) {
        let count = usize::try_from(end.saturating_sub(start)).ok()?;
        let marked = shown.chars().skip(before).take(count);
        if !shown.chars().take(before).chain(marked.clone()).all(is_narrow) {
            return None;
        }
        let marked = marked.count();
        let carets = "^".repeat(if marked == 0 { count } else { marked });
        out = format!("{out}    {}{carets}\n", " ".repeat(before));
    }
    Some(format!("{out}{kind}: {message}\n"))
}

/// Whether a character certainly takes one column of a terminal.
const fn is_narrow(c: char) -> bool {
    matches!(c, ' '..='~' | '\t' | '\u{a0}'..='\u{ac}' | '\u{ae}'..='\u{2ff}' | '\u{370}'..='\u{482}'
        | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}' | '\u{2100}'..='\u{2319}' | '\u{2500}'..='\u{25fc}')
}

/// Whether a source is valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Valid,
    /// Its end is missing.
    Unfinished,
    Wrong,
}

/// What `codeop.compile_command` finds; `None` if that is unknown.
fn state(source: &str) -> Option<State> {
    let parsed = grammar::parse(source, false, Origin::Text).ok().filter(|parsed| parsed.warnings.is_empty())?;
    match parsed.tree {
        Ok(_) => is_valid(source).then_some(State::Valid),
        Err(mistake) if mistake.unfinished => Some(State::Unfinished),
        Err(_) => Some(State::Wrong),
    }
}

/// The failure to report: that of the grammar, or a word that was meant to be a keyword near a
/// mistake that no rule explains. `None` for a source where that is unknown.
fn closer_failure(mistake: &Mistake, source: &str, origin: Origin) -> Option<Failure> {
    let failure = &mistake.failure;
    if failure.message != "invalid syntax" && !failure.message.contains("Perhaps you forgot a comma") {
        return Some(failure.clone());
    }
    if source.contains(['\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let first = usize::try_from(mistake.statement.line.saturating_sub(1)).ok()?;
    let last = usize::try_from(failure.start.line).ok()?;
    let lines: Vec<&str> = source.lines().take(last).skip(first).collect();
    let code = dedent(&lines);
    if code.chars().count() > 1024 || state(&code)? != State::Wrong {
        return Some(failure.clone());
    }
    let names = grammar::names(&format!("{code}\n"))?;
    let on_line = |pos: &Pos| usize::try_from(pos.line).is_ok_and(|line| line.saturating_add(first) == last);
    let names = names.iter().filter(|(_, pos)| origin != Origin::File || on_line(pos));
    for (name, pos) in names.take(10) {
        let nearest = super::installed::closest(name, KEYWORDS.iter().copied());
        let similar = super::difflib::closest(name, KEYWORDS, 3, 0.5);
        for keyword in nearest.into_iter().chain(similar).take(3) {
            let mut lines: Vec<String> = code.split('\n').map(str::to_owned).collect();
            let line = lines.get_mut(usize::try_from(pos.line).ok()?.checked_sub(1)?)?;
            let text = line.clone();
            let end = pos.column?.checked_add(name.len())?;
            line.replace_range(pos.column?..end, keyword);
            if state(&lines.join("\n"))? == State::Wrong {
                continue;
            }
            let place = |column: usize| {
                let before = text.get(..column).map(|text| text.chars().count().saturating_add(1));
                Pos { line: pos.line, column: before }
            };
            return Some(Failure {
                kind: failure.kind,
                message: format!("invalid syntax. Did you mean '{keyword}'?"),
                start: place(pos.column?),
                end: place(end),
                text,
            });
        }
    }
    Some(failure.clone())
}

/// `textwrap.dedent` of lines.
fn dedent(lines: &[&str]) -> String {
    let indent = |line: &str| line.len().saturating_sub(line.trim_start_matches([' ', '\t']).len());
    let mut texts = lines.iter().filter(|line| !line.trim().is_empty());
    let first = texts.next().copied().unwrap_or_default();
    let mut margin = first.get(..indent(first)).unwrap_or_default();
    for line in texts {
        let same = line.bytes().zip(margin.bytes()).take_while(|(a, b)| a == b).count();
        margin = margin.get(..same).unwrap_or_default();
    }
    let lines: Vec<&str> = lines
        .iter()
        .map(|line| if line.trim().is_empty() { "" } else { line.strip_prefix(margin).unwrap_or(line) })
        .collect();
    lines.join("\n")
}

/// Fails if a source may not be valid.
pub fn require_valid(interp: &Interp, source: &str, parses: bool) -> R<()> {
    if is_valid(source) {
        return Ok(());
    }
    if !interp.out.committed() {
        return unsupported("a source that may not be valid");
    }
    // Too late to hand over the program, but not this question.
    if interp.asks_cpython(source, parses) { Ok(()) } else { unsupported("a source that is not valid") }
}

/// Whether `CPython` certainly compiles the source without a warning.
fn is_valid(source: &str) -> bool {
    let module = super::parser::parse_module(source);
    super::lexer::take_warnings().is_empty() && module.is_ok_and(|module| super::resolve::resolve(&module).is_ok())
}

/// Whether the interpreter at this path compiles the source, or parses it, without a warning.
pub fn compiles(cpython: &std::path::Path, source: &str, parses: bool) -> std::io::Result<bool> {
    const CHECK: &str = "import sys; compile(sys.stdin.buffer.read().decode(), 'x', 'exec', int(sys.argv[1]))";
    // `ast.PyCF_ONLY_AST`
    let flags = if parses { "1024" } else { "0" };
    let mut command = Command::new(cpython);
    command.args(["-I", "-c", CHECK, flags]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(source.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    Ok(output.status.success() && output.stderr.is_empty())
}
