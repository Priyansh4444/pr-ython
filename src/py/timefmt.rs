//! `strftime` and `strptime` in the C locale, which `CPython` keeps for times.

use super::datetime::is_leap;
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::Obj;
use super::shared::Text;
use super::value::{ExcKind, Value, str_repr};
use std::fmt::Write;

const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A point in time by its fields, as in a C `struct tm`.
#[derive(Debug, Clone)]
pub struct Stamp {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
    /// Counted from Monday.
    pub weekday: i64,
    /// Counted from 1.
    pub yearday: i64,
    pub dst: i64,
    /// The offset of the time zone in microseconds, and its name.
    pub offset: Option<i64>,
    pub zone: Option<Text>,
}

impl Stamp {
    pub const fn fields(&self) -> [i64; 9] {
        [self.year, self.month, self.day, self.hour, self.minute, self.second, self.weekday, self.yearday, self.dst]
    }

    /// The number of the week that begins on `first`, a day counted from Monday.
    const fn week(&self, first: i64) -> i64 {
        let since = self.weekday.saturating_sub(first).rem_euclid(7);
        self.yearday.saturating_sub(1).saturating_add(7).saturating_sub(since).div_euclid(7)
    }

    /// The year and number of the ISO week, which belongs to the year its Thursday is in.
    fn iso_week(&self) -> (i64, i64) {
        let length = |year: i64| if is_leap(year) { 366 } else { 365 };
        let thursday = self.yearday.saturating_add(3).saturating_sub(self.weekday);
        let (year, day) = if thursday < 1 {
            let before = self.year.saturating_sub(1);
            (before, thursday.saturating_add(length(before)))
        } else if thursday > length(self.year) {
            (self.year.saturating_add(1), thursday.saturating_sub(length(self.year)))
        } else {
            (self.year, thursday)
        };
        (year, day.saturating_add(6).div_euclid(7))
    }
}

