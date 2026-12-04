//! Methods of `str` and `bytes`.

use super::builtins::{arity, byte_offset, char_index, char_len, expect_int, expect_str, no_kw, no_method, py_isspace, take_kw, Kw};
use super::interp::{unsupported, Ex, Interp, R};
use super::value::*;
use std::rc::Rc;

fn search_bounds(interp: &Interp, s: &str, args: &[Value]) -> R<Option<(usize, usize)>> {
    let index = |value: Option<&Value>| match value {
        None | Some(Value::None) => Ok(None),
        Some(Value::Int(value)) => Ok(Some(*value)),
        Some(Value::Bool(value)) => Ok(Some(i64::from(*value))),
        _ => Err(interp.exc(
            ExcKind::TypeError,
            "slice indices must be integers or have an __index__ method",
        )),
    };
    let start = index(args.first())?;
    let end = index(args.get(1))?;
    if start.is_none() && end.is_none() {
        return Ok(Some((0, s.len())));
    }

    let len = char_len(s) as i64;
    let adjust = |v: i64| if v < 0 { (v + len).max(0) } else { v };
    let start = adjust(start.unwrap_or(0));
    let end = adjust(end.unwrap_or(len)).min(len);
    // An oversized start is out of range even for an empty needle.
    Ok((start <= end).then(|| (byte_offset(s, start as usize), byte_offset(s, end as usize))))
}

fn line_break_len(bytes: &[u8], index: usize) -> usize {
    match bytes[index] {
        b'\r' if bytes.get(index + 1) == Some(&b'\n') => 2,
        b'\x0a'..=b'\x0d' | b'\x1c'..=b'\x1e' => 1,
        0xc2 if bytes.get(index + 1) == Some(&0x85) => 2,
        0xe2 if matches!(bytes.get(index + 1..index + 3), Some([0x80, 0xa8 | 0xa9])) => 3,
        _ => 0,
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn line_break_candidates(chunk: &[u8; 16]) -> u32 {
    use std::arch::x86_64::*;

    // SSE2 is baseline on x86-64. The array provides all 16 readable bytes.
    unsafe {
        let bytes = _mm_loadu_si128(chunk.as_ptr().cast());
        let ascii_range = |first: i8, last: i8| {
            _mm_and_si128(
                _mm_cmpgt_epi8(bytes, _mm_set1_epi8(first - 1)),
                _mm_cmpgt_epi8(_mm_set1_epi8(last + 1), bytes),
            )
        };
        let ascii = _mm_or_si128(ascii_range(0x0a, 0x0d), ascii_range(0x1c, 0x1e));
        let utf8 = _mm_or_si128(
            _mm_cmpeq_epi8(bytes, _mm_set1_epi8(0xc2u8 as i8)),
            _mm_cmpeq_epi8(bytes, _mm_set1_epi8(0xe2u8 as i8)),
        );
        _mm_movemask_epi8(_mm_or_si128(ascii, utf8)) as u32
    }
}

pub fn splitlines(s: &str, keepends: bool) -> Vec<Value> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut emit = |index| {
        if index < start {
            return; // LF already consumed as part of CRLF.
        }
        let len = line_break_len(bytes, index);
        if len != 0 {
            let end = index + len;
            out.push(Value::str(&s[start..if keepends { end } else { index }]));
            start = end;
        }
    };
    #[cfg(target_arch = "x86_64")]
    let tail = {
        let (chunks, tail) = bytes.as_chunks::<16>();
        for (chunk_index, chunk) in chunks.iter().enumerate() {
            let mut candidates = line_break_candidates(chunk);
            while candidates != 0 {
                emit(chunk_index * 16 + candidates.trailing_zeros() as usize);
                candidates &= candidates - 1;
            }
        }
        tail
    };
    #[cfg(not(target_arch = "x86_64"))]
    let tail = bytes;
    for index in (bytes.len() - tail.len())..bytes.len() {
        emit(index);
    }
    if start < s.len() {
        out.push(Value::str(&s[start..]));
    }
    out
}

fn split_whitespace(s: &str, maxsplit: i64) -> Vec<Value> {
    let mut out = Vec::new();
    let mut rest = s.trim_start_matches(py_isspace);
    while !rest.is_empty() {
        if maxsplit >= 0 && out.len() as i64 >= maxsplit {
            out.push(Value::str(rest));
            return out;
        }
        let end = rest.find(py_isspace).unwrap_or(rest.len());
        out.push(Value::str(&rest[..end]));
        rest = rest[end..].trim_start_matches(py_isspace);
    }
    out
}

fn rsplit_whitespace(s: &str, maxsplit: i64) -> Vec<Value> {
    let mut out = Vec::new();
    let mut rest = s.trim_end_matches(py_isspace);
    while !rest.is_empty() {
        if maxsplit >= 0 && out.len() as i64 >= maxsplit {
            out.push(Value::str(rest));
            break;
        }
        let start = rest.rfind(py_isspace).map(|i| i + rest[i..].chars().next().unwrap().len_utf8()).unwrap_or(0);
        out.push(Value::str(&rest[start..]));
        rest = rest[..start].trim_end_matches(py_isspace);
    }
    out.reverse();
    out
}

fn strip_chars<'a>(interp: &Interp, s: &'a str, chars: Option<&Value>, left: bool, right: bool) -> R<&'a str> {
    let mut out = s;
    match chars {
        None | Some(Value::None) => {
            if left {
                out = out.trim_start_matches(py_isspace);
            }
            if right {
                out = out.trim_end_matches(py_isspace);
            }
        }
        Some(Value::Str(set)) => {
            let set: Vec<char> = set.chars().collect();
            if left {
                out = out.trim_start_matches(|c| set.contains(&c));
            }
            if right {
                out = out.trim_end_matches(|c| set.contains(&c));
            }
        }
        Some(other) => {
            return Err(interp.exc(
                ExcKind::TypeError,
                format!("strip arg must be None or str, not {}", other.type_name()),
            ));
        }
    }
    Ok(out)
}

