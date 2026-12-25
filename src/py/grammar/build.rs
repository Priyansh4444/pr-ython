//! The helpers that the actions of the grammar call.

use super::super::value::Value;
use super::node::{Item, Kind, Node};
use super::{Parser, Pos, Span, Stop, Trouble, scan, unsure};
use std::rc::Rc;
use unicode_normalization::UnicodeNormalization as _;

/// Gets the values of its arguments and where the text of the alternative is.
pub type Helper = fn(&mut Parser<'_>, &[Item], Span) -> Built;
type Built = Result<Item, Stop>;

pub const HELPERS: &[(&str, Helper)] = &[
    ("one", |_, args, _| Ok(Item::list(args.to_vec()))),
    ("pair", |_, args, _| Ok(Item::list(args.to_vec()))),
    ("kos", |_, args, _| Ok(Item::list(args.to_vec()))),
    ("cons", |_, args, _| Ok(chain(args.iter().take(1), args.get(1)))),
    ("join", |_, args, _| Ok(chain(arg(args, 0).items(), args.get(1)))),
    ("flat", |_, args, _| Ok(Item::list(arg(args, 0).items().iter().flat_map(Item::items).cloned().collect()))),
    ("firsts", |_, args, _| Ok(column(arg(args, 0), 0))),
    ("seconds", |_, args, _| Ok(column(arg(args, 0), 1))),
    ("first", |_, args, _| Ok(arg(args, 0).items().first().cloned().unwrap_or(Item::Nothing))),
    ("last", |_, args, _| Ok(arg(args, 0).items().last().cloned().unwrap_or(Item::Nothing))),
    ("noted", |parser, args, _| Ok(noted(parser, args))),
    ("as", |_, args, _| Ok(in_context(arg(args, 0), arg(args, 1)))),
    ("names", |_, args, _| Ok(Item::list(arg(args, 0).items().iter().map(identifier).collect()))),
    ("dotted", |_, args, span| Ok(dotted(args, span))),
    ("dots", |parser, args, _| Ok(dots(parser, args))),
    ("star", |_, _, span| Ok(Item::make(Kind::Alias, vec![Item::text("*"), Item::Nothing], span))),
    ("imported", |_, args, span| imported(args, span)),
    ("arguments", |_, args, span| Ok(arguments(args, span))),
    ("given", |_, args, span| {
        let given = arg(args, 0);
        Ok(if given.is_nothing() { arguments(&[], span) } else { given.clone() })
    }),
    ("decorated", |_, args, _| Ok(decorated(args))),
    ("either", |_, args, span| {
        let patterns = arg(args, 0);
        Ok(if let [pattern] = patterns.items() {
            pattern.clone()
        } else {
            Item::make(Kind::MatchOr, vec![patterns.clone()], span)
        })
    }),
    ("seq_extract_starred_exprs", |_, args, _| Ok(sort_out(arg(args, 0), false))),
    ("seq_delete_starred_exprs", |_, args, _| Ok(sort_out(arg(args, 0), true))),
    ("dummy_name", |_, _, _| Ok(Item::Matched)),
    ("collect_call_seqs", |_, args, span| {
        let starred = sort_out(arg(args, 1), false);
        let positional = chain(arg(args, 0).items(), Some(&starred));
        Ok(Item::make(Kind::Call, vec![Item::Matched, positional, sort_out(arg(args, 1), true)], span))
    }),
    ("ensure_real", |parser, args, _| ensure(parser, arg(args, 0), false)),
    ("ensure_imaginary", |parser, args, _| ensure(parser, arg(args, 0), true)),
    ("piece", |parser, args, _| {
        let text = token(parser, arg(args, 0)).text;
        Ok(constant(parser, arg(args, 0), Item::text(text)))
    }),
    ("decoded", |parser, args, _| {
        let token = token(parser, arg(args, 0));
        let text = decode(token.text, parser.scanner.is_raw(), token.start.line)?;
        Ok(constant(parser, arg(args, 0), Item::text(&text)))
    }),
    ("string", string),
    ("concatenate", |parser, args, span| concatenate(parser, arg(args, 0).items(), span)),
    ("joined_str", joined_str),
    ("formatted_value", |parser, args, span| Ok(formatted_value(parser, args, span))),
    ("format_spec", format_spec),
    ("conversion", conversion),
    ("range", |parser, args, _| parser.mistake(arg(args, 0), Some(arg(args, 1)), args.get(2..))),
    ("at", |parser, args, _| parser.mistake(arg(args, 0), Some(arg(args, 0)), args.get(1..))),
    ("since", |parser, args, _| parser.mistake(arg(args, 0), None, args.get(1..))),
    ("after", |parser, args, _| {
        let Some(Span { start, end }) = parser.span(arg(args, 0)) else { return unsure("a mistake") };
        let start = Pos { column: end.column.map(|column| column.saturating_sub(1)), ..start };
        parser.fail(start, Pos { column: None, ..end }, &message(args.get(1..))).map(|()| Item::Nothing)
    }),
    ("latest", |parser, args, _| {
        let last = parser.tokens.len().saturating_sub(1);
        parser.fail_at_token(Trouble::Syntax, last, &message(Some(args)))
    }),
    ("next", |parser, args, _| {
        parser.kind()?;
        parser.fail_at_token(Trouble::Syntax, parser.at, &message(Some(args)))
    }),
    ("indent", |parser, args, _| {
        let last = parser.tokens.len().saturating_sub(1);
        parser.fail_at_token(Trouble::Indentation, last, &message(Some(args)))
    }),
    ("target", |parser, args, _| {
        let kind = arg(args, 0).as_str().unwrap_or_default();
        let Some(target) = invalid_target(arg(args, 1), kind) else { return Ok(Item::Nothing) };
        let verb = if kind == "DEL_TARGETS" { "delete" } else { "assign to" };
        let text = Item::text(&format!("cannot {verb} {}", what(&target)));
        parser.mistake(&target, Some(&target), Some(&[text]))
    }),
    ("what", |_, args, _| Ok(Item::text(what(arg(args, 0))))),
    ("spelling", |parser, args, _| Ok(Item::text(token(parser, arg(args, 0)).text))),
    ("limit", |_, args, _| {
        Ok(Item::text(if arg(args, 0).of(Kind::Tuple).is_some() { "constraints" } else { "bound" }))
    }),
    ("comprehended", |_, args, _| Ok(comprehended(arg(args, 0)))),
    ("legacy", |parser, args, _| {
        let name = arg(args, 0);
        let Some(text) = legacy_name(name) else { return Ok(Item::Nothing) };
        let text = Item::text(&format!("Missing parentheses in call to '{text}'. Did you mean {text}(...)?"));
        parser.mistake(name, Some(arg(args, 1)), Some(&[text]))
    }),
    ("missing_comma", missing_comma),
    ("positional_last", |parser, args, _| {
        let call = arg(args, 0).node().map_or(&Item::Nothing, |call| call.field(2));
        let unpacks = call.items().iter().any(|keyword| keyword.node().is_some_and(|node| node.field(0).is_nothing()));
        let last = parser.tokens.len().saturating_sub(1);
        let unpacking = if unpacks { " unpacking" } else { "" };
        let text = format!("positional argument follows keyword argument{unpacking}");
        parser.fail_at_token(Trouble::Syntax, last, &text)
    }),
    ("bare_generator", |parser, args, _| {
        let call = arg(args, 0).node().map_or(&Item::Nothing, |call| call.field(1)).items();
        let (Some(argument), true) = (call.last(), call.len() > 1) else { return Ok(Item::Nothing) };
        let end = arg(args, 1).items().last().map_or(Item::Nothing, comprehended);
        parser.mistake(argument, Some(&end), Some(&[Item::text("Generator expression must be parenthesized")]))
    }),
    ("adjacent", |parser, args, _| {
        let (left, right) = (arg(args, 0), arg(args, 1));
        if parser.span(left).map(|span| span.end) != parser.span(right).map(|span| span.start) {
            return Ok(Item::Nothing);
        }
        let text = Item::text("invalid syntax.  Maybe you meant '!=' instead of '<>'?");
        parser.mistake(left, Some(right), Some(&[text]))
    }),
];

fn arg(args: &[Item], index: usize) -> &Item {
    args.get(index).unwrap_or(&Item::Nothing)
}

fn token<'p, 'a>(parser: &'p Parser<'a>, item: &Item) -> &'p scan::Token<'a> {
    parser.token(if let Item::Token(index) = item { *index } else { usize::MAX })
}

/// Fills the values into the first argument, as `printf` does.
fn message(args: Option<&[Item]>) -> String {
    let Some([text, values @ ..]) = args else { return String::new() };
    let mut text = text.as_str().unwrap_or_default().to_owned();
    for value in values {
        let shown = match value {
            Item::Value(Value::Int(number)) => number.to_string(),
            value => value.as_str().unwrap_or_default().to_owned(),
        };
        text = text.replacen(if text.contains("%s") { "%s" } else { "%d" }, &shown, 1);
    }
    text
}

fn chain<'a>(first: impl IntoIterator<Item = &'a Item>, rest: Option<&'a Item>) -> Item {
    let rest = rest.map_or(&[][..], Item::items);
    Item::list(first.into_iter().chain(rest).cloned().collect())
}