fn name(names: &[&'static str], index: i64) -> &'static str {
    usize::try_from(index).ok().and_then(|index| names.get(index)).copied().unwrap_or("?")
}

fn short(name: &str) -> &str {
    name.get(..3).unwrap_or(name)
}

/// A UTC offset in microseconds as `+hh:mm[:ss[.ffffff]]`, with that separator.
pub fn offset(micros: i64, separator: &str) -> String {
    let sign = if micros < 0 { '-' } else { '+' };
    let (seconds, rest) = (micros.abs().div_euclid(1_000_000), micros.abs().rem_euclid(1_000_000));
    let (hours, minutes) = (seconds.div_euclid(3600), seconds.div_euclid(60).rem_euclid(60));
    let mut out = format!("{sign}{hours:02}{separator}{minutes:02}");
    let seconds = seconds.rem_euclid(60);
    if seconds != 0 || rest != 0 {
        let _ = write!(out, "{separator}{seconds:02}");
    }
    if rest != 0 {
        let _ = write!(out, ".{rest:06}");
    }
    out
}

/// Formats as `datetime` does if there are microseconds, and as the `time` module otherwise.
pub fn format(stamp: &Stamp, micro: Option<i64>, text: &str) -> R<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((plain, directive)) = rest.split_once('%') {
        out.push_str(plain);
        let mut chars = directive.chars();
        let mut code = chars.next();
        let unpadded = code == Some('-');
        if unpadded {
            code = chars.next();
        }
        let Some(code) = code else { return unsupported("stray % in a time format") };
        if unpadded && !matches!(code, 'd' | 'e' | 'm' | 'H' | 'I' | 'k' | 'l' | 'M' | 'S' | 'j' | 'y') {
            return unsupported("- in a time format");
        }
        if code == ':' {
            if chars.next() != Some('z') || micro.is_none() {
                return unsupported("%: in a time format");
            }
            out.extend(stamp.offset.map(|micros| offset(micros, ":")));
        } else {
            directive_into(stamp, micro, code, unpadded, &mut out)?;
        }
        rest = chars.as_str();
    }
    out.push_str(rest);
    if text.contains('\0') {
        return unsupported("NUL in a time format");
    }
    Ok(out)
}

fn directive_into(stamp: &Stamp, micro: Option<i64>, code: char, unpadded: bool, out: &mut String) -> R<()> {
    let twelve = stamp.hour.saturating_add(11).rem_euclid(12).saturating_add(1);
    let month = name(&MONTHS, stamp.month.saturating_sub(1));
    let day = name(&DAYS, stamp.weekday);
    let half = if stamp.hour < 12 { "AM" } else { "PM" };
    let mut whole = |text: &str| format(stamp, micro, text).map(|text| out.push_str(&text));
    let (value, width, blank) = match code {
        'Y' => (stamp.year, 4, false),
        'G' => (stamp.iso_week().0, 4, false),
        'y' => (stamp.year.rem_euclid(100), 2, false),
        'g' => (stamp.iso_week().0.rem_euclid(100), 2, false),
        'm' => (stamp.month, 2, false),
        'd' => (stamp.day, 2, false),
        'e' => (stamp.day, 2, true),
        'H' => (stamp.hour, 2, false),
        'k' => (stamp.hour, 2, true),
        'I' => (twelve, 2, false),
        'l' => (twelve, 2, true),
        'M' => (stamp.minute, 2, false),
        'S' => (stamp.second, 2, false),
        'j' => (stamp.yearday, 3, false),
        'U' => (stamp.week(6), 2, false),
        'W' => (stamp.week(0), 2, false),
        'V' => (stamp.iso_week().1, 2, false),
        'u' => (stamp.weekday.saturating_add(1), 1, false),
        'w' => (stamp.weekday.saturating_add(1).rem_euclid(7), 1, false),
        'f' if let Some(micro) = micro => (micro, 6, false),
        'D' | 'x' => return whole("%m/%d/%y"),
        'F' => return whole("%Y-%m-%d"),
        'T' | 'X' => return whole("%H:%M:%S"),
        'R' => return whole("%H:%M"),
        'r' => return whole("%I:%M:%S %p"),
        'c' if stamp.year < 1000 => return unsupported("%c of an ancient year"),
        'c' => return whole("%a %b %e %H:%M:%S %Y"),
        _ => {
            match code {
                'a' => out.push_str(short(day)),
                'A' => out.push_str(day),
                'b' | 'h' => out.push_str(short(month)),
                'B' => out.push_str(month),
                'p' => out.push_str(half),
                'P' if !cfg!(target_os = "macos") => out.push_str(&half.to_ascii_lowercase()),
                // What C libraries make of a directive they do not know.
                'f' => out.push_str(if cfg!(target_os = "macos") { "f" } else { "%f" }),
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '%' => out.push('%'),
                'z' => out.extend(stamp.offset.map(|micros| offset(micros, ""))),
                'Z' => out.push_str(stamp.zone.as_deref().unwrap_or_default()),
                _ => return unsupported(format!("%{code} in a time format")),
            }
            return Ok(());
        }
    };
    let _ = match (unpadded, blank) {
        (true, _) => write!(out, "{value}"),
        (_, true) => write!(out, "{value:width$}"),
        _ => write!(out, "{value:0width$}"),
    };
    Ok(())
}

/// What `strptime` read: year to microsecond, and the offset of the time zone in microseconds.
pub struct Parsed {
    pub fields: [i64; 7],
    pub offset: Option<i64>,
}

/// The regular expression `_strptime` uses for a directive.
fn expression(code: char) -> Option<String> {
    let names = |group: char, names: &mut dyn Iterator<Item = &str>| {
        let mut names: Vec<_> = names.map(str::to_ascii_lowercase).collect();
        names.sort_by_key(|name| std::cmp::Reverse(name.len()));
        format!("(?P<{group}>{})", names.join("|"))
    };
    Some(match code {
        'd' | 'e' => r"(?P<d>3[0-1]|[1-2]\d|0[1-9]|[1-9]| [1-9])".into(),
        'f' => r"(?P<f>[0-9]{1,6})".into(),
        'H' => r"(?P<H>2[0-3]|[0-1]\d|\d| \d)".into(),
        'I' => r"(?P<I>1[0-2]|0[1-9]|[1-9]| [1-9])".into(),
        'm' => r"(?P<m>1[0-2]|0[1-9]|[1-9])".into(),
        'M' => r"(?P<M>[0-5]\d|\d)".into(),
        'S' => r"(?P<S>6[0-1]|[0-5]\d|\d)".into(),
        'y' => r"(?P<y>\d\d)".into(),
        'Y' => r"(?P<Y>\d\d\d\d)".into(),
        'z' => r"(?P<z>([+-]\d\d:?[0-5]\d(:?[0-5]\d(\.\d{1,6})?)?)|Z)?".into(),
        'a' => names('a', &mut DAYS.iter().map(|day| short(day))),
        'A' => names('A', &mut DAYS.iter().copied()),
        'b' => names('b', &mut MONTHS.iter().map(|month| short(month))),
        'B' => names('B', &mut MONTHS.iter().copied()),
        'p' => names('p', &mut ["am", "pm"].into_iter()),
        '%' => "%".into(),
        _ => return None,
    })
}

/// `datetime.strptime` up to making the object.
pub fn parse(interp: &mut Interp, text: &str, format: &str) -> R<Parsed> {
    let unknown = |what: &str| Ex::Unsupported(format!("{what} in a strptime format"));
    let error = |message: String| Interp::exc(ExcKind::ValueError, message);
    let expanded = format.replace("%F", "%Y-%m-%d").replace("%T", "%H:%M:%S").replace("%R", "%H:%M");
    let (mut pattern, mut codes) = (String::new(), Vec::new());
    let mut chars = expanded.chars().peekable();
    while let Some(char) = chars.next() {
        match char {
            '%' => {
                let code = chars.next().ok_or_else(|| unknown("a stray %"))?;
                if code != '%' && codes.contains(&code) {
                    return Err(unknown("a repeated directive"));
                }
                codes.push(code);
                pattern.push_str(&expression(code).ok_or_else(|| unknown("a rare directive"))?);
            }
            '\'' => return Err(unknown("a quote")),
            char if super::builtins::py_isspace(char) => {
                while chars.next_if(|char| super::builtins::py_isspace(*char)).is_some() {}
                pattern.push_str(r"\s+");
            }
            char => {
                if r"\.^$*+?(){}[]|".contains(char) {
                    pattern.push('\\');
                }
                pattern.push(char);
            }
        }
    }
    if format.contains("%%") && expanded != format {
        return Err(unknown("%% with a compound directive"));
    }
    if codes.contains(&'d') && codes.contains(&'e') || !codes.iter().any(|code| matches!(code, 'Y' | 'y')) {
        // Without a year CPython warns or complains about the day.
        return Err(unknown("no year"));
    }
    let arguments = vec![Value::string(pattern), Value::str(text), Value::Int(2)];
    let found = super::re::module_function(interp, "match", arguments, Vec::new())?;
    let Value::Obj(found) = &found else {
        let (mut data, mut shape) = (String::new(), String::new());
        str_repr(text, &mut data);
        str_repr(format, &mut shape);
        return Err(error(format!("time data {data} does not match format {shape}")));
    };
    let Obj::Match(found) = &**found else { return unsupported("match of a time") };
    let end = found.groups.first().copied().flatten().map_or(0, |(_, end)| end);
    if let Some(rest) = text.get(end..).filter(|rest| !rest.is_empty()) {
        return Err(error(format!("unconverted data remains: {rest}")));
    }
    let group = |name: &str| {
        let index = found.pattern.group_names.iter().position(|group| group.as_deref() == Some(name))?;
        let (start, end) = found.groups.get(index).copied().flatten()?;
        text.get(start..end)
    };
    let number = |name: &str| {
        group(name)
            .map(|digits| digits.trim_start().parse::<i64>().map_err(|_| Ex::Unsupported("digits in a time".into())))
            .transpose()
    };
    let position = |name: &str, names: &[&str], length: usize| {
        let text = group(name)?;
        let found = names.iter().position(|name| name.get(..length).unwrap_or(name).eq_ignore_ascii_case(text))?;
        i64::try_from(found).ok()?.checked_add(1)
    };
    let year = match (number("Y")?, number("y")?) {
        (Some(_), Some(_)) => return unsupported("two years in a time"),
        (Some(year), _) => year,
        (_, year) => {
            let year = year.unwrap_or_default();
            year.saturating_add(if year <= 68 { 2000 } else { 1900 })
        }
    };
    let months = [number("m")?, position("b", &MONTHS, 3), position("B", &MONTHS, 9)];
    let hour = match (number("H")?, number("I")?) {
        (Some(_), Some(_)) => return unsupported("two hours in a time"),
        (Some(hour), _) => hour,
        (None, None) => 0,
        (None, Some(hour)) => {
            let afternoon = if group("p").is_some_and(|half| half.eq_ignore_ascii_case("pm")) { 12 } else { 0 };
            hour.rem_euclid(12).saturating_add(afternoon)
        }
    };
    if months.iter().flatten().count() > 1 {
        return unsupported("two months in a time");
    }
    let month = months.into_iter().flatten().next().unwrap_or(1);
    let fraction = match group("f") {
        Some(digits) => format!("{digits:0<6}").parse().map_err(|_| unknown("digits"))?,
        None => 0,
    };
    let fields =
        [year, month, number("d")?.unwrap_or(1), hour, number("M")?.unwrap_or(0), number("S")?.unwrap_or(0), fraction];
    let offset = group("z").filter(|zone| !zone.is_empty()).map(parse_offset).transpose()?;
    Ok(Parsed { fields, offset })
}

fn parse_offset(text: &str) -> R<i64> {
    if text == "Z" {
        return Ok(0);
    }
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    // Only a capital Z stands for UTC, and colons come in all places or in none.
    if !matches!((digits.len(), text.matches(':').count()), (4, 0 | 1) | (6, 0 | 2)) || text.contains('.') {
        return unsupported("an unusual UTC offset");
    }
    let part = |at: usize| digits.get(at..at.saturating_add(2)).and_then(|part| part.parse::<i64>().ok()).unwrap_or(0);
    let seconds = part(0).saturating_mul(3600).saturating_add(part(2).saturating_mul(60)).saturating_add(part(4));
    Ok(seconds.saturating_mul(if text.starts_with('-') { -1_000_000 } else { 1_000_000 }))
}
