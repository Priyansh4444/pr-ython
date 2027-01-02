//! The format-spec mini-language and printf-style `%` formatting.

use super::builtins::{ascii_of, byte_offset, char_len};
use super::interp::{Ex, Interp, R, as_float, as_int, unsupported};
use super::value::{ExcKind, Value};
use std::iter::repeat_n;

struct Spec {
    fill: char,
    align: Option<char>,
    sign: char,
    alt: bool,
    zero: bool,
    width: usize,
    grouping: Option<char>,
    precision: Option<usize>,
    ty: Option<char>,
    argument: Argument,
}

impl Spec {
    /// Where a number goes if the specifier does not say it.
    const fn number_align(&self) -> char {
        if self.zero { '=' } else { '>' }
    }
}

/// Where a value that `%` formats comes from, as error messages put it.
#[derive(Clone, Copy)]
enum Argument {
    Only,
    /// Its position in a tuple, from one.
    Number(usize),
    Key,
}

fn take_char(text: &mut &str, choices: &[char]) -> Option<char> {
    // Every caller's choices are ASCII, so an ASCII first byte settles it without decoding.
    if let Some((&byte, rest)) = text.as_bytes().split_first()
        && byte.is_ascii()
    {
        let first = char::from(byte);
        if !choices.contains(&first) {
            return None;
        }
        // Splitting after an ASCII byte keeps `rest` on a character boundary.
        *text = text.get(1..).filter(|tail| tail.len() == rest.len())?;
        return Some(first);
    }
    let mut chars = text.chars();
    let first = chars.next()?;
    choices.contains(&first).then(|| {
        *text = chars.as_str();
        first
    })
}

fn take_digits(text: &mut &str) -> R<Option<usize>> {
    let count = text.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, rest) = text.split_at_checked(count).unwrap_or((text, ""));
    *text = rest;
    if digits.is_empty() {
        return Ok(None);
    }
    let mut value = 0_usize;
    for digit in digits.bytes() {
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(usize::from(digit.wrapping_sub(b'0'))))
            .ok_or_else(|| Ex::Unsupported("format size exceeds native limits".into()))?;
    }
    Ok(Some(value))
}

// The opener has already been consumed. Borrow both the contents and the remainder.
pub(super) fn take_balanced(text: &str, open: char, close: char) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (index, ch) in text.match_indices([open, close]) {
        if ch.starts_with(open) {
            depth = depth.saturating_add(1);
        } else if depth == 0 {
            let (field, rest) = text.split_at_checked(index)?;
            return Some((field, rest.strip_prefix(close)?));
        } else {
            depth = depth.saturating_sub(1);
        }
    }
    None
}

fn parse_spec(mut text: &str, value: &Value) -> R<Spec> {
    const ALIGN: &[char] = &['<', '>', '=', '^'];
    let spec = text;
    let mut chars = text.chars();
    let first = chars.next().unwrap_or(' ');
    let mut tail = chars.as_str();
    let (fill, align) = if let Some(align) = take_char(&mut tail, ALIGN) {
        text = tail;
        (Some(first), Some(align))
    } else {
        (None, take_char(&mut text, ALIGN))
    };
    let sign = take_char(&mut text, &['+', '-', ' ']).unwrap_or_default();
    if text.starts_with('z') {
        return unsupported("z format option");
    }
    let alt = take_char(&mut text, &['#']).is_some();
    let zero = take_char(&mut text, &['0']).is_some();
    let width = take_digits(&mut text)?.unwrap_or(0);
    let grouping = take_char(&mut text, &[',', '_']);
    let precision = if take_char(&mut text, &['.']).is_some() {
        Some(
            take_digits(&mut text)?
                .ok_or_else(|| Interp::exc(ExcKind::ValueError, "Format specifier missing precision"))?,
        )
    } else {
        None
    };
    let mut chars = text.chars();
    let ty = chars.next();
    if !chars.as_str().is_empty() {
        let message = format!("Invalid format specifier '{spec}' for object of type '{}'", value.type_name());
        return Err(Interp::exc(ExcKind::ValueError, message));
    }
    if let (Some(separator), Some(ty)) = (grouping, ty) {
        ungrouped(separator, ty)?;
    }
    let fill = fill.unwrap_or(if zero { '0' } else { ' ' });
    Ok(Spec { fill, align, sign, alt, zero, width, grouping, precision, ty, argument: Argument::Only })
}

