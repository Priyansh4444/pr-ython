//! Methods of `str` and `bytes`.

use super::attrs::Quick;
use super::builtins::{Kw, arity, ascii_of, char_len, expect_int, expect_str, no_kw, no_method, py_isspace, take_kw};
use super::format::{pad_sections, take_balanced};
use super::interp::{Ex, Interp, R, unsupported};
use super::shared::{Shared, Text};
use super::value::{ExcKind, ExcObj, Key, Map, Value};
use memchr::memmem;
use std::iter::repeat_n;
use std::ops::ControlFlow;
use std::rc::Rc;

fn positional<'a, const N: usize>(args: &'a [Value], max: usize, name: &str) -> R<(&'a [Value; N], &'a [Value])> {
    arity(args, N, max, name)?;
    args.split_first_chunk().ok_or_else(|| Ex::Unsupported("missing validated positional arguments".into()))
}

fn index_value(n: usize) -> R<Value> {
    i64::try_from(n).map(Value::Int).map_err(|_| Ex::Unsupported("integer overflow".into()))
}

/// The range that the optional start and end of a search select, in a text of `len()` items.
/// `None` when the start is past the end, where even an empty needle is not found.
fn search_range(args: &[Value], len: impl FnOnce() -> usize) -> R<Option<(usize, usize)>> {
    let index = |value: Option<&Value>| match value {
        None | Some(Value::None) => Ok(None),
        Some(Value::Int(value)) => Ok(Some(*value)),
        Some(Value::Bool(value)) => Ok(Some(i64::from(*value))),
        Some(Value::BigInt(_) | Value::Instance(_)) => unsupported("a search bound beyond 64 bits"),
        _ => Err(Interp::type_error("slice indices must be integers or have an __index__ method")),
    };
    let (start, end) = (index(args.first())?, index(args.get(1))?);
    if start.is_none() && end.is_none() {
        return Ok(Some((0, usize::MAX)));
    }
    let len = i64::try_from(len()).map_err(|_| Ex::Unsupported("integer overflow".into()))?;
    let adjust = |v: i64| if v < 0 { v.saturating_add(len).max(0) } else { v };
    let (start, end) = (adjust(start.unwrap_or(0)), adjust(end.unwrap_or(len)).min(len));
    Ok(usize::try_from(start).ok().zip(usize::try_from(end).ok()).filter(|(start, end)| start <= end))
}

fn search_bounds<'a>(s: &'a Text, args: &[Value]) -> R<(usize, Option<&'a str>)> {
    let Some((start, end)) = search_range(args, || super::strindex::shape(s).1)? else { return Ok((0, None)) };
    if end == usize::MAX {
        return Ok((0, Some(s)));
    }
    let start = super::strindex::byte_offset(s, start);
    Ok((start, s.get(start..super::strindex::byte_offset(s, end))))
}

/// Counts non-overlapping occurrences of `needle` in `hay`, using SIMD single-byte scan when possible.
fn count_bytes(hay: &[u8], needle: &[u8]) -> usize {
    match needle {
        [] => hay.len().saturating_add(1),
        &[byte] => memchr::memchr_iter(byte, hay).count(),
        &[first, second] => {
            let mut count = 0usize;
            let mut next = 0usize;
            for pos in memchr::memchr_iter(first, hay) {
                if pos >= next && hay.get(pos.saturating_add(1)) == Some(&second) {
                    count = count.saturating_add(1);
                    next = pos.saturating_add(2);
                }
            }
            count
        }
        needle => memmem::find_iter(hay, needle).count(),
    }
}

/// In-place single-byte replacement (auto-vectorizes to SIMD on `old != new`).
fn replace_one_byte(bytes: &[u8], old: u8, new: u8, limit: usize) -> Vec<u8> {
    let mut out = bytes.to_vec();
    if old == new || limit == 0 {
        return out;
    }
    if limit == usize::MAX {
        for slot in &mut out {
            if *slot == old {
                *slot = new;
            }
        }
    } else {
        let mut remaining = limit;
        for slot in &mut out {
            if *slot == old {
                *slot = new;
                remaining = remaining.saturating_sub(1);
                if remaining == 0 {
                    break;
                }
            }
        }
    }
    out
}

/// Lowercase or uppercase hexadecimal encoding using a lookup table.
pub(super) fn encode_hex(bytes: &[u8], uppercase: bool) -> String {
    // Without a table, the compiler turns this into code for many bytes at once.
    let ten = if uppercase { b'A' } else { b'a' };
    let digit = |half: u8| if half < 10 { half | b'0' } else { half.wrapping_sub(10).wrapping_add(ten) };
    let mut out = vec![0; bytes.len().saturating_mul(2)];
    for (pair, byte) in out.as_chunks_mut().0.iter_mut().zip(bytes) {
        *pair = [digit(byte >> 4), digit(byte & 0xf)];
    }
    // SAFETY: every byte is an ASCII hex digit.
    unsafe { String::from_utf8_unchecked(out) }
}

fn find_bytes(hay: &[u8], needle: &[u8], reverse: bool) -> Option<usize> {
    match needle {
        &[byte] if reverse => memchr::memrchr(byte, hay),
        &[byte] => memchr::memchr(byte, hay),
        needle if reverse => memmem::rfind(hay, needle),
        needle => memmem::find(hay, needle),
    }
}

/// What a method finds of `part` in `hay`, which starts `start` characters into an ASCII text.
/// `None` where it raises an error, and for counting the empty string.
pub fn quick_search(quick: Quick, hay: &[u8], start: usize, part: &[u8]) -> Option<Value> {
    match quick {
        Quick::StartsWith => Some(Value::Bool(hay.starts_with(part))),
        Quick::EndsWith => Some(Value::Bool(hay.ends_with(part))),
        Quick::Count if !part.is_empty() => index_value(count_bytes(hay, part)).ok(),
        Quick::Find | Quick::RFind | Quick::Index | Quick::RIndex => {
            let backwards = matches!(quick, Quick::RFind | Quick::RIndex);
            let Some(place) = find_bytes(hay, part, backwards) else {
                return matches!(quick, Quick::Find | Quick::RFind).then_some(Value::Int(-1));
            };
            index_value(start.saturating_add(place)).ok()
        }
        _ => None,
    }
}

fn search(s: &Text, name: &str, args: &[Value]) -> R<Value> {
    let ([needle], bounds) = positional(args, 3, name)?;
    if matches!(name, "startswith" | "endswith") {
        let (_, hay) = search_bounds(s, bounds)?;
        let candidates = match needle {
            Value::Str(_) => std::slice::from_ref(needle),
            Value::Tuple(items) => items,
            other => {
                return Err(Interp::type_error(format!(
                    "{name} first arg must be str or a tuple of str, not {}",
                    other.type_name()
                )));
            }
        };
        for candidate in candidates {
            let Value::Str(text) = candidate else {
                return Err(Interp::type_error(format!(
                    "tuple for {name} must only contain str, not {}",
                    candidate.type_name()
                )));
            };
            if hay
                .is_some_and(|hay| if name == "startswith" { hay.starts_with(&**text) } else { hay.ends_with(&**text) })
            {
                return Ok(Value::Bool(true));
            }
        }
        return Ok(Value::Bool(false));
    }
    let needle = expect_str(needle, "must be str")?;
    let (start, hay) = search_bounds(s, bounds)?;
    if name == "count" {
        return index_value(hay.map_or(0, |hay| {
            if needle.is_empty() {
                char_len(hay).saturating_add(1)
            } else {
                count_bytes(hay.as_bytes(), needle.as_bytes())
            }
        }));
    }
    let found = hay.and_then(|hay| find_bytes(hay.as_bytes(), needle.as_bytes(), name.starts_with('r')));
    match found {
        Some(pos) => index_value(super::strindex::char_index(s, start.saturating_add(pos))),
        None if matches!(name, "index" | "rindex") => Err(Interp::exc(ExcKind::ValueError, "substring not found")),
        None => Ok(Value::Int(-1)),
    }
}

