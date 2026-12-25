//! Arrays and their numbers as text, as `numpy.set_printoptions` has it.

use super::array::Array;
use super::elementwise::shown;
use super::numbers::{Kind, Type};
use num_traits::AsPrimitive;
use std::cell::Cell;
use std::fmt::Write as _;

/// How arrays are shown.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub precision: usize,
    /// Arrays of more numbers are shown without those in the middle.
    pub threshold: usize,
    /// How many entries at each end are shown then.
    pub edge: usize,
    pub width: usize,
    /// Whether small numbers are shown without an exponent.
    pub suppress: bool,
}

thread_local! {
    pub static OPTIONS: Cell<Options> =
        const { Cell::new(Options { precision: 8, threshold: 1000, edge: 3, width: 75, suppress: false }) };
}

/// A float as decimal digits: whether it is negative, the digits and the exponent of the first.
struct Decimal {
    negative: bool,
    digits: String,
    exponent: i32,
}

impl Decimal {
    fn parse(text: &str) -> Self {
        let (mantissa, exponent) = text.split_once('e').unwrap_or((text, "0"));
        let (before, after) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let whole = before.trim_start_matches('-');
        let digits = format!("{whole}{after}");
        let first = digits.find(|digit| digit != '0').unwrap_or(0);
        let places = i32::try_from(whole.len()).unwrap_or(0).saturating_sub(i32::try_from(first).unwrap_or(0));
        Self {
            negative: mantissa.starts_with('-'),
            digits: digits.get(first..).unwrap_or_default().to_owned(),
            exponent: exponent.parse().unwrap_or(0_i32).saturating_add(places).saturating_sub(1),
        }
    }

    /// The fewest digits that no other number of its type has, the last of them even if two are as near.
    fn shortest(value: f64, kind: Type) -> Self {
        let mut buffer = ryu::Buffer::new();
        Self::parse(if kind == Type::F32 {
            buffer.format_finite(AsPrimitive::<f32>::as_(value))
        } else {
            buffer.format_finite(value)
        })
    }

    const fn sign(&self) -> &'static str {
        if self.negative { "-" } else { "" }
    }

    /// The digits before and after the point.
    fn positional(&self) -> (String, String) {
        let zeros = |count: i32| "0".repeat(usize::try_from(count).unwrap_or(0));
        let whole = self.exponent.saturating_add(1);
        let (before, after) =
            self.digits.split_at_checked(usize::try_from(whole).unwrap_or(0)).unwrap_or((&self.digits, ""));
        let lacking = whole.saturating_sub(i32::try_from(self.digits.len()).unwrap_or(i32::MAX));
        let before = if before.is_empty() { "0".to_owned() } else { format!("{before}{}", zeros(lacking)) };
        let after = format!("{}{after}", zeros(whole.saturating_neg()));
        (format!("{}{before}", self.sign()), after.trim_end_matches('0').to_owned())
    }

    /// The digits before and after the point, and the exponent with its sign.
    fn scientific(&self) -> (String, String, String) {
        let (first, rest) = self.digits.split_at_checked(1).unwrap_or(("0", ""));
        let sign = if self.exponent < 0 { '-' } else { '+' };
        let exponent = format!("{sign}{:02}", self.exponent.unsigned_abs());
        (format!("{}{first}", self.sign()), rest.trim_end_matches('0').to_owned(), exponent)
    }
}

fn positional(value: f64, kind: Type, precision: usize) -> (String, String) {
    let (before, after) = Decimal::shortest(value, kind).positional();
    if after.len() <= precision {
        return (before, after);
    }
    let text = format!("{value:.precision$}");
    let (before, after) = text.split_once('.').unwrap_or((&text, ""));
    (before.to_owned(), after.trim_end_matches('0').to_owned())
}

fn scientific(value: f64, kind: Type, precision: usize) -> (String, String, String) {
    let shortest = Decimal::shortest(value, kind).scientific();
    if shortest.1.len() <= precision { shortest } else { Decimal::parse(&format!("{value:.precision$e}")).scientific() }
}

/// A float on its own, as `str` shows it.
pub fn float(value: f64, kind: Type) -> String {
    let mut text = String::new();
    if kind != Type::F32 || !value.is_finite() {
        crate::py::value::float_repr(value, &mut text);
        return text;
    }
    let decimal = Decimal::shortest(value, kind);
    if value == 0.0 || (1e-4..1e6).contains(&value.abs()) {
        let (before, after) = decimal.positional();
        return if after.is_empty() { format!("{before}.0") } else { format!("{before}.{after}") };
    }
    let (first, rest, exponent) = decimal.scientific();
    if rest.is_empty() { format!("{first}e{exponent}") } else { format!("{first}.{rest}e{exponent}") }
}

