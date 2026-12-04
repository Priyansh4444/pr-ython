//! The format-spec mini-language and printf-style `%` formatting.

use super::builtins::char_len;
use super::interp::{as_float, unsupported, Interp, R};
use super::value::*;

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
}

fn parse_spec(interp: &Interp, spec: &str) -> R<Spec> {
    let chars: Vec<char> = spec.chars().collect();
    let mut i = 0;
    let mut out = Spec {
        fill: ' ',
        align: None,
        sign: '-',
        alt: false,
        zero: false,
        width: 0,
        grouping: None,
        precision: None,
        ty: None,
    };
    let is_align = |c: char| matches!(c, '<' | '>' | '=' | '^');
    if chars.len() >= 2 && is_align(chars[1]) {
        out.fill = chars[0];
        out.align = Some(chars[1]);
        i = 2;
    } else if !chars.is_empty() && is_align(chars[0]) {
        out.align = Some(chars[0]);
        i = 1;
    }
    if let Some(&c) = chars.get(i)
        && matches!(c, '+' | '-' | ' ')
    {
        out.sign = c;
        i += 1;
    }
    if chars.get(i) == Some(&'z') {
        return unsupported("z format option");
    }
    if chars.get(i) == Some(&'#') {
        out.alt = true;
        i += 1;
    }
    if chars.get(i) == Some(&'0') {
        out.zero = true;
        i += 1;
    }
    let start = i;
    while chars.get(i).is_some_and(|c| c.is_ascii_digit()) {
        i += 1;
    }
    if i > start {
        out.width = chars[start..i].iter().collect::<String>().parse().unwrap_or(0);
    }
    if let Some(&c) = chars.get(i)
        && matches!(c, ',' | '_')
    {
        out.grouping = Some(c);
        i += 1;
    }
    if chars.get(i) == Some(&'.') {
        i += 1;
        let start = i;
        while chars.get(i).is_some_and(|c| c.is_ascii_digit()) {
            i += 1;
        }
        if i == start {
            return Err(interp.exc(ExcKind::ValueError, "Format specifier missing precision"));
        }
        out.precision = Some(chars[start..i].iter().collect::<String>().parse().unwrap_or(0));
    }
    if i < chars.len() {
        out.ty = Some(chars[i]);
        i += 1;
    }
    if i != chars.len() {
        return Err(interp.exc(ExcKind::ValueError, "Invalid format specifier"));
    }
    if out.zero && out.align.is_none() {
        out.fill = '0';
        out.align = Some('=');
    }
    Ok(out)
}

pub fn format_value(interp: &mut Interp, value: &Value, spec: &str) -> R<String> {
    if spec.is_empty() {
        return interp.to_str(value);
    }
    let s = parse_spec(interp, spec)?;
    match value {
        Value::Str(text) => format_str(interp, text, &s),
        Value::Int(_) | Value::Bool(_) => {
            let i = super::interp::as_int(value);
            match s.ty {
                Some('e' | 'E' | 'f' | 'F' | 'g' | 'G' | '%') => format_float(interp, as_float(value)?, &s),
                Some('s') => Err(interp.exc(
                    ExcKind::ValueError,
                    format!("Unknown format code 's' for object of type '{}'", value.type_name()),
                )),
                _ => format_int(interp, i, &s),
            }
        }
        Value::Float(f) => format_float(interp, *f, &s),
        Value::None | Value::List(_) | Value::Tuple(_) | Value::Dict(_) | Value::Set(_) => Err(interp.exc(
            ExcKind::TypeError,
            format!("unsupported format string passed to {}.__format__", value.type_name()),
        )),
        Value::Obj(o) if matches!(&**o, super::objects::Obj::Path(_)) => Err(interp.exc(
            ExcKind::TypeError,
            "unsupported format string passed to PosixPath.__format__",
        )),
        _ => unsupported(format!("format spec for {}", value.type_name())),
    }
}

fn pad(body: &str, sign: &str, s: &Spec, default_align: char) -> String {
    let len = char_len(body) + sign.len();
    let align = s.align.unwrap_or(default_align);
    if len >= s.width {
        return format!("{sign}{body}");
    }
    let total = s.width - len;
    let fill = |n: usize| std::iter::repeat_n(s.fill, n).collect::<String>();
    match align {
        '<' => format!("{sign}{body}{}", fill(total)),
        '>' => format!("{}{sign}{body}", fill(total)),
        '^' => format!("{}{sign}{body}{}", fill(total / 2), fill(total - total / 2)),
        _ => format!("{sign}{}{body}", fill(total)),
    }
}