/// Fails if digits of this type are not grouped with this separator.
fn ungrouped(separator: char, ty: char) -> R<()> {
    match ty {
        'd' | 'e' | 'f' | 'g' | 'E' | 'F' | 'G' | '%' => Ok(()),
        'b' | 'o' | 'x' | 'X' if separator == '_' => Ok(()),
        ',' | '_' => unsupported("two kinds of grouping"),
        ty if !ty.is_ascii() => unsupported("a format type outside ASCII"),
        _ => Err(Interp::exc(ExcKind::ValueError, format!("Cannot specify '{separator}' with '{ty}'."))),
    }
}

pub fn format_value(interp: &mut Interp, value: &Value, spec: &str) -> R<String> {
    if let Value::Instance(_) = value
        && let Some(text) = super::classes::call_special(interp, value, "__format__", [Value::str(spec)])?
    {
        let Value::Str(text) = &text else {
            let message = format!("__format__ must return a str, not {}", text.type_name());
            return Err(Interp::type_error(message));
        };
        return Ok(text.to_string());
    }
    if spec.is_empty() {
        // A number of a class of its own shows as one of Python's.
        let plain = if let Value::Obj(object) = value { object.plain() } else { None };
        return interp.str_value(plain.as_ref().unwrap_or(value));
    }
    if let Some(plain) = super::enums::formatted(interp, value)? {
        return format_value(interp, &plain, spec);
    }
    if let Some(time) = super::datetime::of(value) {
        return super::datetime::strftime(time, spec);
    }
    if !matches!(value, Value::Str(_) | Value::Int(_) | Value::Bool(_) | Value::BigInt(_) | Value::Float(_)) {
        return match value {
            Value::Instance(_) | Value::Class(_) | Value::Exc(_) | Value::Builtin(_) | Value::Type(_) => {
                unsupported(format!("format spec for {}", value.type_name()))
            }
            _ => {
                let name = value.type_name();
                Err(Interp::type_error(format!("unsupported format string passed to {name}.__format__")))
            }
        };
    }
    if let Value::Float(x) = value {
        let mut out = String::new();
        float_text_into(&mut out, *x, spec)?;
        return Ok(out);
    }
    let s = parse_spec(spec, value)?;
    match value {
        Value::Str(text) => format_str(text, &s),
        Value::Int(_) | Value::Bool(_) | Value::BigInt(_) => match s.ty {
            Some('e' | 'E' | 'f' | 'F' | 'g' | 'G' | '%') => format_float(as_float(value)?, &s),
            Some(code) if !matches!(code, 'b' | 'c' | 'd' | 'n' | 'o' | 'x' | 'X') => {
                Err(format_code(code, value.type_name()))
            }
            _ => format_int(value, &s),
        },
        _ => unsupported(format!("format spec for {}", value.type_name())),
    }
}

/// Appends `format(value, spec)` to `out`: a float straight into its buffer.
pub(super) fn format_value_into(interp: &mut Interp, out: &mut impl TextSink, value: &Value, spec: &str) -> R<()> {
    if let Value::Float(x) = value
        && !spec.is_empty()
    {
        return float_text_into(out, *x, spec);
    }
    out.push_str(&format_value(interp, value, spec)?);
    Ok(())
}

fn format_code(ty: char, name: &str) -> Ex {
    if !ty.is_ascii() {
        // It can be a digit, as of a width.
        return Ex::Unsupported("a format type outside ASCII".into());
    }
    Interp::exc(ExcKind::ValueError, format!("Unknown format code '{ty}' for object of type '{name}'"))
}

fn pad(body: &str, sign: &str, s: &Spec, default_align: char) -> R<String> {
    let total = if s.width == 0 { 0 } else { s.width.saturating_sub(char_len(body).saturating_add(sign.len())) };
    if total == 0 {
        let mut out = String::with_capacity(sign.len().saturating_add(body.len()));
        out.push_str(sign);
        out.push_str(body);
        return Ok(out);
    }
    let padding = match s.align.unwrap_or(default_align) {
        '<' => [0, 0, total],
        '>' => [total, 0, 0],
        '^' => {
            let half = total.wrapping_div(2);
            [half, 0, total.saturating_sub(half)]
        }
        _ => [0, total, 0],
    };
    pad_sections(body, sign, s.fill, padding)
}