fn join_strings(interp: &Interp, separator: &str, items: &[Value]) -> R<Value> {
    if let [item @ Value::Str(_)] = items {
        return Ok(item.clone());
    }
    let too_long = || Ex::Unsupported("joined string exceeds native allocation limits".into());
    let mut size = separator.len().checked_mul(items.len().saturating_sub(1)).ok_or_else(too_long)?;
    for (index, item) in items.iter().enumerate() {
        let Value::Str(text) = item else {
            return Err(interp.exc(
                ExcKind::TypeError,
                format!("sequence item {index}: expected str instance, {} found", item.type_name()),
            ));
        };
        size = size.checked_add(text.len()).ok_or_else(too_long)?;
    }

    let mut joined = String::new();
    joined.try_reserve_exact(size).map_err(|_| too_long())?;
    for (index, item) in items.iter().enumerate() {
        if index != 0 {
            joined.push_str(separator);
        }
        let Value::Str(text) = item else { unreachable!("join validated all items") };
        joined.push_str(text);
    }
    Ok(Value::string(joined))
}

pub fn str_method(interp: &mut Interp, s: &Rc<str>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let receiver = Value::Str(s.clone());
    match name {
        "replace" => {
            let count = take_kw(&mut kw, "count");
            no_kw(&kw, name)?;
            arity(interp, &args, 2, 3, name)?;
            let old = expect_str(interp, &args[0], "replace() argument 1")?;
            let new = expect_str(interp, &args[1], "replace() argument 2")?;
            let count = match args.get(2).or(count.as_ref()) {
                Some(v) => expect_int(interp, v, "count")?,
                None => -1,
            };
            if count < 0 {
                if old.is_empty() {
                    let mut out = String::new();
                    out.push_str(new);
                    for c in s.chars() {
                        out.push(c);
                        out.push_str(new);
                    }
                    return Ok(Value::string(out));
                }
                if !s.contains(&**old) {
                    return Ok(receiver);
                }
                return Ok(Value::string(s.replace(&**old, new)));
            }
            if old.is_empty() {
                let mut out = String::new();
                let mut remaining = count;
                for c in s.chars() {
                    if remaining > 0 {
                        out.push_str(new);
                        remaining -= 1;
                    }
                    out.push(c);
                }
                if remaining > 0 {
                    out.push_str(new);
                }
                return Ok(Value::string(out));
            }
            Ok(Value::string(s.replacen(&**old, new, count as usize)))
        }
        "strip" | "lstrip" | "rstrip" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 0, 1, name)?;
            let out = strip_chars(interp, s, args.first(), name != "rstrip", name != "lstrip")?;
            if out.len() == s.len() {
                return Ok(receiver);
            }
            Ok(Value::str(out))
        }
        "split" | "rsplit" => {
            let sep_kw = take_kw(&mut kw, "sep");
            let max_kw = take_kw(&mut kw, "maxsplit");
            no_kw(&kw, name)?;
            arity(interp, &args, 0, 2, name)?;
            let sep = args.first().cloned().or(sep_kw).unwrap_or(Value::None);
            let maxsplit = match args.get(1).cloned().or(max_kw) {
                Some(v) => expect_int(interp, &v, "maxsplit")?,
                None => -1,
            };
            let parts = match &sep {
                Value::None => {
                    if name == "split" {
                        split_whitespace(s, maxsplit)
                    } else {
                        rsplit_whitespace(s, maxsplit)
                    }
                }
                Value::Str(sep) => {
                    if sep.is_empty() {
                        return Err(interp.exc(ExcKind::ValueError, "empty separator"));
                    }
                    if name == "split" {
                        if maxsplit < 0 {
                            s.split(&**sep).map(Value::str).collect()
                        } else {
                            s.splitn(maxsplit as usize + 1, &**sep).map(Value::str).collect()
                        }
                    } else {
                        let mut parts: Vec<Value> = if maxsplit < 0 {
                            s.rsplit(&**sep).map(Value::str).collect()
                        } else {
                            s.rsplitn(maxsplit as usize + 1, &**sep).map(Value::str).collect()
                        };
                        parts.reverse();
                        parts
                    }
                }
                other => {
                    return Err(interp.exc(
                        ExcKind::TypeError,
                        format!("must be str or None, not {}", other.type_name()),
                    ));
                }
            };
            Ok(Value::list(parts))
        }
        "splitlines" => {
            let keep_kw = take_kw(&mut kw, "keepends");
            no_kw(&kw, name)?;
            let given = args.len() + usize::from(keep_kw.is_some());
            if given > 1 {
                return Err(interp.exc(
                    ExcKind::TypeError,
                    format!("splitlines() takes at most 1 argument ({given} given)"),
                ));
            }
            let keepends = match args.first().or(keep_kw.as_ref()) {
                Some(value) => interp.truthy(value)?,
                None => false,
            };
            Ok(Value::list(splitlines(s, keepends)))
        }
        "join" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 1, name)?;
            match &args[0] {
                Value::List(items) => join_strings(interp, s, &items.borrow()),
                Value::Tuple(items) => join_strings(interp, s, items),
                iterable => {
                    // CPython exhausts iterables before reporting a non-string item.
                    let items = interp.to_vec(iterable)?;
                    join_strings(interp, s, &items)
                }
            }
        }
        "startswith" | "endswith" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 3, name)?;
            let bounds = search_bounds(interp, s, &args[1..])?;
            let slice = bounds.map(|(start, end)| &s[start..end]);
            let candidates = match &args[0] {
                Value::Str(_) => &args[..1],
                Value::Tuple(items) => items,
                other => {
                    return Err(interp.exc(
                        ExcKind::TypeError,
                        format!("{name} first arg must be str or a tuple of str, not {}", other.type_name()),
                    ));
                }
            };
            for candidate in candidates {
                let Value::Str(text) = candidate else {
                    return Err(interp.exc(
                        ExcKind::TypeError,
                        format!("tuple for {name} must only contain str, not {}", candidate.type_name()),
                    ));
                };
                let matches = slice.is_some_and(|slice| {
                    if name == "startswith" {
                        slice.starts_with(&**text)
                    } else {
                        slice.ends_with(&**text)
                    }
                });
                if matches {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        }
        "find" | "rfind" | "index" | "rindex" | "count" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 3, name)?;
            let sub = expect_str(interp, &args[0], "must be str")?;
            let Some((bs, be)) = search_bounds(interp, s, &args[1..])? else {
                if name == "count" {
                    return Ok(Value::Int(0));
                }
                return not_found(interp, name);
            };
            let hay = &s[bs..be];
            if name == "count" {
                if sub.is_empty() {
                    return Ok(Value::Int(char_len(hay) as i64 + 1));
                }
                return Ok(Value::Int(hay.matches(&**sub).count() as i64));
            }
            let found = if name.starts_with('r') { hay.rfind(&**sub) } else { hay.find(&**sub) };
            match found {
                Some(b) => Ok(Value::Int(char_index(s, bs + b) as i64)),
                None => not_found(interp, name),
            }
        }
        "lower" | "upper" | "casefold" | "swapcase" | "title" | "capitalize" => {
            no_kw(&kw, name)?;
            let out = match name {
                "lower" | "casefold" => {
                    if name == "casefold" && !s.is_ascii() {
                        return unsupported("casefold of non-ASCII text");
                    }
                    s.to_lowercase()
                }
                "upper" => s.to_uppercase(),
                "swapcase" => s
                    .chars()
                    .flat_map(|c| -> Vec<char> {
                        if c.is_uppercase() {
                            c.to_lowercase().collect()
                        } else if c.is_lowercase() {
                            c.to_uppercase().collect()
                        } else {
                            vec![c]
                        }
                    })
                    .collect(),
                "title" => {
                    if !s.is_ascii() {
                        return unsupported("title() of non-ASCII text");
                    }
                    let mut out = String::with_capacity(s.len());
                    let mut prev_cased = false;
                    for c in s.chars() {
                        if prev_cased {
                            out.push(c.to_ascii_lowercase());
                        } else {
                            out.push(c.to_ascii_uppercase());
                        }
                        prev_cased = c.is_ascii_alphabetic();
                    }
                    out
                }
                _ => {
                    if !s.is_ascii() {
                        return unsupported("capitalize() of non-ASCII text");
                    }
                    let mut out = s.to_ascii_lowercase();
                    if let Some(first) = out.get_mut(0..1) {
                        first.make_ascii_uppercase();
                    }
                    out
                }
            };
            Ok(Value::string(out))
        }
        "isdigit" | "isdecimal" | "isnumeric" | "isalpha" | "isalnum" | "isspace" | "isupper"
        | "islower" | "isascii" | "isidentifier" | "istitle" | "isprintable" => {
            no_kw(&kw, name)?;
            if !s.is_ascii() && !matches!(name, "isspace" | "isascii") {
                return unsupported(format!("{name}() of non-ASCII text"));
            }
            let b = s.as_bytes();
            let result = match name {
                "isdigit" | "isdecimal" | "isnumeric" => !b.is_empty() && b.iter().all(u8::is_ascii_digit),
                "isalpha" => !b.is_empty() && b.iter().all(u8::is_ascii_alphabetic),
                "isalnum" => !b.is_empty() && b.iter().all(u8::is_ascii_alphanumeric),
                "isspace" => !s.is_empty() && s.chars().all(py_isspace),
                "isupper" => b.iter().any(u8::is_ascii_uppercase) && !b.iter().any(u8::is_ascii_lowercase),
                "islower" => b.iter().any(u8::is_ascii_lowercase) && !b.iter().any(u8::is_ascii_uppercase),
                "isascii" => s.is_ascii(),
                "isprintable" => b.iter().all(|c| (0x20..0x7f).contains(c)),
                "istitle" => {
                    let mut prev_cased = false;
                    let mut any = false;
                    let mut ok = true;
                    for &c in b {
                        if c.is_ascii_uppercase() {
                            if prev_cased {
                                ok = false;
                            }
                            prev_cased = true;
                            any = true;
                        } else if c.is_ascii_lowercase() {
                            if !prev_cased {
                                ok = false;
                            }
                            prev_cased = true;
                            any = true;
                        } else {
                            prev_cased = false;
                        }
                    }
                    ok && any
                }
                _ => {
                    !b.is_empty()
                        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
                        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
                }
            };
            Ok(Value::Bool(result))
        }
        "zfill" => {
            arity(interp, &args, 1, 1, name)?;
            let width = expect_int(interp, &args[0], "width")?;
            let len = char_len(s) as i64;
            if width <= len {
                return Ok(receiver);
            }
            let pad = "0".repeat((width - len) as usize);
            let (sign, rest) = match s.as_bytes().first() {
                Some(b'+' | b'-') => (&s[..1], &s[1..]),
                _ => ("", &s[..]),
            };
            Ok(Value::string(format!("{sign}{pad}{rest}")))
        }
        "ljust" | "rjust" | "center" => {
            no_kw(&kw, name)?;
            arity(interp, &args, 1, 2, name)?;
            let width = expect_int(interp, &args[0], "width")?;
            let fill = match args.get(1) {
                Some(Value::Str(f)) if char_len(f) == 1 => f.chars().next().unwrap(),
                Some(_) => {
                    return Err(interp.exc(
                        ExcKind::TypeError,
                        "The fill character must be exactly one character long",
                    ));
                }
                None => ' ',
            };
            let len = char_len(s) as i64;
            if width <= len {
                return Ok(receiver);
            }
            let total = (width - len) as usize;
            let (left, right) = match name {
                "ljust" => (0, total),
                "rjust" => (total, 0),
                _ => {
                    let left = total / 2 + (total & width as usize & 1);
                    (left, total - left)
                }
            };
            let mut out = String::new();
            out.extend(std::iter::repeat_n(fill, left));
            out.push_str(s);
            out.extend(std::iter::repeat_n(fill, right));
            Ok(Value::string(out))
        }
        "partition" | "rpartition" => {
            arity(interp, &args, 1, 1, name)?;
            let sep = expect_str(interp, &args[0], "must be str")?;
            if sep.is_empty() {
                return Err(interp.exc(ExcKind::ValueError, "empty separator"));
            }
            let found = if name == "partition" { s.find(&**sep) } else { s.rfind(&**sep) };
            Ok(Value::tuple(match found {
                Some(i) => vec![Value::str(&s[..i]), Value::Str(sep.clone()), Value::str(&s[i + sep.len()..])],
                None if name == "partition" => vec![receiver.clone(), Value::str(""), Value::str("")],
                None => vec![Value::str(""), Value::str(""), receiver.clone()],
            }))
        }
        "removeprefix" | "removesuffix" => {
            arity(interp, &args, 1, 1, name)?;
            let affix = expect_str(interp, &args[0], "must be str")?;
            let out = if name == "removeprefix" {
                s.strip_prefix(&**affix)
            } else {
                s.strip_suffix(&**affix)
            };
            Ok(out.map(Value::str).unwrap_or(receiver))
        }
        "encode" => {
            let encoding = args.first().cloned().or_else(|| take_kw(&mut kw, "encoding"));
            let errors = args.get(1).cloned().or_else(|| take_kw(&mut kw, "errors"));
            no_kw(&kw, name)?;
            let encoding = match &encoding {
                None => "utf-8".to_string(),
                Some(Value::Str(e)) => e.to_ascii_lowercase().replace('_', "-"),
                Some(_) => return Err(interp.type_error("encode() argument 'encoding' must be str")),
            };
            let _ = errors;
            match encoding.as_str() {
                "utf-8" | "utf8" => Ok(Value::Bytes(Rc::from(s.as_bytes().to_vec()))),
                "ascii" | "us-ascii" if s.is_ascii() => Ok(Value::Bytes(Rc::from(s.as_bytes().to_vec()))),
                "latin-1" | "latin1" | "iso-8859-1" if s.chars().all(|c| (c as u32) < 256) => {
                    Ok(Value::Bytes(Rc::from(s.chars().map(|c| c as u32 as u8).collect::<Vec<u8>>())))
                }
                _ => unsupported(format!("encoding {encoding}")),
            }
        }
        "expandtabs" => {
            let size = match args.first().cloned().or_else(|| take_kw(&mut kw, "tabsize")) {
                Some(v) => expect_int(interp, &v, "tabsize")?,
                None => 8,
            };
            let mut out = String::new();
            let mut column = 0i64;
            for c in s.chars() {
                match c {
                    '\t' => {
                        if size > 0 {
                            let spaces = size - column % size;
                            out.extend(std::iter::repeat_n(' ', spaces as usize));
                            column += spaces;
                        }
                    }
                    '\n' | '\r' => {
                        out.push(c);
                        column = 0;
                    }
                    _ => {
                        out.push(c);
                        column += 1;
                    }
                }
            }
            Ok(Value::string(out))
        }
        "format" => {
            let text = format_method(interp, s, &args, &kw)?;
            Ok(Value::string(text))
        }
        "translate" => {
            arity(interp, &args, 1, 1, name)?;
            let Value::Dict(table) = &args[0] else {
                return unsupported("translate with a non-dict table");
            };
            let table = table.borrow();
            let mut out = String::new();
            for c in s.chars() {
                match table.map.get(&Key(Value::Int(c as i64))) {
                    None => out.push(c),
                    Some(Value::None) => {}
                    Some(Value::Str(r)) => out.push_str(r),
                    Some(Value::Int(i)) => match char::from_u32(*i as u32) {
                        Some(r) => out.push(r),
                        None => return unsupported("translate to invalid code point"),
                    },
                    Some(_) => return unsupported("translate value type"),
                }
            }
            Ok(Value::string(out))
        }
        _ => no_method(interp, &receiver, name),
    }
}