fn format_str(interp: &Interp, text: &str, s: &Spec) -> R<String> {
    if !matches!(s.ty, None | Some('s')) {
        return Err(interp.exc(
            ExcKind::ValueError,
            format!("Unknown format code '{}' for object of type 'str'", s.ty.unwrap()),
        ));
    }
    if s.sign != '-' {
        return Err(interp.exc(ExcKind::ValueError, "Sign not allowed in string format specifier"));
    }
    if s.alt {
        return Err(interp.exc(ExcKind::ValueError, "Alternate form (#) not allowed in string format specifier"));
    }
    if s.align == Some('=') {
        return Err(interp.exc(ExcKind::ValueError, "'=' alignment not allowed in string format specifier"));
    }
    if s.grouping.is_some() {
        return Err(interp.exc(ExcKind::ValueError, "Cannot specify ',' with 's'."));
    }
    let body: String = match s.precision {
        Some(p) => text.chars().take(p).collect(),
        None => text.to_string(),
    };
    Ok(pad(&body, "", s, '<'))
}

fn group(digits: &str, sep: char, every: usize) -> String {
    let mut out = String::new();
    let n = digits.len();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (n - i) % every == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

fn sign_text(negative: bool, sign: char) -> &'static str {
    if negative {
        "-"
    } else {
        match sign {
            '+' => "+",
            ' ' => " ",
            _ => "",
        }
    }
}

fn format_int(interp: &Interp, i: i64, s: &Spec) -> R<String> {
    if s.precision.is_some() {
        return Err(interp.exc(ExcKind::ValueError, "Precision not allowed in integer format specifier"));
    }
    if s.grouping.is_some() && s.zero {
        return unsupported("zero padding with grouping");
    }
    let magnitude = i.unsigned_abs();
    let (digits, prefix) = match s.ty {
        None | Some('d') | Some('n') => (magnitude.to_string(), ""),
        Some('b') => (format!("{magnitude:b}"), "0b"),
        Some('o') => (format!("{magnitude:o}"), "0o"),
        Some('x') => (format!("{magnitude:x}"), "0x"),
        Some('X') => (format!("{magnitude:X}"), "0X"),
        Some('c') => {
            let c = u32::try_from(i).ok().and_then(char::from_u32).ok_or_else(|| {
                interp.exc(ExcKind::OverflowError, "%c arg not in range(0x110000)")
            })?;
            return Ok(pad(&c.to_string(), "", s, '<'));
        }
        Some(t) => {
            return Err(interp.exc(
                ExcKind::ValueError,
                format!("Unknown format code '{t}' for object of type 'int'"),
            ));
        }
    };
    let digits = match s.grouping {
        Some(',') if matches!(s.ty, None | Some('d')) => group(&digits, ',', 3),
        Some('_') if matches!(s.ty, None | Some('d')) => group(&digits, '_', 3),
        Some('_') => group(&digits, '_', 4),
        Some(_) => return Err(interp.exc(ExcKind::ValueError, "Cannot specify ',' with this format code.")),
        None => digits,
    };
    let sign = sign_text(i < 0, s.sign);
    let prefix = if s.alt { prefix } else { "" };
    let lead = format!("{sign}{prefix}");
    Ok(pad(&digits, &lead, s, '>'))
}

/// Correctly rounded fixed-point text with `precision` digits after the point.
pub fn fixed(x: f64, precision: usize) -> String {
    format!("{x:.precision$}")
}

/// Scientific text with Python's exponent style, e.g. `1.50e+03`.
fn scientific(x: f64, precision: usize, upper: bool, alt: bool) -> String {
    let text = format!("{x:.precision$e}");
    let (mantissa, exponent) = text.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let mut mantissa = mantissa.to_string();
    if alt && !mantissa.contains('.') {
        mantissa.push('.');
    }
    let e = if upper { 'E' } else { 'e' };
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}{e}{sign}{:02}", exponent.abs())
}

fn strip_zeros(text: &str) -> String {
    if let Some((mantissa, exponent)) = text.split_once(['e', 'E']) {
        let marker = if text.contains('E') { 'E' } else { 'e' };
        let m = if mantissa.contains('.') {
            mantissa.trim_end_matches('0').trim_end_matches('.')
        } else {
            mantissa
        };
        return format!("{m}{marker}{exponent}");
    }
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text.to_string()
    }
}