pub(super) fn pad_sections(body: &str, prefix: &str, fill: char, [left, middle, right]: [usize; 3]) -> R<String> {
    let mut out = String::new();
    let total = left.saturating_add(middle).saturating_add(right);
    let size = total.saturating_mul(fill.len_utf8()).saturating_add(prefix.len()).saturating_add(body.len());
    out.try_reserve_exact(size).map_err(|_| Ex::Unsupported("width exceeds native allocation limits".into()))?;
    push_fill(&mut out, fill, left);
    out.push_str(prefix);
    push_fill(&mut out, fill, middle);
    out.push_str(body);
    push_fill(&mut out, fill, right);
    Ok(out)
}

/// Appends `count` copies of `fill`, an ASCII fill a block at a time.
fn push_fill(out: &mut String, fill: char, count: usize) {
    const BLOCK: usize = 32;
    const SPACES: &str = "                                ";
    const ZEROS: &str = "00000000000000000000000000000000";
    let block = match fill {
        ' ' => SPACES,
        '0' => ZEROS,
        _ => {
            out.extend(repeat_n(fill, count));
            return;
        }
    };
    let mut left = count;
    while left > 0 {
        let take = left.min(BLOCK);
        out.push_str(block.get(..take).unwrap_or_default());
        left = left.saturating_sub(take);
    }
}

fn truncate(body: &str, precision: Option<usize>) -> &str {
    precision.and_then(|p| body.get(..byte_offset(body, p))).unwrap_or(body)
}

fn format_str(text: &str, s: &Spec) -> R<String> {
    let error = match s.ty {
        Some(t) if t != 's' => return Err(format_code(t, "str")),
        _ if s.sign != '\0' => "Sign not allowed in string format specifier",
        _ if s.alt => "Alternate form (#) not allowed in string format specifier",
        _ if s.align == Some('=') => "'=' alignment not allowed in string format specifier",
        _ if s.grouping == Some('_') => "Cannot specify '_' with 's'.",
        _ if s.grouping.is_some() => "Cannot specify ',' with 's'.",
        _ => return pad(truncate(text, s.precision), "", s, '<'),
    };
    Err(Interp::exc(ExcKind::ValueError, error))
}

fn group(digits: &str, sep: char, every: usize) -> String {
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && digits.len().saturating_sub(i).is_multiple_of(every) {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

const fn sign_text(negative: bool, sign: char) -> &'static str {
    match (negative, sign) {
        (true, _) => "-",
        (false, '+') => "+",
        (false, ' ') => " ",
        _ => "",
    }
}

/// The digits of an integer without its sign, and whether that is a minus.
fn integer_digits<'a>(value: &Value, ty: char, buffer: &'a mut itoa::Buffer) -> (std::borrow::Cow<'a, str>, bool) {
    if let Value::BigInt(n) = value {
        let radix = match ty {
            'b' => 2,
            'o' => 8,
            'x' | 'X' => 16,
            _ => 10,
        };
        let digits = n.magnitude().to_str_radix(radix);
        let digits = if ty == 'X' { digits.to_ascii_uppercase() } else { digits };
        return (digits.into(), n.sign() == num_bigint::Sign::Minus);
    }
    let signed = as_int(value);
    let n = signed.unsigned_abs();
    let digits = match ty {
        'b' => format!("{n:b}").into(),
        'o' => format!("{n:o}").into(),
        'x' => format!("{n:x}").into(),
        'X' => format!("{n:X}").into(),
        _ => std::borrow::Cow::Borrowed(buffer.format(n)),
    };
    (digits, signed < 0)
}

fn pad_int(digits: &str, negative: bool, prefix: &str, s: &Spec) -> R<String> {
    let sign = sign_text(negative, s.sign);
    if s.alt && !prefix.is_empty() {
        pad(digits, &format!("{sign}{prefix}"), s, s.number_align())
    } else {
        pad(digits, sign, s, s.number_align())
    }
}

fn format_char(n: i64, s: &Spec) -> R<String> {
    let ch = u32::try_from(n)
        .ok()
        .and_then(char::from_u32)
        .ok_or_else(|| Interp::exc_inexact(ExcKind::OverflowError, "%c arg not in range(0x110000)"))?;
    pad(ch.encode_utf8(&mut [0; 4]), "", s, s.number_align())
}

