//! Report syntax errors as `CPython` does, where its tokenizer stops a program it has read without
//! complaint so far. It reads tokens as its parser asks for them, so an error further on is the
//! one it reports only if everything before it is a valid beginning.
//!
//! Also `ast.parse` and `compile` for programs that only want to know whether a source is valid.

use super::builtins::{Kw, no_kw, take_kw};
use super::extension::{Extension, wrap};
use super::interp::{Interp, R, unsupported};
use super::lexer::{Stop, StrTok, Tok, Token, tokenize_until};
use super::parser::{parse_fstring, reach};
use super::value::Value;
use std::io::Write as _;
use std::ops::Range;
use std::process::{Command, Stdio};

/// Where in the source an error is, and its message.
type Found = (usize, String);

/// The message `CPython` prints for `source`, the program in `file`, or `None` when it may print
/// another one.
pub fn report(source: &str, file: &str) -> Option<String> {
    if source.contains(['\r', '\0', '\x0c']) || source.starts_with('\u{feff}') {
        return None;
    }
    let (at, message) = find(source, false)?;
    if !super::lexer::take_warnings().is_empty() {
        return None;
    }
    let (before, after) = source.split_at_checked(at)?;
    let start = before.rfind('\n').map_or(0, |end| end.saturating_add(1));
    let rest = after.split('\n').next()?;
    let line = before.matches('\n').count().saturating_add(1);
    // After a continued line or a literal of several lines, the caret is elsewhere.
    let mut spanned = source.get(..start)?.ends_with("\\\n");
    let _ = tokenize_until(source, |token| spanned |= token.start < start && start < token.end);
    if spanned {
        return None;
    }
    // Nor is it known after a first line that may name the encoding, except on the command line.
    let blank = |first: &str| first.trim_start().is_empty() || first.trim_start().starts_with('#');
    if line == 2 && file != "<string>" && source.lines().next().is_none_or(blank) {
        return None;
    }
    let text = source.get(start..at.saturating_add(rest.len()))?.trim_start_matches(' ');
    let column = text.len().checked_sub(rest.len())?;
    // Wide characters move the caret further.
    if text.get(..column)?.chars().any(|c| c > '\u{2ff}') {
        return None;
    }
    let indent: String = text.get(..column)?.chars().map(|c| if c.is_whitespace() { c } else { ' ' }).collect();
    Some(format!("  File \"{file}\", line {line}\n    {text}\n    {indent}^\nSyntaxError: {message}\n"))
}

/// `nested` is for the expression in a replacement field, which follows a bracket.
fn find(source: &str, nested: bool) -> Option<Found> {
    let mut ranges = Vec::new();
    let (tokens, stop) = tokenize_until(source, |range| ranges.push(range));
    let reached = reach(&tokens, nested);
    let read = tokens.get(..reached)?;
    // Literals next to each other are read before the fields of their f-strings are.
    let literals = read.iter().rev().take_while(|token| matches!(token.tok, Tok::Str(_))).count();
    for (index, token) in read.iter().enumerate().skip(reached.checked_sub(literals)?) {
        let Tok::Str(StrTok::Format { body, raw, line }) = &token.tok else { continue };
        if parse_fstring(body, *raw, *line).is_ok() {
            continue;
        }
        // Indentation has no range.
        let place = read.iter().take(index).filter(|token| !matches!(token.tok, Tok::Indent | Tok::Dedent)).count();
        let range: &Range<usize> = ranges.get(place)?;
        return in_fstring(source.get(range.clone())?, body)
            .map(|(at, message)| (range.start.saturating_add(at), message));
    }
    let Stop { start, rest, line } = stop?;
    let mut found = source.get(rest..)?.chars();
    let begun = source.get(start..rest)?;
    if reached < tokens.len() {
        // After an error of its parser, it reads the remaining tokens, and reports a literal
        // without an end among them instead. An indentation error stays.
        let quiet = |token: &Token| match &token.tok {
            Tok::Str(StrTok::Format { body, raw, line }) => parse_fstring(body, *raw, *line).is_ok(),
            Tok::Indent => false,
            _ => true,
        };
        let ends = matches!(found.next(), None | Some('\n')) && !nested;
        let first = tokens.get(reached)?;
        // Such as `t''` or `bu''`.
        let prefixed = tokens.windows(2).any(|pair| {
            matches!(pair, [Token { tok: Tok::Name(name), .. }, Token { tok: Tok::Str(_), .. }] if follows_prefix(name))
        });
        if !ends
            || prefixed
            || matches!(first.tok, Tok::Indent | Tok::Dedent)
            || !tokens.iter().skip(reached).all(quiet)
            || !closes_only_open(&tokens)
        {
            return None;
        }
        found = source.get(rest..)?.chars();
    }
    match (found.next(), found.next()) {
        (Some('\\'), Some(after)) if begun.is_empty() && after != '\n' => {
            Some((rest.saturating_add(1), "unexpected character after line continuation character".into()))
        }
        (Some('$' | '?' | '`'), _) if begun.is_empty() && !nested && expects_operand(&tokens) => {
            reads_on(source, rest).then(|| (rest, "invalid syntax".into()))
        }
        (None | Some('\n'), _) if !follows_prefix(source.get(..start)?) => {
            unterminated(begun, line).map(|message| (start, message))
        }
        _ => None,
    }
}