fn general(x: f64, precision: usize, upper: bool, alt: bool, repr_like: bool) -> String {
    let p = precision.max(1);
    if x == 0.0 {
        let base = if alt { format!("{:.*}", p - 1, 0.0) } else { "0".to_string() };
        return if repr_like && !base.contains('.') { format!("{base}.0") } else { base };
    }
    let sci = format!("{x:.prec$e}", prec = p - 1);
    let exponent: i32 = sci.split_once('e').unwrap().1.parse().unwrap();
    let limit = if repr_like { p as i32 - 1 } else { p as i32 };
    let body = if exponent < -4 || exponent >= limit {
        scientific(x, p - 1, upper, alt)
    } else {
        fixed(x, (p as i32 - 1 - exponent).max(0) as usize)
    };
    let mut body = if alt { body } else { strip_zeros(&body) };
    if repr_like && !body.contains(['.', 'e', 'E']) {
        body.push_str(".0");
    }
    body
}

fn format_float(interp: &Interp, x: f64, s: &Spec) -> R<String> {
    let negative = x.is_sign_negative() && !x.is_nan();
    let a = x.abs();
    let upper = matches!(s.ty, Some('E' | 'F' | 'G'));
    let mut body = if !a.is_finite() {
        let t = if a.is_nan() { "nan" } else { "inf" };
        let t = if upper { t.to_uppercase() } else { t.to_string() };
        if s.ty == Some('%') { format!("{t}%") } else { t }
    } else {
        match s.ty {
            Some('f' | 'F') => {
                let mut t = fixed(a, s.precision.unwrap_or(6));
                if s.alt && !t.contains('.') {
                    t.push('.');
                }
                t
            }
            Some('e' | 'E') => scientific(a, s.precision.unwrap_or(6), upper, s.alt),
            Some('g' | 'G' | 'n') => general(a, s.precision.unwrap_or(6), upper, s.alt, false),
            Some('%') => {
                let mut t = fixed(a * 100.0, s.precision.unwrap_or(6));
                if s.alt && !t.contains('.') {
                    t.push('.');
                }
                t.push('%');
                t
            }
            None => match s.precision {
                Some(p) => general(a, p, false, s.alt, true),
                None => {
                    let mut t = String::new();
                    float_repr(a, &mut t);
                    t
                }
            },
            Some(t) => {
                return Err(interp.exc(
                    ExcKind::ValueError,
                    format!("Unknown format code '{t}' for object of type 'float'"),
                ));
            }
        }
    };
    if let Some(sep) = s.grouping {
        if s.zero {
            return unsupported("zero padding with grouping");
        }
        let split = body.find(|c: char| !c.is_ascii_digit()).unwrap_or(body.len());
        let (int_part, rest) = body.split_at(split);
        body = format!("{}{rest}", group(int_part, sep, 3));
    }
    let sign = sign_text(negative, s.sign);
    Ok(pad(&body, sign, s, '>'))
}

// ------------------------------------------------------------------ printf-style