fn format_int(value: &Value, s: &Spec) -> R<String> {
    if s.precision.is_some() {
        return Err(Interp::exc(ExcKind::ValueError, "Precision not allowed in integer format specifier"));
    }
    if s.grouping.is_some() && s.zero {
        return unsupported("zero padding with grouping");
    }
    let ty = match s.ty {
        None => 'd',
        Some(t @ ('d' | 'n' | 'b' | 'o' | 'x' | 'X')) => t,
        Some('c') if matches!(value, Value::BigInt(_)) => {
            return Err(Interp::exc_inexact(ExcKind::OverflowError, "Python int too large to convert to C long"));
        }
        Some('c') => return format_char(as_int(value), s),
        Some(t) => return Err(format_code(t, "int")),
    };
    let mut buffer = itoa::Buffer::new();
    let (mut digits, negative) = integer_digits(value, ty, &mut buffer);
    let prefix = match ty {
        'b' => "0b",
        'o' => "0o",
        'x' => "0x",
        'X' => "0X",
        _ => "",
    };
    if let Some(sep) = s.grouping {
        let every = match (sep, ty) {
            (_, 'd') => 3,
            ('_', _) => 4,
            _ => return unsupported("grouping of these digits"),
        };
        digits = group(&digits, sep, every).into();
    }
    pad_int(&digits, negative, prefix, s)
}

// Float formatting is written in Blood (`blood/format`); build.rs links it.
unsafe extern "C" {
    fn prython_format_float_text(x: f64, spec: *const u8, spec_len: usize, out: *mut u8, out_len: usize) -> i64;
    #[allow(clippy::too_many_arguments)]
    fn prython_format_float(
        x: f64,
        fill: *const u8,
        fill_len: usize,
        align: u8,
        sign: u8,
        flags: u8,
        width: u64,
        grouping: u8,
        precision: u64,
        ty: u8,
        out: *mut u8,
        out_len: usize,
    ) -> i64;
    fn prython_format_round(x: f64, digits: u64) -> f64;
}

/// A byte buffer that Blood code can write text into directly.
pub(super) trait TextSink {
    fn push_str(&mut self, text: &str);
    /// Makes room for at least `additional` more bytes, or fails.
    fn try_reserve_bytes(&mut self, additional: usize) -> bool;
    /// The unused capacity, as a pointer and a length.
    fn spare(&mut self) -> (*mut u8, usize);
    /// Marks `written` more bytes as part of the text.
    ///
    /// # Safety
    /// The first `written` bytes of `spare()` hold valid UTF-8.
    unsafe fn commit(&mut self, written: usize);
}

impl TextSink for String {
    fn push_str(&mut self, text: &str) {
        Self::push_str(self, text);
    }
    fn try_reserve_bytes(&mut self, additional: usize) -> bool {
        self.try_reserve(additional).is_ok()
    }
    fn spare(&mut self) -> (*mut u8, usize) {
        // SAFETY: only the spare capacity is exposed, never the text itself.
        let bytes = unsafe { self.as_mut_vec() };
        let spare = bytes.spare_capacity_mut();
        (spare.as_mut_ptr().cast(), spare.len())
    }
    unsafe fn commit(&mut self, written: usize) {
        // SAFETY: the caller promises the new bytes are initialized UTF-8.
        unsafe {
            let bytes = self.as_mut_vec();
            bytes.set_len(bytes.len().saturating_add(written));
        }
    }
}

/// Text built on the stack while it fits, as one `format()` call's result.
struct ShortText {
    bytes: [std::mem::MaybeUninit<u8>; 64],
    len: usize,
    spill: Option<String>,
}

impl ShortText {
    const fn new() -> Self {
        Self { bytes: [std::mem::MaybeUninit::uninit(); 64], len: 0, spill: None }
    }

    fn spill_with(&mut self, additional: usize) -> Option<&mut String> {
        if self.spill.is_none() {
            let mut text = String::new();
            text.try_reserve(self.len.checked_add(additional)?).ok()?;
            text.push_str(self.as_str());
            self.spill = Some(text);
        }
        self.spill.as_mut()
    }