fn line_break_len(bytes: &[u8], index: usize) -> usize {
    match bytes.get(index) {
        Some(b'\r') if bytes.get(index.wrapping_add(1)) == Some(&b'\n') => 2,
        Some(b'\x0a'..=b'\x0d' | b'\x1c'..=b'\x1e') => 1,
        Some(0xc2) if bytes.get(index.wrapping_add(1)) == Some(&0x85) => 2,
        Some(0xe2) if matches!(bytes.get(index.wrapping_add(1)..index.wrapping_add(3)), Some([0x80, 0xa8 | 0xa9])) => 3,
        _ => 0,
    }
}

/// A line of `str.splitlines()` that compiled code can take, or a break it leaves to the interpreter.
pub(super) enum LineStep<'a> {
    /// `line` ends at `next`, and `chars` is its length in Unicode scalars.
    Line { line: &'a str, next: usize, chars: usize },
    /// The break at `at` is not `\n`, `\r\n`, or the end of the text.
    Other,
}

/// The next line from byte `at`, and the offset to continue from.
pub(super) fn next_line(text: &str, at: usize) -> Option<(&str, usize)> {
    text.as_bytes().get(at)?;
    fast_next_line(text, at).or_else(|| slow_next_line(text, at))
}

/// Like [`next_line`], but only the breaks a compiled loop takes inline.
pub(super) fn line_step(text: &str, at: usize) -> Option<LineStep<'_>> {
    text.as_bytes().get(at)?;
    if let Some((line, next)) = fast_next_line(text, at) {
        return Some(LineStep::Line { chars: line_chars(line), line, next });
    }
    slow_next_line(text, at).map(|_| LineStep::Other)
}

/// `\n`, `\r\n`, and a final line with no other line break. `None` means a slower break is in the way.
fn fast_next_line(text: &str, at: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let rest = bytes.get(at..)?;
    let Some(rel) = memchr::memchr(b'\n', rest) else {
        return fast_break_free(rest).then(|| text.get(at..).map(|line| (line, bytes.len())))?;
    };
    let (end, width) = match rel.checked_sub(1).and_then(|prev| rest.get(prev)).copied() {
        Some(b'\r') => (rel.saturating_sub(1), 2),
        _ => (rel, 1),
    };
    let line = rest.get(..end)?;
    fast_break_free(line).then(|| {
        let content = std::str::from_utf8(line).ok()?;
        let next = at.saturating_add(end).saturating_add(width);
        Some((content, next))
    })?
}

fn slow_next_line(text: &str, at: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let mut index = at;
    while index < bytes.len() {
        let len = line_break_len(bytes, index);
        if len != 0 {
            let line = text.get(at..index)?;
            return Some((line, index.saturating_add(len)));
        }
        index = index.saturating_add(1);
    }
    text.get(at..).map(|line| (line, bytes.len()))
}

/// Whether `bytes` holds none of the line breaks other than the `\n` a caller already split on.
fn fast_break_free(bytes: &[u8]) -> bool {
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if matches!(byte, b'\r' | b'\x0b' | b'\x0c' | b'\x1c'..=b'\x1e') {
            return false;
        }
        if byte == 0xc2 && bytes.get(index.saturating_add(1)) == Some(&0x85) {
            return false;
        }
        if byte == 0xe2
            && bytes.get(index.saturating_add(1)) == Some(&0x80)
            && matches!(bytes.get(index.saturating_add(2)), Some(0xa8 | 0xa9))
        {
            return false;
        }
        index = index.saturating_add(1);
    }
    true
}