/// How the numbers of one array are shown, all with the same width.
enum Format {
    Bool,
    Int(usize),
    Positional { before: usize, after: usize },
    Scientific { before: usize, after: usize, exponent: usize },
}

impl Format {
    fn new(numbers: &[f64], kind: Type, options: &Options) -> Self {
        let finite: Vec<f64> = numbers.iter().copied().filter(|number| number.is_finite()).collect();
        let sizes = finite.iter().map(|number| number.abs()).filter(|size| *size != 0.0);
        let (least, most) =
            sizes.fold((f64::INFINITY, 0.0_f64), |(least, most), size| (least.min(size), most.max(size)));
        let ratio = if kind == Type::F32 {
            f64::from(AsPrimitive::<f32>::as_(most) / AsPrimitive::<f32>::as_(least))
        } else {
            most / least
        };
        let large = if kind == Type::F32 { 1e6 } else { 1e8 };
        let small = !options.suppress && (least < 0.0001 || ratio > 1000.0);
        let mut format = if most > 0.0 && (most >= large || small) {
            let parts = finite.iter().map(|number| scientific(*number, kind, options.precision));
            let (before, after, exponent) = parts.fold((0, 0, 0), |(a, b, c), (before, after, exponent)| {
                (a.max(before.len()), b.max(after.len()), c.max(exponent.len()))
            });
            Self::Scientific { before, after, exponent }
        } else {
            let parts = finite.iter().map(|number| positional(*number, kind, options.precision));
            let (before, after) =
                parts.fold((0, 0), |(a, b), (before, after)| (a.max(before.len()), b.max(after.len())));
            Self::Positional { before, after }
        };
        if finite.len() < numbers.len() {
            let longest = if numbers.contains(&f64::NEG_INFINITY) { 4 } else { 3_usize };
            let rest = format.behind().saturating_add(1);
            if let Self::Positional { before, .. } | Self::Scientific { before, .. } = &mut format {
                *before = longest.saturating_sub(rest).max(*before);
            }
        }
        format
    }

    /// How many characters follow the point.
    const fn behind(&self) -> usize {
        match self {
            Self::Scientific { after, exponent, .. } => after.saturating_add(*exponent).saturating_add(1),
            Self::Positional { after, .. } => *after,
            _ => 0,
        }
    }

    fn write(&self, value: f64, kind: Type, precision: usize) -> String {
        let (Self::Positional { before: width, .. } | Self::Scientific { before: width, .. }) = self else {
            return String::new();
        };
        if !value.is_finite() {
            let width = width.saturating_add(self.behind()).saturating_add(1);
            let text = if value.is_nan() {
                "nan"
            } else if value < 0.0 {
                "-inf"
            } else {
                "inf"
            };
            return format!("{text:>width$}");
        }
        if let Self::Scientific { after: places, exponent: digits, .. } = self {
            // More digits than a number needs are those that it has.
            let (before, after, exponent) = Decimal::parse(&format!("{value:.places$e}")).scientific();
            let (sign, exponent) = exponent.split_at_checked(1).unwrap_or_default();
            let digits = digits.saturating_sub(1);
            return format!("{before:>width$}.{after:0<places$}e{sign}{exponent:0>digits$}");
        }
        let (before, after) = positional(value, kind, precision);
        let places = self.behind();
        format!("{before:>width$}.{after:<places$}")
    }
}

/// Text that is written in lines of a limited width.
struct Writer<'a> {
    array: &'a Array,
    options: Options,
    format: Format,
    separator: &'a str,
    summarized: bool,
}

/// The entries of an axis that are shown, where `None` stands for those that are not.
fn entries(length: usize, edge: usize, summarized: bool) -> Vec<Option<usize>> {
    if summarized && edge.saturating_mul(2) < length {
        let last = (length.saturating_sub(edge)..length).map(Some);
        (0..edge).map(Some).chain([None]).chain(last).collect()
    } else {
        (0..length).map(Some).collect()
    }
}

