//! The `re` module on top of fancy-regex, translating Python syntax and iteration rules.

use super::builtins::{arity, char_len, expect_int, no_kw, take_kw, Kw};
use super::interp::{unsupported, Ex, Interp, R};
use super::objects::{MatchObj, Obj, Pattern};
use super::value::*;
use std::rc::Rc;

pub const IGNORECASE: i64 = 2;
pub const MULTILINE: i64 = 8;
pub const DOTALL: i64 = 16;
pub const UNICODE: i64 = 32;
pub const VERBOSE: i64 = 64;
pub const ASCII: i64 = 256;

/// Translate Python regex syntax to fancy-regex syntax, or report it as unsupported.
pub fn translate(src: &str, flags: i64) -> Result<String, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len() + 16);
    let mut prefix = String::new();
    if flags & IGNORECASE != 0 {
        prefix.push('i');
    }
    if flags & MULTILINE != 0 {
        prefix.push('m');
    }
    if flags & DOTALL != 0 {
        prefix.push('s');
    }
    let mut multiline = flags & MULTILINE != 0;
    let mut i = 0;
    // Leading global inline flags such as (?i) or (?ms).
    while i + 2 < chars.len() && chars[i] == '(' && chars[i + 1] == '?' && chars[i + 2].is_ascii_lowercase() {
        let mut j = i + 2;
        let mut local = String::new();
        while j < chars.len() && chars[j].is_ascii_alphabetic() {
            local.push(chars[j]);
            j += 1;
        }
        if chars.get(j) != Some(&')') {
            break;
        }
        for f in local.chars() {
            match f {
                'i' | 's' => prefix.push(f),
                'm' => {
                    prefix.push('m');
                    multiline = true;
                }
                'u' => {}
                _ => return Err(format!("inline flag {f}")),
            }
        }
        i = j + 1;
    }
    if !prefix.is_empty() {
        out.push_str(&format!("(?{prefix})"));
    }
    let mut depth_class = false;
    let mut class_start = 0;
    while i < chars.len() {
        let c = chars[i];
        if depth_class {
            match c {
                ']' if i > class_start => {
                    depth_class = false;
                    out.push(']');
                }
                '\\' => {
                    let Some(&n) = chars.get(i + 1) else {
                        return Err("trailing backslash".into());
                    };
                    i += 1;
                    match n {
                        'd' | 'w' | 'D' | 'W' => {
                            out.push('\\');
                            out.push(n);
                        }
                        's' => out.push_str("\\s\\x1c-\\x1f"),
                        'S' => return Err("\\S inside a class".into()),
                        'n' | 't' | 'r' | 'f' | 'v' | 'a' => out.push_str(&escape_char(n)),
                        'b' => out.push_str("\\x08"),
                        'x' | 'u' | 'U' | '0'..='9' | 'N' => return Err(format!("escape \\{n} in class")),
                        c if c.is_ascii_alphanumeric() => return Err(format!("bad escape \\{c}")),
                        other => out.push_str(&class_literal(other)),
                    }
                }
                '[' | '&' | '~' | '-' if c != '-' || chars.get(i + 1) == Some(&'-') => {
                    out.push('\\');
                    out.push(c);
                }
                other => out.push(other),
            }
            i += 1;
            continue;
        }
        match c {
            '[' => {
                depth_class = true;
                out.push('[');
                i += 1;
                if chars.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                if chars.get(i) == Some(&']') {
                    out.push_str("\\]");
                    i += 1;
                }
                class_start = i;
                continue;
            }
            '$' => {
                if multiline {
                    out.push_str("(?:$)");
                } else {
                    out.push_str("(?=\\n?\\z)");
                }
            }
            '{' => {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                if chars.get(j) == Some(&',') {
                    j += 1;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                }
                if chars.get(j) == Some(&'}') && j > i + 1 && !(j == i + 2 && chars[i + 1] == ',') {
                    let inner: String = chars[i..=j].iter().collect();
                    let inner = if inner.starts_with("{,") { inner.replacen("{,", "{0,", 1) } else { inner };
                    out.push_str(&inner);
                    i = j + 1;
                    continue;
                }
                out.push_str("\\{");
            }
            '}' => out.push_str("\\}"),
            '(' => {
                if chars.get(i + 1) == Some(&'?') {
                    match chars.get(i + 2) {
                        Some('P') if chars.get(i + 3) == Some(&'<') => {
                            out.push_str("(?P<");
                            i += 4;
                            continue;
                        }
                        Some('P') if chars.get(i + 3) == Some(&'=') => {
                            let mut j = i + 4;
                            let mut name = String::new();
                            while j < chars.len() && chars[j] != ')' {
                                name.push(chars[j]);
                                j += 1;
                            }
                            out.push_str(&format!("\\k<{name}>"));
                            i = j + 1;
                            continue;
                        }
                        Some(':' | '=' | '!' | '>') => {}
                        Some('<') if matches!(chars.get(i + 3), Some('=' | '!')) => {}
                        Some('<') => {}
                        Some('#') => return Err("comment group".into()),
                        Some('(') => return Err("conditional group".into()),
                        _ => return Err("inline flag group".into()),
                    }
                }
                out.push('(');
            }
            '\\' => {
                let Some(&n) = chars.get(i + 1) else {
                    return Err("trailing backslash".into());
                };
                i += 1;
                match n {
                    'd' | 'w' | 'D' | 'W' | 'b' | 'B' | 'A' => {
                        out.push('\\');
                        out.push(n);
                    }
                    'Z' => out.push_str("\\z"),
                    's' => out.push_str("[\\s\\x1c-\\x1f]"),
                    'S' => out.push_str("[^\\s\\x1c-\\x1f]"),
                    'n' | 't' | 'r' | 'f' | 'v' | 'a' => out.push_str(&escape_char(n)),
                    '1'..='9' => {
                        if chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                            return Err("multi-digit backreference".into());
                        }
                        out.push('\\');
                        out.push(n);
                    }
                    'x' | 'u' | 'U' | '0' | 'N' => return Err(format!("escape \\{n}")),
                    c if c.is_ascii_alphanumeric() => return Err(format!("bad escape \\{c}")),
                    other => out.push_str(&regex::escape(&other.to_string())),
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    if depth_class {
        return Err("unterminated character set".into());
    }
    Ok(out)
}

fn escape_char(c: char) -> String {
    match c {
        'n' => "\\n".into(),
        't' => "\\t".into(),
        'r' => "\\r".into(),
        'f' => "\\x0c".into(),
        'v' => "\\x0b".into(),
        _ => "\\x07".into(),
    }
}

fn class_literal(c: char) -> String {
    if c.is_ascii_punctuation() { format!("\\{c}") } else { c.to_string() }
}

pub fn compile(interp: &mut Interp, pattern: &Value, flags: i64) -> R<Rc<Pattern>> {
    if let Value::Obj(o) = pattern {
        if let Obj::Pattern(p) = &**o {
            if flags != 0 {
                return Err(interp.exc(ExcKind::ValueError, "cannot process flags argument with a compiled pattern"));
            }
            return Ok(p.clone());
        }
    }
    let Value::Str(source) = pattern else {
        if let Value::Bytes(_) = pattern {
            return unsupported("bytes regular expressions");
        }
        return Err(interp.exc(
            ExcKind::TypeError,
            "first argument must be string or compiled pattern".to_string(),
        ));
    };
    let key = (source.clone(), flags);
    if let Some(p) = interp.regex_cache.get(&key) {
        return Ok(p.clone());
    }
    if flags & (VERBOSE | ASCII) != 0 || flags & !(IGNORECASE | MULTILINE | DOTALL | UNICODE | VERBOSE | ASCII) != 0 {
        return unsupported("regex flags");
    }
    if flags & IGNORECASE != 0 && !source.is_ascii() {
        return unsupported("case-insensitive non-ASCII pattern");
    }
    let translated = translate(source, flags).map_err(|m| Ex::Unsupported(format!("regex: {m}")))?;
    let regex = fancy_regex::RegexBuilder::new(&translated)
        .backtrack_limit(10_000_000)
        .build()
        .map_err(|e| Ex::Unsupported(format!("regex compile: {e}")))?;
    let group_names = regex.capture_names().map(|n| n.map(Rc::from)).collect();
    let p = Rc::new(Pattern {
        source: pattern.clone(),
        flags: flags | UNICODE,
        regex,
        group_names,
    });
    interp.regex_cache.insert(key, p.clone());
    Ok(p)
}

fn lazy_or_alternation(p: &Pattern) -> bool {
    let Value::Str(s) = &p.source else { return true };
    s.contains('|') || s.contains("*?") || s.contains("+?") || s.contains("??") || s.contains("}?")
}

/// Search from byte `pos`; `must_advance` rejects an empty match exactly at `pos` (CPython 3.7+).
fn search_at(p: &Rc<Pattern>, text: &Rc<str>, pos: usize, must_advance: bool) -> R<Option<MatchObj>> {
    let mut start = pos;
    loop {
        if start > text.len() {
            return Ok(None);
        }
        let caps = p
            .regex
            .captures_from_pos(text, start)
            .map_err(|e| Ex::Unsupported(format!("regex runtime: {e}")))?;
        let Some(caps) = caps else { return Ok(None) };
        let whole = caps.get(0).unwrap();
        if must_advance && whole.start() == pos && whole.end() == pos {
            if lazy_or_alternation(p) {
                return unsupported("empty match retry with alternation");
            }
            match text[pos..].chars().next() {
                Some(c) => {
                    start = pos + c.len_utf8();
                    continue;
                }
                None => return Ok(None),
            }
        }
        let groups = (0..caps.len()).map(|i| caps.get(i).map(|m| (m.start(), m.end()))).collect();
        return Ok(Some(MatchObj {
            text: text.clone(),
            groups,
            pattern: p.clone(),
        }));
    }
}

fn make_match(m: MatchObj, pattern: &Rc<Pattern>) -> Value {
    Value::Obj(Rc::new(Obj::Match(MatchObj {
        text: m.text,
        groups: m.groups,
        pattern: pattern.clone(),
    })))
}

fn all_matches(p: &Rc<Pattern>, text: &Rc<str>, limit: usize) -> R<Vec<MatchObj>> {
    let mut out = Vec::new();
    let mut pos = 0;
    let mut must_advance = false;
    while pos <= text.len() && (limit == 0 || out.len() < limit) {
        let Some(m) = search_at(p, text, pos, must_advance)? else { break };
        let (s, e) = m.groups[0].unwrap();
        must_advance = s == e;
        pos = e;
        out.push(m);
    }
    Ok(out)
}

fn text_arg(interp: &Interp, v: &Value) -> R<Rc<str>> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        Value::Bytes(_) => unsupported("bytes regex subject"),
        other => Err(interp.exc(ExcKind::TypeError, format!("expected string or bytes-like object, got '{}'", other.type_name()))),
    }
}