fn line_chars(line: &str) -> usize {
    if line.is_ascii() { line.len() } else { line.bytes().filter(|byte| byte & 0xc0 != 0x80).count() }
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn line_break_candidates(chunk: &[u8; 16]) -> u32 {
    use std::arch::x86_64::{
        _mm_and_si128, _mm_cmpeq_epi8, _mm_cmpgt_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_or_si128, _mm_set1_epi8,
    };

    // SSE2 is baseline on x86-64. The array provides all 16 readable bytes.
    unsafe {
        let bytes = _mm_loadu_si128(chunk.as_ptr().cast());
        let ascii_range = |below, above| {
            _mm_and_si128(_mm_cmpgt_epi8(bytes, _mm_set1_epi8(below)), _mm_cmpgt_epi8(_mm_set1_epi8(above), bytes))
        };
        let ascii = _mm_or_si128(ascii_range(0x09, 0x0e), ascii_range(0x1b, 0x1f));
        let utf8 = _mm_or_si128(
            _mm_cmpeq_epi8(bytes, _mm_set1_epi8(i8::from_ne_bytes([0xc2]))),
            _mm_cmpeq_epi8(bytes, _mm_set1_epi8(i8::from_ne_bytes([0xe2]))),
        );
        _mm_movemask_epi8(_mm_or_si128(ascii, utf8)).cast_unsigned()
    }
}

pub fn splitlines(s: &str, keepends: bool) -> Vec<Value> {
    let mut out = Vec::new();
    visit_lines(s, keepends, |line| out.push(Value::str(line)));
    out
}

pub(super) fn visit_lines(s: &str, keepends: bool, mut visit: impl FnMut(&str)) {
    let _: ControlFlow<()> = try_visit_lines(s, keepends, |line| {
        visit(line);
        ControlFlow::Continue(())
    });
}

pub(super) fn try_visit_lines<B>(s: &str, keepends: bool, visit: impl FnMut(&str) -> ControlFlow<B>) -> ControlFlow<B> {
    try_visit_lines_from(s, 0, keepends, visit)
}

/// `str.splitlines()` from byte `at`, which is the start of a line.
pub(super) fn try_visit_lines_from<B>(
    s: &str,
    at: usize,
    keepends: bool,
    mut visit: impl FnMut(&str) -> ControlFlow<B>,
) -> ControlFlow<B> {
    let Some(s) = s.get(at..) else { return ControlFlow::Continue(()) };
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut emit = |index: usize| {
        if index >= start {
            let len = line_break_len(bytes, index);
            let end = index.wrapping_add(len);
            if len != 0
                && let Some(line) = s.get(start..if keepends { end } else { index })
            {
                visit(line)?;
                start = end;
            }
        }
        ControlFlow::Continue(())
    };
    #[cfg(target_arch = "x86_64")]
    let tail = {
        let (chunks, tail) = bytes.as_chunks::<16>();
        for (chunk_index, chunk) in chunks.iter().enumerate() {
            let mut candidates = line_break_candidates(chunk);
            while candidates != 0 {
                let lane = usize::try_from(candidates.trailing_zeros()).unwrap_or_default();
                emit(chunk_index.wrapping_mul(16).wrapping_add(lane))?;
                candidates &= candidates.wrapping_sub(1);
            }
        }
        tail
    };
    #[cfg(not(target_arch = "x86_64"))]
    let tail = bytes;
    for index in bytes.len().wrapping_sub(tail.len())..bytes.len() {
        emit(index)?;
    }
    if let Some(line) = s.get(start..).filter(|line| !line.is_empty()) {
        visit(line)?;
    }
    ControlFlow::Continue(())
}

fn split_whitespace(mut rest: &str, max: usize, reverse: bool) -> Vec<Value> {
    if max == usize::MAX {
        return if rest.is_ascii() {
            rest.as_bytes()
                .split(|b| matches!(*b, b'\t'..=b'\r' | 0x1c..=b' '))
                .filter(|word| !word.is_empty())
                .map(|word| {
                    // The ASCII check covered the entire input.
                    Value::str(unsafe { std::str::from_utf8_unchecked(word) })
                })
                .collect()
        } else {
            rest.split(py_isspace).filter(|word| !word.is_empty()).map(Value::str).collect()
        };
    }
    let mut out = Vec::new();
    for _ in 0..max {
        let next = if reverse {
            rest.trim_end_matches(py_isspace).rsplit_once(py_isspace).map(|(tail, word)| (word, tail))
        } else {
            rest.trim_start_matches(py_isspace).split_once(py_isspace)
        };
        let Some((word, tail)) = next else { break };
        out.push(Value::str(word));
        rest = tail;
    }
    let rest = if reverse { rest.trim_end_matches(py_isspace) } else { rest.trim_start_matches(py_isspace) };
    if !rest.is_empty() {
        out.push(Value::str(rest));
    }
    if reverse {
        out.reverse();
    }
    out
}

fn split(s: &str, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    let sep_kw = take_kw(&mut kw, "sep");
    let max_kw = take_kw(&mut kw, "maxsplit");
    no_kw(&kw, name)?;
    arity(args, 0, 2, name)?;
    let max = args.get(1).or(max_kw.as_ref()).map_or(Ok(-1), |v| expect_int(v, "maxsplit"))?;
    let limit = usize::try_from(max).unwrap_or(usize::MAX);
    let reverse = name == "rsplit";
    let parts = match args.first().or(sep_kw.as_ref()) {
        None | Some(Value::None) => split_whitespace(s, limit, reverse),
        Some(Value::Str(sep)) if sep.is_empty() => return Err(Interp::exc(ExcKind::ValueError, "empty separator")),
        Some(Value::Str(sep)) if limit == 1 => {
            let split = if reverse { s.rsplit_once(&**sep) } else { s.split_once(&**sep) };
            split.map_or_else(|| vec![Value::str(s)], |(left, right)| vec![Value::str(left), Value::str(right)])
        }
        Some(Value::Str(sep)) if reverse => {
            let mut parts: Vec<_> = s.rsplitn(limit.saturating_add(1), &**sep).map(Value::str).collect();
            parts.reverse();
            parts
        }
        Some(Value::Str(sep)) => s.splitn(limit.saturating_add(1), &**sep).map(Value::str).collect(),
        Some(other) => {
            return Err(Interp::type_error(format!("must be str or None, not {}", other.type_name())));
        }
    };
    Ok(Value::list(parts))
}

fn replace(s: &Text, args: &[Value], mut kw: Kw) -> R<Value> {
    let count = take_kw(&mut kw, "count");
    no_kw(&kw, "replace")?;
    let ([old, new], rest) = positional(args, 3, "replace")?;
    let old = expect_str(old, "replace() argument 1")?;
    let new = expect_str(new, "replace() argument 2")?;
    let count = rest.first().or(count.as_ref()).map_or(Ok(-1), |v| expect_int(v, "count"))?;
    let limit = usize::try_from(count).unwrap_or(usize::MAX);
    if limit == 0 {
        return Ok(Value::Str(s.clone()));
    }
    if old.is_empty() {
        return Ok(Value::string(s.replacen("", new, limit)));
    }
    let hay = s.as_bytes();
    let needle = old.as_bytes();
    let replacement = new.as_bytes();
    if let (&[old_b], &[new_b]) = (needle, replacement) {
        if old_b == new_b {
            return Ok(Value::Str(s.clone()));
        }
        let out = replace_one_byte(hay, old_b, new_b, limit);
        // SAFETY: `hay` is valid UTF-8 and both `old_b` and `new_b` are single-byte ASCII.
        return Ok(Value::string(unsafe { String::from_utf8_unchecked(out) }));
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut replaced = 0usize;
    let step = |end: usize, out: &mut Vec<u8>, start: &mut usize, replaced: &mut usize| -> bool {
        if let Some(chunk) = hay.get(*start..end) {
            if out.is_empty() {
                out.reserve(hay.len());
            }
            out.extend_from_slice(chunk);
            out.extend_from_slice(replacement);
        }
        *start = end.saturating_add(needle.len());
        *replaced = replaced.saturating_add(1);
        *replaced < limit
    };
    if let &[byte] = needle {
        for end in memchr::memchr_iter(byte, hay) {
            if !step(end, &mut out, &mut start, &mut replaced) {
                break;
            }
        }
    } else {
        for end in memmem::find_iter(hay, needle) {
            if !step(end, &mut out, &mut start, &mut replaced) {
                break;
            }
        }
    }
    if replaced == 0 {
        return Ok(Value::Str(s.clone()));
    }
    if let Some(tail) = hay.get(start..) {
        out.extend_from_slice(tail);
    }
    // SAFETY: `hay`, `needle`, and `replacement` are valid UTF-8, and splits fall on `needle` boundaries.
    Ok(Value::string(unsafe { String::from_utf8_unchecked(out) }))
}

pub(super) fn trim<'a>(s: &'a str, name: &str, matches: impl FnMut(char) -> bool + Copy) -> &'a str {
    let left = if name == "rstrip" { s } else { s.trim_start_matches(matches) };
    if name == "lstrip" { left } else { left.trim_end_matches(matches) }
}

fn strip(s: &Text, chars: Option<&Value>, name: &str) -> R<Value> {
    let out = match chars {
        None | Some(Value::None) => trim(s, name, py_isspace),
        Some(Value::Str(set)) => trim(s, name, |c| set.chars().any(|member| member == c)),
        Some(_) => {
            return Err(Interp::exc(ExcKind::TypeError, format!("{name} arg must be None or str")));
        }
    };
    Ok(if out.len() == s.len() { Value::Str(s.clone()) } else { Value::str(out) })
}

fn join_strings(separator: &str, items: &[Value]) -> R<Value> {
    if let [item @ Value::Str(_)] = items {
        return Ok(item.clone());
    }
    let too_long = || Ex::Unsupported("joined string exceeds native allocation limits".into());
    let mut size = separator.len().checked_mul(items.len().saturating_sub(1)).ok_or_else(too_long)?;
    for (index, item) in items.iter().enumerate() {
        let Value::Str(text) = item else {
            return Err(Interp::exc(
                ExcKind::TypeError,
                format!("sequence item {index}: expected str instance, {} found", item.type_name()),
            ));
        };
        size = size.checked_add(text.len()).ok_or_else(too_long)?;
    }
    let mut out = String::new();
    out.try_reserve_exact(size).map_err(|_| too_long())?;
    for (i, item) in items.iter().enumerate() {
        let Value::Str(text) = item else { return unsupported("invalid validated join item") };
        if i != 0 {
            out.push_str(separator);
        }
        out.push_str(text);
    }
    Ok(Value::string(out))
}

