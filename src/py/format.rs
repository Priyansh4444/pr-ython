//! The format-spec mini-language and printf-style `%` formatting.

use super::builtins::{ascii_of, byte_offset, char_len};
use super::interp::{Ex, Interp, R, as_float, as_int, unsupported};
use super::value::{ExcKind, Value, float_repr};
use std::cmp::Ordering;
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
        Value::Float(f) => format_float(*f, &s),
        _ => unsupported(format!("format spec for {}", value.type_name())),
    }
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
        _ if s.sign == ' ' => "Space not allowed in string format specifier",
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

/// Correctly rounded fixed-point text with `precision` digits after the point.
pub fn fixed(x: f64, precision: usize) -> String {
    fixed_exact(x, precision).unwrap_or_else(|| format!("{x:.precision$}"))
}

/// Exact fixed-point rendering for finite values below 2^63 with at most 17 decimals. The double
/// is `m * 2^e`, so `x * 10^precision` is the exact rational `m * 10^precision / 2^-e`, which fits
/// in 128 bits. Ties round to even, as `format!` does.
fn fixed_exact(x: f64, precision: usize) -> Option<String> {
    const MANTISSA_BITS: u32 = 52;
    if !x.is_finite() || precision > 17 {
        return None;
    }
    let bits = x.to_bits();
    let biased = u32::try_from((bits >> MANTISSA_BITS) & 0x7ff).ok()?;
    let fraction = bits & ((1_u64 << MANTISSA_BITS) - 1);
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074_i32)
    } else {
        (fraction | (1_u64 << MANTISSA_BITS), i32::try_from(biased).ok()?.checked_sub(1075)?)
    };
    let scale = 10_u128.checked_pow(u32::try_from(precision).ok()?)?;
    let scaled = u128::from(mantissa).checked_mul(scale)?;
    let quotient = if exponent >= 0 {
        // Below 2^63: a 53-bit mantissa shifted at most 10 places.
        if exponent > 10 {
            return None;
        }
        scaled.checked_shl(exponent.unsigned_abs())?
    } else {
        let shift = exponent.unsigned_abs();
        // `scaled` is below 2^110, so past that shift it is under half a unit and rounds to 0.
        if shift > 110 {
            0
        } else {
            let quotient = scaled.checked_shr(shift)?;
            let remainder = scaled.checked_rem(1_u128.checked_shl(shift)?)?;
            let half = 1_u128.checked_shl(shift.checked_sub(1)?)?;
            if remainder > half || (remainder == half && quotient & 1 == 1) {
                quotient.checked_add(1)?
            } else {
                quotient
            }
        }
    };
    let mut buffer = itoa::Buffer::new();
    let digits = buffer.format(quotient);
    let mut out = String::with_capacity(digits.len().max(precision.saturating_add(1)).saturating_add(2));
    if x.is_sign_negative() {
        out.push('-');
    }
    if precision == 0 {
        out.push_str(digits);
        return Some(out);
    }
    // At least one digit before the point, then exactly `precision` after it.
    out.extend(std::iter::repeat_n('0', precision.saturating_add(1).saturating_sub(digits.len())));
    out.push_str(digits);
    out.insert(out.len().checked_sub(precision)?, '.');
    Some(out)
}

fn float_scientific(x: f64, precision: usize, s: &Spec, upper: bool) -> R<String> {
    let general = !matches!(s.ty, Some('e' | 'E'));
    let repr_like = s.ty.is_none();
    let digits = if general { precision.saturating_sub(1) } else { precision };
    let rendered = format!("{x:.digits$e}");
    let (mantissa, exponent) = rendered
        .split_once('e')
        .and_then(|(m, e)| e.parse::<i32>().ok().map(|e| (m, e)))
        .ok_or_else(|| Ex::Unsupported("invalid float exponent".into()))?;
    let limit = if repr_like { digits } else { precision.max(1) };
    let zero = x.partial_cmp(&0.0) == Some(Ordering::Equal);
    let scientific = !general || (!zero && (exponent < -4 || usize::try_from(exponent).is_ok_and(|e| e >= limit)));
    if scientific {
        let marker = if upper { 'E' } else { 'e' };
        let mantissa = if general && !s.alt { trim_fraction(mantissa) } else { mantissa };
        let point = if s.alt && !mantissa.contains('.') { "." } else { "" };
        return Ok(format!("{mantissa}{point}{marker}{exponent:+03}"));
    }
    let shift = usize::try_from(exponent.unsigned_abs()).unwrap_or_default();
    let decimals = if exponent < 0 { digits.saturating_add(shift) } else { digits.saturating_sub(shift) };
    let mut body = fixed(x, decimals);
    if !s.alt {
        body.truncate(trim_fraction(&body).len());
    } else if !body.contains('.') {
        // The alternate form always keeps the decimal point, as `'%#.1g' % 2.5` gives `2.`.
        body.push('.');
    }
    if repr_like && !body.contains('.') {
        body.push_str(".0");
    }
    Ok(body)
}

fn trim_fraction(body: &str) -> &str {
    if body.contains('.') { body.trim_end_matches('0').trim_end_matches('.') } else { body }
}

fn float_body(x: f64, s: &Spec) -> R<String> {
    let upper = matches!(s.ty, Some('E'..='G'));
    let percent = s.ty == Some('%');
    let precision = s.precision.unwrap_or(6);
    let mut body = if x.is_finite() {
        match s.ty {
            Some('f' | 'F' | '%') => {
                let mut body = fixed(if percent { x * 100.0 } else { x }, precision);
                if s.alt && !body.contains('.') {
                    body.push('.');
                }
                body
            }
            Some('e' | 'E' | 'g' | 'G' | 'n') => return float_scientific(x, precision, s, upper),
            None if s.precision.is_some() => return float_scientific(x, precision, s, upper),
            None => {
                let mut out = String::new();
                float_repr(x, &mut out);
                out
            }
            Some(t) => return Err(format_code(t, "float")),
        }
    } else {
        if let Some(code) = s.ty.filter(|code| !"eEfFgGn%".contains(*code)) {
            return Err(format_code(code, "float"));
        }
        String::from(match (x.is_nan(), upper) {
            (true, true) => "NAN",
            (true, false) => "nan",
            (false, true) => "INF",
            (false, false) => "inf",
        })
    };
    if percent {
        body.push('%');
    }
    Ok(body)
}

fn format_float(x: f64, s: &Spec) -> R<String> {
    let mut body = float_body(x.abs(), s)?;
    if let Some(sep) = s.grouping {
        if s.zero {
            return unsupported("zero padding with grouping");
        }
        let split = body.find(|c: char| !c.is_ascii_digit()).unwrap_or(body.len());
        if let Some((digits, rest)) = body.split_at_checked(split) {
            body = format!("{}{rest}", group(digits, sep, 3));
        }
    }
    pad(&body, sign_text(x.is_sign_negative() && !x.is_nan(), s.sign), s, s.number_align())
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
        Value::Float(f) if f.abs() < 9.2e18 => (fixed(f.abs().trunc(), 0), *f <= -1.0),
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
        out.push_str(&percent_value(interp, arg, &spec, ty)?);
    }
    if !mapping && items.len() > 0 {
        let counts = format!("required {}, got {all}", all.saturating_sub(items.len()));
        return Err(Interp::type_error(format!("not all arguments converted during string formatting ({counts})")));
    }
    out.push_str(rest);
    Ok(out)
}