fn column(pairs: &Item, index: usize) -> Item {
    Item::list(pairs.items().iter().map(|pair| arg(pair.items(), index).clone()).collect())
}

fn identifier(name: &Item) -> Item {
    name.node().map_or(Item::Nothing, |name| name.field(0).clone())
}

/// Notes where the last statement starts, to know which statement a mistake is in.
fn noted(parser: &mut Parser<'_>, args: &[Item]) -> Item {
    let statements = arg(args, 0);
    if let Some(span) = statements.items().last().and_then(|last| parser.span(last))
        && parser.invalid
        && parser.statement.line <= span.start.line
    {
        parser.statement = span.start;
    }
    statements.clone()
}

/// The same target with another context.
fn in_context(item: &Item, context: &Item) -> Item {
    let Some(node) = item.node() else { return item.clone() };
    let first = node.field(0);
    let fields = match node.kind {
        Kind::Name => vec![first.clone(), context.clone()],
        Kind::Tuple | Kind::List => {
            let items = first.items().iter().map(|item| in_context(item, context)).collect();
            vec![Item::list(items), context.clone()]
        }
        Kind::Starred => vec![in_context(first, context), context.clone()],
        Kind::Subscript | Kind::Attribute => vec![first.clone(), node.field(1).clone(), context.clone()],
        _ => return item.clone(),
    };
    Item::Node(Rc::new(Node { kind: node.kind, fields, start: node.start, end: node.end }))
}