/// Short ASCII text in upper or lower case.
pub(super) fn ascii_case(s: &str, upper: bool) -> Option<Value> {
    let mut room = [0u8; 128];
    let out = room.get_mut(..s.len())?;
    out.copy_from_slice(s.as_bytes());
    if upper {
        out.make_ascii_uppercase();
    } else {
        out.make_ascii_lowercase();
    }
    // SAFETY: the conversion only changes ASCII letters.
    Some(Value::str(unsafe { std::str::from_utf8_unchecked(out) }))
}

pub(super) fn case_convert(s: &str, name: &str) -> R<Value> {
    if matches!(name, "casefold" | "title" | "capitalize") && !s.is_ascii() {
        return unsupported(format!("{name} of non-ASCII text"));
    }
    if matches!(name, "lower" | "casefold" | "upper")
        && s.is_ascii()
        && let Some(value) = ascii_case(s, name == "upper")
    {
        return Ok(value);
    }
    let out = match name {
        "lower" | "casefold" => s.to_lowercase(),
        "upper" => s.to_uppercase(),
        "capitalize" => {
            let mut out = s.to_ascii_lowercase();
            if let Some(first) = out.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            out
        }
        "title" => s
            .chars()
            .scan(false, |previous, c| {
                let lower = std::mem::replace(previous, c.is_ascii_alphabetic());
                Some(if lower { c.to_ascii_lowercase() } else { c.to_ascii_uppercase() })
            })
            .collect(),
        _ => {
            let mut out = String::with_capacity(s.len());
            for c in s.chars() {
                if c.is_uppercase() {
                    out.extend(c.to_lowercase());
                } else if c.is_lowercase() {
                    out.extend(c.to_uppercase());
                } else {
                    out.push(c);
                }
            }
            out
        }
    };
    Ok(Value::string(out))
}

fn is_title(bytes: &[u8]) -> bool {
    let mut in_word = false;
    let mut any = false;
    bytes.iter().all(|c| {
        let follows = std::mem::replace(&mut in_word, c.is_ascii_alphabetic());
        any |= in_word;
        !in_word || c.is_ascii_lowercase() == follows
    }) && any
}

/// What a method that tells what a string is made of says of `s`, if it is one.
pub fn predicate(s: &str, name: &str) -> Option<bool> {
    let b = s.as_bytes();
    let all = |test: fn(&u8) -> bool| !b.is_empty() && b.iter().all(test);
    Some(match name {
        "isdigit" | "isdecimal" | "isnumeric" => all(u8::is_ascii_digit),
        "isalpha" => all(u8::is_ascii_alphabetic),
        "isalnum" => all(u8::is_ascii_alphanumeric),
        "isspace" => !s.is_empty() && s.chars().all(py_isspace),
        "isupper" => b.iter().any(u8::is_ascii_uppercase) && !b.iter().any(u8::is_ascii_lowercase),
        "islower" => b.iter().any(u8::is_ascii_lowercase) && !b.iter().any(u8::is_ascii_uppercase),
        "isascii" => s.is_ascii(),
        "isprintable" => b.iter().all(|c| (0x20..0x7f).contains(c)),
        "istitle" => is_title(b),
        "isidentifier" => b.split_first().is_some_and(|(c, rest)| {
            (c.is_ascii_alphabetic() || *c == b'_') && rest.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
        }),
        _ => return None,
    })
}

fn single_char(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let first = chars.next()?;
    chars.as_str().is_empty().then_some(first)
}

fn justify(s: &Text, name: &str, args: &[Value]) -> R<Value> {
    let zfill = name == "zfill";
    let ([width], rest) = positional(args, if zfill { 1 } else { 2 }, name)?;
    let width = usize::try_from(expect_int(width, "width")?.max(0)).unwrap_or(usize::MAX);
    let fill = match rest.first() {
        None if zfill => '0',
        None => ' ',
        Some(value) => match value {
            Value::Str(f) if let Some(c) = single_char(f) => c,
            Value::Str(_) => return Err(Interp::type_error("The fill character must be exactly one character long")),
            other => {
                let message = format!("The fill character must be a unicode character, not {}", other.type_name());
                return Err(Interp::type_error(message));
            }
        },
    };
    let total = width.saturating_sub(char_len(s));
    if total == 0 {
        return Ok(Value::Str(s.clone()));
    }
    let (head, body) =
        if zfill && s.starts_with(['+', '-']) { s.split_at_checked(1).unwrap_or(("", s)) } else { ("", s.as_ref()) };
    let left = match name {
        "ljust" => 0,
        "center" => total.wrapping_div(2).saturating_add(total & width & 1),
        _ => total,
    };
    let padding = if zfill { [0, left, 0] } else { [left, 0, total.saturating_sub(left)] };
    pad_sections(body, head, fill, padding).map(Value::string)
}

fn partition(s: &Text, name: &str, args: &[Value]) -> R<Value> {
    let ([sep], _) = positional(args, 1, name)?;
    let sep = expect_str(sep, "must be str")?;
    if sep.is_empty() {
        return Err(Interp::exc(ExcKind::ValueError, "empty separator"));
    }
    let reverse = name == "rpartition";
    let found = if reverse { s.rsplit_once(&**sep) } else { s.split_once(&**sep) };
    Ok(Value::tuple(match found {
        Some((head, tail)) => vec![Value::str(head), Value::Str(sep.clone()), Value::str(tail)],
        None if reverse => vec![Value::str(""), Value::str(""), Value::Str(s.clone())],
        None => vec![Value::Str(s.clone()), Value::str(""), Value::str("")],
    }))
}

fn encoding_args(args: &[Value], mut kw: Kw, name: &str) -> R<(Option<Value>, Option<Value>)> {
    let mut args = args.iter().cloned();
    let encoding = args.next().or_else(|| take_kw(&mut kw, "encoding"));
    let errors = args.next().or_else(|| take_kw(&mut kw, "errors"));
    no_kw(&kw, name)?;
    Ok((encoding, errors))
}

pub fn encode(s: &str, encoding: Option<Value>, function: &str) -> R<Value> {
    let encoding = match encoding {
        None => return Ok(Value::Bytes(Shared::from(s.as_bytes()))),
        Some(Value::Str(e)) => e.to_ascii_lowercase().replace('_', "-"),
        Some(other) => return Err(super::builtins::codec_argument(function, "encoding", &other)),
    };
    match encoding.as_str() {
        "utf-8" | "utf8" => Ok(Value::Bytes(Shared::from(s.as_bytes()))),
        "ascii" | "us-ascii" if s.is_ascii() => Ok(Value::Bytes(Shared::from(s.as_bytes()))),
        "latin-1" | "latin1" | "iso-8859-1" => s
            .chars()
            .map(|c| u8::try_from(u32::from(c)))
            .collect::<Result<Vec<_>, _>>()
            .map(|bytes| Value::Bytes(Shared::from(bytes)))
            .map_err(|_| Ex::Unsupported(format!("encoding {encoding}"))),
        _ => unsupported(format!("encoding {encoding}")),
    }
}

pub fn expandtabs(s: &str, size: Option<&Value>) -> R<Value> {
    let size = size.map_or(Ok(8), |v| expect_int(v, "tabsize"))?;
    let size = usize::try_from(size.max(0)).unwrap_or(usize::MAX);
    let mut out = String::new();
    let mut column = 0usize;
    for c in s.chars() {
        match c {
            '\t' if size != 0 => {
                let spaces = size.saturating_sub(column.checked_rem(size).unwrap_or_default());
                out.try_reserve(spaces)
                    .map_err(|_| Ex::Unsupported("tab size exceeds native allocation limits".into()))?;
                out.extend(repeat_n(' ', spaces));
                column = 0;
            }
            '\t' => {}
            '\n' | '\r' => {
                out.push(c);
                column = 0;
            }
            _ => {
                out.push(c);
                column = column.saturating_add(1);
            }
        }
    }
    Ok(Value::string(out))
}