impl Writer<'_> {
    fn number(&self, place: usize) -> String {
        let kind = self.array.kind;
        match self.format {
            Format::Bool => (if self.array.at::<bool>(place) { " True" } else { "False" }).into(),
            Format::Int(width) => format!("{:>width$}", integer(self.array, place)),
            _ => self.format.write(self.array.at(place), kind, self.options.precision),
        }
    }

    fn write(&self, axis: usize, start: usize, indent: &str, width: usize) -> String {
        let ndim = self.array.ndim();
        let (Some(length), Some(stride)) = (self.array.shape.get(axis), self.array.strides.get(axis)) else {
            return self.number(start);
        };
        let inner = format!("{indent} ");
        let shown = entries(*length, self.options.edge, self.summarized);
        let last = shown.len().saturating_sub(1);
        let next = axis.saturating_add(1);
        let left = width.saturating_sub(1);
        let entry = |at: usize| self.write(next, super::array::moved(start, *stride, at), &inner, left);
        let mut out = String::new();
        if next < ndim {
            let gap = format!("{}{}", self.separator.trim_end(), "\n".repeat(ndim.saturating_sub(next)));
            for (place, at) in shown.iter().enumerate() {
                out.push_str(indent);
                out.push_str(&at.map_or_else(|| "...".to_owned(), entry));
                if place != last {
                    out.push_str(&gap);
                }
            }
        } else {
            let room = width.saturating_sub(self.separator.trim_end().len().max(1));
            let mut line = indent.to_owned();
            for (place, at) in shown.iter().enumerate() {
                let word = at.map_or_else(|| "...".to_owned(), entry);
                if line.len().saturating_add(word.len()) > room && line.len() > indent.len() {
                    let _ = writeln!(out, "{}", line.trim_end());
                    indent.clone_into(&mut line);
                }
                line.push_str(&word);
                if place != last {
                    line.push_str(self.separator);
                }
            }
            out.push_str(&line);
        }
        format!("[{}]", out.get(indent.len()..).unwrap_or_default())
    }
}

fn integer(array: &Array, place: usize) -> String {
    if array.kind == Type::U64 { array.at::<u64>(place).to_string() } else { array.at::<i64>(place).to_string() }
}

/// The places of the numbers that are shown.
fn places(array: &Array, axis: usize, start: usize, edge: usize, summarized: bool, out: &mut Vec<usize>) {
    let (Some(length), Some(stride)) = (array.shape.get(axis), array.strides.get(axis)) else {
        out.push(start);
        return;
    };
    for at in entries(*length, edge, summarized).into_iter().flatten() {
        places(array, axis.saturating_add(1), super::array::moved(start, *stride, at), edge, summarized, out);
    }
}

fn text(array: &Array, separator: &str, prefix: usize, suffix: usize) -> String {
    if array.size() == 0 {
        return "[]".into();
    }
    let options = OPTIONS.get();
    let summarized = array.size() > options.threshold;
    let mut seen = Vec::new();
    places(array, 0, array.start(), options.edge, summarized, &mut seen);
    let format = match array.kind.kind() {
        Kind::Bool => Format::Bool,
        Kind::Float => {
            let numbers: Vec<f64> = seen.iter().map(|place| array.at(*place)).collect();
            Format::new(&numbers, array.kind, &options)
        }
        _ => Format::Int(seen.iter().map(|place| integer(array, *place).len()).max().unwrap_or(0)),
    };
    if array.ndim() == 0 && array.kind == Type::Bool {
        return integer_as_bool(array).into();
    }
    let writer = Writer { array, options, format, separator, summarized };
    writer.write(0, array.start(), &" ".repeat(prefix.saturating_add(1)), options.width.saturating_sub(suffix))
}

fn integer_as_bool(array: &Array) -> &'static str {
    if array.first::<bool>() { "True" } else { "False" }
}

/// `str` of an array.
pub fn str(array: &Array) -> String {
    if array.ndim() == 0 { number(array) } else { text(array, " ", 0, 0) }
}

/// `repr` of an array.
pub fn repr(array: &Array) -> String {
    let prefix = "array(";
    let mut out = format!("{prefix}{}", text(array, ", ", prefix.len(), 1));
    let mut extras = Vec::new();
    let summarized = array.size() > OPTIONS.get().threshold;
    if array.size() == 0 && array.shape != [0] || summarized {
        extras.push(format!("shape={}", shape(&array.shape)));
    }
    if array.size() == 0 || !matches!(array.kind, Type::Bool | Type::I64 | Type::F64) {
        extras.push(format!("dtype={}", array.kind.name()));
    }
    if !extras.is_empty() {
        let extras = extras.join(", ");
        let last = out.len().saturating_sub(out.rfind('\n').map_or(0, |at| at.saturating_add(1)));
        // The comma, a space, what follows and the bracket.
        let wide = last.saturating_add(extras.len()).saturating_add(3) > OPTIONS.get().width;
        out.push(',');
        out.push(if wide { '\n' } else { ' ' });
        if wide {
            out.push_str(&" ".repeat(prefix.len()));
        }
        out.push_str(&extras);
    }
    out.push(')');
    out
}

/// A shape as Python shows it.
pub fn shape(shape: &[usize]) -> String {
    shown(shape).replace(',', ", ").replace(", )", ",)")
}

/// `str` of a single number.
pub fn number(array: &Array) -> String {
    match array.kind.kind() {
        Kind::Bool => integer_as_bool(array).into(),
        Kind::Float => float(array.first(), array.kind),
        _ => integer(array, array.start()),
    }
}

/// `repr` of a single number.
pub fn scalar(array: &Array) -> String {
    let text = number(array);
    match array.kind {
        Type::Bool => format!("np.{text}_"),
        kind => format!("np.{}({text})", kind.name()),
    }
}