fn dotted(args: &[Item], span: Span) -> Item {
    let (before, after) = (identifier(arg(args, 0)), identifier(arg(args, 1)));
    let name = format!("{}.{}", before.as_str().unwrap_or_default(), after.as_str().unwrap_or_default());
    Item::make(Kind::Name, vec![Item::text(&name), Item::Mark(Kind::Load)], span)
}

fn dots(parser: &Parser<'_>, args: &[Item]) -> Item {
    let count: usize = arg(args, 0).items().iter().map(|dots| token(parser, dots).text.len()).sum();
    Item::Value(Value::Int(i64::try_from(count).unwrap_or(i64::MAX)))
}

fn imported(args: &[Item], span: Span) -> Built {
    let level = matches!(arg(args, 2), Item::Value(Value::Int(1..)));
    let lazy = matches!(arg(args, 3), Item::Value(Value::Int(1)));
    let named = |name: &&Item| identifier(name).as_str() == Some("barry_as_FLUFL");
    match arg(args, 0).as_str() {
        Some("__future__") if !level && (lazy || arg(args, 1).items().iter().any(|name| named(&name))) => {
            unsure("an import that changes the grammar")
        }
        Some("lazy") if level && !lazy => unsure("an import with a warning"),
        _ => Ok(Item::make(Kind::ImportFrom, args.to_vec(), span)),
    }
}