#[derive(Clone, Copy)]
enum AsciiSub {
    Keep,
    Drop,
    Byte(u8),
    Dict,
}

fn translate_entry(out: &mut Vec<u8>, c: char, entry: Option<&Value>) -> R<()> {
    let mut buf = [0_u8; 4];
    match entry {
        None => out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes()),
        Some(Value::None) => {}
        Some(Value::Str(r)) => out.extend_from_slice(r.as_bytes()),
        Some(Value::Int(i)) => match u32::try_from(*i).ok().and_then(char::from_u32) {
            Some(r) => out.extend_from_slice(r.encode_utf8(&mut buf).as_bytes()),
            None => return unsupported("translate to invalid code point"),
        },
        Some(_) => return unsupported("translate value type"),
    }
    Ok(())
}

fn translate(s: &str, args: &[Value]) -> R<Value> {
    let ([table], _) = positional(args, 1, "translate")?;
    let Value::Dict(table) = table else {
        return unsupported("translate with a non-dict table");
    };
    let table = table.borrow();
    let mut ascii = [AsciiSub::Keep; 128];
    for (key, value) in &table.map {
        if let Value::Int(code) = key.0
            && let Ok(index) = usize::try_from(code)
            && let Some(slot) = ascii.get_mut(index)
        {
            *slot = match value {
                Value::None => AsciiSub::Drop,
                Value::Int(i) if (0..128).contains(i) => AsciiSub::Byte(u8::try_from(*i).unwrap_or(0)),
                Value::Str(r) if r.len() == 1 => AsciiSub::Byte(r.as_bytes().first().copied().unwrap_or(0)),
                _ => AsciiSub::Dict,
            };
        }
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut start = 0usize;
    let mut i = 0usize;
    while let Some(&byte) = bytes.get(i) {
        if let Some(&sub) = ascii.get(usize::from(byte)) {
            match sub {
                AsciiSub::Keep => {}
                AsciiSub::Drop => {
                    if let Some(run) = bytes.get(start..i) {
                        out.extend_from_slice(run);
                    }
                    start = i.saturating_add(1);
                }
                AsciiSub::Byte(rep) => {
                    if let Some(run) = bytes.get(start..i) {
                        out.extend_from_slice(run);
                    }
                    out.push(rep);
                    start = i.saturating_add(1);
                }
                AsciiSub::Dict => {
                    if let Some(run) = bytes.get(start..i) {
                        out.extend_from_slice(run);
                    }
                    let c = char::from(byte);
                    translate_entry(&mut out, c, table.map.get(&Key(code_point(c))))?;
                    start = i.saturating_add(1);
                }
            }
            i = i.saturating_add(1);
        } else {
            if let Some(run) = bytes.get(start..i) {
                out.extend_from_slice(run);
            }
            let Some(tail) = s.get(i..) else { break };
            let Some(c) = tail.chars().next() else { break };
            translate_entry(&mut out, c, table.map.get(&Key(code_point(c))))?;
            i = i.saturating_add(c.len_utf8());
            start = i;
        }
    }
    if let Some(run) = bytes.get(start..) {
        out.extend_from_slice(run);
    }
    // SAFETY: `s` is valid UTF-8, ASCII splits occur on ASCII bytes, and every replacement is valid UTF-8.
    Ok(Value::string(unsafe { String::from_utf8_unchecked(out) }))
}

/// The items of an argument, with the function's own message for one that has none.
pub fn iterable_of(interp: &mut Interp, value: &Value, message: &str) -> R<Vec<Value>> {
    interp.collect_values(value).map_err(|error| not_iterable_as(error, value, message))
}

/// `error`, with `message` if it says that `value` has no iterator.
pub fn not_iterable_as(error: Ex, value: &Value, message: &str) -> Ex {
    match error {
        Ex::Py(exc)
            if exc.is_message(ExcKind::TypeError, &format!("'{}' object is not iterable", value.type_name())) =>
        {
            Interp::type_error(message)
        }
        error => error,
    }
}

pub fn str_method(interp: &mut Interp, s: &Text, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    match name {
        "replace" => replace(s, args, kw),
        "maketrans" => maketrans(args.to_vec()),
        "split" | "rsplit" => split(s, name, args, kw),
        "splitlines" => {
            let keep_kw = take_kw(&mut kw, "keepends");
            no_kw(&kw, name)?;
            let given = args.len().saturating_add(usize::from(keep_kw.is_some()));
            if given > 1 {
                return Err(Interp::exc(
                    ExcKind::TypeError,
                    format!("splitlines() takes at most 1 argument ({given} given)"),
                ));
            }
            let keep = args.first().or(keep_kw.as_ref()).map_or(Ok(false), |value| interp.truthy(value))?;
            Ok(Value::list(splitlines(s, keep)))
        }
        "join" => {
            no_kw(&kw, name)?;
            let ([items], _) = positional(args, 1, name)?;
            match items {
                Value::List(items) => join_strings(s, &items.borrow()),
                Value::Tuple(items) => join_strings(s, items),
                // CPython exhausts iterables before reporting a non-string item.
                iterable => {
                    let items = iterable_of(interp, iterable, "can only join an iterable")?;
                    join_strings(s, &items)
                }
            }
        }
        "startswith"
            if kw.is_empty()
                && let [Value::Str(prefix)] = args =>
        {
            Ok(Value::Bool(s.starts_with(&**prefix)))
        }
        "endswith"
            if kw.is_empty()
                && let [Value::Str(suffix)] = args =>
        {
            Ok(Value::Bool(s.ends_with(&**suffix)))
        }
        "startswith" | "endswith" | "find" | "rfind" | "index" | "rindex" | "count" => {
            no_kw(&kw, name)?;
            search(s, name, args)
        }
        "strip" | "lstrip" | "rstrip" => {
            no_kw(&kw, name)?;
            arity(args, 0, 1, name)?;
            strip(s, args.first(), name)
        }
        "lower" | "upper" | "casefold" | "swapcase" | "title" | "capitalize" => {
            no_kw(&kw, name)?;
            arity(args, 0, 0, name)?;
            case_convert(s, name)
        }
        "isdigit" | "isdecimal" | "isnumeric" | "isalpha" | "isalnum" | "isspace" | "isupper" | "islower"
        | "isascii" | "isidentifier" | "istitle" | "isprintable" => {
            no_kw(&kw, name)?;
            arity(args, 0, 0, name)?;
            predicate(s, name)
                .filter(|_| s.is_ascii() || matches!(name, "isspace" | "isascii"))
                .map(Value::Bool)
                .ok_or_else(|| Ex::Unsupported(format!("{name}() of non-ASCII text")))
        }
        "ljust" | "rjust" | "center" | "zfill" => {
            if name != "zfill" {
                no_kw(&kw, name)?;
            }
            justify(s, name, args)
        }
        "partition" | "rpartition" => partition(s, name, args),
        "removeprefix" | "removesuffix" => {
            let ([affix], _) = positional(args, 1, name)?;
            let affix = expect_str(affix, "must be str")?;
            let out = if name == "removeprefix" { s.strip_prefix(&**affix) } else { s.strip_suffix(&**affix) };
            Ok(out.map_or_else(|| Value::Str(s.clone()), Value::str))
        }
        "encode" => {
            let (encoding, _) = encoding_args(args, kw, name)?;
            encode(s, encoding, name)
        }
        "expandtabs" => {
            arity(args, 0, 1, name)?;
            let size = args.first().cloned().or_else(|| take_kw(&mut kw, "tabsize"));
            no_kw(&kw, name)?;
            expandtabs(s, size.as_ref())
        }
        "format" => format_method(interp, s, args, &kw).map(Value::string),
        "translate" => {
            no_kw(&kw, name)?;
            translate(s, args)
        }
        _ => no_method(interp, &Value::Str(s.clone()), name),
    }
}

fn code_point(c: char) -> Value {
    Value::Int(i64::from(u32::from(c)))
}

pub fn maketrans(args: Vec<Value>) -> R<Value> {
    let mut map = Map::default();
    let mut args = args.into_iter();
    match (args.next(), args.next()) {
        (Some(Value::Dict(d)), None) => {
            for (k, v) in &d.borrow().map {
                let key = match &k.0 {
                    Value::Str(s) if let Some(c) = single_char(s) => code_point(c),
                    Value::Int(i) => Value::Int(*i),
                    _ => return unsupported("maketrans key"),
                };
                map.insert(Key(key), v.clone());
            }
        }
        (Some(Value::Str(a)), Some(Value::Str(b))) => {
            if char_len(&a) != char_len(&b) {
                return Err(Interp::exc(
                    ExcKind::ValueError,
                    "the first two maketrans arguments must have equal length",
                ));
            }
            map.extend(a.chars().zip(b.chars()).map(|(x, y)| (Key(code_point(x)), code_point(y))));
            if let Some(Value::Str(delete)) = args.next() {
                map.extend(delete.chars().map(|c| (Key(code_point(c)), Value::None)));
            }
        }
        _ => return unsupported("maketrans arguments"),
    }
    Ok(Value::dict(map))
}

fn split_attr(text: &str) -> (&str, &str) {
    let index = text.find(['.', '[']).unwrap_or(text.len());
    text.split_at_checked(index).unwrap_or((text, ""))
}

fn field_value(interp: &mut Interp, mut value: Value, mut rest: &str) -> R<Value> {
    while !rest.is_empty() {
        if let Some(attr) = rest.strip_prefix('.') {
            let (name, tail) = split_attr(attr);
            value = interp.get_attr(&value, name)?;
            rest = tail;
        } else if let Some(index) = rest.strip_prefix('[') {
            let (key, tail) = index
                .split_once(']')
                .ok_or_else(|| Interp::exc(ExcKind::ValueError, "Missing ']' in format string"))?;
            let key = key.parse::<i64>().map_or_else(|_| Value::str(key), Value::Int);
            value = interp.get_item(&value, &key)?;
            rest = tail;
        } else {
            return unsupported("format field syntax");
        }
    }
    Ok(value)
}

fn format_argument(name: &str, args: &[Value], kw: &Kw, next_auto: &mut Option<usize>) -> R<Value> {
    let index = if name.is_empty() {
        let index = next_auto.ok_or_else(|| {
            Interp::exc(
                ExcKind::ValueError,
                "cannot switch from manual field specification to automatic field numbering",
            )
        })?;
        *next_auto = Some(index.saturating_add(1));
        index
    } else if let Ok(index) = name.parse::<usize>() {
        *next_auto = None;
        index
    } else {
        return kw
            .iter()
            .find(|(k, _)| &**k == name)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| Ex::Py(Rc::new(ExcObj::new(ExcKind::KeyError, vec![Value::str(name)], true))));
    };
    args.get(index).cloned().ok_or_else(|| {
        Interp::exc(ExcKind::IndexError, format!("Replacement index {index} out of range for positional args tuple"))
    })
}