pub fn percent_format(interp: &mut Interp, fmt: &str, args: &Value) -> R<String> {
    let (items, mapping) = match args {
        Value::Tuple(t) => (t.to_vec(), None),
        Value::Dict(_) => (vec![args.clone()], Some(args.clone())),
        other => (vec![other.clone()], None),
    };
    let mut index = 0;
    let mut out = String::new();
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    let mut used_mapping = false;
    while i < chars.len() {
        let c = chars[i];
        if c != '%' {
            out.push(c);
            i += 1;
            continue;
        }
        i += 1;
        let mut key = None;
        if chars.get(i) == Some(&'(') {
            let start = i + 1;
            let mut depth = 1;
            i += 1;
            while i < chars.len() && depth > 0 {
                match chars[i] {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
            key = Some(chars[start..i - 1].iter().collect::<String>());
        }
        let mut left = false;
        let mut zero = false;
        let mut sign = '-';
        let mut alt = false;
        while let Some(&f) = chars.get(i) {
            match f {
                '-' => left = true,
                '0' => zero = true,
                '+' => sign = '+',
                ' ' => {
                    if sign != '+' {
                        sign = ' '
                    }
                }
                '#' => alt = true,
                _ => break,
            }
            i += 1;
        }
        let mut next_arg = |interp: &Interp| -> R<Value> {
            let v = items.get(index).cloned().ok_or_else(|| {
                interp.exc(ExcKind::TypeError, "not enough arguments for format string")
            })?;
            index += 1;
            Ok(v)
        };
        let mut width = 0usize;
        if chars.get(i) == Some(&'*') {
            width = super::interp::as_int(&next_arg(interp)?).max(0) as usize;
            i += 1;
        } else {
            while let Some(d) = chars.get(i).and_then(|c| c.to_digit(10)) {
                width = width * 10 + d as usize;
                i += 1;
            }
        }
        let mut precision = None;
        if chars.get(i) == Some(&'.') {
            i += 1;
            if chars.get(i) == Some(&'*') {
                precision = Some(super::interp::as_int(&next_arg(interp)?).max(0) as usize);
                i += 1;
            } else {
                let mut p = 0;
                while let Some(d) = chars.get(i).and_then(|c| c.to_digit(10)) {
                    p = p * 10 + d as usize;
                    i += 1;
                }
                precision = Some(p);
            }
        }
        while matches!(chars.get(i), Some('h' | 'l' | 'L')) {
            i += 1;
        }
        let Some(&ty) = chars.get(i) else {
            return Err(interp.exc(ExcKind::ValueError, "incomplete format"));
        };
        i += 1;
        if ty == '%' {
            out.push('%');
            continue;
        }
        let value = match &key {
            Some(k) => {
                used_mapping = true;
                let Some(m) = &mapping else {
                    return Err(interp.exc(ExcKind::TypeError, "format requires a mapping"));
                };
                interp.get_item(m, &Value::str(k))?
            }
            None => next_arg(interp)?,
        };
        let spec = Spec {
            fill: if zero && !left && !matches!(ty, 's' | 'r' | 'a' | 'c') { '0' } else { ' ' },
            align: Some(if left {
                '<'
            } else if zero && !matches!(ty, 's' | 'r' | 'a' | 'c') {
                '='
            } else {
                '>'
            }),
            sign,
            alt,
            zero: false,
            width,
            grouping: None,
            precision,
            ty: None,
        };
        let text = match ty {
            's' | 'r' | 'a' => {
                let t = match ty {
                    's' => interp.to_str(&value)?,
                    'r' => interp.repr(&value)?,
                    _ => super::builtins::ascii_of(&interp.repr(&value)?),
                };
                let t: String = match precision {
                    Some(p) => t.chars().take(p).collect(),
                    None => t,
                };
                pad(&t, "", &spec, '>')
            }
            'd' | 'i' | 'u' => {
                let n = match &value {
                    Value::Int(_) | Value::Bool(_) => super::interp::as_int(&value),
                    Value::Float(f) if f.is_finite() && f.abs() < 9.2e18 => f.trunc() as i64,
                    other => {
                        return Err(interp.exc(
                            ExcKind::TypeError,
                            format!("%{ty} format: a real number is required, not {}", other.type_name()),
                        ));
                    }
                };
                let body = match precision {
                    Some(p) => format!("{:0>p$}", n.unsigned_abs()),
                    None => n.unsigned_abs().to_string(),
                };
                pad(&body, sign_text(n < 0, sign), &spec, '>')
            }
            'x' | 'X' | 'o' => {
                let Value::Int(n) = value else {
                    return Err(interp.exc(
                        ExcKind::TypeError,
                        format!("%{ty} format: an integer is required, not {}", value.type_name()),
                    ));
                };
                let digits = match ty {
                    'x' => format!("{:x}", n.unsigned_abs()),
                    'X' => format!("{:X}", n.unsigned_abs()),
                    _ => format!("{:o}", n.unsigned_abs()),
                };
                let prefix = if alt {
                    match ty {
                        'x' => "0x",
                        'X' => "0X",
                        _ => "0o",
                    }
                } else {
                    ""
                };
                pad(&digits, &format!("{}{prefix}", sign_text(n < 0, sign)), &spec, '>')
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                let x = match &value {
                    Value::Float(f) => *f,
                    Value::Int(_) | Value::Bool(_) => as_float(&value)?,
                    other => {
                        return Err(interp.exc(
                            ExcKind::TypeError,
                            format!("must be real number, not {}", other.type_name()),
                        ));
                    }
                };
                let s2 = Spec {
                    ty: Some(ty),
                    precision: Some(precision.unwrap_or(6)),
                    ..spec
                };
                format_float(interp, x, &s2)?
            }
            'c' => match &value {
                Value::Str(s) if char_len(s) == 1 => pad(s, "", &spec, '>'),
                Value::Int(n) => match u32::try_from(*n).ok().and_then(char::from_u32) {
                    Some(c) => pad(&c.to_string(), "", &spec, '>'),
                    None => return Err(interp.exc(ExcKind::OverflowError, "%c arg not in range(0x110000)")),
                },
                _ => return Err(interp.exc(ExcKind::TypeError, "%c requires an int or a unicode character, not a string of length 2")),
            },
            other => {
                return Err(interp.exc(
                    ExcKind::ValueError,
                    format!(
                        "unsupported format character '{other}' (0x{:x}) at index {}",
                        other as u32,
                        i - 1
                    ),
                ));
            }
        };
        out.push_str(&text);
    }
    if mapping.is_none() && index < items.len() {
        return Err(interp.exc(ExcKind::TypeError, "not all arguments converted during string formatting"));
    }
    let _ = used_mapping;
    Ok(out)
}