/// Whether `source` ends in letters that may be the prefix of a literal of a kind that is not
/// supported here, or an invalid one.
fn follows_prefix(source: &str) -> bool {
    let name = source.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default();
    !name.is_empty() && name.bytes().all(|b| matches!(b.to_ascii_lowercase(), b'b' | b'f' | b'r' | b't' | b'u'))
}

/// Whether the next token begins a statement, or a value after nothing but names and brackets, so
/// that no rule for a specific mistake applies.
fn expects_operand(tokens: &[Token]) -> bool {
    let statement = tokens.rsplit(|token| token.tok == Tok::Newline).next().unwrap_or_default();
    let before = tokens.len().checked_sub(statement.len().saturating_add(2)).and_then(|last| tokens.get(last));
    match statement {
        [] => before.is_none_or(|token| token.tok != Tok::Op(":")),
        [rest @ .., Token { tok: Tok::Op("(" | "="), .. }] => rest.iter().all(|token| match token.tok {
            Tok::Name(_) => !token.keyword,
            Tok::Op(op) => matches!(op, "." | "("),
            _ => false,
        }),
        _ => false,
    }
}

/// Whether the rest of the source has no error that would be reported instead.
fn reads_on(source: &str, mut at: usize) -> bool {
    let mut text = source.to_string();
    loop {
        let end = at.saturating_add(1);
        if !text.is_char_boundary(at) || !matches!(text.get(at..end), Some("$" | "?" | "`")) {
            return false;
        }
        text.replace_range(at..end, ".");
        let (tokens, stop) = tokenize_until(&text, |_| {});
        let Some(stop) = stop else { return closes_only_open(&tokens) };
        at = stop.rest;
    }
}

/// Whether every closing bracket closes one of its kind.
fn closes_only_open(tokens: &[Token]) -> bool {
    let mut open = Vec::new();
    tokens.iter().all(|token| match token.tok {
        Tok::Op("(") => {
            open.push(")");
            true
        }
        Tok::Op("[") => {
            open.push("]");
            true
        }
        Tok::Op("{") => {
            open.push("}");
            true
        }
        Tok::Op(op @ (")" | "]" | "}")) => open.pop() == Some(op),
        _ => true,
    })
}