fn flags_arg(interp: &Interp, v: Option<Value>) -> R<i64> {
    match v {
        None => Ok(0),
        Some(v) => expect_int(interp, &v, "flags"),
    }
}

/// Module-level function: re.<name>(pattern, ...).
pub fn module_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "compile" => {
            let flags = flags_arg(interp, args.get(1).cloned().or_else(|| take_kw(&mut kw, "flags")))?;
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 2, name)?;
            let p = compile(interp, &args[0], flags)?;
            Ok(Value::Obj(Rc::new(Obj::Pattern(p))))
        }
        "escape" => {
            arity(interp, &args, 1, 1, name)?;
            let s = text_arg(interp, &args[0])?;
            let mut out = String::with_capacity(s.len());
            for c in s.chars() {
                if "()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c".contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
            Ok(Value::string(out))
        }
        "purge" => {
            interp.regex_cache.clear();
            Ok(Value::None)
        }
        _ => {
            // The pattern-taking functions: positional count/maxsplit/flags raise DeprecationWarning.
            let max_positional = match name {
                "sub" | "subn" => 3,
                "split" | "match" | "search" | "fullmatch" | "findall" | "finditer" => 2,
                _ => return unsupported(format!("re.{name}")),
            };
            if args.len() > max_positional {
                return unsupported("re function with positional flags");
            }
            let flags = flags_arg(interp, take_kw(&mut kw, "flags"))?;
            if args.is_empty() {
                return Err(interp.exc_inexact(ExcKind::TypeError, format!("{name}() missing required argument")));
            }
            let mut args = args;
            let pattern = args.remove(0);
            let p = compile(interp, &pattern, flags)?;
            pattern_method(interp, &p, name, args, kw)
        }
    }
}