/// `args` has the parameters before the slash without defaults, or those lists with and without
/// defaults, then the plain ones, those with defaults, and the ones from the star on.
fn arguments(args: &[Item], span: Span) -> Item {
    let (slash, defaulted) = (arg(args, 0), arg(args, 1).items());
    let more = arg(args, 3);
    let star = arg(args, 4).items();
    let before = if slash.is_nothing() {
        chain(arg(defaulted, 0).items(), Some(&column(arg(defaulted, 1), 0)))
    } else {
        slash.clone()
    };
    let fields = vec![
        before,
        chain(arg(args, 2).items(), Some(&column(more, 0))),
        arg(star, 0).clone(),
        column(arg(star, 1), 0),
        column(arg(star, 1), 1),
        arg(star, 2).clone(),
        chain(column(arg(defaulted, 1), 1).items(), Some(&column(more, 1))),
    ];
    Item::make(Kind::Arguments, fields, span)
}

fn decorated(args: &[Item]) -> Item {
    let definition = arg(args, 1);
    let Some(node) = definition.node() else { return definition.clone() };
    let place = if node.kind == Kind::ClassDef { 4 } else { 3 };
    let mut fields = node.fields.clone();
    if let Some(field) = fields.get_mut(place) {
        *field = arg(args, 0).clone();
    }
    Item::Node(Rc::new(Node { kind: node.kind, fields, start: node.start, end: node.end }))
}

/// Of keywords and starred arguments, one kind.
fn sort_out(pairs: &Item, keywords: bool) -> Item {
    let wanted = pairs.items().iter().filter(|pair| {
        let keyword = matches!(arg(pair.items(), 1), Item::Value(Value::Int(1)));
        keyword == keywords
    });
    Item::list(wanted.map(|pair| arg(pair.items(), 0).clone()).collect())
}

// ------------------------------------------------------------------ constants

fn constant(parser: &Parser<'_>, place: &Item, value: Item) -> Item {
    let none = Pos::new(0, 0);
    let span = parser.span(place).unwrap_or(Span { start: none, end: none });
    Item::make(Kind::Constant, vec![value, Item::Nothing], span)
}

/// The value of a constant.
fn value(item: &Item) -> Option<&Item> {
    item.of(Kind::Constant).map(|node| node.field(0))
}

fn ensure(parser: &Parser<'_>, number: &Item, imaginary: bool) -> Built {
    if matches!(value(number), Some(Item::Imaginary)) == imaginary {
        return Ok(number.clone());
    }
    let what = if imaginary { "imaginary" } else { "real" };
    let text = Item::text(&format!("{what} number required in complex literal"));
    parser.mistake(number, Some(number), Some(&[text]))
}

impl Parser<'_> {
    /// The node for a name or a number.
    pub(super) fn leaf(&self, index: usize) -> Built {
        let token = self.token(index);
        let span = Span { start: token.start, end: token.end };
        if token.kind == scan::NUMBER {
            return Ok(Item::make(Kind::Constant, vec![number(token.text)?, Item::Nothing], span));
        }
        let name = if token.text.is_ascii() {
            Item::text(token.text)
        } else {
            Item::text(&token.text.nfkc().collect::<String>())
        };
        Ok(Item::make(Kind::Name, vec![name, Item::Mark(Kind::Load)], span))
    }

    /// Reports a mistake from the start of one item to the end of another, or to where the
    /// tokenizer is.
    fn mistake(&self, from: &Item, to: Option<&Item>, text: Option<&[Item]>) -> Built {
        let Some(from) = self.span(from) else { return unsure("a mistake") };
        let text = message(text);
        match to {
            Some(to) => {
                let Some(to) = self.span(to) else { return unsure("a mistake") };
                self.fail(from.start, to.end, &text)?;
            }
            None => self.report(Trouble::Syntax, from.start.offset(), self.scanner.pos(), &text)?,
        }
        Ok(Item::Nothing)
    }
}