fn not_found(interp: &Interp, name: &str) -> R<Value> {
    if name == "index" || name == "rindex" {
        Err(interp.exc(ExcKind::ValueError, "substring not found"))
    } else {
        Ok(Value::Int(-1))
    }
}

pub fn maketrans(interp: &mut Interp, args: Vec<Value>) -> R<Value> {
    let mut map = Map::default();
    match args.as_slice() {
        [Value::Dict(d)] => {
            for (k, v) in d.borrow().map.iter() {
                let key = match &k.0 {
                    Value::Str(s) if char_len(s) == 1 => Value::Int(s.chars().next().unwrap() as i64),
                    Value::Int(i) => Value::Int(*i),
                    _ => return unsupported("maketrans key"),
                };
                map.insert(Key(key), v.clone());
            }
        }
        [Value::Str(a), Value::Str(b), rest @ ..] => {
            if char_len(a) != char_len(b) {
                return Err(interp.exc(
                    ExcKind::ValueError,
                    "the first two maketrans arguments must have equal length",
                ));
            }
            for (x, y) in a.chars().zip(b.chars()) {
                map.insert(Key(Value::Int(x as i64)), Value::Int(y as i64));
            }
            if let Some(Value::Str(delete)) = rest.first() {
                for c in delete.chars() {
                    map.insert(Key(Value::Int(c as i64)), Value::None);
                }
            }
        }
        _ => return unsupported("maketrans arguments"),
    }
    Ok(Value::dict(map))
}