pub fn pattern_method(interp: &mut Interp, p: &Rc<Pattern>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "match" | "search" | "fullmatch" => {
            let string = args.first().cloned().or_else(|| take_kw(&mut kw, "string"));
            if args.len() > 1 || take_kw(&mut kw, "pos").is_some() || take_kw(&mut kw, "endpos").is_some() {
                return unsupported("pos/endpos");
            }
            no_kw(&kw, name)?;
            let Some(string) = string else {
                return Err(interp.exc_inexact(ExcKind::TypeError, "missing string"));
            };
            let text = text_arg(interp, &string)?;
            let m = match name {
                "search" => search_at(p, &text, 0, false)?,
                _ => anchored(interp, p, &text, name == "fullmatch")?,
            };
            Ok(m.map(|m| make_match(m, p)).unwrap_or(Value::None))
        }
        "findall" => {
            let string = args.first().cloned().or_else(|| take_kw(&mut kw, "string"));
            no_kw(&kw, name)?;
            if args.len() > 1 {
                return unsupported("findall pos");
            }
            let text = text_arg(interp, &string.unwrap_or(Value::None))?;
            let groups = p.group_names.len() - 1;
            let mut out = Vec::new();
            for m in all_matches(p, &text, 0)? {
                out.push(match groups {
                    0 => m.group(0),
                    1 => group_or_empty(&m, 1),
                    n => Value::tuple((1..=n).map(|g| group_or_empty(&m, g)).collect()),
                });
            }
            Ok(Value::list(out))
        }
        "finditer" => {
            let string = args.first().cloned().or_else(|| take_kw(&mut kw, "string"));
            no_kw(&kw, name)?;
            if args.len() > 1 {
                return unsupported("finditer pos");
            }
            let text = text_arg(interp, &string.unwrap_or(Value::None))?;
            let items: Vec<Value> = all_matches(p, &text, 0)?.into_iter().map(|m| make_match(m, p)).collect();
            Ok(interp.make_iter(super::interp::Iter::Values(items.into_iter())))
        }
        "sub" | "subn" => {
            let mut args = args.into_iter();
            let repl = args.next().or_else(|| take_kw(&mut kw, "repl"));
            let string = args.next().or_else(|| take_kw(&mut kw, "string"));
            let count = args.next().or_else(|| take_kw(&mut kw, "count"));
            no_kw(&kw, name)?;
            let (Some(repl), Some(string)) = (repl, string) else {
                return Err(interp.exc_inexact(ExcKind::TypeError, "sub() missing required argument"));
            };
            let count = match count {
                Some(c) => expect_int(interp, &c, "count")?.max(0) as usize,
                None => 0,
            };
            let text = text_arg(interp, &string)?;
            let template = match &repl {
                Value::Str(r) => Some(parse_template(interp, p, r)?),
                Value::Bytes(_) => return unsupported("bytes replacement"),
                _ => None,
            };
            let matches = all_matches(p, &text, count)?;
            let n = matches.len();
            let mut out = String::with_capacity(text.len());
            let mut last = 0;
            for m in matches {
                let (s, e) = m.groups[0].unwrap();
                out.push_str(&text[last..s]);
                match &template {
                    Some(parts) => expand(parts, &m, &mut out),
                    None => {
                        let value = interp.call(repl.clone(), vec![make_match(m, p)], Vec::new())?;
                        match value {
                            Value::Str(s) => out.push_str(&s),
                            other => {
                                return Err(interp.exc_inexact(
                                    ExcKind::TypeError,
                                    format!("expected str instance, {} found", other.type_name()),
                                ));
                            }
                        }
                    }
                }
                last = e;
            }
            out.push_str(&text[last..]);
            let result = Value::string(out);
            Ok(if name == "subn" { Value::tuple(vec![result, Value::Int(n as i64)]) } else { result })
        }
        "split" => {
            let mut args = args.into_iter();
            let string = args.next().or_else(|| take_kw(&mut kw, "string"));
            let maxsplit = args.next().or_else(|| take_kw(&mut kw, "maxsplit"));
            no_kw(&kw, name)?;
            let text = text_arg(interp, &string.unwrap_or(Value::None))?;
            let maxsplit = match maxsplit {
                Some(v) => expect_int(interp, &v, "maxsplit")?,
                None => 0,
            };
            if maxsplit < 0 {
                return Ok(Value::list(vec![Value::Str(text)]));
            }
            let mut out = Vec::new();
            let mut last = 0;
            for m in all_matches(p, &text, maxsplit as usize)? {
                let (s, e) = m.groups[0].unwrap();
                out.push(Value::str(&text[last..s]));
                for g in 1..m.groups.len() {
                    out.push(m.group(g));
                }
                last = e;
            }
            out.push(Value::str(&text[last..]));
            Ok(Value::list(out))
        }
        _ => super::builtins::no_method(interp, &Value::Obj(Rc::new(Obj::Pattern(p.clone()))), name),
    }
}