    fn as_str(&self) -> &str {
        if let Some(text) = &self.spill {
            return text;
        }
        // SAFETY: the first `len` bytes were written, and only whole UTF-8 text is committed.
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(self.bytes.as_ptr().cast(), self.len)) }
    }
}

impl TextSink for ShortText {
    fn push_str(&mut self, text: &str) {
        if let Some(spill) = &mut self.spill {
            spill.push_str(text);
        } else if let Some(end) = self.len.checked_add(text.len())
            && let Some(room) = self.bytes.get_mut(self.len..end)
        {
            for (slot, &byte) in room.iter_mut().zip(text.as_bytes()) {
                slot.write(byte);
            }
            self.len = end;
        } else if let Some(spill) = self.spill_with(text.len()) {
            spill.push_str(text);
        }
    }
    #[inline]
    fn try_reserve_bytes(&mut self, additional: usize) -> bool {
        if let Some(spill) = &mut self.spill {
            return spill.try_reserve(additional).is_ok();
        }
        self.len.checked_add(additional).is_some_and(|end| end <= self.bytes.len())
            || self.spill_with(additional).is_some()
    }
    #[inline]
    fn spare(&mut self) -> (*mut u8, usize) {
        if let Some(spill) = &mut self.spill {
            return TextSink::spare(spill);
        }
        let room = self.bytes.get_mut(self.len..).unwrap_or_default();
        (room.as_mut_ptr().cast(), room.len())
    }
    #[inline]
    unsafe fn commit(&mut self, written: usize) {
        if let Some(spill) = &mut self.spill {
            // SAFETY: passed on from the caller.
            unsafe { TextSink::commit(spill, written) };
        } else {
            self.len = self.len.saturating_add(written);
        }
    }
}

/// `format(x, spec)` as a value, built without a heap buffer when it is short.
pub(super) fn float_value(x: f64, spec: &str) -> R<Value> {
    let mut out = ShortText::new();
    float_text_into(&mut out, x, spec)?;
    Ok(Value::str(out.as_str()))
}

/// How Blood refused a float, as `prython.format.Refusal.code` numbers it.
const NEED_MORE: i64 = -1;
/// Not Blood's: the room a result needs could not be reserved.
const NO_ROOM: i64 = i64::MIN;

fn float_refusal(code: i64, spec: &str, ty: Option<char>, detail: [u8; 2]) -> Ex {
    let message = match code {
        -2 => return format_code(ty.unwrap_or(' '), "float"),
        -3 => "zero padding with grouping",
        -4 => "z format option",
        -5 => "format size exceeds native limits",
        -6 => "two kinds of grouping",
        -7 => "a format type outside ASCII",
        -8 => return Interp::exc(ExcKind::ValueError, "Format specifier missing precision"),
        -9 => {
            let message = format!("Invalid format specifier '{spec}' for object of type 'float'");
            return Interp::exc(ExcKind::ValueError, message);
        }
        -10 => {
            let [separator, ty] = detail.map(char::from);
            return Interp::exc(ExcKind::ValueError, format!("Cannot specify '{separator}' with '{ty}'."));
        }
        _ => "float formatting",
    };
    Ex::Unsupported(message.into())
}

/// Runs one Blood formatting call into `out`'s spare room, once more with the room it asks for.
fn into_sink(out: &mut impl TextSink, call: impl Fn(*mut u8, usize) -> i64) -> Result<(), (i64, [u8; 2])> {
    const FIRST_ROOM: usize = 48;
    if !out.try_reserve_bytes(FIRST_ROOM) {
        return Err((NO_ROOM, [0; 2]));
    }
    for _ in 0..2 {
        let (spare, room) = out.spare();
        // A refusal's detail is read back from here, so start it initialized.
        // SAFETY: `room` is at least FIRST_ROOM bytes.
        unsafe { std::ptr::write_bytes(spare, 0, 8) };
        let written = call(spare, room);
        if let Ok(written) = usize::try_from(written) {
            // SAFETY: Blood wrote `written` bytes of UTF-8, built from ASCII and the
            // specifier's own fill character.
            unsafe { out.commit(written) };
            return Ok(());
        }
        // A refusal leaves its detail (the room needed, or a separator and a type) at the start.
        let mut head = [0_u8; 8];
        // SAFETY: `room` is at least FIRST_ROOM, and Blood wrote these bytes before refusing.
        unsafe { std::ptr::copy_nonoverlapping(spare, head.as_mut_ptr(), head.len()) };
        if written != NEED_MORE {
            let [separator, ty, ..] = head;
            return Err((written, [separator, ty]));
        }
        let needed = usize::try_from(u64::from_le_bytes(head)).unwrap_or(usize::MAX);
        if !out.try_reserve_bytes(needed) {
            return Err((NO_ROOM, [0; 2]));
        }
    }
    Err((NO_ROOM, [0; 2]))
}

