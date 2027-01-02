//! `html.escape` and `html.unescape`.

use super::builtins::{Kw, arity, no_kw};
use super::interp::{Interp, R, unsupported};
use super::modules::positional_or_keyword;
use super::value::{Key, Map, Value};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::iter::once;

/// The named references, one per line and in byte order: the name, a tab and the characters. The
/// characters of `NewLine;` are left out, being the end of its line.
const ENTITIES: &str = include_str!("data/entities.txt");

/// What windows-1252 has where Latin-1 has the control characters 0x80 to 0x9f.
const WINDOWS: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";

/// The longest name, without its semicolon, that a reference is searched for in.
const LONGEST: usize = 32;

/// `int()` refuses longer decimal numbers.
const DIGITS: usize = 4300;

fn entity(name: &str) -> Option<&'static str> {
    let mut rest = ENTITIES;
    loop {
        let (before, _) = rest.split_at_checked(rest.floor_char_boundary(rest.len().checked_div(2)?))?;
        let start = before.rfind('\n').map_or(0, |end| end.saturating_add(1));
        let (before, from) = rest.split_at_checked(start)?;
        let (line, after) = from.split_once('\n')?;
        let (found, text) = line.split_once('\t')?;
        match name.cmp(found) {
            Ordering::Equal => return Some(if text.is_empty() { "\n" } else { text }),
            Ordering::Less => rest = before,
            Ordering::Greater => rest = after,
        }
    }
}

fn numeric(digits: &str, radix: u32, out: &mut String) {
    let number = digits
        .chars()
        .filter_map(|digit| digit.to_digit(radix))
        .fold(0u32, |number, digit| number.saturating_mul(radix).saturating_add(digit));
    match number {
        0 => out.push('\u{fffd}'),
        0x80..=0x9f => {
            out.extend(number.checked_sub(0x80).and_then(|at| WINDOWS.chars().nth(usize::try_from(at).ok()?)));
        }
        0x1..=0x8 | 0xb | 0xe..=0x1f | 0x7f | 0xfdd0..=0xfdef => {}
        _ => match char::from_u32(number) {
            Some(_) if number & 0xfffe == 0xfffe => {}
            found => out.push(found.unwrap_or('\u{fffd}')),
        },
    }
}

fn unescape(text: &str) -> R<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        rest = after;
        let number =
            rest.strip_prefix('#').map(|tail| tail.strip_prefix(['x', 'X']).map_or((tail, 10), |tail| (tail, 16)));
        if let Some((tail, radix)) = number {
            let end = tail.find(|c: char| !c.is_digit(radix)).unwrap_or(tail.len());
            let (digits, tail) = tail.split_at_checked(end).unwrap_or_default();
            if digits.is_empty() {
                out.push('&');
                continue;
            }
            if radix == 10 && digits.len() > DIGITS {
                return unsupported("a character reference of that many digits");
            }
            numeric(digits, radix, &mut out);
            rest = tail.strip_prefix(';').unwrap_or(tail);
            continue;
        }
        let end = rest
            .char_indices()
            .enumerate()
            .find(|(count, (_, c))| *count == LONGEST || "\t\n\u{c} <&#;".contains(*c))
            .map_or(rest.len(), |(_, (at, _))| at);
        let (name, tail) = rest.split_at_checked(end).unwrap_or_default();
        if name.is_empty() {
            out.push('&');
            continue;
        }
        if tail.starts_with(';')
            && let Some((whole, tail)) = rest.split_at_checked(end.saturating_add(1))
            && let Some(found) = entity(whole)
        {
            out.push_str(found);
            rest = tail;
            continue;
        }
        let mut ends = once(end).chain(name.char_indices().rev().map(|(at, _)| at));
        let longest = ends.find_map(|end| {
            let (name, tail) = name.split_at_checked(end)?;
            Some((entity(name)?, tail))
        });
        if let Some((found, tail)) = longest {
            out.push_str(found);
            out.push_str(tail);
        } else {
            out.push('&');
            out.push_str(name);
        }
        rest = tail;
    }
    out.push_str(rest);
    Ok(out)
}