fn group_or_empty(m: &MatchObj, g: usize) -> Value {
    match m.group(g) {
        Value::None => Value::str(""),
        v => v,
    }
}

fn anchored(interp: &mut Interp, p: &Rc<Pattern>, text: &Rc<str>, full: bool) -> R<Option<MatchObj>> {
    let Value::Str(source) = &p.source else { return unsupported("bytes pattern") };
    let key = (source.clone(), p.flags | if full { 1 << 41 } else { 1 << 40 });
    let anchored = match interp.regex_cache.get(&key) {
        Some(a) => a.clone(),
        None => {
            let translated =
                translate(source, p.flags & !UNICODE).map_err(|m| Ex::Unsupported(format!("regex: {m}")))?;
            let (flag_prefix, body) = split_flag_prefix(&translated);
            let text = if full { format!("{flag_prefix}\\A(?:{body})\\z") } else { format!("{flag_prefix}\\A(?:{body})") };
            let regex = fancy_regex::RegexBuilder::new(&text)
                .backtrack_limit(10_000_000)
                .build()
                .map_err(|e| Ex::Unsupported(format!("regex compile: {e}")))?;
            let a = Rc::new(Pattern {
                source: p.source.clone(),
                flags: p.flags,
                regex,
                group_names: p.group_names.clone(),
            });
            interp.regex_cache.insert(key, a.clone());
            a
        }
    };
    let caps = anchored.regex.captures_from_pos(text, 0).map_err(|e| Ex::Unsupported(format!("regex runtime: {e}")))?;
    Ok(caps.map(|caps| MatchObj {
        text: text.clone(),
        groups: (0..caps.len()).map(|i| caps.get(i).map(|m| (m.start(), m.end()))).collect(),
        pattern: p.clone(),
    }))
}