/// Appends `format(x, spec)` to `out`, the specifier given as text.
pub(super) fn float_text_into(out: &mut impl TextSink, x: f64, spec: &str) -> R<()> {
    into_sink(out, |buffer, room| {
        // SAFETY: `spec` and the spare room are valid for their lengths and disjoint.
        unsafe { prython_format_float_text(x, spec.as_ptr(), spec.len(), buffer, room) }
    })
    .map_err(|(code, detail)| {
        if code == NO_ROOM {
            return Ex::Unsupported("width exceeds native allocation limits".into());
        }
        float_refusal(code, spec, spec.chars().next_back(), detail)
    })
}

/// `format(x, spec)` for a specifier already parsed, as `%` formatting has it.
fn format_float(x: f64, s: &Spec) -> R<String> {
    let mut out = String::new();
    format_float_into(&mut out, x, s)?;
    Ok(out)
}

/// Appends `format(x, spec)` to `out`, for a specifier already parsed.
fn format_float_into(out: &mut impl TextSink, x: f64, s: &Spec) -> R<()> {
    let mut fill = [0_u8; 4];
    let default_fill = if s.zero { '0' } else { ' ' };
    let fill: &[u8] = if s.fill == default_fill { &[] } else { s.fill.encode_utf8(&mut fill).as_bytes() };
    let ascii = |c: Option<char>| c.and_then(|c| u8::try_from(c).ok()).unwrap_or(0);
    let ty = s.ty.map_or(0, |c| u8::try_from(c).ok().filter(u8::is_ascii).unwrap_or(u8::MAX));
    let flags = u8::from(s.alt) | (u8::from(s.zero) << 1) | (u8::from(s.precision.is_some()) << 2);
    let width = u64::try_from(s.width).unwrap_or(u64::MAX);
    let precision = u64::try_from(s.precision.unwrap_or(0)).unwrap_or(u64::MAX);
    let (align, sign, grouping) = (ascii(s.align), ascii(Some(s.sign)), ascii(s.grouping));
    into_sink(out, |buffer, room| {
        // SAFETY: `fill` and the spare room are valid for their lengths and disjoint.
        unsafe {
            prython_format_float(
                x,
                fill.as_ptr(),
                fill.len(),
                align,
                sign,
                flags,
                width,
                grouping,
                precision,
                ty,
                buffer,
                room,
            )
        }
    })
    .map_err(|(code, detail)| {
        if code == NO_ROOM {
            return Ex::Unsupported("width exceeds native allocation limits".into());
        }
        float_refusal(code, "", s.ty, detail)
    })
}

/// `round(x, digits)` for a finite float: the correctly rounded decimal, read back.
pub fn round_float(x: f64, digits: usize) -> f64 {
    // SAFETY: a plain function of two numbers.
    unsafe { prython_format_round(x, u64::try_from(digits).unwrap_or(u64::MAX)) }
}

fn percent_spec(text: &mut &str, mut next_arg: impl FnMut() -> R<i64>) -> R<Spec> {
    let (mut left, mut zero, mut sign, mut alt) = (false, false, '-', false);
    while let Some(flag) = take_char(text, &['-', '0', '+', ' ', '#']) {
        match flag {
            '-' => left = true,
            '0' => zero = true,
            '+' => sign = '+',
            ' ' if sign != '+' => sign = ' ',
            '#' => alt = true,
            _ => {}
        }
    }
    let mut size = |text: &mut &str| -> R<(usize, bool)> {
        if take_char(text, &['*']).is_some() {
            let size = next_arg()?;
            Ok((usize::try_from(size.unsigned_abs()).unwrap_or(usize::MAX), size < 0))
        } else {
            Ok((take_digits(text)?.unwrap_or(0), false))
        }
    };
    let (width, negative) = size(text)?;
    let left = left || negative;
    let precision = if take_char(text, &['.']).is_some() {
        let (digits, negative) = size(text)?;
        Some(if negative { 0 } else { digits })
    } else {
        None
    };
    let mut chars = text.strip_prefix(['h', 'l', 'L']).unwrap_or(text).chars();
    let ty = chars.next().ok_or_else(|| Interp::exc_inexact(ExcKind::ValueError, "incomplete format"))?;
    *text = chars.as_str();
    let zero = zero && !left && !matches!(ty, 's' | 'r' | 'a' | 'c');
    let align = if left {
        '<'
    } else if zero {
        '='
    } else {
        '>'
    };
    Ok(Spec {
        fill: if zero { '0' } else { ' ' },
        align: Some(align),
        sign,
        alt,
        zero: false,
        width,
        grouping: None,
        precision,
        ty: Some(ty),
        argument: Argument::Only,
    })
}