/// `str.format` with auto/explicit numbering, names, attribute and index lookups.
pub fn format_method(interp: &mut Interp, mut fmt: &str, args: &[Value], kw: &Kw) -> R<String> {
    let mut out = String::new();
    let mut next_auto = Some(0);
    while let Some(index) = memchr::memchr2(b'{', b'}', fmt.as_bytes()) {
        let Some((literal, field)) = fmt.split_at_checked(index) else { return unsupported("invalid format boundary") };
        out.push_str(literal);
        if let Some(tail) = field.strip_prefix("{{").or_else(|| field.strip_prefix("}}")) {
            out.push(if field.starts_with('{') { '{' } else { '}' });
            fmt = tail;
            continue;
        }
        let Some(field) = field.strip_prefix('{') else {
            return Err(Interp::exc(ExcKind::ValueError, "Single '}' encountered in format string"));
        };
        let (field, tail) = take_balanced(field, '{', '}')
            .ok_or_else(|| Interp::exc(ExcKind::ValueError, "expected '}' before end of string"))?;
        fmt = tail;
        let (head, spec) = field.split_once(':').unwrap_or((field, ""));
        let (head, conversion) = head.split_once('!').map_or((head, None), |(h, c)| (h, Some(c)));
        let (name, lookups) = split_attr(head);
        let argument = format_argument(name, args, kw, &mut next_auto)?;
        let value = field_value(interp, argument, lookups)?;
        let value = match conversion {
            None => value,
            Some("r") => Value::string(interp.repr(&value)?),
            Some("s") => Value::string(interp.str_value(&value)?),
            Some("a") => Value::string(ascii_of(&interp.repr(&value)?)),
            Some(_) => return unsupported("format conversion"),
        };
        let nested;
        let spec = if spec.contains('{') {
            nested = format_method(interp, spec, args, kw)?;
            &nested
        } else {
            spec
        };
        super::format::format_value_into(interp, &mut out, &value, spec)?;
    }
    out.push_str(fmt);
    Ok(out)
}

fn bytes_arg(value: &Value) -> R<&[u8]> {
    match value {
        Value::Bytes(bytes) => Ok(bytes),
        Value::Obj(_) => unsupported("the buffer of an object"),
        other => Err(Interp::type_error(format!("a bytes-like object is required, not '{}'", other.type_name()))),
    }
}

fn bytes_splitlines(b: &[u8]) -> R<Value> {
    if b.iter().any(|c| matches!(c, b'\x0b' | b'\x0c' | b'\x1c' | b'\x1d' | b'\x1e' | 0x85)) {
        return unsupported("bytes.splitlines with non-newline separators");
    }
    let (mut out, mut rest) = (Vec::new(), b);
    while let Some(pos) = memchr::memchr2(b'\r', b'\n', rest) {
        let Some((line, sep)) = rest.split_at_checked(pos) else { return unsupported("invalid byte boundary") };
        out.push(Value::Bytes(Shared::from(line)));
        rest = match sep {
            [b'\r', b'\n', rest @ ..] | [_, rest @ ..] => rest,
            [] => return unsupported("missing newline"),
        };
    }
    if !rest.is_empty() {
        out.push(Value::Bytes(Shared::from(rest)));
    }
    Ok(Value::list(out))
}

const fn bytes_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c')
}