fn split_flag_prefix(t: &str) -> (&str, &str) {
    if t.starts_with("(?") {
        if let Some(end) = t.find(')') {
            let inner = &t[2..end];
            if !inner.is_empty() && inner.chars().all(|c| matches!(c, 'i' | 'm' | 's')) {
                return (&t[..=end], &t[end + 1..]);
            }
        }
    }
    ("", t)
}

enum TPart {
    Lit(String),
    Group(usize),
}

fn parse_template(interp: &Interp, p: &Pattern, repl: &str) -> R<Vec<TPart>> {
    let mut parts = Vec::new();
    let mut lit = String::new();
    let chars: Vec<char> = repl.chars().collect();
    let ngroups = p.group_names.len();
    let mut i = 0;
    let mut group = |parts: &mut Vec<TPart>, lit: &mut String, g: usize| -> R<()> {
        if g >= ngroups {
            return Err(interp.exc_inexact(ExcKind::ReError, "invalid group reference"));
        }
        if !lit.is_empty() {
            parts.push(TPart::Lit(std::mem::take(lit)));
        }
        parts.push(TPart::Group(g));
        Ok(())
    };
    while i < chars.len() {
        let c = chars[i];
        if c != '\\' {
            lit.push(c);
            i += 1;
            continue;
        }
        let Some(&n) = chars.get(i + 1) else {
            return unsupported("bad template escape");
        };
        i += 2;
        match n {
            'n' => lit.push('\n'),
            't' => lit.push('\t'),
            'r' => lit.push('\r'),
            'f' => lit.push('\x0c'),
            'v' => lit.push('\x0b'),
            'a' => lit.push('\x07'),
            'b' => lit.push('\x08'),
            '\\' => lit.push('\\'),
            '0' => return unsupported("octal template escape"),
            '1'..='9' => {
                let mut g = n.to_digit(10).unwrap() as usize;
                if let Some(d) = chars.get(i).and_then(|c| c.to_digit(10)) {
                    if chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                        return unsupported("octal template escape");
                    }
                    g = g * 10 + d as usize;
                    i += 1;
                }
                group(&mut parts, &mut lit, g)?;
            }
            'g' => {
                if chars.get(i) != Some(&'<') {
                    return unsupported("bad \\g template");
                }
                let mut j = i + 1;
                let mut name = String::new();
                while j < chars.len() && chars[j] != '>' {
                    name.push(chars[j]);
                    j += 1;
                }
                if j >= chars.len() {
                    return unsupported("bad \\g template");
                }
                i = j + 1;
                let g = if !name.is_empty() && name.chars().all(|c| c.is_ascii_digit()) {
                    name.parse::<usize>().map_err(|_| Ex::Unsupported("group index".into()))?
                } else {
                    match p.group_names.iter().position(|n| n.as_deref() == Some(name.as_str())) {
                        Some(g) => g,
                        None => return unsupported("unknown group name"),
                    }
                };
                group(&mut parts, &mut lit, g)?;
            }
            c if c.is_ascii_alphabetic() => return unsupported("bad template escape"),
            other => {
                lit.push('\\');
                lit.push(other);
            }
        }
    }
    if !lit.is_empty() {
        parts.push(TPart::Lit(lit));
    }
    Ok(parts)
}