/// The error for an argument that does not go with a conversion such as `%d`.
fn percent_argument(spec: &Spec, ty: char, wanted: &str, value: &Value) -> Ex {
    let place = match spec.argument {
        Argument::Only => String::new(),
        Argument::Number(number) => format!(" {number}"),
        Argument::Key => return Interp::exc_inexact(ExcKind::TypeError, format!("%{ty} requires {wanted}")),
    };
    match value {
        Value::BigInt(_) | Value::Instance(_) => Ex::Unsupported(format!("%{ty} of {}", value.type_name())),
        _ => Interp::type_error(format!(
            "format argument{place}: %{ty} requires {wanted}, not {}",
            value.full_type_name()
        )),
    }
}

fn percent_decimal(value: &Value, ty: char, spec: &Spec) -> R<String> {
    let (digits, negative) = match value {
        Value::Int(_) | Value::Bool(_) | Value::BigInt(_) => {
            let mut buffer = itoa::Buffer::new();
            let (digits, negative) = integer_digits(value, 'd', &mut buffer);
            (digits.into_owned(), negative)
        }
        Value::Float(f) if f.abs() < 9.2e18 => {
            let whole = num_traits::ToPrimitive::to_u64(&f.abs().trunc()).unwrap_or_default();
            (itoa::Buffer::new().format(whole).to_owned(), *f <= -1.0)
        }
        Value::Float(f) if f.is_finite() => return unsupported("%d of a large float"),
        Value::Float(f) if f.is_nan() => {
            return Err(Interp::exc(ExcKind::ValueError, "cannot convert float NaN to integer"));
        }
        Value::Float(_) => {
            return Err(Interp::exc(ExcKind::OverflowError, "cannot convert float infinity to integer"));
        }
        other => return Err(percent_argument(spec, ty, "a real number", other)),
    };
    let precision = spec.precision.unwrap_or(0);
    let sign = sign_text(negative, spec.sign);
    if precision <= digits.len() {
        return pad(&digits, sign, spec, '>');
    }
    let body = pad(&digits, "", &Spec { width: precision, fill: '0', align: Some('>'), ..*spec }, '>')?;
    pad(&body, sign, spec, '>')
}

fn percent_value(interp: &mut Interp, value: &Value, spec: &Spec, ty: char) -> R<String> {
    if !matches!(ty, 's' | 'r' | 'a')
        && let Some(plain) = super::enums::plain(value)
    {
        return super::enums::unwrapped(percent_value(interp, &plain, spec, ty));
    }
    match ty {
        's' if let Value::Str(text) = value => pad(truncate(text, spec.precision), "", spec, '>'),
        's' | 'r' | 'a' => {
            let text = match ty {
                's' => interp.str_value(value)?,
                'r' => interp.repr(value)?,
                _ => ascii_of(&interp.repr(value)?),
            };
            pad(truncate(&text, spec.precision), "", spec, '>')
        }
        'd' | 'i' | 'u' => percent_decimal(value, ty, spec),
        'x' | 'X' | 'o' => {
            let (Value::Int(_) | Value::Bool(_) | Value::BigInt(_)) = value else {
                return Err(percent_argument(spec, ty, "an integer", value));
            };
            if spec.precision.is_some_and(|digits| digits > 1) {
                return unsupported(format!("precision of %{ty}"));
            }
            format_int(value, &Spec { precision: None, ..*spec })
        }
        'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
            if !matches!(value, Value::Float(_) | Value::Int(_) | Value::Bool(_) | Value::BigInt(_)) {
                return Err(percent_argument(spec, ty, "a real number", value));
            }
            format_float(as_float(value)?, spec)
        }
        'c' => match value {
            Value::Str(s) if char_len(s) == 1 => pad(s, "", spec, '>'),
            Value::Int(_) | Value::Bool(_) => format_char(as_int(value), spec),
            Value::Str(_) => Err(Interp::exc_inexact(ExcKind::TypeError, "%c requires a single character")),
            _ => Err(percent_argument(spec, ty, "an integer or a unicode character", value)),
        },
        _ => Err(Interp::exc_inexact(ExcKind::ValueError, format!("unsupported format %{ty}"))),
    }
}