/// The methods that take one part off the bytes.
fn bytes_parts(b: &[u8], name: &str, part: &[u8]) -> R<Value> {
    let value = |bytes: &[u8]| Value::Bytes(Shared::from(bytes));
    match name {
        "removeprefix" => return Ok(value(b.strip_prefix(part).unwrap_or(b))),
        "removesuffix" => return Ok(value(b.strip_suffix(part).unwrap_or(b))),
        _ if part.is_empty() => return Err(Interp::exc(ExcKind::ValueError, "empty separator")),
        _ => {}
    }
    let reverse = name == "rpartition";
    let found = if reverse { memmem::rfind(b, part) } else { memmem::find(b, part) };
    let (head, middle, tail): (&[u8], &[u8], &[u8]) = match found.and_then(|place| b.split_at_checked(place)) {
        Some((head, rest)) => (head, part, rest.get(part.len()..).unwrap_or_default()),
        None if reverse => (&[], &[], b),
        None => (b, &[], &[]),
    };
    Ok(Value::tuple(vec![value(head), value(middle), value(tail)]))
}

/// `bytes.fromhex`: pairs of digits, with whitespace between the pairs.
pub fn bytes_fromhex(args: &[Value]) -> R<Vec<u8>> {
    let ([source], _) = positional(args, 1, "fromhex")?;
    let held = super::bytearray::bytes_of(source);
    let text = match (source, &held) {
        (_, Some(bytes)) => &**bytes,
        (Value::Str(text), _) if text.is_ascii() => text.as_bytes(),
        (Value::Str(_) | Value::Obj(_) | Value::Instance(_), _) => return unsupported("bytes.fromhex() of this"),
        _ => {
            let given = source.type_name();
            return Err(Interp::type_error(format!("fromhex() argument must be str or bytes-like, not {given}")));
        }
    };
    let digit = |place: usize, byte: u8| {
        char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok()).ok_or_else(|| {
            let message = format!("non-hexadecimal number found in fromhex() arg at position {place}");
            Interp::exc(ExcKind::ValueError, message)
        })
    };
    let mut digits = text.iter().copied().enumerate();
    let mut out = Vec::with_capacity(text.len() >> 1);
    while let Some((place, high)) = digits.next() {
        if bytes_space(high) {
            continue;
        }
        let high = digit(place, high)?;
        let Some((place, low)) = digits.next() else {
            let message = "fromhex() arg must contain an even number of hexadecimal digits";
            return Err(Interp::exc(ExcKind::ValueError, message));
        };
        out.push((high << 4) | digit(place, low)?);
    }
    Ok(out)
}

fn bytes_search(b: &[u8], name: &str, args: &[Value]) -> R<Value> {
    let ([p], bounds) = positional(args, 3, name)?;
    let range = search_range(bounds, || b.len())?;
    let start = range.map_or(0, |(start, _)| start);
    let hay = range.and_then(|(start, end)| b.get(start..end.min(b.len())));
    if matches!(name, "startswith" | "endswith") {
        let candidates = match p {
            Value::Bytes(_) => std::slice::from_ref(p),
            Value::Tuple(items) => &items.iter().map(super::bytearray::frozen).collect::<Vec<_>>(),
            _ => {
                return Err(Interp::type_error(format!(
                    "{name} first arg must be bytes or a tuple of bytes, not {}",
                    p.type_name()
                )));
            }
        };
        for item in candidates {
            let item = bytes_arg(item)?;
            if hay.is_some_and(|hay| if name == "startswith" { hay.starts_with(item) } else { hay.ends_with(item) }) {
                return Ok(Value::Bool(true));
            }
        }
        return Ok(Value::Bool(false));
    }
    let byte;
    let p = match p {
        Value::Bytes(p) => &**p,
        Value::Int(_) | Value::Bool(_) => {
            byte = u8::try_from(super::interp::as_int(p))
                .map_err(|_| Interp::exc(ExcKind::ValueError, "byte must be in range(0, 256)"))?;
            std::slice::from_ref(&byte)
        }
        Value::BigInt(_) | Value::Instance(_) => return unsupported(format!("bytes.{name} argument")),
        other => {
            return Err(Interp::type_error(format!(
                "argument should be integer or bytes-like object, not '{}'",
                other.type_name()
            )));
        }
    };
    if name == "count" {
        return index_value(hay.map_or(0, |hay| count_bytes(hay, p)));
    }
    match hay.and_then(|hay| find_bytes(hay, p, name.starts_with('r'))) {
        Some(pos) => index_value(start.saturating_add(pos)),
        None if name.ends_with("index") => Err(Interp::exc(ExcKind::ValueError, "subsection not found")),
        None => Ok(Value::Int(-1)),
    }
}

fn bytes_segment(b: &[u8], name: &str, args: &[Value]) -> R<Value> {
    let (sep, replacement) = if name == "replace" {
        let ([sep, replacement], _) = positional(args, 2, name)?;
        (bytes_arg(sep)?, Some(bytes_arg(replacement)?))
    } else {
        let sep = args.first().ok_or_else(|| Ex::Unsupported("missing bytes separator".into()))?;
        (bytes_arg(sep)?, None)
    };
    let Some(replacement) = replacement else {
        if sep.is_empty() {
            return Err(Interp::exc(ExcKind::ValueError, "empty separator"));
        }
        if let &[byte] = sep {
            return Ok(Value::list(b.split(|&c| c == byte).map(|part| Value::Bytes(Shared::from(part))).collect()));
        }
        return Ok(Value::list(byte_segments(b, sep).map(|part| Value::Bytes(Shared::from(part))).collect()));
    };
    if sep.is_empty() {
        return unsupported("bytes.replace with empty pattern");
    }
    if let (&[old_b], &[new_b]) = (sep, replacement) {
        return Ok(Value::Bytes(Shared::from(replace_one_byte(b, old_b, new_b, usize::MAX))));
    }
    if let &[byte] = sep {
        let mut out = Vec::with_capacity(b.len());
        let mut start = 0usize;
        for end in memchr::memchr_iter(byte, b) {
            if let Some(part) = b.get(start..end) {
                out.extend_from_slice(part);
                out.extend_from_slice(replacement);
            }
            start = end.saturating_add(1);
        }
        if let Some(tail) = b.get(start..) {
            out.extend_from_slice(tail);
        }
        return Ok(Value::Bytes(Shared::from(out)));
    }
    let mut parts = byte_segments(b, sep);
    let mut out = Vec::with_capacity(b.len());
    out.extend_from_slice(parts.next().unwrap_or_default());
    for part in parts {
        out.extend_from_slice(replacement);
        out.extend_from_slice(part);
    }
    Ok(Value::Bytes(Shared::from(out)))
}

fn byte_segments<'a>(b: &'a [u8], sep: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
    let mut start = 0usize;
    memmem::find_iter(b, sep).chain(std::iter::once(b.len())).filter_map(move |end| {
        let part = b.get(start..end);
        start = end.saturating_add(sep.len());
        part
    })
}