fn number(text: &str) -> Built {
    let text = text.replace('_', "");
    if text.ends_with(['j', 'J']) {
        return Ok(Item::Imaginary);
    }
    let (digits, radix) = match text.get(..2).map(str::to_ascii_lowercase).as_deref() {
        Some("0x") => (text.get(2..).unwrap_or_default(), 16),
        Some("0o") => (text.get(2..).unwrap_or_default(), 8),
        Some("0b") => (text.get(2..).unwrap_or_default(), 2),
        _ => (text.as_str(), 10),
    };
    if radix == 10 && text.contains(['.', 'e', 'E']) {
        return text.parse().map(|number| Item::Value(Value::Float(number))).or_else(|_| unsure("a number"));
    }
    if let Ok(number) = i64::from_str_radix(digits, radix) {
        return Ok(Item::Value(Value::Int(number)));
    }
    if radix == 10 && digits.len() > 4300 {
        return unsure("a number with many digits");
    }
    let number = num_bigint::BigInt::parse_bytes(digits.as_bytes(), radix);
    number.map_or_else(|| unsure("a number"), |number| Ok(Item::Value(Value::BigInt(Rc::new(number)))))
}

fn decode(text: &str, raw: bool, line: u32) -> Result<String, Stop> {
    if raw || !text.contains('\\') {
        return Ok(text.to_owned());
    }
    super::super::lexer::unescape(text, false, line).or_else(|_| unsure("an escape sequence"))
}

fn string(parser: &mut Parser<'_>, args: &[Item], _: Span) -> Built {
    let place = arg(args, 0);
    let token = token(parser, place);
    let quote = token.text.find(['"', '\'']).unwrap_or(0);
    let (prefix, body) = token.text.split_at_checked(quote).unwrap_or_default();
    let width = if body.len() >= 6 && matches!(body.get(..3), Some("\"\"\"" | "'''")) { 3 } else { 1 };
    let body = body.get(width..body.len().saturating_sub(width)).unwrap_or_default();
    let raw = prefix.contains(['r', 'R']);
    let value = if prefix.contains(['b', 'B']) {
        if !body.is_ascii() {
            let text = Item::text("bytes can only contain ASCII literal characters");
            return parser.mistake(place, Some(place), Some(&[text]));
        }
        let bytes = if raw || !body.contains('\\') {
            body.as_bytes().to_vec()
        } else {
            let text = super::super::lexer::unescape(body, true, token.start.line);
            let Ok(text) = text else { return unsure("an escape sequence") };
            text.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(0)).collect()
        };
        Value::bytes(bytes)
    } else {
        Value::str(&decode(body, raw, token.start.line)?)
    };
    let kind = if prefix.starts_with('u') { Item::text("u") } else { Item::Nothing };
    let span = Span { start: token.start, end: token.end };
    Ok(Item::make(Kind::Constant, vec![Item::Value(value), kind], span))
}

fn is_empty_text(item: &Item) -> bool {
    value(item).and_then(Item::as_str).is_some_and(str::is_empty)
}

/// Joins literals that follow each other.
fn concatenate(parser: &Parser<'_>, strings: &[Item], span: Span) -> Built {
    let is_bytes = |item: &Item| matches!(value(item), Some(Item::Value(Value::Bytes(_))));
    let some_bytes = strings.iter().any(is_bytes);
    if some_bytes && !strings.iter().all(is_bytes) {
        let last = parser.tokens.len().saturating_sub(1);
        return parser.fail_at_token(Trouble::Syntax, last, "cannot mix bytes and nonbytes literals");
    }
    if strings.iter().all(|item| value(item).is_some()) {
        return Ok(match strings {
            [string] => string.clone(),
            _ => join(strings, span),
        });
    }
    let flat = strings.iter().flat_map(|item| {
        item.of(Kind::JoinedStr).map_or_else(|| std::slice::from_ref(item), |node| node.field(0).items())
    });
    let flat: Vec<Item> = flat.cloned().collect();
    let mut values = Vec::new();
    for run in flat.chunk_by(|left, right| value(left).is_some() && value(right).is_some()) {
        let item = match run {
            [item] => item.clone(),
            [first, .., last] => {
                let (Some(from), Some(to)) = (parser.span(first), parser.span(last)) else { continue };
                join(run, Span { start: from.start, end: to.end })
            }
            [] => continue,
        };
        if !is_empty_text(&item) {
            values.push(item);
        }
    }
    Ok(Item::make(Kind::JoinedStr, vec![Item::list(values)], span))
}