fn expand(parts: &[TPart], m: &MatchObj, out: &mut String) {
    for part in parts {
        match part {
            TPart::Lit(s) => out.push_str(s),
            TPart::Group(g) => {
                if let Some((s, e)) = m.groups.get(*g).copied().flatten() {
                    out.push_str(&m.text[s..e]);
                }
            }
        }
    }
}

// ------------------------------------------------------------------ Match objects

fn group_index(interp: &Interp, m: &MatchObj, g: &Value) -> R<usize> {
    match g {
        Value::Int(i) if *i >= 0 && (*i as usize) < m.groups.len() => Ok(*i as usize),
        Value::Bool(b) => Ok(*b as usize).and_then(|i| if i < m.groups.len() { Ok(i) } else { Err(interp.exc(ExcKind::IndexError, "no such group")) }),
        Value::Str(name) => m
            .pattern
            .group_names
            .iter()
            .position(|n| n.as_deref() == Some(&**name))
            .ok_or_else(|| interp.exc(ExcKind::IndexError, "no such group")),
        Value::Int(_) => Err(interp.exc(ExcKind::IndexError, "no such group")),
        _ => Err(interp.exc(ExcKind::IndexError, "no such group")),
    }
}

pub fn match_group(interp: &mut Interp, m: &MatchObj, index: &Value) -> R<Value> {
    let g = group_index(interp, m, index)?;
    Ok(m.group(g))
}

pub fn match_attr(m: &MatchObj, name: &str) -> Option<Value> {
    Some(match name {
        "string" => Value::Str(m.text.clone()),
        "re" => Value::Obj(Rc::new(Obj::Pattern(m.pattern.clone()))),
        "pos" => Value::Int(0),
        "endpos" => Value::Int(char_len(&m.text) as i64),
        _ => return None,
    })
}

pub fn match_method(interp: &mut Interp, m: &MatchObj, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "group" => {
            no_kw(&kw, name)?;
            match args.len() {
                0 => Ok(m.group(0)),
                1 => match_group(interp, m, &args[0]),
                _ => {
                    let mut out = Vec::new();
                    for a in &args {
                        out.push(match_group(interp, m, a)?);
                    }
                    Ok(Value::tuple(out))
                }
            }
        }
        "groups" => {
            let default = args.first().cloned().or_else(|| take_kw(&mut kw, "default")).unwrap_or(Value::None);
            no_kw(&kw, name)?;
            Ok(Value::tuple(
                (1..m.groups.len())
                    .map(|g| match m.group(g) {
                        Value::None => default.clone(),
                        v => v,
                    })
                    .collect(),
            ))
        }
        "groupdict" => {
            let default = args.first().cloned().or_else(|| take_kw(&mut kw, "default")).unwrap_or(Value::None);
            no_kw(&kw, name)?;
            let mut map = Map::default();
            for (g, n) in m.pattern.group_names.iter().enumerate() {
                if let Some(n) = n {
                    let v = match m.group(g) {
                        Value::None => default.clone(),
                        v => v,
                    };
                    map.insert(Key(Value::Str(n.clone())), v);
                }
            }
            Ok(Value::dict(map))
        }
        "start" | "end" | "span" => {
            no_kw(&kw, name)?;
            let g = match args.first() {
                Some(a) => group_index(interp, m, a)?,
                None => 0,
            };
            let (s, e) = match m.groups[g] {
                Some((s, e)) => (m.char_pos(s) as i64, m.char_pos(e) as i64),
                None => (-1, -1),
            };
            Ok(match name {
                "start" => Value::Int(s),
                "end" => Value::Int(e),
                _ => Value::tuple(vec![Value::Int(s), Value::Int(e)]),
            })
        }
        "__getitem__" => {
            arity(interp, &args, 1, 1, name)?;
            match_group(interp, m, &args[0])
        }
        _ => unsupported(format!("Match.{name}")),
    }
}

pub fn pattern_attr(p: &Pattern, name: &str) -> Option<Value> {
    Some(match name {
        "pattern" => p.source.clone(),
        "flags" => Value::Int(p.flags),
        "groups" => Value::Int(p.group_names.len() as i64 - 1),
        _ => return None,
    })
}