pub fn bytes_method(interp: &mut Interp, b: &Shared<u8>, name: &str, args: &[Value], kw: Kw) -> R<Value> {
    let copied: Vec<_>;
    let args = if name != "decode" && args.iter().any(|arg| super::bytearray::of(arg).is_some()) {
        copied = args.iter().map(super::bytearray::frozen).collect();
        &copied
    } else {
        args
    };
    match name {
        "decode" => {
            let (encoding, errors) = encoding_args(args, kw, name)?;
            super::builtins::decode_bytes(b, encoding, errors, name)
        }
        "hex" => {
            no_kw(&kw, name)?;
            if !args.is_empty() {
                return unsupported("bytes.hex separator");
            }
            Ok(Value::string(encode_hex(b, false)))
        }
        "startswith" | "endswith" | "count" | "find" | "rfind" | "index" | "rindex" => {
            no_kw(&kw, name)?;
            bytes_search(b, name, args)
        }
        "replace" => bytes_segment(b, name, args),
        "split" if matches!(args, [separator] if !matches!(separator, Value::None)) && kw.is_empty() => {
            bytes_segment(b, name, args)
        }
        "split" if matches!(args, [] | [Value::None]) && kw.is_empty() => {
            let words = b.split(|&c| bytes_space(c)).filter(|word| !word.is_empty());
            Ok(Value::list(words.map(|word| Value::Bytes(Shared::from(word))).collect()))
        }
        "partition" | "rpartition" | "removeprefix" | "removesuffix" => {
            no_kw(&kw, name)?;
            let ([part], _) = positional(args, 1, name)?;
            bytes_parts(b, name, bytes_arg(part)?)
        }
        "isdigit" | "isalpha" | "isalnum" | "isspace" if args.is_empty() && kw.is_empty() => {
            let test: fn(u8) -> bool = match name {
                "isdigit" => |c| c.is_ascii_digit(),
                "isalpha" => |c| c.is_ascii_alphabetic(),
                "isalnum" => |c| c.is_ascii_alphanumeric(),
                _ => bytes_space,
            };
            Ok(Value::Bool(!b.is_empty() && b.iter().all(|&c| test(c))))
        }
        "strip" | "lstrip" | "rstrip" => {
            no_kw(&kw, name)?;
            let set = match args {
                [] | [Value::None] => None,
                [set] => Some(bytes_arg(set)?),
                _ => return unsupported("bytes.strip arguments"),
            };
            let ws = |c| set.map_or_else(|| bytes_space(c), |set| set.contains(&c));
            let mut bytes: &[u8] = b;
            if name != "rstrip" {
                let start = bytes.iter().position(|&c| !ws(c)).unwrap_or(bytes.len());
                bytes = bytes.get(start..).unwrap_or_default();
            }
            if name != "lstrip" {
                let end = bytes.iter().rposition(|&c| !ws(c)).map_or(0, |i| i.saturating_add(1));
                bytes = bytes.get(..end).unwrap_or_default();
            }
            Ok(Value::Bytes(Shared::from(bytes)))
        }
        "splitlines" if args.is_empty() && kw.is_empty() => bytes_splitlines(b),
        "join" => {
            let ([arg], _) = positional(args, 1, name)?;
            let mut out = Vec::new();
            for (i, item) in iterable_of(interp, arg, "can only join an iterable")?.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b);
                }
                let Some(item) = super::bytearray::bytes_of(item) else {
                    return Err(Interp::type_error(format!(
                        "sequence item {i}: expected a bytes-like object, {} found",
                        item.type_name()
                    )));
                };
                out.extend_from_slice(&item);
            }
            Ok(Value::Bytes(Shared::from(out)))
        }
        "lower" | "upper" => {
            arity(args, 0, 0, name)?;
            let bytes = if name == "lower" { b.to_ascii_lowercase() } else { b.to_ascii_uppercase() };
            Ok(Value::Bytes(Shared::from(bytes)))
        }
        _ => no_method(interp, &Value::Bytes(b.clone()), name),
    }
}

// ------------------------------------------------------------------ shlex

/// `shlex.quote`: unchanged when every character is safe, else single-quoted.
fn shlex_quote(text: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "%+,-./:=@_".contains(c);
    if text.is_empty() {
        return "''".into();
    }
    if text.chars().all(safe) {
        return text.into();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// `shlex.split` in POSIX mode with whitespace splitting: `shlex.shlex.read_token` without the
/// states those settings make unreachable.
fn shlex_split(text: &str, comments: bool) -> R<Vec<String>> {
    #[derive(Clone, Copy)]
    enum State {
        Space,
        Word,
        Quote(char),
        /// After a backslash, in a word (`None`) or in double quotes.
        Escape(Option<char>),
    }
    let whitespace = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    let mut chars = text.chars();
    let mut tokens = Vec::new();
    loop {
        let (mut token, mut quoted, mut state) = (String::new(), false, State::Space);
        loop {
            let next = chars.next();
            match (state, next) {
                (State::Space | State::Word, None) => break,
                (State::Space, Some(c)) if whitespace(c) => {}
                (State::Word, Some(c)) if whitespace(c) => break,
                (State::Space | State::Word, Some('#')) if comments => {
                    chars.by_ref().find(|&c| c == '\n');
                    if matches!(state, State::Word) {
                        break;
                    }
                }
                (State::Space | State::Word, Some('\\')) => state = State::Escape(None),
                (State::Space | State::Word, Some(q @ ('\'' | '"'))) => state = State::Quote(q),
                (State::Space | State::Word, Some(c)) => {
                    token.push(c);
                    state = State::Word;
                }
                (State::Quote(_), None) => return Err(Interp::exc(ExcKind::ValueError, "No closing quotation")),
                (State::Quote(q), Some(c)) if c == q => {
                    quoted = true;
                    state = State::Word;
                }
                (State::Quote('"'), Some('\\')) => {
                    quoted = true;
                    state = State::Escape(Some('"'));
                }
                (State::Quote(_), Some(c)) => {
                    quoted = true;
                    token.push(c);
                }
                (State::Escape(_), None) => return Err(Interp::exc(ExcKind::ValueError, "No escaped character")),
                (State::Escape(within), Some(c)) => {
                    // Inside quotes, only the quote and the backslash can be escaped.
                    if within.is_some_and(|q| c != q && c != '\\') {
                        token.push('\\');
                    }
                    token.push(c);
                    state = within.map_or(State::Word, State::Quote);
                }
            }
        }
        if token.is_empty() && !quoted {
            return Ok(tokens);
        }
        tokens.push(token);
    }
}

pub fn shlex_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "quote" => {
            no_kw(&kw, name)?;
            let [value] = args.as_slice() else { return unsupported("shlex.quote arguments") };
            match value {
                _ if !value.truthy() => Ok(Value::str("''")),
                Value::Str(text) => Ok(Value::string(shlex_quote(text))),
                // The message differs between CPython versions.
                other => Err(Interp::exc_inexact(
                    ExcKind::TypeError,
                    format!("expected string object, got '{}'", other.type_name()),
                )),
            }
        }
        "join" => {
            no_kw(&kw, name)?;
            let [items] = args.as_slice() else { return unsupported("shlex.join arguments") };
            let mut parts = Vec::new();
            for item in interp.collect_values(items)? {
                parts.push(match &item {
                    _ if !item.truthy() => "''".to_owned(),
                    Value::Str(text) => shlex_quote(text),
                    _ => return unsupported("shlex.join of a non-str"),
                });
            }
            Ok(Value::string(parts.join(" ")))
        }
        "split" => {
            let mut args = args.into_iter();
            let text = args.next().or_else(|| take_kw(&mut kw, "s"));
            let comments = args.next().or_else(|| take_kw(&mut kw, "comments")).is_some_and(|v| v.truthy());
            let posix = args.next().or_else(|| take_kw(&mut kw, "posix")).is_none_or(|v| v.truthy());
            no_kw(&kw, name)?;
            match text {
                Some(Value::Str(text)) if posix && args.next().is_none() => {
                    Ok(Value::list(shlex_split(&text, comments)?.into_iter().map(Value::string).collect()))
                }
                Some(Value::None) => Err(Interp::exc(ExcKind::ValueError, "s argument must not be None")),
                _ => unsupported("shlex.split arguments"),
            }
        }
        _ => unsupported(format!("shlex.{name}")),
    }
}