pub fn function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    let Some(text) = positional_or_keyword(args, 0, &mut kw, "s") else {
        return unsupported(format!("html.{name}() arguments"));
    };
    if name == "escape" {
        let quote = positional_or_keyword(args, 1, &mut kw, "quote");
        no_kw(&kw, name)?;
        arity(args, 0, 2, name)?;
        let Value::Str(text) = &text else { return without_method(&text, "replace") };
        let quote = quote.is_none_or(|quote| quote.truthy());
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' if quote => out.push_str("&quot;"),
                '\'' if quote => out.push_str("&#x27;"),
                _ => out.push(c),
            }
        }
        return Ok(Value::string(out));
    }
    no_kw(&kw, name)?;
    arity(args, 0, 1, name)?;
    if !interp.contains(&text, &Value::str("&"))? {
        return Ok(text);
    }
    let Value::Str(text) = &text else { return unsupported("html.unescape() of a container") };
    unescape(text).map(Value::string)
}

/// The `html.entities` of `CPython` 3.15.3, as the hash of that file.
const ENTITIES_SOURCE: [u8; 32] = [
    0xd9, 0xc6, 0x5f, 0xb2, 0x82, 0x8d, 0xbc, 0x1f, 0x3e, 0x39, 0x90, 0x58, 0xa3, 0x41, 0xd5, 0x1e, 0x93, 0x75, 0xec,
    0x5b, 0xca, 0x95, 0xa8, 0xe9, 0x25, 0x99, 0xc4, 0x1b, 0xd5, 0xb7, 0x8b, 0xde,
];

/// What that module runs instead of building its tables one assignment at a time.
pub const ENTITIES_STUB: &str = "\"\"\"HTML character entity references.\"\"\"\n\
\n\
__all__ = ['html5', 'name2codepoint', 'codepoint2name', 'entitydefs']\n\
\n\
html5 = None\n\
name2codepoint = None\n\
codepoint2name = None\n\
entitydefs = None\n";

const HTML5: &str = include_str!("data/html5.txt");
const NAME2CODEPOINT: &str = include_str!("data/name2codepoint.txt");

/// Whether `source` is the `html.entities` whose tables are built in here.
pub fn entities_source(source: &str) -> bool {
    Sha256::digest(source.as_bytes()).as_slice() == ENTITIES_SOURCE
}

/// The names `html.entities` binds, with the tables of `CPython` 3.15.3.
pub fn entity_bindings() -> [(&'static str, Value); 5] {
    let html5 = html5_table();
    let name2codepoint = name2codepoint_table();
    let (codepoint2name, entitydefs) = derived_tables(&name2codepoint);
    [
        ("__all__", Value::list(["html5", "name2codepoint", "codepoint2name", "entitydefs"].map(Value::str).into())),
        ("html5", html5),
        ("name2codepoint", name2codepoint),
        ("codepoint2name", codepoint2name),
        ("entitydefs", entitydefs),
    ]
}

fn html5_table() -> Value {
    let mut map = Map::with_capacity(HTML5.lines().count());
    for line in HTML5.lines() {
        let Some((name, value)) = line.split_once('\t') else { continue };
        map.insert(Key(Value::string(unescape_field(name))), Value::string(unescape_field(value)));
    }
    Value::dict(map)
}

fn name2codepoint_table() -> Value {
    let mut map = Map::with_capacity(NAME2CODEPOINT.lines().count());
    for line in NAME2CODEPOINT.lines() {
        let Some((name, value)) = line.split_once('\t') else { continue };
        let Ok(code) = value.parse::<i64>() else { continue };
        map.insert(Key(Value::string(unescape_field(name))), Value::Int(code));
    }
    Value::dict(map)
}

fn derived_tables(name2codepoint: &Value) -> (Value, Value) {
    let Value::Dict(table) = name2codepoint else {
        return (Value::dict(Map::default()), Value::dict(Map::default()));
    };
    let table = table.borrow();
    let mut codepoint2name = Map::with_capacity(table.map.keys().len());
    let mut entitydefs = Map::with_capacity(table.map.keys().len());
    for (name, code) in table.map.keys().zip(table.map.values()) {
        let Value::Int(code) = code else { continue };
        let Ok(point) = u32::try_from(*code) else { continue };
        let Some(ch) = char::from_u32(point) else { continue };
        codepoint2name.insert(Key(Value::Int(*code)), name.0.clone());
        entitydefs.insert(Key(name.0.clone()), Value::string(ch.to_string()));
    }
    (Value::dict(codepoint2name), Value::dict(entitydefs))
}

fn unescape_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') | None => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// The error of a library function that calls a method of strings on `value`.
pub fn without_method(value: &Value, method: &str) -> R<Value> {
    match value {
        Value::None
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Float(_)
        | Value::List(_)
        | Value::Tuple(_)
        | Value::Dict(_)
        | Value::Set(_) => Err(Interp::no_attribute(value, method)),
        _ => unsupported(format!(".{method} of this object")),
    }
}