/// One constant for several of the same type.
fn join(parts: &[Item], span: Span) -> Item {
    let mut text = String::new();
    let mut bytes = Vec::new();
    for part in parts {
        match value(part) {
            Some(Item::Value(Value::Str(part))) => text.push_str(part),
            Some(Item::Value(Value::Bytes(part))) => bytes.extend_from_slice(part),
            _ => {}
        }
    }
    let first = parts.first().and_then(Item::node);
    let of_bytes = first.is_some_and(|first| matches!(first.field(0), Item::Value(Value::Bytes(_))));
    let value = if of_bytes { Value::bytes(bytes) } else { Value::str(&text) };
    let kind = first.map_or(Item::Nothing, |first| first.field(1).clone());
    Item::make(Kind::Constant, vec![Item::Value(value), kind], span)
}

fn joined_str(parser: &mut Parser<'_>, args: &[Item], span: Span) -> Built {
    let raw = token(parser, arg(args, 0)).text.contains(['r', 'R']);
    let line = token(parser, arg(args, 2)).start.line;
    let mut values = Vec::new();
    for item in arg(args, 1).items() {
        // The text and the value of a field with `=`.
        if let Some(node) = item.of(Kind::JoinedStr) {
            values.extend_from_slice(node.field(0).items());
            continue;
        }
        let Some(text) = value(item).and_then(Item::as_str) else {
            values.push(item.clone());
            continue;
        };
        let text = decode(text, raw, line)?;
        if !text.is_empty() {
            values.push(constant(parser, item, Item::text(&text)));
        }
    }
    Ok(Item::make(Kind::JoinedStr, vec![Item::list(values)], span))
}

/// `args` has the expression, the `=`, the conversion and the format, and the closing bracket.
fn formatted_value(parser: &Parser<'_>, args: &[Item], span: Span) -> Item {
    let (debug, conversion, format) = (arg(args, 1), arg(args, 2).items(), arg(args, 3).items());
    let letter = arg(conversion, 0).node().and_then(|name| name.field(0).as_str()?.bytes().next());
    let usual = if !debug.is_nothing() && format.is_empty() { 114 } else { -1 };
    let letter = letter.map_or(usual, i64::from);
    let fields = vec![arg(args, 0).clone(), Item::Value(Value::Int(letter)), arg(format, 0).clone()];
    let value = Item::make(Kind::FormattedValue, fields, span);
    if debug.is_nothing() {
        return value;
    }
    let place = |item: &Item| parser.span(item).map_or(span.end, |span| span.start);
    let (end, ending) = if !conversion.is_empty() {
        (place(arg(conversion, 0)), arg(conversion, 1))
    } else if !format.is_empty() {
        let start = place(arg(format, 0));
        (Pos { column: start.column.map(|column| column.saturating_add(1)), ..start }, arg(format, 1))
    } else {
        (span.end, arg(args, 4))
    };
    let text = token(parser, ending).field.clone().unwrap_or_default();
    let shift = |pos: Pos, by: isize| Pos { column: pos.column.map(|column| column.saturating_add_signed(by)), ..pos };
    let inside = Span { start: shift(span.start, 1), end: shift(end, -1) };
    let text = Item::make(Kind::Constant, vec![Item::text(&text), Item::Nothing], inside);
    Item::make(Kind::JoinedStr, vec![Item::list(vec![text, value])], Span { start: span.start, end })
}

fn format_spec(parser: &mut Parser<'_>, args: &[Item], span: Span) -> Built {
    let parts: Vec<Item> = arg(args, 1).items().iter().filter(|item| !is_empty_text(item)).cloned().collect();
    let spec = if parts.iter().all(|part| value(part).is_some()) && parts.len() < 2 {
        Item::make(Kind::JoinedStr, vec![Item::list(parts)], span)
    } else {
        concatenate(parser, &parts, span)?
    };
    Ok(Item::list(vec![spec, arg(args, 0).clone()]))
}