/// `str.format` with auto/explicit numbering, names, attribute and index lookups.
pub fn format_method(interp: &mut Interp, fmt: &str, args: &[Value], kw: &Kw) -> R<String> {
    let mut out = String::new();
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    let mut auto = 0usize;
    let mut manual = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '{' {
            if chars.get(i + 1) == Some(&'{') {
                out.push('{');
                i += 2;
                continue;
            }
            let mut depth = 1;
            let mut j = i + 1;
            while j < chars.len() {
                match chars[j] {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if j >= chars.len() {
                return Err(interp.exc(ExcKind::ValueError, "expected '}' before end of string"));
            }
            let field: String = chars[i + 1..j].iter().collect();
            i = j + 1;
            let (head, spec) = match field.find(':') {
                Some(p) => (&field[..p], Some(&field[p + 1..])),
                None => (&field[..], None),
            };
            let (head, conversion) = match head.find('!') {
                Some(p) => (&head[..p], Some(&head[p + 1..])),
                None => (head, None),
            };
            let name_end = head.find(['.', '[']).unwrap_or(head.len());
            let (arg_name, mut rest) = head.split_at(name_end);
            let mut value = if arg_name.is_empty() {
                if manual {
                    return Err(interp.exc(
                        ExcKind::ValueError,
                        "cannot switch from manual field specification to automatic field numbering",
                    ));
                }
                let v = args.get(auto).cloned().ok_or_else(|| {
                    interp.exc(
                        ExcKind::IndexError,
                        format!("Replacement index {auto} out of range for positional args tuple"),
                    )
                })?;
                auto += 1;
                v
            } else if let Ok(index) = arg_name.parse::<usize>() {
                manual = true;
                args.get(index).cloned().ok_or_else(|| {
                    interp.exc(
                        ExcKind::IndexError,
                        format!("Replacement index {index} out of range for positional args tuple"),
                    )
                })?
            } else {
                match kw.iter().find(|(k, _)| &**k == arg_name) {
                    Some((_, v)) => v.clone(),
                    None => {
                        return Err(Ex::Py(Rc::new(ExcObj::new(
                            ExcKind::KeyError,
                            vec![Value::str(arg_name)],
                            true,
                        ))));
                    }
                }
            };
            while !rest.is_empty() {
                if let Some(r) = rest.strip_prefix('.') {
                    let end = r.find(['.', '[']).unwrap_or(r.len());
                    value = interp.get_attr(&value, &r[..end])?;
                    rest = &r[end..];
                } else if let Some(r) = rest.strip_prefix('[') {
                    let end = r.find(']').ok_or_else(|| interp.exc(ExcKind::ValueError, "Missing ']' in format string"))?;
                    let key = &r[..end];
                    let key = match key.parse::<i64>() {
                        Ok(n) => Value::Int(n),
                        Err(_) => Value::str(key),
                    };
                    value = interp.get_item(&value, &key)?;
                    rest = &r[end + 1..];
                } else {
                    return unsupported("format field syntax");
                }
            }
            let value = match conversion {
                None => value,
                Some("r") => Value::string(interp.repr(&value)?),
                Some("s") => Value::string(interp.to_str(&value)?),
                Some("a") => Value::string(super::builtins::ascii_of(&interp.repr(&value)?)),
                Some(_) => return unsupported("format conversion"),
            };
            match spec {
                Some(spec) if !spec.is_empty() => {
                    let spec = if spec.contains('{') {
                        format_method(interp, spec, args, kw)?
                    } else {
                        spec.to_string()
                    };
                    out.push_str(&super::format::format_value(interp, &value, &spec)?);
                }
                _ => out.push_str(&interp.to_str(&value)?),
            }
            continue;
        }
        if c == '}' {
            if chars.get(i + 1) == Some(&'}') {
                out.push('}');
                i += 2;
                continue;
            }
            return Err(interp.exc(ExcKind::ValueError, "Single '}' encountered in format string"));
        }
        out.push(c);
        i += 1;
    }
    Ok(out)
}

pub fn bytes_method(interp: &mut Interp, b: &Rc<[u8]>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let receiver = Value::Bytes(b.clone());
    let bytes_arg = |interp: &Interp, v: &Value| -> R<Rc<[u8]>> {
        match v {
            Value::Bytes(x) => Ok(x.clone()),
            other => Err(interp.exc(
                ExcKind::TypeError,
                format!("a bytes-like object is required, not '{}'", other.type_name()),
            )),
        }
    };
    match name {
        "decode" => {
            let encoding = args.first().cloned().or_else(|| take_kw(&mut kw, "encoding"));
            let errors = args.get(1).cloned().or_else(|| take_kw(&mut kw, "errors"));
            no_kw(&kw, name)?;
            super::builtins::decode_bytes(interp, b, encoding, errors)
        }
        "hex" => {
            no_kw(&kw, name)?;
            if !args.is_empty() {
                return unsupported("bytes.hex separator");
            }
            Ok(Value::string(b.iter().map(|x| format!("{x:02x}")).collect()))
        }
        "startswith" | "endswith" => {
            arity(interp, &args, 1, 1, name)?;
            let p = bytes_arg(interp, &args[0])?;
            Ok(Value::Bool(if name == "startswith" { b.starts_with(&p) } else { b.ends_with(&p) }))
        }
        "count" => {
            arity(interp, &args, 1, 1, name)?;
            let p = bytes_arg(interp, &args[0])?;
            if p.is_empty() {
                return Ok(Value::Int(b.len() as i64 + 1));
            }
            let mut n = 0;
            let mut i = 0;
            while let Some(pos) = memchr::memmem::find(&b[i..], &p) {
                n += 1;
                i += pos + p.len();
            }
            Ok(Value::Int(n))
        }
        "find" => {
            arity(interp, &args, 1, 1, name)?;
            let p = bytes_arg(interp, &args[0])?;
            Ok(Value::Int(memchr::memmem::find(b, &p).map(|i| i as i64).unwrap_or(-1)))
        }
        "replace" => {
            arity(interp, &args, 2, 2, name)?;
            let old = bytes_arg(interp, &args[0])?;
            let new = bytes_arg(interp, &args[1])?;
            if old.is_empty() {
                return unsupported("bytes.replace with empty pattern");
            }
            let mut out = Vec::with_capacity(b.len());
            let mut i = 0;
            while let Some(pos) = memchr::memmem::find(&b[i..], &old) {
                out.extend_from_slice(&b[i..i + pos]);
                out.extend_from_slice(&new);
                i += pos + old.len();
            }
            out.extend_from_slice(&b[i..]);
            Ok(Value::Bytes(Rc::from(out)))
        }
        "strip" | "lstrip" | "rstrip" if args.is_empty() => {
            let ws = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c');
            let mut start = 0;
            let mut end = b.len();
            if name != "rstrip" {
                while start < end && ws(&b[start]) {
                    start += 1;
                }
            }
            if name != "lstrip" {
                while end > start && ws(&b[end - 1]) {
                    end -= 1;
                }
            }
            Ok(Value::Bytes(Rc::from(&b[start..end])))
        }
        "split" if !args.is_empty() => {
            let sep = bytes_arg(interp, &args[0])?;
            if sep.is_empty() {
                return Err(interp.exc(ExcKind::ValueError, "empty separator"));
            }
            let mut out = Vec::new();
            let mut i = 0;
            while let Some(pos) = memchr::memmem::find(&b[i..], &sep) {
                out.push(Value::Bytes(Rc::from(&b[i..i + pos])));
                i += pos + sep.len();
            }
            out.push(Value::Bytes(Rc::from(&b[i..])));
            Ok(Value::list(out))
        }
        "splitlines" => {
            let text: String = b.iter().map(|&c| c as char).collect();
            let mut out = Vec::new();
            for line in splitlines(&text, false) {
                if let Value::Str(l) = line {
                    out.push(Value::Bytes(Rc::from(l.chars().map(|c| c as u32 as u8).collect::<Vec<u8>>())));
                }
            }
            if text.chars().any(|c| matches!(c, '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}')) {
                return unsupported("bytes.splitlines with non-newline separators");
            }
            Ok(Value::list(out))
        }
        "join" => {
            arity(interp, &args, 1, 1, name)?;
            let items = interp.to_vec(&args[0])?;
            let mut out = Vec::new();
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b);
                }
                out.extend_from_slice(&bytes_arg(interp, item)?);
            }
            Ok(Value::Bytes(Rc::from(out)))
        }
        "lower" => Ok(Value::Bytes(Rc::from(b.to_ascii_lowercase()))),
        "upper" => Ok(Value::Bytes(Rc::from(b.to_ascii_uppercase()))),
        _ => no_method(interp, &receiver, name),
    }
}