/// The message for the string literal that starts `text`, whose end is missing on `line`.
fn unterminated(text: &str, line: u32) -> Option<String> {
    if text.trim_end_matches('\n').ends_with('\\') {
        return None;
    }
    let prefix = text.find(['"', '\''])?;
    let (letters, body) = text.split_at_checked(prefix)?;
    if !matches!(letters.to_ascii_lowercase().as_str(), "" | "r" | "b" | "u" | "br" | "rb") {
        return None;
    }
    let quote = body.chars().next()?;
    let triple = body.len() > 2 && body.chars().take(3).all(|c| c == quote);
    let (mut escaped, mut closing) = (false, 0_usize);
    let mut chars = body.chars().skip(if triple { 3 } else { 1 });
    while let Some(c) = chars.next() {
        closing = if c == quote { closing.saturating_add(1) } else { 0 };
        if closing == if triple { 3 } else { 1 } {
            // The literal is complete: it is a bracket that is not closed.
            return None;
        }
        escaped |= c == '\\' && chars.next() == Some(quote);
    }
    if triple {
        let line = line.saturating_sub(u32::from(body.ends_with('\n')));
        return Some(format!("unterminated triple-quoted string literal (detected at line {line})"));
    }
    let hint = if escaped { "; perhaps you escaped the end quote?" } else { "" };
    Some(format!("unterminated string literal (detected at line {line}){hint}"))
}

/// The error in the first replacement field that does not parse. `literal` is the whole literal
/// with the contents `body`.
fn in_fstring(literal: &str, body: &str) -> Option<Found> {
    let letters = literal.split(['"', '\'']).next()?.to_ascii_lowercase();
    if !matches!(letters.as_str(), "f" | "fr" | "rf") {
        return None;
    }
    let opening = literal.len().checked_sub(body.len())?;
    let quotes = literal.bytes().rev().take_while(|b| matches!(b, b'"' | b'\'')).count().min(3);
    let begin = literal.find(['"', '\''])?.saturating_add(if opening > 5 && quotes == 3 { 3 } else { 1 });
    let mut at = 0_usize;
    while let Some(found) = body.get(at..)?.find(['{', '}', '\\']) {
        at = at.saturating_add(found);
        let rest = body.get(at..)?;
        if rest.starts_with("{{") || rest.starts_with("}}") {
            at = at.saturating_add(2);
        } else if let Some(field) = rest.strip_prefix('{') {
            let start = at.saturating_add(1);
            let end = field.find(['{', '}', '\\'])?;
            if field.get(end..)?.starts_with('}') {
                let whole = format!("{{{}}}", field.get(..end)?);
                parse_fstring(&whole, true, 1).ok()?;
                at = start.saturating_add(end).saturating_add(1);
                continue;
            }
            let (offset, message) = find(field, true)?;
            let place = begin.saturating_add(start).saturating_add(offset);
            return message.starts_with("unexpected character").then_some((place, message));
        } else if rest.starts_with('}') {
            return None;
        } else {
            // An escape, which may be one that gives a warning or an error.
            let escape = rest.get(..2)?;
            if !matches!(escape, "\\n" | "\\t" | "\\\\" | "\\\"" | "\\'") {
                return None;
            }
            at = at.saturating_add(2);
        }
    }
    None
}

/// What a valid source gives. All that a program can do with it here is to drop it.
#[derive(Debug)]
struct Valid(&'static str);

impl Extension for Valid {
    fn type_name(&self) -> &'static str {
        self.0
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        unsupported(format!("{}.{name}", self.0))
    }
}

/// `ast.parse(source, filename)` and `compile(source, filename, "exec")`.
pub fn check(interp: &Interp, name: &'static str, args: &[Value], mut kw: Kw) -> R<Value> {
    let parses = name == "parse";
    let file = take_kw(&mut kw, "filename");
    no_kw(&kw, name)?;
    let source = match (args, file) {
        ([Value::Str(source)], None | Some(Value::Str(_))) if parses => source,
        ([Value::Str(source), Value::Str(_)], None) if parses => source,
        ([Value::Str(source), Value::Str(_), Value::Str(mode)], None) if !parses && **mode == *"exec" => source,
        _ => return unsupported(format!("the arguments of {name}()")),
    };
    if !is_valid(source) {
        if !interp.out.committed() {
            return unsupported("a source that may not be valid");
        }
        // Too late to hand over the program, but not this question.
        if !interp.asks_cpython(source, parses) {
            return unsupported("a source that is not valid");
        }
    }
    Ok(wrap(Valid(if parses { "ast.Module" } else { "code" })))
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