fn conversion(parser: &mut Parser<'_>, args: &[Item], _: Span) -> Built {
    let (mark, name) = (arg(args, 0), arg(args, 1));
    let (Some(before), Some(after)) = (parser.span(mark), parser.span(name)) else { return unsure("a conversion") };
    if before.end != after.start {
        let text = Item::text("f-string: conversion type must come right after the exclamation mark");
        return parser.mistake(mark, Some(name), Some(&[text]));
    }
    let id = identifier(name);
    let letters = id.as_str().unwrap_or_default();
    if !matches!(letters, "s" | "r" | "a") {
        let text = format!("f-string: invalid conversion character '{letters}': expected 's', 'r', or 'a'");
        return parser.mistake(name, Some(name), Some(&[Item::text(&text)]));
    }
    Ok(Item::list(vec![name.clone(), mark.clone()]))
}

// ------------------------------------------------------------------ mistakes

/// What an expression is called in a message.
fn what(item: &Item) -> &'static str {
    let Some(node) = item.node() else { return "expression" };
    match node.kind {
        Kind::Attribute => "attribute",
        Kind::Subscript => "subscript",
        Kind::Starred => "starred",
        Kind::Name => "name",
        Kind::List => "list",
        Kind::Tuple => "tuple",
        Kind::Lambda => "lambda",
        Kind::Call => "function call",
        Kind::GeneratorExp => "generator expression",
        Kind::Yield | Kind::YieldFrom => "yield expression",
        Kind::Await => "await expression",
        Kind::ListComp => "list comprehension",
        Kind::SetComp => "set comprehension",
        Kind::DictComp => "dict comprehension",
        Kind::Dict => "dict literal",
        Kind::Set => "set display",
        Kind::JoinedStr | Kind::FormattedValue => "f-string expression",
        Kind::Compare => "comparison",
        Kind::IfExp => "conditional expression",
        Kind::NamedExpr => "named expression",
        Kind::Constant => match node.field(0) {
            Item::Nothing => "None",
            Item::Value(Value::Bool(true)) => "True",
            Item::Value(Value::Bool(false)) => "False",
            Item::Value(Value::Ellipsis) => "ellipsis",
            _ => "literal",
        },
        _ => "expression",
    }
}

/// The part of a target that cannot be one.
fn invalid_target(item: &Item, kind: &str) -> Option<Item> {
    let node = item.node()?;
    match node.kind {
        Kind::List | Kind::Tuple => node.field(0).items().iter().find_map(|item| invalid_target(item, kind)),
        Kind::Starred if kind != "DEL_TARGETS" => invalid_target(node.field(0), kind),
        // `a in b` of a loop is read as a comparison.
        Kind::Compare if kind == "FOR_TARGETS" => {
            let is_in = matches!(node.field(1).items().first(), Some(Item::Mark(Kind::In)));
            invalid_target(node.field(0), kind).filter(|_| is_in)
        }
        Kind::Name | Kind::Subscript | Kind::Attribute => None,
        _ => Some(item.clone()),
    }
}

/// The end of a comprehension.
fn comprehended(item: &Item) -> Item {
    let Some(node) = item.node() else { return Item::Nothing };
    node.field(2).items().last().unwrap_or_else(|| node.field(1)).clone()
}

fn legacy_name(item: &Item) -> Option<&str> {
    item.of(Kind::Name).and_then(|name| name.field(0).as_str()).filter(|name| matches!(*name, "print" | "exec"))
}

fn missing_comma(parser: &mut Parser<'_>, args: &[Item], _: Span) -> Built {
    let (left, right) = (arg(args, 0), arg(args, 1));
    if legacy_name(left).is_some() || parser.token(parser.at.saturating_sub(1)).level == 0 {
        return Ok(Item::Nothing);
    }
    let (Some(before), Some(after)) = (parser.span(left), parser.span(right)) else { return unsure("a mistake") };
    let text = "invalid syntax. Perhaps you forgot a comma?";
    if before.end.line > before.start.line {
        parser.fail(Pos { line: before.end.line, ..before.start }, before.end, text)?;
    }
    parser.fail(before.start, after.end, text)?;
    Ok(Item::Nothing)
}