fn next_percent_arg<'a>(items: &mut std::slice::Iter<'a, Value>, all: usize) -> R<&'a Value> {
    items.next().ok_or_else(|| Interp::type_error(format!("not enough arguments for format string (got {all})")))
}

pub fn percent_format(interp: &mut Interp, fmt: &str, args: &Value) -> R<String> {
    let all = if let Value::Tuple(all) = args { all.len() } else { 1 };
    let mut items = match args {
        Value::Tuple(t) => t.iter(),
        value => std::slice::from_ref(value).iter(),
    };
    // Like CPython, anything subscriptable but a tuple or str counts as a mapping, which
    // turns off the "not all arguments converted" check.
    let mapping = match args {
        Value::Dict(_) | Value::List(_) | Value::Bytes(_) | Value::Range(_) => true,
        Value::Obj(object) => matches!(**object, super::objects::Obj::Match(_) | super::objects::Obj::ByteArray(_)),
        Value::Instance(_) => super::classes::has_special(args, "__getitem__"),
        _ => false,
    };
    let (mut out, mut rest, mut keyed) = (String::with_capacity(fmt.len().saturating_add(16)), fmt, false);
    // `%` is ASCII, so its byte position is a character boundary.
    while let Some(at) = memchr::memchr(b'%', rest.as_bytes()) {
        let (literal, field) =
            (rest.get(..at).unwrap_or_default(), rest.get(at.saturating_add(1)..).unwrap_or_default());
        out.push_str(literal);
        rest = field;
        let key = if let Some(field) = rest.strip_prefix('(') {
            let (key, tail) = take_balanced(field, '(', ')')
                .ok_or_else(|| Interp::exc_inexact(ExcKind::ValueError, "incomplete format"))?;
            rest = tail;
            Some(key)
        } else {
            None
        };
        let mut spec = percent_spec(&mut rest, || match next_percent_arg(&mut items, all)? {
            value @ (Value::Int(_) | Value::Bool(_)) => Ok(as_int(value)),
            Value::BigInt(_) => unsupported("a format width beyond 64 bits"),
            _ => Err(Interp::exc_inexact(ExcKind::TypeError, "* requires int")),
        })?;
        let Some(ty) = spec.ty else {
            return unsupported("missing percent format type");
        };
        if ty == '%' {
            if !field.starts_with('%') {
                return unsupported("a conversion %% with options");
            }
            out.push('%');
            continue;
        }
        let value;
        let arg = if let Some(key) = key {
            if !mapping {
                let name = args.full_type_name();
                return Err(Interp::type_error(format!("format requires a mapping, not {name}")));
            }
            value = interp.get_item(args, &Value::str(key))?;
            spec.argument = Argument::Key;
            keyed = true;
            &value
        } else if keyed {
            return unsupported("% conversions with and without a key");
        } else {
            let value = next_percent_arg(&mut items, all)?;
            if let Value::Tuple(all) = args {
                spec.argument = Argument::Number(all.len().saturating_sub(items.len()));
            }
            value
        };
        if let Value::Float(x) = arg
            && matches!(ty, 'f' | 'F' | 'e' | 'E' | 'g' | 'G')
        {
            // A float goes straight into the result.
            format_float_into(&mut out, *x, &spec)?;
        } else {
            out.push_str(&percent_value(interp, arg, &spec, ty)?);
        }
    }
    if !mapping && items.len() > 0 {
        let counts = format!("required {}, got {all}", all.saturating_sub(items.len()));
        return Err(Interp::type_error(format!("not all arguments converted during string formatting ({counts})")));
    }
    out.push_str(rest);
    Ok(out)
}
